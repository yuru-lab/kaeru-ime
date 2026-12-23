//! OS-owned handoff between two copies of the same preinstalled executable.
use super::{worker_path, STOP};
use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authorization::*, *},
    Storage::FileSystem::*,
    System::{JobObjects::*, Pipes::*, RemoteDesktop::*, Threading::*},
    UI::{Shell::*, WindowsAndMessaging::*},
};

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}

pub(super) fn admin() -> bool {
    // SAFETY: shell32 reads only the calling process token.
    unsafe { IsUserAnAdmin() != 0 }
}

pub(super) fn single_session() -> bool {
    let (mut id, mut rows, mut count) = (0, null_mut(), 0);
    // SAFETY: WTS owns the returned array, which is used only until WTSFreeMemory.
    unsafe {
        if ProcessIdToSessionId(std::process::id(), &mut id) == 0
            || id == 0
            || WTSEnumerateSessionsW(null_mut(), 0, 1, &mut rows, &mut count) == 0
            || rows.is_null()
        {
            return false;
        }
        let sessions = std::slice::from_raw_parts(rows, count as usize);
        let ok = sessions
            .iter()
            .any(|s| s.SessionId == id && s.State == WTSActive)
            && sessions
                .iter()
                .all(|s| s.SessionId == id || s.SessionId == 0 || s.State == WTSListen);
        WTSFreeMemory(rows.cast());
        ok
    }
}

// Existing children retain this named kernel object even when the helper dies.
pub(super) fn job() -> Result<OwnedHandle, String> {
    let name = wide(r"Global\KaeruIME.Update");
    // SAFETY: the job handle has one owner. No breakaway or kill-on-close limits are set.
    unsafe {
        let job = CreateJobObjectW(null(), name.as_ptr());
        if job.is_null() {
            return Err(STOP.into());
        }
        let existing = GetLastError() == ERROR_ALREADY_EXISTS;
        let owner = OwnedHandle::from_raw_handle(job);
        if existing || AssignProcessToJobObject(job, GetCurrentProcess()) == 0 {
            return Err(STOP.into());
        }
        Ok(owner)
    }
}

pub(super) fn protected(path: &Path) -> bool {
    if !fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
    {
        return false;
    }
    let mut sd = null_mut();
    let mut owner = null_mut();
    let mut acl = null_mut();
    let mut installer = null_mut();
    let sid = wide("S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464");
    // SAFETY: the owner and ACEs refer into sd. The descriptor and TrustedInstaller
    // SID are allocated by Windows and both remain live until inspection completes.
    unsafe {
        if GetNamedSecurityInfoW(
            wide(path).as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut sd,
        ) != ERROR_SUCCESS
        {
            return false;
        }
        let trusted = |who: PSID, ti: PSID| {
            IsWellKnownSid(who, WinBuiltinAdministratorsSid) != 0
                || IsWellKnownSid(who, WinLocalSystemSid) != 0
                || EqualSid(who, ti) != 0
        };
        let safe = !acl.is_null()
            && !owner.is_null()
            && ConvertStringSidToSidW(sid.as_ptr(), &mut installer) != 0
            && trusted(owner, installer)
            && (0..(*acl).AceCount).all(|i| {
                let mut ace = null_mut();
                if GetAce(acl, u32::from(i), &mut ace) == 0 {
                    return false;
                }
                let header = &*ace.cast::<ACE_HEADER>();
                if header.AceType == 1 {
                    return true;
                }
                if header.AceType != 0
                    || usize::from(header.AceSize) < size_of::<ACCESS_ALLOWED_ACE>()
                {
                    return false;
                }
                let allow = ace.cast::<ACCESS_ALLOWED_ACE>();
                let sid = std::ptr::addr_of_mut!((*allow).SidStart).cast();
                (*allow).Mask
                    & !(FILE_GENERIC_READ | FILE_GENERIC_EXECUTE | GENERIC_READ | GENERIC_EXECUTE)
                    == 0
                    || trusted(sid, installer)
                    || (header.AceFlags & INHERIT_ONLY_ACE as u8 != 0
                        && IsWellKnownSid(sid, WinCreatorOwnerSid) != 0)
            });
        LocalFree(installer);
        LocalFree(sd);
        safe
    }
}

pub(super) fn tree(path: &Path) -> bool {
    protected(path)
        && (path.is_file()
            || fs::read_dir(path).is_ok_and(|mut files| {
                files.all(|entry| entry.is_ok_and(|file| tree(&file.path())))
            }))
}

fn name(token: &str) -> String {
    format!(r"\\.\pipe\KaeruIME.update.{token}")
}

fn listen(token: &str) -> Result<File, String> {
    let endpoint = wide(name(token));
    // SAFETY: the endpoint string lives through creation. File owns the returned handle.
    unsafe {
        let raw = CreateNamedPipeW(
            endpoint.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_REJECT_REMOTE_CLIENTS | PIPE_NOWAIT,
            1,
            65536,
            65536,
            0,
            null(),
        );
        if raw == INVALID_HANDLE_VALUE {
            return Err(STOP.into());
        }
        Ok(File::from_raw_handle(raw))
    }
}

pub(super) fn elevate(token: &str) -> Result<File, String> {
    let pipe = listen(token)?;
    let raw = pipe.as_raw_handle();
    let exe = wide(worker_path());
    let params = wide(format!("--kaeru-machine {} {token}", std::process::id()));
    let verb = wide("runas");
    let cwd = wide(r"C:\Windows\System32");
    // SAFETY: pointers refer to live nul-terminated strings. Both handles
    // are closed by their sole Rust owner. Keep the process handle until the PID check.
    unsafe {
        let mut request = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: verb.as_ptr(),
            lpFile: exe.as_ptr(),
            lpParameters: params.as_ptr(),
            lpDirectory: cwd.as_ptr(),
            ..Default::default()
        };
        if ShellExecuteExW(&mut request) == 0 || request.hProcess.is_null() {
            return Err("管理者の許可を確認できません。設定から再試行してください。".into());
        }
        let child = OwnedHandle::from_raw_handle(request.hProcess);
        let deadline = Instant::now() + Duration::from_secs(30);
        while ConnectNamedPipe(raw, null_mut()) == 0 {
            match GetLastError() {
                ERROR_PIPE_CONNECTED => break,
                ERROR_PIPE_LISTENING
                    if Instant::now() < deadline
                        && WaitForSingleObject(child.as_raw_handle(), 50) == WAIT_TIMEOUT => {}
                _ => return Err(STOP.into()),
            }
        }
        let mut pid = 0;
        if GetNamedPipeClientProcessId(raw, &mut pid) == 0
            || pid == 0
            || pid != GetProcessId(child.as_raw_handle())
            || SetNamedPipeHandleState(raw, &PIPE_WAIT, null(), null()) == 0
        {
            return Err(STOP.into());
        }
        Ok(pipe)
    }
}

pub(super) fn connect(pid: u32, token: &str) -> Result<File, String> {
    // Never allow the desktop pipe server to impersonate the elevated client.
    let pipe = File::options()
        .read(true)
        .write(true)
        .security_qos_flags(SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION)
        .open(name(token))
        .map_err(|_| STOP)?;
    let mut peer = 0;
    let mut image = [0u16; 512];
    let mut len = image.len() as u32;
    // SAFETY: pipe owns its handle and the process handle outlives the image query.
    unsafe {
        if GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut peer) == 0 || peer != pid {
            return Err(STOP.into());
        }
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return Err(STOP.into());
        }
        let process = OwnedHandle::from_raw_handle(handle);
        if QueryFullProcessImageNameW(process.as_raw_handle(), 0, image.as_mut_ptr(), &mut len) == 0
            || image[..len as usize] != worker_path().as_os_str().encode_wide().collect::<Vec<_>>()
        {
            return Err(STOP.into());
        }
    }
    Ok(pipe)
}

pub(super) fn notice(message: &str) {
    // SAFETY: both strings are nul-terminated for the duration of the modal call.
    unsafe {
        MessageBoxW(
            null_mut(),
            wide(message).as_ptr(),
            wide("Kaeru IME").as_ptr(),
            MB_ICONERROR,
        );
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Access {
    Drain,
    Install,
    Restore,
}

fn available(root: &Path, access: Access) -> bool {
    let files = ["kaeru-ime.exe", "kaeru_tsf.dll", "kaeru-settings.exe"];
    files
        .iter()
        .take(if access == Access::Drain { 2 } else { 3 })
        .all(|file| {
            let path = root.join(file);
            match path.symlink_metadata() {
                Err(e) => return access == Access::Restore && e.kind() == io::ErrorKind::NotFound,
                Ok(meta)
                    if !meta.is_file()
                        || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 =>
                {
                    return false
                }
                _ => {}
            }
            File::options()
                .read(true)
                .write(true)
                .share_mode(0)
                .open(path)
                .is_ok()
        })
}

pub(super) fn idle(root: &Path, access: Access) -> bool {
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        if available(root, access) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(150))
    }
}

pub(super) fn publish(source: &Path, dest: &Path) -> io::Result<()> {
    // SAFETY: source and destination are protected, same-volume paths.
    if unsafe {
        MoveFileExW(
            wide(source).as_ptr(),
            wide(dest).as_ptr(),
            MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

// A suspended desktop cannot leave an elevated helper blocked during a probe.
pub(super) struct Input<'a>(pub(super) &'a File);
impl Read for Input<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let deadline = Instant::now() + Duration::from_secs(150);
        let mut available = 0;
        loop {
            // SAFETY: the pipe is live, has exactly one reader and only returns a byte count.
            if unsafe {
                PeekNamedPipe(
                    self.0.as_raw_handle(),
                    null_mut(),
                    0,
                    null_mut(),
                    &mut available,
                    null_mut(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            if available > 0 {
                let n = buf.len().min(available as usize);
                return self.0.read(&mut buf[..n]);
            }
            if Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            thread::sleep(Duration::from_millis(2));
        }
    }
}

pub(super) fn no_children() -> bool {
    let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    // SAFETY: null selects our immediate job, populated by job() before any install.
    unsafe {
        QueryInformationJobObject(
            null_mut(),
            JobObjectBasicAccountingInformation,
            std::ptr::from_mut(&mut info).cast(),
            size_of_val(&info) as u32,
            null_mut(),
        ) != 0
            && info.ActiveProcesses == 1
    }
}

#[cfg(test)]
#[test]
fn admission_checks_each_open_binary_before_replacement() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for name in ["kaeru-ime.exe", "kaeru_tsf.dll", "kaeru-settings.exe"] {
        File::create_new(root.join(name)).unwrap();
    }
    let held = File::open(root.join("kaeru-settings.exe")).unwrap();
    assert!(
        idle(root, Access::Drain),
        "the initiating UI must survive until the engine drains"
    );
    assert!(
        !available(root, Access::Install),
        "busy Settings must prevent actual replacement"
    );
    drop(held);
    let dll = File::open(root.join("kaeru_tsf.dll")).unwrap();
    assert!(
        !available(root, Access::Drain),
        "a client holding the DLL must block handoff"
    );
    assert!(
        !available(root, Access::Restore),
        "restore must not replace a held DLL"
    );
    drop(dll);
    assert!(
        idle(root, Access::Install),
        "the released binaries are still busy, check for leaked handles"
    );
    fs::remove_file(root.join("kaeru-settings.exe")).unwrap();
    assert!(!available(root, Access::Install));
    assert!(
        available(root, Access::Restore),
        "interrupted replacement must permit restoration"
    );
}

#[cfg(test)]
#[test]
fn pipe_rejects_a_second_server_and_an_uninstalled_peer() {
    let token = format!("test-{}", std::process::id());
    let _server = listen(&token).expect("cannot bind the disposable update pipe");
    assert!(
        listen(&token).is_err(),
        "a second server stole this transaction"
    );
    assert!(
        connect(std::process::id(), &token).is_err(),
        "uninstalled caller passed the executable identity check"
    );
}
