//! Fast <0.5ms personalization & predictive index (100% local, strict secret exclusion).
use crate::typo::normalize_hiragana;
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_ENTRY_CHARS: usize = 64;

/// Strict secret / password / PIN / API-key / email / URL filter (never learned).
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
    if SECRET_PREFIXES.iter().any(|p| lower.starts_with(p)) || lower.contains("://") {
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

    if all_digit_or_sep && digits_only_len >= 4 {
        return true;
    }
    let ascii_letters = ascii_upper + ascii_lower;
    let ascii_alnum = ascii_letters + ascii_digit;
    if ascii_symbol > 0 && ascii_alnum > 0 {
        return true;
    }
    if !has_non_ascii {
        let classes = usize::from(ascii_upper > 0)
            + usize::from(ascii_lower > 0)
            + usize::from(ascii_digit > 0);
        if (classes >= 3 && ascii_alnum >= 4)
            || (ascii_digit > 0 && ascii_letters > 0 && ascii_alnum >= 6)
            || (ascii_alnum >= 16 && !trimmed.contains(' '))
        {
            return true;
        }
    }
    false
}

#[derive(Clone, Debug)]
pub struct PersonalHit {
    pub reading: String,
    pub surface: String,
    pub source: &'static str,
    pub boost: f32,
}

#[derive(Clone, Debug)]
struct BigramEntry {
    reading: String,
    surface: String,
    count: u32,
    last_used_unix: u64,
}

#[derive(Clone, Debug)]
struct SessionTerm {
    surface: String,
    hits: u32,
    last_seq: u64,
}

#[derive(Default)]
pub struct PersonalIndex {
    /// Explicit user dictionary: normalized reading -> surfaces
    user_dict: HashMap<String, Vec<String>>,
    /// Learned commits: (normalized reading, surface) -> (count, last_used_unix)
    history: HashMap<(String, String), (u32, u64)>,
    /// Learned personal 2-word chains: previous committed surface -> next (reading, surface) entries
    bigrams: HashMap<String, Vec<BigramEntry>>,
    /// Shizuku-Duplex inspired Rolling Auto-Compaction session memory (salient proper nouns &
    /// technical/creative terms from the ongoing session, kept compact & bounded).
    session_terms: Vec<SessionTerm>,
    session_seq: u64,
    max_history: usize,
}

impl PersonalIndex {
    pub fn new(max_history: usize) -> Self {
        Self {
            user_dict: HashMap::new(),
            history: HashMap::new(),
            bigrams: HashMap::new(),
            session_terms: Vec::new(),
            session_seq: 0,
            max_history: max_history.clamp(100, 5000),
        }
    }

    pub fn add_user_entry(&mut self, reading: &str, surface: &str) {
        let r = normalize_hiragana(reading);
        let s = surface.trim();
        if r.is_empty() || s.is_empty() {
            return;
        }
        let list = self.user_dict.entry(r).or_default();
        if !list.iter().any(|x| x == s) {
            list.push(s.to_string());
        }
    }

    pub fn replace_user_entries(&mut self, entries: &[(String, String)]) {
        self.user_dict.clear();
        for (r, s) in entries {
            self.add_user_entry(r, s);
        }
    }

    pub fn clear_history(&mut self) {
        self.history.clear();
        self.bigrams.clear();
        self.session_terms.clear();
        self.session_seq = 0;
    }

    pub fn replace_history_entries(
        &mut self,
        entries: &[(String, String, u32, u64)],
        max_history: usize,
    ) {
        self.max_history = max_history.clamp(100, 5000);
        self.history.clear();
        for (reading, surface, count, ts) in entries {
            if *count == 0
                || is_secret_like_string(reading)
                || is_secret_like_string(surface)
            {
                continue;
            }
            let r = normalize_hiragana(reading);
            let s = surface.trim().to_string();
            if r.is_empty() || s.is_empty() {
                continue;
            }
            let entry = self.history.entry((r, s)).or_insert((0, 0));
            entry.0 = entry.0.saturating_add(*count);
            entry.1 = entry.1.max(*ts);
        }
        while self.history.len() > self.max_history {
            if let Some(evict) = self
                .history
                .iter()
                .min_by_key(|(_, &(c, ts))| (c, ts))
                .map(|(k, _)| k.clone())
            {
                self.history.remove(&evict);
            } else {
                break;
            }
        }
    }

    pub fn record_commit(&mut self, reading: &str, surface: &str, private: bool) -> bool {
        self.record_commit_with_prev(None, reading, surface, private)
    }

    /// Records a committed `(reading, surface)` pair and, when `prev_surface` is provided,
    /// learns the personal 2-word chain `prev_surface -> (reading, surface)` for <0.1ms
    /// context-aware next-word prediction. Sensitive/secret strings are strictly excluded.
    pub fn record_commit_with_prev(
        &mut self,
        prev_surface: Option<&str>,
        reading: &str,
        surface: &str,
        private: bool,
    ) -> bool {
        if private || is_secret_like_string(reading) || is_secret_like_string(surface) {
            return false;
        }
        let r = normalize_hiragana(reading);
        let s = surface.trim().to_string();
        if r.is_empty() || s.is_empty() {
            return false;
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let key = (r.clone(), s.clone());
        if self.history.len() >= self.max_history && !self.history.contains_key(&key) {
            if let Some(evict) = self
                .history
                .iter()
                .min_by_key(|(_, &(c, ts))| (c, ts))
                .map(|(k, _)| k.clone())
            {
                self.history.remove(&evict);
            }
        }
        let entry = self.history.entry(key).or_insert((0, now));
        entry.0 = entry.0.saturating_add(1);
        entry.1 = now;

        self.update_session_memory(&s);

        // Learn personal bigram transition (`prev_surface` -> `(r, s)`)
        if let Some(prev_raw) = prev_surface {
            let prev = prev_raw.trim();
            if !prev.is_empty()
                && prev.chars().count() <= 24
                && !is_secret_like_string(prev)
                && prev != s
            {
                if self.bigrams.len() >= 512 && !self.bigrams.contains_key(prev) {
                    if let Some(evict_k) = self
                        .bigrams
                        .iter()
                        .min_by_key(|(_, list)| {
                            list.iter().map(|e| e.last_used_unix).max().unwrap_or(0)
                        })
                        .map(|(k, _)| k.clone())
                    {
                        self.bigrams.remove(&evict_k);
                    }
                }
                let list = self.bigrams.entry(prev.to_string()).or_default();
                if let Some(ex) = list.iter_mut().find(|e| e.reading == r && e.surface == s) {
                    ex.count = ex.count.saturating_add(1);
                    ex.last_used_unix = now;
                } else {
                    list.push(BigramEntry {
                        reading: r,
                        surface: s,
                        count: 1,
                        last_used_unix: now,
                    });
                    if list.len() > 16 {
                        list.sort_by_key(|e| std::cmp::Reverse((e.count, e.last_used_unix)));
                        list.truncate(16);
                    }
                }
            }
        }
        true
    }

    /// Shizuku-Duplex Rolling Auto-Compaction: extracts salient multi-char Kanji/Katakana/Latin
    /// topic terms from committed surfaces and keeps a compact bounded digest (max 16 terms)
    /// so proper nouns & technical terms mentioned minutes ago stay active in context!
    fn update_session_memory(&mut self, surface: &str) {
        self.session_seq = self.session_seq.saturating_add(1);
        let seq = self.session_seq;
        // Extract contiguous salient spans (Kanji/Katakana/ASCII-alnum >= 2 chars, <= 16 chars)
        let mut cur = String::new();
        let push_term = |term: &str, terms: &mut Vec<SessionTerm>| {
            let char_len = term.chars().count();
            if !(2..=16).contains(&char_len) || is_secret_like_string(term) {
                return;
            }
            // Skip pure numeric spans
            if term.chars().all(|c| c.is_ascii_digit() || ('０'..='９').contains(&c)) {
                return;
            }
            if let Some(ex) = terms.iter_mut().find(|t| t.surface == term) {
                ex.hits = ex.hits.saturating_add(1);
                ex.last_seq = seq;
            } else {
                terms.push(SessionTerm {
                    surface: term.to_string(),
                    hits: 1,
                    last_seq: seq,
                });
            }
        };
        for c in surface.chars() {
            let is_salient = ('\u{4E00}'..='\u{9FFF}').contains(&c)
                || ('\u{30A1}'..='\u{30F6}').contains(&c)
                || c == 'ー'
                || c.is_ascii_alphanumeric();
            if is_salient {
                cur.push(c);
            } else if !cur.is_empty() {
                push_term(&cur, &mut self.session_terms);
                cur.clear();
            }
        }
        if !cur.is_empty() {
            push_term(&cur, &mut self.session_terms);
        }
        // Auto-compact to top 16 most recent/salient terms
        if self.session_terms.len() > 16 {
            self.session_terms.sort_by_key(|t| {
                std::cmp::Reverse((t.last_seq.saturating_add(u64::from(t.hits) * 3), t.hits))
            });
            self.session_terms.truncate(16);
        }
    }

    /// Builds a compact, always-on contextual hint prefix (<36 chars) combining:
    ///   1. User-dictionary entries whose reading appears inside `reading` (so long sentences
    ///      containing user-dict proper nouns convert accurately on first try!), and
    ///   2. Compacted session topic terms not already present in `left_context`.
    ///
    /// Returns empty string when no hints apply (zero impact on standard/benchmark runs).
    pub fn build_context_hint_prefix(&self, reading: &str, left_context: &str) -> String {
        let mut hints: Vec<String> = Vec::new();
        // 1. User-dictionary substring hits inside the current reading (highest priority!)
        if !self.user_dict.is_empty() {
            let norm = normalize_hiragana(reading);
            let chars: Vec<char> = norm.chars().collect();
            let n = chars.len();
            for start in 0..n {
                for end in (start + 2)..=n.min(start + 20) {
                    let sub: String = chars[start..end].iter().collect();
                    if let Some(surfaces) = self.user_dict.get(&sub) {
                        if let Some(s) = surfaces.first() {
                            if !left_context.contains(s.as_str())
                                && !hints.iter().any(|h| h == s)
                            {
                                hints.push(s.clone());
                                if hints.len() >= 3 {
                                    break;
                                }
                            }
                        }
                    }
                }
                if hints.len() >= 3 {
                    break;
                }
            }
        }
        // 2. Top compacted session terms (only for longer readings >= 5 chars when left_context is
        //    short or empty, so short everyday words like `にかい` / `はし` are NEVER poisoned by
        //    unrelated katakana/ASCII terms from earlier sentences!)
        if reading.chars().count() >= 5
            && left_context.chars().count() < 24
            && !self.session_terms.is_empty()
            && hints.len() < 4
        {
            let mut sorted = self.session_terms.clone();
            sorted.sort_by_key(|t| {
                std::cmp::Reverse((t.last_seq.saturating_add(u64::from(t.hits) * 2), t.hits))
            });
            for t in sorted {
                if !left_context.contains(t.surface.as_str())
                    && !hints.iter().any(|h| h == &t.surface)
                {
                    hints.push(t.surface);
                    if hints.len() >= 4 {
                        break;
                    }
                }
            }
        }
        if hints.is_empty() {
            return String::new();
        }
        let mut out = String::new();
        for h in hints {
            if out.chars().count() + h.chars().count() + 1 > 34 {
                break;
            }
            if !out.is_empty() {
                out.push('、');
            }
            out.push_str(&h);
        }
        if !out.is_empty() {
            out.push('。');
        }
        out
    }

    /// Instant <0.1ms personal 2-word chain predictions conditioned on the tail of `left_context`.
    pub fn bigram_predictions(
        &self,
        left_context: &str,
        prefix_reading: &str,
        limit: usize,
    ) -> Vec<PersonalHit> {
        let p = normalize_hiragana(prefix_reading);
        let ctx = left_context.trim_end();
        if p.is_empty() || ctx.is_empty() || limit == 0 || self.bigrams.is_empty() {
            return Vec::new();
        }
        let mut out: Vec<PersonalHit> = Vec::new();
        for (prev, entries) in &self.bigrams {
            if ctx.ends_with(prev.as_str()) {
                for e in entries {
                    if e.reading.starts_with(&p) && !out.iter().any(|h| h.surface == e.surface) {
                        out.push(PersonalHit {
                            reading: e.reading.clone(),
                            surface: e.surface.clone(),
                            source: "personal_bigram",
                            boost: (4.6 + (e.count as f32).ln_1p() * 0.5).min(6.0),
                        });
                    }
                }
            }
        }
        out.sort_by(|a, b| b.boost.total_cmp(&a.boost));
        out.truncate(limit);
        out
    }

    /// Returns true if `(reading, surface)` is explicitly authorized by user dictionary or learned history.
    pub fn is_authorized_pair(&self, reading: &str, surface: &str) -> bool {
        let r = normalize_hiragana(reading);
        if let Some(list) = self.user_dict.get(&r) {
            if list.iter().any(|s| s == surface) {
                return true;
            }
        }
        self.history.contains_key(&(r, surface.to_string()))
    }

    /// Returns exact user-dictionary and learned-history matches for `reading`.
    pub fn exact_matches(&self, reading: &str) -> Vec<PersonalHit> {
        let r = normalize_hiragana(reading);
        let mut out = Vec::new();
        if let Some(list) = self.user_dict.get(&r) {
            for s in list {
                out.push(PersonalHit {
                    reading: r.clone(),
                    surface: s.clone(),
                    source: "user_dictionary",
                    boost: 4.5,
                });
            }
        }
        let mut hist_hits: Vec<(&String, u32, u64)> = self
            .history
            .iter()
            .filter(|((hr, _), _)| hr == &r)
            .map(|((_, hs), &(cnt, ts))| (hs, cnt, ts))
            .collect();
        hist_hits.sort_by_key(|&(_, cnt, ts)| std::cmp::Reverse((cnt, ts)));
        for (surf, cnt, _) in hist_hits {
            if !out.iter().any(|h| &h.surface == surf) {
                out.push(PersonalHit {
                    reading: r.clone(),
                    surface: surf.clone(),
                    source: "personal_history",
                    boost: (1.5 + (cnt as f32).ln_1p()).min(4.0),
                });
            }
        }
        out
    }

    /// Fast prefix predictions from user dictionary + learned commits (instant <0.5ms response).
    pub fn prefix_predictions(&self, prefix_reading: &str, limit: usize) -> Vec<PersonalHit> {
        let p = normalize_hiragana(prefix_reading);
        if p.is_empty() || limit == 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        for (r, surfaces) in &self.user_dict {
            if r.starts_with(&p) {
                for s in surfaces {
                    out.push(PersonalHit {
                        reading: r.clone(),
                        surface: s.clone(),
                        source: "user_dictionary",
                        boost: 4.5 - (r.len().saturating_sub(p.len()) as f32) * 0.05,
                    });
                }
            }
        }
        let mut hist: Vec<(&String, &String, u32, u64)> = self
            .history
            .iter()
            .filter(|((r, _), _)| r.starts_with(&p))
            .map(|((r, s), &(c, ts))| (r, s, c, ts))
            .collect();
        hist.sort_by_key(|&(_, _, c, ts)| std::cmp::Reverse((c, ts)));
        for (r, s, c, _) in hist {
            if !out.iter().any(|h| &h.surface == s) {
                out.push(PersonalHit {
                    reading: r.clone(),
                    surface: s.clone(),
                    source: "personal_history",
                    boost: (2.0 + (c as f32).ln_1p()).min(4.2),
                });
            }
        }
        out.sort_by(|a, b| b.boost.total_cmp(&a.boost));
        out.truncate(limit);
        out
    }

    /// Returns all `(reading, surface)` spans from user dict/history that match substrings of `reading`.
    pub fn substring_matches(&self, reading: &str) -> Vec<(usize, usize, String, f32)> {
        let norm = normalize_hiragana(reading);
        let chars: Vec<char> = norm.chars().collect();
        let n = chars.len();
        let mut spans = Vec::new();
        if n == 0 || (self.user_dict.is_empty() && self.history.is_empty()) {
            return spans;
        }
        for start in 0..n {
            for end in (start + 1)..=n.min(start + 24) {
                let sub: String = chars[start..end].iter().collect();
                for hit in self.exact_matches(&sub) {
                    spans.push((start, end, hit.surface, hit.boost));
                }
            }
        }
        spans
    }

    /// Removes a specific `(reading, surface)` entry from personal history and bigram predictions.
    /// Returns `true` if any entry was removed.
    pub fn remove_history_entry(&mut self, reading: &str, surface: &str) -> bool {
        let r = normalize_hiragana(reading);
        let removed_hist = self.history.remove(&(r.clone(), surface.to_string())).is_some();
        let mut removed_bg = false;
        self.bigrams.retain(|_, entries| {
            let before = entries.len();
            entries.retain(|e| !(e.reading == r && e.surface == surface));
            if entries.len() != before {
                removed_bg = true;
            }
            !entries.is_empty()
        });
        removed_hist || removed_bg
    }
}
