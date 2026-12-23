//! A fixed pkexec child receives bytes only. No client paths or command arguments.
use super::{native::verify_pair, Plan};
use crate::update_index::Channel;
use kaeru_ime::{admission::deb, VERSION};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const HELPER: &str = "/usr/lib/kaeru-ime/kaeru-deb-update";
const STATE: &str = "/var/lib/kaeru-ime";
const MODEL: &str = "/usr/share/kaeru-ime/models/kaeru-large-Q5_K_M.gguf";
const INVALID: &str = "deb 版の更新情報が一致しません。公式パッケージを確認してください。";
const REPAIR: &str = "deb 版の復旧が必要です。管理者が dpkg の状態と更新記録を確認してください。";

fn disk(e: io::Error) -> String {
    format!("deb 更新処理に失敗しました（{e}）。権限と空き容量を確認してください。")
}

fn tool(name: &str) -> Command {
    let mut cmd = Command::new(name);
    cmd.env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .env("LC_ALL", "C")
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    cmd
}

fn output(cmd: &mut Command) -> Result<String, String> {
    let out = cmd.stdout(Stdio::piped()).output().map_err(disk)?;
    if !out.status.success() {
        return Err(INVALID.into());
    }
    String::from_utf8(out.stdout).map_err(|_| INVALID.into())
}

fn helper_installed() -> bool {
    Path::new(HELPER).ancestors().all(|path| {
        path.symlink_metadata().is_ok_and(|m| {
            m.uid() == 0
                && m.mode() & 0o6022 == 0
                && if path == Path::new(HELPER) {
                    m.is_file() && m.mode() & 0o111 == 0o111
                } else {
                    m.is_dir()
                }
        })
    }) && output(tool("/usr/bin/dpkg-query").args(["--search", HELPER]))
        .is_ok_and(|s| s == format!("kaeru-ime: {HELPER}\n"))
}

pub(super) fn identify() -> Option<(Channel, String)> {
    if Path::new(STATE).join("retained").try_exists().ok()?
        || !deb::is_settings(&std::env::current_exe().ok()?)
        || !helper_installed()
        || !deb::installed()
        || [
            "/usr/bin/pkexec",
            "/usr/bin/timeout",
            "/usr/bin/python3",
            MODEL,
        ]
        .iter()
        .any(|p| !Path::new(p).is_file())
    {
        return None;
    }
    let id = fs::read_to_string(Path::new(STATE).join("install-id")).ok()?;
    Some((Channel::LinuxDeb, id.trim_end().to_owned()))
}

fn send(w: &mut impl Write, n: u64, r: impl Read) -> Result<(), String> {
    w.write_all(&n.to_be_bytes()).map_err(disk)?;
    if io::copy(&mut r.take(n), w).map_err(disk)? != n {
        return Err(INVALID.into());
    }
    Ok(())
}

fn receive(r: &mut impl Read, max: u64, w: &mut impl Write) -> Result<(), String> {
    let mut bytes = [0; 8];
    r.read_exact(&mut bytes).map_err(disk)?;
    let n = u64::from_be_bytes(bytes);
    if !(1..=max).contains(&n) || io::copy(&mut r.take(n), w).map_err(disk)? != n {
        return Err(INVALID.into());
    }
    Ok(())
}

fn frame(r: &mut impl Read, max: u64) -> Result<Vec<u8>, String> {
    let mut v = Vec::new();
    receive(r, max, &mut v)?;
    Ok(v)
}

fn package(version: &str) -> String {
    format!("kaeru-ime_{version}_amd64.deb")
}

fn transfer(
    plan: &Plan,
    stage: &Path,
    mut file: impl FnMut(&Path, u64) -> Result<(), String>,
) -> Result<(), String> {
    for (dir, v) in [("prior", &plan.installed), ("target", &plan.target)] {
        let base = stage.join(dir);
        file(&base.join("update-index.json"), 16384)?;
        file(&base.join("update-index.sig"), 64)?;
        file(&base.join(package(v)), 1 << 32)?;
    }
    Ok(())
}

fn probe(version: &str) -> Result<(), String> {
    super::linux::probe_tree(
        &std::env::temp_dir(),
        Path::new("/usr/lib/kaeru-ime"),
        Path::new("/usr/lib/kaeru-ime/lib"),
        Path::new("/usr/share/kaeru-ime/lexicon"),
        Path::new(MODEL),
        version,
    )
}

pub(super) fn apply(plan: &Plan, stage: &Path, phase: &dyn Fn(&str)) -> Result<(), String> {
    if identify() != Some((plan.channel, plan.id.clone())) {
        return Err(INVALID.into());
    }
    probe(&plan.installed)?;
    verify_pair(plan, stage)?;
    client(Some((plan, stage)), phase)
}

fn client(update: Option<(&Plan, &Path)>, phase: &dyn Fn(&str)) -> Result<(), String> {
    let mut child = Command::new("/usr/bin/pkexec")
        .args(["--disable-internal-agent", HELPER])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(disk)?;
    let mut request = child.stdin.take().ok_or(INVALID)?;
    let response = (|| {
        let mut reader = child.stdout.take().ok_or(INVALID)?;
        let recovered;
        let plan = if let Some((plan, stage)) = update {
            let bytes = serde_json::to_vec(plan).map_err(|_| INVALID)?;
            send(&mut request, bytes.len() as u64, bytes.as_slice())?;
            transfer(plan, stage, |path, max| {
                let f = File::open(path).map_err(disk)?;
                let size = f.metadata().map_err(disk)?.len();
                if size > max {
                    return Err(INVALID.into());
                }
                send(&mut request, size, f)
            })?;
            plan
        } else {
            send(&mut request, 1, b"R".as_slice())?;
            recovered =
                serde_json::from_slice::<Plan>(&frame(&mut reader, 1024)?).map_err(|_| INVALID)?;
            &recovered
        };
        let mut event = [0];
        while reader.read(&mut event).map_err(disk)? == 1 {
            let v = match event[0] {
                b'A' => {
                    phase("applying");
                    continue;
                }
                b'T' => &plan.target,
                b'R' => {
                    phase("restoring");
                    continue;
                }
                b'P' => &plan.installed,
                _ => return Err(INVALID.to_string()),
            };
            let healthy = probe(v).is_ok();
            request.write_all(&[healthy as u8]).map_err(disk)?;
        }
        Ok(())
    })();
    drop(request);
    let exit = child.wait().map_err(disk)?;
    if Path::new(STATE)
        .join("pending")
        .try_exists()
        .map_err(disk)?
    {
        phase("repair");
        return Err(REPAIR.into());
    }
    if matches!(exit.code(), Some(126 | 127)) {
        return Err("管理者の許可が得られませんでした。設定から再試行してください。".into());
    }
    response?;
    if !exit.success() {
        return Err(
            "更新を完了できませんでした。deb 版の状態を確認して設定を開き直してください。".into(),
        );
    }
    phase("restarting");
    Ok(())
}

fn status() -> Result<String, String> {
    output(tool("/usr/bin/dpkg-query").args([
        "--show",
        "--showformat=${Package} ${Architecture} ${Version} ${Status}\\n",
        "kaeru-ime",
    ]))
}

fn installed(v: &str) -> String {
    format!("kaeru-ime amd64 {v} install ok installed\n")
}

fn recoverable(s: &str, v: &str) -> bool {
    ["installed", "unpacked", "half-configured"]
        .iter()
        .any(|state| s == format!("kaeru-ime amd64 {v} install ok {state}\n"))
}

fn dpkg(path: &Path, simulate: bool) -> Result<(), String> {
    let mut cmd = tool("/usr/bin/dpkg");
    cmd.env("DPKG_FRONTEND_LOCKED", "1");
    if simulate {
        cmd.arg("--no-act");
    }
    if !cmd
        .args(["--no-triggers", "--install"])
        .arg(path)
        .status()
        .map_err(disk)?
        .success()
    {
        return Err("dpkg が更新を拒否しました。競合と依存パッケージを確認してください。".into());
    }
    Ok(())
}

fn inspect_package(
    path: &Path,
    v: &str,
    prior: bool,
) -> Result<std::collections::BTreeSet<std::path::PathBuf>, String> {
    let info = output(tool("/usr/bin/dpkg-deb").arg("-f").arg(path).args([
        "Package",
        "Version",
        "Architecture",
        "Conflicts",
        "Breaks",
        "Replaces",
        "Provides",
        "Multi-Arch",
        "Pre-Depends",
    ]))?;
    if info != format!("Package: kaeru-ime\nVersion: {v}\nArchitecture: amd64\n") {
        return Err(INVALID.into());
    }
    let mut child = tool("/usr/bin/dpkg-deb")
        .arg("--fsys-tarfile")
        .arg(path)
        .stdout(Stdio::piped())
        .spawn()
        .map_err(disk)?;
    let result = (|| {
        let mut archive = tar::Archive::new(child.stdout.take().ok_or(INVALID)?);
        let mut paths = std::collections::BTreeSet::new();
        let mut total = 0u64;
        for entry in archive.entries().map_err(disk)? {
            let mut file = entry.map_err(disk)?;
            let name = file.path().map_err(disk)?.into_owned();
            if name.components().any(|p| {
                !matches!(
                    p,
                    std::path::Component::CurDir | std::path::Component::Normal(_)
                )
            }) {
                return Err(INVALID.into());
            }
            let installed = Path::new("/").join(name.strip_prefix(".").unwrap_or(&name));
            let h = file.header();
            let kind = h.entry_type();
            if h.uid().map_err(disk)? != 0
                || h.gid().map_err(disk)? != 0
                || (!kind.is_symlink() && h.mode().map_err(disk)? & 0o6022 != 0)
            {
                return Err(INVALID.into());
            }
            if kind.is_dir() {
                continue;
            }
            total = total.saturating_add(file.size());
            if total > 8 << 30 || paths.len() >= 4096 || !paths.insert(installed.clone()) {
                return Err(INVALID.into());
            }
            if kind.is_symlink() {
                if file.link_name().map_err(disk)?.as_deref()
                    != Some(fs::read_link(&installed).map_err(disk)?.as_path())
                {
                    return Err(INVALID.into());
                }
            } else if !kind.is_file() {
                return Err(INVALID.into());
            } else if prior {
                let m = installed.symlink_metadata().map_err(disk)?;
                if !m.is_file() || m.uid() != 0 || m.mode() & 0o6022 != 0 {
                    return Err(INVALID.into());
                }
                let mut actual = File::open(&installed).map_err(disk)?;
                if installed == Path::new("/usr/share/ibus/component/kaeru-ime.xml") {
                    let mut xml = String::new();
                    file.take(65537).read_to_string(&mut xml).map_err(disk)?;
                    if xml.len() > 65536
                        || !xml.contains("<exec>/usr/lib/kaeru-ime/kaeru-ibus.sh --ibus</exec>")
                        || fs::read_to_string(&installed)
                            .map_err(disk)?
                            .replace("<layout>jp</layout>", "<layout>default</layout>")
                            != xml
                    {
                        return Err(INVALID.into());
                    }
                } else {
                    let mut a = [0; 65536];
                    let mut b = [0; 65536];
                    if m.len() != file.size() {
                        return Err(INVALID.into());
                    }
                    loop {
                        let n = file.read(&mut a).map_err(disk)?;
                        if n == 0 {
                            break;
                        }
                        actual.read_exact(&mut b[..n]).map_err(disk)?;
                        if a[..n] != b[..n] {
                            return Err(INVALID.into());
                        }
                    }
                }
            }
        }
        Ok(paths)
    })();
    let status = child.wait().map_err(disk)?;
    if !status.success() {
        return Err(INVALID.into());
    }
    result
}

fn evidence(dir: &Path) -> Result<ring::digest::Digest, String> {
    use ring::digest::{Context, SHA256};
    let mut digest = Context::new(&SHA256);
    for name in [
        "plan",
        "prior/update-index.json",
        "target/update-index.json",
    ] {
        let bytes = fs::read(dir.join(name)).map_err(disk)?;
        digest.update(&(bytes.len() as u64).to_be_bytes());
        digest.update(&bytes);
    }
    Ok(digest.finish())
}

fn validate(plan: &Plan, dir: &Path) -> Result<(), String> {
    verify_pair(plan, dir)?;
    let prior = inspect_package(
        &dir.join("prior").join(package(&plan.installed)),
        &plan.installed,
        true,
    )?;
    let target = inspect_package(
        &dir.join("target").join(package(&plan.target)),
        &plan.target,
        false,
    )?;
    if prior != target
        || !prior.contains(Path::new(HELPER))
        || !prior.contains(Path::new("/usr/share/ibus/component/kaeru-ime.xml"))
    {
        return Err(INVALID.into());
    }
    let owned = output(tool("/usr/bin/dpkg-query").arg("--search").args(&prior))?;
    let expected: std::collections::BTreeSet<_> = prior
        .iter()
        .map(|p| format!("kaeru-ime: {}", p.display()))
        .collect();
    if owned.lines().count() != prior.len() || owned.lines().any(|l| !expected.contains(l)) {
        return Err(INVALID.into());
    }
    Ok(())
}

fn publish(src: &Path, dst: &Path) -> Result<(), String> {
    fs::rename(src, dst).map_err(disk)?;
    File::open(STATE).and_then(|d| d.sync_all()).map_err(disk)
}

fn notify(code: u8) -> Result<(), String> {
    let mut out = io::stdout().lock();
    out.write_all(&[code])
        .and_then(|_| out.flush())
        .map_err(disk)
}

fn transact(
    plan: &Plan,
    stage: &Path,
    mut install: impl FnMut(&Path) -> Result<(), String>,
    mut query: impl FnMut() -> Result<String, String>,
    mut check: impl FnMut(u8) -> Result<(), String>,
    resume: bool,
    mut commit: impl FnMut(bool) -> Result<(), String>,
) -> Result<(), String> {
    let target = stage.join("target").join(package(&plan.target));
    let prior = stage.join("prior").join(package(&plan.installed));
    let result = if resume {
        Ok(())
    } else {
        let result = install(&target).and_then(|()| {
            if query()? != installed(&plan.target) {
                return Err(INVALID.into());
            }
            check(b'T')
        });
        if result.is_ok() {
            return commit(true);
        }
        result
    };
    check(b'R')?;
    let actual = query()?;
    if actual != installed(&plan.installed) {
        if !recoverable(&actual, &plan.target) && !recoverable(&actual, &plan.installed) {
            return Err(REPAIR.into());
        }
        install(&prior)?;
    }
    if query()? != installed(&plan.installed) {
        return Err(REPAIR.into());
    }
    check(b'P')?;
    commit(false)?;
    result
}

fn helper() -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    if !helper_installed()
        || std::env::args_os().len() != 1
        || std::env::var("PKEXEC_UID")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
            .is_none_or(|u| u == 0)
        || !fs::metadata("/proc/self").is_ok_and(|m| m.uid() == 0)
        || !Path::new(STATE)
            .symlink_metadata()
            .is_ok_and(|m| m.is_dir() && m.uid() == 0 && m.mode() & 0o022 == 0)
    {
        return Err(INVALID.into());
    }
    let root = Path::new(STATE);
    let writer = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(root.join("writer"))
        .map_err(disk)?;
    writer
        .try_lock()
        .map_err(|_| "別の更新処理が実行中です。完了後に再試行してください。")?;
    let pending = root.join("pending");
    let retained = root.join("retained");
    if retained.try_exists().map_err(disk)? || root.join("removed").try_exists().map_err(disk)? {
        return Err(INVALID.into());
    }
    let mut reader = io::stdin().lock();
    let bytes = frame(&mut reader, 1024)?;
    let resume = bytes == b"R";
    if resume != pending.try_exists().map_err(disk)? {
        return Err(INVALID.into());
    }
    let bytes = if resume {
        let meta = pending.symlink_metadata().map_err(disk)?;
        if !meta.is_dir() || meta.uid() != 0 || meta.mode() & 0o077 != 0 {
            return Err(REPAIR.into());
        }
        if fs::read(pending.join("evidence")).map_err(disk)? != evidence(&pending)?.as_ref() {
            return Err(REPAIR.into());
        }
        let sealed = fs::read(pending.join("plan")).map_err(disk)?;
        send(
            &mut io::stdout().lock(),
            sealed.len() as u64,
            sealed.as_slice(),
        )?;
        io::stdout().flush().map_err(disk)?;
        sealed
    } else {
        bytes
    };
    let plan: Plan = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
    if plan.channel != Channel::LinuxDeb
        || (!resume && (!deb::installed() || plan.installed != VERSION))
        || (resume && plan.installed != VERSION && plan.target != VERSION)
        || semver::Version::parse(&plan.installed).is_err()
        || semver::Version::parse(&plan.target).is_err()
        || fs::read_to_string(root.join("install-id")).map_err(disk)? != format!("{}\n", plan.id)
    {
        return Err(INVALID.into());
    }
    let temp = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(root)
        .map_err(disk)?;
    let stage = temp.path();
    if !resume {
        for name in ["prior", "target"] {
            fs::create_dir(stage.join(name)).map_err(disk)?;
        }
        transfer(&plan, stage, |path, max| {
            let mut f = File::create_new(path).map_err(disk)?;
            receive(&mut reader, max, &mut f)?;
            f.sync_all().map_err(disk)
        })?;
        let mut record = File::create_new(stage.join("plan")).map_err(disk)?;
        record
            .write_all(&bytes)
            .and_then(|_| record.sync_all())
            .map_err(disk)?;
        let mut seal = File::create_new(stage.join("evidence")).map_err(disk)?;
        seal.write_all(evidence(stage)?.as_ref())
            .and_then(|_| seal.sync_all())
            .map_err(disk)?;
        for name in ["prior", "target", "."] {
            File::open(stage.join(name))
                .and_then(|f| f.sync_all())
                .map_err(disk)?;
        }
        validate(&plan, stage)?;
        notify(b'A')?;
        publish(stage, &pending)?;
    } else if !pending.join("applying").try_exists().map_err(disk)? {
        return publish(&pending, &stage.join("stopped"));
    }
    let deadline = Instant::now() + Duration::from_secs(90);
    let ready = (|| {
        let lease = loop {
            match deb::exclusive() {
                Ok(f) => break f,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(100))
                }
                Err(e) => return Err(disk(e)),
            }
        };
        let frontend = deb::frontend_lock().map_err(disk)?;
        if !resume {
            validate(&plan, &pending)?;
            dpkg(&pending.join("target").join(package(&plan.target)), true)?;
            if status()? != installed(&plan.installed) {
                return Err(INVALID.into());
            }
            File::create_new(pending.join("applying"))
                .and_then(|f| f.sync_all())
                .map_err(disk)?;
            File::open(&pending)
                .and_then(|f| f.sync_all())
                .map_err(disk)?;
        }
        Ok((lease, frontend))
    })();
    let _guards = match ready {
        Ok(f) => f,
        Err(e) => {
            if !resume {
                publish(&pending, stage)?;
            }
            return Err(e);
        }
    };
    transact(
        &plan,
        &pending,
        |p| dpkg(p, false),
        status,
        |code| {
            if code == b'R' {
                // A closed progress pipe cannot cancel restoration.
                let _ = notify(b'R');
                if fs::read(pending.join("evidence")).map_err(disk)? != evidence(&pending)?.as_ref()
                {
                    return Err(REPAIR.into());
                }
                return verify_pair(&plan, &pending);
            }
            let (folder, v) = if code == b'T' {
                ("target", &plan.target)
            } else {
                ("prior", &plan.installed)
            };
            inspect_package(&pending.join(folder).join(package(v)), v, true)?;
            notify(code)?;
            let mut healthy = [0];
            reader.read_exact(&mut healthy).map_err(disk)?;
            if healthy != [1] {
                return Err(INVALID.into());
            }
            Ok(())
        },
        resume,
        |target| {
            let decision = if target { "updated" } else { "restored" };
            File::create(pending.join(decision))
                .and_then(|f| f.sync_all())
                .map_err(disk)?;
            File::open(&pending)
                .and_then(|f| f.sync_all())
                .map_err(disk)?;
            publish(&pending, &retained)
        },
    )
}

pub(super) fn entry() -> Option<Result<(), String>> {
    let exe = std::env::current_exe().ok()?;
    if exe == Path::new(HELPER) {
        return Some(helper());
    }
    if deb::is_settings(&exe) && std::env::args_os().skip(1).eq(["--kaeru-deb-recover"]) {
        if !helper_installed() || !Path::new(STATE).join("pending").exists() {
            return Some(Err(INVALID.into()));
        }
        return Some(client(None, &|_| {}));
    }
    None
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transfer_rejects_trailing_lengths_and_truncated_payloads() {
        let mut buf = Vec::new();
        send(&mut buf, 3, b"abc".as_slice()).unwrap();
        assert_eq!(frame(&mut buf.as_slice(), 3).unwrap(), b"abc");
        assert!(frame(&mut buf.as_slice(), 2).is_err());
        assert!(frame(&mut &buf[..buf.len() - 1], 3).is_err());
    }

    #[test]
    fn only_expected_package_states_can_enter_recovery() {
        for status in ["installed", "unpacked", "half-configured"] {
            assert!(recoverable(
                &format!("kaeru-ime amd64 1.2.4 install ok {status}\n"),
                "1.2.4"
            ));
        }
        for changed in [
            "other amd64 1.2.4 install ok installed\n",
            "kaeru-ime arm64 1.2.4 install ok installed\n",
            "kaeru-ime amd64 1.2.5 install ok installed\n",
            "kaeru-ime amd64 1.2.4 install ok triggers-pending\n",
        ] {
            assert!(!recoverable(changed, "1.2.4"));
        }
    }

    #[test]
    fn disposable_dpkg_switch_and_failed_probe_restore_only_the_verified_prior() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let plan = Plan {
            channel: Channel::LinuxDeb,
            id: "fixture".into(),
            installed: "1.2.3".into(),
            target: "1.2.4".into(),
            token: "fixture".into(),
        };
        let root = dir.join("root");
        fs::create_dir_all(root.join("var/lib/dpkg")).unwrap();
        let install = |file: &Path| {
            let status = tool("/usr/bin/dpkg")
                .arg(format!("--root={}", root.display()))
                .arg(format!("--log={}", dir.join("log").display()))
                .args(["--force-not-root", "--no-triggers", "--install"])
                .arg(file)
                .status()
                .map_err(disk)?;
            status.success().then_some(()).ok_or_else(|| {
                format!(
                    "dpkg exited {status} with fixture {}, check the private root",
                    file.display()
                )
            })
        };
        let query = || {
            output(
                tool("/usr/bin/dpkg-query")
                    .arg(format!(
                        "--admindir={}",
                        root.join("var/lib/dpkg").display()
                    ))
                    .args([
                        "--show",
                        "--showformat=${Package} ${Architecture} ${Version} ${Status}\\n",
                        "kaeru-ime",
                    ]),
            )
        };
        for (slot, version) in [("prior", &plan.installed), ("target", &plan.target)] {
            let base = dir.join(slot);
            let tree = base.join("tree");
            fs::create_dir_all(tree.join("DEBIAN")).unwrap();
            fs::create_dir_all(tree.join("usr/lib/kaeru-ime")).unwrap();
            fs::write(tree.join("DEBIAN/control"),format!("Package: kaeru-ime\nVersion: {version}\nArchitecture: amd64\nMaintainer: Fixture <test@example.com>\nDescription: test\n")).unwrap();
            fs::write(tree.join("usr/lib/kaeru-ime/version"), version).unwrap();
            assert!(tool("/usr/bin/chmod")
                .args(["-R", "go-w"])
                .arg(&tree)
                .status()
                .unwrap()
                .success());
            let deb = base.join(package(version));
            assert!(tool("/usr/bin/dpkg-deb")
                .args(["--root-owner-group", "-b"])
                .arg(&tree)
                .arg(&deb)
                .status()
                .unwrap()
                .success());
            assert_eq!(inspect_package(&deb, version, false).unwrap().len(), 1);
            assert!(inspect_package(&deb, "0.0.0", false).is_err());
            assert!(tool("/usr/bin/dpkg-deb")
                .arg("-b")
                .arg(tree)
                .arg(deb)
                .status()
                .unwrap()
                .success());
        }
        install(&dir.join("prior").join(package(&plan.installed))).unwrap();
        for (healthy, verified) in [(false, true), (true, true), (false, false)] {
            let mut decision = None;
            let result = transact(
                &plan,
                dir,
                install,
                query,
                |code| {
                    if code == b'R' {
                        return verified.then_some(()).ok_or(INVALID.into());
                    }
                    if code == b'P' || healthy {
                        Ok(())
                    } else {
                        Err("probe refused".into())
                    }
                },
                false,
                |updated| {
                    decision = Some(updated);
                    Ok(())
                },
            );
            assert_eq!(result.is_ok(), healthy);
            assert_eq!(decision, verified.then_some(healthy));
            let expected = if healthy || !verified {
                &plan.target
            } else {
                &plan.installed
            };
            assert_eq!(query().unwrap(), installed(expected));
            assert_eq!(
                &fs::read_to_string(root.join("usr/lib/kaeru-ime/version")).unwrap(),
                expected
            );
            if healthy {
                transact(
                    &plan,
                    dir,
                    |path| {
                        assert_eq!(path, dir.join("prior").join(package(&plan.installed)));
                        install(path)
                    },
                    query,
                    |code| {
                        assert_ne!(code, b'T');
                        Ok(())
                    },
                    true,
                    |updated| {
                        assert!(!updated);
                        Ok(())
                    },
                )
                .unwrap();
                assert_eq!(query().unwrap(), installed(&plan.installed));
            }
        }
    }
}
