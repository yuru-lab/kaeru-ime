use super::{Channel, WindowsSetup, WindowsZip};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, Read},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

pub(super) fn package(channel: Channel, version: &str) -> io::Result<String> {
    if !semver::Version::parse(version).is_ok_and(|v| v.pre.is_empty() && v.build.is_empty()) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    match channel {
        WindowsSetup | WindowsZip => Ok(channel.target(version).3),
        _ => Err(io::ErrorKind::InvalidInput.into()),
    }
}

pub(super) const REQUIRED: &[&str] = &[
    "kaeru-ime.exe",
    "kaeru-settings.exe",
    "kaeru_tsf.dll",
    "install-tsf.ps1",
    "install-identity.ps1",
    "start-kaeru-server.ps1",
    "version.txt",
    "data/symbols.tsv",
    "data/itaiji_variants.tsv",
    "data/extra_dict.tsv",
];

pub(super) fn unpack(source: &Path, dest: &Path, version: &str) -> io::Result<()> {
    let mut zip = zip::ZipArchive::new(File::open(source)?)?;
    let invalid = io::ErrorKind::InvalidData;
    if zip.len() > 256 {
        return Err(invalid.into());
    }
    fs::create_dir(dest)?;
    let mut budget = 2u64 << 30;
    let mut names = HashSet::new();
    for i in 0..zip.len() {
        let mut member = zip.by_index(i)?;
        let raw = member.name().replace('\\', "/");
        let name = raw.strip_prefix("kaeru-ime-windows-x64/").ok_or(invalid)?;
        if member.is_dir() && matches!(name, "" | "licenses/" | "data/" | "lexicon/") {
            continue;
        }
        let mode = member.unix_mode().unwrap_or_default() & 0o170000;
        if !member.is_file()
            || !matches!(mode, 0 | 0o100000)
            || member.encrypted()
            || name.len() > 128
            || !names.insert(name.to_ascii_lowercase())
            || !name.split('/').all(|part| {
                let stem = part
                    .split('.')
                    .next()
                    .unwrap_or_default()
                    .to_ascii_uppercase();
                !stem.is_empty()
                    && !part.ends_with('.')
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                    && !matches!(stem.as_str(), "CON" | "AUX" | "PRN" | "NUL")
                    && !stem.starts_with("COM")
                    && !stem.starts_with("LPT")
            })
        {
            return Err(invalid.into());
        }
        let size = member.size();
        budget = budget.checked_sub(size).ok_or(invalid)?;
        let path = dest.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = File::create_new(path)?;
        if io::copy(&mut member.by_ref().take(size + 1), &mut out)? != size {
            return Err(invalid.into());
        }
        out.sync_all()?;
    }
    let has_llama = names.contains("llama.dll");
    let has_ggml = names
        .iter()
        .any(|n| n.starts_with("ggml") && n.ends_with(".dll") && !n.contains('/'));
    if !REQUIRED.iter().all(|file| dest.join(file).is_file())
        || has_llama != has_ggml
        || (!has_llama && !super::is_v2_target(version))
        || dest.join("version.txt").metadata()?.len() > 64
        || fs::read_to_string(dest.join("version.txt"))?.trim() != version
    {
        return Err(invalid.into());
    }
    Ok(())
}

pub(super) fn command(channel: Channel, dir: &Path, version: &str) -> io::Result<Command> {
    restore_command(channel, dir, version, "unpacked")
}

pub(super) fn restore_command(
    channel: Channel,
    dir: &Path,
    version: &str,
    generation: &str,
) -> io::Result<Command> {
    let path = dir.join(package(channel, version)?);
    let mut command = if channel == WindowsSetup {
        let mut cmd = Command::new(path);
        cmd.args([
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/NOCLOSEAPPLICATIONS",
            "/KAERUUPDATE=1",
        ]);
        cmd
    } else {
        let dest = dir.join(generation);
        unpack(&path, &dest, version)?;
        let mut cmd = Command::new(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(dest.join("install-tsf.ps1"))
        .arg("-UpdateOnly");
        cmd
    };
    command
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(command)
}

pub(super) fn wait_for_exit(child: &mut Child, timeout: Duration) -> io::Result<ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub(super) fn wait_probe(mut child: Child, timeout: Duration) -> io::Result<ExitStatus> {
    let status = wait_for_exit(&mut child, timeout);
    if status.is_err() {
        child.kill()?;
        child.wait()?;
    }
    status
}

// These checks run as the desktop user. TSF readiness is a separate lease condition.
pub(super) fn probe(root: &Path, version: &str) -> io::Result<()> {
    let profile = tempfile::tempdir()?;
    for (file, flag) in [
        ("kaeru-ime.exe", "--kaeru-version"),
        ("kaeru-settings.exe", "--kaeru-probe"),
    ] {
        let output = profile.path().join(format!("{file}.version"));
        let mut command = Command::new(root.join(file));
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        let child = command
            .current_dir(profile.path())
            .env("APPDATA", profile.path())
            .env("LOCALAPPDATA", profile.path())
            .env("USERPROFILE", profile.path())
            .env("WEBVIEW2_USER_DATA_FOLDER", profile.path().join("webview"))
            .arg(flag)
            .stdin(Stdio::null())
            .stdout(Stdio::from(File::create_new(&output)?))
            .stderr(Stdio::null())
            .spawn()?;
        let status = wait_probe(child, Duration::from_secs(30))?;
        let mut bytes = Vec::new();
        File::open(&output)?.take(128).read_to_end(&mut bytes)?;
        if !status.success() || bytes != format!("{version}\n").as_bytes() {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
#[test]
fn isolated_processes_must_both_report_the_expected_version() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    for file in ["kaeru-settings.exe", "kaeru-ime.exe"] {
        let path = d.path().join(file);
        fs::write(&path,r#"#!/bin/sh
test "$APPDATA" = "$PWD" && test "$LOCALAPPDATA" = "$PWD" && test "$WEBVIEW2_USER_DATA_FOLDER" = "$PWD/webview" || exit 1
echo 0.3.1
"#).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    probe(d.path(), "0.3.1").expect("isolated synthetic profiles must start");
    fs::write(
        d.path().join("kaeru-settings.exe"),
        "#!/bin/sh\necho 0.3.0\n",
    )
    .unwrap();
    assert_eq!(
        probe(d.path(), "0.3.1").unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}
