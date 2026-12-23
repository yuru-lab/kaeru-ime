use semver::Version;
use serde::Deserialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[cfg(target_os = "linux")]
mod archive;
#[cfg(target_os = "linux")]
pub(crate) mod linux;
#[cfg(any(windows, all(test, target_os = "linux")))]
mod windows;

#[cfg(target_os = "linux")]
#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    #[cfg(target_os = "linux")]
    #[serde(default)]
    assets: Vec<Asset>,
}

fn release_request() -> ureq::RequestBuilder<ureq::typestate::WithoutBody> {
    ureq::get("https://api.github.com/repos/yuru-lab/kaeru-ime/releases/latest")
        .header("User-Agent", "kaeru-settings")
        .config()
        .https_only(true)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(5)))
        .build()
}

fn newer_release(current: &str, mut response: ureq::http::Response<ureq::Body>) -> Option<String> {
    if response.status() != 200 {
        return None;
    }
    let bytes = response
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_to_vec()
        .ok()?;
    // Serde also accepts positional arrays for structs. GitHub returns an object.
    if !bytes.trim_ascii_start().starts_with(b"{") {
        return None;
    }
    let release: Release = serde_json::from_slice(&bytes).ok()?;
    let latest = Version::parse(release.tag_name.strip_prefix('v')?).ok()?;
    let installed = Version::parse(current).ok()?;
    let available = (!release.draft
        && !release.prerelease
        && latest.pre.is_empty()
        && latest.cmp_precedence(&installed).is_gt())
    .then(|| latest.to_string());
    #[cfg(target_os = "linux")]
    if let Some(version) = &available {
        linux::offer(version, &release.assets);
    }
    #[cfg(windows)]
    if let Some(version) = &available {
        windows::inspect(version);
    }
    available
}

fn check_once(
    checked: &AtomicBool,
    enabled: bool,
    fetch: impl FnOnce() -> Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<Option<String>, String> {
    if checked.swap(true, Ordering::Relaxed) || !enabled {
        return Ok(None);
    }
    let response = fetch()
        .map_err(|_| "GitHub に接続できません。通信環境を確認して設定を開き直してください。")?;
    Ok(newer_release(kaeru_ime::VERSION, response))
}

#[tauri::command]
pub(super) async fn check_for_updates() -> Result<Option<String>, String> {
    static CHECKED: AtomicBool = AtomicBool::new(false);
    tauri::async_runtime::spawn_blocking(|| {
        let config = super::config_handle()?;
        let enabled = config.path().is_some() && config.get().check_for_updates;
        check_once(&CHECKED, enabled, || release_request().call())
    })
    .await
    .map_err(|_| "更新を確認できません。設定を開き直してください。")?
}

#[tauri::command]
pub(super) async fn open_releases() -> Result<(), String> {
    const URL: &str = "https://github.com/yuru-lab/kaeru-ime/releases/latest";
    let opened = tauri::async_runtime::spawn_blocking(|| {
        use std::process::Command;
        #[cfg(target_os = "macos")]
        let mut command = Command::new("/usr/bin/open");
        #[cfg(windows)]
        let mut command = {
            use std::os::windows::process::CommandExt;
            let mut cmd = Command::new("cmd.exe");
            cmd.creation_flags(0x08000000)
                .args(["/d", "/c", "start", ""]);
            cmd
        };
        #[cfg(not(any(windows, target_os = "macos")))]
        let mut command = Command::new("xdg-open");
        command
            .arg(URL)
            .status()
            .is_ok_and(|status| status.success())
    })
    .await;
    if matches!(opened, Ok(true)) {
        Ok(())
    } else {
        Err(format!(
            "ブラウザを起動できません。次のページを開いてください。 {URL}"
        ))
    }
}

#[cfg(test)]
mod tests;

#[tauri::command]
pub(super) async fn update_status() -> Result<Option<serde_json::Value>, String> {
    #[cfg(target_os = "linux")]
    return tauri::async_runtime::spawn_blocking(linux::status)
        .await
        .map_err(|_| "更新状態を確認できません。設定を開き直してください。")?;
    #[cfg(windows)]
    return Ok(windows::status());
    #[cfg(not(any(target_os = "linux", windows)))]
    Ok(None)
}

#[tauri::command]
pub(super) fn start_update(token: String) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        let config = super::config_handle()?;
        if config.path().is_some() && config.get().check_for_updates {
            return linux::start(&token);
        }
    }
    let _ = token;
    Err("更新の確認が無効です。詳細設定を確認してください。".into())
}

#[tauri::command]
pub(super) fn update_ready() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    return linux::ready();
    #[cfg(not(target_os = "linux"))]
    Err("更新処理がありません。設定を開き直してください。".into())
}

#[tauri::command]
pub(super) fn discard_update_offer() {
    #[cfg(target_os = "linux")]
    linux::invalidate();
}
