//! Linux admission for archive and machine-wide installations.
pub mod deb;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn install_root(exe: &Path) -> Option<&Path> {
    let bin = exe.parent()?;
    let releases = bin.parent()?.parent()?.parent()?;
    if bin.ends_with("tree/bin") && releases.ends_with(".update/releases") {
        releases.parent()?.parent()
    } else {
        None
    }
}

pub fn root() -> Option<PathBuf> {
    install_root(&std::env::current_exe().ok()?).map(Path::to_owned)
}

fn inspect(error: io::Error) -> String {
    format!("Kaeru の更新状態を確認できませんでした（{error}）。インストール先のファイルと権限を確認してください。")
}

fn check_owner(meta: &fs::Metadata, directory: bool) -> Result<(), String> {
    let valid = if directory {
        meta.is_dir()
    } else {
        meta.is_file() && meta.nlink() == 1
    };
    if !valid || meta.mode() & 0o077 != 0 || meta.uid() != rustix::process::geteuid().as_raw() {
        return Err("Kaeru の更新用ファイルの種類、所有者または権限が不正です。利用者専用のインストール先を確認してください。".into());
    }
    Ok(())
}

fn private_file(path: &Path) -> Result<File, String> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(inspect)?;
    check_owner(&file.metadata().map_err(inspect)?, false)?;
    Ok(file)
}

/// A replaced lock would let a second process acquire an independent lease.
pub fn guard(dir: &Path, name: &str) -> Result<File, String> {
    const INVALID: &str =
        "Kaeru の排他制御ファイルが導入時の記録と一致しません。公式の配布物で修復してください。";
    if !matches!(name, "lock" | "leases") {
        return Err(INVALID.into());
    }
    let directory = dir.symlink_metadata().map_err(inspect)?;
    check_owner(&directory, true)?;
    let file = private_file(&dir.join(name))?;
    let metadata = file.metadata().map_err(inspect)?;
    let record = private_file(&dir.join(format!("{name}.inode")))?;
    let mut identity = String::new();
    // At most 20 decimal digits for a u64 inode, one newline and one excess byte.
    record
        .take(22)
        .read_to_string(&mut identity)
        .map_err(inspect)?;
    if metadata.dev() != directory.dev() || identity != format!("{}\n", metadata.ino()) {
        return Err(INVALID.into());
    }
    Ok(file)
}

fn shared_lease(dir: &Path) -> Result<File, String> {
    let file = guard(dir, "leases")?;
    file.lock_shared().map_err(inspect)?;
    Ok(file)
}

pub(crate) fn pending(root: &Path) -> Result<bool, String> {
    match root.join(".update/pending").symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(inspect(e)),
    }
}

fn recover(root: &Path) -> Result<(), String> {
    let runner = root.join(".update/runner");
    check_owner(&runner.symlink_metadata().map_err(inspect)?, false)?;
    let status = Command::new(runner)
        .arg("--kaeru-recover")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()
        .map_err(inspect)?;
    if !status.success() {
        return Err(format!("Kaeru の復旧に失敗しました（{status}）。公式の配布物でインストール先を修復してください。"));
    }
    Ok(())
}

/// Keep this file open until the process can no longer use the installation.
pub fn enter() -> Result<Option<File>, String> {
    let exe = std::env::current_exe().map_err(inspect)?;
    let Some(root) = install_root(&exe) else {
        return deb::enter(&exe);
    };
    let update = root.join(".update");
    check_owner(&root.symlink_metadata().map_err(inspect)?, true)?;
    let mut lease = shared_lease(&update)?;
    if pending(root)? {
        // Recovery may itself need the exclusive lease.
        drop(lease);
        recover(root)?;
        lease = shared_lease(&update)?;
        if pending(root)? {
            return Err(
                "Kaeru の復旧が完了していません。更新の完了後に起動し直してください。".into(),
            );
        }
    }

    let name = exe.file_name().unwrap().as_encoded_bytes();
    let name = match name.strip_suffix(b" (deleted)").unwrap_or(name) {
        b"kaeru-ime" => "kaeru-ime",
        b"kaeru-settings" => "kaeru-settings",
        _ => {
            return Err("Kaeru の実行ファイル名が不正です。公式の配布物で修復してください。".into())
        }
    };
    let current = root
        .join("current/bin")
        .join(name)
        .canonicalize()
        .map_err(inspect)?;
    #[derive(serde::Deserialize)]
    struct State {
        generation: String,
    }
    let state: State = serde_json::from_reader(private_file(&update.join("state"))?)
        .map_err(|_| "Kaeru の更新記録が不正です。公式の配布物で修復してください。")?;
    if install_root(&current) != Some(root)
        || !current.ends_with(name)
        || generation(&current) != Some(state.generation.as_str())
    {
        return Err(
            "Kaeru の更新先がインストール先と一致しません。公式の配布物で修復してください。".into(),
        );
    }
    if current != exe {
        let error = Command::new(current)
            .args(std::env::args_os().skip(1))
            .exec();
        return Err(inspect(error));
    }
    Ok(Some(lease))
}

fn generation(exe: &Path) -> Option<&str> {
    exe.parent()?.parent()?.parent()?.file_name()?.to_str()
}

pub(crate) fn registered(root: &Path) -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let id = generation(&exe).ok_or(io::ErrorKind::InvalidData)?;
    let update = root.join(".update");
    let tmp = update.join(format!("ibus-ready.{}", std::process::id()));
    let mut marker = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    marker.write_all(id.as_bytes())?;
    fs::rename(tmp, update.join("ibus-ready"))
}
