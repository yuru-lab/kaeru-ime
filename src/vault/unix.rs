use super::*;
use rustix::fs::{mkdirat, openat, renameat, unlinkat, AtFlags, Mode, OFlags, CWD};
use std::os::unix::fs::MetadataExt;

pub(super) struct Directory(File);

fn private(file: &File, directory: bool) -> io::Result<()> {
    let meta = file.metadata()?;
    let kind = if directory {
        meta.is_dir()
    } else {
        meta.is_file() && meta.nlink() == 1
    };
    if !kind
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o7777 != if directory { 0o700 } else { 0o600 }
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

impl Directory {
    pub fn new(path: &Path) -> io::Result<Self> {
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW;
        let path = std::path::absolute(path)?;
        // macOS exposes system temp directories via /var and /tmp symlinks.
        #[cfg(target_os = "macos")]
        let path = if path.starts_with("/var") || path.starts_with("/tmp") {
            Path::new("/private").join(path.strip_prefix("/").unwrap())
        } else {
            path
        };
        let mut parent = File::from(openat(CWD, "/", flags, Mode::empty())?);
        for part in path.components().skip(1) {
            let std::path::Component::Normal(name) = part else {
                return Err(io::ErrorKind::InvalidInput.into());
            };
            let fd = match openat(&parent, name, flags, Mode::empty()) {
                Err(rustix::io::Errno::NOENT) => {
                    match mkdirat(&parent, name, Mode::RWXU) {
                        Ok(_) => parent.sync_all()?,
                        Err(rustix::io::Errno::EXIST) => (),
                        Err(e) => return Err(e.into()),
                    }
                    openat(&parent, name, flags, Mode::empty())?
                }
                other => other?,
            };
            parent = File::from(fd);
            let meta = parent.metadata()?;
            if meta.mode() & 0o1000 == 0
                && (meta.mode() & 0o002 != 0
                    || (meta.uid() != 0 && meta.uid() != rustix::process::geteuid().as_raw()))
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        }
        private(&parent, true)?;
        Ok(Self(parent))
    }

    pub fn open(&self, name: &str, mode: Open) -> io::Result<File> {
        let flags = match mode {
            Open::Read => OFlags::RDONLY,
            Open::Lock => OFlags::RDWR | OFlags::CREATE,
            Open::New => OFlags::RDWR | OFlags::CREATE | OFlags::EXCL,
        };
        let file = File::from(openat(
            &self.0,
            name,
            flags | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::RUSR | Mode::WUSR,
        )?);
        private(&file, false)?;
        Ok(file)
    }

    pub fn replace(&self, from: &str, to: &str) -> io::Result<()> {
        renameat(&self.0, from, &self.0, to)?;
        self.sync()
    }

    pub fn remove(&self, name: &str) -> io::Result<()> {
        Ok(unlinkat(&self.0, name, AtFlags::empty())?)
    }

    pub fn sync(&self) -> io::Result<()> {
        self.0.sync_all()
    }
}

#[cfg(all(target_os = "linux", not(test)))]
pub(super) fn os_key(
    _: &Directory,
    id: &str,
    create: Option<&[u8]>,
) -> Result<Option<Vec<u8>>, String> {
    use dbus_secret_service::{EncryptionType, SecretService};
    use std::collections::HashMap;

    let service = SecretService::connect_with_max_prompt_timeout(EncryptionType::Dh, 0)
        .map_err(|_| "Secret Service unavailable. Start the session keyring and retry.")?;
    let attributes = HashMap::from([("application", SERVICE), ("id", id)]);
    let found = service
        .search_items(attributes.clone())
        .map_err(|_| KEY_ERROR)?;
    if found.locked.len() + found.unlocked.len() > 1 {
        return Err("Multiple vault keys found. Resolve the duplicate Secret Service entries before retrying.".into());
    }
    let locked = "Secret Service is locked. Unlock the keyring and retry.";
    if !found.locked.is_empty() {
        return Err(locked.into());
    }
    if let Some(item) = found.unlocked.first() {
        if create.is_some() {
            return Err(INCOMPLETE.into());
        }
        return Ok(Some(item.get_secret().map_err(|_| KEY_ERROR)?));
    }
    if let Some(key) = create {
        let collection = service.get_default_collection().map_err(|_| KEY_ERROR)?;
        if collection.is_locked().map_err(|_| KEY_ERROR)? {
            return Err(locked.into());
        }
        collection
            .create_item(
                "Kaeru IME",
                attributes,
                key,
                false,
                "application/octet-stream",
            )
            .map_err(|_| KEY_ERROR)?;
    }
    Ok(None)
}

#[cfg(all(target_os = "macos", not(test)))]
pub(super) fn os_key(
    _: &Directory,
    id: &str,
    create: Option<&[u8]>,
) -> Result<Option<Vec<u8>>, String> {
    use security_framework::os::macos::keychain::SecKeychain;
    // The interaction setting is process-wide.
    static ACCESS: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _access = ACCESS.lock().map_err(|_| KEY_ERROR)?;
    let _interaction = SecKeychain::disable_user_interaction().map_err(|_| KEY_ERROR)?;
    let keychain = SecKeychain::default().map_err(|_| KEY_ERROR)?;
    if let Some(key) = create {
        keychain
            .add_generic_password(SERVICE, id, key)
            .map_err(|_| KEY_ERROR)?;
        return Ok(None);
    }
    match keychain.find_generic_password(SERVICE, id) {
        Ok((key, _)) => Ok(Some(key.to_vec())),
        Err(e) if e.code() == -25300 => Ok(None), // errSecItemNotFound
        Err(_) => Err(KEY_ERROR.into()),
    }
}
