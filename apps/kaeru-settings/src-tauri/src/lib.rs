pub mod update_index;
mod updates;

use kaeru_ime::config::{
    default_config_path, parse_dictionary_text, update_config, CompoundSuggestion, StyleRule,
    UserConfig, UserConfigHandle, UserDictEntry, VaultDamage,
};
use kaeru_ime::learning::{self, WordView};
use kaeru_ime::stats::{load_stats, reset_stats_file, stats_path_for, LocalStats};
use serde::Serialize;
use std::fs;
use std::path::PathBuf;

const V2_MODEL_PACK_URL: &str = "https://huggingface.co/Yurup/kaeru-models-v2/resolve/8807fcceccfba83110e106421c2127c7d380d7a9/kaeru-v2-20m/kaeru-v2-20m-pack.tar.gz";
const V2_MODEL_PACK_SHA256: &str =
    "aab5f981995f04399ad4e8b7a26ef225d6c5517ceac747ca8cce3293f243d1ce";
const V2_MODEL_FILES: [&str; 5] = [
    "explorer.k3",
    "charlm.kclm",
    "words.klex",
    "bilingual_spare.klex",
    "reserve.klex",
];
const MAX_V2_PACK_BYTES: u64 = 150 * 1024 * 1024;

#[derive(Serialize)]
struct InstalledAssetInfo {
    name: String,
    license: String,
    installed: bool,
    detail: String,
}

#[derive(Serialize)]
struct AppState {
    version: &'static str,
    encrypted_settings: bool,
    plaintext: Vec<String>,
    config: UserConfig,
    preset_rules: Vec<StyleRule>,
    stats: LocalStats,
    avg_response_ms: f64,
    avg_ai_ms: f64,
    model_installed: bool,
    installed_assets: Vec<InstalledAssetInfo>,
}

fn find_first_existing(dirs: &[PathBuf], rel: &str) -> Option<PathBuf> {
    dirs.iter().map(|d| d.join(rel)).find(|p| p.is_file())
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn count_tsv_entries(path: &std::path::Path) -> usize {
    fs::read_to_string(path)
        .map(|raw| {
            raw.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with('!'))
                .count()
        })
        .unwrap_or(0)
}

fn user_v2_model_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("LOCALAPPDATA")
            .map(|local| PathBuf::from(local).join("KaeruIME").join("models").join("kaeru-v2-20m"))
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|home| {
            PathBuf::from(home)
                .join("Library/Application Support/kaeru-ime/models/kaeru-v2-20m")
        })
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            Some(PathBuf::from(xdg).join("kaeru-ime/models/kaeru-v2-20m"))
        } else {
            std::env::var_os("HOME")
                .map(|home| PathBuf::from(home).join(".local/share/kaeru-ime/models/kaeru-v2-20m"))
        }
    }
}

fn is_complete_v2_model_dir(dir: &std::path::Path) -> bool {
    V2_MODEL_FILES.iter().all(|name| {
        dir.join(name)
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() > 0)
    })
}

fn asset_search_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            roots.push(dir.to_path_buf());
            if let Some(p) = dir.parent() {
                roots.push(p.to_path_buf());
                if let Some(gp) = p.parent() {
                    roots.push(gp.to_path_buf());
                }
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd);
    }
    #[cfg(target_os = "windows")]
    {
        roots.push(PathBuf::from(r"C:\ProgramData\KaeruIME"));
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            roots.push(PathBuf::from(local).join("KaeruIME"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            roots.push(PathBuf::from(&home).join("Library/Application Support/kaeru-ime"));
            roots.push(
                PathBuf::from(&home).join("Library/Input Methods/KaeruIME.app/Contents/Resources"),
            );
            roots.push(PathBuf::from(&home).join(".local/share/kaeru-ime"));
        }
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        roots.push(PathBuf::from("/usr/share/kaeru-ime"));
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            roots.push(PathBuf::from(xdg).join("kaeru-ime"));
        } else if let Ok(home) = std::env::var("HOME") {
            roots.push(PathBuf::from(home).join(".local/share/kaeru-ime"));
        }
    }
    roots
}

fn find_installed_v2_model_dir(roots: &[PathBuf]) -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("KAERU_MODEL_DIR") {
        let p = PathBuf::from(explicit);
        if is_complete_v2_model_dir(&p) {
            return Some(p);
        }
    }
    roots
        .iter()
        .map(|r| r.join("models").join("kaeru-v2-20m"))
        .find(|d| is_complete_v2_model_dir(d))
}

fn extract_verified_v2_pack(archive_path: &std::path::Path, dest_dir: &std::path::Path) -> Result<(), String> {
    use std::collections::HashSet;
    use std::io::Read;

    let parent = dest_dir
        .parent()
        .ok_or("モデルの保存先ディレクトリを解決できません。")?;
    fs::create_dir_all(parent).map_err(|e| format!("モデル保存先を作成できませんでした（{e}）。"))?;

    let stage = tempfile::Builder::new()
        .prefix(".kaeru-v2-extract-")
        .tempdir_in(parent)
        .map_err(|e| format!("一時展開ディレクトリを作成できませんでした（{e}）。"))?;

    let file = fs::File::open(archive_path)
        .map_err(|e| format!("ダウンロードしたアーカイブを開けませんでした（{e}）。"))?;
    let gz = flate2::read::GzDecoder::new(file);
    let mut tar = tar::Archive::new(gz);
    let mut seen: HashSet<String> = HashSet::new();

    for entry in tar
        .entries()
        .map_err(|e| format!("モデルアーカイブを展開できませんでした（{e}）。"))?
    {
        let mut entry =
            entry.map_err(|e| format!("モデルアーカイブのエントリ読込に失敗しました（{e}）。"))?;
        if !entry.header().entry_type().is_file() {
            return Err("モデルアーカイブに不正なエントリが含まれています。".into());
        }
        let name = {
            let raw_path = entry
                .path()
                .map_err(|e| format!("モデルアーカイブのパス読込に失敗しました（{e}）。"))?;
            let mut components = raw_path
                .components()
                .filter(|c| !matches!(c, std::path::Component::CurDir));
            let Some(std::path::Component::Normal(file_name)) = components.next() else {
                return Err("モデルアーカイブに不正なパスが含まれています。".into());
            };
            if components.next().is_some() {
                return Err("モデルアーカイブに予期しない階層パスが含まれています。".into());
            }
            file_name
                .to_str()
                .ok_or("モデルアーカイブに不正なファイル名が含まれています。")?
                .to_string()
        };
        if !V2_MODEL_FILES.contains(&name.as_str()) || !seen.insert(name.clone()) {
            return Err(format!("モデルアーカイブに予期しないファイルが含まれています: {name}"));
        }
        let out_path = stage.path().join(&name);
        let mut out = fs::File::create(&out_path)
            .map_err(|e| format!("モデルファイルの書出しに失敗しました（{e}）。"))?;
        let mut limited = (&mut entry).take(256 * 1024 * 1024);
        let written = std::io::copy(&mut limited, &mut out)
            .map_err(|e| format!("モデルファイルの展開に失敗しました（{e}）。"))?;
        if written == 0 {
            return Err(format!("モデルファイル {name} が空です。"));
        }
    }

    for required in V2_MODEL_FILES {
        if !seen.contains(required) {
            return Err(format!("モデルアーカイブに必要なファイル {required} が不足しています。"));
        }
    }

    fs::create_dir_all(dest_dir)
        .map_err(|e| format!("モデル保存先ディレクトリを作成できませんでした（{e}）。"))?;
    for required in V2_MODEL_FILES {
        let src = stage.path().join(required);
        let dst = dest_dir.join(required);
        if dst.exists() {
            let _ = fs::remove_file(&dst);
        }
        fs::rename(&src, &dst)
            .map_err(|e| format!("モデルファイル {required} の配置に失敗しました（{e}）。"))?;
    }
    Ok(())
}

fn discover_installed_assets() -> (bool, Vec<InstalledAssetInfo>) {
    let roots = asset_search_roots();
    let lex_dirs: Vec<PathBuf> = roots
        .iter()
        .flat_map(|r| [r.join("lexicon"), r.join(".experiments/v2-assets/lexicon")])
        .collect();
    let data_dirs: Vec<PathBuf> = roots.iter().map(|r| r.join("data")).collect();

    let mut out = Vec::new();
    let model_installed = find_installed_v2_model_dir(&roots).is_some();

    // 1. SudachiDict main trie lexicon
    let vocab = find_first_existing(&lex_dirs, "vocab_trie.klex");
    let kanji = find_first_existing(&lex_dirs, "kanji_readings.klex");
    if let Some(vp) = vocab {
        let total = vp.metadata().map(|m| m.len()).unwrap_or(0)
            + kanji
                .as_ref()
                .and_then(|p| p.metadata().ok())
                .map(|m| m.len())
                .unwrap_or(0);
        out.push(InstalledAssetInfo {
            name: "標準かな漢字・単漢字辞書 (SudachiDict)".into(),
            license: "Apache-2.0".into(),
            installed: true,
            detail: format!("導入済み ({})", format_bytes(total)),
        });
    } else {
        out.push(InstalledAssetInfo {
            name: "標準かな漢字・単漢字辞書 (SudachiDict)".into(),
            license: "Apache-2.0".into(),
            installed: false,
            detail: "未導入".into(),
        });
    }

    // 2. English lexicon
    if let Some(ep) = find_first_existing(&lex_dirs, "english_freq.tsv") {
        let bi = find_first_existing(&lex_dirs, "english_bigram.tsv");
        let total = ep.metadata().map(|m| m.len()).unwrap_or(0)
            + bi.as_ref()
                .and_then(|p| p.metadata().ok())
                .map(|m| m.len())
                .unwrap_or(0);
        out.push(InstalledAssetInfo {
            name: "英単語・スペル補正辞書 (SymSpell)".into(),
            license: "MIT".into(),
            installed: true,
            detail: format!("導入済み ({})", format_bytes(total)),
        });
    }

    // 4. Built-in curated auxiliary dictionary (`extra_dict.tsv`)
    if let Some(mp) = find_first_existing(&data_dirs, "extra_dict.tsv")
        .or_else(|| find_first_existing(&data_dirs, "modern_extra_dict.tsv"))
    {
        let entries = count_tsv_entries(&mp);
        out.push(InstalledAssetInfo {
            name: "補助辞書".into(),
            license: "BSD-3-Clause".into(),
            installed: true,
            detail: format!("導入済み ({entries} 語)"),
        });
    }

    // 5. Symbols & Itaiji variants tables
    let sym = find_first_existing(&data_dirs, "symbols.tsv");
    let ita = find_first_existing(&data_dirs, "itaiji_variants.tsv");
    if sym.is_some() || ita.is_some() {
        let cnt = sym.as_deref().map(count_tsv_entries).unwrap_or(0)
            + ita.as_deref().map(count_tsv_entries).unwrap_or(0);
        out.push(InstalledAssetInfo {
            name: "記号・旧字体／異体字テーブル".into(),
            license: "BSD-3-Clause".into(),
            installed: true,
            detail: format!("導入済み ({cnt} 項目)"),
        });
    }

    (model_installed, out)
}

const NO_CONFIG: &str =
    "設定の保存場所が見つかりません。ホームディレクトリを確認して再試行してください。";
const CHANGED: &str = "内容が変更されました。画面を開き直して再試行してください。";

fn config_handle() -> Result<UserConfigHandle, String> {
    let handle = UserConfigHandle::load_default_or_create();
    if let Some(error) = handle.storage_error() {
        return Err(error.into());
    }
    Ok(handle)
}

fn learning_profile() -> Result<(PathBuf, UserConfigHandle), String> {
    let handle = config_handle()?;
    Ok((handle.path().ok_or(NO_CONFIG)?.to_owned(), handle))
}

#[tauri::command]
fn get_state() -> Result<AppState, String> {
    let handle = config_handle()?;
    let cfg = visible_config(handle.get());
    if !cfg.check_for_updates {
        updates::discard_automatic_offer();
    }
    let preset_rules = cfg.active_profile_rules();
    let path = handle.path().ok_or(NO_CONFIG)?;
    let encrypted_settings = path.with_file_name("vault").join("settings").is_file();
    let mut plaintext: Vec<String> = [
        path.with_extension("before-vault.json"),
        path.with_file_name("history.json"),
        path.with_file_name("suggestions.json"),
    ]
    .iter()
    .filter(|p| p.is_file())
    .filter_map(|p| p.file_name()?.to_str().map(str::to_owned))
    .collect();
    if path.is_file()
        && !fs::read(path)
            .ok()
            .and_then(|raw| serde_json::from_slice::<serde_json::Value>(&raw).ok())
            .is_some_and(|json| json["encrypted_settings"] == true)
    {
        plaintext.push("config.json".into());
    }
    if fs::read_dir(path.with_file_name("packs")).is_ok_and(|mut files| {
        files.any(|entry| {
            entry.is_ok_and(|e| {
                let name = e.file_name();
                let file = name.to_string_lossy();
                file.starts_with("pack_") && file.ends_with(".tsv")
            })
        })
    }) {
        plaintext.push("packs/（旧版の辞書）".into());
    }
    let stats = load_stats(&stats_path_for(path));
    let avg_response_ms = stats.avg_response_ms();
    let avg_ai_ms = stats.avg_ai_ms();
    let (model_installed, installed_assets) = discover_installed_assets();
    Ok(AppState {
        version: kaeru_ime::VERSION,
        encrypted_settings,
        plaintext,
        config: cfg,
        preset_rules,
        stats,
        avg_response_ms,
        avg_ai_ms,
        model_installed,
        installed_assets,
    })
}

fn visible_config(config: &UserConfig) -> UserConfig {
    let mut visible = config.clone();
    for pack in &mut visible.dict_packs {
        pack.entries.clear();
    }
    visible
}

fn unchanged_config(previous: UserConfig) -> Result<UserConfigHandle, String> {
    let current = config_handle()?;
    if visible_config(current.get()) != previous {
        return Err(CHANGED.into());
    }
    Ok(current)
}

fn validate_group(group: &str) -> Result<(), String> {
    if group == "未分類"
        || group.trim() != group
        || group.chars().count() > 24
        || group.chars().any(char::is_control)
    {
        return Err("辞書名を保存できません。「未分類」は予約名です。前後の空白と制御文字を除き、24文字以内で指定してください。".into());
    }
    Ok(())
}

#[tauri::command]
fn save_config(mut config: UserConfig, previous: UserConfig) -> Result<AppState, String> {
    let current = unchanged_config(previous)?;
    let mut names = std::collections::HashSet::new();
    for group in &config.dictionary_groups {
        validate_group(group)?;
        if group.is_empty() || !names.insert(group) {
            return Err("辞書を保存できません。空欄や重複のない辞書名を入力してください。".into());
        }
    }
    for entry in &config.user_dictionary {
        validate_group(&entry.group)?;
    }
    let path = current.path().ok_or(NO_CONFIG)?;
    for pack in &mut config.dict_packs {
        pack.entries = current
            .get()
            .dict_packs
            .iter()
            .find(|p| {
                p.url == pack.url
                    && p.name == pack.name
                    && p.last_updated_unix == pack.last_updated_unix
            })
            .map(|p| p.entries.clone())
            .unwrap_or_default();
    }
    sync_existing_packs(path, current.get(), &mut config);
    update_config(path, current.get(), &config)?;
    get_state()
}

fn sync_existing_packs(path: &std::path::Path, previous: &UserConfig, config: &mut UserConfig) {
    for (index, pack) in previous.dict_packs.iter().enumerate() {
        if pack.entry_count == 0 || !pack.entries.is_empty() {
            continue;
        }
        let enabled = config
            .dict_packs
            .iter()
            .any(|p| p.enabled && p.name == pack.name && p.url == pack.url);
        if pack.enabled == enabled {
            continue;
        }
        let file = path
            .with_file_name("packs")
            .join(format!("pack_{index}.tsv"));
        if !enabled {
            config
                .extra_dictionaries
                .retain(|p| std::path::Path::new(p) != file);
        } else if file.is_file() {
            config.extra_dictionaries.push(file.display().to_string());
        }
    }
}

#[tauri::command]
fn get_suggestions() -> Result<Vec<CompoundSuggestion>, String> {
    let config = config_handle()?;
    config.with_learning(|path| learning::suggestions(path, config.get()))
}

#[tauri::command]
fn approve_suggestion(
    original: UserDictEntry,
    reading: String,
    surface: String,
    group: String,
    previous: UserConfig,
) -> Result<AppState, String> {
    validate_group(&group)?;
    let handle = unchanged_config(previous)?;
    let path = handle.path().ok_or(NO_CONFIG)?;
    let mut cfg = handle.get().clone();
    let item = UserDictEntry {
        group,
        reading: reading.trim().to_string(),
        surface: surface.trim().to_string(),
    };
    if item.reading.is_empty() || item.surface.is_empty() {
        return Err("単語を登録できません。よみと表記を入力してください。".into());
    }
    if !handle
        .with_learning(|p| learning::suggestions(p, &cfg))?
        .iter()
        .any(|s| s.reading == original.reading && s.surface == original.surface)
    {
        return Err(CHANGED.into());
    }
    if !cfg
        .user_dictionary
        .iter()
        .any(|e| e.reading == item.reading && e.surface == item.surface)
    {
        cfg.user_dictionary.insert(0, item);
        update_config(path, handle.get(), &cfg)?;
    }
    config_handle()?
        .with_learning(|p| learning::dismiss_suggestion(p, &original.reading, &original.surface))
        .map_err(|e| {
            format!("辞書に登録しましたが、登録候補が残っています。再試行してください。 {e}")
        })?;
    get_state()
}

#[tauri::command]
fn dismiss_suggestion(original: UserDictEntry) -> Result<AppState, String> {
    config_handle()?
        .with_learning(|p| learning::dismiss_suggestion(p, &original.reading, &original.surface))?;
    get_state()
}

#[tauri::command]
fn import_tsv(tsv: String, group: String, previous: UserConfig) -> Result<usize, String> {
    validate_group(&group)?;
    let handle = unchanged_config(previous)?;
    let mut cfg = handle.get().clone();
    let added = add_entries(&mut cfg, &tsv, &group);
    if added > 0 {
        update_config(handle.path().ok_or(NO_CONFIG)?, handle.get(), &cfg)?;
    }
    Ok(added)
}

fn add_entries(cfg: &mut UserConfig, tsv: &str, group: &str) -> usize {
    let mut seen = std::collections::HashSet::new();
    for entry in &cfg.user_dictionary {
        seen.insert((&entry.reading, &entry.surface));
    }
    let parsed = parse_dictionary_text(tsv);
    let mut added = Vec::new();
    for entry in &parsed {
        if seen.insert((&entry.reading, &entry.surface)) {
            added.push(UserDictEntry {
                group: group.into(),
                ..entry.clone()
            });
        }
    }
    let count = added.len();
    // The last imported word has always had the highest registration priority.
    cfg.user_dictionary.splice(..0, added.into_iter().rev());
    count
}

#[tauri::command]
fn export_tsv(group: Option<String>, previous: UserConfig) -> Result<String, String> {
    let handle = unchanged_config(previous)?;
    Ok(dictionary_tsv(handle.get(), group.as_deref()))
}

#[tauri::command]
async fn save_tsv(
    window: tauri::WebviewWindow,
    group: Option<String>,
    previous: UserConfig,
) -> Result<bool, String> {
    let Some(file) = rfd::AsyncFileDialog::new()
        .set_parent(&window)
        .set_title("ユーザー辞書をエクスポート")
        .set_file_name("kaeru-dictionary.tsv")
        .add_filter("TSV", &["tsv"])
        .save_file()
        .await
    else {
        return Ok(false);
    };
    let tsv = export_tsv(group, previous)?;
    write_tsv(file.path(), &tsv)
        .map_err(|e| format!("辞書を保存できません（{e}）。保存先の権限と空き容量を確認してください。"))?;
    Ok(true)
}

fn write_tsv(path: &std::path::Path, tsv: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().ok_or(std::io::ErrorKind::InvalidInput)?)?;
    tmp.write_all(tsv.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}

fn dictionary_tsv(config: &UserConfig, group: Option<&str>) -> String {
    config
        .user_dictionary
        .iter()
        .filter(|e| group.is_none_or(|g| g == e.group))
        .map(|e| format!("{}\t{}\t名詞", e.reading, e.surface))
        .collect::<Vec<_>>()
        .join("\n")
}

fn download_pack(url: &str) -> Result<Vec<UserDictEntry>, String> {
    let mut response = ureq::get(url.trim())
        .config()
        .https_only(true)
        .timeout_global(Some(std::time::Duration::from_secs(15)))
        .build()
        .call()
        .map_err(|_| {
            "辞書を取得できません。https:// の URL と接続を確認して再試行してください。"
        })?;
    let bytes = response
        .body_mut()
        .with_config()
        .limit(10 * 1024 * 1024)
        .read_to_vec()
        .map_err(|_| {
            "辞書を読み込めません。接続を確認し、10 MiB 以内の辞書で再試行してください。"
        })?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| "辞書の文字コードを UTF-8 にして再試行してください。")?;
    let entries = parse_dictionary_text(text);
    if entries.is_empty() {
        return Err(
            "辞書の項目がありません。よみと表記を含む TSV または CSV を指定してください。".into(),
        );
    }
    Ok(entries)
}

fn refresh_pack(path: &std::path::Path, cfg: &mut UserConfig, index: usize) -> Result<(), String> {
    let pack = cfg.dict_packs.get_mut(index).ok_or(CHANGED)?;
    let was_managed_tsv = pack.entry_count > 0 && pack.entries.is_empty();
    pack.entries = download_pack(&pack.url)?;
    pack.entry_count = pack.entries.len();
    pack.last_updated_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if was_managed_tsv {
        let old = path
            .with_file_name("packs")
            .join(format!("pack_{index}.tsv"));
        cfg.extra_dictionaries
            .retain(|p| std::path::Path::new(p) != old);
    }
    Ok(())
}

#[tauri::command]
fn update_dict_pack(index: usize) -> Result<AppState, String> {
    let handle = config_handle()?;
    let cfg_path = handle.path().ok_or(NO_CONFIG)?.to_path_buf();
    let mut cfg = handle.get().clone();
    refresh_pack(&cfg_path, &mut cfg, index)?;
    update_config(&cfg_path, handle.get(), &cfg)?;
    get_state()
}

#[tauri::command]
fn update_all_dict_packs() -> Result<AppState, String> {
    let handle = config_handle()?;
    let cfg_path = handle.path().ok_or(NO_CONFIG)?.to_path_buf();
    let mut cfg = handle.get().clone();
    let count = cfg.dict_packs.len();
    let mut last_err = None;
    let mut succeeded = 0usize;
    for i in 0..count {
        if !cfg.dict_packs[i].enabled {
            continue;
        }
        match refresh_pack(&cfg_path, &mut cfg, i) {
            Ok(()) => succeeded += 1,
            Err(e) => last_err = Some(e),
        }
    }
    if succeeded == 0 {
        if let Some(err) = last_err {
            return Err(err);
        }
    }
    update_config(&cfg_path, handle.get(), &cfg)?;
    get_state()
}

#[derive(Serialize)]
struct Learning {
    // JSON numbers lose precision above 2^53 in the WebView.
    version: String,
    words: Vec<WordView>,
    can_import: bool,
}

#[tauri::command]
fn load_learning() -> Result<Learning, String> {
    let (path, handle) = learning_profile()?;
    let view = handle.with_learning(learning::load_learning)?;
    Ok(Learning {
        version: view.version.to_string(),
        words: view.words,
        can_import: path.with_file_name("history.json").is_file()
            && !learning::learning_path_for(&path).exists(),
    })
}

#[tauri::command]
fn preview_import() -> Result<Option<learning::ImportPreview>, String> {
    config_handle()?.with_learning(learning::preview_import)
}

#[tauri::command]
fn import_legacy(fingerprint: String) -> Result<(), String> {
    config_handle()?.with_learning(|p| learning::import_legacy(p, &fingerprint))
}

#[tauri::command]
fn delete_word(version: String, reading: String, surface: String) -> Result<(), String> {
    config_handle()?.with_learning(|p| {
        learning::delete_word(p, version.parse().map_err(|_| CHANGED)?, &reading, &surface)
    })
}

#[tauri::command]
fn reset_learning(version: String) -> Result<(), String> {
    config_handle()?
        .with_learning(|p| learning::reset_learning(p, version.parse().map_err(|_| CHANGED)?))
}

#[derive(serde::Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum Store {
    Settings,
    Learning,
}

/// None while the store is readable or may recover, such as a locked key store.
#[tauri::command]
fn vault_damage(store: Store) -> Option<VaultDamage> {
    match store {
        Store::Settings => UserConfigHandle::load_default_or_create().damage(),
        Store::Learning => config_handle()
            .and_then(|h| h.with_learning(|p| Ok(learning::damage(p))))
            .ok()
            .flatten(),
    }
}

#[tauri::command]
fn recreate(store: Store, expected: VaultDamage) -> Result<(), String> {
    match store {
        Store::Settings => UserConfigHandle::load_default_or_create().recreate_settings(expected),
        Store::Learning => config_handle()?.with_learning(|p| learning::recreate(p, expected)),
    }
}

#[tauri::command]
fn reset_stats() -> Result<AppState, String> {
    let cfg_path = default_config_path().ok_or(NO_CONFIG)?;
    reset_stats_file(&stats_path_for(&cfg_path))?;
    get_state()
}

#[tauri::command]
async fn download_v2_model() -> Result<AppState, String> {
    tauri::async_runtime::spawn_blocking(|| {
        use ring::digest::{Context, SHA256};
        use std::io::{Read, Write};

        let dest_dir = user_v2_model_dir()
            .ok_or("モデルの保存先ディレクトリを特定できません。ホームディレクトリを確認してください。")?;
        let parent = dest_dir
            .parent()
            .ok_or("モデルの保存先ディレクトリを解決できません。")?;
        fs::create_dir_all(parent)
            .map_err(|e| format!("モデル保存先を作成できませんでした（{e}）。"))?;

        let stage = tempfile::Builder::new()
            .prefix(".kaeru-v2-dl-")
            .tempdir_in(parent)
            .map_err(|e| format!("一時ダウンロードディレクトリを作成できませんでした（{e}）。"))?;
        let archive_path = stage.path().join("kaeru-v2-20m-pack.tar.gz");

        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_secs(600)))
            .build()
            .new_agent();
        let resp = agent
            .get(V2_MODEL_PACK_URL)
            .call()
            .map_err(|e| format!("Kaeru v2 モデルのダウンロードに失敗しました（{e}）。ネットワーク接続を確認してください。"))?;

        let mut reader = resp.into_body().into_reader();
        let mut file = fs::File::create(&archive_path)
            .map_err(|e| format!("一時ファイルを作成できませんでした（{e}）。"))?;
        let mut digest = Context::new(&SHA256);
        let mut buf = [0u8; 64 * 1024];
        let mut total = 0u64;
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| format!("モデルデータの受信中にエラーが発生しました（{e}）。"))?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > MAX_V2_PACK_BYTES {
                return Err("モデルアーカイブのサイズが上限を超えました。".into());
            }
            digest.update(&buf[..n]);
            file.write_all(&buf[..n])
                .map_err(|e| format!("一時ファイルへの書込みに失敗しました（{e}）。"))?;
        }
        file.sync_all()
            .map_err(|e| format!("一時ファイルの同期に失敗しました（{e}）。"))?;
        drop(file);

        let actual_sha = hex::encode(digest.finish().as_ref());
        if actual_sha != V2_MODEL_PACK_SHA256 {
            return Err(format!(
                "モデルアーカイブの SHA-256 検証に失敗しました（expected {V2_MODEL_PACK_SHA256}, actual {actual_sha}）。"
            ));
        }

        extract_verified_v2_pack(&archive_path, &dest_dir)?;
        let _ = restart_ibus_engine();
        get_state()
    })
    .await
    .map_err(|e| format!("モデル導入タスクが中断されました（{e}）。"))?
}

#[tauri::command]
fn restart_ibus_engine() -> bool {
    #[cfg(target_os = "linux")]
    {
        let active_engine = std::process::Command::new("ibus")
            .arg("engine")
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let _ = std::process::Command::new("pkill")
            .args(["-f", "kaeru-ime ibus"])
            .status();
        // Immediately re-attach the engine in ibus-daemon so Ubuntu's top-right IME switcher
        // does not need to be toggled manually after changing engine-level settings!
        if active_engine.starts_with("kaeru") {
            std::thread::sleep(std::time::Duration::from_millis(180));
            let _ = std::process::Command::new("ibus")
                .args(["engine", &active_engine])
                .status();
        }
        true
    }
    #[cfg(target_os = "macos")]
    {
        // KaeruBridge.swift automatically relaunches kaeru-macos-engine.sh on next input.
        let _ = std::process::Command::new("pkill")
            .args(["-f", "kaeru-ime ibus-stdio"])
            .status();
        true
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let script = PathBuf::from(r"C:\ProgramData\KaeruIME\start-kaeru-server.ps1");
        if script.is_file() {
            let _ = std::process::Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-WindowStyle",
                    "Hidden",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-File",
                    &script.to_string_lossy(),
                    "-Restart",
                ])
                .creation_flags(CREATE_NO_WINDOW)
                .spawn();
            return true;
        }
        false
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        false
    }
}

#[cfg(any(windows, target_os = "macos", all(test, target_os = "linux")))]
fn live_conversion_exit(args: &[std::ffi::OsString]) -> Option<i32> {
    let target = match args {
        [] => return None,
        // The updater has already set the completion message for this launch.
        [mode, version]
            if (mode == "--kaeru-native-updated" || mode == "--kaeru-native-restored")
                && version == kaeru_ime::VERSION =>
        {
            return None;
        }
        // Finder may supply a process serial number on a normal app launch.
        #[cfg(target_os = "macos")]
        [arg] if arg.to_string_lossy().starts_with("-psn_") => return None,
        [arg] if arg == "--live-conversion-read" => None,
        [arg] if arg == "--live-conversion-on" => Some(true),
        [arg] if arg == "--live-conversion-off" => Some(false),
        _ => return Some(1),
    };
    let Ok(handle) = config_handle() else {
        return Some(1);
    };
    let Some(path) = handle.path() else {
        return Some(1);
    };
    let current = handle.get();
    if let Some(enabled) = target {
        // The menu requested the opposite of what it displayed. Reject a stale click.
        if current.live_conversion_enabled == enabled {
            return Some(1);
        }
        let mut next = current.clone();
        next.live_conversion_enabled = enabled;
        if update_config(path, current, &next).is_err() {
            return Some(1);
        }
    }
    let enabled = target.unwrap_or(current.live_conversion_enabled);
    Some(if enabled { 11 } else { 10 })
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    if let Err(error) = updates::startup() {
        eprintln!("{error}");
        std::process::exit(1);
    }
    #[cfg(any(windows, target_os = "macos"))]
    if let Some(code) = live_conversion_exit(&std::env::args_os().skip(1).collect::<Vec<_>>()) {
        std::process::exit(code);
    }
    let builder = tauri::Builder::default();
    let builder = builder.on_page_load(|_, payload| {
        use std::sync::atomic::{AtomicBool, Ordering};
        static LOADED: AtomicBool = AtomicBool::new(false);
        if payload.event() == tauri::webview::PageLoadEvent::Started
            && LOADED.swap(true, Ordering::SeqCst)
        {
            updates::discard_update_offer();
        }
    });
    builder
        .invoke_handler(tauri::generate_handler![
            get_state,
            updates::check_for_updates,
            updates::open_releases,
            updates::update_status,
            updates::start_update,
            updates::update_ready,
            updates::discard_update_offer,
            save_config,
            get_suggestions,
            approve_suggestion,
            dismiss_suggestion,
            import_tsv,
            export_tsv,
            save_tsv,
            update_dict_pack,
            update_all_dict_packs,
            load_learning,
            preview_import,
            import_legacy,
            delete_word,
            reset_learning,
            vault_damage,
            recreate,
            reset_stats,
            download_v2_model,
            restart_ibus_engine,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Kaeru IME Settings");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn extract_verified_v2_pack_accepts_flat_allowlist_and_rejects_traversal_and_missing() {
        let tmp = tempfile::tempdir().unwrap();

        let make_tar_gz = |entries: &[(&str, &[u8])]| -> PathBuf {
            let path = tmp.path().join(format!("pack-{}.tar.gz", entries.len()));
            let f = fs::File::create(&path).unwrap();
            let gz = flate2::write::GzEncoder::new(f, flate2::Compression::fast());
            let mut builder = tar::Builder::new(gz);
            for (name, data) in entries {
                let mut hdr = tar::Header::new_gnu();
                hdr.set_size(data.len() as u64);
                hdr.set_mode(0o644);
                hdr.set_cksum();
                builder.append_data(&mut hdr, *name, *data).unwrap();
            }
            builder.into_inner().unwrap().finish().unwrap();
            path
        };

        // Valid 5-file pack succeeds and populates destination cleanly.
        let valid_archive = make_tar_gz(&[
            ("explorer.k3", b"e"),
            ("charlm.kclm", b"c"),
            ("words.klex", b"w"),
            ("bilingual_spare.klex", b"b"),
            ("reserve.klex", b"r"),
        ]);
        let dst = tmp.path().join("models/kaeru-v2-20m");
        assert!(!is_complete_v2_model_dir(&dst));
        extract_verified_v2_pack(&valid_archive, &dst).unwrap();
        assert!(is_complete_v2_model_dir(&dst));

        // Missing file fails closed without creating partial destination.
        let incomplete = make_tar_gz(&[("explorer.k3", b"e"), ("charlm.kclm", b"c")]);
        let dst_incomplete = tmp.path().join("models/incomplete");
        assert!(extract_verified_v2_pack(&incomplete, &dst_incomplete).is_err());
        assert!(!is_complete_v2_model_dir(&dst_incomplete));

        // Unexpected file / subdirectory fails closed.
        let unexpected = make_tar_gz(&[
            ("explorer.k3", b"e"),
            ("charlm.kclm", b"c"),
            ("words.klex", b"w"),
            ("bilingual_spare.klex", b"b"),
            ("reserve.klex", b"r"),
            ("libllama.so", b"bad"),
        ]);
        let dst_bad = tmp.path().join("models/bad");
        assert!(extract_verified_v2_pack(&unexpected, &dst_bad).is_err());
        assert!(!dst_bad.exists());
    }

    #[test]
    fn native_relaunch_opens_settings_after_update_and_restore() {
        for mode in ["--kaeru-native-updated", "--kaeru-native-restored"] {
            let args = [mode.into(), kaeru_ime::VERSION.into()];
            assert_eq!(live_conversion_exit(&args), None, "{mode} must reach the Settings window");
            assert_eq!(live_conversion_exit(&args[..1]), Some(1));
            assert_eq!(live_conversion_exit(&[mode.into(), "wrong".into()]), Some(1));
        }
    }

    #[test]
    fn missing_update_preference_defaults_on_independently_of_dictionary_updates() {
        for json in ["{}", r#"{"auto_update_dicts":true}"#] {
            let config: UserConfig = serde_json::from_str(json).unwrap();
            assert!(
                config.check_for_updates,
                "Expected update checks for {json}"
            );
        }
    }

    #[test]
    fn custom_protocol_embeds_frontend_assets() {
        // Ensure release/default builds embed dist/ rather than trying to connect to localhost:1420.
        const {
            assert!(
                cfg!(feature = "custom-protocol"),
                "custom-protocol feature must be enabled by default so the desktop app works standalone"
            );
            assert!(
                !cfg!(dev),
                "cfg(dev) must be false when custom-protocol is enabled"
            );
        }
        let ctx: tauri::Context<tauri::Wry> = tauri::generate_context!();
        let index = ctx
            .assets()
            .get(&"index.html".into())
            .expect("dist/index.html must be embedded in kaeru-settings binary");
        let html = std::str::from_utf8(index.as_ref()).unwrap();
        assert!(html.contains("Kaeru IME"), "embedded index.html mismatch");
        for path in [
            "icon.png",
            "pond.webp",
            "icons/keyboard.png",
            "icons/keyboard-active.png",
            "icons/book.png",
            "icons/letter-case.png",
            "icons/clock.png",
            "icons/adjustments-horizontal.png",
        ] {
            assert!(ctx.assets().get(&path.into()).is_some(), "missing {path}");
        }
    }

    #[test]
    fn importing_preserves_group_and_order_across_duplicates() {
        for bad in ["未分類", " 仕事", "人名 ", "例\n語", &"あ".repeat(25)] {
            assert!(
                validate_group(bad).is_err(),
                "Rejected name accepted: {bad:?}"
            );
        }
        let mut cfg = UserConfig::default();
        assert_eq!(add_entries(&mut cfg, "はし,橋", ""), 1);
        assert_eq!(
            add_entries(&mut cfg, "はし,橋\nはし,箸\nはし,端\nはし,箸", "仕事"),
            2
        );
        assert_eq!(
            dictionary_tsv(&cfg, None),
            "はし\t端\t名詞\nはし\t箸\t名詞\nはし\t橋\t名詞"
        );
        assert_eq!(cfg.user_dictionary[0].group, "仕事");
        assert_eq!(cfg.user_dictionary[2].group, "");
        assert_eq!(dictionary_tsv(&cfg, Some("")), "はし\t橋\t名詞");
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("test.tsv");
        write_tsv(&file, &dictionary_tsv(&cfg, Some("仕事"))).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "はし\t端\t名詞\nはし\t箸\t名詞");
    }

    #[test]
    fn private_denies_learning_commands_and_keeps_personal_data_out_of_app_state() {
        let _guard = ENV_LOCK.lock().unwrap();
        let dir =
            std::env::temp_dir().join(format!("kaeru_settings_private_{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let cfg_file = dir.join("config.json");
        fs::write(&cfg_file, r#"{"private_enabled":true}"#).unwrap();
        std::env::set_var("KAERU_IME_CONFIG", &cfg_file);
        let initial = get_state().unwrap();
        assert_eq!(initial.config.active_model, "kaeru_v2_20m");
        assert!(initial
            .installed_assets
            .iter()
            .all(|asset| !asset.name.contains("モデル")));
        assert!(!initial.config.style_profiles.is_empty());
        let state = serde_json::to_value(&initial).unwrap();
        for field in ["words", "history_entries", "suggestions"] {
            assert!(
                state.get(field).is_none(),
                "get_state must omit {field} outside its management tab"
            );
        }
        assert!(load_learning().is_err());
        assert!(preview_import().is_err());
        assert!(import_legacy("unapproved".into()).is_err());
        assert!(get_suggestions().is_err());
        assert!(delete_word("0".into(), "かえる".into(), "蛙".into()).is_err());
        assert!(reset_learning("0".into()).is_err());
        assert!(
            !dir.join("vault").exists(),
            "Private must not open the learning store"
        );

        let mut cfg = initial.config;
        cfg.active_style_preset = "tech".into();
        cfg.theme = "dark".into();
        cfg.live_conversion_enabled = true;
        cfg.show_candidates_on_second_space = false;
        cfg.zero_query_prediction_enabled = false;
        cfg.user_dictionary.push(UserDictEntry {
            group: String::new(),
            reading: "ゆう".into(),
            surface: "悠佑".into(),
        });
        assert_eq!(
            add_entries(
                &mut cfg,
                "せいりゅう\t聖竜\t名詞\nゆう\t悠佑\t名詞\n",
                "仕事"
            ),
            1
        );
        assert_eq!(
            add_entries(&mut cfg, "よみ,表記\nかえる,Kaeru IME\n", ""),
            1
        );
        let roundtrip: UserConfig =
            serde_json::from_slice(&serde_json::to_vec(&cfg).unwrap()).unwrap();
        assert_eq!(roundtrip, cfg);
        assert!(!roundtrip.active_profile_rules().is_empty());
        let exported = dictionary_tsv(&roundtrip, None);
        assert!(exported.contains("せいりゅう\t聖竜"));
        assert!(exported.contains("ゆう\t悠佑"));
        assert!(exported.contains("かえる\tKaeru IME"));

        // Stats + reset_stats command
        let st_path = stats_path_for(&cfg_file);
        kaeru_ime::stats::save_stats(
            &st_path,
            &LocalStats {
                version: 1,
                conversions: 5,
                commits: 4,
                ai_reranks: 3,
                total_response_us: 150_000,
                response_samples: 3,
                ai_total_us: 150_000,
                ai_samples: 3,
                last_updated_unix: 1_700_000_000,
            },
        )
        .unwrap();
        let with_stats = get_state().unwrap();
        assert_eq!(with_stats.stats.conversions, 5);
        assert!((with_stats.avg_response_ms - 50.0).abs() < 1e-6);
        let reset = reset_stats().unwrap();
        assert_eq!(reset.stats.conversions, 0);
        assert_eq!(reset.stats.commits, 0);

        std::env::remove_var("KAERU_IME_CONFIG");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reject_plain_http_and_keep_pack_contents_out_of_webview() {
        let error = download_pack("http://127.0.0.1/private-query").unwrap_err();
        assert!(error.contains("https://"));
        assert!(!error.contains("private-query"));
        let mut config = UserConfig::default();
        config.dict_packs.push(kaeru_ime::config::DictPackSource {
            entries: vec![UserDictEntry {
                group: String::new(),
                reading: "かえる".into(),
                surface: "蛙".into(),
            }],
            ..Default::default()
        });
        assert!(visible_config(&config).dict_packs[0].entries.is_empty());
        assert_eq!(config.dict_packs[0].entries.len(), 1);
        let source = &mut config.dict_packs[0];
        source.entries.clear();
        source.enabled = true;
        source.entry_count = 1;
        config.extra_dictionaries = vec!["packs/pack_0.tsv".into(), "packs/user.tsv".into()];
        let mut disabled = config.clone();
        disabled.dict_packs[0].enabled = false;
        sync_existing_packs(std::path::Path::new("config.json"), &config, &mut disabled);
        assert_eq!(disabled.extra_dictionaries, ["packs/user.tsv"]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn settings_commands_roundtrip_config_suggestions_and_tsv() {
        use std::os::unix::fs::DirBuilderExt;
        use std::process::Command;
        let _guard = ENV_LOCK.lock().unwrap();
        if std::env::var("KAERU_TEST_PID").ok().as_deref() != Some(&std::process::id().to_string())
        {
            let dir =
                std::env::temp_dir().join(format!("kaeru_settings_keyring_{}", std::process::id()));
            fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
            let status = Command::new("dbus-run-session")
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", &dir)
                .env("XDG_RUNTIME_DIR", &dir)
                .env("KAERU_IME_CONFIG", dir.join("config.json"))
                .arg("--").args(["sh", "-ec", r#"
                    export KAERU_TEST_PID=$$ KAERU_TEST_KEYRING=missing
                    if command -v gnome-keyring-daemon >/dev/null; then
                        printf 'synthetic' | gnome-keyring-daemon --unlock --components=secrets >/dev/null
                        export KAERU_TEST_KEYRING=ready
                    fi
                    exec "$1" --exact tests::settings_commands_roundtrip_config_suggestions_and_tsv
                "#, "sh"]).arg(std::env::current_exe().unwrap())
                .status().expect("Start a disposable Secret Service with dbus-run-session for settings tests");
            fs::remove_dir_all(dir).unwrap();
            assert!(status.success(), "Isolated settings test exited with {status}. Check dbus-run-session and gnome-keyring-daemon.");
            return;
        }
        let cfg_file = default_config_path().unwrap();
        let read = ["--live-conversion-read".into()];
        let on = ["--live-conversion-on".into()];
        let off = ["--live-conversion-off".into()];
        assert_eq!(
            live_conversion_exit(&[]),
            None,
            "plain launch opens Settings"
        );
        assert_eq!(live_conversion_exit(&read), Some(10), "default is off");
        assert_eq!(live_conversion_exit(&["--unknown".into()]), Some(1));
        assert_eq!(
            live_conversion_exit(&["--live-conversion-on".into(), "other.json".into()]),
            Some(1),
            "reject extra arguments before accessing settings"
        );
        assert!(
            !cfg_file.exists(),
            "reading defaults must not save settings"
        );
        let initial = get_state().unwrap();
        assert_eq!(
            initial.version,
            kaeru_ime::VERSION,
            "show the running IME version"
        );
        let mut cfg = initial.config.clone();
        assert!(
            cfg.check_for_updates,
            "A new profile should check on launch"
        );
        cfg.check_for_updates = false;
        cfg.live_conversion_enabled = true;
        cfg.show_candidates_on_second_space = false;
        cfg.zero_query_prediction_enabled = false;
        cfg.active_style_preset = "tech".into();
        cfg.theme = "dark".into();
        let result = save_config(cfg.clone(), initial.config.clone());
        if std::env::var("KAERU_TEST_KEYRING").unwrap() == "missing" {
            assert!(
                result.is_err(),
                "Missing Secret Service must prevent saving settings"
            );
            assert_eq!(live_conversion_exit(&on), Some(1));
            assert!(!cfg_file.exists(), "Must not fall back to plaintext");
            return;
        }
        let saved = result.unwrap();
        assert!(saved.encrypted_settings);
        assert!(
            !get_state().unwrap().config.check_for_updates,
            "Keep the saved opt-out on reload"
        );
        assert!(!saved.plaintext.iter().any(|p| p == "config.json"));
        let bootstrap = fs::read(&cfg_file).unwrap();
        fs::write(&cfg_file, b"{}").unwrap();
        assert!(get_state()
            .unwrap()
            .plaintext
            .iter()
            .any(|p| p == "config.json"));
        fs::write(&cfg_file, bootstrap).unwrap();
        assert_eq!(saved.config, cfg.sanitized());
        assert!(!saved.preset_rules.is_empty());
        assert!(save_config(initial.config.clone(), initial.config).is_err());

        let old = cfg_file.with_file_name("history.json");
        fs::write(&old, r#"{"version":2,"entries":[{"reading":"かえる","surface":"蛙","count":2},{"reading":"えき","surface":"駅","count":3}],"bigrams":[{"prev_surface":"蛙","reading":"えき","surface":"駅","count":2,"last_used_unix":1}]}"#).unwrap();
        assert!(load_learning().unwrap().can_import);
        let (kept, excluded, links, fingerprint) = preview_import().unwrap().unwrap();
        assert_eq!((kept, excluded, links), (2, 0, 1));
        assert!(import_legacy("stale".into()).is_err());
        import_legacy(fingerprint).unwrap();
        assert!(old.is_file());
        let view = load_learning().unwrap();
        assert_eq!(view.words.len(), 2);
        assert_eq!(view.words[1].next[0].count, 2);
        let suggestions = get_suggestions().unwrap();
        assert_eq!(suggestions.len(), 1);
        let original = UserDictEntry {
            group: String::new(),
            reading: suggestions[0].reading.clone(),
            surface: suggestions[0].surface.clone(),
        };
        let approved = approve_suggestion(
            original,
            "ゆう".into(),
            "悠佑".into(),
            "人名".into(),
            get_state().unwrap().config,
        )
        .unwrap();
        assert!(get_suggestions().unwrap().is_empty());
        assert!(approved
            .config
            .user_dictionary
            .iter()
            .any(|e| e.reading == "ゆう" && e.surface == "悠佑" && e.group == "人名"));
        assert_eq!(
            import_tsv(
                "せいりゅう\t聖竜\t名詞\nゆう\t悠佑\t名詞\n".into(),
                "仕事".into(),
                approved.config.clone(),
            )
            .unwrap(),
            1
        );
        assert!(import_tsv("てすと,試験".into(), "".into(), approved.config).is_err());
        let mut current = get_state().unwrap().config;
        assert_eq!(current.user_dictionary[0].group, "仕事");
        assert_eq!(current.user_dictionary[1].group, "人名");
        let stale = current.clone();
        current.user_dictionary[0].group = "固有名詞".into();
        save_config(current.clone(), stale.clone()).unwrap();
        assert!(save_config(stale.clone(), stale).is_err());
        assert_eq!(
            import_tsv("よみ,表記\nかえる,Kaeru IME\n".into(), "".into(), current).unwrap(),
            1
        );
        let exported = export_tsv(None, get_state().unwrap().config).unwrap();
        assert!(exported.contains("せいりゅう\t聖竜"));
        assert!(exported.contains("ゆう\t悠佑"));
        assert!(exported.contains("かえる\tKaeru IME"));
        assert!(reset_learning(view.version).is_err());
        delete_word(load_learning().unwrap().version, "えき".into(), "駅".into()).unwrap();
        let view = load_learning().unwrap();
        assert_eq!(view.words.len(), 1);
        assert_eq!(view.words[0].surface, "蛙");
        assert!(view.words[0].next.is_empty());
        reset_learning(view.version).unwrap();
        let empty = load_learning().unwrap();
        assert!(empty.words.is_empty());
        assert!(!empty.can_import);
        assert_eq!(export_tsv(None, get_state().unwrap().config).unwrap(), exported);

        let mut reader = config_handle().unwrap();
        let previous = get_state().unwrap().config;
        assert_eq!(live_conversion_exit(&read), Some(11), "Settings saved on");
        assert_eq!(live_conversion_exit(&off), Some(10));
        assert!(reader.reload_if_changed(), "reload without a restart");
        let mut expected = previous.clone();
        expected.live_conversion_enabled = false;
        assert_eq!(reader.get(), &expected, "change only live conversion");
        assert_eq!(get_state().unwrap().config, expected);
        assert_eq!(live_conversion_exit(&off), Some(1), "reject a stale click");
        assert!(save_config(previous.clone(), previous.clone()).is_err());
        assert_eq!(live_conversion_exit(&read), Some(10));
        assert_eq!(live_conversion_exit(&on), Some(11));
        assert_eq!(get_state().unwrap().config, previous);

        fs::write(&cfg_file, b"invalid bootstrap").unwrap();
        assert_eq!(live_conversion_exit(&off), Some(1), "save failed");
        assert_eq!(live_conversion_exit(&read), Some(11), "keep saved value");
        fs::write(cfg_file.with_file_name("vault/settings"), b"corrupt").unwrap();
        assert_eq!(live_conversion_exit(&read), Some(1), "unreadable vault");
        assert_eq!(live_conversion_exit(&on), Some(1), "never write defaults");
    }
}
