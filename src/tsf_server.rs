//! Windows Named Pipe server (`\\.\pipe\kaeru-ime-v2`) powering the native Windows TSF IME DLL (`kaeru_tsf.dll`).
//!
//! Architecture (2-process isolation, identical to Mozc / Google Japanese Input):
//! - `kaeru_tsf.dll` runs ultra-lightweight inside every Windows app (Notepad, Chrome, VS Code, UWP).
//! - This single resident server holds the Pure Rust v2 neural model (`kaeru-v2-20m`: `explorer.k3`,
//!   `charlm.kclm`, and read-only `.klex` lexicons) and shares one `IbusBridge` (with per-window `context_id` isolation!)
//!   across all connected applications in the same Windows logon session.
use crate::diag_log::{log, Cause, IpcOp, LogEvent};
use crate::ibus::IbusBridge;

fn ipc_failed(op: IpcOp, cause: Cause) -> Cause {
    log(LogEvent::Ipc {
        op,
        cause: Some(cause),
    });
    cause
}

#[cfg(windows)]
fn installed() -> bool {
    let Ok(exe) = std::env::current_exe() else { return true };
    exe == std::path::Path::new(r"C:\ProgramData\KaeruIME\kaeru-ime.exe")
}

#[cfg(windows)]
pub fn pending() -> bool {
    installed() && std::path::Path::new(r"C:\Program Files\KaeruIME Updater\pending")
            .try_exists().unwrap_or(true)
}

#[cfg(windows)]
pub fn run_tsf_pipe_server(bridge: IbusBridge) -> Result<(), Cause> {
    use crate::diag_log::Op;
    use crate::ibus::{request_failed, PipeSession};
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::{Arc, Mutex};

    type Handle = isize;
    const INVALID_HANDLE_VALUE: Handle = -1;
    const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;
    const PIPE_TYPE_BYTE: u32 = 0x0000_0000;
    const PIPE_READMODE_BYTE: u32 = 0x0000_0000;
    const PIPE_WAIT: u32 = 0x0000_0000;
    const PIPE_UNLIMITED_INSTANCES: u32 = 255;
    const ERROR_PIPE_CONNECTED: i32 = 535;
    const SDDL_REVISION_1: u32 = 1;

    #[repr(C)]
    struct SecurityAttributes {
        n_length: u32,
        lp_security_descriptor: *mut c_void,
        b_inherit_handle: i32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateNamedPipeW(
            lp_name: *const u16,
            dw_open_mode: u32,
            dw_pipe_mode: u32,
            n_max_instances: u32,
            n_out_buffer_size: u32,
            n_in_buffer_size: u32,
            n_default_time_out: u32,
            lp_security_attributes: *mut SecurityAttributes,
        ) -> Handle;
        fn ConnectNamedPipe(h_named_pipe: Handle, lp_overlapped: *mut c_void) -> i32;
        fn DisconnectNamedPipe(h_named_pipe: Handle) -> i32;
        fn ReadFile(
            h_file: Handle,
            lp_buffer: *mut u8,
            n_number_of_bytes_to_read: u32,
            lp_number_of_bytes_read: *mut u32,
            lp_overlapped: *mut c_void,
        ) -> i32;
        fn WriteFile(
            h_file: Handle,
            lp_buffer: *const u8,
            n_number_of_bytes_to_write: u32,
            lp_number_of_bytes_written: *mut u32,
            lp_overlapped: *mut c_void,
        ) -> i32;
        fn CloseHandle(h_object: Handle) -> i32;
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            string_security_descriptor: *const u16,
            string_sd_revision: u32,
            security_descriptor: *mut *mut c_void,
            security_descriptor_size: *mut u32,
        ) -> i32;
    }

    fn to_wide_nul(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn write_all_pipe(handle: Handle, mut data: &[u8]) -> Result<(), Cause> {
        while !data.is_empty() {
            let mut written: u32 = 0;
            let ok = unsafe {
                WriteFile(
                    handle,
                    data.as_ptr(),
                    data.len().min(65536) as u32,
                    &mut written,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(ipc_failed(
                    IpcOp::Write,
                    Cause::from_io(&io::Error::last_os_error()),
                ));
            }
            if written == 0 {
                return Err(ipc_failed(IpcOp::Write, Cause::WriteZero));
            }
            data = &data[written as usize..];
        }
        Ok(())
    }

    let bridge = Arc::new(Mutex::new(bridge));
    const PIPE: &str = r"\\.\pipe\kaeru-ime-v2";
    let pipe_name = to_wide_nul(PIPE);
    if pending() {
        return Err(Cause::ResourceBusy);
    }
    use windows_sys::Win32::{
        Storage::FileSystem::FILE_FLAG_FIRST_PIPE_INSTANCE, System::Pipes::PIPE_REJECT_REMOTE_CLIENTS,
    };
    let logon = crate::windows_security::process_sid(true)
        .map_err(|e| ipc_failed(IpcOp::Security, Cause::from_io(&e)))?;
    let sddl = to_wide_nul(&format!("D:P(A;;GA;;;{logon})S:(ML;;NW;;;LW)"));

    let mut ready = false;
    let mut connection = 0;
    loop {
        let mut sd: *mut c_void = std::ptr::null_mut();
        let sd_ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                std::ptr::null_mut(),
            )
        };
        if sd_ok == 0 {
            return Err(ipc_failed(IpcOp::Security, Cause::from_io(&io::Error::last_os_error())));
        }
        let mut sa = SecurityAttributes {
            n_length: std::mem::size_of::<SecurityAttributes>() as u32,
            lp_security_descriptor: sd,
            b_inherit_handle: 0,
        };
        let handle = unsafe {
            CreateNamedPipeW(
                pipe_name.as_ptr(),
                PIPE_ACCESS_DUPLEX | if ready { 0 } else { FILE_FLAG_FIRST_PIPE_INSTANCE },
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                65536,
                65536,
                0,
                &mut sa,
            )
        };
        // LocalFree can overwrite the pipe creation error.
        let create_error = (handle == INVALID_HANDLE_VALUE).then(io::Error::last_os_error);
        if !sd.is_null() {
            unsafe {
                LocalFree(sd);
            }
        }
        if let Some(e) = create_error {
            return Err(ipc_failed(IpcOp::Create, Cause::from_io(&e)));
        }
        if !ready {
            log(LogEvent::Ready);
            ready = true;
            if installed() {
                // Wake ConnectNamedPipe without interrupting any connected application.
                let clients = Arc::downgrade(&bridge);
                std::thread::spawn(move || {
                    use std::os::windows::fs::OpenOptionsExt;
                    use std::time::Duration;
                    while clients.strong_count() != 0 {
                        std::thread::sleep(Duration::from_millis(500));
                        if clients.strong_count() == 1 && pending() {
                            let _wake = std::fs::File::options().read(true).write(true)
                                .security_qos_flags(windows_sys::Win32::Storage::FileSystem::SECURITY_IDENTIFICATION)
                                .open(PIPE);
                            std::thread::sleep(Duration::from_millis(100));
                        }
                    }
                });
            }
        }

        let connected = unsafe { ConnectNamedPipe(handle, std::ptr::null_mut()) };
        if connected == 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() != Some(ERROR_PIPE_CONNECTED) {
                ipc_failed(IpcOp::Connect, Cause::from_io(&e));
                unsafe {
                    CloseHandle(handle);
                }
                continue;
            }
        }
        if pending() {
            unsafe { CloseHandle(handle) };
            if Arc::strong_count(&bridge) == 1
                && bridge.lock().is_ok_and(|mut b| b.ready_for_update()) {
                return Ok(());
            }
            continue;
        }
        log(LogEvent::Ipc {
            op: IpcOp::Connect,
            cause: None,
        });

        let bridge_clone = Arc::clone(&bridge);
        connection += 1;
        let session = PipeSession::new(connection);
        std::thread::spawn(move || {
            let mut acc: Vec<u8> = Vec::with_capacity(1024);
            let mut buf = [0u8; 4096];
            'client: loop {
                let mut read_bytes: u32 = 0;
                let ok = unsafe {
                    ReadFile(
                        handle,
                        buf.as_mut_ptr(),
                        buf.len() as u32,
                        &mut read_bytes,
                        std::ptr::null_mut(),
                    )
                };
                if ok == 0 {
                    ipc_failed(IpcOp::Read, Cause::from_io(&io::Error::last_os_error()));
                    break;
                }
                if read_bytes == 0 {
                    break;
                }
                acc.extend_from_slice(&buf[..read_bytes as usize]);
                while let Some(nl) = acc.iter().position(|&b| b == b'\n') {
                    let raw_line: Vec<u8> = acc.drain(..=nl).collect();
                    let text = match std::str::from_utf8(&raw_line) {
                        Ok(s) => s.trim(),
                        Err(_) => {
                            request_failed(Op::Parse, Cause::InvalidCommand);
                            continue;
                        }
                    };
                    if text.is_empty() {
                        continue;
                    }
                    let resp_line = {
                        let Ok(mut guard) = bridge_clone.lock() else {
                            request_failed(Op::Read, Cause::BridgePoisoned);
                            break 'client;
                        };
                        match session.dispatch(&mut guard, text) {
                            Ok(Some(val)) => format!("{val}\n"),
                            Ok(None) => {
                                let _ = write_all_pipe(handle, b"{\"type\":\"shutdown\"}\n");
                                break 'client;
                            }
                            Err((_, e)) => {
                                format!("{}\n", serde_json::json!({"type": "error", "error": e}))
                            }
                        }
                    };
                    if write_all_pipe(handle, resp_line.as_bytes()).is_err() {
                        break 'client;
                    }
                }
                if acc.len() > 32 * 1024 {
                    request_failed(Op::Read, Cause::LineTooLong);
                    acc.clear();
                }
            }
            if let Ok(mut guard) = bridge_clone.lock() {
                session.disconnect(&mut guard);
            }
            let disconnected = unsafe { DisconnectNamedPipe(handle) };
            let cause = (disconnected == 0).then(|| Cause::from_io(&io::Error::last_os_error()));
            unsafe { CloseHandle(handle) };
            log(LogEvent::Ipc {
                op: IpcOp::Disconnect,
                cause,
            });
        });
    }
}

#[cfg(not(windows))]
pub fn run_tsf_pipe_server(_bridge: IbusBridge) -> Result<(), Cause> {
    Err(ipc_failed(IpcOp::Create, Cause::UnsupportedPlatform))
}
