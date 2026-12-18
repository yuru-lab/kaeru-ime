use crate::diag_log::{self, log, Cause, LogEvent, LogInit, Mode, Store};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct UserDictEntry {
    pub reading: String,
    pub surface: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct StyleRule {
    pub from: String,
    pub to: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct StyleProfile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub rules: Vec<StyleRule>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct CompoundSuggestion {
    pub reading: String,
    pub surface: String,
    pub count: u32,
    pub last_seen_unix: u64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct DictPackSource {
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub entry_count: usize,
    #[serde(default)]
    pub last_updated_unix: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct UserConfig {
    /// Show live prediction candidates while typing (before pressing Space).
    pub prediction_enabled: bool,
    /// Contextually rerank live prediction candidates with AI after typing pauses.
    pub prediction_ai_rerank: bool,
    /// Maximum number of prediction candidates to display (1..=16).
    pub prediction_limit: usize,
    /// Debounce delay in milliseconds after typing pauses before showing predictive candidates (60..=1500).
    pub prediction_debounce_ms: u32,
    /// Enable persistent local input learning history (`history.json`, sensitive inputs always excluded).
    pub learning_history_enabled: bool,
    /// Maximum number of persistent learning history entries to retain (100..=5000).
    pub history_limit: usize,
    /// Enable AI contextual reranking during Space conversion.
    pub ai_rerank_enabled: bool,
    /// Active AI model tier: `"kaeru_large"` (flagship 97.7M), `"kaeru_medium"` (balanced 55.9M),
    /// `"kaeru_small"` (ultra-light 33.6M), or `"none"` (dictionary-only).
    pub active_model: String,
    /// Live conversion ON/OFF (disabled by default for predictable manual Space conversion).
    pub live_conversion_enabled: bool,
    /// Enable Tab one-key inline prediction acceptance (while typing and post-commit zero-query).
    #[serde(default = "default_true")]
    pub inline_prediction_enabled: bool,
    /// Inline prediction presentation style: `"ghost"` (inline muted preedit text, default) or `"chip"` (1-line popup chip).
    #[serde(default = "default_inline_prediction_style")]
    pub inline_prediction_style: String,
    /// Enable post-commit zero-query next-phrase prediction before any new keystrokes.
    #[serde(default = "default_true")]
    pub zero_query_prediction_enabled: bool,
    /// Case-insensitive app ID substrings where inline ghost predictions and direct-mode English
    /// Tab assist are suppressed so the host app's own Tab completion (terminals, IDEs) wins.
    #[serde(default = "default_inline_prediction_excluded_apps")]
    pub inline_prediction_excluded_apps: Vec<String>,
    /// Enable automatic temporary ASCII input on uppercase starts (`Shift+A..Z`) and URLs/paths (`https://`, `./`, `~/`, `/cmd`, `@user`).
    #[serde(default = "default_true")]
    pub auto_ascii_enabled: bool,
    /// Show the candidate popup window on the 2nd Space/Convert press (MS-IME / Mozc style)
    /// instead of opening it immediately on the 1st Space press.
    pub show_candidates_on_second_space: bool,
    /// Enable optional GPU layer offloading for Kaeru v2 (`llama.cpp` CUDA/Vulkan backend when installed).
    pub gpu_offload: bool,
    /// Maximum CPU workers for IME inference. Small hosts can use fewer workers.
    pub v2_threads: u8,
    /// Enable Zenkaku/Hankaku key to toggle direct ASCII input inside Kaeru IME.
    pub toggle_ascii_key: bool,
    /// UI theme preference ("system", "light", "dark").
    pub theme: String,
    /// Automatically check & download enabled external dictionary packs on settings launch.
    pub auto_update_dicts: bool,
    /// Configured external TSV/CSV dictionary pack URLs (opt-in auto-update).
    pub dict_packs: Vec<DictPackSource>,
    /// Detect particle-free noun compounds split across consecutive commits and suggest registering them.
    pub suggest_compounds: bool,
    /// Maximum number of pending compound dictionary suggestions to retain (1..=50).
    pub suggestion_limit: usize,
    /// Show a desktop notification (notify-send) when a new compound dictionary candidate is detected.
    pub notify_compound_suggestions: bool,
    /// Additional user TSV/CSV dictionaries (Mozc export, SudachiDict CSV, or reading<TAB>surface format).
    pub extra_dictionaries: Vec<String>,
    /// Active proofreading/style profile ID ("none" or any ID in `style_profiles`).
    pub active_style_preset: String,
    /// Editable proofreading/style profiles (users can add, rename, delete profiles and edit their rules).
    pub style_profiles: Vec<StyleProfile>,
    /// Optional global custom proofreading/style rules (prefer `to` over `from` during conversion).
    pub style_rules: Vec<StyleRule>,
    /// Demote extreme high-cost homophones whose cost exceeds baseline by more than this
    /// outside the AI rerank window (they remain available in the tail). Set to 0 to disable.
    pub candidate_cost_cutoff: i32,
    /// Number of top natural candidates reranked by AI (4..=64).
    pub max_candidates: usize,
    /// Custom user dictionary entries (applied to both live prediction and conversion).
    pub user_dictionary: Vec<UserDictEntry>,
    /// Optional `zenz-v3.2` conversion profile/domain tag (`\u{ee03}{profile}`, e.g. `プログラミング`).
    #[serde(default)]
    pub conversion_profile: String,
    /// Per-plugin ON/OFF flags for deterministic rewriters (date/weekday, calc, symbols, epoch, uuid, base).
    #[serde(default)]
    pub rewriters: kaeru_engine::RewriterConfig,
}

impl Default for UserConfig {
    fn default() -> Self {
        Self {
            prediction_enabled: true,
            prediction_ai_rerank: true,
            prediction_limit: 8,
            prediction_debounce_ms: 500,
            learning_history_enabled: true,
            history_limit: 1000,
            ai_rerank_enabled: true,
            active_model: "kaeru_large".to_string(),
            live_conversion_enabled: false,
            inline_prediction_enabled: true,
            inline_prediction_style: "ghost".to_string(),
            zero_query_prediction_enabled: true,
            inline_prediction_excluded_apps: default_inline_prediction_excluded_apps(),
            auto_ascii_enabled: true,
            show_candidates_on_second_space: true,
            gpu_offload: false,
            v2_threads: 4,
            toggle_ascii_key: true,
            theme: "system".to_string(),
            auto_update_dicts: false,
            dict_packs: Vec::new(),
            suggest_compounds: true,
            suggestion_limit: 20,
            notify_compound_suggestions: true,
            extra_dictionaries: Vec::new(),
            active_style_preset: "none".to_string(),
            style_profiles: default_style_profiles(),
            style_rules: Vec::new(),
            candidate_cost_cutoff: 3800,
            max_candidates: 48,
            user_dictionary: Vec::new(),
            conversion_profile: String::new(),
            rewriters: kaeru_engine::RewriterConfig::default(),
        }
    }
}

impl UserConfig {
    /// Returns true if `app_id` (macOS bundle ID, Windows exe name, or Linux client name) matches
    /// an entry in `inline_prediction_excluded_apps` (case-insensitive substring match).
    pub fn is_inline_prediction_excluded(&self, app_id: &str) -> bool {
        let trimmed = app_id.trim();
        if trimmed.is_empty() {
            return false;
        }
        let low = trimmed.to_ascii_lowercase();
        self.inline_prediction_excluded_apps.iter().any(|pat| {
            let p = pat.trim().to_ascii_lowercase();
            !p.is_empty() && low.contains(&p)
        })
    }

    pub fn sanitized(mut self) -> Self {
        self.prediction_limit = self.prediction_limit.clamp(1, 16);
        self.prediction_debounce_ms = self.prediction_debounce_ms.clamp(60, 1500);
        self.max_candidates = self.max_candidates.clamp(4, 64);
        self.suggestion_limit = self.suggestion_limit.clamp(1, 50);
        self.history_limit = self.history_limit.clamp(100, 5000);
        self.v2_threads = match self.v2_threads {
            0 | 1 => 1,
            2 | 3 => 2,
            _ => 4,
        };
        if self.candidate_cost_cutoff < 0 {
            self.candidate_cost_cutoff = 0;
        }
        // Normalize model tier IDs cleanly (`kaeru_large` / `kaeru_medium` / `kaeru_small` / `none`),
        // migrating legacy frog/v2 IDs seamlessly to the unified `kaeru_{large,medium,small}` tiers.
        self.active_model = match self.active_model.as_str() {
            "none" => "none".to_string(),
            "kaeru_medium" | "medium" | "kaeru_amagaeru" | "amagaeru" => "kaeru_medium".to_string(),
            "kaeru_small" | "small" | "kaeru_otama" | "otama" | "otamajakushi" => {
                "kaeru_small".to_string()
            }
            _ => "kaeru_large".to_string(),
        };
        if !matches!(self.theme.as_str(), "system" | "light" | "dark") {
            self.theme = "system".to_string();
        }
        for profile in &mut self.style_profiles {
            profile.id = profile.id.trim().to_string();
            profile.name = profile.name.trim().to_string();
            profile
                .rules
                .retain(|r| !r.from.trim().is_empty() && !r.to.trim().is_empty() && r.from != r.to);
        }
        self.style_profiles
            .retain(|p| !p.id.is_empty() && !p.name.is_empty());
        if self.active_style_preset != "none"
            && !self
                .style_profiles
                .iter()
                .any(|p| p.id == self.active_style_preset)
        {
            self.active_style_preset = "none".to_string();
        }
        self.user_dictionary
            .retain(|e| !e.reading.trim().is_empty() && !e.surface.trim().is_empty());
        self.conversion_profile = self
            .conversion_profile
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(24)
            .collect();
        self.style_rules
            .retain(|r| !r.from.trim().is_empty() && !r.to.trim().is_empty() && r.from != r.to);
        self.extra_dictionaries.retain(|p| !p.trim().is_empty());
        self.inline_prediction_style = if self.inline_prediction_style == "chip" {
            "chip".to_string()
        } else {
            "ghost".to_string()
        };
        self
    }

    pub fn active_profile_rules(&self) -> Vec<StyleRule> {
        if self.active_style_preset == "none" {
            return Vec::new();
        }
        self.style_profiles
            .iter()
            .find(|p| p.id == self.active_style_preset)
            .map(|p| p.rules.clone())
            .unwrap_or_else(|| preset_style_rules(&self.active_style_preset))
    }

    pub fn effective_style_rules(&self) -> Vec<StyleRule> {
        let mut rules = self.active_profile_rules();
        for custom in &self.style_rules {
            if let Some(existing) = rules.iter_mut().find(|r| r.from == custom.from) {
                *existing = custom.clone();
            } else {
                rules.push(custom.clone());
            }
        }
        rules
    }

    pub fn active_dictionary_set(&self) -> HashSet<(String, String)> {
        let mut set: HashSet<(String, String)> = self
            .user_dictionary
            .iter()
            .map(|e| (e.reading.clone(), e.surface.clone()))
            .collect();
        for path in &self.extra_dictionaries {
            for e in load_extra_tsv_entries(Path::new(path)) {
                set.insert((e.reading, e.surface));
            }
        }
        set
    }
}

fn default_true() -> bool {
    true
}

fn default_inline_prediction_style() -> String {
    "ghost".to_string()
}

fn default_inline_prediction_excluded_apps() -> Vec<String> {
    [
        "ghostty",
        "terminal",
        "iterm",
        "warp",
        "alacritty",
        "kitty",
        "wezterm",
        "konsole",
        "foot",
        "mintty",
        "wt.exe",
        "cmd.exe",
        "powershell",
        "pwsh",
        "vscode",
        "code.exe",
        "cursor",
        "zed",
        "xcode",
        "jetbrains",
        "intellij",
        "neovide",
        "emacs",
        "vim",
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

pub fn default_style_profiles() -> Vec<StyleProfile> {
    vec![
        StyleProfile {
            id: "novel".to_string(),
            name: "小説・創作".to_string(),
            rules: preset_style_rules("novel"),
        },
        StyleProfile {
            id: "tech".to_string(),
            name: "技術文書".to_string(),
            rules: preset_style_rules("tech"),
        },
        StyleProfile {
            id: "business".to_string(),
            name: "ビジネス文書".to_string(),
            rules: preset_style_rules("business"),
        },
    ]
}

pub fn preset_style_rules(preset: &str) -> Vec<StyleRule> {
    let pairs: &[(&str, &str, &str)] = match preset {
        "tech" => &[
            ("出来る", "できる", "補助動詞・可能はひらがな"),
            ("頂く", "いただく", "補助動詞はひらがな"),
            ("下さい", "ください", "補助動詞はひらがな"),
            ("致します", "いたします", "補助動詞はひらがな"),
            ("サーバ", "サーバー", "長音統一"),
            ("ユーザ", "ユーザー", "長音統一"),
            ("ブラウザ", "ブラウザー", "長音統一"),
            ("コンピュータ", "コンピューター", "長音統一"),
        ],
        "novel" => &[
            ("出来る", "できる", "ひらがな開き"),
            ("頂く", "いただく", "ひらがな開き"),
            ("下さい", "ください", "ひらがな開き"),
            ("致します", "いたします", "ひらがな開き"),
            ("有難う", "ありがとう", "ひらがな開き"),
            ("宜しく", "よろしく", "ひらがな開き"),
            ("何故", "なぜ", "ひらがな開き"),
            ("其れ", "それ", "ひらがな開き"),
        ],
        "business" => &[
            ("出来る", "できる", "ビジネス標準表記"),
            ("頂く", "いただく", "補助動詞はひらがな"),
            ("下さい", "ください", "補助動詞はひらがな"),
            ("致します", "いたします", "補助動詞はひらがな"),
            ("有難う", "ありがとう", "ひらがな表記"),
            ("宜しく", "よろしく", "ひらがな表記"),
        ],
        _ => &[],
    };
    pairs
        .iter()
        .map(|(f, t, note)| StyleRule {
            from: (*f).to_string(),
            to: (*t).to_string(),
            note: Some((*note).to_string()),
        })
        .collect()
}

fn katakana_to_hiragana(input: &str) -> String {
    input
        .chars()
        .map(|c| {
            let code = c as u32;
            if (0x30A1..=0x30F6).contains(&code) {
                char::from_u32(code - 0x60).unwrap_or(c)
            } else {
                c
            }
        })
        .collect()
}

fn parse_csv_line(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut chars = line.chars().peekable();
    let mut in_quotes = false;
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(c);
            }
        } else if c == '"' && cur.is_empty() {
            in_quotes = true;
        } else if c == ',' {
            fields.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(c);
        }
    }
    fields.push(cur.trim().to_string());
    fields
}

fn is_header_pair(col0: &str, col1: &str) -> bool {
    let c0 = col0.to_ascii_lowercase();
    let c1 = col1.to_ascii_lowercase();
    matches!(c0.as_str(), "reading" | "yomi" | "よみ" | "読み")
        && matches!(
            c1.as_str(),
            "surface" | "word" | "表記" | "単語" | "語句" | "候補"
        )
}

fn cols_look_like_mecab_ids(c1: &str, c2: &str, c3: &str) -> bool {
    c1.trim().parse::<i32>().is_ok()
        && c2.trim().parse::<i32>().is_ok()
        && c3.trim().parse::<i32>().is_ok()
}

/// Parses dictionary entries from TSV or CSV text:
/// - Standard TSV (`reading\tsurface[\tpos]`) — Google IME / MS-IME / Kaeru
/// - Mozc system / UT 5-col TSV (`reading\tlid\trid\tcost\tsurface`)
/// - Standard CSV (`reading,surface[,pos]`, RFC-4180 quotes & optional header)
/// - SudachiDict / MeCab CSV (`surface,lid,rid,cost,...,katakana_reading,...`)
pub fn parse_dictionary_text(raw: &str) -> Vec<UserDictEntry> {
    let mut out = Vec::new();
    for line in raw.trim_start_matches('\u{feff}').lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('!') {
            continue;
        }
        let pair = if trimmed.contains('\t') {
            let cols: Vec<&str> = trimmed.split('\t').collect();
            if cols.len() >= 5 && cols_look_like_mecab_ids(cols[1], cols[2], cols[3]) {
                Some((cols[0].trim().to_string(), cols[4].trim().to_string()))
            } else if cols.len() >= 2 {
                let r = cols[0].trim();
                let s = cols[1].trim();
                if is_header_pair(r, s) {
                    None
                } else {
                    Some((r.to_string(), s.to_string()))
                }
            } else {
                None
            }
        } else if trimmed.contains(',') {
            let cols = parse_csv_line(trimmed);
            if cols.len() >= 12 && cols_look_like_mecab_ids(&cols[1], &cols[2], &cols[3]) {
                let surface = cols[0].trim();
                let reading_raw = cols[11].trim();
                if !surface.is_empty() && !reading_raw.is_empty() && reading_raw != "*" {
                    Some((katakana_to_hiragana(reading_raw), surface.to_string()))
                } else {
                    None
                }
            } else if cols.len() >= 2 {
                let r = cols[0].trim();
                let s = cols[1].trim();
                if is_header_pair(r, s) {
                    None
                } else {
                    Some((r.to_string(), s.to_string()))
                }
            } else {
                None
            }
        } else {
            None
        };

        if let Some((reading, surface)) = pair {
            if !reading.is_empty() && !surface.is_empty() {
                out.push(UserDictEntry { reading, surface });
            }
        }
    }
    out
}

pub fn load_extra_tsv_entries(path: &Path) -> Vec<UserDictEntry> {
    let Ok(meta) = fs::metadata(path) else {
        return Vec::new();
    };
    if meta.len() > 20 * 1024 * 1024 {
        return Vec::new();
    }
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    parse_dictionary_text(&raw)
}

pub fn default_config_path() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("KAERU_IME_CONFIG") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            let trimmed = appdata.trim();
            if !trimmed.is_empty() {
                return Some(PathBuf::from(trimmed).join("kaeru-ime").join("config.json"));
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            let trimmed = home.trim();
            if !trimmed.is_empty() {
                return Some(
                    PathBuf::from(trimmed)
                        .join("Library/Application Support/kaeru-ime/config.json"),
                );
            }
        }
    }
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed).join("kaeru-ime/config.json"));
        }
    }
    std::env::var("HOME")
        .ok()
        .filter(|h| !h.trim().is_empty())
        .map(|h| PathBuf::from(h).join(".config/kaeru-ime/config.json"))
}

pub fn suggestions_path_for(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("suggestions.json")
}

pub fn load_pruned_suggestions(config_path: &Path, config: &UserConfig) -> Vec<CompoundSuggestion> {
    let path = suggestions_path_for(config_path);
    let orig: Vec<CompoundSuggestion> = fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    if orig.is_empty() {
        return orig;
    }
    let active_dict = config.active_dictionary_set();
    let limit = config.suggestion_limit.clamp(1, 50);
    let mut seen = HashSet::new();
    let mut pruned: Vec<CompoundSuggestion> = Vec::with_capacity(orig.len().min(limit));
    for item in &orig {
        let key = (item.reading.clone(), item.surface.clone());
        if active_dict.contains(&key) || !seen.insert(key) {
            continue;
        }
        pruned.push(item.clone());
        if pruned.len() >= limit {
            break;
        }
    }
    if pruned.len() != orig.len() {
        save_suggestions(&path, &pruned);
    }
    pruned
}

fn save_suggestions(path: &Path, items: &[CompoundSuggestion]) {
    match serde_json::to_string_pretty(items) {
        Ok(body) => {
            if let Err(e) = fs::write(path, format!("{body}\n")) {
                Store::Suggestions.io_failed(&e);
            }
        }
        Err(_) => Store::Suggestions.write_failed(Cause::Serialization),
    }
}

pub fn record_compound_suggestion_with_limit(
    config_path: &Path,
    reading: &str,
    surface: &str,
    notify: bool,
    max_suggestions: usize,
) {
    let path = suggestions_path_for(config_path);
    let mut items: Vec<CompoundSuggestion> = fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let limit = max_suggestions.clamp(1, 50);
    let is_new = if let Some(found) = items
        .iter_mut()
        .find(|x| x.reading == reading && x.surface == surface)
    {
        found.count = found.count.saturating_add(1);
        found.last_seen_unix = now;
        false
    } else {
        items.insert(
            0,
            CompoundSuggestion {
                reading: reading.to_string(),
                surface: surface.to_string(),
                count: 1,
                last_seen_unix: now,
            },
        );
        true
    };
    items.truncate(limit);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    save_suggestions(&path, &items);
    if notify && is_new {
        let msg = format!("「{reading} → {surface}」\nクリックして読みを微調整・登録");
        std::thread::spawn(move || {
            let Ok(output) = std::process::Command::new("notify-send")
                .args([
                    "-a",
                    "Kaeru IME",
                    "-i",
                    "kaeru-settings",
                    "-A",
                    "default=設定画面を開く",
                    "辞書登録の候補があります",
                    &msg,
                ])
                .stdin(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .output()
            else {
                return;
            };
            let action = String::from_utf8_lossy(&output.stdout);
            if action.trim() == "default" {
                launch_settings_app();
            }
        });
    }
}

pub fn record_compound_suggestion(config_path: &Path, reading: &str, surface: &str, notify: bool) {
    record_compound_suggestion_with_limit(config_path, reading, surface, notify, 20);
}

pub fn launch_settings_app() {
    let bin = resolve_settings_app_binary().unwrap_or_else(|| PathBuf::from("kaeru-settings"));
    std::thread::spawn(move || {
        if let Ok(mut child) = std::process::Command::new(bin)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            let _ = child.wait();
        }
    });
}

fn resolve_settings_app_binary() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("kaeru-settings");
            if sibling.is_file() {
                return Some(sibling);
            }
        }
    }
    None
}

pub struct UserConfigHandle {
    path: Option<PathBuf>,
    last_sig: Option<(SystemTime, u64)>,
    extra_signatures: Vec<Option<(SystemTime, u64)>>,
    last_reload_error: Option<Cause>,
    config: Arc<UserConfig>,
}

impl UserConfigHandle {
    pub fn in_memory(config: UserConfig) -> Self {
        let config = config.sanitized();
        Self {
            path: None,
            last_sig: None,
            extra_signatures: config
                .extra_dictionaries
                .iter()
                .map(|p| Self::signature(p))
                .collect(),
            last_reload_error: None,
            config: Arc::new(config),
        }
    }

    fn signature(path: &str) -> Option<(SystemTime, u64)> {
        let meta = fs::metadata(path).ok()?;
        Some((meta.modified().ok()?, meta.len()))
    }

    pub fn load_default_or_create() -> Self {
        Self::load(default_config_path(), None)
    }

    pub fn for_resident(mode: Mode) -> Self {
        Self::load(default_config_path(), Some(mode))
    }

    pub(crate) fn load(path: Option<PathBuf>, mode: Option<Mode>) -> Self {
        let mut handle = Self::in_memory(UserConfig::default());
        handle.path = path;
        let Some(path) = handle.path() else {
            return handle;
        };
        // A custom config named "logs" must not be replaced by the log directory.
        let can_log = path
            .file_name()
            .is_some_and(|name| !name.eq_ignore_ascii_case(std::ffi::OsStr::new("logs")));
        if let Some(mode) = mode.filter(|_| can_log) {
            diag_log::init(LogInit {
                dir: path.with_file_name("logs"),
                slow_conversion_ms: 100,
            });
            log(LogEvent::ProcessStart { mode });
        }
        if !path.exists() {
            let _ = write_config(path, &handle.config);
        }
        handle.reload_if_changed();
        handle
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub(crate) fn snapshot(&self) -> Arc<UserConfig> {
        Arc::clone(&self.config)
    }

    pub fn get(&self) -> &UserConfig {
        &self.config
    }

    pub fn reload_if_changed(&mut self) -> bool {
        let result = self.try_reload();
        let paths = &self.config.extra_dictionaries;
        let mut changed = result == Ok(true);
        if changed {
            self.extra_signatures = paths.iter().map(|p| Self::signature(p)).collect();
        } else {
            for (path, previous) in paths.iter().zip(&mut self.extra_signatures) {
                let current = Self::signature(path);
                changed |= *previous != current;
                *previous = current;
            }
        }
        if result == Ok(false) {
            return changed;
        }
        // Keystrokes retry an unreadable config. Do not log their timing.
        let cause = result.err();
        if cause.is_none() || self.last_reload_error != cause {
            log(LogEvent::ConfigReload { cause });
            self.last_reload_error = cause;
        }
        changed
    }

    fn try_reload(&mut self) -> Result<bool, Cause> {
        let Some(path) = &self.path else {
            return Ok(false);
        };
        let meta = fs::metadata(path).map_err(|e| Cause::from_io(&e))?;
        let sig = meta.modified().ok().map(|m| (m, meta.len()));
        if sig.is_some() && sig == self.last_sig {
            return Ok(false);
        }
        let raw = fs::read_to_string(path).map_err(|e| Cause::from_io(&e))?;
        let parsed = serde_json::from_str::<UserConfig>(&raw).map_err(|_| Cause::InvalidConfig)?;
        self.config = Arc::new(parsed.sanitized());
        self.last_sig = sig;
        Ok(true)
    }
}

pub fn write_config(path: &Path, config: &UserConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .inspect_err(|e| Store::Config.io_failed(e))
            .map_err(|e| format!("failed to create config dir: {e}"))?;
    }
    let body = serde_json::to_string_pretty(config)
        .inspect_err(|_| Store::Config.write_failed(Cause::Serialization))
        .map_err(|e| format!("failed to serialize config: {e}"))?;
    let payload = format!("{body}\n");
    // Atomic write-then-rename so a running IME daemon never reads a half-written config.json.
    let tmp_path = path.with_extension(format!("json.tmp.{}", std::process::id()));
    if fs::write(&tmp_path, &payload).is_ok() && fs::rename(&tmp_path, path).is_ok() {
        return Ok(());
    }
    let _ = fs::remove_file(&tmp_path);
    fs::write(path, payload)
        .inspect_err(|e| Store::Config.io_failed(e))
        .map_err(|e| format!("failed to write config: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_dictionary_supports_tsv_mozc_csv_and_sudachi() {
        let sample = "\u{feff}# comment\n\
            !MS-IME comment\n\
            よみ,表記,品詞\n\
            かえる\tKaeru IME\t名詞\n\
            せいりゅう\t1847\t1847\t6000\t聖竜\n\
            くろねこ,黒猫,名詞\n\
            \"かいしゃ\",\"Kaeru, Inc.\",名詞\n\
            生成AI,5146,5146,5000,生成AI,名詞,普通名詞,一般,*,*,*,セイセイエーアイ,生成AI,*,*,*,*,*\n";
        let entries = parse_dictionary_text(sample);
        assert_eq!(entries.len(), 5);
        assert_eq!(entries[0].reading, "かえる");
        assert_eq!(entries[0].surface, "Kaeru IME");
        assert_eq!(entries[1].reading, "せいりゅう");
        assert_eq!(entries[1].surface, "聖竜");
        assert_eq!(entries[2].reading, "くろねこ");
        assert_eq!(entries[2].surface, "黒猫");
        assert_eq!(entries[3].reading, "かいしゃ");
        assert_eq!(entries[3].surface, "Kaeru, Inc.");
        assert_eq!(entries[4].reading, "せいせいえーあい");
        assert_eq!(entries[4].surface, "生成AI");
    }

    #[test]
    fn model_migration_editable_styles_and_suggestion_pruning() {
        let mut cfg = UserConfig {
            active_model: "v23_50m".into(),
            suggestion_limit: 2,
            ..UserConfig::default()
        };
        cfg.style_profiles.push(StyleProfile {
            id: "blog".into(),
            name: "ブログ".into(),
            rules: vec![StyleRule {
                from: "聖龍".into(),
                to: "聖竜".into(),
                note: Some("統一".into()),
            }],
        });
        cfg.active_style_preset = "blog".into();
        let cfg = cfg.sanitized();
        assert_eq!(cfg.active_model, "kaeru_large");
        assert_eq!(
            UserConfig {
                active_model: "kaeru_tonosama".into(),
                ..UserConfig::default()
            }
            .sanitized()
            .active_model,
            "kaeru_large"
        );
        assert_eq!(
            UserConfig {
                active_model: "kaeru_v2_std".into(),
                ..UserConfig::default()
            }
            .sanitized()
            .active_model,
            "kaeru_large"
        );
        assert_eq!(
            UserConfig {
                active_model: "kaeru_medium".into(),
                ..UserConfig::default()
            }
            .sanitized()
            .active_model,
            "kaeru_medium"
        );
        assert_eq!(
            UserConfig {
                active_model: "kaeru_amagaeru".into(),
                ..UserConfig::default()
            }
            .sanitized()
            .active_model,
            "kaeru_medium"
        );
        assert_eq!(
            UserConfig {
                active_model: "kaeru_small".into(),
                ..UserConfig::default()
            }
            .sanitized()
            .active_model,
            "kaeru_small"
        );
        assert_eq!(
            UserConfig {
                active_model: "kaeru_otama".into(),
                ..UserConfig::default()
            }
            .sanitized()
            .active_model,
            "kaeru_small"
        );
        assert_eq!(
            UserConfig {
                active_model: "none".into(),
                v2_threads: 1,
                ..UserConfig::default()
            }
            .sanitized()
            .active_model,
            "none"
        );
        assert_eq!(
            UserConfig {
                v2_threads: 2,
                ..UserConfig::default()
            }
            .sanitized()
            .v2_threads,
            2
        );
        assert_eq!(cfg.effective_style_rules().len(), 1);
        assert_eq!(cfg.effective_style_rules()[0].to, "聖竜");

        // Suggestion pruning against user_dictionary + extra_dictionaries + suggestion_limit
        let dir = std::env::temp_dir().join(format!("kaeru_cfg_prune_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.json");
        let extra_path = dir.join("pack.tsv");
        fs::write(&extra_path, "あおねこ\t青猫\n").unwrap();

        let mut cfg2 = cfg;
        cfg2.user_dictionary.push(UserDictEntry {
            reading: "くろねこ".into(),
            surface: "黒猫".into(),
        });
        cfg2.extra_dictionaries
            .push(extra_path.to_string_lossy().into_owned());

        record_compound_suggestion_with_limit(&cfg_path, "くろねこ", "黒猫", false, 10);
        record_compound_suggestion_with_limit(&cfg_path, "あおねこ", "青猫", false, 10);
        record_compound_suggestion_with_limit(&cfg_path, "しろねこ", "白猫", false, 10);
        record_compound_suggestion_with_limit(&cfg_path, "あかねこ", "赤猫", false, 10);
        record_compound_suggestion_with_limit(&cfg_path, "きねこ", "黄猫", false, 10);

        let pruned = load_pruned_suggestions(&cfg_path, &cfg2);
        // くろねこ (in user_dict) and あおねこ (in extra_dict) removed, and capped to suggestion_limit=2!
        assert_eq!(pruned.len(), 2);
        assert!(pruned
            .iter()
            .all(|s| s.surface != "黒猫" && s.surface != "青猫"));
        let _ = fs::remove_dir_all(&dir);
    }
}
