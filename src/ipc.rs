//! Linux/Unix child-process-only IPC: bounded frames over inherited pipes.
//! No listener, network address, or typed-input command-line argument exists here.
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const VERSION: u8 = 1;
pub const REQUEST: u8 = 1;
pub const CANCEL: u8 = 2;
pub const SHUTDOWN: u8 = 3;
pub const REQUEST_WITH_CONTEXT: u8 = 4;
pub const VERIFY_READING: u8 = 5;
pub const LATTICE_PATHS: u8 = 7;
pub const PREDICT: u8 = 8;
pub const RESPONSE: u8 = 0x80;
pub const MAX_MODEL_FRAME: usize = 65_536;
pub const MAX_MOZC_FRAME: usize = 512 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: u8,
    pub request_id: u64,
    pub payload: Vec<u8>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub request_id: u64,
    pub status: u32,
    pub elapsed_us: u64,
    pub text: String,
}

impl Frame {
    pub fn encode(&self, maximum: usize) -> Result<Vec<u8>, String> {
        let length = 12usize
            .checked_add(self.payload.len())
            .ok_or("frame length overflow")?;
        if length > maximum || length > u32::MAX as usize {
            return Err("outgoing IPC frame exceeds limit".into());
        }
        let mut bytes = Vec::with_capacity(length + 4);
        bytes.extend_from_slice(&(length as u32).to_le_bytes());
        bytes.extend_from_slice(&[VERSION, self.kind, 0, 0]);
        bytes.extend_from_slice(&self.request_id.to_le_bytes());
        bytes.extend_from_slice(&self.payload);
        Ok(bytes)
    }
    pub fn read(reader: &mut impl Read, maximum: usize) -> Result<Option<Self>, String> {
        let mut size = [0u8; 4];
        let mut offset = 0;
        while offset < 4 {
            match reader.read(&mut size[offset..]) {
                Ok(0) if offset == 0 => return Ok(None),
                Ok(0) => return Err("truncated IPC frame length".into()),
                Ok(n) => offset += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => return Err("IPC frame read failed".into()),
            }
        }
        let length = u32::from_le_bytes(size) as usize;
        if length < 12 || length > maximum {
            return Err("incoming IPC frame length is invalid".into());
        }
        let mut data = vec![0u8; length];
        reader
            .read_exact(&mut data)
            .map_err(|_| "truncated IPC frame")?;
        if data[0] != VERSION || data[2] != 0 || data[3] != 0 {
            return Err("unsupported IPC version or reserved bits".into());
        }
        Ok(Some(Self {
            kind: data[1],
            request_id: u64::from_le_bytes(data[4..12].try_into().unwrap()),
            payload: data[12..].to_vec(),
        }))
    }
    pub fn reply(self) -> Result<Reply, String> {
        if self.kind != RESPONSE || self.payload.len() < 12 {
            return Err("invalid IPC response envelope".into());
        }
        let status = u32::from_le_bytes(self.payload[..4].try_into().unwrap());
        if status > 5 {
            return Err("unknown worker status".into());
        }
        Ok(Reply {
            request_id: self.request_id,
            status,
            elapsed_us: u64::from_le_bytes(self.payload[4..12].try_into().unwrap()),
            text: String::from_utf8(self.payload[12..].to_vec())
                .map_err(|_| "worker output is not UTF-8")?,
        })
    }
}

#[cfg(unix)]
fn nonblocking(input: &impl std::os::fd::AsRawFd) -> Result<(), String> {
    // fcntl only changes this owned anonymous pipe's IO mode, not permissions.
    let fd = input.as_raw_fd();
    let current = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if current < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, current | libc::O_NONBLOCK) } < 0 {
        return Err("could not set private pipe IO mode".into());
    }
    Ok(())
}
#[cfg(not(unix))]
fn nonblocking<T>(_: &T) -> Result<(), String> {
    Ok(())
}

// Nonblocking read plus stop flag bounds cleanup even if a descendant keeps
// stdout open. Only our direct worker is killed; supported workers do not fork.
struct StoppableOutput {
    output: std::process::ChildStdout,
    stop: Arc<AtomicBool>,
}
impl Read for StoppableOutput {
    fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
        loop {
            if self.stop.load(Ordering::Acquire) {
                return Err(std::io::Error::other("worker reader stopped"));
            }
            match self.output.read(bytes) {
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    #[cfg(unix)]
                    {
                        use std::os::fd::AsRawFd;
                        let mut pfd = libc::pollfd {
                            fd: self.output.as_raw_fd(),
                            events: libc::POLLIN,
                            revents: 0,
                        };
                        unsafe {
                            libc::poll(&mut pfd, 1, 50);
                        }
                    }
                    #[cfg(not(unix))]
                    {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
                other => return other,
            }
        }
    }
}

pub struct LocalProcess {
    child: Child,
    input: Option<ChildStdin>,
    output: mpsc::Receiver<Result<Reply, String>>,
    reader: Option<JoinHandle<()>>,
    broken: Arc<AtomicBool>,
    maximum: usize,
    stop_reader: Arc<AtomicBool>,
}
impl LocalProcess {
    pub fn spawn(
        executable: &Path,
        args: &[OsString],
        maximum: usize,
        startup: Duration,
    ) -> Result<Self, String> {
        if !executable.is_file() {
            return Err("local worker executable missing".into());
        }
        let begin = Instant::now();
        let mut cmd = Command::new(executable);
        cmd.args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = loop {
            match cmd.spawn() {
                Ok(child) => break child,
                Err(e)
                    if e.kind() == std::io::ErrorKind::ExecutableFileBusy
                        && begin.elapsed() < startup =>
                {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(_) => return Err("local worker launch failed".into()),
            }
        };
        let input = child.stdin.take().ok_or("worker stdin unavailable")?;
        if let Err(e) = nonblocking(&input) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        let stdout = child.stdout.take().ok_or("worker stdout unavailable")?;
        if let Err(e) = nonblocking(&stdout) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        let stop_reader = Arc::new(AtomicBool::new(false));
        let mut stdout = StoppableOutput {
            output: stdout,
            stop: stop_reader.clone(),
        };
        let (tx, output) = mpsc::sync_channel(4);
        let broken = Arc::new(AtomicBool::new(false));
        let fault = broken.clone();
        let reader = std::thread::spawn(move || loop {
            let reply = match Frame::read(&mut stdout, maximum) {
                Ok(Some(f)) => f.reply(),
                Ok(None) => {
                    fault.store(true, Ordering::Release);
                    break;
                }
                Err(e) => Err(e),
            };
            let failed = reply.is_err();
            if tx.try_send(reply).is_err() {
                fault.store(true, Ordering::Release);
                break;
            }
            if failed {
                fault.store(true, Ordering::Release);
                break;
            }
        });
        let mut process = Self {
            child,
            input: Some(input),
            output,
            reader: Some(reader),
            broken,
            maximum,
            stop_reader,
        };
        let ready = process.receive(startup)?;
        match ready {
            Some(r) if r.request_id == 0 && r.status == 0 && r.text == "ready" => Ok(process),
            _ => {
                process.stop();
                Err("worker did not become ready".into())
            }
        }
    }
    pub fn pid(&self) -> u32 {
        self.child.id()
    }
    pub fn send(
        &mut self,
        kind: u8,
        request_id: u64,
        payload: Vec<u8>,
        timeout: Duration,
    ) -> Result<(), String> {
        if self.broken.load(Ordering::Acquire) {
            return Err("worker pipe is unavailable".into());
        }
        let data = Frame {
            kind,
            request_id,
            payload,
        }
        .encode(self.maximum)?;
        let deadline = Instant::now() + timeout;
        let mut offset = 0;
        while offset < data.len() {
            if Instant::now() >= deadline {
                self.broken.store(true, Ordering::Release);
                return Err("worker write deadline exceeded".into());
            }
            match self
                .input
                .as_mut()
                .ok_or("worker stdin closed")?
                .write(&data[offset..])
            {
                Ok(0) => {
                    self.broken.store(true, Ordering::Release);
                    return Err("worker input closed".into());
                }
                Ok(n) => offset += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1))
                }
                Err(_) => {
                    self.broken.store(true, Ordering::Release);
                    return Err("worker input failed".into());
                }
            }
        }
        Ok(())
    }
    pub fn receive(&mut self, timeout: Duration) -> Result<Option<Reply>, String> {
        match self.output.recv_timeout(timeout) {
            Ok(result) => result.map(Some),
            Err(mpsc::RecvTimeoutError::Timeout) if !self.broken.load(Ordering::Acquire) => {
                Ok(None)
            }
            Err(_) => Err("worker exited or violated the IPC protocol".into()),
        }
    }
    pub fn stop(&mut self) {
        self.stop_reader.store(true, Ordering::Release);
        self.input.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        self.broken.store(true, Ordering::Release);
    }
}
impl Drop for LocalProcess {
    fn drop(&mut self) {
        self.stop();
    }
}
pub fn args(values: &[&OsStr]) -> Vec<OsString> {
    values.iter().map(|v| v.to_os_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    #[test]
    fn frame_roundtrip() {
        let f = Frame {
            kind: REQUEST,
            request_id: 42,
            payload: b"synthetic".to_vec(),
        };
        let data = f.encode(100).unwrap();
        assert_eq!(Frame::read(&mut Cursor::new(data), 100).unwrap(), Some(f));
    }
    #[test]
    fn eof_is_distinct() {
        assert!(Frame::read(&mut Cursor::new(Vec::<u8>::new()), 100)
            .unwrap()
            .is_none());
        assert!(Frame::read(&mut Cursor::new(vec![1, 2]), 100).is_err());
    }
    #[test]
    fn refuses_oversize_before_allocation() {
        assert!(Frame::read(&mut Cursor::new(u32::MAX.to_le_bytes()), 100).is_err());
    }
    #[test]
    fn rejects_reserved_bits() {
        let mut data = Frame {
            kind: 1,
            request_id: 1,
            payload: vec![],
        }
        .encode(100)
        .unwrap();
        data[6] = 1;
        assert!(Frame::read(&mut Cursor::new(data), 100).is_err());
    }
    #[test]
    fn rejects_unknown_version() {
        let mut data = Frame {
            kind: 1,
            request_id: 1,
            payload: vec![],
        }
        .encode(100)
        .unwrap();
        data[4] = 2;
        assert!(Frame::read(&mut Cursor::new(data), 100).is_err());
    }
    #[test]
    fn rejects_short_response() {
        assert!(Frame {
            kind: RESPONSE,
            request_id: 1,
            payload: vec![]
        }
        .reply()
        .is_err());
    }
    #[test]
    fn response_has_status_and_id() {
        let mut payload = 0u32.to_le_bytes().to_vec();
        payload.extend(23u64.to_le_bytes());
        payload.extend("髪".as_bytes());
        let r = Frame {
            kind: RESPONSE,
            request_id: 8,
            payload,
        }
        .reply()
        .unwrap();
        assert_eq!(r.request_id, 8);
        assert_eq!(r.elapsed_us, 23);
        assert_eq!(r.text, "髪");
    }
}
