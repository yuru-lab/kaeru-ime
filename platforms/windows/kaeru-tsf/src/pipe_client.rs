//! Background-thread-isolated Windows Named Pipe client connecting `kaeru_tsf.dll` to
//! `kaeru-ime.exe tsf-server`.
//!
//! ## Architectural Deadlock Immunity (Windows 11 `SearchHost.exe` / `StartMenuExperienceHost.exe`)
//! Windows 11 packaged shell processes with `broadFileSystemAccess` (e.g. `SearchHost.exe`) can
//! invoke `RoInitialize()` / WinRT file brokers inside `CreateFileW`, triggering a re-entrant TSF
//! callback on the same UI thread and deadlocking the Start Menu / Search window (the same root
//! cause as Google Mozc Issue #1076).
//!
//! To eliminate this class of freeze structurally:
//! 1. **Zero file/pipe syscalls on the TSF UI thread**: `CreateFileW`, `WaitNamedPipeW`,
//!    `ReadFile`, and `WriteFile` run exclusively on a lazily-spawned background worker thread
//!    that holds no TSF / COM / UI state.
//! 2. **Bounded wait on the UI thread**: UI calls wait on a channel with an explicit timeout
//!    (`recv_timeout`) and `OVERLAPPED` I/O cancellation on the worker, so even a stalled server
//!    or kernel broker can NEVER freeze a host application.
//! 3. **Lifecycle events**: `focus_out` and best-effort `reset` notifications are queued only
//!    when connected. Key dispatch can wait up to a short timeout for `focus_in` or a deferred
//!    `reset`. For native typing, the prediction worker handles both without blocking the UI.
//! 4. **Safe DLL lifetime**: the worker thread holds a `DllObjectGuard` until it exits, preventing
//!    `CoFreeUnusedLibraries` from unloading `kaeru_tsf.dll` while the thread is still running.
pub use crate::client_state::{IbusAction, LookupView, PreeditSpan};
use crate::client_state::{
    is_ack_response, is_shutdown_envelope, parse_action_response, DEFAULT_IO_TIMEOUT_MS,
    FAST_IO_TIMEOUT_MS,
};
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, OnceLock};
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
    WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE, OPEN_EXISTING,
    SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::WaitNamedPipeW;
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};

const PIPE_NAME: &str = r"\\.\pipe\kaeru-ime-v2";
const CONNECT_WAIT_MS: u32 = 15;
/// Cooldown after a failed connection attempt so a stopped server never causes repeated connect stalls.
const CONNECT_RETRY_COOLDOWN_MS: u64 = 1500;

fn monotonic_ms() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    let origin = *EPOCH.get_or_init(Instant::now);
    Instant::now().saturating_duration_since(origin).as_millis() as u64
}

pub fn host_app_id() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| {
        std::env::current_exe().ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_default()
    })
}

enum WorkerCmd {
    Observe {
        context_id: String,
        refresh: bool,
        json_line: String,
        reply: mpsc::SyncSender<Option<IbusAction>>,
    },
    Request {
        json_line: String,
        timeout_ms: u32,
        connect_if_needed: bool,
        reply: Option<mpsc::SyncSender<Option<IbusAction>>>,
    },
    AckRequest {
        json_line: String,
        timeout_ms: u32,
        reply: mpsc::SyncSender<bool>,
    },
    Disconnect,
}

struct WorkerState {
    handle: HANDLE,
    io_event: HANDLE,
    read_buf: Vec<u8>,
    connected: Arc<AtomicBool>,
    cooldown_until_ms: Arc<AtomicU64>,
}

impl Drop for WorkerState {
    fn drop(&mut self) {
        self.disconnect();
        if !self.io_event.is_invalid() && !self.io_event.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.io_event);
            }
            self.io_event = HANDLE::default();
        }
    }
}

impl WorkerState {
    fn new(connected: Arc<AtomicBool>, cooldown_until_ms: Arc<AtomicU64>) -> Self {
        Self {
            handle: INVALID_HANDLE_VALUE,
            io_event: HANDLE::default(),
            read_buf: Vec::with_capacity(4096),
            connected,
            cooldown_until_ms,
        }
    }

    fn is_handle_valid(&self) -> bool {
        self.handle != INVALID_HANDLE_VALUE && !self.handle.is_invalid()
    }

    fn disconnect(&mut self) {
        if self.is_handle_valid() {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
            self.handle = INVALID_HANDLE_VALUE;
        }
        self.read_buf.clear();
        self.connected.store(false, Ordering::Release);
    }

    fn ensure_io_event(&mut self) -> bool {
        if !self.io_event.is_invalid() && !self.io_event.0.is_null() {
            return true;
        }
        match unsafe { CreateEventW(None, true, false, None) } {
            Ok(ev) if !ev.is_invalid() && !ev.0.is_null() => {
                self.io_event = ev;
                true
            }
            _ => false,
        }
    }

    fn set_cooldown(&self) {
        let until = monotonic_ms().saturating_add(CONNECT_RETRY_COOLDOWN_MS);
        self.cooldown_until_ms.store(until, Ordering::Release);
    }

    fn ensure_connected(&mut self) -> bool {
        if self.is_handle_valid() {
            return true;
        }
        let until = self.cooldown_until_ms.load(Ordering::Acquire);
        if until > 0 && monotonic_ms() < until {
            return false;
        }
        if std::path::Path::new(r"C:\Program Files\KaeruIME Updater\pending").try_exists().unwrap_or(true) {
            self.set_cooldown();
            return false;
        }
        if !self.ensure_io_event() {
            self.set_cooldown();
            return false;
        }
        let wide: Vec<u16> = std::ffi::OsStr::new(PIPE_NAME)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let open = || {
                CreateFileW(
                    PCWSTR(wide.as_ptr()),
                    GENERIC_READ.0 | GENERIC_WRITE.0,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    HANDLE::default(),
                )
            };
            let first = open();
            let res = match first {
                Ok(h) if !h.is_invalid() => Ok(h),
                _ => {
                    if WaitNamedPipeW(PCWSTR(wide.as_ptr()), CONNECT_WAIT_MS).as_bool() {
                        open()
                    } else {
                        first
                    }
                }
            };
            match res {
                Ok(h) if !h.is_invalid() => {
                    self.handle = h;
                    self.cooldown_until_ms.store(0, Ordering::Release);
                    self.connected.store(true, Ordering::Release);
                    true
                }
                _ => {
                    self.connected.store(false, Ordering::Release);
                    self.set_cooldown();
                    false
                }
            }
        }
    }

    fn remaining_ms(deadline: Instant) -> Option<u32> {
        let now = Instant::now();
        if now >= deadline {
            None
        } else {
            let ms = deadline.saturating_duration_since(now).as_millis();
            Some(ms.min(u32::MAX as u128).max(1) as u32)
        }
    }

    unsafe fn wait_overlapped(&self, ov: &mut OVERLAPPED, deadline: Instant) -> Option<u32> {
        let Some(wait_ms) = Self::remaining_ms(deadline) else {
            let _ = CancelIoEx(self.handle, Some(ov as *const OVERLAPPED));
            let mut dummy = 0u32;
            let _ = GetOverlappedResult(self.handle, ov, &mut dummy, true);
            return None;
        };
        if WaitForSingleObject(self.io_event, wait_ms) == WAIT_OBJECT_0 {
            let mut transferred = 0u32;
            if GetOverlappedResult(self.handle, ov, &mut transferred, false).is_ok() {
                return Some(transferred);
            }
            return None;
        }
        let _ = CancelIoEx(self.handle, Some(ov as *const OVERLAPPED));
        let mut dummy = 0u32;
        let _ = GetOverlappedResult(self.handle, ov, &mut dummy, true);
        None
    }

    fn write_all(&mut self, mut data: &[u8], deadline: Instant) -> bool {
        while !data.is_empty() {
            if Self::remaining_ms(deadline).is_none() {
                return false;
            }
            let mut ov = OVERLAPPED {
                hEvent: self.io_event,
                ..Default::default()
            };
            let mut written = 0u32;
            let transferred = unsafe {
                let _ = ResetEvent(self.io_event);
                match WriteFile(self.handle, Some(data), Some(&mut written), Some(&mut ov)) {
                    Ok(()) => Some(written),
                    Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
                        self.wait_overlapped(&mut ov, deadline)
                    }
                    Err(_) => None,
                }
            };
            let Some(n) = transferred else {
                return false;
            };
            if n == 0 {
                return false;
            }
            data = &data[n as usize..];
        }
        true
    }

    fn read_line(&mut self, deadline: Instant) -> Option<String> {
        let mut tmp = [0u8; 4096];
        loop {
            if let Some(nl) = self.read_buf.iter().position(|&b| b == b'\n') {
                let raw: Vec<u8> = self.read_buf.drain(..=nl).collect();
                return String::from_utf8(raw).ok();
            }
            Self::remaining_ms(deadline)?;
            let mut ov = OVERLAPPED {
                hEvent: self.io_event,
                ..Default::default()
            };
            let mut nread = 0u32;
            let transferred = unsafe {
                let _ = ResetEvent(self.io_event);
                match ReadFile(self.handle, Some(&mut tmp), Some(&mut nread), Some(&mut ov)) {
                    Ok(()) => Some(nread),
                    Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
                        self.wait_overlapped(&mut ov, deadline)
                    }
                    Err(_) => None,
                }
            };
            let n = transferred?;
            if n == 0 {
                return None;
            }
            self.read_buf.extend_from_slice(&tmp[..n as usize]);
            if self.read_buf.len() > 256 * 1024 {
                self.read_buf.clear();
                return None;
            }
        }
    }

    fn execute_line(
        &mut self,
        json_line: &str,
        timeout_ms: u32,
        connect_if_needed: bool,
    ) -> Option<String> {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(20) as u64);
        if (!self.is_handle_valid() && !connect_if_needed) || !self.ensure_connected() {
            return None;
        }
        let mut payload = Vec::with_capacity(json_line.len() + 1);
        payload.extend_from_slice(json_line.as_bytes());
        payload.push(b'\n');
        // A failed read may follow a successful commit. Never replay it on a new connection.
        if self.write_all(&payload, deadline) {
            if let Some(line) = self
                .read_line(deadline)
                .filter(|s| !is_shutdown_envelope(s))
            {
                return Some(line);
            }
        }
        self.disconnect();
        None
    }

    fn execute(
        &mut self,
        json_line: &str,
        timeout_ms: u32,
        connect_if_needed: bool,
    ) -> Option<IbusAction> {
        let line = self.execute_line(json_line, timeout_ms, connect_if_needed)?;
        parse_action_response(&line).ok()
    }

    fn observe(&mut self, cid: &str, refresh: bool, line: &str) -> Option<IbusAction> {
        use serde_json::json;
        if refresh || !self.connected.load(Ordering::Acquire) {
            let focus = json!({"type":"focus_in", "context_id":cid, "app_id":host_app_id()});
            self.execute(&focus.to_string(), FAST_IO_TIMEOUT_MS, true)?;
            let reset = json!({"type":"reset", "context_id":cid});
            let state = self.execute(&reset.to_string(), FAST_IO_TIMEOUT_MS, false)?;
            if !state.state.direct_mode {
                let direct = json!({"type":"ime_key_event", "context_id":cid,
                    "key":{"kind":"switch_direct_mode"}, "mods":{}});
                if !self.execute(&direct.to_string(), FAST_IO_TIMEOUT_MS, false)?.state.direct_mode {
                    return None;
                }
            }
        }
        let scope = json!({"type":"set_content_type", "context_id":cid, "purpose":0});
        let permission = self.execute(&scope.to_string(), FAST_IO_TIMEOUT_MS, false)?;
        if !permission.handled || permission.privacy_generation == 0 {
            return None;
        }
        self.execute(line, FAST_IO_TIMEOUT_MS, false)
    }

    fn execute_ack(&mut self, json_line: &str, timeout_ms: u32) -> bool {
        self.execute_line(json_line, timeout_ms, false)
            .is_some_and(|line| is_ack_response(&line))
    }
}

pub struct PipeClient {
    tx: Option<mpsc::SyncSender<WorkerCmd>>,
    connected: Arc<AtomicBool>,
    cooldown_until_ms: Arc<AtomicU64>,
}

impl Default for PipeClient {
    fn default() -> Self {
        Self {
            tx: None,
            connected: Arc::new(AtomicBool::new(false)),
            cooldown_until_ms: Arc::new(AtomicU64::new(0)),
        }
    }
}

impl Drop for PipeClient {
    fn drop(&mut self) {
        self.disconnect();
    }
}

impl PipeClient {
    /// Zero-I/O check (`<100ns`): returns `true` when already connected or eligible to connect.
    /// Used inside `OnTestKeyDown` so key testing NEVER touches Win32 file/pipe APIs!
    pub fn can_attempt_io(&self) -> bool {
        if self.connected.load(Ordering::Acquire) {
            return true;
        }
        let until = self.cooldown_until_ms.load(Ordering::Acquire);
        until == 0 || monotonic_ms() >= until
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    fn ensure_worker(&mut self) -> Option<&mpsc::SyncSender<WorkerCmd>> {
        if self.tx.is_none() {
            let (tx, rx) = mpsc::sync_channel::<WorkerCmd>(8);
            let connected = Arc::clone(&self.connected);
            let cooldown = Arc::clone(&self.cooldown_until_ms);
            let dll_guard = crate::DllObjectGuard::new();
            let spawned = std::thread::Builder::new()
                .name("kaeru-tsf-ipc".to_string())
                .spawn(move || {
                    let _guard = dll_guard;
                    let mut st = WorkerState::new(connected, cooldown);
                    while let Ok(cmd) = rx.recv() {
                        match cmd {
                            WorkerCmd::Observe { context_id, refresh, json_line, reply } => {
                                let result = st.observe(&context_id, refresh, &json_line);
                                let _ = reply.try_send(result);
                            }
                            WorkerCmd::Request {
                                json_line,
                                timeout_ms,
                                connect_if_needed,
                                reply,
                            } => {
                                let res = st.execute(&json_line, timeout_ms, connect_if_needed);
                                if let Some(rep) = reply {
                                    let _ = rep.try_send(res);
                                }
                            }
                            WorkerCmd::AckRequest {
                                json_line,
                                timeout_ms,
                                reply,
                            } => {
                                let ok = st.execute_ack(&json_line, timeout_ms);
                                let _ = reply.try_send(ok);
                            }
                            WorkerCmd::Disconnect => {
                                st.disconnect();
                            }
                        }
                    }
                    st.disconnect();
                });
            if spawned.is_ok() {
                self.tx = Some(tx);
            } else {
                return None;
            }
        }
        self.tx.as_ref()
    }

    pub fn disconnect(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.try_send(WorkerCmd::Disconnect);
        }
        self.connected.store(false, Ordering::Release);
    }

    pub fn send_request(&mut self, json_line: &str) -> Option<IbusAction> {
        self.send_request_with_timeout(json_line, DEFAULT_IO_TIMEOUT_MS, false)
    }

    pub fn send_request_fast(&mut self, json_line: &str) -> Option<IbusAction> {
        self.send_request_with_timeout(json_line, FAST_IO_TIMEOUT_MS, true)
    }

    /// Sends a lightweight request expecting a non-action ack envelope (e.g. `set_surrounding_text`
    /// -> `{"type":"surrounding_ok"}`) without parsing the reply as an `IbusAction`.
    pub fn send_ack_fast(&mut self, json_line: &str) -> bool {
        if !self.can_attempt_io() {
            return false;
        }
        let Some(tx) = self.ensure_worker() else {
            return false;
        };
        let (rep_tx, rep_rx) = mpsc::sync_channel::<bool>(1);
        if tx
            .try_send(WorkerCmd::AckRequest {
                json_line: json_line.to_string(),
                timeout_ms: FAST_IO_TIMEOUT_MS,
                reply: rep_tx,
            })
            .is_err()
        {
            return false;
        }
        rep_rx
            .recv_timeout(Duration::from_millis(FAST_IO_TIMEOUT_MS as u64 + 25))
            .unwrap_or(false)
    }

    /// Non-blocking fire-and-forget notification (`0µs` on the UI thread), sent ONLY if the
    /// background pipe is already connected. Returns `true` iff the request was actually queued
    /// onto a connected worker; returns `false` when disconnected or the worker queue is full.
    pub fn send_fire_and_forget_if_connected(&mut self, json_line: &str) -> bool {
        if !self.is_connected() {
            return false;
        }
        if let Some(ref tx) = self.tx {
            tx.try_send(WorkerCmd::Request {
                json_line: json_line.to_string(),
                timeout_ms: FAST_IO_TIMEOUT_MS,
                connect_if_needed: false,
                reply: None,
            })
            .is_ok()
        } else {
            false
        }
    }

    /// The worker owns reconnection and prediction. Native typing never waits for either.
    pub fn observe_key(
        &self, cid: &str, refresh: bool, json_line: String,
    ) -> Option<mpsc::Receiver<Option<IbusAction>>> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.tx.as_ref()?.try_send(WorkerCmd::Observe {
            context_id: cid.to_owned(),
            refresh,
            json_line,
            reply: tx,
        }).ok()?;
        Some(rx)
    }

    pub fn send_request_with_timeout(
        &mut self,
        json_line: &str,
        timeout_ms: u32,
        connect_if_needed: bool,
    ) -> Option<IbusAction> {
        if !self.can_attempt_io() {
            return None;
        }
        let tx = self.ensure_worker()?;
        let (rep_tx, rep_rx) = mpsc::sync_channel::<Option<IbusAction>>(1);
        if tx
            .try_send(WorkerCmd::Request {
                json_line: json_line.to_string(),
                timeout_ms,
                connect_if_needed,
                reply: Some(rep_tx),
            })
            .is_err()
        {
            // Worker queue is full (previous call still unwinding): never block UI thread!
            return None;
        }
        rep_rx
            .recv_timeout(Duration::from_millis(timeout_ms.max(20) as u64 + 25))
            .unwrap_or_default()
    }
}
