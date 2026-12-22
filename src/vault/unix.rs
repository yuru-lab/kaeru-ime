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
const UNAVAILABLE: &str = "Secret Service unavailable. Start the session keyring and retry.";
#[cfg(all(target_os = "linux", not(test)))]
const LOCKED: &str = "Secret Service is locked. Unlock the keyring and retry.";
#[cfg(all(target_os = "macos", not(test)))]
const LOCKED: &str = "Keychain is locked. Unlock the login keychain and retry.";
#[cfg(all(target_os = "macos", not(test)))]
const UNSIGNED: &str =
    "This build has no Developer ID signature and cannot read a key made by another build. Use the released app.";
#[cfg(not(test))]
const NO_ANSWER: &str = "The OS key store did not return the vault key. Check the key store and retry.";
#[cfg(not(test))]
const NOT_DELETED: &str =
    "The old vault key could not be deleted, so nothing was changed. Unlock the OS key store and retry.";

#[cfg(all(target_os = "linux", not(test)))]
pub(super) fn delete_os_key(_: &Directory, id: &str) -> Result<(), String> {
    use dbus_secret_service::{EncryptionType, SecretService};
    let service = SecretService::connect_with_max_prompt_timeout(EncryptionType::Dh, 0)
        .map_err(|_| UNAVAILABLE)?;
    let found = service
        .search_items([("application", SERVICE), ("id", id)].into())
        .map_err(|_| NOT_DELETED)?;
    if !found.locked.is_empty() {
        return Err(LOCKED.into());
    }
    for item in found.unlocked {
        item.delete().map_err(|_| NOT_DELETED)?;
    }
    Ok(())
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
        .map_err(|_| UNAVAILABLE)?;
    let attributes = HashMap::from([("application", SERVICE), ("id", id)]);
    let found = service
        .search_items(attributes.clone())
        .map_err(|_| NO_ANSWER)?;
    if found.locked.len() + found.unlocked.len() > 1 {
        return Err("Multiple vault keys found. Resolve the duplicate Secret Service entries before retrying.".into());
    }
    if !found.locked.is_empty() {
        return Err(LOCKED.into());
    }
    if let Some(item) = found.unlocked.first() {
        if create.is_some() {
            return Err(INCOMPLETE.into());
        }
        return Ok(Some(item.get_secret().map_err(|_| NO_ANSWER)?));
    }
    // Some providers hide items while locked, so "not found" counts only in an unlocked store.
    let collection = service.get_default_collection().map_err(|_| UNAVAILABLE)?;
    if collection.is_locked().map_err(|_| NO_ANSWER)? {
        return Err(LOCKED.into());
    }
    if let Some(key) = create {
        collection
            .create_item(
                "Kaeru IME",
                attributes,
                key,
                false,
                "application/octet-stream",
            )
            .map_err(|_| NO_ANSWER)?;
    }
    Ok(None)
}

// The interaction setting is process-wide.
#[cfg(all(target_os = "macos", not(test)))]
static ACCESS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A locked keychain and a key owned by another app return the same error. Only the first recovers.
#[cfg(all(target_os = "macos", not(test)))]
fn keychain_unlocked() -> bool {
    #[link(name = "Security", kind = "framework")]
    extern "C" {
        fn SecKeychainGetStatus(keychain: *const std::ffi::c_void, status: *mut u32) -> i32;
    }
    let mut status = 0;
    // SAFETY: null selects the default keychain, and `status` outlives the call.
    let result = unsafe { SecKeychainGetStatus(std::ptr::null(), &mut status) };
    result == 0 && status & 1 != 0 // kSecUnlockStateStatus
}

/// Works on a key created by another app. `SecItemDelete` refuses those with errSecInvalidOwnerEdit.
#[cfg(all(target_os = "macos", not(test)))]
pub(super) fn delete_os_key(_: &Directory, id: &str) -> Result<(), String> {
    use security_framework::item::{ItemClass, ItemSearchOptions, Reference, SearchResult};
    use security_framework::os::macos::keychain::SecKeychain;
    let _access = ACCESS.lock().map_err(|_| NOT_DELETED)?;
    let _interaction = SecKeychain::disable_user_interaction().map_err(|_| NOT_DELETED)?;
    if !keychain_unlocked() {
        return Err(LOCKED.into());
    }
    let keychain = SecKeychain::default().map_err(|_| NOT_DELETED)?;
    let found = ItemSearchOptions::new()
        .keychains(std::slice::from_ref(&keychain))
        .class(ItemClass::generic_password())
        .service(SERVICE)
        .account(id)
        .load_refs(true)
        .search();
    match found {
        Err(e) if e.code() == -25300 => {} // errSecItemNotFound
        Err(_) => return Err(NOT_DELETED.into()),
        Ok(items) => {
            for item in items {
                if let SearchResult::Ref(Reference::KeychainItem(item)) = item {
                    item.delete();
                }
            }
        }
    }
    // `delete` reports nothing, so confirm that the key is gone.
    match keychain.find_generic_password(SERVICE, id) {
        Err(e) if e.code() == -25300 => Ok(()),
        _ => Err(NOT_DELETED.into()),
    }
}

/// The engine and settings app of a Developer ID build share their keys, so a refused key has no
/// other reader. An ad-hoc build may be refused a key that its own engine still uses.
#[cfg(all(target_os = "macos", not(test)))]
fn has_stable_signature() -> bool {
    use security_framework::os::macos::code_signing::{Flags, SecCode};
    let requirement = "anchor apple generic \
        and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
        and certificate leaf[field.1.2.840.113635.100.6.1.13] exists \
        and (identifier \"dev.kaeru.ime.engine\" or identifier \"dev.kaeru.ime.settings\")";
    requirement
        .parse()
        .and_then(|r| SecCode::for_self(Flags::NONE)?.check_validity(Flags::NONE, &r))
        .is_ok()
}

#[cfg(all(target_os = "macos", not(test)))]
pub(super) fn os_key(
    _: &Directory,
    id: &str,
    create: Option<&[u8]>,
) -> Result<Option<Vec<u8>>, String> {
    use security_framework::os::macos::keychain::SecKeychain;
    let _access = ACCESS.lock().map_err(|_| NO_ANSWER)?;
    let _interaction = SecKeychain::disable_user_interaction().map_err(|_| NO_ANSWER)?;
    let keychain = SecKeychain::default().map_err(|_| NO_ANSWER)?;
    if let Some(key) = create {
        keychain
            .add_generic_password(SERVICE, id, key)
            .map_err(|_| NO_ANSWER)?;
        return Ok(None);
    }
    match keychain.find_generic_password(SERVICE, id) {
        Ok((key, _)) => Ok(Some(key.to_vec())),
        Err(e) if e.code() == -25300 => Ok(None), // errSecItemNotFound
        Err(_) if !keychain_unlocked() => Err(LOCKED.into()),
        Err(e) if e.code() == -25293 && has_stable_signature() => Err(FOREIGN_KEY.into()), // errSecAuthFailed
        Err(e) if e.code() == -25293 => Err(UNSIGNED.into()),
        Err(_) => Err(NO_ANSWER.into()),
    }
}
