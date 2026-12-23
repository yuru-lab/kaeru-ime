//! Machine-wide clients share one inode across dpkg replacements.
use super::{fs, inspect, io, File, MetadataExt, OpenOptionsExt, Path, Read};

const STATE: &str = "/var/lib/kaeru-ime";
pub(crate) const IME: &str = "/usr/lib/kaeru-ime/kaeru-ime";
const SETTINGS: &str = "/usr/lib/kaeru-ime/kaeru-settings";
const INVALID: &str = "deb 版の更新記録を確認できません。管理者がパッケージを修復してください。";
const BUSY: &str = "deb 版の更新が完了していません。完了後に Kaeru を起動してください。";

pub fn is_settings(exe: &Path) -> bool {
    exe == Path::new(SETTINGS)
}

pub(crate) fn pending() -> bool {
    Path::new(STATE).join("pending").symlink_metadata().is_ok()
}

pub(super) fn enter(exe: &Path) -> Result<Option<File>, String> {
    if exe == Path::new("/usr/lib/kaeru-ime/kaeru-ime (deleted)")
        || exe == Path::new("/usr/lib/kaeru-ime/kaeru-settings (deleted)")
    {
        return Err(BUSY.into());
    }
    if !is_settings(exe) && exe != Path::new(IME) {
        return Ok(None);
    }
    acquire(Path::new(STATE), 0)
}

// flock permits an exclusive lock on a read-only file. OFD write locks
// require write access, so another desktop user cannot block all startups.
fn lock(file: &File, kind: libc::c_short) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: a zeroed flock selects the whole file from SEEK_SET, with pid 0.
    let mut range: libc::flock = unsafe { std::mem::zeroed() };
    range.l_type = kind;
    // SAFETY: the descriptor and range remain live throughout the syscall.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_OFD_SETLK, &range) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn writer(path: &Path) -> io::Result<File> {
    let file = File::options()
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    lock(&file, libc::F_WRLCK as _)?;
    Ok(file)
}

/// Take the writer side of the same lease that each desktop client holds.
pub fn exclusive() -> io::Result<File> {
    let lease = writer(&Path::new(STATE).join("leases"))?;
    let record = fs::read_to_string(Path::new(STATE).join("leases.inode"))?;
    if record != format!("{}\n", lease.metadata()?.ino()) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(lease)
}

/// Hold dpkg's frontend lock from the final state check through the decision.
pub fn frontend_lock() -> io::Result<File> {
    let frontend = writer(Path::new("/var/lib/dpkg/lock-frontend"))?;
    // An orphaned dpkg can still hold the database lock after its frontend died.
    drop(writer(Path::new("/var/lib/dpkg/lock"))?);
    Ok(frontend)
}

fn acquire(dir: &Path, uid: u32) -> Result<Option<File>, String> {
    let root = match dir.symlink_metadata() {
        Ok(meta) => meta,
        // Packages installed before the first managed configure remain usable.
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(inspect(e)),
    };
    if !root.is_dir() || root.uid() != uid || root.mode() & 0o022 != 0 {
        return Err(INVALID.into());
    }
    let idle = || match dir.join("pending").symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(inspect(e)),
        Ok(_) => Err(BUSY.to_string()),
    };
    idle()?;
    let open = |name: &str| -> Result<File, String> {
        let f = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir.join(name))
            .map_err(inspect)?;
        let m = f.metadata().map_err(inspect)?;
        if !m.is_file()
            || m.uid() != uid
            || m.mode() & 0o022 != 0
            || m.nlink() != 1
            || m.dev() != root.dev()
        {
            return Err(INVALID.into());
        }
        Ok(f)
    };
    let lease = open("leases")?;
    lock(&lease, libc::F_RDLCK as _).map_err(|e| match e.raw_os_error() {
        Some(libc::EAGAIN | libc::EACCES) => BUSY.to_string(),
        _ => inspect(e),
    })?;
    idle()?;
    let mut inode = String::new();
    open("leases.inode")?
        .take(22)
        .read_to_string(&mut inode)
        .map_err(inspect)?;
    let mut id = String::new();
    open("install-id")?
        .take(38)
        .read_to_string(&mut id)
        .map_err(inspect)?;
    if inode != format!("{}\n", lease.metadata().map_err(inspect)?.ino())
        || id.len() != 37
        || !id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            36 => b == b'\n',
            _ => matches!(b, b'0'..=b'9' | b'a'..=b'f'),
        })
    {
        return Err(INVALID.into());
    }
    Ok(Some(lease))
}

/// Discovery and preflight checks. The helper independently verifies both signed packages.
pub fn installed() -> bool {
    const FILES: [&str; 4] = [
        IME,
        SETTINGS,
        "/usr/lib/kaeru-ime/kaeru-ibus.sh",
        "/usr/share/ibus/component/kaeru-ime.xml",
    ];
    let query = |args: &[&str]| {
        std::process::Command::new("/usr/bin/dpkg-query")
            .env_clear()
            .env("LC_ALL", "C")
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| String::from_utf8(o.stdout).ok())
    };
    if !matches!(acquire(Path::new(STATE), 0), Ok(Some(_))) {
        return false;
    }
    let Some(package) = query(&[
        "--show",
        "--showformat=${Package}\\t${Architecture}\\t${Version}\\t${Status}\\n",
        "kaeru-ime",
    ]) else {
        return false;
    };
    let Some(owners) = query(&["--search", FILES[0], FILES[1], FILES[2], FILES[3]]) else {
        return false;
    };
    matches_package(&package, &owners, &FILES)
        && FILES.iter().all(|p| {
            fs::symlink_metadata(p)
                .is_ok_and(|m| m.is_file() && m.uid() == 0 && m.mode() & 0o022 == 0)
        })
}

fn matches_package(package: &str, owners: &str, paths: &[&str]) -> bool {
    package
        == format!(
            "kaeru-ime\tamd64\t{}\tinstall ok installed\n",
            crate::VERSION
        )
        && owners.lines().count() == paths.len()
        && paths.iter().all(|p| {
            owners
                .lines()
                .any(|line| line.strip_prefix("kaeru-ime: ") == Some(*p))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_deb_lease_rejects_pending_exclusive_or_replaced_files() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("state");
        let uid = rustix::process::geteuid().as_raw();
        assert!(acquire(&dir, uid).unwrap().is_none());
        fs::create_dir(&dir).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        for (name, contents) in [
            ("leases", ""),
            ("install-id", "60cddcb2-a1bf-4aa9-b2fb-6c1b2470f8f0\n"),
            ("leases.inode", "0\n"),
        ] {
            fs::write(dir.join(name), contents).unwrap();
            fs::set_permissions(dir.join(name), fs::Permissions::from_mode(0o644)).unwrap();
        }
        assert!(acquire(&dir, uid).is_err());
        let f = File::open(dir.join("leases")).unwrap();
        fs::write(
            dir.join("leases.inode"),
            format!("{}\n", f.metadata().unwrap().ino()),
        )
        .unwrap();
        assert!(acquire(&dir, uid + 1).is_err());
        assert_eq!(
            lock(&f, libc::F_WRLCK as _).unwrap_err().raw_os_error(),
            Some(libc::EBADF)
        );
        let f = File::options()
            .write(true)
            .open(dir.join("leases"))
            .unwrap();
        let first = acquire(&dir, uid).unwrap().unwrap();
        let second = acquire(&dir, uid).unwrap().unwrap();
        drop(first);
        assert!(lock(&f, libc::F_WRLCK as _).is_err());
        drop(second);
        lock(&f, libc::F_WRLCK as _).unwrap();
        assert_eq!(acquire(&dir, uid).unwrap_err(), BUSY);
        drop(f);
        std::os::unix::fs::symlink("missing", dir.join("pending")).unwrap();
        assert_eq!(acquire(&dir, uid).unwrap_err(), BUSY);
    }

    #[test]
    fn deb_requires_one_configured_package_and_unique_paths() {
        let pkg = format!(
            "kaeru-ime\tamd64\t{}\tinstall ok installed\n",
            crate::VERSION
        );
        let paths = ["/ime", "/settings"];
        let owners = "kaeru-ime: /settings\nkaeru-ime: /ime\n";
        assert!(matches_package(&pkg, owners, &paths));
        for bad in [
            pkg.replace("amd64", "arm64"),
            pkg.replace("installed", "half-configured"),
            pkg.replace(crate::VERSION, "0.0.0"),
        ] {
            assert!(!matches_package(&bad, owners, &paths));
        }
        assert!(!matches_package(
            &pkg,
            &owners.replace("/settings", "/ime"),
            &paths
        ));
        assert!(!matches_package(
            &pkg,
            &owners.replace("kaeru-ime:", "other: "),
            &paths
        ));
    }
}
