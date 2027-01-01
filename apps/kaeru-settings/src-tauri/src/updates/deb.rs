//! A fixed pkexec child receives bytes only. No client paths or command arguments.
use super::{
    native::{verify_pair, verify_recovery_pair},
    Plan,
};
use crate::update_index::{Channel, Receipt};
use kaeru_ime::{admission::deb, VERSION};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const HELPER: &str = "/usr/lib/kaeru-ime/kaeru-deb-update";
const RECOVER: &str = "/var/lib/kaeru-ime/pending/recover";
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
    if !deb::is_settings(&std::env::current_exe().ok()?)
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
    cache(Path::new(STATE), 0, id.trim_end(), VERSION).ok()?;
    Some((Channel::LinuxDeb, id.trim_end().to_owned()))
}

// The receipt authorizes rechecking one exact signed package, never a new offer.
fn cache(
    root: &Path,
    uid: u32,
    id: &str,
    version: &str,
) -> Result<Option<(PathBuf, Receipt)>, String> {
    let retained = root.join("retained");
    let absent = |path: &Path| {
        path.symlink_metadata()
            .is_err_and(|err| err.kind() == io::ErrorKind::NotFound)
    };
    if absent(&root.join("managed")) && absent(&retained) {
        return Ok(None);
    }
    let check = |path: &Path, directory: bool| {
        let m = path.symlink_metadata().map_err(disk)?;
        if m.uid() != uid
            || m.mode() & 0o022 != 0
            || !(if directory {
                m.is_dir()
            } else {
                m.is_file() && m.nlink() == 1
            })
        {
            return Err(INVALID.to_string());
        }
        Ok(())
    };
    check(root, true)?;
    check(&root.join("managed"), false)?;
    check(&retained, true)?;
    let record = retained.join("receipt");
    check(&record, false)?;
    let (installation, committed, target, hash): (String, String, bool, String) =
        serde_json::from_slice(&fs::read(record).map_err(disk)?).map_err(|_| INVALID)?;
    if installation != id || committed != version {
        return Err(INVALID.into());
    }
    let selected = retained.join(if target { "target" } else { "prior" });
    check(&selected, true)?;
    for name in ["update-index.json", "update-index.sig", &package(version)] {
        check(&selected.join(name), false)?;
    }
    if index_hash(&selected)? != hash {
        return Err(INVALID.into());
    }
    Ok(Some((
        selected,
        Receipt::retained(id, Channel::LinuxDeb, version, &hash),
    )))
}

fn index_hash(dir: &Path) -> Result<String, String> {
    let bytes = fs::read(dir.join("update-index.json")).map_err(disk)?;
    Ok(hex::encode(ring::digest::digest(
        &ring::digest::SHA256,
        &bytes,
    )))
}

pub(super) fn retained(plan: &Plan) -> Result<Option<(PathBuf, Receipt)>, String> {
    let root = Path::new(STATE);
    let id = fs::read_to_string(root.join("install-id")).map_err(disk)?;
    if plan.channel != Channel::LinuxDeb || plan.installed != VERSION || id.trim_end() != plan.id {
        return Err(INVALID.into());
    }
    cache(root, 0, &plan.id, VERSION)
}

pub(super) fn prior_receipt(plan: &Plan) -> Result<Option<Receipt>, String> {
    Ok(retained(plan)?.map(|(_, receipt)| receipt))
}

fn send(w: &mut impl Write, n: u64, r: impl Read) -> Result<(), String> {
    w.write_all(&n.to_be_bytes()).map_err(disk)?;
    if io::copy(&mut r.take(n), w).map_err(disk)? != n {
        return Err(INVALID.into());
    }
    Ok(())
}

fn receive_size(r: &mut impl Read, max: u64) -> Result<u64, String> {
    let mut bytes = [0; 8];
    r.read_exact(&mut bytes).map_err(disk)?;
    let n = u64::from_be_bytes(bytes);
    (1..=max).contains(&n).then_some(n).ok_or(INVALID.into())
}

fn receive(r: &mut impl Read, max: u64, w: &mut impl Write) -> Result<(), String> {
    let n = receive_size(r, max)?;
    if io::copy(&mut r.take(n), w).map_err(disk)? != n {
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
    Channel::LinuxDeb.target(version).3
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
        .args([
            "--disable-internal-agent",
            if update.is_some() { HELPER } else { RECOVER },
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(disk)?;
    let mut request = child.stdin.take().ok_or(INVALID)?;
    let mut restored = false;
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
                b'O' => {
                    restored = true;
                    continue;
                }
                _ => return Err(INVALID.to_string()),
            };
            let healthy = probe(v).is_ok();
            request
                .write_all(&[if healthy { event[0] } else { 0 }])
                .map_err(disk)?;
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
        if restored {
            phase("restored");
            return Err(
                "更新できなかったため、以前の版に戻しました。設定を開き直してください。".into(),
            );
        }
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
) -> Result<(std::collections::BTreeSet<PathBuf>, u64), String> {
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
    let result: Result<_, String> = (|| {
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
        // tar stops at the first zero block, but dpkg-deb still writes the rest of the record.
        check_padding(archive.into_inner())?;
        Ok((paths, total))
    })();
    let status = child.wait().map_err(disk)?;
    let package = result?;
    if !status.success() {
        return Err(format!(
            "deb の展開に失敗しました（{status}）。配布物を再取得してください。"
        ));
    }
    Ok(package)
}

fn check_padding(reader: impl Read) -> Result<(), String> {
    let mut bytes = Vec::new();
    reader.take(10241).read_to_end(&mut bytes).map_err(disk)?;
    if bytes.len() > 10240 || !bytes.len().is_multiple_of(512) || bytes.iter().any(|&b| b != 0) {
        return Err(INVALID.into());
    }
    Ok(())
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

fn allowed_v2_removal(path: &Path) -> bool {
    if path == Path::new("/usr/share/kaeru-ime/lexicon/knowledge.kgraph")
        || path.starts_with("/usr/share/doc/kaeru-ime/")
    {
        return true;
    }
    path.parent() == Some(Path::new("/usr/lib/kaeru-ime/lib"))
        && path.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
            (n.starts_with("libllama") || n.starts_with("libggml"))
                && (n.ends_with(".so") || n.contains(".so."))
        })
}

fn allowed_v2_addition(path: &Path) -> bool {
    path.starts_with("/usr/lib/kaeru-ime/")
        || path.starts_with("/usr/share/kaeru-ime/")
        || path.starts_with("/usr/share/doc/kaeru-ime/")
}

fn validate_path_transition(
    prior: &std::collections::BTreeSet<PathBuf>,
    target: &std::collections::BTreeSet<PathBuf>,
    target_version: &str,
) -> Result<(), String> {
    let required = [
        Path::new(HELPER),
        Path::new("/usr/share/ibus/component/kaeru-ime.xml"),
    ];
    if required
        .iter()
        .any(|p| !prior.contains(*p) || !target.contains(*p))
    {
        return Err(INVALID.into());
    }
    if prior == target {
        return Ok(());
    }
    if !super::linux::is_v2_target(target_version) {
        return Err(INVALID.into());
    }
    if prior.difference(target).any(|p| !allowed_v2_removal(p))
        || target.difference(prior).any(|p| !allowed_v2_addition(p))
    {
        return Err(INVALID.into());
    }
    Ok(())
}

fn validate(plan: &Plan, dir: &Path) -> Result<(), String> {
    verify_pair(plan, dir)?;
    let (prior, prior_size) = inspect_package(
        &dir.join("prior").join(package(&plan.installed)),
        &plan.installed,
        true,
    )?;
    let (target, target_size) = inspect_package(
        &dir.join("target").join(package(&plan.target)),
        &plan.target,
        false,
    )?;
    validate_path_transition(&prior, &target, &plan.target)?;
    for added in target.difference(&prior) {
        match added.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(INVALID.into()),
        }
    }
    // dpkg can need both the previous and replacement payload on the destination volume.
    ensure_space("/usr", prior_size.max(target_size))?;
    ensure_space(STATE, 0)?;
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

fn ensure_space(path: &str, bytes: u64) -> Result<(), String> {
    let free = output(tool("/usr/bin/df").args(["-B1", "--output=avail", path]))?;
    if free
        .lines()
        .nth(1)
        .and_then(|line| line.trim().parse::<u64>().ok())
        .is_none_or(|n| n < bytes + (64 << 20))
    {
        return Err(format!(
            "deb の展開に必要な空き容量を {path} に確保できません。空き容量を確認してください。"
        ));
    }
    Ok(())
}

fn publish(src: &Path, dst: &Path) -> Result<(), String> {
    fs::rename(src, dst).map_err(disk)?;
    File::open(src.parent().ok_or(INVALID)?)
        .and_then(|d| d.sync_all())
        .map_err(disk)
}

fn finish(root: &Path, plan: &Plan, target: bool) -> Result<(), String> {
    let pending = root.join("pending");
    let retained = root.join("retained");
    let (side, version) = if target {
        ("target", &plan.target)
    } else {
        ("prior", &plan.installed)
    };
    let selected = pending.join(side);
    let bytes = serde_json::to_vec(&(&plan.id, version, target, index_hash(&selected)?))
        .map_err(|_| INVALID)?;
    let mut receipt = File::create(pending.join("receipt")).map_err(disk)?;
    receipt.write_all(&bytes).map_err(disk)?;
    receipt
        .set_permissions(fs::Permissions::from_mode(0o644))
        .map_err(disk)?;
    receipt.sync_all().map_err(disk)?;
    for name in ["update-index.json", "update-index.sig", &package(version)] {
        let file = File::open(selected.join(name)).map_err(disk)?;
        file.set_permissions(fs::Permissions::from_mode(0o644))
            .map_err(disk)?;
        file.sync_all().map_err(disk)?;
    }
    for dir in [&selected, &pending] {
        let file = File::open(dir).map_err(disk)?;
        file.set_permissions(fs::Permissions::from_mode(0o711))
            .map_err(disk)?;
        file.sync_all().map_err(disk)?;
    }
    File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(root.join("managed"))
        .and_then(|f| f.sync_all())
        .map_err(disk)?;
    File::open(root).and_then(|f| f.sync_all()).map_err(disk)?;
    // Until this final rename, an interruption always recovers the complete pending pair.
    let old = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(root)
        .map_err(disk)?;
    if retained.try_exists().map_err(disk)? {
        publish(&retained, &old.path().join("obsolete"))?;
    }
    publish(&pending, &retained)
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
    commit: impl FnOnce(bool) -> Result<(), String>,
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

fn caller(proc: &Path, uid: u32) -> Result<bool, String> {
    let status = fs::read_to_string(proc.join("status")).map_err(disk)?;
    let uid_fields = status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .ok_or(INVALID)?;
    let exe = fs::read_link(proc.join("exe")).map_err(disk)?;
    if uid == 0
        || !uid_fields
            .split_whitespace()
            .map(|id| id.parse::<u32>().ok())
            .eq([Some(uid); 4])
    {
        return Err(INVALID.into());
    }
    let args = fs::read(proc.join("cmdline")).map_err(disk)?;
    let (_, mode) = args.split_at(args.iter().position(|&c| c == 0).ok_or(INVALID)? + 1);
    match mode {
        b"--kaeru-native-worker\0" if deb::is_settings(&exe) => Ok(false),
        b"" | b"--kaeru-deb-recover\0" if exe == Path::new(RECOVER) => Ok(true),
        _ => Err(INVALID.into()),
    }
}

fn save_runner(stage: &Path, source: &Path) -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt;
    let runner = stage.join("recover");
    fs::copy(source, &runner).map_err(disk)?;
    let f = File::open(&runner).map_err(disk)?;
    f.set_permissions(fs::Permissions::from_mode(0o755))
        .map_err(disk)?;
    f.sync_all().map_err(disk)?;
    let path = std::ffi::CString::new(runner.as_os_str().as_bytes()).map_err(|_| INVALID)?;
    // SAFETY: path is a live NUL-terminated string. access also checks noexec on the mount.
    if unsafe { libc::access(path.as_ptr(), libc::X_OK) } != 0 {
        return Err(
            "復旧プログラムを実行できません。/var/lib の実行権限を確認してください。".into(),
        );
    }
    fs::set_permissions(stage, fs::Permissions::from_mode(0o711)).map_err(disk)?;
    File::open(stage)
        .and_then(|dir| dir.sync_all())
        .map_err(disk)
}

fn probe_reply(
    input: &mut (impl Read + std::os::fd::AsRawFd),
    expected: u8,
    timeout_ms: i32,
) -> Result<(), String> {
    let mut poll = libc::pollfd {
        fd: input.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: poll points to one writable descriptor record, valid throughout this call.
    if unsafe { libc::poll(&mut poll, 1, timeout_ms) } != 1 || poll.revents & libc::POLLIN == 0 {
        return Err("起動確認の応答がありません。設定を開き直し、復旧を確認してください。".into());
    }
    let mut reply = [0];
    input.read_exact(&mut reply).map_err(disk)?;
    (reply == [expected])
        .then_some(())
        .ok_or_else(|| INVALID.into())
}

fn helper(recovering: bool) -> Result<(), String> {
    if std::env::args_os().len() != 1
        || !fs::metadata("/proc/self").is_ok_and(|m| m.uid() == 0)
        || !Path::new(STATE)
            .symlink_metadata()
            .is_ok_and(|m| m.is_dir() && m.uid() == 0 && m.mode() & 0o022 == 0)
    {
        return Err(INVALID.into());
    }
    let uid = std::env::var("PKEXEC_UID")
        .ok()
        .and_then(|v| v.parse().ok())
        .ok_or(INVALID)?;
    // SAFETY: getppid takes no arguments and only reads the current process relationship.
    let parent = unsafe { libc::getppid() };
    let recovery = caller(Path::new(&format!("/proc/{parent}")), uid)?;
    if recovery != recovering || (!recovery && !helper_installed()) || super::key().is_err() {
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
    if root.join("removed").try_exists().map_err(disk)? {
        return Err(INVALID.into());
    }
    let mut reader = io::stdin().lock();
    let bytes = frame(&mut reader, 1024)?;
    let resume = bytes == b"R";
    if resume != recovery || resume != pending.try_exists().map_err(disk)? {
        return Err(INVALID.into());
    }
    let bytes = if resume {
        let meta = pending.symlink_metadata().map_err(disk)?;
        if !meta.is_dir() || meta.uid() != 0 || meta.mode() & 0o066 != 0 {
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
        || plan.installed != VERSION
        || (!resume && !deb::installed())
        || plan.token.len() != 32
        || !plan.token.bytes().all(|c| c.is_ascii_hexdigit())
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
            fs::set_permissions(stage.join(name), fs::Permissions::from_mode(0o700))
                .map_err(disk)?;
        }
        transfer(&plan, stage, |path, max| {
            let mut f = File::create_new(path).map_err(disk)?;
            let n = receive_size(&mut reader, max)?;
            ensure_space(STATE, n)?;
            if io::copy(&mut reader.by_ref().take(n), &mut f).map_err(disk)? != n {
                return Err(INVALID.into());
            }
            f.sync_all().map_err(disk)
        })?;
        let mut record = File::options()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(stage.join("plan"))
            .map_err(disk)?;
        record
            .write_all(&bytes)
            .and_then(|_| record.sync_all())
            .map_err(disk)?;
        let mut seal = File::options()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(stage.join("evidence"))
            .map_err(disk)?;
        seal.write_all(evidence(stage)?.as_ref())
            .and_then(|_| seal.sync_all())
            .map_err(disk)?;
        for name in ["prior", "target", "."] {
            File::open(stage.join(name))
                .and_then(|f| f.sync_all())
                .map_err(disk)?;
        }
        validate(&plan, stage)?;
        save_runner(stage, Path::new(HELPER))?;
        notify(b'A')?;
        publish(stage, &pending)?;
    } else if !pending.join("applying").try_exists().map_err(disk)? {
        let _frontend = deb::frontend_lock().map_err(disk)?;
        if status()? != installed(&plan.installed) {
            return Err(REPAIR.into());
        }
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
            // Recheck the copy against the signed installed helper under the dpkg frontend lock.
            if !tool("/usr/bin/cmp")
                .arg("-s")
                .arg(HELPER)
                .arg(RECOVER)
                .status()
                .map_err(disk)?
                .success()
            {
                return Err(REPAIR.into());
            }
            dpkg(&pending.join("target").join(package(&plan.target)), true)?;
            if status()? != installed(&plan.installed) {
                return Err(INVALID.into());
            }
            File::options()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(pending.join("applying"))
                .and_then(|f| f.sync_all())
                .map_err(disk)?;
            File::open(&pending)
                .and_then(|f| f.sync_all())
                .map_err(disk)?;
        }
        Ok((lease, frontend))
    })();
    let (lease, _frontend) = match ready {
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
                return verify_recovery_pair(&plan, &pending);
            }
            let (folder, v) = if code == b'T' {
                ("target", &plan.target)
            } else {
                ("prior", &plan.installed)
            };
            inspect_package(&pending.join(folder).join(package(v)), v, true)?;
            notify(code)?;
            probe_reply(&mut reader, code, 180_000)
        },
        resume,
        |target| {
            // The pending gate still excludes clients. Unlock before the launcher observes it open.
            drop(lease);
            finish(root, &plan, target)?;
            if !target {
                let _ = notify(b'O');
            }
            Ok(())
        },
    )
}

pub(super) fn entry() -> Option<Result<(), String>> {
    use std::os::unix::process::CommandExt;
    let exe = std::env::current_exe().ok()?;
    if exe == Path::new(HELPER) {
        return Some(helper(false));
    }
    let explicit = std::env::args_os().skip(1).eq(["--kaeru-deb-recover"]);
    let restart = std::env::args_os().len() == 1;
    if exe == Path::new(RECOVER) {
        if std::env::var_os("PKEXEC_UID").is_some() {
            return Some(helper(true));
        }
        if !(explicit || restart) || super::key().is_err() {
            return Some(Err(REPAIR.into()));
        }
        return Some(client(None, &|_| {}).and_then(|()| {
            Err(disk(
                Command::new("/usr/lib/kaeru-ime/kaeru-settings").exec(),
            ))
        }));
    }
    // A relocated or retired runner must never become an ordinary Settings process.
    if exe.starts_with(STATE) {
        return Some(Err(INVALID.into()));
    }
    if deb::is_settings(&exe)
        && (explicit || (restart && Path::new(STATE).join("pending").exists()))
    {
        return Some(Err(disk(
            Command::new(RECOVER).arg("--kaeru-deb-recover").exec(),
        )));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caller_binds_the_installed_worker_uid_and_exact_operation() {
        let tmp = tempfile::tempdir().unwrap();
        let proc = tmp.path();
        let exe = proc.join("exe");
        fs::write(proc.join("status"), "Uid:\t1000\t1000\t1000\t1000\n").unwrap();
        let args = proc.join("cmdline");
        fs::write(&args, b"settings\0--kaeru-native-worker\0").unwrap();
        std::os::unix::fs::symlink("/tmp/kaeru-settings", &exe).unwrap();
        assert!(
            caller(proc, 1000).is_err(),
            "A non-package caller reached the helper"
        );
        fs::remove_file(&exe).unwrap();
        std::os::unix::fs::symlink("/usr/lib/kaeru-ime/kaeru-settings", &exe).unwrap();
        assert!(
            caller(proc, 1001).is_err(),
            "A mismatched pkexec identity reached the helper"
        );
        assert!(!caller(proc, 1000).unwrap());
        fs::write(&args, b"settings\0--kaeru-probe\0").unwrap();
        assert!(
            caller(proc, 1000).is_err(),
            "A health probe cannot request a package change"
        );
        fs::write(&args, b"settings\0--kaeru-deb-recover\0").unwrap();
        assert!(
            caller(proc, 1000).is_err(),
            "Installed Settings cannot directly authorize recovery"
        );
        fs::remove_file(&exe).unwrap();
        std::os::unix::fs::symlink(RECOVER, &exe).unwrap();
        for value in ["settings\0", "settings\0--kaeru-deb-recover\0"] {
            fs::write(&args, value).unwrap();
            assert!(
                caller(proc, 1000).unwrap(),
                "Expected recovery only for {value:?}"
            );
        }
    }

    #[test]
    fn recovery_runner_survives_replacement_and_late_probe_cannot_commit() {
        let tmp = tempfile::tempdir().unwrap();
        let original = tmp.path().join("installed");
        fs::write(&original, b"prior").unwrap();
        save_runner(tmp.path(), &original).unwrap();
        fs::write(original, b"replacement").unwrap();
        assert_eq!(fs::read(tmp.path().join("recover")).unwrap(), b"prior");
        let (mut tx, mut rx) = std::os::unix::net::UnixStream::pair().unwrap();
        assert!(
            probe_reply(&mut rx, b'T', 1).is_err(),
            "A silent probe must time out"
        );
        tx.write_all(b"TP").unwrap();
        assert!(
            probe_reply(&mut rx, b'P', 100).is_err(),
            "Late target reply must not confirm rollback"
        );
        probe_reply(&mut rx, b'P', 100).unwrap();
    }

    #[test]
    fn committed_package_replaces_the_cache_and_cannot_return_to_bootstrap() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::set_permissions(root, fs::Permissions::from_mode(0o755)).unwrap();
        let uid = root.metadata().unwrap().uid();
        let mut plan = Plan {
            channel: Channel::LinuxDeb,
            id: "fixture".into(),
            installed: "1.2.3".into(),
            target: "1.2.4".into(),
            token: "test".into(),
        };
        let read = |version| cache(root, uid, "fixture", version);
        assert!(read("1.2.3").unwrap().is_none());
        for (applied, version) in [(false, "1.2.3"), (true, "1.2.4"), (true, "1.2.5")] {
            let pending = root.join("pending");
            fs::create_dir(&pending).unwrap();
            for (side, v) in [("prior", &plan.installed), ("target", &plan.target)] {
                let dir = pending.join(side);
                fs::create_dir(&dir).unwrap();
                for name in ["update-index.json", "update-index.sig", &package(v)] {
                    fs::write(dir.join(name), v).unwrap();
                }
            }
            finish(root, &plan, applied).unwrap();
            let (selected, _) = read(version).unwrap().expect("committed release missing");
            assert_eq!(
                fs::read_to_string(selected.join(package(version))).unwrap(),
                version
            );
            assert!(read("9.9.9").is_err());
            assert!(cache(root, uid + 1, &plan.id, version).is_err());
            assert!(cache(root, uid, "unrelated", version).is_err());
            if applied {
                plan.installed = version.to_owned();
                plan.target = "1.2.5".into();
            }
        }
        let (selected, _) = read("1.2.5").unwrap().unwrap();
        fs::write(selected.join("update-index.json"), "tampered").unwrap();
        assert!(read("1.2.5").is_err());
        fs::rename(root.join("retained"), root.join("missing")).unwrap();
        assert!(
            read("1.2.5").is_err(),
            "A missing cache must never cause a second bootstrap"
        );
    }

    #[test]
    fn deb_path_transition_allows_v2_llama_removal_and_rejects_out_of_scope_changes() {
        let base: std::collections::BTreeSet<PathBuf> = [
            HELPER,
            "/usr/share/ibus/component/kaeru-ime.xml",
            "/usr/lib/kaeru-ime/kaeru-ime",
            "/usr/lib/kaeru-ime/lib/libllama.so",
            "/usr/lib/kaeru-ime/lib/libggml.so.0",
            "/usr/share/kaeru-ime/lexicon/vocab_trie.klex",
            "/usr/share/kaeru-ime/lexicon/knowledge.kgraph",
        ]
        .into_iter()
        .map(PathBuf::from)
        .collect();

        // Identical path set passes on any version.
        validate_path_transition(&base, &base, "0.3.6").unwrap();

        // v0.4.0 dropping llama/ggml/knowledge.kgraph and adding a managed file passes.
        let mut v2 = base.clone();
        v2.remove(Path::new("/usr/lib/kaeru-ime/lib/libllama.so"));
        v2.remove(Path::new("/usr/lib/kaeru-ime/lib/libggml.so.0"));
        v2.remove(Path::new("/usr/share/kaeru-ime/lexicon/knowledge.kgraph"));
        v2.insert(PathBuf::from("/usr/share/kaeru-ime/lexicon/words.klex"));
        validate_path_transition(&base, &v2, "0.4.0").unwrap();

        // Legacy < 0.4.0 dropping libllama is rejected.
        assert!(validate_path_transition(&base, &v2, "0.3.7").is_err());

        // Dropping an unrelated core binary is rejected even on 0.4.0.
        let mut missing_bin = v2.clone();
        missing_bin.remove(Path::new("/usr/lib/kaeru-ime/kaeru-ime"));
        assert!(validate_path_transition(&base, &missing_bin, "0.4.0").is_err());

        // Dropping HELPER is rejected.
        let mut missing_helper = v2.clone();
        missing_helper.remove(Path::new(HELPER));
        assert!(validate_path_transition(&base, &missing_helper, "0.4.0").is_err());

        // Adding outside Kaeru's managed FHS subtrees is rejected.
        let mut outside = v2.clone();
        outside.insert(PathBuf::from("/usr/bin/unexpected"));
        assert!(validate_path_transition(&base, &outside, "0.4.0").is_err());
    }

    #[test]
    fn dpkg_output_must_be_consumed_through_the_end_of_the_tar_record() {
        let mut padding = vec![0; 19 * 512];
        let mut reader = padding.as_slice();
        check_padding(&mut reader).unwrap();
        assert!(
            reader.is_empty(),
            "Leaving 9728 bytes unread can break the dpkg-deb pipe"
        );
        padding[8193] = 1;
        assert!(
            check_padding(padding.as_slice()).is_err(),
            "Found nonzero trailing payload"
        );
        assert!(
            check_padding(&[0; 511][..]).is_err(),
            "Found truncated terminal record"
        );
    }

    #[test]
    fn low_space_stops_staging_before_package_installation() {
        assert!(
            ensure_space("/usr", u64::MAX / 2).is_err(),
            "An impossible request passed the package space check"
        );
    }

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
            assert_eq!(inspect_package(&deb, version, false).unwrap().0.len(), 1);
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
