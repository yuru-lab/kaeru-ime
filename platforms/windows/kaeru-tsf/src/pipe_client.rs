//! Lightweight Windows Named Pipe client connecting `kaeru_tsf.dll` to `kaeru-ime.exe tsf-server`.
//!
//! Uses short non-blocking connect timeout so a stopped server NEVER freezes any Windows app.
use serde::{Deserialize, Serialize};
use std::os::windows::ffi::OsStrExt;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_NONE, OPEN_EXISTING,
};
use windows::Win32::System::Pipes::WaitNamedPipeW;

const PIPE_NAME: &str = r"\\.\pipe\kaeru-ime-v2";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PreeditSpan {
    pub text: String,
    pub focused: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PreeditView {
    pub visible: bool,
    pub text: String,
    pub cursor_chars: u32,
    #[serde(default)]
    pub spans: Vec<PreeditSpan>,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LookupView {
    pub visible: bool,
    pub page_size: u32,
    pub cursor_pos: u32,
    #[serde(default = "default_true")]
    pub cursor_visible: bool,
    #[serde(default)]
    pub candidates: Vec<String>,
    #[serde(default)]
    pub phase: String,
    #[serde(default)]
    pub detail: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct IbusAction {
    #[serde(default)]
    pub context_id: String,
    #[serde(default)]
    pub composition_id: u64,
    #[serde(default)]
    pub handled: bool,
    #[serde(default)]
    pub delete_surrounding_chars: usize,
    pub commit_text: Option<String>,
    #[serde(default)]
    pub preedit: PreeditView,
    #[serde(default)]
    pub lookup: LookupView,
    pub poll_after_ms: Option<u32>,
    #[serde(default)]
    pub state: kaeru_engine::InputStateSync,
}

pub struct PipeClient {
    handle: HANDLE,
    read_buf: Vec<u8>,
}

impl Default for PipeClient {
    fn default() -> Self {
        Self {
            handle: INVALID_HANDLE_VALUE,
            read_buf: Vec::with_capacity(4096),
        }
    }
}

impl Drop for PipeClient {
    fn drop(&mut self) {
        self.disconnect();
    }
}

impl PipeClient {
    pub fn disconnect(&mut self) {
        if self.handle != INVALID_HANDLE_VALUE && !self.handle.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
            self.handle = INVALID_HANDLE_VALUE;
        }
        self.read_buf.clear();
    }

    fn ensure_connected(&mut self) -> bool {
        if self.handle != INVALID_HANDLE_VALUE && !self.handle.is_invalid() {
            return true;
        }
        let wide: Vec<u16> = std::ffi::OsStr::new(PIPE_NAME)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let _ = WaitNamedPipeW(PCWSTR(wide.as_ptr()), 40);
            match CreateFileW(
                PCWSTR(wide.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                HANDLE::default(),
            ) {
                Ok(h) if !h.is_invalid() => {
                    self.handle = h;
                    true
                }
                _ => false,
            }
        }
    }

    pub fn is_server_reachable(&mut self) -> bool {
        self.ensure_connected()
    }

    pub fn send_request(&mut self, json_line: &str) -> Option<IbusAction> {
        for _attempt in 0..2 {
            if !self.ensure_connected() {
                return None;
            }
            let mut payload = Vec::with_capacity(json_line.len() + 1);
            payload.extend_from_slice(json_line.as_bytes());
            payload.push(b'\n');

            if !self.write_all(&payload) {
                self.disconnect();
                continue;
            }
            if let Some(line) = self.read_line() {
                if let Ok(act) = serde_json::from_str::<IbusAction>(&line) {
                    return Some(act);
                }
                return None;
            }
            self.disconnect();
        }
        None
    }

    fn write_all(&mut self, mut data: &[u8]) -> bool {
        while !data.is_empty() {
            let mut written = 0u32;
            let ok = unsafe { WriteFile(self.handle, Some(data), Some(&mut written), None).is_ok() };
            if !ok || written == 0 {
                return false;
            }
            data = &data[written as usize..];
        }
        true
    }

    fn read_line(&mut self) -> Option<String> {
        let mut tmp = [0u8; 4096];
        loop {
            if let Some(nl) = self.read_buf.iter().position(|&b| b == b'\n') {
                let raw: Vec<u8> = self.read_buf.drain(..=nl).collect();
                return String::from_utf8(raw).ok();
            }
            let mut nread = 0u32;
            let ok = unsafe { ReadFile(self.handle, Some(&mut tmp), Some(&mut nread), None).is_ok() };
            if !ok || nread == 0 {
                return None;
            }
            self.read_buf.extend_from_slice(&tmp[..nread as usize]);
            if self.read_buf.len() > 256 * 1024 {
                self.read_buf.clear();
                return None;
            }
        }
    }
}
