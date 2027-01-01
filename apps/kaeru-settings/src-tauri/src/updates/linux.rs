use super::{
    archive::{self, INDEX, PACKAGE, SIGNATURE},
    Asset,
};
use super::{key, native::token};
use crate::update_index::{Channel, Purpose, Receipt};
use kaeru_ime::{admission, VERSION};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    env,
    fs::{self, File},
    io,
    os::unix::{
        fs::{symlink, MetadataExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const INVALID: &str = "インストール情報が一致しません。公式アーカイブから再導入してください。";
const BUSY: &str = "更新を開始できません。ほかの更新が終わってから設定を開き直してください。";
const REPAIR: &str = "復旧を確認できません。入力を再開する前に公式アーカイブから修復してください。";

fn size(assets: &[Asset]) -> Option<u64> {
    super::transfer::sizes(Channel::LinuxArchive, VERSION, assets)?.pop()
}

fn disk(e: io::Error) -> String {
    format!("更新ファイルを利用できません ({e})。権限と空き容量を確認してください。")
}
fn load<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    serde_json::from_slice(&fs::read(path).map_err(disk)?).map_err(|_| INVALID.into())
}
fn sync(dir: &Path) -> Result<(), String> {
    File::open(dir).and_then(|f| f.sync_all()).map_err(disk)
}
fn save(path: &Path, data: &impl Serialize) -> Result<(), String> {
    let dir = path.parent().ok_or(INVALID)?;
    let tmp = tempfile::NamedTempFile::new_in(dir).map_err(disk)?;
    serde_json::to_writer(&tmp, data)
        .map_err(|e| format!("更新状態を保存できません ({e})。空き容量を確認してください。"))?;
    tmp.as_file().sync_all().map_err(disk)?;
    tmp.persist(path).map_err(|e| disk(e.error))?;
    sync(dir)
}
fn take_lock(dir: &Path) -> Result<File, String> {
    let file = admission::guard(dir, "lock")?;
    file.try_lock().map_err(|_| BUSY)?;
    Ok(file)
}

#[derive(Serialize, Deserialize, PartialEq, Debug)]
struct Installed {
    id: String,
    version: String,
    generation: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    receipt: Option<Receipt>,
}
impl Installed {
    fn valid(&self) -> bool {
        valid_id(&self.id)
            && valid_id(&self.generation)
            && (self.receipt.is_some() || self.generation == self.id)
    }
    fn path(&self, root: &Path) -> PathBuf {
        root.join(".update/releases").join(&self.generation)
    }
    fn relative(&self) -> PathBuf {
        self.path(Path::new("")).join("tree")
    }
    fn check(&self, root: &Path, key: &[u8]) -> Result<(), String> {
        let prior = self.receipt.as_ref().ok_or(INVALID)?;
        archive::recheck(&self.path(root), key, &self.id, Purpose::Recovery { prior })?;
        Ok(())
    }
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn stable(root: &Path) -> Result<(), String> {
    for (name, record) in [(".update/runner", "runner"), ("kaeru-ibus.sh", "launcher")] {
        let path = root.join(name);
        let m = fs::symlink_metadata(&path).map_err(disk)?;
        if !m.is_file()
            || m.nlink() != 1
            || m.uid() != unsafe { libc::geteuid() }
            || m.mode() & 0o7777 != 0o700
        {
            return Err(INVALID.into());
        }
        let expected =
            fs::read_to_string(root.join(format!(".update/{record}.sha256"))).map_err(disk)?;
        if hex::encode(ring::digest::digest(
            &ring::digest::SHA256,
            &fs::read(path).map_err(disk)?,
        )) != expected.trim()
        {
            return Err(INVALID.into());
        }
    }
    Ok(())
}

fn current(root: &Path) -> Result<Installed, String> {
    let home = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .ok_or(INVALID)?;
    if !cfg!(target_arch = "x86_64")
        || root != home.join("kaeru-ime")
        || unsafe { libc::geteuid() } == 0
    {
        return Err(INVALID.into());
    }
    for p in [
        root.to_owned(),
        root.join(".update"),
        root.join(".update/releases"),
    ] {
        let m = fs::symlink_metadata(p).map_err(disk)?;
        if !m.is_dir() || m.uid() != unsafe { libc::geteuid() } || m.mode() & 0o077 != 0 {
            return Err(INVALID.into());
        }
    }
    let state: Installed = load(&root.join(".update/state"))?;
    stable(root)?;
    for dep in [
        "/usr/bin/python3",
        "/usr/bin/timeout",
        "models/kaeru-large-Q5_K_M.gguf",
        "current/lexicon/vocab_trie.klex",
    ] {
        if !root.join(dep).is_file() {
            return Err("変換テスト用のモデル、辞書、Python 3 または timeout がありません。導入内容を確認してください。".into());
        }
    }
    let desktop =
        fs::read_to_string(home.join("applications/kaeru-settings.desktop")).map_err(disk)?;
    if state.version != VERSION
        || !state.valid()
        || fs::read_link(root.join("current")).map_err(disk)? != state.relative()
        || fs::read_link(root.join("bin")).map_err(disk)? != Path::new("current/bin")
        || !desktop
            .lines()
            .any(|s| s == format!("Exec={}/bin/kaeru-settings", root.display()))
        || fs::read("/usr/share/ibus/component/kaeru-ime.xml").map_err(disk)?
            != fs::read(root.join(".update/registration")).map_err(disk)?
    {
        return Err(INVALID.into());
    }
    Ok(state)
}
fn valid_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}
#[derive(Serialize, Deserialize)]
struct Offer {
    token: String,
    id: String,
    version: String,
    size: u64,
    expires: u64,
}
static UNAVAILABLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static OFFER: Mutex<Option<Offer>> = Mutex::new(None);
pub(super) static LEASE: Mutex<Option<File>> = Mutex::new(None);
static ACTIVE: Mutex<Option<String>> = Mutex::new(None);
static FINISHED: Mutex<Option<Value>> = Mutex::new(None);
static DISABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub(crate) fn invalidate() {
    DISABLED.store(true, std::sync::atomic::Ordering::SeqCst);
    clear_offer();
}
pub(super) fn clear_offer() {
    UNAVAILABLE.store(false, std::sync::atomic::Ordering::SeqCst);
    if let Ok(mut slot) = OFFER.lock() {
        *slot = None;
    }
}
static DEB_NOTICE: std::sync::OnceLock<&str> = std::sync::OnceLock::new();

pub(super) fn offer(version: &str, assets: &[Asset]) {
    let Some(root) = admission::root() else {
        if env::current_exe().is_ok_and(|exe| admission::deb::is_settings(&exe)) {
            DEB_NOTICE.get_or_init(|| {
                if admission::deb::installed() {
                    "deb 版はパッケージ管理から更新してください。"
                } else {
                    "deb 版の導入状態を確認できません。管理者にご確認ください。"
                }
            });
        }
        return;
    };
    UNAVAILABLE.store(true, std::sync::atomic::Ordering::SeqCst);
    let (Ok(state), Ok(_), Some(size), Ok(token)) = (current(&root), key(), size(assets), token())
    else {
        return;
    };
    if let Ok(mut slot) = OFFER.lock() {
        if DISABLED.load(std::sync::atomic::Ordering::SeqCst) || version.contains('+') {
            return;
        }
        *slot = Some(Offer {
            token,
            id: state.id,
            version: version.to_owned(),
            size,
            expires: now() + 900,
        });
    }
}
fn publish(dir: &Path, tx: &str, mut status: Value) -> Result<(), String> {
    status["transaction"] = json!(tx);
    save(&dir.join("status"), &status)
}
fn take_offer(slot: &mut Option<Offer>, token: &str) -> Result<Offer, String> {
    slot.take_if(|offer| offer.token == token && now() < offer.expires)
        .ok_or_else(|| BUSY.into())
}
pub(super) fn start(token: &str) -> Result<(), String> {
    let root = admission::root().ok_or(INVALID)?;
    let dir = root.join(".update");
    let lock = take_lock(&dir)?;
    let offer = take_offer(&mut *OFFER.lock().map_err(|_| BUSY)?, token)?;
    if current(&root)?.id != offer.id || dir.join("pending").try_exists().map_err(disk)? {
        return Err(BUSY.into());
    }
    save(&dir.join("request"), &offer)?;
    publish(&dir, token, json!({"phase":"verify"}))?;
    let mut child = Command::new(env::current_exe().map_err(disk)?)
        .arg("--kaeru-apply")
        .stdin(Stdio::from(lock))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(disk)?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    *ACTIVE.lock().map_err(|_| BUSY)? = Some(token.into());
    Ok(())
}
pub(super) fn ready() -> Result<(), String> {
    let dir = admission::root().ok_or(INVALID)?.join(".update");
    let status: Value = load(&dir.join("status"))?;
    let active = ACTIVE.lock().map_err(|_| BUSY)?;
    if active.is_none()
        || status["transaction"].as_str() != active.as_deref()
        || status["phase"] != "waiting"
        || !dir.join("pending").is_file()
    {
        return Err(BUSY.into());
    }
    LEASE.lock().map_err(|_| BUSY)?.take();
    Ok(())
}
#[cfg(test)]
mod tests;

fn phase(dir: &Path) -> Result<Value, String> {
    let status: Value = load(&dir.join("status"))?;
    if status["phase"] == "error" || status["committed"] == true {
        return Ok(status);
    }
    if let Ok(_lock) = take_lock(dir) {
        if dir.join("pending").try_exists().map_err(disk)? {
            resume(dir.parent().ok_or(INVALID)?, &key()?)?;
        }
        let state: Installed = load(&dir.join("state"))?;
        if status["transaction"] == state.generation {
            return Ok(
                json!({"phase":"restarting","transaction":state.generation,"committed":true}),
            );
        }
        return Err("更新処理が中断しました。設定を開き直してください。".into());
    }
    Ok(status)
}

pub(super) fn status() -> Result<Option<Value>, String> {
    let Some(root) = admission::root() else {
        return Ok(DEB_NOTICE
            .get()
            .map(|message| json!({"phase":"unavailable","message":message})));
    };
    let dir = root.join(".update");
    if let Some(done) = FINISHED.lock().map_err(|_| BUSY)?.take() {
        return Ok(Some(done));
    }
    let mut slot = ACTIVE.lock().map_err(|_| BUSY)?;
    if slot.is_none() && matches!(take_lock(&dir),Err(e) if e==BUSY) {
        let status: Value = load(&dir.join("status"))?;
        *slot = status["transaction"].as_str().map(String::from);
    }
    if let Some(tx) = slot.as_ref() {
        let status = phase(&dir)
            .unwrap_or_else(|message| json!({"phase":"error","message":message,"transaction":tx}));
        if status["transaction"] != *tx {
            return Err(BUSY.into());
        }
        if status["committed"] == true {
            // The view is frozen. Replacing this process preserves the desktop session.
            let mut cmd = Command::new(root.join("bin/kaeru-settings"));
            if load::<Installed>(&dir.join("state"))?.generation != *tx {
                return Err(REPAIR.into());
            }
            cmd.arg(if status["ibus"] == true {
                "--kaeru-updated-ibus"
            } else {
                "--kaeru-updated"
            });
            *slot = None;
            let error = cmd.exec();
            return Ok(Some(
                json!({"phase":"repair","message":format!("設定を再起動できません ({error})。設定を開き直してください。")}),
            ));
        }
        if status["phase"] == "error" {
            if dir.join("pending").exists() {
                return Ok(Some(json!({"phase":"repair","message":REPAIR})));
            }
            let mut lease = LEASE.lock().map_err(|_| BUSY)?;
            if lease.is_none() {
                *lease = admission::enter()?;
            }
            *slot = None;
        }
        return Ok(Some(status));
    }
    if let Some(offer) = OFFER.lock().map_err(|_| BUSY)?.as_ref() {
        return Ok(Some(json!({"phase":"offer","token":offer.token})));
    }
    if UNAVAILABLE.load(std::sync::atomic::Ordering::SeqCst) {
        return Ok(Some(
            json!({"phase":"unavailable","message":"署名、導入先または変換環境を確認できません。"}),
        ));
    }
    Ok(Some(json!({"phase":"managed"})))
}

fn lock_file(dir: &Path, name: &str) -> Result<File, String> {
    let f = admission::guard(dir, name)?;
    f.lock().map_err(disk)?;
    Ok(f)
}
pub(crate) fn startup() -> Result<(), String> {
    let arg = env::args_os().nth(1);
    if env::current_exe()
        .map_err(disk)?
        .ends_with(".update/runner")
        && arg.as_deref() != Some(std::ffi::OsStr::new("--kaeru-recover"))
    {
        return Err(INVALID.into());
    }
    match arg.as_ref().and_then(|a| a.to_str()) {
        Some("--kaeru-archive-version") => {
            key()?;
            println!("{VERSION}");
            std::process::exit(0)
        }
        Some("--kaeru-recover") => {
            let exe = env::current_exe().map_err(disk)?;
            if !exe.ends_with(".update/runner") {
                return Err(INVALID.into());
            }
            let dir = exe.parent().ok_or(INVALID)?;
            let _lock = lock_file(dir, "lock")?;
            if dir.join("pending").try_exists().map_err(disk)? {
                resume(dir.parent().ok_or(INVALID)?, &key()?)?;
            }
            std::process::exit(0)
        }
        Some("--kaeru-apply") => {
            let root = admission::root().ok_or(INVALID)?;
            let dir = root.join(".update");
            let stdin = fs::metadata("/proc/self/fd/0").map_err(disk)?;
            let lock = admission::guard(&dir, "lock")?.metadata().map_err(disk)?;
            if (stdin.dev(), stdin.ino()) != (lock.dev(), lock.ino())
                || unsafe { libc::flock(0, libc::LOCK_EX | libc::LOCK_NB) } != 0
            {
                return Err(BUSY.into());
            }
            let offer: Offer = load(&dir.join("request"))?;
            fs::remove_file(dir.join("request")).map_err(disk)?;
            let key = key()?;
            let ibus = dir.join("ibus-ready").is_file();
            let result = apply(&root, &key, &offer);
            let result = match result {
                Ok(()) => json!({"phase":"restarting","committed":true,"ibus":ibus}),
                Err(message) => json!({"phase":"error","message":message}),
            };
            publish(&dir, &offer.token, result)?;
            std::process::exit(0)
        }
        _ => {}
    }
    *LEASE.lock().map_err(|_| BUSY)? = admission::enter()?;
    if let (Some(mode @ ("--kaeru-updated" | "--kaeru-updated-ibus")), Some(root)) =
        (arg.as_ref().and_then(|a| a.to_str()), admission::root())
    {
        let state: Installed = load(&root.join(".update/state"))?;
        if state.receipt.is_none() || state.version != VERSION {
            return Err(INVALID.into());
        }
        let mut result =
            json!({"phase":"done","message":format!("Kaeru IME {VERSION} に更新しました")});
        if mode == "--kaeru-updated-ibus" {
            let deadline = Instant::now() + Duration::from_secs(25);
            while fs::read_to_string(root.join(".update/ibus-ready"))
                .ok()
                .as_ref()
                != Some(&state.generation)
            {
                if Instant::now() >= deadline {
                    result = json!({"phase":"error","message":"更新後の起動を確認できません。入力メソッドで Kaeru を選び直してください。"});
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        *FINISHED.lock().map_err(|_| BUSY)? = Some(result);
    }
    Ok(())
}

#[derive(Deserialize, Serialize)]
struct Pending {
    applying: bool,
    prior: Installed,
    target: Installed,
}

fn switch(root: &Path, release: &Installed) -> Result<(), String> {
    let temp = tempfile::tempdir_in(root.join(".update")).map_err(disk)?;
    let link = temp.path().join("current");
    symlink(release.relative(), &link).map_err(disk)?;
    fs::rename(link, root.join("current")).map_err(disk)?;
    sync(root)
}

fn clear(dir: &Path) -> Result<(), String> {
    fs::remove_file(dir.join("pending")).map_err(disk)?;
    sync(dir)
}

fn resume(root: &Path, key: &[u8]) -> Result<(), String> {
    let dir = root.join(".update");
    let pending: Pending = load(&dir.join("pending"))?;
    if !pending.applying {
        let state: Installed = load(&dir.join("state"))?;
        if !state.valid()
            || state.id != pending.prior.id
            || state.generation != pending.prior.generation
            || fs::read_link(root.join("current")).map_err(disk)? != state.relative()
        {
            return Err(REPAIR.into());
        }
        return clear(&dir);
    }
    let _leases = lock_file(&dir, "leases")?;
    recover(root, key, probe)
}
fn recover(
    root: &Path,
    key: &[u8],
    check: impl Fn(&Path, &Installed) -> Result<(), String>,
) -> Result<(), String> {
    let dir = root.join(".update");
    let Pending { prior, target, .. } = load(&dir.join("pending"))?;
    let state: Installed = load(&dir.join("state"))?;
    if !state.valid()
        || !prior.valid()
        || !target.valid()
        || state.id != prior.id
        || state.id != target.id
    {
        return Err(REPAIR.into());
    }
    if state == target {
        if fs::read_link(root.join("current")).map_err(disk)? != target.relative() {
            return Err(REPAIR.into());
        }
        target.check(root, key)?;
    } else if state.generation == prior.generation
        && state.version == prior.version
        && (state.receipt.is_none() || state.receipt == prior.receipt)
    {
        prior.check(root, key)?;
        if fs::read_link(root.join("current")).map_err(disk)? != prior.relative() {
            switch(root, &prior)?;
        }
        check(root, &prior)?;
        save(&dir.join("state"), &prior)?;
    } else {
        return Err(REPAIR.into());
    }
    clear(&dir)
}

fn apply(root: &Path, key: &[u8], offer: &Offer) -> Result<(), String> {
    let dir = root.join(".update");
    let mut prior = current(root)?;
    if now() >= offer.expires
        || !valid_id(&offer.token)
        || prior.id != offer.id
        || dir.join("pending").try_exists().map_err(disk)?
    {
        return Err(BUSY.into());
    }
    let status = |phase: &str| publish(&dir, &offer.token, json!({"phase":phase}));
    let dir = &dir;
    let progress = |phase: &'static str| {
        move |n: u64, total: u64| {
            let _ = publish(
                dir,
                &offer.token,
                json!({"phase":phase,"percent":n*100/total}),
            );
        }
    };
    let releases = dir.join("releases");
    let old = prior.path(root);
    if prior.receipt.is_none() {
        let tmp = tempfile::tempdir_in(&releases).map_err(disk)?;
        let receipt = archive::fetch(
            tmp.path(),
            key,
            &prior.id,
            VERSION,
            VERSION,
            None,
            progress("bootstrap"),
        )?;
        status("verify")?;
        archive::compare(&tmp.path().join("tree"), &old.join("tree"))?;
        for name in [INDEX, SIGNATURE, PACKAGE] {
            fs::rename(tmp.path().join(name), old.join(name)).map_err(disk)?;
        }
        sync(&old)?;
        prior.receipt = Some(receipt);
    }
    prior.check(root, key)?;
    let temp = tempfile::tempdir_in(&releases).map_err(disk)?;
    let receipt = archive::fetch(
        temp.path(),
        key,
        &prior.id,
        VERSION,
        &offer.version,
        Some(offer.size),
        progress("download"),
    )?;
    status("verify")?;
    let target = Installed {
        id: prior.id.clone(),
        version: offer.version.clone(),
        generation: offer.token.clone(),
        receipt: Some(receipt),
    };
    let dest = target.path(root);
    fs::rename(temp.path(), &dest).map_err(disk)?;
    sync(&releases)?;
    let pending = Pending {
        prior,
        target,
        applying: false,
    };
    let outcome = (|| {
        probe(root, &pending.prior)
            .map_err(|_| "現行版の起動と変換を確認できません。モデルと辞書を確認してください。")?;
        if current(root)?.generation != pending.prior.generation {
            return Err(INVALID.into());
        }
        activate(root, key, &pending, probe, Duration::from_secs(90))
    })();
    if outcome.is_err()
        && !dir.join("pending").exists()
        && load::<Installed>(&dir.join("state")).is_ok_and(|s| s.generation != offer.token)
    {
        let _ = fs::remove_dir_all(dest);
    }
    outcome
}

fn probe_space(root: &Path, release: &Installed) -> Result<i64, String> {
    Ok((16i64 << 20)
        + fs::metadata(release.path(root).join("tree/bin/kaeru-ime"))
            .map_err(disk)?
            .len() as i64)
}
fn reserve(
    dir: &Path,
    pending: &Pending,
    allocate: impl FnOnce(&File, i64) -> io::Result<()>,
) -> Result<File, String> {
    let root = dir.parent().ok_or(INVALID)?;
    let bytes = probe_space(root, &pending.prior)? + probe_space(root, &pending.target)?;
    let file = tempfile::tempfile_in(dir).map_err(disk)?;
    allocate(&file, bytes).map_err(disk)?;
    Ok(file)
}

fn activate(
    root: &Path,
    key: &[u8],
    pending: &Pending,
    check: impl Fn(&Path, &Installed) -> Result<(), String>,
    timeout: Duration,
) -> Result<(), String> {
    let dir = root.join(".update");
    let status = |phase: &str| publish(&dir, &pending.target.generation, json!({"phase":phase}));
    let leases = admission::guard(&dir, "leases")?;
    // Reserve rollback workspace before the gate closes. Allocation errors leave clients running.
    let space = reserve(&dir, pending, |file, bytes| {
        use std::os::fd::AsRawFd;
        let code = unsafe { libc::posix_fallocate(file.as_raw_fd(), 0, bytes) };
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code));
        }
        Ok(())
    })?;
    save(&dir.join("pending"), pending)?;
    let switch_result = (|| {
        status("waiting")?;
        let start = Instant::now();
        while leases.try_lock().is_err() {
            if start.elapsed() >= timeout {
                return Err("入力を確定し、ほかの設定画面を閉じてから再試行してください。".into());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        status("applying")?;
        let state: Installed = load(&dir.join("state"))?;
        if state.id != pending.prior.id
            || state.generation != pending.prior.generation
            || state.version != pending.prior.version
            || fs::read_link(root.join("current")).map_err(disk)? != state.relative()
        {
            return Err(INVALID.into());
        }
        pending.prior.check(root, key)?;
        let target = &pending.target;
        let receipt = archive::recheck(
            &target.path(root),
            key,
            &state.id,
            Purpose::Offer {
                installed: &state.version,
                expected_tag: &format!("v{}", target.version),
                now: now(),
            },
        )?;
        if target.receipt.as_ref() != Some(&receipt) {
            return Err(INVALID.into());
        }
        if admission::root().is_some() && current(root)? != state {
            return Err(INVALID.into());
        }
        admission::guard(&dir, "leases")?;
        admission::guard(&dir, "lock")?;
        save(
            &dir.join("pending"),
            &json!({"prior":pending.prior,"target":pending.target,"applying":true}),
        )?;
        // Make the target's share available to the probe, keeping rollback space allocated.
        space
            .set_len(probe_space(root, &pending.prior)? as u64)
            .map_err(disk)?;
        switch(root, target)?;
        status("restarting")?;
        check(root, target)?;
        save(&dir.join("state"), target)?;
        Ok(())
    })();
    drop(space);
    if let Err(reason) = switch_result {
        if fs::read_link(root.join("current")).map_err(disk)? == pending.prior.relative() {
            clear(&dir)?;
            return Err(reason);
        }
        let _ = status("restoring");
        recover(root, key, check).map_err(|_| REPAIR)?;
        if load::<Installed>(&dir.join("state"))? == pending.target {
            return Ok(());
        }
        return Err(format!("{reason} 以前の版に戻しました。"));
    }
    clear(&dir)
}

fn probe(root: &Path, state: &Installed) -> Result<(), String> {
    let tree = state.path(root).join("tree");
    probe_tree(
        &root.join(".update"),
        &tree.join("bin"),
        &tree.join("lib"),
        &tree.join("lexicon"),
        &root.join("models/kaeru-large-Q5_K_M.gguf"),
        &state.version,
    )
}
pub(super) fn is_v2_target(version: &str) -> bool {
    semver::Version::parse(version).is_ok_and(|v| v >= semver::Version::new(0, 4, 0))
}

fn has_klex_magic(path: &Path) -> bool {
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 8];
    use std::io::Read;
    f.read_exact(&mut magic).is_ok() && &magic == b"KRUVOC01"
}

fn has_orphan_ggml(lib: &Path) -> bool {
    fs::read_dir(lib).is_ok_and(|entries| {
        entries.flatten().any(|e| {
            e.file_name().to_str().is_some_and(|n| {
                n.starts_with("libggml") && (n.ends_with(".so") || n.contains(".so."))
            })
        })
    })
}

pub(super) fn probe_args(
    ime: &Path,
    lib: &Path,
    lexicon: &Path,
    model: &Path,
    version: &str,
) -> Result<Vec<std::ffi::OsString>, String> {
    const FAILED: &str = "新しい版の起動と変換を確認できませんでした。";
    let mut args: Vec<std::ffi::OsString> = vec!["-E".into(), "-s".into(), "smoke.py".into()];
    let libllama = lib.join("libllama.so");
    if libllama.symlink_metadata().is_ok() {
        args.extend([
            "--".into(),
            ime.as_os_str().to_os_string(),
            "ibus-stdio".into(),
            "--llama-dylib".into(),
            libllama.into_os_string(),
            "--model".into(),
            model.as_os_str().to_os_string(),
            "--lexicon-dir".into(),
            lexicon.as_os_str().to_os_string(),
        ]);
        return Ok(args);
    }
    if !is_v2_target(version)
        || has_orphan_ggml(lib)
        || !has_klex_magic(&lexicon.join("vocab_trie.klex"))
    {
        return Err(FAILED.into());
    }
    let v2_dir = model.parent().map(|d| d.join("kaeru-v2-20m"));
    if let Some(v2_dir) = v2_dir
        .filter(|d| d.join("explorer.k3").is_file() && d.join("charlm.kclm").is_file())
    {
        args.extend([
            "--".into(),
            ime.as_os_str().to_os_string(),
            "ibus-stdio".into(),
            "--model-dir".into(),
            v2_dir.into_os_string(),
            "--lexicon-dir".into(),
            lexicon.as_os_str().to_os_string(),
        ]);
    } else {
        args.extend([
            "--lexical-only".into(),
            "--".into(),
            ime.as_os_str().to_os_string(),
            "ibus-stdio".into(),
            "--demo-rules".into(),
        ]);
    }
    Ok(args)
}

pub(super) fn probe_tree(
    profile_parent: &Path,
    bin: &Path,
    lib: &Path,
    lexicon: &Path,
    model: &Path,
    version: &str,
) -> Result<(), String> {
    const FAILED: &str = "新しい版の起動と変換を確認できませんでした。";
    let tmp = tempfile::tempdir_in(profile_parent).map_err(disk)?;
    let profile = tmp.path();
    let isolated = |name: &Path| {
        let mut cmd = Command::new(name);
        cmd.current_dir(profile)
            .env_remove("KAERU_IME_CONFIG")
            .env_remove("PYTHONPATH")
            .env_remove("LD_LIBRARY_PATH")
            .env("HOME", profile)
            .env("XDG_DATA_HOME", profile)
            .env("XDG_CONFIG_HOME", profile)
            .env("XDG_CACHE_HOME", profile)
            .env("XDG_STATE_HOME", profile);
        if lib.is_dir() {
            cmd.env("LD_LIBRARY_PATH", lib);
        }
        cmd
    };
    let ime = profile.join("kaeru-ime");
    fs::copy(bin.join("kaeru-ime"), &ime).map_err(disk)?;
    for (name, arg) in [
        (&ime, "--kaeru-version"),
        (&bin.join("kaeru-settings"), "--kaeru-probe"),
    ] {
        let out = isolated(Path::new("/usr/bin/timeout"))
            .arg("30")
            .arg(name)
            .arg(arg)
            .output()
            .map_err(disk)?;
        if !out.status.success() || out.stdout != format!("{}\n", version).as_bytes() {
            return Err(FAILED.into());
        }
    }
    fs::write(
        profile.join("engine_probe.py"),
        include_str!("../../../../../scripts/engine_probe.py"),
    )
    .map_err(disk)?;
    fs::write(
        profile.join("smoke.py"),
        include_str!("../../../../../scripts/smoke-engine.py"),
    )
    .map_err(disk)?;
    let args = probe_args(&ime, lib, lexicon, model, version)?;
    let result = isolated(Path::new("/usr/bin/python3"))
        .args(args)
        .stdout(Stdio::null())
        .status()
        .map_err(disk)?;
    result.success().then_some(()).ok_or(FAILED.into())
}
