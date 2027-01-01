// All probes and launches run as the desktop user, outside the elevated installer.
use super::{
    converted, converted_lexical, installer, select_probe_mode, worker::gate, Assets, ProbeMode,
    ROOT,
};
use crate::updates::native::settings_command;
use serde_json::json;
use std::{
    fs::{self, File},
    io::{self, Write},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle, process::CommandExt},
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Storage::FileSystem::SECURITY_IDENTIFICATION,
    System::{Pipes::GetNamedPipeServerProcessId, Threading::CREATE_NO_WINDOW},
};

const FAILED: &str =
    "変換エンジンの起動を確認できません。モデルと辞書を確認して設定を開き直してください。";

fn run(command: &mut Command, dir: &Path) -> io::Result<Vec<u8>> {
    let path = dir.join("output");
    let child = command
        .creation_flags(CREATE_NO_WINDOW)
        .current_dir(dir)
        .stdout(File::create_new(&path)?)
        .stderr(Stdio::null())
        .spawn()?;
    let status = installer::wait_probe(child, Duration::from_secs(45))?;
    if !status.success() || path.metadata()?.len() > 1024 * 1024 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    fs::read(path)
}

fn launcher(root: &Path) -> Command {
    let mut cmd = Command::new(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-File",
    ])
    .arg(root.join("start-kaeru-server.ps1"));
    cmd
}

fn assets(root: &Path, dir: &Path) -> io::Result<Assets> {
    let data = run(launcher(root).arg("-ProbeAssets").stdin(Stdio::null()), dir)?;
    Ok(serde_json::from_slice(&data)?)
}

pub(super) fn probe(version: &str) -> Result<(), String> {
    if super::registered(version).is_none() {
        return Err(FAILED.into());
    }
    let root = Path::new(ROOT);
    let isolated = || -> io::Result<bool> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        let selected = assets(root, dir)?;
        let Some(mode) = select_probe_mode(root, &selected, version) else {
            return Ok(false);
        };
        fs::remove_file(dir.join("output"))?;
        let romaji = match mode {
            ProbeMode::LexicalBridge => "nihongo",
            ProbeMode::Legacy { .. } | ProbeMode::PureRustV2 { .. } => "kyouhaiitenki",
        };
        let input = dir.join("input");
        let mut file = File::create_new(&input)?;
        writeln!(
            file,
            "{}",
            json!({"type":"focus_in","context_id":"probe","app_id":"smoke-engine"})
        )?;
        for key in romaji
            .chars()
            .map(|c| json!({"kind":"char","value":c}))
            .chain([json!({"kind":"space"}), json!({"kind":"enter"})])
        {
            writeln!(
                file,
                "{}",
                json!({"type":"ime_key_event","key":key,"context_id":"probe"})
            )?;
        }
        drop(file);
        let mut cmd = Command::new(root.join("kaeru-ime.exe"));
        cmd.env_remove("KAERU_IME_CONFIG")
            .env("APPDATA", dir)
            .env("LOCALAPPDATA", dir)
            .env("USERPROFILE", dir)
            .arg("ibus-stdio");
        match &mode {
            ProbeMode::Legacy { model, lexicon } => {
                cmd.arg("--llama-dylib")
                    .arg(root.join("llama.dll"))
                    .arg("--model")
                    .arg(model)
                    .arg("--lexicon-dir")
                    .arg(lexicon);
            }
            ProbeMode::PureRustV2 { model_dir, lexicon } => {
                cmd.arg("--model-dir")
                    .arg(model_dir)
                    .arg("--lexicon-dir")
                    .arg(lexicon);
            }
            ProbeMode::LexicalBridge => {
                cmd.arg("--demo-rules");
            }
        }
        let data = run(cmd.stdin(File::open(input)?), dir)?;
        Ok(match mode {
            ProbeMode::LexicalBridge => converted_lexical(&data),
            ProbeMode::Legacy { .. } | ProbeMode::PureRustV2 { .. } => converted(&data),
        })
    };
    isolated()
        .is_ok_and(|ok| ok)
        .then_some(())
        .ok_or_else(|| FAILED.into())
}

pub(super) fn resume() -> Result<(), String> {
    if gate().try_exists().unwrap_or(true) {
        return Err(FAILED.into());
    }
    let tmp = tempfile::tempdir().map_err(|_| FAILED)?;
    let output = run(
        launcher(Path::new(ROOT))
            .arg("-ReportProcess")
            .stdin(Stdio::null()),
        tmp.path(),
    )
    .map_err(|_| FAILED)?;
    let pid = std::str::from_utf8(&output)
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .ok_or(FAILED)?;
    let deadline = Instant::now() + Duration::from_secs(45);
    while Instant::now() < deadline {
        if let Ok(pipe) = File::options()
            .read(true)
            .write(true)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(r"\\.\pipe\kaeru-ime-v2")
        {
            let mut actual = 0;
            // SAFETY: this handle remains open for the call and actual is writable.
            if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut actual) } != 0
                && actual == pid
            {
                return Ok(());
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Err(FAILED.into())
}

pub(super) fn restart(version: &str, restored: bool) -> Result<(), String> {
    resume()?;
    settings_command(
        &Path::new(ROOT).join("kaeru-settings.exe"),
        version,
        restored,
    )
    .spawn()
    .map(|_| ())
    .map_err(|_| "設定の再起動に失敗しました。設定を開き直してください。".into())
}

#[test]
fn readiness_requires_the_committed_conversion() {
    let mut rows = vec![
        json!({"protocol":"kaeru-ibus-stdio-v1","status":{"engine":"kaeru_v2"}}),
        json!({}),
    ];
    rows.extend(
        "kyouhaiitenki"
            .chars()
            .map(|_| json!({"handled":true,"context_id":"probe"})),
    );
    rows.push(
        json!({"handled":true,"context_id":"probe","lookup":{"candidates":["今日はいい天気"]}}),
    );
    let report = |rows: &[serde_json::Value]| {
        rows.iter()
            .map(serde_json::Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(!converted(report(&rows).as_bytes()));
    rows.push(json!({"handled":true,"context_id":"probe","commit_text":"今日はいい天気"}));
    assert!(converted(report(&rows).as_bytes()));
    rows.last_mut().unwrap()["commit_text"] = json!("stale");
    assert!(!converted(report(&rows).as_bytes()));
}

#[test]
fn launcher_finds_medium_without_large_in_an_isolated_profile() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir(root.join("models")).unwrap();
    fs::create_dir(root.join("lexicon")).unwrap();
    for name in [
        "kaeru-ime.exe",
        "llama.dll",
        "lexicon/vocab_trie.klex",
        "models/kaeru-medium-Q5_K_M.gguf",
    ] {
        File::create_new(root.join(name)).unwrap();
    }
    fs::write(
        root.join("start-kaeru-server.ps1"),
        include_bytes!("../../../../../../platforms/windows/scripts/start-kaeru-server.ps1"),
    )
    .unwrap();
    let bytes = run(
        launcher(root)
            .env("APPDATA", root)
            .env("LOCALAPPDATA", root)
            .arg("-ProbeAssets")
            .stdin(Stdio::null()),
        root,
    )
    .unwrap();
    let selected: Assets = serde_json::from_slice(&bytes).unwrap();
    // PowerShell expands the short Windows TEMP path when resolving the script directory.
    assert_eq!(
        selected.model.as_ref().unwrap().canonicalize().unwrap(),
        root.join("models/kaeru-medium-Q5_K_M.gguf")
            .canonicalize()
            .unwrap()
    );
    assert_eq!(
        selected.lexicon.canonicalize().unwrap(),
        root.join("lexicon").canonicalize().unwrap()
    );
}
