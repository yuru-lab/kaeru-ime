use kaeru_ime::VERSION;
use semver::Version;
use serde::Deserialize;
use serde::Serialize;
use serde_json::{json, Value};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

#[cfg(target_os = "linux")]
mod archive;
#[cfg(target_os = "linux")]
mod deb;
#[cfg(target_os = "macos")]
mod macos;
mod native;
mod transfer;
pub(crate) use native::startup;
const INVALID: &str = "更新の確認に失敗しました。設定を開き直してください。";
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
        json!({"version":VERSION,"config":kaeru_ime::config::UserConfig::default(),"stats":{},"plaintext":[],"installed_assets":[],"preset_rules":[]})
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

const INVALID_RELEASE: &str =
    "GitHub の応答から正式版を確認できません。時間をおいて再試行してください。";

fn request_error(error: ureq::Error) -> String {
    match error {
        ureq::Error::StatusCode(status) => {
            format!("GitHub の応答が HTTP {status} でした。時間をおいて再試行してください。")
        }
        ureq::Error::Timeout(_) => {
            "更新の確認がタイムアウトしました。通信環境を確認して再試行してください。".into()
        }
        ureq::Error::BodyExceedsLimit(_) => {
            "更新情報のサイズが上限を超えました。時間をおいて再試行してください。".into()
        }
        _ => "GitHub から更新情報を取得できません。通信環境を確認して再試行してください。".into(),
    }
}

fn newer_release(
    current: &str,
    mut response: ureq::http::Response<ureq::Body>,
) -> Result<Option<String>, String> {
    if response.status() != 200 {
        return Err(request_error(ureq::Error::StatusCode(
            response.status().as_u16(),
        )));
    }
    let bytes = response
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_to_vec()
        .map_err(request_error)?;
    // Serde also accepts positional arrays for structs. GitHub returns an object.
    if !bytes.trim_ascii_start().starts_with(b"{") {
        return Err(INVALID_RELEASE.into());
    }
    let release: Release = serde_json::from_slice(&bytes).map_err(|_| INVALID_RELEASE)?;
    let latest = Version::parse(release.tag_name.strip_prefix('v').ok_or(INVALID_RELEASE)?)
        .map_err(|_| INVALID_RELEASE)?;
    if release.draft || release.prerelease || !latest.pre.is_empty() {
        return Err(INVALID_RELEASE.into());
    }
    let installed = Version::parse(current).map_err(|_| INVALID)?;
    if !latest.cmp_precedence(&installed).is_gt() {
        return Ok(None);
    }
    let version = latest.to_string();
    native::offer(&version, &release.assets);
    #[cfg(target_os = "linux")]
    linux::offer(&version, &release.assets);
    #[cfg(windows)]
    windows::inspect(Some(&version));
    Ok(Some(version))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Automatic,
    Manual,
}

#[derive(Default)]
struct Discovery {
    attempted: bool,
    checking: bool,
    // Cleared on cancellation, even while the blocking request is finishing.
    source: Option<Source>,
}

static DISCOVERY: LazyLock<Mutex<Discovery>> = LazyLock::new(Mutex::default);

fn clear_offers() {
    native::clear_offer();
    #[cfg(target_os = "linux")]
    linux::clear_offer();
    #[cfg(windows)]
    windows::inspect(None);
}

impl Discovery {
    fn opt_out(&mut self) {
        if self.source == Some(Source::Automatic) {
            self.source = None;
            clear_offers();
        }
    }

    fn can_start(&mut self, enabled: bool) -> bool {
        if !enabled {
            self.opt_out();
        }
        !self.checking && self.source.is_some()
    }
}

fn check(
    discovery: &Mutex<Discovery>,
    source: Source,
    preference: impl FnOnce() -> Result<bool, String>,
    fetch: impl FnOnce() -> Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<Option<String>, String> {
    {
        let mut state = discovery.lock().map_err(|_| INVALID)?;
        if source == Source::Automatic && state.attempted {
            return Ok(None);
        }
        if state.checking {
            return Err("更新を確認中です。完了までお待ちください。".into());
        }
        clear_offers();
        state.source = None;
        let enabled = preference()?;
        if source == Source::Automatic {
            state.attempted = true;
            if !enabled {
                return Ok(None);
            }
        }
        state.source = Some(source);
        state.checking = true;
    }
    let result = fetch()
        .map_err(request_error)
        .and_then(|response| newer_release(VERSION, response));
    let mut state = discovery.lock().map_err(|_| INVALID)?;
    state.checking = false;
    if state.source.is_none() {
        clear_offers();
        return if source == Source::Automatic {
            Ok(None)
        } else {
            Err(INVALID.into())
        };
    }
    if !matches!(result, Ok(Some(_))) {
        state.source = None;
    }
    result
}

fn automatic_enabled() -> Result<bool, String> {
    let config = super::config_handle()?;
    config.path().ok_or(super::NO_CONFIG)?;
    Ok(config.get().check_for_updates)
}

pub(super) fn discard_automatic_offer() {
    if let Ok(mut state) = DISCOVERY.lock() {
        state.opt_out();
    }
}

#[tauri::command]
pub(super) async fn check_for_updates(manual: bool) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let source = if manual {
            Source::Manual
        } else {
            Source::Automatic
        };
        check(&DISCOVERY, source, automatic_enabled, || {
            release_request().call()
        })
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
    let mut state = DISCOVERY.lock().map_err(|_| INVALID)?;
    if !state.can_start(automatic_enabled()?) {
        return Err("更新情報が無効です。詳細設定で更新を確認し直してください。".into());
    }
    #[cfg(target_os = "linux")]
    if kaeru_ime::admission::root().is_some() {
        return linux::start(&token);
    }
    native::start(&token)
}

#[tauri::command]
pub(super) fn update_ready() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if kaeru_ime::admission::root().is_some() {
        return linux::ready();
    }
    native::ready()
}

#[tauri::command]
pub(crate) fn discard_update_offer() {
    if let Ok(mut state) = DISCOVERY.lock() {
        state.source = None;
    }
    native::invalidate();
    #[cfg(target_os = "linux")]
    linux::invalidate();
    #[cfg(windows)]
    windows::inspect(None);
}
