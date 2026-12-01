//! Opt-in local input learning history with optional JSON persistence (`history.json`).
//! Strictly excludes password, PIN, private fields, and secret/symbol-mixed strings.
use crate::{Candidate, InputKind, Request};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_MAX_HISTORY_ENTRIES: usize = 1000;
pub const MIN_HISTORY_ENTRIES: usize = 100;
pub const MAX_HISTORY_ENTRIES_CAP: usize = 5000;
const MAX_ENTRY_CHARS: usize = 64;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct HistoryEntry {
    pub reading: String,
    pub surface: String,
    pub count: u32,
    #[serde(default)]
    pub last_used_unix: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct HistoryFile {
    pub version: u32,
    pub entries: Vec<HistoryEntry>,
}

impl Default for HistoryFile {
    fn default() -> Self {
        Self {
            version: 1,
            entries: Vec::new(),
        }
    }
}

pub fn history_path_for(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("history.json")
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Returns true if `s` looks like a password, PIN, API token, email/URL, or mixed-symbol secret.
pub fn is_secret_like_string(s: &str) -> bool {
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_ENTRY_CHARS {
        return true;
    }
    if trimmed.chars().any(char::is_control) {
        return true;
    }

    let lower = trimmed.to_ascii_lowercase();
    const SECRET_PREFIXES: &[&str] = &[
        "sk-",
        "pk-",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "akia",
        "asia",
        "bearer ",
        "basic ",
        "eyj",
        "-----begin",
    ];
    if SECRET_PREFIXES.iter().any(|p| lower.starts_with(p)) {
        return true;
    }
    if lower.contains("://") {
        return true;
    }

    let mut ascii_upper = 0usize;
    let mut ascii_lower = 0usize;
    let mut ascii_digit = 0usize;
    let mut ascii_symbol = 0usize;
    let mut has_non_ascii = false;
    let mut digits_only_len = 0usize;
    let mut all_digit_or_sep = true;

    for c in trimmed.chars() {
        // High-risk secret / credential symbols are never learned in any context.
        if matches!(
            c,
            '@' | '#'
                | '$'
                | '%'
                | '^'
                | '&'
                | '*'
                | '='
                | '|'
                | '\\'
                | '~'
                | '`'
                | '{'
                | '}'
                | '<'
                | '>'
                | '＠'
                | '＃'
                | '＄'
                | '％'
                | '＾'
                | '＆'
                | '＊'
                | '＝'
                | '｜'
                | '＼'
                | '｀'
        ) {
            return true;
        }
        if c.is_ascii_uppercase() {
            ascii_upper += 1;
            all_digit_or_sep = false;
        } else if c.is_ascii_lowercase() {
            ascii_lower += 1;
            all_digit_or_sep = false;
        } else if c.is_ascii_digit() {
            ascii_digit += 1;
            digits_only_len += 1;
        } else if ('０'..='９').contains(&c) {
            has_non_ascii = true;
            digits_only_len += 1;
        } else if c.is_ascii_punctuation() {
            ascii_symbol += 1;
            if c != '-' && c != ' ' {
                all_digit_or_sep = false;
            }
        } else if c.is_whitespace() || c == 'ー' || c == '－' {
            if !c.is_ascii() {
                has_non_ascii = true;
            }
        } else {
            has_non_ascii = true;
            all_digit_or_sep = false;
        }
    }

    // PINs, OTP codes, credit-card/phone-like numeric sequences (>= 4 digits)
    if all_digit_or_sep && digits_only_len >= 4 {
        return true;
    }

    let ascii_letters = ascii_upper + ascii_lower;
    let ascii_alnum = ascii_letters + ascii_digit;

    // Any ASCII symbol mixed with ASCII letters or digits (e.g. P@ssw0rd!, pass_123, a!1)
    if ascii_symbol > 0 && ascii_alnum > 0 {
        return true;
    }

    // Pure-ASCII password-like strings (mixed case + digits, or long alphanumeric tokens)
    if !has_non_ascii {
        let classes = usize::from(ascii_upper > 0)
            + usize::from(ascii_lower > 0)
            + usize::from(ascii_digit > 0);
        if classes >= 3 && ascii_alnum >= 4 {
            return true;
        }
        if ascii_digit > 0 && ascii_letters > 0 && ascii_alnum >= 6 {
            return true;
        }
        if ascii_alnum >= 16 && !trimmed.contains(' ') {
            return true;
        }
    }

    false
}

/// Returns true when the conversion pair must NEVER be recorded in or loaded from history.
pub fn is_excluded_from_history(r: &Request, text: &str) -> bool {
    if r.private || r.kind != InputKind::Normal {
        return true;
    }
    if r.reading.trim().is_empty() || text.trim().is_empty() {
        return true;
    }
    is_secret_like_string(&r.reading) || is_secret_like_string(text)
}

pub fn load_history_file(path: &Path) -> HistoryFile {
    load_history_file_with_limit(path, MAX_HISTORY_ENTRIES_CAP)
}

pub fn load_history_file_with_limit(path: &Path, max_entries: usize) -> HistoryFile {
    let Ok(raw) = fs::read_to_string(path) else {
        return HistoryFile::default();
    };
    let Ok(mut parsed) = serde_json::from_str::<HistoryFile>(&raw) else {
        return HistoryFile::default();
    };
    if parsed.version == 0 {
        parsed.version = 1;
    }
    parsed.entries.retain(|e| {
        e.count > 0 && !is_secret_like_string(&e.reading) && !is_secret_like_string(&e.surface)
    });
    let cap = max_entries.clamp(1, MAX_HISTORY_ENTRIES_CAP);
    if parsed.entries.len() > cap {
        parsed
            .entries
            .sort_by_key(|e| std::cmp::Reverse((e.count, e.last_used_unix)));
        parsed.entries.truncate(cap);
    }
    parsed
}

pub fn save_history_file(path: &Path, file: &HistoryFile) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("failed to create history dir: {e}"))?;
    }
    let body = serde_json::to_string_pretty(file)
        .map_err(|e| format!("failed to serialize history: {e}"))?;
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    fs::write(&tmp, format!("{body}\n")).map_err(|e| format!("failed to write history: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    #[cfg(windows)]
    {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("failed to replace history file: {e}")
    })
}

pub fn load_history_entries(path: &Path) -> Vec<HistoryEntry> {
    let mut entries = load_history_file(path).entries;
    entries.sort_by(|a, b| {
        (b.count, b.last_used_unix, &a.reading, &a.surface).cmp(&(
            a.count,
            a.last_used_unix,
            &b.reading,
            &b.surface,
        ))
    });
    entries
}

pub fn load_history_count(path: &Path) -> usize {
    load_history_file(path).entries.len()
}

pub fn delete_history_entry_file(path: &Path, reading: &str, surface: &str) -> Result<(), String> {
    let mut file = load_history_file(path);
    file.entries
        .retain(|e| !(e.reading == reading && e.surface == surface));
    save_history_file(path, &file)
}

pub fn prune_history_file(path: &Path, max_entries: usize) -> Result<(), String> {
    if !path.is_file() {
        return Ok(());
    }
    let orig = load_history_file(path);
    let cap = max_entries.clamp(MIN_HISTORY_ENTRIES, MAX_HISTORY_ENTRIES_CAP);
    if orig.entries.len() <= cap {
        return Ok(());
    }
    let pruned = load_history_file_with_limit(path, cap);
    save_history_file(path, &pruned)
}

pub fn clear_history_file(path: &Path) -> Result<(), String> {
    save_history_file(path, &HistoryFile::default())
}

pub struct History {
    enabled: bool,
    max_entries: usize,
    counts: HashMap<(String, String), (u32, u64)>,
    storage_path: Option<PathBuf>,
    last_mtime: Option<SystemTime>,
}

impl Default for History {
    fn default() -> Self {
        Self {
            enabled: false,
            max_entries: DEFAULT_MAX_HISTORY_ENTRIES,
            counts: HashMap::new(),
            storage_path: None,
            last_mtime: None,
        }
    }
}

impl History {
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn max_entries(&self) -> usize {
        self.max_entries
    }

    pub fn entries_snapshot(&self) -> Vec<(String, String, u32, u64)> {
        self.counts
            .iter()
            .map(|((r, s), &(c, ts))| (r.clone(), s.clone(), c, ts))
            .collect()
    }

    pub fn set_max_entries(&mut self, limit: usize) {
        self.max_entries = limit.clamp(MIN_HISTORY_ENTRIES, MAX_HISTORY_ENTRIES_CAP);
        if self.counts.len() > self.max_entries {
            self.evict_to_limit();
            self.save_to_disk();
        }
    }

    fn evict_to_limit(&mut self) {
        while self.counts.len() > self.max_entries {
            if let Some(evict_key) = self
                .counts
                .iter()
                .min_by_key(|(_, &(count, ts))| (count, ts))
                .map(|(k, _)| k.clone())
            {
                self.counts.remove(&evict_key);
            } else {
                break;
            }
        }
    }

    pub fn configure_storage(&mut self, path: PathBuf) {
        self.storage_path = Some(path);
        self.last_mtime = None;
        if self.enabled {
            self.load_from_disk();
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        let was_enabled = self.enabled;
        self.enabled = enabled;
        if !enabled {
            self.clear();
        } else if !was_enabled && self.storage_path.is_some() {
            self.load_from_disk();
        }
    }

    pub fn clear(&mut self) {
        self.counts.clear();
    }

    pub fn clear_persisted(&mut self) {
        self.counts.clear();
        if let Some(path) = &self.storage_path {
            if clear_history_file(path).is_ok() {
                self.last_mtime = fs::metadata(path).ok().and_then(|m| m.modified().ok());
            }
        }
    }

    pub fn reload_if_changed(&mut self) -> bool {
        let Some(path) = &self.storage_path else {
            return false;
        };
        let mtime = fs::metadata(path).ok().and_then(|m| m.modified().ok());
        if mtime == self.last_mtime {
            return false;
        }
        if !self.enabled {
            self.last_mtime = mtime;
            return false;
        }
        self.load_from_disk();
        true
    }

    fn load_from_disk(&mut self) {
        let Some(path) = &self.storage_path else {
            return;
        };
        let file = load_history_file_with_limit(path, self.max_entries);
        self.counts.clear();
        for entry in file.entries {
            self.counts.insert(
                (entry.reading, entry.surface),
                (entry.count, entry.last_used_unix),
            );
        }
        self.last_mtime = fs::metadata(path).ok().and_then(|m| m.modified().ok());
    }

    fn save_to_disk(&mut self) {
        let Some(path) = &self.storage_path else {
            return;
        };
        let mut entries: Vec<HistoryEntry> = self
            .counts
            .iter()
            .map(
                |((reading, surface), &(count, last_used_unix))| HistoryEntry {
                    reading: reading.clone(),
                    surface: surface.clone(),
                    count,
                    last_used_unix,
                },
            )
            .collect();
        entries.sort_by(|a, b| {
            (b.count, b.last_used_unix, &a.reading, &a.surface).cmp(&(
                a.count,
                a.last_used_unix,
                &b.reading,
                &b.surface,
            ))
        });
        let file = HistoryFile {
            version: 1,
            entries,
        };
        if save_history_file(path, &file).is_ok() {
            self.last_mtime = fs::metadata(path).ok().and_then(|m| m.modified().ok());
        }
    }

    pub fn len(&self) -> usize {
        self.counts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.counts.is_empty()
    }

    pub fn commit(&mut self, r: &Request, text: &str) {
        if !self.enabled || is_excluded_from_history(r, text) {
            return;
        }
        self.reload_if_changed();
        let key = (r.reading.clone(), text.to_string());
        if self.counts.len() >= self.max_entries && !self.counts.contains_key(&key) {
            if let Some(evict_key) = self
                .counts
                .iter()
                .min_by_key(|(_, &(count, ts))| (count, ts))
                .map(|(k, _)| k.clone())
            {
                self.counts.remove(&evict_key);
            }
        }
        let now = now_unix();
        let entry = self.counts.entry(key).or_insert((0, now));
        entry.0 = entry.0.saturating_add(1);
        entry.1 = now;
        self.save_to_disk();
    }

    pub fn apply(&self, r: &Request, items: &mut [Candidate]) {
        if !self.enabled || r.private || r.kind != InputKind::Normal {
            return;
        }
        items.sort_by_key(|c| {
            let (count, ts) = self
                .counts
                .get(&(r.reading.clone(), c.text.clone()))
                .copied()
                .unwrap_or((0, 0));
            std::cmp::Reverse((count, ts))
        });
    }

    pub fn delete_entry(&mut self, reading: &str, surface: &str) -> bool {
        let mut removed = self
            .counts
            .remove(&(reading.to_string(), surface.to_string()))
            .is_some();
        if !removed {
            let hira = crate::dictionary::normalize(reading);
            if hira != reading {
                removed = self.counts.remove(&(hira, surface.to_string())).is_some();
            }
        }
        if removed {
            self.save_to_disk();
        }
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req() -> Request {
        Request {
            reading: "はし".into(),
            context: "".into(),
            kind: InputKind::Normal,
            private: false,
        }
    }

    #[test]
    fn default_off() {
        let mut h = History::default();
        h.commit(&req(), "箸");
        assert!(h.is_empty());
    }

    #[test]
    fn opt_in_and_clear() {
        let mut h = History::default();
        h.set_enabled(true);
        h.commit(&req(), "箸");
        assert_eq!(h.len(), 1);
        h.set_enabled(false);
        assert!(h.is_empty());
    }

    #[test]
    fn private_never_learns() {
        let mut h = History::default();
        h.set_enabled(true);
        let mut r = req();
        r.private = true;
        h.commit(&r, "箸");
        assert!(h.is_empty());
    }

    #[test]
    fn password_and_pin_never_learn() {
        let mut h = History::default();
        h.set_enabled(true);
        for kind in [InputKind::Password, InputKind::Pin, InputKind::Sensitive] {
            let mut r = req();
            r.kind = kind;
            h.commit(&r, "箸");
        }
        assert!(h.is_empty());
    }

    #[test]
    fn secret_and_symbol_mixed_strings_are_always_excluded() {
        let mut h = History::default();
        h.set_enabled(true);
        let secrets = [
            ("ぱすわーど", "P@ssw0rd!"),
            ("ひみつ", "abc_123!#"),
            ("ぴん", "1234"),
            ("かーど", "1234-5678-9012-3456"),
            ("とーくん", "sk-proj-abcd1234"),
            ("とーくん", "ghp_1234567890abcdef"),
            ("ぱす", "MyPass2026"),
            ("はっしゅ", "a1b2c3d4e5f6a7b8"),
            ("めーる", "user@example.com"),
            ("ゆーあーるえる", "https://example.com/secret"),
            ("てすと", "パスワード#99"),
            ("かぎ", "pass!word"),
            ("P@ss1!", "P@ss1!"),
        ];
        for (r_str, surface) in secrets {
            let r = Request {
                reading: r_str.into(),
                context: String::new(),
                kind: InputKind::Normal,
                private: false,
            };
            h.commit(&r, surface);
        }
        assert!(
            h.is_empty(),
            "none of the secret-like strings should be learned"
        );

        // Normal Japanese & brand names remain learnable
        for (r_str, surface) in [
            ("はし", "箸"),
            ("あまいものがたべたい！", "甘いものが食べたい！"),
            ("かえる", "Kaeru IME"),
            ("せいりゅう", "聖竜"),
        ] {
            let r = Request {
                reading: r_str.into(),
                context: String::new(),
                kind: InputKind::Normal,
                private: false,
            };
            h.commit(&r, surface);
        }
        assert_eq!(h.len(), 4);
    }

    #[test]
    fn persistence_roundtrip_and_external_clear_hot_reload() {
        let dir = std::env::temp_dir().join(format!("kaeru_hist_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.json");
        let hist_path = history_path_for(&cfg_path);

        let mut h1 = History::default();
        h1.configure_storage(hist_path.clone());
        h1.set_enabled(true);
        h1.commit(&req(), "箸");
        h1.commit(&req(), "箸");
        assert!(hist_path.is_file());
        assert_eq!(load_history_count(&hist_path), 1);

        // Reload in a fresh History instance (simulating restart)
        let mut h2 = History::default();
        h2.configure_storage(hist_path.clone());
        h2.set_enabled(true);
        assert_eq!(h2.len(), 1);
        let mut cands = vec![
            Candidate {
                text: "橋".into(),
                source: "mozc".into(),
            },
            Candidate {
                text: "箸".into(),
                source: "mozc".into(),
            },
        ];
        h2.apply(&req(), &mut cands);
        assert_eq!(cands[0].text, "箸");

        // Delete a single entry & verify hot-reload
        h1.commit(
            &Request {
                reading: "あめ".into(),
                context: String::new(),
                kind: InputKind::Normal,
                private: false,
            },
            "飴",
        );
        assert_eq!(load_history_entries(&hist_path).len(), 2);
        std::thread::sleep(std::time::Duration::from_millis(20));
        delete_history_entry_file(&hist_path, "あめ", "飴").unwrap();
        assert_eq!(load_history_entries(&hist_path).len(), 1);
        assert!(h2.reload_if_changed());
        assert_eq!(h2.len(), 1);

        // External clear (simulating Settings UI "すべてクリア")
        std::thread::sleep(std::time::Duration::from_millis(20));
        clear_history_file(&hist_path).unwrap();
        assert!(h2.reload_if_changed());
        assert!(h2.is_empty());

        // Test configurable history limit + pruning
        let mut many = Vec::new();
        for i in 0..120u32 {
            many.push(HistoryEntry {
                reading: format!("よみ{i}"),
                surface: format!("表記{i}"),
                count: i + 1,
                last_used_unix: 1_700_000_000 + u64::from(i),
            });
        }
        save_history_file(
            &hist_path,
            &HistoryFile {
                version: 1,
                entries: many,
            },
        )
        .unwrap();
        prune_history_file(&hist_path, 100).unwrap();
        let pruned = load_history_entries(&hist_path);
        assert_eq!(pruned.len(), 100);
        // Highest-count entry ("表記119") is preserved, lowest-count ("表記0") evicted.
        assert_eq!(pruned[0].surface, "表記119");
        assert!(pruned.iter().all(|e| e.surface != "表記0"));

        let _ = fs::remove_dir_all(&dir);
    }
}
