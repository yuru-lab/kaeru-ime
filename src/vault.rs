//! One authenticated snapshot per purpose. Call outside key handling.
//! The lock inode is never replaced. It also remembers the vault and key IDs.
use chacha20poly1305::{
    aead::{Aead, Payload},
    KeyInit, XChaCha20Poly1305,
};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read, Seek, Write},
    path::Path,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
#[cfg(all(unix, not(test)))]
use unix::{delete_os_key, os_key};
#[cfg(unix)]
use unix::Directory;
#[cfg(all(windows, not(test)))]
use windows::{delete_os_key, os_key};
#[cfg(windows)]
use windows::Directory;
#[cfg(test)]
mod tests;

#[cfg(all(unix, not(test)))]
const SERVICE: &str = "org.kaeru-ime.vault";
const KEY_ERROR: &str =
    "Vault key unavailable or changed. Unlock the original OS key store and retry.";
const FOREIGN_KEY: &str = "Vault key belongs to another version of the app and cannot be read. Recreate the vault.";
const INCOMPLETE: &str = "Vault file, lock and OS key do not match. Preserve the files and restore the complete profile.";
const INVALID: &str =
    "Vault format or authentication failed. Restore the original file and key before retrying.";
pub const REVOKED: &str = "Save authorization expired. Reload the current profile before retrying.";
const READABLE: &str = "Vault can be read, so it was not recreated. Reopen the screen.";
const CHANGED: &str = "Vault state changed before it was recreated. Reopen the screen.";
const LIMIT: usize = 64 * 1024 * 1024;
const HEADER: usize = 95;
const TAG: usize = 16;

enum Open {
    Read,
    Lock,
    New,
}

fn io_error(e: io::Error) -> String {
    format!("Vault I/O failed ({:?}). Check private directory ownership, permissions and free space, then retry.", e.kind())
}

fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes)
        .map_err(|_| "OS randomness unavailable. Check the system and retry.")?;
    Ok(bytes)
}

fn slot(path: &Path) -> Result<String, String> {
    let parent = path
        .parent()
        .ok_or(INVALID)?
        .canonicalize()
        .map_err(io_error)?;
    let absolute = parent.join(path.file_name().ok_or(INVALID)?);
    Ok(format!(
        "{:x}",
        Sha256::digest(absolute.as_os_str().as_encoded_bytes())
    ))
}

struct Snapshot {
    dir: Directory,
    name: &'static str,
    purpose: u8,
    slot: String,
    lock: File,
    ids: [u8; 32],
    generation: u64,
    data: Option<Vec<u8>>,
    secret: Option<Zeroizing<Vec<u8>>>,
}

impl Snapshot {
    fn load(path: &Path) -> Result<Self, String> {
        let mut snapshot = Self::lock(path)?;
        snapshot.open()?;
        Ok(snapshot)
    }

    fn lock(path: &Path) -> Result<Self, String> {
        let (name, purpose) = match path.file_name().and_then(|x| x.to_str()) {
            Some("settings") => ("settings", 1),
            Some("learning") => ("learning", 2),
            _ => return Err("Unknown vault purpose. Use the settings or learning file.".into()),
        };
        let dir = Directory::new(path.parent().ok_or(INVALID)?).map_err(io_error)?;
        let lock = dir
            .open(&format!("{name}.lock"), Open::Lock)
            .map_err(io_error)?;
        let deadline = Instant::now() + Duration::from_millis(250);
        loop {
            match lock.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err("Vault still in use after 250 ms. Retry after the other operation finishes.".into());
                    }
                    std::thread::sleep(remaining.min(Duration::from_millis(5)));
                }
                Err(std::fs::TryLockError::Error(e)) => return Err(io_error(e)),
            }
        }
        Ok(Self {
            dir,
            name,
            purpose,
            slot: slot(path)?,
            lock,
            ids: [0; 32],
            generation: 0,
            data: None,
            secret: None,
        })
    }

    fn open(&mut self) -> Result<(), String> {
        let marker = self.lock.metadata().map_err(io_error)?.len();
        let file = match self.dir.open(self.name, Open::Read) {
            Ok(file) if marker == 32 => file,
            Ok(_) => return Err(INCOMPLETE.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if marker != 0 {
                    return Err(INCOMPLETE.into());
                }
                return Ok(());
            }
            Err(e) => return Err(io_error(e)),
        };
        self.lock.read_exact(&mut self.ids).map_err(io_error)?;
        let secret = Zeroizing::new(os_key(&self.dir, &self.slot, None)?.ok_or(KEY_ERROR)?);
        let (generation, data) = self.decrypt(file, &secret)?;
        self.secret = Some(secret);
        self.generation = generation;
        self.data = Some(data);
        Ok(())
    }

    /// A locked key store, a busy lock or failed I/O may recover, so they return their own error.
    fn damage(&mut self) -> Result<Damage, String> {
        match self.open() {
            // An interrupted recreation leaves an empty store that must be finished.
            Ok(()) if self.generation == 0 => Ok(Damage::Unreadable),
            Ok(()) => Err(READABLE.into()),
            Err(e) if e == FOREIGN_KEY => Ok(Damage::Lost),
            Err(e) if [KEY_ERROR, INCOMPLETE, INVALID].contains(&e.as_str()) => {
                Ok(Damage::Unreadable)
            }
            Err(e) => Err(e),
        }
    }

    fn for_write(path: &Path) -> Result<Self, String> {
        let snapshot = Self::load(path)?;
        // A crash can leave an OS key before the first marker is durable.
        if snapshot.generation == 0
            && os_key(&snapshot.dir, &snapshot.slot, None)?
                .map(Zeroizing::new)
                .is_some()
        {
            return Err(INCOMPLETE.into());
        }
        Ok(snapshot)
    }

    fn decrypt(&self, mut file: File, secret: &[u8]) -> Result<(u64, Vec<u8>), String> {
        let mut header = [0; HEADER];
        file.read_exact(&mut header).map_err(|_| INVALID)?;
        let generation = u64::from_le_bytes(header[55..63].try_into().unwrap());
        let size = u64::from_le_bytes(header[63..71].try_into().unwrap());
        if &header[..6] != b"KIME\x01\0"
            || header[6] != self.purpose
            || header[7..39] != self.ids
            || generation == 0
            || !(TAG as u64..=(LIMIT + TAG) as u64).contains(&size)
            || file.metadata().map_err(io_error)?.len() != HEADER as u64 + size
        {
            return Err(INVALID.into());
        }
        let mut ciphertext = vec![0; size as usize];
        file.read_exact(&mut ciphertext).map_err(io_error)?;
        let data = XChaCha20Poly1305::new_from_slice(secret)
            .map_err(|_| KEY_ERROR)?
            .decrypt(
                (&header[71..]).into(),
                Payload {
                    msg: &ciphertext,
                    aad: &header,
                },
            )
            .map_err(|_| INVALID)?;
        Ok((generation, data))
    }

    fn publish(&mut self, data: &[u8], allowed: impl FnOnce() -> bool) -> Result<(), String> {
        if data.len() > LIMIT {
            return Err(
                "Vault exceeds the 64 MiB limit. Reduce the profile size and retry.".into(),
            );
        }
        let generation = self.generation.checked_add(1).ok_or(INVALID)?;
        let secret = match self.secret.take() {
            Some(key) => key,
            None => {
                self.ids = random()?;
                Zeroizing::new(random::<32>()?.to_vec())
            }
        };
        let mut header = [0; HEADER];
        header[..6].copy_from_slice(b"KIME\x01\0");
        header[6] = self.purpose;
        header[7..39].copy_from_slice(&self.ids);
        header[39..55].copy_from_slice(&random::<16>()?);
        header[55..63].copy_from_slice(&generation.to_le_bytes());
        header[63..71].copy_from_slice(&((data.len() + TAG) as u64).to_le_bytes());
        header[71..].copy_from_slice(&random::<24>()?);
        let ciphertext = XChaCha20Poly1305::new_from_slice(&secret)
            .map_err(|_| KEY_ERROR)?
            .encrypt(
                (&header[71..]).into(),
                Payload {
                    msg: data,
                    aad: &header,
                },
            )
            .map_err(|_| INVALID)?;

        let temp = format!(
            ".{:032x}.tmp",
            u128::from_le_bytes(header[39..55].try_into().unwrap())
        );
        let mut file = self.dir.open(&temp, Open::New).map_err(io_error)?;
        let publish = || -> Result<(), String> {
            file.write_all(&header)
                .and_then(|_| file.write_all(&ciphertext))
                .and_then(|_| file.sync_all())
                .and_then(|_| file.rewind())
                .map_err(io_error)?;
            let (version, verified) = self.decrypt(file, &secret)?;
            if version != generation || verified != data {
                return Err(INVALID.into());
            }
            if self.generation == 0 {
                os_key(&self.dir, &self.slot, Some(&secret))?;
                self.lock
                    .write_all(&self.ids)
                    .and_then(|_| self.lock.sync_all())
                    .map_err(io_error)?;
                #[cfg(unix)]
                self.dir.sync().map_err(io_error)?;
            }
            let current = Zeroizing::new(os_key(&self.dir, &self.slot, None)?.ok_or(KEY_ERROR)?);
            if secret != current {
                return Err(KEY_ERROR.into());
            }
            if !allowed() {
                return Err(REVOKED.into());
            }
            self.dir.replace(&temp, self.name).map_err(io_error)
        };
        if let Err(err) = publish() {
            if let Err(e) = self.dir.remove(&temp) {
                if e.kind() != io::ErrorKind::NotFound {
                    return Err(format!(
                        "{err} Encrypted staging file cleanup also failed. Check permissions."
                    ));
                }
            }
            return Err(err);
        }
        self.secret = Some(secret);
        self.generation = generation;
        Ok(())
    }
}

pub(crate) fn with_snapshot<T>(
    path: &Path,
    f: impl FnOnce(Option<&[u8]>, u64) -> Result<T, String>,
) -> Result<T, String> {
    let snapshot = Snapshot::load(path)?;
    f(snapshot.data.as_deref(), snapshot.generation)
}

pub fn read(path: &Path) -> Result<Option<Vec<u8>>, String> {
    Ok(Snapshot::load(path)?.data)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Damage {
    /// The key belongs to another version of the app. Nothing the user can do restores it.
    Lost,
    /// The files or key do not match. A backup might still restore them, so ask first.
    Unreadable,
}

/// `None` if the vault is readable or may recover by itself.
pub(crate) fn damage(path: &Path) -> Option<Damage> {
    Snapshot::lock(path).and_then(|mut s| s.damage()).ok()
}

/// Permanently discard an unreadable vault, then store `initial` under a new key.
/// Every step can be interrupted: the store stays unreadable or empty, and a retry finishes it.
/// `Lost` is recreated without a question, so it must still be `Lost` under the lock.
pub(crate) fn recreate(path: &Path, expected: Damage, initial: &[u8]) -> Result<(), String> {
    let mut snapshot = Snapshot::lock(path)?;
    if snapshot.damage()? != Damage::Lost && expected == Damage::Lost {
        return Err(CHANGED.into());
    }
    // The key goes first. If the key store refuses, the files are still intact.
    delete_os_key(&snapshot.dir, &snapshot.slot)?;
    match snapshot.dir.remove(snapshot.name) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(io_error(e)),
        _ => {}
    }
    snapshot
        .lock
        .set_len(0)
        .and_then(|_| snapshot.lock.rewind())
        .and_then(|_| snapshot.lock.sync_all())
        .map_err(io_error)?;
    #[cfg(unix)]
    snapshot.dir.sync().map_err(io_error)?;
    snapshot.publish(initial, || true)
}

#[cfg(test)]
fn write(path: &Path, data: &[u8]) -> Result<(), String> {
    Snapshot::for_write(path)?.publish(data, || true)
}

pub fn update<T>(
    path: &Path,
    f: impl FnOnce(Option<&[u8]>) -> Result<(Vec<u8>, T), String>,
) -> Result<T, String> {
    update_then(path, f, || Ok(()))
}

/// The snapshot is committed even if its companion bootstrap step fails.
pub(crate) fn update_then<T>(
    path: &Path,
    f: impl FnOnce(Option<&[u8]>) -> Result<(Vec<u8>, T), String>,
    after: impl FnOnce() -> Result<(), String>,
) -> Result<T, String> {
    let mut snapshot = Snapshot::for_write(path)?;
    let (data, result) = f(snapshot.data.as_deref())?;
    snapshot.publish(&data, || true)?;
    after()?;
    Ok(result)
}

/// Only the empty baseline may be committed during blocking first-time key enrollment.
pub fn update_if<T>(
    path: &Path,
    baseline: &[u8],
    f: impl FnOnce(Option<&[u8]>) -> Result<(Vec<u8>, T), String>,
    allowed: impl Fn() -> bool,
) -> Result<T, String> {
    let mut snapshot = Snapshot::for_write(path)?;
    let (data, result) = f(snapshot.data.as_deref())?;
    if snapshot.generation == 0 {
        if !allowed() {
            return Err(REVOKED.into());
        }
        snapshot.publish(baseline, || true)?;
    }
    snapshot.publish(&data, allowed)?;
    Ok(result)
}

#[cfg(test)]
static KEYS: std::sync::Mutex<std::collections::BTreeMap<String, Vec<u8>>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

#[cfg(test)]
fn os_key(_: &Directory, slot: &str, create: Option<&[u8]>) -> Result<Option<Vec<u8>>, String> {
    let mut keys = KEYS.lock().unwrap();
    if let Some(key) = create {
        if keys.contains_key(slot) {
            return Err(INCOMPLETE.into());
        }
        keys.insert(slot.to_string(), key.to_vec());
        return Ok(None);
    }
    match keys.get(slot) {
        Some(key) if key == b"foreign" => Err(FOREIGN_KEY.into()),
        Some(key) if key == b"locked" => Err("locked".into()),
        key => Ok(key.cloned()),
    }
}

#[cfg(test)]
fn delete_os_key(_: &Directory, slot: &str) -> Result<(), String> {
    let mut keys = KEYS.lock().unwrap();
    if keys.get(slot).is_some_and(|key| key == b"undeletable") {
        return Err("refused".into());
    }
    keys.remove(slot);
    Ok(())
}
