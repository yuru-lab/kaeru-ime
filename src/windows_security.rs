use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{Authorization::ConvertSidToStringSidW, *},
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

/// User scope for files, current interactive logon only for the input pipe.
pub(crate) fn process_sid(logon: bool) -> io::Result<String> {
    let mut user = [0usize; 32];
    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = std::os::windows::io::OwnedHandle::from_raw_handle(token);
        if GetTokenInformation(
            token.as_raw_handle(),
            if logon { TokenLogonSid } else { TokenUser },
            user.as_mut_ptr().cast(),
            size_of_val(&user) as u32,
            &mut 0,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let sid = if logon {
            let groups = &*user.as_ptr().cast::<TOKEN_GROUPS>();
            if groups.GroupCount != 1 {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            groups.Groups[0].Sid
        } else {
            (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid
        };
        let mut text = null_mut();
        if ConvertSidToStringSidW(sid, &mut text) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut len = 0;
        while *text.add(len) != 0 {
            len += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        LocalFree(text.cast());
        Ok(sid)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn vault_and_pipe_use_distinct_token_identities() {
        let user = super::process_sid(false)
            .expect("Unable to resolve the user SID from the process token");
        let logon = super::process_sid(true).expect("Run in an interactive Windows logon session");
        assert!(logon.starts_with("S-1-5-5-"));
        assert_ne!(user, logon);
    }
}
