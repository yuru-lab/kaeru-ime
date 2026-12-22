use super::*;
use std::{
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle},
    },
    path::PathBuf,
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{LocalFree, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE},
    Security::{Authorization::*, *},
    Storage::FileSystem::*,
};

fn wide(path: &Path) -> io::Result<Vec<u16>> {
    let mut value: Vec<_> = path.as_os_str().encode_wide().collect();
    if value.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    value.push(0);
    Ok(value)
}

struct Descriptor(PSECURITY_DESCRIPTOR);
impl Drop for Descriptor {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.0);
        }
    }
}

impl Descriptor {
    fn private() -> io::Result<Self> {
        let sid = crate::windows_security::process_sid(false)?;
        unsafe {
            let sddl = wide(Path::new(&format!("O:{sid}D:P(A;;FA;;;{sid})")))?;
            let mut descriptor = null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(descriptor))
        }
    }

    fn attrs(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0,
            bInheritHandle: 0,
        }
    }

    fn check(&self, file: &File, directory: bool) -> io::Result<()> {
        unsafe {
            let handle = file.as_raw_handle();
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            if GetFileInformationByHandle(handle, &mut info) == 0 {
                return Err(io::Error::last_os_error());
            }
            if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
                || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
                || (!directory && info.nNumberOfLinks != 1)
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let (mut user, mut owner, mut acl, mut raw, mut ace) =
                (null_mut(), null_mut(), null_mut(), null_mut(), null_mut());
            let error = GetSecurityInfo(
                handle,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                &mut acl,
                null_mut(),
                &mut raw,
            );
            if error != 0 {
                return Err(io::Error::from_raw_os_error(error as i32));
            }
            let _allocation = Descriptor(raw);
            if GetSecurityDescriptorOwner(self.0, &mut user, &mut 0) == 0
                || owner.is_null()
                || EqualSid(user, owner) == 0
                || acl.is_null()
                || (*acl).AceCount != 1
                || GetAce(acl, 0, &mut ace) == 0
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let allow = ace.cast::<ACCESS_ALLOWED_ACE>();
            if (*allow).Header.AceType != 0
                || (*allow).Mask != FILE_ALL_ACCESS
                || (*allow).Header.AceSize as u32 != 8 + GetLengthSid(user)
                || EqualSid(user, (&raw mut (*allow).SidStart).cast()) == 0
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        }
        Ok(())
    }
}

pub(super) struct Directory {
    path: PathBuf,
    descriptor: Descriptor,
    _pins: Vec<File>,
}

impl Directory {
    pub fn new(path: &Path) -> io::Result<Self> {
        let path = std::path::absolute(path)?;
        let descriptor = Descriptor::private()?;
        // Holding ancestors without FILE_SHARE_DELETE prevents replacing a checked directory.
        let mut pins = Vec::new();
        for part in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
            if part.parent().is_some()
                && unsafe { CreateDirectoryW(wide(part)?.as_ptr(), &descriptor.attrs()) } == 0
            {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::AlreadyExists {
                    return Err(error);
                }
            }
            let file = File::options()
                .access_mode(if part == path {
                    GENERIC_READ
                } else {
                    FILE_READ_ATTRIBUTES
                })
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(part)?;
            if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            if part == path {
                descriptor.check(&file, true)?;
            }
            pins.push(file);
        }
        Ok(Self {
            path,
            descriptor,
            _pins: pins,
        })
    }

    pub fn open(&self, name: &str, mode: Open) -> io::Result<File> {
        let (access, create) = match mode {
            Open::Read => (GENERIC_READ, OPEN_EXISTING),
            Open::New => (GENERIC_READ | GENERIC_WRITE, CREATE_NEW),
            Open::Lock => (GENERIC_READ | GENERIC_WRITE, OPEN_ALWAYS),
        };
        let path = wide(&self.path.join(name))?;
        let file = unsafe {
            let handle = CreateFileW(
                path.as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                &self.descriptor.attrs(),
                create,
                FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_WRITE_THROUGH,
                null_mut(),
            );
            if handle == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            File::from_raw_handle(handle)
        };
        self.descriptor.check(&file, false)?;
        Ok(file)
    }

    pub fn replace(&self, from: &str, to: &str) -> io::Result<()> {
        let from = wide(&self.path.join(from))?;
        let to = wide(&self.path.join(to))?;
        if unsafe {
            MoveFileExW(
                from.as_ptr(),
                to.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn remove(&self, name: &str) -> io::Result<()> {
        std::fs::remove_file(self.path.join(name))
    }
}

#[cfg(not(test))]
pub(super) fn delete_os_key(dir: &Directory, id: &str) -> Result<(), String> {
    match dir.remove(&format!("{id}.dpapi")) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(io_error(e)),
        _ => Ok(()),
    }
}

#[cfg(not(test))]
pub(super) fn os_key(
    dir: &Directory,
    id: &str,
    create: Option<&[u8]>,
) -> Result<Option<Vec<u8>>, String> {
    use std::ptr::null;
    use windows_sys::Win32::Security::Cryptography::*;
    use zeroize::Zeroize;
    let name = format!("{id}.dpapi");
    let mut wrapped = vec![];
    let bytes = if let Some(bytes) = create {
        bytes
    } else {
        let file = match dir.open(&name, Open::Read) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io_error(e)),
        };
        file.take(16385)
            .read_to_end(&mut wrapped)
            .map_err(io_error)?;
        if wrapped.is_empty() || wrapped.len() > 16384 {
            return Err(KEY_ERROR.into());
        }
        &wrapped
    };
    let blob = |bytes: &[u8]| CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let input = blob(bytes);
    let entropy = blob(id.as_bytes());
    let mut output = CRYPT_INTEGER_BLOB::default();
    // Only the interactive user can unwrap. No machine scope or UI.
    let data = unsafe {
        let ok = if create.is_some() {
            CryptProtectData(
                &input,
                null(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 || output.pbData.is_null() {
            return Err(KEY_ERROR.into());
        }
        let buffer = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let data = buffer.to_vec();
        buffer.zeroize();
        LocalFree(output.pbData.cast());
        data
    };
    if create.is_some() {
        let mut file = dir.open(&name, Open::New).map_err(io_error)?;
        file.write_all(&data)
            .and_then(|_| file.sync_all())
            .map_err(io_error)?;
        Ok(None)
    } else {
        Ok(Some(data))
    }
}
