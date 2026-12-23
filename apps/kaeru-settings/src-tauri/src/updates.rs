use kaeru_ime::VERSION;
use semver::Version;
use serde::Deserialize;
#[cfg(target_os = "linux")]
use serde::Serialize;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[cfg(target_os = "linux")]
mod archive;
#[cfg(target_os = "linux")]
mod deb;
#[cfg(target_os = "linux")]
mod native;
#[cfg(target_os = "linux")]
mod transfer;
#[cfg(target_os = "linux")]
pub(crate) use native::startup;
#[cfg(not(target_os = "linux"))]
pub(crate) fn startup() -> Result<(), String> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--kaeru-probe")) {
        return probe();
    }
    Ok(())
}
const INVALID: &str = "更新の確認に失敗しました。設定を開き直してください。";
#[cfg(target_os = "linux")]
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    pub channel: crate::update_index::Channel,
    pub id: String,
    pub installed: String,
    pub target: String,
    pub token: String,
}
fn key() -> Result<[u8; 32], String> {
    let mut bytes = [0; 32];
    hex::decode_to_slice(
        option_env!("KAERU_UPDATE_PUBLIC_KEY").unwrap_or(""),
        &mut bytes,
    )
    .map_err(|_| INVALID)?;
    Ok(bytes)
}
mod synthetic {
    use super::*;
    #[tauri::command(rename = "get_state")]
    pub(super) fn probe_state() -> Value {
        json!({"config":kaeru_ime::config::UserConfig::default(),"stats":{},"plaintext":[],"installed_assets":[],"preset_rules":[]})
    }
    #[tauri::command(rename = "update_status")]
    pub(super) fn probe_status() -> Value {
        json!({"phase":"probe"})
    }
    #[tauri::command]
    pub(super) fn probe_ready() {
        println!("{VERSION}");
        std::process::exit(0)
    }
}
fn probe() -> Result<(), String> {
    key()?;
    let mut ctx = tauri::generate_context!();
    for window in &mut ctx.config_mut().app.windows {
        window.visible = false;
    }
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            synthetic::probe_state,
            synthetic::probe_status,
            synthetic::probe_ready
        ])
        .run(ctx)
        .map_err(|_| INVALID)?;
    Err(INVALID.into())
}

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
    if let Some(version) = &available {
        #[cfg(target_os = "linux")]
        native::offer(version, &release.assets);
        #[cfg(target_os = "linux")]
        linux::offer(version, &release.assets);
        #[cfg(windows)]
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
    tauri::async_runtime::spawn_blocking(|| {
        #[cfg(target_os = "linux")]
        if let Some(value) = native::status()? {
            return Ok(Some(value));
        }
        #[cfg(target_os = "linux")]
        return linux::status();
        #[cfg(windows)]
        return Ok(windows::status());
        #[cfg(target_os = "macos")]
        Ok(None)
    })
    .await
    .map_err(|_| "更新状態を確認できません。設定を開き直してください。")?
}

#[tauri::command]
pub(super) fn start_update(token: String) -> Result<(), String> {
    let config = super::config_handle()?;
    if config.path().is_none() || !config.get().check_for_updates {
        return Err("更新の確認が無効です。詳細設定を確認してください。".into());
    }
    #[cfg(target_os = "linux")]
    if kaeru_ime::admission::root().is_some() {
        return linux::start(&token);
    }
    #[cfg(target_os = "linux")]
    return native::start(&token);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = token;
        Err(INVALID.into())
    }
}

#[tauri::command]
pub(super) fn update_ready() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if kaeru_ime::admission::root().is_some() {
        return linux::ready();
    }
    #[cfg(target_os = "linux")]
    return native::ready();
    #[cfg(not(target_os = "linux"))]
    Err(INVALID.into())
}

#[tauri::command]
pub(crate) fn discard_update_offer() {
    #[cfg(target_os = "linux")]
    native::invalidate();
    #[cfg(target_os = "linux")]
    linux::invalidate();
}
