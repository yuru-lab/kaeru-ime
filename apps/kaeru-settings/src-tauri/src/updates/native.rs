use super::{
    key,
    transfer::{self, INDEX, INDEX_LIMIT, SIGNATURE},
    Asset, Plan, INVALID,
};
use crate::update_index::{self, Channel, Purpose};
use kaeru_ime::VERSION;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::{ChildStdin, Command, Stdio},
    sync::Mutex,
    time::{Duration, Instant, UNIX_EPOCH},
};

pub(super) fn token() -> Result<String, String> {
    use ring::rand::SecureRandom;
    let mut bytes = [0; 16];
    ring::rand::SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| INVALID)?;
    Ok(hex::encode(bytes))
}
#[cfg(target_os = "linux")]
use super::deb as platform;
#[cfg(target_os = "macos")]
use super::macos as platform;
#[cfg(windows)]
use super::windows as platform;

fn disk(e: io::Error) -> String {
    format!("更新の準備に失敗しました（{e}）。権限と空き容量を確認してください。")
}

fn sizes(channel: Channel, version: &str, assets: &[Asset]) -> Option<Vec<u64>> {
    let unique = |name: &str, max: u64| {
        let mut iter = assets.iter().filter(|a| a.name == name);
        let n = iter.next()?.size;
        (iter.next().is_none() && (1..=max).contains(&n)).then_some(n)
    };
    unique(INDEX, INDEX_LIMIT)?;
    if unique(SIGNATURE, 64)? != 64 {
        return None;
    }
    let mut sizes = Vec::new();
    if channel == Channel::Homebrew {
        sizes.push(unique(&Channel::MacArchive.target(version).3, 1 << 32)?);
    }
    sizes.push(unique(
        &channel.target(version).3,
        if channel == Channel::Homebrew {
            1 << 20
        } else {
            1 << 32
        },
    )?);
    Some(sizes)
}

#[cfg(windows)]
fn regular(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    let f = File::options()
        .read(true)
        .custom_flags(0x00200000)
        .open(path)?; // OPEN_REPARSE_POINT
    let meta = f.metadata()?;
    if !meta.is_file() || meta.file_attributes() & 0x400 != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(f)
}

#[cfg(unix)]
fn regular(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let f = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = f.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(f)
}

fn package_index(
    dir: &Path,
    plan: &Plan,
    key: &[u8],
    prior: bool,
    receipt: Option<&update_index::Receipt>,
) -> Result<update_index::VerifiedIndex, String> {
    if !dir.symlink_metadata().map_err(disk)?.is_dir() {
        return Err(INVALID.into());
    }
    let read = |name: &str, limit: u64| -> Result<Vec<u8>, String> {
        let mut buf = Vec::new();
        regular(&dir.join(name))
            .map_err(disk)?
            .take(limit + 1)
            .read_to_end(&mut buf)
            .map_err(disk)?;
        Ok(buf)
    };
    let tag = format!("v{}", plan.target);
    let now = UNIX_EPOCH.elapsed().map_err(|_| INVALID)?.as_secs();
    let purpose = if let Some(prior) = receipt {
        Purpose::Recovery { prior }
    } else if prior {
        Purpose::Bootstrap {
            installed: &plan.installed,
            now,
        }
    } else {
        Purpose::Offer {
            installed: &plan.installed,
            expected_tag: &tag,
            now,
        }
    };
    update_index::verify(
        &read(INDEX, INDEX_LIMIT)?,
        &read(SIGNATURE, 64)?,
        key,
        &plan.id,
        plan.channel,
        purpose,
    )
    .map_err(|_| "配布物の署名・有効期限・版を確認できません。公式ページをご確認ください。".into())
}

fn verify_with(
    plan: &Plan,
    stage: &Path,
    key: &[u8],
    retained: Option<&update_index::Receipt>,
) -> Result<(), String> {
    for (name, prior) in [("prior", true), ("target", false)] {
        let dir = stage.join(name);
        package_index(&dir, plan, key, prior, retained.filter(|_| prior))?
            .verify_staged(|file| regular(&dir.join(file)))
            .map_err(|_| {
                "更新ファイルの内容が署名済みの記録と一致しません。再取得してください。"
            })?;
    }
    Ok(())
}

pub(super) fn verify_pair(plan: &Plan, stage: &Path) -> Result<(), String> {
    verify_with(
        plan,
        stage,
        &key()?,
        platform::prior_receipt(plan)?.as_ref(),
    )
}

// Only for a protected pending directory after the OS helper checks its seal.
#[cfg(any(target_os = "linux", windows))]
pub(super) fn verify_recovery_pair(plan: &Plan, stage: &Path) -> Result<(), String> {
    let key = key()?;
    for (name, version) in [("prior", &plan.installed), ("target", &plan.target)] {
        let dir = stage.join(name);
        let mut bytes = Vec::new();
        regular(&dir.join(INDEX))
            .map_err(disk)?
            .take(INDEX_LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(disk)?;
        let hash = hex::encode(ring::digest::digest(&ring::digest::SHA256, &bytes));
        let known = update_index::Receipt::retained(&plan.id, plan.channel, version, &hash);
        package_index(&dir, plan, &key, name == "prior", Some(&known))?
            .verify_staged(|file| regular(&dir.join(file)))?;
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    plan: Plan,
    sizes: Vec<u64>,
}

fn fetch(
    retained: Option<(&Path, &update_index::Receipt)>,
    get: impl Fn(&Path, &str, &str, u64, &dyn Fn(u64, u64)) -> Result<(), String>,
    request: &Request,
    stage: &Path,
    key: &[u8],
    notify: &dyn Fn(Value),
) -> Result<(), String> {
    let plan = &request.plan;
    for (folder, version, phase) in [
        ("prior", &plan.installed, "bootstrap"),
        ("target", &plan.target, "download"),
    ] {
        let dir = stage.join(folder);
        fs::create_dir(&dir).map_err(disk)?;
        let source = retained.filter(|_| folder == "prior");
        let load = |name: &str, limit: u64, progress: &dyn Fn(u64, u64)| {
            let Some((root, _)) = source else {
                return get(&dir, &format!("v{version}"), name, limit, progress);
            };
            let mut file = regular(&root.join(name)).map_err(disk)?.take(limit + 1);
            let mut out = File::create_new(dir.join(name)).map_err(disk)?;
            if io::copy(&mut file, &mut out).map_err(disk)? > limit {
                return Err(INVALID.into());
            }
            out.sync_all().map_err(disk)
        };
        let phase = if source.is_some() { "verify" } else { phase };
        notify(json!({"phase":phase}));
        load(INDEX, INDEX_LIMIT, &|_, _| {})?;
        load(SIGNATURE, 64, &|_, _| {})?;
        let index = package_index(
            &dir,
            plan,
            key,
            folder == "prior",
            source.map(|(_, receipt)| receipt),
        )?;
        if folder == "target"
            && !index
                .files()
                .map(|(_, size)| size)
                .eq(request.sizes.iter().copied())
        {
            return Err(INVALID.into());
        }
        let total: u64 = index.files().map(|(_, size)| size).sum();
        let mut done = 0;
        for (file, size) in index.files() {
            load(file, size, &|bytes, _| {
                notify(json!({"phase":phase,"percent":(done+bytes)*100/total}))
            })?;
            done += size;
        }
        notify(json!({"phase":"verify"}));
        index
            .verify_staged(|name| regular(&dir.join(name)))
            .map_err(|_| INVALID)?;
    }
    Ok(())
}

fn current(plan: &Plan) -> bool {
    let Ok(version) = semver::Version::parse(&plan.target) else {
        return false;
    };
    plan.installed == VERSION
        && version.pre.is_empty()
        && version.build.is_empty()
        && semver::Version::parse(VERSION).is_ok_and(|installed| version > installed)
        && plan.token.len() == 32
        && plan.token.bytes().all(|b| b.is_ascii_hexdigit())
        && platform::identify() == Some((plan.channel, plan.id.clone()))
}

// The private pipe is the only route from a live, frozen Settings page.
// A close before ready aborts staging. A close after ready cannot kill the installer.
fn worker() -> Result<(), String> {
    let key = key()?;
    let mut line = String::new();
    io::stdin()
        .lock()
        .take(4097)
        .read_line(&mut line)
        .map_err(disk)?;
    if line.len() > 4096 {
        return Err(INVALID.into());
    }
    let request: Request = serde_json::from_str(&line).map_err(|_| INVALID)?;
    let plan = &request.plan;
    if !current(plan) {
        return Err(INVALID.into());
    }
    let stage = tempfile::tempdir().map_err(disk)?;
    let notify = |mut event: Value| {
        event["transaction"] = json!(plan.token);
        let _ = writeln!(io::stdout().lock(), "{event}");
    };
    let retained = platform::retained()?;
    let receipt = platform::prior_receipt(plan)?;
    if retained.is_some() != receipt.is_some() {
        return Err(INVALID.into());
    }
    fetch(
        retained.as_deref().zip(receipt.as_ref()),
        transfer::get,
        &request,
        stage.path(),
        &key,
        &notify,
    )?;
    notify(json!({"phase":"waiting"}));
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut response = [0; 32];
        if io::stdin().read_exact(&mut response).is_ok() {
            let _ = send.send(response);
        }
    });
    if !receive
        .recv_timeout(Duration::from_secs(180))
        .is_ok_and(|reply| reply == plan.token.as_bytes())
    {
        return Err("設定の保存を確認できません。編集を終え、設定を開き直してください。".into());
    }
    if !current(plan) {
        return Err(INVALID.into());
    }
    verify_pair(plan, stage.path())?;
    let phase = |name: &str| notify(json!({"phase":name}));
    phase("applying");
    platform::apply(plan, stage.path(), &phase)?;
    phase("restarting");
    Ok(())
}

enum Session {
    Idle,
    Disabled,
    Offered(Request, Instant),
    Running {
        progress: Value,
        ready: Option<ChildStdin>,
    },
    #[cfg(unix)]
    Restart(std::path::PathBuf, String, bool),
    Finished(Value),
}
static SESSION: Mutex<Session> = Mutex::new(Session::Idle);

fn invalidate_view(state: &mut Session) {
    match state {
        Session::Idle | Session::Offered(..) => *state = Session::Disabled,
        // Closing the pipe before handoff prevents a replacement view approving the staged update.
        Session::Running { ready: Some(_), .. } => {
            *state = Session::Finished(
                json!({"phase":"error","message":"更新を中止しました。設定を開き直してください。"}),
            )
        }
        _ => {}
    }
}

pub(super) fn invalidate() {
    if let Ok(mut state) = SESSION.lock() {
        invalidate_view(&mut state);
    }
}

pub(super) fn offer(version: &str, assets: &[Asset]) {
    if key().is_err() {
        return;
    }
    let Some((channel, id)) = platform::identify() else {
        return;
    };
    let (Some(sizes), Ok(token)) = (sizes(channel, version, assets), token()) else {
        return;
    };
    let plan = Plan {
        channel,
        id,
        installed: VERSION.into(),
        target: version.into(),
        token,
    };
    if !current(&plan) {
        return;
    }
    if let Ok(mut state) = SESSION.lock() {
        if matches!(*state, Session::Idle) {
            *state = Session::Offered(
                Request { plan, sizes },
                Instant::now() + Duration::from_secs(900),
            );
        }
    }
}

pub(super) fn status() -> Result<Option<Value>, String> {
    let state = SESSION.lock().map_err(|_| INVALID)?;
    #[cfg(unix)]
    let mut state = state;
    Ok(match &*state {
        Session::Idle if key().is_ok() && platform::identify().is_some() => {
            Some(json!({"phase":"managed"}))
        }
        Session::Idle | Session::Disabled => None,
        Session::Offered(req, expires) if Instant::now() < *expires => {
            Some(json!({"phase":"offer","token":req.plan.token}))
        }
        Session::Offered(..) => Some(json!({"phase":"unavailable","message":INVALID})),
        Session::Running { progress, .. } | Session::Finished(progress) => Some(progress.clone()),
        #[cfg(unix)]
        Session::Restart(exe, version, restored) => {
            let mut command = Command::new(exe);
            command.args([
                if *restored {
                    "--kaeru-native-restored"
                } else {
                    "--kaeru-native-updated"
                },
                version,
            ]);
            use std::os::unix::process::CommandExt;
            let error = command.exec();
            let result = json!({"phase":"repair","message":format!("設定を再起動できません（{error}）。設定を開き直してください。")});
            *state = Session::Finished(result.clone());
            Some(result)
        }
    })
}

fn take_offer(state: &mut Session, token: &str) -> Result<Request, String> {
    if !matches!(state,Session::Offered(req,until) if req.plan.token==token && Instant::now()<*until)
    {
        return Err(INVALID.into());
    }
    let Session::Offered(req, _) = std::mem::replace(state, Session::Disabled) else {
        unreachable!()
    };
    Ok(req)
}

pub(super) fn start(token: &str) -> Result<(), String> {
    let mut state = SESSION.lock().map_err(|_| INVALID)?;
    let req = take_offer(&mut state, token)?;
    #[cfg(unix)]
    let exe = std::env::current_exe().map_err(disk)?;
    #[cfg(windows)]
    let exe = platform::worker_path();
    let mut child = Command::new(&exe)
        .arg("--kaeru-native-worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(disk)?;
    let mut input = child.stdin.take().ok_or(INVALID)?;
    let output = child.stdout.take().ok_or(INVALID)?;
    let payload = serde_json::to_string(&req).map_err(|_| INVALID)?;
    if let Err(e) = writeln!(input, "{payload}") {
        drop(input);
        let _ = child.wait();
        return Err(disk(e));
    }
    *state = Session::Running {
        progress: json!({"phase":"verify"}),
        ready: Some(input),
    };
    std::thread::spawn(move || {
        let mut message = INVALID.to_string();
        let mut repair = false;
        #[cfg(unix)]
        let mut terminal = None;
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            let Ok(event) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if let Some(error) = event["failure"].as_str() {
                message = error.into();
                continue;
            }
            if event["transaction"] != req.plan.token {
                continue;
            }
            let Ok(mut state) = SESSION.lock() else {
                break;
            };
            let Session::Running {
                progress,
                ready: _handoff,
            } = &mut *state
            else {
                break;
            };
            repair |= event["phase"] == "repair";
            #[cfg(windows)]
            if !repair && event["phase"] == "closing" && _handoff.is_none() {
                // The installed binaries must be closed. The separate worker owns relaunch.
                std::process::exit(0);
            }
            #[cfg(unix)]
            {
                terminal = match event["phase"].as_str() {
                    Some("restored") => Some(true),
                    Some("restarting") => Some(false),
                    _ => None,
                };
            }
            if !repair {
                *progress = event;
            }
        }
        let result = child.wait();
        let Ok(mut state) = SESSION.lock() else {
            return;
        };
        let Session::Running { ready, .. } = &*state else {
            return;
        };
        let released = ready.is_none();
        #[cfg(unix)]
        if let Some(restored) = terminal {
            if released
                && !repair
                && result.as_ref().ok().and_then(|s| s.code()) == Some(i32::from(restored))
            {
                let version = if restored {
                    req.plan.installed
                } else {
                    req.plan.target
                };
                *state = Session::Restart(exe, version, restored);
                return;
            }
            repair = true;
        }
        if released
            && (result.as_ref().ok().and_then(|s| s.code()) != Some(1)
                || repair
                || acquire().is_err())
        {
            repair = true;
        }
        let phase = if repair { "repair" } else { "error" };
        *state = Session::Finished(json!({"phase":phase,"message":message}));
    });
    Ok(())
}

fn acquire() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        *super::linux::LEASE.lock().map_err(|_| INVALID)? = kaeru_ime::admission::enter()?;
    }
    #[cfg(target_os = "macos")]
    platform::acquire()?;
    Ok(())
}

pub(super) fn ready() -> Result<(), String> {
    let mut state = SESSION.lock().map_err(|_| INVALID)?;
    let Session::Running { progress, ready } = &mut *state else {
        return Err(INVALID.into());
    };
    if progress["phase"] != "waiting" {
        return Err(INVALID.into());
    }
    let tx = progress["transaction"].as_str().ok_or(INVALID)?;
    #[cfg(target_os = "linux")]
    super::linux::LEASE.lock().map_err(|_| INVALID)?.take();
    #[cfg(target_os = "macos")]
    platform::release()?;
    ready
        .take()
        .ok_or(INVALID)?
        .write_all(tx.as_bytes())
        .map_err(disk)
}

pub(crate) fn startup() -> Result<(), String> {
    let arg = std::env::args_os().nth(1);
    if let Some(result) = platform::entry() {
        result?;
        std::process::exit(0);
    }
    match arg.as_ref().and_then(|s| s.to_str()) {
        Some("--kaeru-probe") => return super::probe(),
        Some("--kaeru-native-worker") => {
            if let Err(message) = worker() {
                let _ = writeln!(io::stdout().lock(), "{}", json!({"failure":message}));
                std::process::exit(1)
            }
            std::process::exit(0)
        }
        Some(mode @ ("--kaeru-native-updated" | "--kaeru-native-restored")) => {
            if std::env::args_os().nth(2).as_deref() != Some(std::ffi::OsStr::new(VERSION)) {
                return Err(INVALID.into());
            }
            *SESSION.lock().map_err(|_| INVALID)? = Session::Finished(
                if mode == "--kaeru-native-restored" {
                    json!({"phase":"error","message":format!("更新に失敗したため {VERSION} に戻しました。設定を開き直して再試行してください。")})
                } else {
                    json!({"phase":"done","message":format!("Kaeru IME {VERSION} に更新しました")})
                },
            );
        }
        _ => {}
    }
    #[cfg(target_os = "linux")]
    super::linux::startup()?;
    Ok(())
}

#[cfg(test)]
mod tests;
