//! No network or package-manager invocation. Inputs come from the signed native worker.
use super::{native::verify_pair, Plan};
use crate::update_index::{self, Channel, Purpose, Receipt};
use kaeru_ime::VERSION;
use std::{
    env,
    fs::File,
    io::{BufRead, BufReader, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
};

const BUSY: &str = "更新中または復旧待ちです。入力を終了し、更新状態を確認してください。";
const INVALID: &str = "更新ファイルを確認できません。公式アーカイブと導入方法を確認してください。";
const IM: &str = "Library/Input Methods";
const APP: &str = "Applications/Kaeru Settings.app/Contents/MacOS/kaeru-settings";
const RUNNER: &str = ".kaeru-recovery/runner";
static LEASE: Mutex<Option<File>> = Mutex::new(None);

fn home() -> Option<PathBuf> {
    env::home_dir().filter(|p| p.is_absolute())
}

fn clients(dir: &Path) -> Option<File> {
    let f = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join(".kaeru-clients"))
        .ok()?;
    let m = f.metadata().ok()?;
    (m.is_file()
        && m.nlink() == 1
        && m.uid() == unsafe { libc::geteuid() }
        && m.mode() & 0o777 == 0o600
        && read(&dir.join(".kaeru-clients.id"), 64).ok()?
            == format!("{}:{}\n", m.dev(), m.ino()).as_bytes())
    .then_some(f)
}

pub(super) fn acquire() -> Result<(), String> {
    let dir = home().ok_or(INVALID)?.join(IM);
    let mut lease = LEASE.lock().map_err(|_| BUSY)?;
    if dir.join(".kaeru-clients").try_exists().map_err(|_| BUSY)?
        || dir
            .join(".kaeru-clients.id")
            .try_exists()
            .map_err(|_| BUSY)?
    {
        let f = clients(&dir).ok_or(BUSY)?;
        f.try_lock_shared().map_err(|_| BUSY)?;
        *lease = Some(f);
    }
    if dir
        .join(".kaeru-install/pending")
        .try_exists()
        .map_err(|_| BUSY)?
    {
        return Err(BUSY.into());
    }
    Ok(())
}

pub(super) fn entry() -> Option<Result<(), String>> {
    let (Ok(exe), Some(home)) = (env::current_exe(), home()) else {
        return Some(Err(INVALID.into()));
    };
    let dir = home.join(IM);
    let args: Vec<_> = env::args_os().skip(1).collect();
    let mode = args.first().and_then(|s| s.to_str());
    if exe.ends_with(RUNNER) || mode == Some("--kaeru-mac-recover") {
        return Some(
            if exe == dir.join(RUNNER) && mode == Some("--kaeru-mac-recover") && args.len() == 1 {
                recover(&dir)
            } else {
                Err(INVALID.into())
            },
        );
    }
    if matches!(mode, Some("--kaeru-native-worker" | "--kaeru-probe")) {
        return None;
    }
    acquire().err().map(Err)
}

pub(super) fn release() -> Result<(), String> {
    LEASE.lock().map_err(|_| BUSY)?.take().ok_or(BUSY)?;
    Ok(())
}

fn file(path: &Path) -> Result<File, String> {
    if path.canonicalize().map_err(|_| INVALID)? != path {
        return Err(INVALID.into());
    }
    let f = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| INVALID)?;
    let m = f.metadata().map_err(|_| INVALID)?;
    if !m.is_file()
        || m.nlink() != 1
        || m.uid() != unsafe { libc::geteuid() }
        || m.mode() & 0o022 != 0
    {
        return Err(INVALID.into());
    }
    Ok(f)
}
fn read(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut buf = vec![];
    file(path)?
        .take(limit + 1)
        .read_to_end(&mut buf)
        .map_err(|_| INVALID)?;
    if buf.len() as u64 > limit {
        return Err(INVALID.into());
    }
    Ok(buf)
}
fn identity(dir: &Path) -> Option<String> {
    let m = clients(dir)?.metadata().ok()?;
    Some(format!("{}:{}", m.dev(), m.ino()))
}
fn committed(dir: &Path) -> Result<Option<String>, String> {
    let receipt =
        String::from_utf8(read(&dir.join(".kaeru-receipt"), 256)?).map_err(|_| INVALID)?;
    if receipt == format!("archive {VERSION}\n") {
        return Ok(None);
    }
    let hash = receipt
        .strip_prefix(&format!("archive {VERSION} "))
        .and_then(|x| x.strip_suffix('\n'))
        .ok_or(INVALID)?;
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(INVALID.into());
    }
    Ok(Some(hash.into()))
}
pub(super) fn prior_receipt(plan: &Plan) -> Result<Option<Receipt>, String> {
    let dir = home().ok_or(INVALID)?.join(IM);
    if plan.installed != VERSION
        || plan.channel != Channel::MacArchive
        || identity(&dir).ok_or(INVALID)? != plan.id
    {
        return Err(INVALID.into());
    }
    Ok(committed(&dir)?.map(|hash| Receipt::retained(&plan.id, plan.channel, VERSION, &hash)))
}
fn retained_files(dir: &Path, id: &str, version: &str, hash: &str) -> Result<PathBuf, String> {
    let root = dir.join(".kaeru-recovery").join(version);
    let prior = Receipt::retained(id, Channel::MacArchive, version, hash);
    update_index::verify(
        &read(&root.join("update-index.json"), 16384)?,
        &read(&root.join("update-index.sig"), 64)?,
        &super::key()?,
        id,
        Channel::MacArchive,
        Purpose::Recovery { prior: &prior },
    )?
    .verify_staged(|name| file(&root.join(name)).map_err(std::io::Error::other))?;
    Ok(root)
}
pub(super) fn retained() -> Result<Option<PathBuf>, String> {
    let dir = home().ok_or(INVALID)?.join(IM);
    let id = identity(&dir).ok_or(INVALID)?;
    committed(&dir)?
        .map(|hash| retained_files(&dir, &id, VERSION, &hash))
        .transpose()
}

pub(super) fn identify() -> Option<(Channel, String)> {
    let home = home()?;
    let dir = home.join(IM);
    let exe = home.join(APP);
    if !cfg!(target_arch = "aarch64")
        || unsafe { libc::geteuid() } == 0
        || env::current_exe().ok()? != exe
        || exe.canonicalize().ok()? != exe
        || !Path::new("/usr/bin/python3").is_file()
        || !home
            .join("Library/Application Support/kaeru-ime/models/kaeru-large-Q5_K_M.gguf")
            .is_file()
        || !dir
            .join("KaeruIME.app/Contents/Frameworks/libllama.dylib")
            .is_file()
        || !dir
            .join("KaeruIME.app/Contents/Resources/lexicon/vocab_trie.klex")
            .is_file()
        || dir.join(".kaeru-install").try_exists().ok()?
        || Path::new("/opt/homebrew/Caskroom/kaeru-ime")
            .try_exists()
            .ok()?
        || Path::new("/usr/local/Caskroom/kaeru-ime")
            .try_exists()
            .ok()?
        || env::var_os("HOMEBREW_PREFIX")
            .is_some_and(|p| PathBuf::from(p).join("Caskroom/kaeru-ime").exists())
    {
        return None;
    }
    committed(&dir).ok()?;
    Some((Channel::MacArchive, identity(&dir)?))
}

#[derive(serde::Deserialize)]
struct Pending {
    id: String,
    prior: String,
    prior_hash: String,
    target: String,
    target_hash: String,
    token: String,
}

fn recover(dir: &Path) -> Result<(), String> {
    if unsafe { libc::geteuid() } == 0 {
        return Err(INVALID.into());
    }
    let journal =
        String::from_utf8(read(&dir.join(".kaeru-install/pending"), 2048)?).map_err(|_| INVALID)?;
    let pending: Pending = serde_json::from_str(&journal).map_err(|_| INVALID)?;
    let target = semver::Version::parse(&pending.target).map_err(|_| INVALID)?;
    if pending.prior != VERSION
        || target <= semver::Version::parse(VERSION).map_err(|_| INVALID)?
        || pending.token.len() != 32
        || !pending.token.bytes().all(|b| b.is_ascii_hexdigit())
        || pending.id != identity(dir).ok_or(INVALID)?
    {
        return Err(INVALID.into());
    }
    retained_files(dir, &pending.id, VERSION, &pending.prior_hash)?;
    retained_files(dir, &pending.id, &pending.target, &pending.target_hash)?;
    let stage = tempfile::tempdir().map_err(|_| INVALID)?;
    let status = coordinator(stage.path())?
        .args(["recover", &journal])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|_| INVALID)?;
    status.success().then_some(()).ok_or_else(|| BUSY.into())
}

fn coordinator(stage: &Path) -> Result<Command, String> {
    for (name, content) in [
        (
            "engine_probe.py",
            include_str!("../../../../../scripts/engine_probe.py"),
        ),
        (
            "smoke-engine.py",
            include_str!("../../../../../scripts/smoke-engine.py"),
        ),
    ] {
        File::create_new(stage.join(name))
            .and_then(|mut f| f.write_all(content.as_bytes()))
            .map_err(|_| INVALID)?;
    }
    let mut command = Command::new("/usr/bin/python3");
    command
        .args(["-I", "-B", "-c", include_str!("macos/apply.py")])
        .arg(home().ok_or(INVALID)?)
        .arg(stage);
    Ok(command)
}

fn committed_receipt_changed() -> bool {
    home().is_none_or(|home| committed(&home.join(IM)).is_err())
}

pub(super) fn apply(plan: &Plan, stage: &Path, phase: &dyn Fn(&str)) -> Result<(), String> {
    if identify() != Some((plan.channel, plan.id.clone())) || plan.installed != VERSION {
        return Err(INVALID.into());
    }
    verify_pair(plan, stage)?;
    let mut process = coordinator(stage)?
        .args([&plan.installed, &plan.target, &plan.token, &plan.id])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| INVALID)?;
    let mut checking = false;
    let mut committed = false;
    let mut repairing = false;
    for line in BufReader::new(process.stdout.take().ok_or(INVALID)?).lines() {
        match line.as_deref() {
            Ok("applying") if !checking => {
                checking = true;
                let mut permit = process.stdin.take().ok_or(INVALID)?;
                if verify_pair(plan, stage).is_ok() {
                    phase("applying");
                    let _ = permit.write_all(b"verified\n");
                }
            }
            Ok("restoring") => phase("restoring"),
            Ok("repair") => {
                repairing = true;
            }
            Ok("restarting") => {
                committed = true;
                phase("restarting")
            }
            _ => {
                drop(process.stdin.take());
                break;
            }
        }
    }
    let success = process.wait().map_err(|_| INVALID)?.success();
    if success && committed {
        return Ok(());
    }
    if committed {
        phase("repair");
        return Err("更新後の起動に失敗しました。Kaeru IME と設定を開き直してください。".into());
    }
    if repairing
        || committed_receipt_changed()
        || home()
            .ok_or(INVALID)?
            .join(IM)
            .join(".kaeru-install/pending")
            .try_exists()
            .unwrap_or(true)
    {
        phase("repair");
        return Err(
            "復旧を確認できません。更新ファイルを保存し、導入先を修復してください。".into(),
        );
    }
    Err("更新を中止しました。ほかの設定画面と入力を終了し、導入済みの版を確認してください。".into())
}

#[cfg(test)]
#[test]
fn imk_host_compiles_and_drains_the_engine_before_exit() {
    let mac = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../platforms/macos");
    let output = tempfile::tempdir().unwrap();
    let test = output.path().join("retirement");
    for args in [
        vec![
            "-typecheck",
            "-framework",
            "Carbon",
            "-framework",
            "Cocoa",
            "-framework",
            "InputMethodKit",
            "KaeruIME/KaeruBridge.swift",
            "KaeruIME/KaeruCandidateWindow.swift",
            "KaeruIME/KaeruGhostOverlay.swift",
            "KaeruIME/KaeruInputController.swift",
            "KaeruIME/main.swift",
        ],
        vec![
            "KaeruIME/KaeruBridge.swift",
            "test_imk_retirement.swift",
            "-o",
            test.to_str().unwrap(),
        ],
    ] {
        let result = Command::new("swiftc")
            .current_dir(&mac)
            .args(args)
            .output()
            .expect("Install the Xcode command line tools to check IMK retirement");
        assert!(
            result.status.success(),
            "Swift IMK build failed. Check the host and bridge types. {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    let result = Command::new(test)
        .current_dir(output.path())
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "IMK lost an outstanding reply or misreported shutdown. {}",
        String::from_utf8_lossy(&result.stderr)
    );
}
