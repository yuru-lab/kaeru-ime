use crate::diag_log::{self, log, Cause, LogEvent, LogInit, Mode, Store};
pub use crate::vault::Damage as VaultDamage;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct UserDictEntry {
    pub reading: String,
    pub surface: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group: String,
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
    pub entries: Vec<UserDictEntry>,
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
    /// Manual protection. Input fields can only strengthen it.
    pub private_enabled: bool,
    /// Maximum number of learned words to retain (100..=5000).
    pub learning_limit: usize,
    /// Enable AI contextual reranking during Space conversion.
    pub ai_rerank_enabled: bool,
    /// Active AI model ID: `"kaeru_v2_20m"` (Pure Rust v2 20 MiB standard) or `"none"` (dictionary-only).
    pub active_model: String,
    /// Worker threads for large Q8 matmuls (`0` = auto, `1` = single-threaded, `2` / `4`).
    #[serde(default)]
    pub cpu_threads: usize,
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
    /// Enable Zenkaku/Hankaku key to toggle direct ASCII input inside Kaeru IME.
    pub toggle_ascii_key: bool,
    /// UI theme preference ("system", "light", "dark").
    pub theme: String,
    /// Check for a stable Kaeru release when Settings opens.
    pub check_for_updates: bool,
    /// Automatically check & download enabled external dictionary packs on settings launch.
    pub auto_update_dicts: bool,
    /// Configured external TSV/CSV dictionary pack URLs (opt-in auto-update).
    pub dict_packs: Vec<DictPackSource>,
    /// Detect particle-free noun compounds split across consecutive commits and suggest registering them.
    pub suggest_compounds: bool,
    /// Maximum number of pending compound dictionary suggestions to retain (1..=50).
    pub suggestion_limit: usize,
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
    /// Dictionaries created independently of their words survive when empty.
    pub dictionary_groups: Vec<String>,
    /// Custom user dictionary entries (applied to both live prediction and conversion).
    pub user_dictionary: Vec<UserDictEntry>,
    /// Optional conversion domain/profile label (e.g. `プログラミング`).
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
            private_enabled: false,
            learning_limit: 1000,
            ai_rerank_enabled: true,
            active_model: "kaeru_v2_20m".to_string(),
            cpu_threads: 0,
            live_conversion_enabled: false,
            inline_prediction_enabled: true,
            inline_prediction_style: "ghost".to_string(),
            zero_query_prediction_enabled: true,
            inline_prediction_excluded_apps: default_inline_prediction_excluded_apps(),
            auto_ascii_enabled: true,
            show_candidates_on_second_space: true,
            toggle_ascii_key: true,
            theme: "system".to_string(),
            check_for_updates: true,
            auto_update_dicts: false,
            dict_packs: Vec::new(),
            suggest_compounds: true,
            suggestion_limit: 20,
            extra_dictionaries: Vec::new(),
            active_style_preset: "none".to_string(),
            style_profiles: default_style_profiles(),
            style_rules: Vec::new(),
            candidate_cost_cutoff: 3800,
            max_candidates: 48,
            dictionary_groups: Vec::new(),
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
        self.learning_limit = self.learning_limit.clamp(100, 5000);
        if self.candidate_cost_cutoff < 0 {
            self.candidate_cost_cutoff = 0;
        }
        // Normalize active model ID (`kaeru_v2_20m` / `none`), migrating legacy model tiers
        // seamlessly to the unified Pure Rust v2 standard model.
        self.active_model = match self.active_model.as_str() {
            "none" => "none".to_string(),
            _ => "kaeru_v2_20m".to_string(),
        };
        self.cpu_threads = match self.cpu_threads {
            0 | 1 | 2 | 4 => self.cpu_threads,
            3 => 2,
            _ => 4,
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

    pub(crate) fn dictionary_entries(&self) -> Vec<UserDictEntry> {
        let mut entries = self.user_dictionary.clone();
        for pack in self.dict_packs.iter().filter(|p| p.enabled) {
            entries.extend(pack.entries.iter().cloned());
        }
        for path in &self.extra_dictionaries {
            entries.extend(load_extra_tsv_entries(Path::new(path)));
        }
        entries
    }

    pub fn active_dictionary_set(&self) -> HashSet<(String, String)> {
        self.dictionary_entries()
            .into_iter()
            .map(|e| (e.reading, e.surface))
            .collect()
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
                out.push(UserDictEntry {
                    reading,
                    surface,
                    group: String::new(),
                });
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
    pub(crate) generation: u64,
    key_check: Option<Arc<std::sync::atomic::AtomicBool>>,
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
            generation: 0,
            key_check: None,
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
        handle.reload_if_changed();
        if mode.is_some() {
            let path = settings_path(handle.path().unwrap());
            let failed = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let watch = Arc::downgrade(&failed);
            handle.key_check = Some(failed);
            std::thread::spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_secs(2));
                let Some(failed) = watch.upgrade() else { break };
                if path.try_exists().unwrap_or(true) && crate::vault::read(&path).is_err() {
                    failed.store(true, std::sync::atomic::Ordering::Release);
                }
            });
        }
        handle
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub(crate) fn snapshot(&self) -> Arc<UserConfig> {
        Arc::clone(&self.config)
    }

    pub fn with_learning<T>(
        &self,
        action: impl FnOnce(&Path) -> Result<T, String>,
    ) -> Result<T, String> {
        let path = self.path().ok_or(INVALID_SETTINGS)?;
        if self.config.private_enabled || self.last_reload_error.is_some() {
            return Err(
                "Private または保管庫のロック中は学習を利用できません。設定を確認してください。"
                    .into(),
            );
        }
        crate::vault::with_snapshot(&settings_path(path), |_, generation| {
            if generation != self.generation {
                return Err("設定が変更されました。開き直してから再試行してください。".into());
            }
            action(path)
        })
    }

    pub fn storage_error(&self) -> Option<&'static str> {
        self.last_reload_error.map(|cause| cause.meaning())
    }

    pub fn damage(&self) -> Option<VaultDamage> {
        self.last_reload_error.filter(|e| *e == Cause::Vault)?;
        crate::vault::damage(&settings_path(self.path()?))
    }

    /// Discard settings that can no longer be decrypted and store the defaults.
    pub fn recreate_settings(&self, expected: VaultDamage) -> Result<(), String> {
        let path = self.path().ok_or(INVALID_SETTINGS)?;
        if self.last_reload_error != Some(Cause::Vault) {
            return Err("設定は読み込めます。画面を開き直してください。".into());
        }
        preserve_original(path)?;
        let initial = UserConfig::default().sanitized();
        let raw = serde_json::to_vec(&initial).map_err(|_| INVALID_SETTINGS)?;
        crate::vault::recreate(&settings_path(path), expected, &raw)
            .and_then(|_| write_bootstrap(path, &initial))
            .inspect_err(|_| Store::Config.write_failed(Cause::Vault))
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
        if cause.is_some() && (!self.config.private_enabled || self.last_reload_error.is_none()) {
            self.config = Arc::new(UserConfig {
                private_enabled: true,
                ..UserConfig::default()
            });
            self.last_sig = None;
            changed = true;
        }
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
        let settings = settings_path(path);
        let encrypted = settings.try_exists().map_err(|e| Cause::from_io(&e))?;
        if self
            .key_check
            .as_ref()
            .is_some_and(|f| f.swap(false, std::sync::atomic::Ordering::AcqRel))
        {
            return Err(Cause::Vault);
        }
        if !encrypted {
            match fs::metadata(settings.with_extension("lock")) {
                Ok(m) if m.len() != 0 => return Err(Cause::Vault),
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(Cause::from_io(&e))
                }
                _ => {}
            }
        }
        let source = if encrypted { &settings } else { path };
        if !encrypted && !source.try_exists().map_err(|e| Cause::from_io(&e))? {
            if self.last_sig.is_some() || self.generation != 0 {
                return Err(Cause::InvalidConfig);
            }
            return Ok(false);
        }
        let meta = fs::metadata(source).map_err(|e| Cause::from_io(&e))?;
        let sig = meta.modified().ok().map(|m| (m, meta.len()));
        if sig.is_some() && sig == self.last_sig && encrypted == (self.generation != 0) {
            return Ok(false);
        }
        let parsed = if encrypted {
            let (parsed, generation) = crate::vault::with_snapshot(&settings, |raw, generation| {
                let cfg: UserConfig =
                    serde_json::from_slice(raw.ok_or("missing")?).map_err(|_| "invalid")?;
                Ok((cfg, generation))
            })
            .map_err(|_| Cause::Vault)?;
            self.generation = generation;
            parsed
        } else {
            let raw = fs::read(path).map_err(|e| Cause::from_io(&e))?;
            decode_legacy(&raw)?
        };
        self.config = Arc::new(parsed.sanitized());
        self.last_sig = sig;
        Ok(true)
    }
}

fn settings_path(config: &Path) -> PathBuf {
    config.with_file_name("vault").join("settings")
}

fn decode_legacy(raw: &[u8]) -> Result<UserConfig, Cause> {
    let mut value: serde_json::Value =
        serde_json::from_slice(raw).map_err(|_| Cause::InvalidConfig)?;
    let map = value.as_object_mut().ok_or(Cause::InvalidConfig)?;
    if map.contains_key("encrypted_settings") {
        return Err(Cause::Vault);
    }
    if let Some(enabled) = map.remove("learning_history_enabled") {
        let old_off = !enabled.as_bool().ok_or(Cause::InvalidConfig)?;
        let manual = map
            .get("private_enabled")
            .map(|v| v.as_bool().ok_or(Cause::InvalidConfig))
            .transpose()?
            .unwrap_or(false);
        map.insert("private_enabled".into(), (old_off || manual).into());
    }
    if let Some(limit) = map.remove("history_limit") {
        map.entry("learning_limit").or_insert(limit);
    }
    serde_json::from_value(value).map_err(|_| Cause::InvalidConfig)
}

const INVALID_SETTINGS: &str = "設定を確認できません。旧設定と保管庫を確認してください。";
fn preserve_original(path: &Path) -> Result<Option<UserConfig>, String> {
    if !path.try_exists().map_err(|_| INVALID_SETTINGS)? {
        return Ok(None);
    }
    let fail = "旧設定を保全できません。元のファイルと退避先を確認してください。";
    if !path.symlink_metadata().map_err(|_| fail)?.is_file() {
        return Err(fail.into());
    }
    let raw = fs::read(path).map_err(|_| fail)?;
    let value: serde_json::Value = serde_json::from_slice(&raw).map_err(|_| INVALID_SETTINGS)?;
    if value.get("encrypted_settings") == Some(&serde_json::Value::Bool(true)) {
        return Ok(None);
    }
    let old = decode_legacy(&raw)
        .map_err(|_| INVALID_SETTINGS)?
        .sanitized();
    let backup = path.with_extension("before-vault.json");
    match fs::hard_link(path, &backup) {
        Ok(()) => {}
        Err(e)
            if e.kind() == std::io::ErrorKind::AlreadyExists
                && backup.symlink_metadata().is_ok_and(|m| m.is_file())
                && fs::read(&backup).is_ok_and(|bytes| bytes == raw) => {}
        Err(_) => return Err(fail.into()),
    }
    #[cfg(unix)]
    {
        fs::File::open(&backup)
            .and_then(|f| f.sync_all())
            .map_err(|_| fail)?;
        fs::File::open(path.parent().ok_or(fail)?)
            .and_then(|d| d.sync_all())
            .map_err(|_| fail)?;
    }
    Ok(Some(old))
}

pub fn update_config(
    path: &Path,
    previous: &UserConfig,
    config: &UserConfig,
) -> Result<(), String> {
    let safe = config.clone().sanitized();
    crate::vault::update_then(
        &settings_path(path),
        |bytes| {
            let legacy = preserve_original(path)?;
            let current = match bytes {
                Some(raw) => serde_json::from_slice::<UserConfig>(raw)
                    .map_err(|_| INVALID_SETTINGS)?
                    .sanitized(),
                None if legacy.is_none() && path.exists() => return Err(INVALID_SETTINGS.into()),
                None => legacy.unwrap_or_default().sanitized(),
            };
            if current != *previous {
                return Err(
                    "設定が変更されました。最新の設定を確認して再試行してください。".into(),
                );
            }
            Ok((serde_json::to_vec(&safe).map_err(|_| INVALID_SETTINGS)?, ()))
        },
        || write_bootstrap(path, &safe),
    )
    .inspect_err(|_| Store::Config.write_failed(Cause::Vault))
}

fn write_bootstrap(path: &Path, safe: &UserConfig) -> Result<(), String> {
    // Launchers only need these non-personal values. Never serialize a whole UserConfig here.
    let bootstrap = serde_json::json!({"encrypted_settings":true,"active_model":safe.active_model});
    let tmp = path.with_extension(format!("bootstrap.{}.tmp", std::process::id()));
    let publish = || -> std::io::Result<()> {
        use std::io::Write;
        let mut options = fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        file.write_all(bootstrap.to_string().as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    };
    publish().map_err(|_|"設定は暗号化されましたが起動情報を更新できません。保存先の権限と旧設定を確認してください。".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictionary_groups_keep_legacy_entries_and_registration_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let words = serde_json::json!([
            {"reading":"はし", "surface":"箸"},
            {"reading":"はし", "surface":"橋"}
        ]);
        fs::write(
            &path,
            serde_json::json!({"user_dictionary": words}).to_string(),
        )
        .unwrap();
        let legacy = UserConfigHandle::load(Some(path.clone()), None);
        let mut next = legacy.get().clone();
        assert_eq!(serde_json::to_value(&next.user_dictionary).unwrap(), words);
        let mut dictionary = crate::dictionary::Dictionary::demo();
        dictionary.replace_user_entries(&next.dictionary_entries());
        let before = dictionary.lookup("はし");
        next.user_dictionary[1].group = "地名".into();
        update_config(&path, legacy.get(), &next).unwrap();
        let restored = UserConfigHandle::load(Some(path), None);
        assert_eq!(restored.get().user_dictionary, next.user_dictionary);
        dictionary.replace_user_entries(&restored.get().dictionary_entries());
        assert_eq!(dictionary.lookup("はし"), before,
            "Grouping changed homophone order after restart. Check dictionary_entries and registration order.");
    }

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
    fn model_migration_and_editable_styles() {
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
        assert_eq!(cfg.active_model, "kaeru_v2_20m");
        for legacy in [
            "kaeru_large",
            "kaeru_medium",
            "kaeru_small",
            "kaeru_tonosama",
            "kaeru_amagaeru",
            "kaeru_otama",
            "kaeru_v2_std",
            "zenz",
        ] {
            assert_eq!(
                UserConfig {
                    active_model: legacy.into(),
                    ..UserConfig::default()
                }
                .sanitized()
                .active_model,
                "kaeru_v2_20m",
                "legacy model {legacy} should migrate to kaeru_v2_20m"
            );
        }
        assert_eq!(
            UserConfig {
                active_model: "none".into(),
                ..UserConfig::default()
            }
            .sanitized()
            .active_model,
            "none"
        );
        assert_eq!(cfg.effective_style_rules().len(), 1);
        assert_eq!(cfg.effective_style_rules()[0].to, "聖竜");

        // Legacy plaintext and Vault configs containing removed `gpu_offload` / `v2_threads`
        // keys must deserialize cleanly without error and drop obsolete keys from bootstrap.
        let legacy_json = br#"{"active_model":"kaeru_large","gpu_offload":true,"v2_threads":2,"theme":"dark"}"#;
        let parsed = decode_legacy(legacy_json).unwrap().sanitized();
        assert_eq!(parsed.active_model, "kaeru_v2_20m");
        assert_eq!(parsed.theme, "dark");

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        fs::write(&path, legacy_json).unwrap();
        let loaded = UserConfigHandle::load(Some(path.clone()), None);
        assert_eq!(loaded.get().active_model, "kaeru_v2_20m");
        let mut updated = loaded.get().clone();
        updated.theme = "light".into();
        update_config(&path, loaded.get(), &updated).unwrap();
        let bootstrap = fs::read_to_string(&path).unwrap();
        assert!(bootstrap.contains("\"kaeru_v2_20m\""));
        assert!(!bootstrap.contains("gpu_offload") && !bootstrap.contains("v2_threads"));
        let restored = UserConfigHandle::load(Some(path), None);
        assert_eq!(restored.get().active_model, "kaeru_v2_20m");
        assert_eq!(restored.get().theme, "light");
        assert_eq!(restored.get().cpu_threads, 0);

        for (raw, expected) in [(0, 0), (1, 1), (2, 2), (3, 2), (4, 4), (16, 4)] {
            assert_eq!(
                UserConfig {
                    cpu_threads: raw,
                    ..UserConfig::default()
                }
                .sanitized()
                .cpu_threads,
                expected
            );
        }
    }

    #[test]
    fn legacy_opt_out_remains_private() {
        assert!(
            decode_legacy(br#"{"learning_history_enabled":false}"#)
                .unwrap()
                .private_enabled
        );
        assert!(
            decode_legacy(br#"{"learning_history_enabled":true,"private_enabled":true}"#)
                .unwrap()
                .private_enabled
        );
        assert!(decode_legacy(br#"{"learning_history_enabled":0}"#).is_err());
        assert!(!UserConfig::default().private_enabled);
    }
    #[test]
    fn stale_settings_cannot_disable_private_and_legacy_is_preserved_before_publish() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        fs::write(&path, "{}").unwrap();
        let settings = settings_path(&path);
        assert!(crate::vault::read(&settings).unwrap().is_none());
        let handle = UserConfigHandle::load(Some(path.clone()), None);
        assert!(handle.storage_error().is_none());
        let private = UserConfig {
            private_enabled: true,
            ..handle.get().clone()
        };
        let backup = path.with_extension("before-vault.json");
        fs::write(&backup, "conflict").unwrap();
        assert!(update_config(&path, handle.get(), &private).is_err());
        assert!(!settings.exists());
        fs::write(&backup, "{}").unwrap();
        update_config(&path, handle.get(), &private).unwrap();
        assert!(update_config(&path, handle.get(), handle.get()).is_err());
        assert!(handle
            .with_learning::<()>(|_| panic!("stale view read after Private"))
            .is_err());
        assert_eq!(fs::read_to_string(backup).unwrap(), "{}");
        assert!(
            UserConfigHandle::load(Some(path), None)
                .get()
                .private_enabled
        );
    }

    #[test]
    fn bootstrap_contains_no_personal_fields_and_missing_ciphertext_blocks_legacy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let cfg = UserConfig {
            dictionary_groups: vec!["空の合成辞書".into()],
            user_dictionary: vec![UserDictEntry {
                group: "合成分類名".into(),
                reading: "ひみつ".into(),
                surface: "合成秘密語".into(),
            }],
            conversion_profile: "合成秘密語".into(),
            ..Default::default()
        };
        update_config(&path, &UserConfig::default().sanitized(), &cfg).unwrap();
        let bootstrap = fs::read_to_string(&path).unwrap();
        assert!(!bootstrap.contains("合成秘密語"));
        assert!(!bootstrap.contains("合成分類名"));
        assert!(!bootstrap.contains("空の合成辞書"));
        assert!(!bootstrap.contains("private_enabled"));
        let mut handle = UserConfigHandle::load(Some(path.clone()), None);
        assert_eq!(handle.get().user_dictionary[0].surface, "合成秘密語");
        assert_eq!(handle.get().user_dictionary[0].group, "合成分類名");
        assert_eq!(handle.get().dictionary_groups, ["空の合成辞書"]);
        fs::remove_file(settings_path(&path)).unwrap();
        fs::write(&path, "{}").unwrap();
        assert!(handle.reload_if_changed());
        assert!(handle.get().private_enabled);
        assert!(handle.get().user_dictionary.is_empty());
        assert!(handle.storage_error().is_some());
    }

    #[test]
    fn unreadable_settings_are_recreated_with_defaults_and_other_errors_are_not() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let load = || UserConfigHandle::load(Some(path.clone()), None);
        fs::write(&path, "broken").unwrap();
        assert!(load().damage().is_none(), "a broken plaintext file can be repaired");
        assert!(load().recreate_settings(VaultDamage::Unreadable).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "broken");
        fs::remove_file(&path).unwrap();

        let cfg = UserConfig {
            theme: "dark".into(),
            ..Default::default()
        };
        update_config(&path, &UserConfig::default().sanitized(), &cfg).unwrap();
        assert!(load().recreate_settings(VaultDamage::Unreadable).is_err(), "readable settings must stay");
        assert_eq!(load().get().theme, "dark");

        // Losing the file, or stopping between deletion and publication.
        for marker in [None, Some("")] {
            fs::remove_file(settings_path(&path)).unwrap();
            if let Some(text) = marker {
                fs::write(settings_path(&path).with_extension("lock"), text).unwrap();
            }
            let handle = load();
            assert_eq!(handle.damage(), Some(VaultDamage::Unreadable));
            handle.recreate_settings(VaultDamage::Unreadable).unwrap();
            let fresh = load();
            assert!(fresh.storage_error().is_none());
            assert_eq!(*fresh.get(), UserConfig::default().sanitized());
        }
    }
}
