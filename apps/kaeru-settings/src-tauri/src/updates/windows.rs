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
use std::{fs, io, path::Path};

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
}
