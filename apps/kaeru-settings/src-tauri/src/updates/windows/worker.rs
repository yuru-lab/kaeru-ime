//! A desktop worker owns the session. Only its UAC child can change the machine.
mod os;
use os::Access;

use super::{fingerprint, installer, machine, registered, restart, Channel, ROOT};
use crate::{
    update_index::Receipt,
    updates::{native, Plan},
};
use kaeru_ime::VERSION;
use std::{
    cell::Cell,
    env,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::Command,
};
use winreg::{enums::HKEY_LOCAL_MACHINE, RegKey};

const HOME: &str = super::UPDATER_HOME;
const STOP: &str =
    "Windows の更新準備ができません。ほかのログインを終了し、導入元を確認してください。";
const BUSY: &str = "入力中のアプリが開いています。入力を終え、Kaeru を使うアプリを閉じてください。";
const REPAIR: &str = "Windows 版の更新を確認できません。インストール元の版にある kaeru-updater.exe（0.4.0 未満からの更新時は worker.exe）で --kaeru-windows-recover を実行してください。";

fn pending_repair_message() -> String {
    super::recovery_instruction(fs::read(gate().join("plan")).ok().as_deref())
}

fn disk(e: io::Error) -> String {
    format!("Windows 更新処理に失敗しました（{e}）。権限と空き容量を確認してください。")
}
fn valid(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}
fn base() -> &'static Path {
    Path::new(HOME)
}
pub(super) fn gate() -> PathBuf {
    base().join("pending")
}
pub(in crate::updates) fn worker_path() -> PathBuf {
    base().join(VERSION).join("kaeru-updater.exe")
}

fn id() -> Option<String> {
    let id: String = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"SOFTWARE\KaeruIME")
        .ok()?
        .get_value("UpdateId")
        .ok()?;
    valid(&id).then_some(id)
}

fn executable(version: &str) -> bool {
    let dir = base().join(version);
    if !os::protected(base()) || !os::protected(&dir) {
        return false;
    }
    let Ok(installed) = fingerprint(&Path::new(ROOT).join("kaeru-settings.exe")) else {
        return false;
    };
    super::executable_names(version).iter().any(|name| {
        let worker = dir.join(name);
        os::protected(&worker) && fingerprint(&worker).is_ok_and(|hash| hash == installed)
    })
}

pub(in crate::updates) fn identify() -> Option<(Channel, String)> {
    let exe = env::current_exe().ok()?;
    if os::admin()
        || (exe != worker_path() && exe != Path::new(ROOT).join("kaeru-settings.exe"))
        || gate().try_exists().ok()?
        || !os::protected(Path::new(ROOT))
        || !executable(VERSION)
    {
        return None;
    }
    Some((registered(VERSION)?, id()?))
}

// A version's receipt is immutable. A missing local package cannot trigger a new bootstrap.
#[derive(serde::Serialize, serde::Deserialize)]
struct Record {
    hash: String,
    channel: Channel,
}

fn cache(version: &str, id: &str) -> PathBuf {
    base().join(version).join(id)
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    if !os::protected(path) || path.metadata().map_err(disk)?.len() > 4096 {
        return Err(REPAIR.into());
    }
    serde_json::from_slice(&fs::read(path).map_err(disk)?).map_err(|_| REPAIR.into())
}

fn has_cache(dir: &Path) -> Result<bool, String> {
    let exists = dir.try_exists().map_err(disk)?;
    if exists != dir.with_extension("json").try_exists().map_err(disk)? {
        return Err(REPAIR.into());
    }
    Ok(exists)
}

#[test]
fn lost_retained_directory_does_not_authorize_bootstrap() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("id");
    assert!(!has_cache(&dir).unwrap());
    fs::create_dir(&dir).unwrap();
    assert!(has_cache(&dir).is_err());
    File::create_new(dir.with_extension("json")).unwrap();
    assert!(has_cache(&dir).unwrap());
    fs::remove_dir(&dir).unwrap();
    assert!(has_cache(&dir).is_err());
}

pub(in crate::updates) fn retained(plan: &Plan) -> Result<Option<(PathBuf, Receipt)>, String> {
    if plan.installed != VERSION
        || id().as_ref() != Some(&plan.id)
        || registered(VERSION) != Some(plan.channel)
    {
        return Err(STOP.into());
    }
    let dir = cache(VERSION, &plan.id);
    if !has_cache(&dir)? {
        return Ok(None);
    }
    let known: Record = read(&dir.with_extension("json"))?;
    if !os::protected(&dir)
        || known.channel != plan.channel
        || fingerprint(&dir.join("update-index.json"))
            .map_err(disk)?
            .to_ascii_lowercase()
            != known.hash
    {
        return Err(REPAIR.into());
    }
    Ok(Some((
        dir,
        Receipt::retained(&plan.id, known.channel, VERSION, &known.hash),
    )))
}

pub(in crate::updates) fn prior_receipt(plan: &Plan) -> Result<Option<Receipt>, String> {
    Ok(retained(plan)?.map(|(_, receipt)| receipt))
}

fn validate(plan: &Plan) -> Result<(), String> {
    if !valid(&plan.token)
        || plan.installed != VERSION
        || id().as_ref() != Some(&plan.id)
        || installer::package(plan.channel, &plan.target).is_err()
        || semver::Version::parse(&plan.target).map_err(|_| STOP)?
            <= semver::Version::parse(VERSION).map_err(|_| STOP)?
    {
        return Err(STOP.into());
    }
    Ok(())
}

pub(in crate::updates) fn entry() -> Option<Result<(), String>> {
    let args = env::args_os().skip(1).collect::<Vec<_>>();
    let mode = args.first().and_then(|s| s.to_str());
    let worker = env::current_exe().is_ok_and(|p| p == worker_path());
    if worker {
        match mode {
            Some("--kaeru-native-worker") if args.len() == 1 && !os::admin() => return None,
            Some("--kaeru-machine") if args.len() == 3 && os::admin() => {
                let pid = args[1].to_str().and_then(|s| s.parse::<u32>().ok());
                if let (Some(pid), Some(token)) = (pid, args[2].to_str().filter(|s| valid(s))) {
                    return Some(helper(pid, token));
                }
            }
            Some("--kaeru-windows-recover") if args.len() == 1 && !os::admin() => {
                let result = (|| {
                    let plan: Plan = read(&gate().join("plan"))?;
                    validate(&plan)?;
                    desktop(&plan, None, &|_| {})
                })();
                if let Err(e) = &result {
                    os::notice(e);
                }
                return Some(result);
            }
            _ => {}
        }
        return Some(Err(STOP.into()));
    }
    if matches!(
        mode,
        Some("--kaeru-machine" | "--kaeru-native-worker" | "--kaeru-windows-recover")
    ) {
        return Some(Err(STOP.into()));
    }
    if mode != Some("--kaeru-probe") && gate().try_exists().unwrap_or(true) {
        let msg = pending_repair_message();
        os::notice(&msg);
        return Some(Err(msg));
    }
    None
}

pub(in crate::updates) fn apply(
    plan: &Plan,
    stage: &Path,
    phase: &dyn Fn(&str),
) -> Result<(), String> {
    validate(plan)?;
    if identify() != Some((plan.channel, plan.id.clone())) {
        return Err(STOP.into());
    }
    native::verify_pair(plan, stage)?;
    desktop(plan, Some(stage), phase)
}

fn desktop(plan: &Plan, stage: Option<&Path>, phase: &dyn Fn(&str)) -> Result<(), String> {
    let mut pipe = os::elevate(&native::token()?)?;
    if let Some(stage) = stage {
        let bytes = serde_json::to_vec(plan).map_err(|_| STOP)?;
        pipe.write_all(&(bytes.len() as u32).to_le_bytes())
            .map_err(disk)?;
        pipe.write_all(&bytes).map_err(disk)?;
        machine::send(plan, stage, &mut pipe).map_err(disk)?;
    } else {
        pipe.write_all(&0u32.to_le_bytes()).map_err(disk)?;
    }
    let mut closing = false;
    let result = (|| -> Result<(), String> {
        loop {
            let mut event = [0];
            pipe.read_exact(&mut event)
                .map_err(|_| if gate().exists() { REPAIR } else { STOP })?;
            let ok = match event[0] {
                b'C' if !closing => {
                    closing = true;
                    phase("closing");
                    true
                }
                b'P' | b'T' => {
                    let version = if event[0] == b'T' {
                        &plan.target
                    } else {
                        &plan.installed
                    };
                    registered(version) == Some(plan.channel)
                        && installer::probe(Path::new(ROOT), version).is_ok()
                        && restart::probe(version).is_ok()
                }
                b'U' | b'R' if closing || stage.is_none() => {
                    let updated = event[0] == b'U';
                    let version = if updated {
                        &plan.target
                    } else {
                        &plan.installed
                    };
                    if gate().try_exists().map_err(disk)?
                        || registered(version) != Some(plan.channel)
                    {
                        return Err(REPAIR.into());
                    }
                    restart::restart(version, !updated)?;
                    return Ok(());
                }
                b'B' if !closing => {
                    restart::resume()?;
                    return Err(BUSY.into());
                }
                _ => return Err(REPAIR.into()),
            };
            pipe.write_all(&[ok as u8]).map_err(disk)?;
        }
    })();
    if closing && stage.is_some() {
        if let Err(e) = &result {
            os::notice(e)
        }
    }
    result
}

fn ask(mut pipe: &File, code: u8) -> bool {
    let mut answer = [0];
    pipe.write_all(&[code]).is_ok()
        && os::Input(pipe).read_exact(&mut answer).is_ok()
        && answer == [1]
}

fn healthy(pipe: &File, plan: &Plan, updated: bool) -> bool {
    let version = if updated {
        &plan.target
    } else {
        &plan.installed
    };
    id().as_ref() == Some(&plan.id)
        && registered(version) == Some(plan.channel)
        && executable(version)
        && ask(pipe, if updated { b'T' } else { b'P' })
}

fn finish(private: &Path, plan: &Plan, updated: bool, mut pipe: &File) -> Result<(), String> {
    let version = if updated {
        &plan.target
    } else {
        &plan.installed
    };
    let dest = cache(version, &plan.id);
    let source = private.join(if updated { "target" } else { "prior" });
    let record = Record {
        hash: fingerprint(&source.join("update-index.json"))
            .map_err(disk)?
            .to_ascii_lowercase(),
        channel: plan.channel,
    };
    let receipt = dest.with_extension("json");
    if receipt.try_exists().map_err(disk)? {
        let existing: Record = read(&receipt)?;
        if existing.channel != plan.channel || existing.hash != record.hash || !dest.is_dir() {
            return Err(REPAIR.into());
        }
    }
    if dest.try_exists().map_err(disk)? {
        let existing: Record = read(&dest.join("receipt.json"))?;
        if !os::protected(&dest) || existing.channel != plan.channel || existing.hash != record.hash
        {
            return Err(REPAIR.into());
        }
    } else {
        let staging = tempfile::tempdir_in(private).map_err(disk)?;
        let package = installer::package(plan.channel, version).map_err(disk)?;
        for file in ["update-index.json", "update-index.sig", &package] {
            fs::hard_link(source.join(file), staging.path().join(file)).map_err(disk)?;
        }
        machine::mark(
            staging.path(),
            "receipt.json",
            &serde_json::to_vec(&record).map_err(|_| REPAIR)?,
        )
        .map_err(disk)?;
        os::publish(staging.path(), &dest).map_err(disk)?;
    }
    if !receipt.try_exists().map_err(disk)? {
        fs::hard_link(dest.join("receipt.json"), receipt).map_err(disk)?;
    }
    os::publish(&gate(), &private.join("complete")).map_err(disk)?;
    // Only this completed transaction is disposable. The current signed files
    // have separate protected directory entries outside the transaction.
    if os::tree(private) {
        let _ = fs::remove_dir_all(private);
    }
    pipe.write_all(if updated { b"U" } else { b"R" })
        .map_err(disk)
}

fn installer_environment(cmd: &mut Command, private: &Path) {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
    cmd.creation_flags(CREATE_NO_WINDOW)
        .env_clear()
        // PowerShell needs PATHEXT to resolve the ZIP installer's icacls command.
        .env("PATHEXT", ".COM;.EXE;.BAT;.CMD")
        .env("SystemRoot", r"C:\Windows")
        .env("WINDIR", r"C:\Windows")
        .env(
            "PATH",
            r"C:\Windows\System32;C:\Windows;C:\Windows\System32\WindowsPowerShell\v1.0",
        )
        .env("ProgramData", r"C:\ProgramData")
        .env("ProgramFiles", r"C:\Program Files")
        .env("SystemDrive", "C:")
        .env("ComSpec", r"C:\Windows\System32\cmd.exe")
        .env(
            "PSModulePath",
            r"C:\Windows\System32\WindowsPowerShell\v1.0\Modules",
        )
        .env("APPDATA", private)
        .env("LOCALAPPDATA", private)
        .env("USERPROFILE", private)
        .env("TEMP", private)
        .env("TMP", private);
}

#[test]
fn isolated_installer_can_resolve_icacls() {
    let private = tempfile::tempdir().unwrap();
    let mut cmd = Command::new(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe");
    installer_environment(&mut cmd, private.path());
    let output = cmd
        .args(["-NoProfile", "-NonInteractive", "-Command",
            r#"if ((Get-Command icacls -CommandType Application -ErrorAction Stop).Path -ne "$env:SystemRoot\System32\icacls.exe") { exit 1 }"#])
        .output()
        .unwrap();
    assert!(output.status.success(), "Expected System32 icacls in the isolated installer environment. Check PATH and PATHEXT. {}", String::from_utf8_lossy(&output.stderr));
}

fn execute(cmd: &mut Command, private: &Path, access: Access) -> io::Result<bool> {
    if !os::single_session()
        || !os::tree(Path::new(ROOT))
        || !os::idle(Path::new(ROOT), access)
        || !os::no_children()
    {
        return Err(io::ErrorKind::WouldBlock.into());
    }
    installer_environment(cmd, private);
    // A timed-out installer may still be writing. Leave it in the job and block rollback.
    let status = installer::wait_for_exit(&mut cmd.spawn()?, std::time::Duration::from_secs(300))?;
    if !os::no_children() {
        return Err(io::ErrorKind::WouldBlock.into());
    }
    Ok(status.success())
}

fn recover(plan: &Plan, private: &Path, mut pipe: &File) -> Result<(), String> {
    if !os::tree(private) {
        return Err(REPAIR.into());
    }
    if !private.join("applying").try_exists().map_err(disk)? {
        if !healthy(pipe, plan, false) {
            return Err(REPAIR.into());
        }
        os::publish(&gate(), &private.join("stopped")).map_err(disk)?;
        return pipe.write_all(b"R").map_err(disk);
    }
    let decision = machine::decision(private, plan).map_err(disk)?;
    native::verify_recovery_pair(plan, private)?;
    if decision.is_none() {
        let prior = private.join("prior");
        let mut rollback =
            installer::restore_command(plan.channel, &prior, &plan.installed, &native::token()?)
                .map_err(disk)?;
        if !execute(&mut rollback, private, Access::Restore).map_err(disk)? {
            return Err(REPAIR.into());
        }
    }
    let updated = decision == Some(true);
    if !healthy(pipe, plan, updated) {
        return Err(REPAIR.into());
    }
    if decision.is_none() {
        machine::mark(
            private,
            "restored",
            &fs::read(private.join("applying")).map_err(disk)?,
        )
        .map_err(disk)?;
    }
    finish(private, plan, updated, pipe)
}

fn helper(pid: u32, token: &str) -> Result<(), String> {
    if !os::protected(base())
        || !os::protected(&base().join(VERSION))
        || !os::protected(&worker_path())
        || !os::single_session()
        || !os::tree(Path::new(ROOT))
    {
        return Err(STOP.into());
    }
    let _job = os::job()?;
    let mut pipe = os::connect(pid, token)?;
    let mut header = [0; 4];
    os::Input(&pipe).read_exact(&mut header).map_err(disk)?;
    let n = u32::from_le_bytes(header);
    if n == 0 {
        let plan: Plan = read(&gate().join("plan"))?;
        validate(&plan)?;
        return recover(&plan, &base().join(&plan.token), &pipe);
    }
    if n > 4096 || gate().try_exists().map_err(disk)? {
        return Err(STOP.into());
    }
    let mut bytes = vec![0; n as usize];
    os::Input(&pipe).read_exact(&mut bytes).map_err(disk)?;
    let plan: Plan = serde_json::from_slice(&bytes).map_err(|_| STOP)?;
    validate(&plan)?;
    if registered(VERSION) != Some(plan.channel) || !executable(VERSION) {
        return Err(STOP.into());
    }
    let private = base().join(&plan.token);
    if private.try_exists().map_err(disk)? {
        return Err(STOP.into());
    }
    let entered = Cell::new(false);
    let closing = Cell::new(false);
    let mut input = os::Input(&pipe);
    let lease = machine::Lease {
        private: &private,
        healthy: &|v| {
            if !healthy(&pipe, &plan, v == plan.target) {
                return false;
            }
            if entered.get() {
                return true;
            }
            let prepared = private.join("gate");
            if !os::single_session()
                || fs::create_dir(&prepared)
                    .and_then(|_| machine::mark(&prepared, "plan", &bytes))
                    .and_then(|_| os::publish(&prepared, &gate()))
                    .is_err()
            {
                return false;
            }
            entered.set(true);
            if !os::idle(Path::new(ROOT), Access::Drain) {
                return false;
            }
            closing.set(true);
            ask(&pipe, b'C')
                && os::idle(Path::new(ROOT), Access::Install)
                && registered(VERSION) == Some(plan.channel)
                && native::verify_pair(&plan, &private).is_ok()
        },
        restart: &|| {
            let updated = machine::decision(&private, &plan)
                .map_err(disk)?
                .ok_or(REPAIR)?;
            finish(&private, &plan, updated, &pipe)
        },
    };
    let result = machine::run(
        &plan,
        &mut input,
        &lease,
        &|_| {},
        |plan, dir| {
            if entered.get() {
                machine::decision(dir, plan).map_err(disk)?;
                native::verify_recovery_pair(plan, dir)
            } else {
                native::verify_pair(plan, dir)
            }
        },
        |cmd, restoring| {
            execute(
                cmd,
                &private,
                if restoring {
                    Access::Restore
                } else {
                    Access::Install
                },
            )
        },
    );
    if result.is_err()
        && entered.get()
        && gate().try_exists().map_err(disk)?
        && !private.join("applying").try_exists().map_err(disk)?
    {
        os::publish(&gate(), &private.join("stopped")).map_err(disk)?;
        pipe.write_all(if closing.get() { b"R" } else { b"B" })
            .map_err(disk)?;
    }
    if result.is_err()
        && !gate().try_exists().map_err(disk)?
        && !private.join("applying").try_exists().map_err(disk)?
        && os::tree(&private)
    {
        // We created this unique staging directory under the single-writer job.
        fs::remove_dir_all(&private).map_err(disk)?;
    }
    result
}
