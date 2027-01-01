mod installer;
mod machine;
#[cfg(windows)]
mod restart;
#[cfg(windows)]
mod worker;
#[cfg(windows)]
pub(super) use worker::{apply, entry, identify, prior_receipt, retained, worker_path};

use crate::update_index::Channel::{self, WindowsSetup, WindowsZip};
use ring::digest::{Context, SHA256};
use serde_json::Value;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(serde::Deserialize)]
struct Assets {
    #[serde(default)]
    model_dir: Option<PathBuf>,
    lexicon: PathBuf,
}

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, PartialEq, Eq)]
enum ProbeMode {
    PureRustV2 { model_dir: PathBuf, lexicon: PathBuf },
    LexicalBridge,
}

#[cfg_attr(not(windows), allow(dead_code))]
fn executable_names(_version: &str) -> &'static [&'static str] {
    &["kaeru-updater.exe"]
}

fn is_v2_target(version: &str) -> bool {
    semver::Version::parse(version).is_ok_and(|v| v >= semver::Version::new(0, 4, 0))
}

#[cfg_attr(not(windows), allow(dead_code))]
const UPDATER_HOME: &str = r"C:\Program Files\KaeruIME Updater";

/// Builds the manual recovery instruction for an interrupted Windows update.
/// Reads `installed` from `pending\plan` so an interrupted v0.3.6 -> v0.4.0 update names the
/// installed version's `worker.exe`, whereas v0.4.0+ names `kaeru-updater.exe`.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn recovery_instruction(plan_bytes: Option<&[u8]>) -> String {
    let installed = plan_bytes
        .and_then(|raw| serde_json::from_slice::<Value>(raw).ok())
        .and_then(|v| v.get("installed")?.as_str().map(str::to_owned))
        .filter(|s| semver::Version::parse(s).is_ok());
    if let Some(ver) = installed {
        let exe = if is_v2_target(&ver) {
            "kaeru-updater.exe"
        } else {
            "worker.exe"
        };
        format!(
            r#"Windows 版の更新を確認できません。"{UPDATER_HOME}\{ver}\{exe}" --kaeru-windows-recover を実行してください。"#
        )
    } else {
        "Windows 版の更新を確認できません。インストール元の版にある kaeru-updater.exe（0.4.0 未満からの更新時は worker.exe）で --kaeru-windows-recover を実行してください。".into()
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn has_klex_magic(path: &Path) -> bool {
    use io::Read;
    let Ok(mut f) = fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 8];
    f.read_exact(&mut magic).is_ok() && &magic == b"KRUVOC01"
}

#[cfg_attr(not(windows), allow(dead_code))]
fn has_legacy_native_dlls(root: &Path) -> bool {
    fs::read_dir(root).is_ok_and(|entries| {
        entries.flatten().any(|e| {
            e.file_name().to_str().is_some_and(|n| {
                let lower = n.to_ascii_lowercase();
                (lower == "llama.dll" || lower.starts_with("ggml")) && lower.ends_with(".dll")
            })
        })
    })
}

#[cfg_attr(not(windows), allow(dead_code))]
fn select_probe_mode(root: &Path, selected: &Assets, version: &str) -> Option<ProbeMode> {
    if !is_v2_target(version)
        || has_legacy_native_dlls(root)
        || !has_klex_magic(&selected.lexicon.join("vocab_trie.klex"))
    {
        return None;
    }
    if let Some(dir) = selected
        .model_dir
        .as_ref()
        .filter(|d| d.join("explorer.k3").is_file() && d.join("charlm.kclm").is_file())
    {
        return Some(ProbeMode::PureRustV2 {
            model_dir: dir.clone(),
            lexicon: selected.lexicon.clone(),
        });
    }
    Some(ProbeMode::LexicalBridge)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn converted_with(bytes: &[u8], expected_engine: &str, romaji: &str, expected: &str) -> bool {
    let Ok(rows) = serde_json::Deserializer::from_slice(bytes)
        .into_iter::<Value>()
        .collect::<Result<Vec<_>, _>>()
    else {
        return false;
    };
    let count = romaji.len();
    rows.len() == count + 4
        && rows[0]["protocol"] == "kaeru-ibus-stdio-v1"
        && rows[0]["status"]["engine"] == expected_engine
        && rows[2..]
            .iter()
            .all(|v| v["handled"] == true && v["context_id"] == "probe")
        && rows[count + 2]["lookup"]["candidates"][0] == expected
        && rows[count + 3]["commit_text"] == expected
}

#[cfg_attr(not(windows), allow(dead_code))]
fn converted(bytes: &[u8]) -> bool {
    converted_with(bytes, "kaeru_v2", "kyouhaiitenki", "今日はいい天気")
}

#[cfg_attr(not(windows), allow(dead_code))]
fn converted_lexical(bytes: &[u8]) -> bool {
    converted_with(bytes, "sample_dictionary", "nihongo", "日本語")
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    channel: Channel,
    version: String,
    root: String,
    hashes: [String; 3],
}

fn fingerprint(path: &Path) -> io::Result<String> {
    use io::Read;
    let meta = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    if !meta.is_file() || !(1..=512 << 20).contains(&meta.len()) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut file = fs::File::open(path)?.take(meta.len() + 1);
    let mut hash = Context::new(&SHA256);
    let mut buf = [0; 65536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            if file.limit() != 1 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            return Ok(hex::encode_upper(hash.finish()));
        }
        hash.update(&buf[..n]);
    }
}

fn match_record(
    version: &str,
    record: &str,
    root: &Path,
    tsf: &str,
    setup: Option<(String, String)>,
) -> Option<Channel> {
    let r: Record = serde_json::from_str(record).ok()?;
    if r.version != version
        || root.to_str()? != r.root
        || root.join("kaeru_tsf.dll").to_str()? != tsf
    {
        return None;
    }
    match (r.channel, setup) {
        (WindowsSetup, Some((dir, version)))
            if dir.trim_end_matches('\\') == r.root && version == r.version => {}
        (WindowsZip, None) => {}
        _ => return None,
    }
    for (file, hash) in ["kaeru-ime.exe", "kaeru-settings.exe", "kaeru_tsf.dll"]
        .into_iter()
        .zip(r.hashes)
    {
        if fingerprint(&root.join(file)).ok()? != hash {
            return None;
        }
    }
    Some(r.channel)
}

#[cfg(windows)]
static NOTICE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

#[cfg(windows)]
pub(super) fn inspect(version: Option<&str>) {
    let message = version.map(|version| {
        let guidance = match installed() {
            Some(WindowsSetup) => "Setup 版で更新してください。",
            Some(WindowsZip) => "ZIP 版で更新してください。",
            _ => "導入時と同じ形式を選んでください。",
        };
        format!("{version} が利用できます。{guidance}")
    });
    if let Ok(mut notice) = NOTICE.lock() {
        *notice = message;
    }
}

#[cfg(windows)]
pub(super) fn status() -> Option<serde_json::Value> {
    NOTICE
        .lock()
        .ok()?
        .as_ref()
        .map(|message| serde_json::json!({"phase":"unavailable","message":message}))
}

#[cfg(windows)]
const ROOT: &str = r"C:\ProgramData\KaeruIME";

#[cfg(windows)]
fn installed() -> Option<Channel> {
    if std::env::current_exe().ok()? != Path::new(ROOT).join("kaeru-settings.exe") {
        return None;
    }
    registered(kaeru_ime::VERSION)
}

#[cfg(windows)]
fn registered(version: &str) -> Option<Channel> {
    use winreg::{enums::*, RegKey};
    let root = Path::new(ROOT);
    use std::os::windows::fs::MetadataExt;
    if root.symlink_metadata().ok()?.file_attributes() & 0x400 != 0 {
        return None;
    }
    if !cfg!(target_arch = "x86_64") {
        return None;
    }
    let machine = RegKey::predef(HKEY_LOCAL_MACHINE);
    let inproc = r"CLSID\{7E4A1B82-9D3C-4F61-B2A5-3C8E7F1029A1}\InprocServer32";
    let tsf: String = machine
        .open_subkey(format!(r"SOFTWARE\Classes\{inproc}"))
        .ok()?
        .get_value("")
        .ok()?;
    let active: String = RegKey::predef(HKEY_CLASSES_ROOT)
        .open_subkey(inproc)
        .ok()?
        .get_value("")
        .ok()?;
    if active != tsf {
        return None;
    }
    let uninstall = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{7E4A1B82-9D3C-4F61-B2A5-3C8E7F1029A1}_is1";
    let setup = match machine.open_subkey(uninstall) {
        Ok(key) => Some((
            key.get_value("InstallLocation").ok()?,
            key.get_value("DisplayVersion").ok()?,
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(_) => return None,
    };
    let record: String = machine
        .open_subkey(r"SOFTWARE\KaeruIME")
        .ok()?
        .get_value("Installation")
        .ok()?;
    match_record(version, &record, root, &tsf, setup)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn windows_powershell_accepts_the_installer_scripts() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../platforms/windows");
        for file in [
            "scripts/install-identity.ps1",
            "scripts/install-tsf.ps1",
            "scripts/uninstall-tsf.ps1",
            "scripts/start-kaeru-server.ps1",
            "installer/post-install.ps1",
        ] {
            let output = std::process::Command::new("powershell.exe")
                .current_dir(&root)
                .args(["-NoProfile", "-Command", &format!("$errors=$null; [void][System.Management.Automation.Language.Parser]::ParseFile((Resolve-Path '{file}').Path,[ref]$null,[ref]$errors); if ($errors) {{ $errors; exit 1 }}")])
                .output().expect("Run the installer syntax check with Windows PowerShell");
            assert!(
                output.status.success(),
                "{file} must parse before installation: {} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    #[test]
    fn machine_record_requires_exact_registration_and_all_three_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let tsf = root.join("kaeru_tsf.dll");
        let files = ["kaeru-ime.exe", "kaeru-settings.exe", "kaeru_tsf.dll"];
        let hashes = files.map(|name| {
            fs::write(root.join(name), name).unwrap();
            fingerprint(&root.join(name)).unwrap()
        });
        for channel in [WindowsSetup, WindowsZip] {
            let record = serde_json::json!({
                "channel": channel, "version": kaeru_ime::VERSION, "root": root, "hashes": hashes
            });
            let setup = Some((root.display().to_string(), kaeru_ime::VERSION.to_string()));
            let run = |registration| {
                match_record(
                    kaeru_ime::VERSION,
                    &record.to_string(),
                    root,
                    tsf.to_str().unwrap(),
                    registration,
                )
            };
            let expected = if channel == WindowsSetup {
                setup.clone()
            } else {
                None
            };
            assert_eq!(run(expected.clone()), Some(channel));
            assert_eq!(run(if expected.is_some() { None } else { setup }), None);
            assert_eq!(run(Some(("wrong".into(), kaeru_ime::VERSION.into()))), None);
            assert_eq!(
                run(Some((root.display().to_string(), "wrong".into()))),
                None
            );
            assert_eq!(
                match_record(
                    kaeru_ime::VERSION,
                    &record.to_string(),
                    root,
                    "wrong.dll",
                    expected.clone()
                ),
                None
            );
            for field in ["channel", "version", "root", "hashes"] {
                let mut broken = record.clone();
                broken[field] = "other".into();
                assert_eq!(
                    match_record(
                        kaeru_ime::VERSION,
                        &broken.to_string(),
                        root,
                        tsf.to_str().unwrap(),
                        expected.clone()
                    ),
                    None,
                    "unexpected {channel:?} after changing {field}"
                );
            }
            for file in files {
                fs::write(root.join(file), "partial copy").unwrap();
                assert_eq!(
                    run(expected.clone()),
                    None,
                    "unexpected {channel:?} after changing {file}"
                );
                fs::write(root.join(file), file).unwrap();
            }
        }
    }

    #[test]
    fn updater_uses_kaeru_updater_exe_exclusively() {
        assert_eq!(executable_names(kaeru_ime::VERSION), &["kaeru-updater.exe"]);
        assert_eq!(executable_names("0.4.1"), &["kaeru-updater.exe"]);
    }

    #[test]
    fn recovery_instruction_uses_worker_exe_for_pre_v040_and_kaeru_updater_for_v040_plus() {
        let v036 = recovery_instruction(Some(br#"{"installed":"0.3.6","target":"0.4.0"}"#));
        assert!(v036.contains(r"0.3.6\worker.exe"), "got: {v036}");
        assert!(v036.contains("--kaeru-windows-recover"), "got: {v036}");

        let v040 = recovery_instruction(Some(br#"{"installed":"0.4.0","target":"0.4.1"}"#));
        assert!(v040.contains(r"0.4.0\kaeru-updater.exe"), "got: {v040}");
        assert!(v040.contains("--kaeru-windows-recover"), "got: {v040}");

        let missing = recovery_instruction(None);
        assert!(missing.contains("kaeru-updater.exe") && missing.contains("worker.exe"));

        let corrupt = recovery_instruction(Some(b"not-json"));
        assert!(corrupt.contains("kaeru-updater.exe") && corrupt.contains("worker.exe"));
    }

    #[test]
    fn probe_mode_selects_pure_rust_v2_or_lexical_fallback_and_rejects_legacy_dlls() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let lex = root.join("lexicon");
        fs::create_dir(&lex).unwrap();
        let mut assets = Assets {
            model_dir: None,
            lexicon: lex.clone(),
        };
        // Missing or corrupt vocab_trie.klex fails closed on v0.4.0.
        assert_eq!(select_probe_mode(root, &assets, "0.4.0"), None);
        fs::write(lex.join("vocab_trie.klex"), "BADMAGIC").unwrap();
        assert_eq!(select_probe_mode(root, &assets, "0.4.0"), None);

        // Valid KRUVOC01 lexicon: pre-v0.4.0 versions fail closed.
        fs::write(lex.join("vocab_trie.klex"), b"KRUVOC01payload").unwrap();
        assert_eq!(select_probe_mode(root, &assets, "0.3.9"), None);

        // Legacy native DLLs fail closed even on 0.4.0 (Setup parity).
        for forbidden in ["llama.dll", "ggml-cpu.dll"] {
            fs::write(root.join(forbidden), "dll").unwrap();
            assert_eq!(select_probe_mode(root, &assets, "0.4.0"), None);
            fs::remove_file(root.join(forbidden)).unwrap();
        }

        // Dangling llama.dll symlink (unix test) also fails closed.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("missing.dll", root.join("llama.dll")).unwrap();
            assert_eq!(select_probe_mode(root, &assets, "0.4.0"), None);
            fs::remove_file(root.join("llama.dll")).unwrap();
        }

        // Partial kaeru-v2-20m (only explorer.k3) falls back to lexical bridge.
        let v2 = root.join("models/kaeru-v2-20m");
        fs::create_dir_all(&v2).unwrap();
        fs::write(v2.join("explorer.k3"), "e").unwrap();
        assets.model_dir = Some(v2.clone());
        assert_eq!(
            select_probe_mode(root, &assets, "0.4.0"),
            Some(ProbeMode::LexicalBridge)
        );

        // Complete kaeru-v2-20m runs --model-dir neural probe.
        fs::write(v2.join("charlm.kclm"), "c").unwrap();
        assert_eq!(
            select_probe_mode(root, &assets, "0.4.0"),
            Some(ProbeMode::PureRustV2 {
                model_dir: v2,
                lexicon: lex,
            })
        );
    }

    #[test]
    fn lexical_bridge_readiness_requires_committed_nihongo() {
        use serde_json::json;
        let mut rows = vec![
            json!({"protocol":"kaeru-ibus-stdio-v1","status":{"engine":"sample_dictionary"}}),
            json!({}),
        ];
        rows.extend(
            "nihongo"
                .chars()
                .map(|_| json!({"handled":true,"context_id":"probe"})),
        );
        rows.push(
            json!({"handled":true,"context_id":"probe","lookup":{"candidates":["日本語"]}}),
        );
        let encode = |rows: &[Value]| {
            rows.iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(!converted_lexical(encode(&rows).as_bytes()));
        rows.push(json!({"handled":true,"context_id":"probe","commit_text":"日本語"}));
        assert!(converted_lexical(encode(&rows).as_bytes()));
        assert!(!converted(encode(&rows).as_bytes()));
        rows.last_mut().unwrap()["commit_text"] = json!("wrong");
        assert!(!converted_lexical(encode(&rows).as_bytes()));
    }
}
