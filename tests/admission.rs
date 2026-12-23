#![cfg(target_os = "linux")]

use std::fs::{self, File, Permissions};
use std::io::{BufRead, BufReader};
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard};

fn install() -> (tempfile::TempDir, MutexGuard<'static, ()>) {
    // A concurrent fork can briefly inherit a writable executable and cause ETXTBSY.
    static INSTALL: Mutex<()> = Mutex::new(());
    let exclusive = INSTALL.lock().unwrap_or_else(|e| e.into_inner());
    let root = tempfile::Builder::new().prefix("kaeru-").tempdir().unwrap();
    let dir = root.path();
    fs::set_permissions(dir, Permissions::from_mode(0o700)).unwrap();
    let bin = dir.join(".update/releases/N/tree/bin");
    fs::create_dir_all(&bin).unwrap();
    fs::set_permissions(dir.join(".update"), Permissions::from_mode(0o700)).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_kaeru-ime"), bin.join("kaeru-ime")).unwrap();
    let leases = File::create(dir.join(".update/leases")).unwrap();
    leases
        .set_permissions(Permissions::from_mode(0o600))
        .unwrap();
    let identity = dir.join(".update/leases.inode");
    fs::write(&identity, format!("{}\n", leases.metadata().unwrap().ino())).unwrap();
    fs::set_permissions(identity, Permissions::from_mode(0o600)).unwrap();
    fs::write(dir.join(".update/state"), r#"{"generation":"N"}"#).unwrap();
    fs::set_permissions(dir.join(".update/state"), Permissions::from_mode(0o600)).unwrap();
    symlink(".update/releases/N/tree", dir.join("current")).unwrap();
    symlink("current/bin", dir.join("bin")).unwrap();
    (root, exclusive)
}

fn script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
    fs::set_permissions(path, Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn direct_start_waits_for_recovery_and_resolves_the_current_generation_again() {
    let (root, _exclusive) = install();
    let dir = root.path();
    let next = dir.join(".update/releases/M/tree/bin");
    fs::create_dir_all(&next).unwrap();
    script(&next.join("kaeru-ime"), r#"printf 'M %s\n' "$@""#);
    File::create(dir.join(".update/pending")).unwrap();
    script(
        &dir.join(".update/runner"),
        r#"
        test "$1" = "--kaeru-recover"
        cd "$(dirname "$0")"
        ln -sfn .update/releases/M/tree ../current
        echo '{"generation":"M"}' >state
        unlink pending
    "#,
    );
    let result = Command::new(dir.join("bin/kaeru-ime"))
        .args(["ibus-xml", "--exec", "a b"])
        .output()
        .unwrap();
    assert!(result.status.success(), "recovery failed: {result:?}");
    assert_eq!(
        String::from_utf8(result.stdout).unwrap(),
        "M ibus-xml\nM --exec\nM a b\n"
    );
}

#[test]
fn repair_blocks_normal_starts_but_allows_version_inspection() {
    let (root, _exclusive) = install();
    let dir = root.path();
    File::create(dir.join(".update/pending")).unwrap();
    script(&dir.join(".update/runner"), "exit 2");
    let mut command = Command::new(dir.join("bin/kaeru-ime"));
    let result = command.output().unwrap();
    assert!(
        !result.status.success(),
        "expected a closed gate: {result:?}"
    );
    assert!(result.stdout.is_empty());
    let result = command.arg("--kaeru-version").output().unwrap();
    assert_eq!(
        result.stdout,
        concat!(env!("CARGO_PKG_VERSION"), "\n").as_bytes()
    );
}

#[test]
fn managed_process_blocks_replacement_until_exit() {
    let (root, _exclusive) = install();
    let dir = root.path();
    let mut child = Command::new(dir.join("bin/kaeru-ime"))
        .args(["ibus-stdio", "--demo-rules"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let leases = File::open(dir.join(".update/leases")).unwrap();
    let busy = leases.try_lock();
    let result = child.wait().unwrap();
    assert!(
        line.contains("ready"),
        "expected a ready engine, got {line:?}"
    );
    assert!(
        matches!(busy, Err(std::fs::TryLockError::WouldBlock)),
        "expected busy leases, got {busy:?}"
    );
    assert!(result.success(), "engine exited with {result}");
    leases.try_lock().expect("lease still held after shutdown");
}

#[test]
fn a_successful_runner_cannot_open_a_still_pending_gate() {
    let (root, _exclusive) = install();
    let dir = root.path();
    File::create(dir.join(".update/pending")).unwrap();
    script(&dir.join(".update/runner"), "exit 0");
    let result = Command::new(dir.join("bin/kaeru-ime")).output().unwrap();
    assert!(
        !result.status.success() && result.stdout.is_empty(),
        "recovery left the pending record, but the IME started. Check admission after recovery: {result:?}"
    );
}

#[test]
fn a_replaced_lease_or_external_generation_cannot_grant_entry() {
    let (root, _exclusive) = install();
    let dir = root.path();
    let leases = dir.join(".update/leases");
    let other = dir.join("other");
    fs::rename(&leases, &other).unwrap();
    symlink(&other, &leases).unwrap();
    let mut command = Command::new(dir.join(".update/releases/N/tree/bin/kaeru-ime"));
    let result = command.output().unwrap();
    assert!(
        !result.status.success() && result.stdout.is_empty(),
        "a redirected lease admitted the IME. Check for symlinks before locking: {result:?}"
    );
    fs::rename(&other, &leases).unwrap();
    fs::create_dir(dir.join("external")).unwrap();
    fs::create_dir(dir.join("external/bin")).unwrap();
    script(&dir.join("external/bin/kaeru-ime"), "echo external");
    fs::remove_file(dir.join("current")).unwrap();
    symlink("external", dir.join("current")).unwrap();
    let result = command.output().unwrap();
    assert!(
        !result.status.success() && result.stdout.is_empty(),
        "current pointed outside releases. Check the generation before re-exec: {result:?}"
    );
}

#[test]
fn an_uncommitted_generation_is_not_admitted_even_if_pending_is_missing() {
    let (root, _exclusive) = install();
    let dir = root.path();
    fs::write(dir.join(".update/state"), r#"{"generation":"M"}"#).unwrap();
    let result = Command::new(dir.join("bin/kaeru-ime")).output().unwrap();
    assert!(
        !result.status.success() && result.stdout.is_empty(),
        "current points at N while state names M. Block entry until repaired: {result:?}"
    );
}

#[test]
fn replacing_a_regular_lease_cannot_bypass_the_installation_lock() {
    let (root, _exclusive) = install();
    let dir = root.path();
    let leases = dir.join(".update/leases");
    fs::rename(&leases, dir.join("original")).unwrap();
    File::create(&leases)
        .unwrap()
        .set_permissions(Permissions::from_mode(0o600))
        .unwrap();
    let result = Command::new(dir.join("bin/kaeru-ime")).output().unwrap();
    assert!(
        !result.status.success() && result.stdout.is_empty(),
        "the IME locked an unrelated inode. Validate the lease identity before admitting a client: {result:?}"
    );
}
