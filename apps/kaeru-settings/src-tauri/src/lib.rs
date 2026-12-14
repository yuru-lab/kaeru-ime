use kaeru_ime::config::{
    default_config_path, load_pruned_suggestions, parse_dictionary_text, suggestions_path_for,
    write_config, CompoundSuggestion, StyleRule, UserConfig, UserConfigHandle, UserDictEntry,
};
use kaeru_ime::history::{
    clear_history_file, delete_history_entry_file, history_path_for, load_history_entries,
    prune_history_file, HistoryEntry,
};
use kaeru_ime::stats::{load_stats, reset_stats_file, stats_path_for, LocalStats};
use serde::Serialize;
use std::fs;
use std::path::PathBuf;

#[derive(Serialize)]
struct InstalledAssetInfo {
    name: String,
    license: String,
    installed: bool,
    detail: String,
}

#[derive(Serialize)]
struct AppState {
    config_path: String,
    config: UserConfig,
    suggestions: Vec<CompoundSuggestion>,
    preset_rules: Vec<StyleRule>,
    history_count: usize,
    history_entries: Vec<HistoryEntry>,
    stats: LocalStats,
    avg_response_ms: f64,
    avg_ai_ms: f64,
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

fn discover_installed_assets() -> Vec<InstalledAssetInfo> {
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

    let lex_dirs: Vec<PathBuf> = roots
        .iter()
        .flat_map(|r| [r.join("lexicon"), r.join(".experiments/v2-assets/lexicon")])
        .collect();
    let data_dirs: Vec<PathBuf> = roots.iter().map(|r| r.join("data")).collect();
    let model_dirs: Vec<PathBuf> = roots
        .iter()
        .flat_map(|r| {
            [
                r.join("models"),
                r.join(".experiments/v2-assets/models/zenz-v3.2-small-gguf"),
            ]
        })
        .collect();

    let mut out = Vec::new();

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

    // 2. Micro-GraphRAG knowledge graph
    if let Some(gp) = find_first_existing(&lex_dirs, "knowledge.kgraph") {
        let sz = gp.metadata().map(|m| m.len()).unwrap_or(0);
        out.push(InstalledAssetInfo {
            name: "文脈知識グラフ (Micro-GraphRAG)".into(),
            license: "ODC-By 1.0".into(),
            installed: true,
            detail: format!("導入済み ({})", format_bytes(sz)),
        });
    }

    // 3. English lexicon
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

    // 6. Neural conversion models (Kaeru Large / Medium / Small, fallback to zenz-v3.2-small)
    let official_tiers: &[(&str, &[&str])] = &[
        (
            "Kaeru Large ★★★ (98M)",
            &[
                "kaeru-large-Q5_K_M.gguf",
                "kaeru-large-Q4_K_M.gguf",
                "kaeru-large-Q8_0.gguf",
            ],
        ),
        (
            "Kaeru Medium ★★☆ (56M)",
            &[
                "kaeru-medium-Q5_K_M.gguf",
                "kaeru-medium-Q4_K_M.gguf",
                "kaeru-medium-Q8_0.gguf",
            ],
        ),
        (
            "Kaeru Small ★☆☆ (34M)",
            &[
                "kaeru-small-Q4_K_M.gguf",
                "kaeru-small-Q5_K_M.gguf",
                "kaeru-small-Q8_0.gguf",
            ],
        ),
    ];
    let mut found_official = false;
    for (display_name, candidates) in official_tiers {
        if let Some(mp) = candidates.iter().find_map(|f| find_first_existing(&model_dirs, f)) {
            found_official = true;
            let sz = mp.metadata().map(|m| m.len()).unwrap_or(0);
            let fname = mp.file_name().and_then(|s| s.to_str()).unwrap_or("");
            out.push(InstalledAssetInfo {
                name: format!("AI モデル: {display_name}"),
                license: "Kaeru Custom (CC-BY-SA 4.0)".into(),
                installed: true,
                detail: format!("導入済み ({fname}, {})", format_bytes(sz)),
            });
        }
    }
    if !found_official {
        if let Some(mp) = find_first_existing(&model_dirs, "ggml-model-Q5_K_M.gguf")
            .or_else(|| find_first_existing(&model_dirs, "zenz-v3.2-small-Q5_K_M.gguf"))
        {
            let sz = mp.metadata().map(|m| m.len()).unwrap_or(0);
            out.push(InstalledAssetInfo {
                name: "AI 変換モデル (zenz-v3.2-small)".into(),
                license: "CC-BY-SA 4.0 (Keita Miwa)".into(),
                installed: true,
                detail: format!("導入済み ({})", format_bytes(sz)),
            });
        } else {
            out.push(InstalledAssetInfo {
                name: "AI モデル: Kaeru Large ★★★ (98M)".into(),
                license: "Kaeru Custom (CC-BY-SA 4.0)".into(),
                installed: false,
                detail: "未導入 (scripts/release/download-model を実行)".into(),
            });
        }
    }

    out
}

fn load_suggestions() -> Vec<CompoundSuggestion> {
    let Some(cfg_path) = default_config_path() else {
        return Vec::new();
    };
    let handle = UserConfigHandle::load_default_or_create();
    load_pruned_suggestions(&cfg_path, handle.get())
}

fn save_suggestions(items: &[CompoundSuggestion]) -> Result<(), String> {
    let Some(cfg_path) = default_config_path() else {
        return Err("config path unavailable".into());
    };
    let path = suggestions_path_for(&cfg_path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let body = serde_json::to_string_pretty(items).map_err(|e| e.to_string())?;
    fs::write(path, format!("{body}\n")).map_err(|e| e.to_string())
}

fn build_state() -> AppState {
    let handle = UserConfigHandle::load_default_or_create();
    let cfg = handle.get().clone();
    let preset_rules = cfg.active_profile_rules();
    let suggestions = handle
        .path()
        .map(|p| load_pruned_suggestions(p, &cfg))
        .unwrap_or_default();
    let history_entries = handle
        .path()
        .map(|p| load_history_entries(&history_path_for(p)))
        .unwrap_or_default();
    let history_count = history_entries.len();
    let stats = handle
        .path()
        .map(|p| load_stats(&stats_path_for(p)))
        .unwrap_or_default();
    let avg_response_ms = stats.avg_response_ms();
    let avg_ai_ms = stats.avg_ai_ms();
    AppState {
        config_path: handle
            .path()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "<in-memory>".into()),
        config: cfg,
        suggestions,
        preset_rules,
        history_count,
        history_entries,
        stats,
        avg_response_ms,
        avg_ai_ms,
        installed_assets: discover_installed_assets(),
    }
}

#[tauri::command]
fn get_state() -> AppState {
    build_state()
}

fn sync_pack_paths(cfg_path: &std::path::Path, cfg: &mut UserConfig) {
    let packs_dir = cfg_path
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .join("packs");
    let packs_prefix = packs_dir.display().to_string();
    cfg.extra_dictionaries
        .retain(|p| !p.starts_with(&packs_prefix));
    for (idx, pack) in cfg.dict_packs.iter().enumerate() {
        if pack.enabled {
            let file = packs_dir.join(format!("pack_{idx}.tsv"));
            if file.is_file() {
                cfg.extra_dictionaries.push(file.display().to_string());
            }
        }
    }
}

#[tauri::command]
fn save_config(mut config: UserConfig) -> Result<AppState, String> {
    let path = default_config_path().ok_or("config path unavailable")?;
    sync_pack_paths(&path, &mut config);
    let sanitized = config.sanitized();
    write_config(&path, &sanitized)?;
    let _ = prune_history_file(&history_path_for(&path), sanitized.history_limit);
    Ok(build_state())
}

#[tauri::command]
fn approve_suggestion(index: usize, reading: String, surface: String) -> Result<AppState, String> {
    let r = reading.trim().to_string();
    let s = surface.trim().to_string();
    if r.is_empty() || s.is_empty() {
        return Err("reading and surface must be non-empty".into());
    }
    let handle = UserConfigHandle::load_default_or_create();
    let mut cfg = handle.get().clone();
    if !cfg
        .user_dictionary
        .iter()
        .any(|e| e.reading == r && e.surface == s)
    {
        cfg.user_dictionary.insert(
            0,
            UserDictEntry {
                reading: r,
                surface: s,
            },
        );
    }
    if let Some(path) = handle.path() {
        write_config(path, &cfg.sanitized())?;
    }
    let mut sugs = load_suggestions();
    if index < sugs.len() {
        sugs.remove(index);
        save_suggestions(&sugs)?;
    }
    Ok(build_state())
}

#[tauri::command]
fn dismiss_suggestion(index: usize) -> Result<AppState, String> {
    let mut sugs = load_suggestions();
    if index < sugs.len() {
        sugs.remove(index);
        save_suggestions(&sugs)?;
    }
    Ok(build_state())
}

#[tauri::command]
fn import_tsv(tsv: String) -> Result<usize, String> {
    let handle = UserConfigHandle::load_default_or_create();
    let mut cfg = handle.get().clone();
    let mut added = 0usize;
    for entry in parse_dictionary_text(&tsv) {
        if !cfg
            .user_dictionary
            .iter()
            .any(|e| e.reading == entry.reading && e.surface == entry.surface)
        {
            cfg.user_dictionary.insert(0, entry);
            added += 1;
        }
    }
    if let Some(path) = handle.path() {
        write_config(path, &cfg.sanitized())?;
    }
    Ok(added)
}

#[tauri::command]
fn export_tsv() -> String {
    let handle = UserConfigHandle::load_default_or_create();
    handle
        .get()
        .user_dictionary
        .iter()
        .map(|e| format!("{}\t{}\t名詞", e.reading, e.surface))
        .collect::<Vec<_>>()
        .join("\n")
}

fn fetch_and_save_pack(
    cfg_path: &std::path::Path,
    cfg: &mut UserConfig,
    index: usize,
) -> Result<(), String> {
    let pack = cfg
        .dict_packs
        .get_mut(index)
        .ok_or("invalid dictionary pack index")?;
    let url = pack.url.trim().to_string();
    if !url.starts_with("https://") {
        return Err("セキュリティのため https:// の URL のみ取得できます".into());
    }
    let output = std::process::Command::new("curl")
        .args(["-fsSL", "--max-time", "15", &url])
        .output()
        .map_err(|e| format!("辞書のダウンロードに失敗しました: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "辞書の取得に失敗しました (HTTP/curl status: {})",
            output.status
        ));
    }
    let text = String::from_utf8(output.stdout)
        .map_err(|_| "取得した辞書ファイルが UTF-8 ではありません".to_string())?;
    let entries = parse_dictionary_text(&text);
    if entries.is_empty() {
        return Err("有効な TSV / CSV 辞書エントリが見つかりませんでした".into());
    }
    let packs_dir = cfg_path
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .join("packs");
    fs::create_dir_all(&packs_dir).map_err(|e| e.to_string())?;
    let normalized = entries
        .iter()
        .map(|e| format!("{}\t{}", e.reading, e.surface))
        .collect::<Vec<_>>()
        .join("\n");
    let out_file = packs_dir.join(format!("pack_{index}.tsv"));
    fs::write(&out_file, format!("{normalized}\n")).map_err(|e| e.to_string())?;
    pack.entry_count = entries.len();
    pack.last_updated_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    Ok(())
}

#[tauri::command]
fn update_dict_pack(index: usize) -> Result<AppState, String> {
    let handle = UserConfigHandle::load_default_or_create();
    let cfg_path = handle
        .path()
        .ok_or("config path unavailable")?
        .to_path_buf();
    let mut cfg = handle.get().clone();
    fetch_and_save_pack(&cfg_path, &mut cfg, index)?;
    sync_pack_paths(&cfg_path, &mut cfg);
    write_config(&cfg_path, &cfg.sanitized())?;
    Ok(build_state())
}

#[tauri::command]
fn update_all_dict_packs() -> Result<AppState, String> {
    let handle = UserConfigHandle::load_default_or_create();
    let cfg_path = handle
        .path()
        .ok_or("config path unavailable")?
        .to_path_buf();
    let mut cfg = handle.get().clone();
    let count = cfg.dict_packs.len();
    let mut last_err = None;
    let mut succeeded = 0usize;
    for i in 0..count {
        if !cfg.dict_packs[i].enabled {
            continue;
        }
        match fetch_and_save_pack(&cfg_path, &mut cfg, i) {
            Ok(()) => succeeded += 1,
            Err(e) => last_err = Some(e),
        }
    }
    sync_pack_paths(&cfg_path, &mut cfg);
    write_config(&cfg_path, &cfg.sanitized())?;
    if succeeded == 0 {
        if let Some(err) = last_err {
            return Err(err);
        }
    }
    Ok(build_state())
}

#[tauri::command]
fn delete_history_entry(reading: String, surface: String) -> Result<AppState, String> {
    let cfg_path = default_config_path().ok_or("config path unavailable")?;
    delete_history_entry_file(&history_path_for(&cfg_path), &reading, &surface)?;
    Ok(build_state())
}

#[tauri::command]
fn clear_history() -> Result<AppState, String> {
    let cfg_path = default_config_path().ok_or("config path unavailable")?;
    clear_history_file(&history_path_for(&cfg_path))?;
    Ok(build_state())
}

#[tauri::command]
fn reset_stats() -> Result<AppState, String> {
    let cfg_path = default_config_path().ok_or("config path unavailable")?;
    reset_stats_file(&stats_path_for(&cfg_path))?;
    Ok(build_state())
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
                ])
                .creation_flags(CREATE_NO_WINDOW)
                .spawn();
            return true;
        }
        false
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        false
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            get_state,
            save_config,
            approve_suggestion,
            dismiss_suggestion,
            import_tsv,
            export_tsv,
            update_dict_pack,
            update_all_dict_packs,
            delete_history_entry,
            clear_history,
            reset_stats,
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
    }

    #[test]
    fn settings_commands_roundtrip_config_suggestions_and_tsv() {
        let _guard = ENV_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("kaeru_settings_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let cfg_file = dir.join("config.json");
        std::env::set_var("KAERU_IME_CONFIG", &cfg_file);

        let initial = get_state();
        assert_eq!(initial.config.active_model, "kaeru_large");
        assert!(!initial.config.style_profiles.is_empty());

        // Save updated config
        let mut cfg = initial.config;
        cfg.active_style_preset = "tech".into();
        cfg.theme = "dark".into();
        let saved = save_config(cfg).unwrap();
        assert_eq!(saved.config.active_style_preset, "tech");
        assert_eq!(saved.config.theme, "dark");
        assert!(!saved.preset_rules.is_empty());

        // Compound suggestion -> inline-edited approve -> user_dictionary
        kaeru_ime::config::record_compound_suggestion(&cfg_file, "ゆうゆう", "悠佑", false);
        let with_sug = get_state();
        assert_eq!(with_sug.suggestions.len(), 1);
        let approved = approve_suggestion(0, "ゆう".into(), "悠佑".into()).unwrap();
        assert!(approved.suggestions.is_empty());
        assert!(approved
            .config
            .user_dictionary
            .iter()
            .any(|e| e.reading == "ゆう" && e.surface == "悠佑"));

        // Import & Export TSV + CSV
        let added = import_tsv("せいりゅう\t聖竜\t名詞\nゆう\t悠佑\t名詞\n".into()).unwrap();
        assert_eq!(added, 1); // duplicate ゆう->悠佑 skipped
        let added_csv = import_tsv("よみ,表記\nかえる,Kaeru IME\n".into()).unwrap();
        assert_eq!(added_csv, 1);
        let exported = export_tsv();
        assert!(exported.contains("せいりゅう\t聖竜"));
        assert!(exported.contains("ゆう\t悠佑"));
        assert!(exported.contains("かえる\tKaeru IME"));

        // History entries + delete_history_entry + clear_history commands
        let hist_path = history_path_for(&cfg_file);
        kaeru_ime::history::save_history_file(
            &hist_path,
            &kaeru_ime::history::HistoryFile {
                version: 1,
                entries: vec![
                    kaeru_ime::history::HistoryEntry {
                        reading: "はし".into(),
                        surface: "箸".into(),
                        count: 2,
                        last_used_unix: 1_700_000_000,
                    },
                    kaeru_ime::history::HistoryEntry {
                        reading: "あめ".into(),
                        surface: "飴".into(),
                        count: 1,
                        last_used_unix: 1_700_000_001,
                    },
                ],
                bigrams: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(get_state().history_count, 2);
        let after_del = delete_history_entry("あめ".into(), "飴".into()).unwrap();
        assert_eq!(after_del.history_count, 1);
        assert_eq!(after_del.history_entries[0].surface, "箸");
        let cleared = clear_history().unwrap();
        assert_eq!(cleared.history_count, 0);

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
        let with_stats = get_state();
        assert_eq!(with_stats.stats.conversions, 5);
        assert!((with_stats.avg_response_ms - 50.0).abs() < 1e-6);
        let reset = reset_stats().unwrap();
        assert_eq!(reset.stats.conversions, 0);
        assert_eq!(reset.stats.commits, 0);

        std::env::remove_var("KAERU_IME_CONFIG");
        let _ = fs::remove_dir_all(&dir);
    }
}
