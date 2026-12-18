//! Fast <0.5ms personalization & predictive index (100% local, strict secret exclusion).
use crate::typo::normalize_hiragana;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_ENTRY_CHARS: usize = 64;
const FRECENCY_HALF_LIFE_SECS: f32 = 1_209_600.0; // 14 days

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BigramRecord {
    pub prev_surface: String,
    pub reading: String,
    pub surface: String,
    pub count: u32,
    #[serde(default)]
    pub last_used_unix: u64,
}

fn current_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Computes a time-decayed Frecency score (`ln(1 + count) * recency_weight`).
/// Higher values indicate more frequent and/or more recently used entries.
pub fn frecency_score(count: u32, last_used_unix: u64, now_unix: u64) -> f32 {
    if count == 0 {
        return 0.0;
    }
    let recency_weight = if last_used_unix == 0 {
        0.25
    } else {
        let age_secs = now_unix.saturating_sub(last_used_unix) as f32;
        let decay = 0.5_f32.powf(age_secs / FRECENCY_HALF_LIFE_SECS);
        0.35 + 0.65 * decay
    };
    (count as f32).ln_1p() * recency_weight
}

/// Returns `true` when `surface` ends a sentence or contains a line break,
/// meaning consecutive bigram chains and zero-query predictions should reset.
pub fn should_break_chain(surface: &str) -> bool {
    let trimmed = surface.trim_end();
    if trimmed.is_empty() || surface.contains('\n') || surface.contains('\r') {
        return true;
    }
    trimmed.ends_with(['。', '！', '？', '!', '?', '.', '．', '…'])
}

pub fn can_trigger_zero_query(left_context: &str) -> bool {
    let Some(last) = left_context.chars().next_back() else {
        return false;
    };
    if last.is_whitespace()
        || matches!(
            last,
            '「' | '『' | '（' | '(' | '[' | '{' | '【' | '〈' | '《'
        )
    {
        return false;
    }
    !should_break_chain(left_context)
}

const BUILTIN_FOLLOWUPS: &[(&str, &[&str])] = &[
    (
        "お世話になっております",
        &[
            "ご連絡ありがとうございます",
            "確認いたしました",
            "よろしくお願いいたします",
        ],
    ),
    (
        "お疲れ様です",
        &[
            "よろしくお願いいたします",
            "確認しました",
            "ありがとうございます",
        ],
    ),
    (
        "お疲れさまです",
        &[
            "よろしくお願いいたします",
            "確認しました",
            "ありがとうございます",
        ],
    ),
    (
        "おつかれさまです",
        &[
            "よろしくお願いいたします",
            "確認しました",
            "ありがとうございます",
        ],
    ),
    (
        "ありがとうございました",
        &["引き続きよろしくお願いいたします", "またよろしくお願いいたします"],
    ),
    (
        "ありがとうございます",
        &["よろしくお願いいたします", "確認いたします", "助かります"],
    ),
    ("ありがとう", &["ございます", "ございました"]),
    ("よろしく", &["お願いいたします", "お願いします"]),
    ("承知", &["いたしました", "しました"]),
    ("かしこまり", &["ました"]),
    ("了解", &["しました", "いたしました", "です"]),
    ("ご確認", &["ありがとうございます", "よろしくお願いいたします", "いたしました"]),
    ("確認", &["しました", "いたしました", "お願いします"]),
    (
        "ご連絡",
        &["ありがとうございます", "いたします", "お待ちしております"],
    ),
    (
        "ご対応",
        &[
            "ありがとうございます",
            "お願いいたします",
            "いただきありがとうございました",
        ],
    ),
    ("ご協力", &["ありがとうございます", "よろしくお願いいたします"]),
    ("ご検討", &["よろしくお願いいたします", "いただけますと幸いです"]),
    ("ご教示", &["いただけますと幸いです", "よろしくお願いいたします"]),
    ("ご案内", &["ありがとうございます", "いたします"]),
    ("ご了承", &["くださいませ", "ください", "のほどよろしくお願いいたします"]),
    ("申し訳", &["ございません", "ありません"]),
    ("すみませんが", &["よろしくお願いいたします", "ご確認いただけますか"]),
    ("すみません", &["ありがとうございます", "よろしくお願いいたします", "確認します"]),
    ("失礼", &["いたします", "しました"]),
    ("恐れ入りますが", &["よろしくお願いいたします", "ご確認をお願いいたします"]),
    ("恐れ入り", &["ますが", "ます"]),
    (
        "お忙しいところ",
        &["恐れ入りますが", "ありがとうございます", "申し訳ございません"],
    ),
    ("お手数ですが", &["よろしくお願いいたします", "ご確認をお願いいたします"]),
    ("お手数", &["をおかけしますが", "ですがよろしくお願いいたします"]),
    ("お待たせ", &["しました", "いたしました"]),
    (
        "お時間",
        &["いただきありがとうございました", "のあるときにご確認ください"],
    ),
    ("引き続き", &["よろしくお願いいたします", "よろしくお願いします"]),
    ("以上", &["よろしくお願いいたします", "よろしくお願いします", "です"]),
    ("お願い", &["いたします", "します"]),
    ("問題", &["ありません", "ございません", "ないと思います"]),
    ("大丈夫", &["です", "でしょうか", "だと思います"]),
    ("念のため", &["確認します", "共有します", "確認いたしました"]),
    ("取り急ぎ", &["ご連絡いたします", "共有します", "ご報告まで"]),
    ("本日", &["もよろしくお願いいたします", "はありがとうございます", "中に確認します"]),
    ("明日", &["よろしくお願いします", "もよろしくお願いします", "確認します"]),
    ("今週", &["もよろしくお願いいたします", "中に確認します"]),
    ("来週", &["よろしくお願いいたします", "予定を確認します"]),
    ("また", &["よろしくお願いします", "ご連絡いたします"]),
    ("それでは", &["よろしくお願いいたします", "失礼いたします"]),
    ("では", &["よろしくお願いします", "また"]),
    ("いつも", &["ありがとうございます", "お世話になっております"]),
    ("こちら", &["こそよろしくお願いいたします", "で確認します", "で対応します"]),
    ("そちら", &["で確認いただけますか", "でよろしくお願いいたします"]),
    ("ちなみに", &["ですが", "その件ですが"]),
    ("なお", &["今回の件ですが", "詳細は"]),
    ("ただ", &["いま確認中です", "一点だけ"]),
    ("現在", &["確認中です", "対応中です"]),
    ("すでに", &["対応済みです", "確認済みです"]),
    ("一旦", &["確認します", "共有します", "これで進めます"]),
    ("まずは", &["確認します", "試してみます"]),
    ("これから", &["確認します", "対応します"]),
    ("そろそろ", &["始めましょうか", "失礼します"]),
    ("なるほど", &["そういうことですね", "理解しました"]),
    ("たしかに", &["そうですね", "その通りです"]),
    ("もし", &["よろしければ", "可能でしたら", "問題なければ"]),
    ("おそらく", &["大丈夫だと思います", "問題ないと思います"]),
    ("おっしゃる", &["通りです"]),
];

/// Returns lightweight built-in Japanese follow-up suggestions matching the longest suffix of
/// `left_context` (used as a Day-1 fallback below personal learned bigrams).
pub fn builtin_followup_predictions(left_context: &str) -> Vec<&'static str> {
    if !can_trigger_zero_query(left_context) {
        return Vec::new();
    }
    let mut best: Option<(usize, &'static [&'static str])> = None;
    for &(trigger, replies) in BUILTIN_FOLLOWUPS {
        if left_context.ends_with(trigger) {
            let len = trigger.chars().count();
            if best.is_none_or(|(best_len, _)| len > best_len) {
                best = Some((len, replies));
            }
        }
    }
    best.map(|(_, replies)| replies.to_vec()).unwrap_or_default()
}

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

#[derive(Clone, Default)]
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
}

impl PersonalIndex {
    pub fn new(capacity: usize) -> Self {
        Self {
            history: HashMap::with_capacity(capacity.min(5000)),
            ..Self::default()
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
        self.clear_session_context();
    }

    pub fn clear_session_context(&mut self) {
        self.session_terms.clear();
        self.session_seq = 0;
    }

    /// Loading a snapshot must not populate the current session's context.
    pub fn replace_history_entries(
        &mut self,
        entries: &[(String, String, u32, u64)],
        capacity: usize,
    ) {
        self.clear_history();
        self.history.reserve(entries.len().min(capacity));
        for (reading, surface, count, ts) in entries {
            self.set_word(reading, surface, *count, *ts);
        }
    }

    fn set_word(&mut self, reading: &str, surface: &str, count: u32, last_used_unix: u64) -> bool {
        if count == 0 || is_secret_like_string(reading) || is_secret_like_string(surface) {
            return false;
        }
        let pair = (normalize_hiragana(reading), surface.trim().to_string());
        let value = (count, last_used_unix);
        self.history.insert(pair, value) != Some(value)
    }

    /// The learning store owns counts and eviction. A repeated projection changes nothing.
    pub fn apply_learned_word(
        &mut self,
        reading: &str,
        surface: &str,
        count: u32,
        last_used_unix: u64,
    ) {
        if self.set_word(reading, surface, count, last_used_unix) {
            self.update_session_memory(surface.trim());
        }
    }

    pub fn replace_bigram_entries(&mut self, records: &[BigramRecord]) {
        self.bigrams.clear();
        for record in records {
            self.apply_learned_link(record);
        }
    }

    pub fn apply_learned_link(&mut self, record: &BigramRecord) {
        let prev = record.prev_surface.trim();
        let surface = record.surface.trim();
        if record.count == 0
            || is_secret_like_string(&record.prev_surface)
            || is_secret_like_string(&record.reading)
            || is_secret_like_string(&record.surface)
            || prev.chars().count() > 24
            || should_break_chain(&record.prev_surface)
            || prev == surface
        {
            return;
        }
        let entry = BigramEntry {
            reading: normalize_hiragana(&record.reading),
            surface: surface.to_string(),
            count: record.count,
            last_used_unix: record.last_used_unix,
        };
        let list = self.bigrams.entry(prev.to_string()).or_default();
        if let Some(old) = list
            .iter_mut()
            .find(|old| old.reading == entry.reading && old.surface == surface)
        {
            *old = entry;
        } else {
            list.push(entry);
        }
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
    pub fn context_predictions(
        &self,
        left_context: &str,
        prefix_reading: &str,
        limit: usize,
    ) -> Vec<PersonalHit> {
        let p = normalize_hiragana(prefix_reading);
        let ctx = left_context.trim_end();
        if p.is_empty() || ctx.is_empty() || limit == 0 {
            return Vec::new();
        }
        let now = current_unix();
        let mut out: Vec<PersonalHit> = Vec::new();
        for (prev, entries) in &self.bigrams {
            if !should_break_chain(prev) && ctx.ends_with(prev.as_str()) {
                for e in entries {
                    if e.reading.starts_with(&p) && !out.iter().any(|h| h.surface == e.surface) {
                        let f = frecency_score(e.count, e.last_used_unix, now);
                        out.push(PersonalHit {
                            reading: e.reading.clone(),
                            surface: e.surface.clone(),
                            source: "personal_bigram",
                            boost: (4.2 + f * 0.55).min(6.0),
                        });
                    }
                }
            }
        }
        // Complete learned nouns only when a built-in reply licenses the polite form.
        // Match before prefix truncation so unrelated dictionary prefixes cannot hide it.
        for reply in builtin_followup_predictions(ctx) {
            let Some(noun) = ["いたしました", "いたします", "しました", "します"]
                .iter().find_map(|suffix| reply.strip_suffix(suffix)) else { continue };
            for ((reading, word), &(count, last)) in &self.history {
                if word == noun && reading.starts_with(&p) {
                    let surface = format!("{noun}します");
                    if !out.iter().any(|hit| hit.surface == surface) {
                        out.push(PersonalHit {
                            reading: format!("{reading}します"),
                            surface,
                            source: "personal_compound",
                            boost: (4.2 + frecency_score(count, last, now) * 0.55).min(6.0),
                        });
                    }
                    break;
                }
            }
        }
        out.sort_by(|a, b| b.boost.total_cmp(&a.boost));
        out.truncate(limit);
        out
    }

    /// Zero-query next-phrase predictions immediately after committing a word/clause (`<0.1ms`).
    /// Ranks personal Frecency-weighted bigram chains first, then falls back to lightweight
    /// built-in Japanese follow-ups when slots remain.
    pub fn zero_query_predictions(&self, left_context: &str, limit: usize) -> Vec<PersonalHit> {
        if limit == 0 || !can_trigger_zero_query(left_context) {
            return Vec::new();
        }
        let now = current_unix();
        let mut candidates: Vec<PersonalHit> = Vec::new();
        for (prev, entries) in &self.bigrams {
            if !should_break_chain(prev) && left_context.ends_with(prev.as_str()) {
                let match_bonus = (prev.chars().count().min(12) as f32) * 0.25;
                for e in entries {
                    let freq = frecency_score(e.count, e.last_used_unix, now);
                    let boost = (4.8 + match_bonus + freq * 0.55).min(7.5);
                    if let Some(ex) = candidates.iter_mut().find(|h| h.surface == e.surface) {
                        if boost > ex.boost {
                            ex.boost = boost;
                            ex.reading = e.reading.clone();
                        }
                    } else {
                        candidates.push(PersonalHit {
                            reading: e.reading.clone(),
                            surface: e.surface.clone(),
                            source: "personal_zero_query",
                            boost,
                        });
                    }
                }
            }
        }
        candidates.sort_by(|a, b| b.boost.total_cmp(&a.boost));
        candidates.truncate(limit);

        if candidates.len() < limit {
            for (idx, surf) in builtin_followup_predictions(left_context)
                .into_iter()
                .enumerate()
            {
                if candidates.len() >= limit {
                    break;
                }
                if !candidates.iter().any(|h| h.surface == surf) {
                    candidates.push(PersonalHit {
                        reading: String::new(),
                        surface: surf.to_string(),
                        source: "builtin_followup",
                        boost: (3.0 - (idx as f32) * 0.1).max(1.0),
                    });
                }
            }
        }
        candidates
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
        let now = current_unix();
        let mut hist_hits: Vec<(&String, u32, u64)> = self
            .history
            .iter()
            .filter(|((hr, _), _)| hr == &r)
            .map(|((_, hs), &(cnt, ts))| (hs, cnt, ts))
            .collect();
        hist_hits.sort_by(|&(_, ca, tsa), &(_, cb, tsb)| {
            frecency_score(cb, tsb, now)
                .total_cmp(&frecency_score(ca, tsa, now))
                .then_with(|| (cb, tsb).cmp(&(ca, tsa)))
        });
        for (surf, cnt, ts) in hist_hits {
            if !out.iter().any(|h| &h.surface == surf) {
                let f = frecency_score(cnt, ts, now);
                out.push(PersonalHit {
                    reading: r.clone(),
                    surface: surf.clone(),
                    source: "personal_history",
                    boost: (1.4 + f * 0.85).min(4.0),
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
        let now = current_unix();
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
        hist.sort_by(|&(_, _, ca, tsa), &(_, _, cb, tsb)| {
            frecency_score(cb, tsb, now)
                .total_cmp(&frecency_score(ca, tsa, now))
                .then_with(|| (cb, tsb).cmp(&(ca, tsa)))
        });
        for (r, s, c, ts) in hist {
            if !out.iter().any(|h| &h.surface == s) {
                let f = frecency_score(c, ts, now);
                out.push(PersonalHit {
                    reading: r.clone(),
                    surface: s.clone(),
                    source: "personal_history",
                    boost: (1.8 + f * 0.85).min(4.2),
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_capacity_does_not_discard_authenticated_entries() {
        let entries: Vec<_> = (0..120)
            .map(|i| ("ことば".to_string(), format!("単語{i}"), 1, 0))
            .collect();
        let mut idx = PersonalIndex::new(100);
        idx.replace_history_entries(&entries, 100);
        assert_eq!(idx.exact_matches("ことば").len(), entries.len());
        let links: Vec<_> = entries.iter().map(|(r, s, _, _)| link("前", r, s)).collect();
        idx.replace_bigram_entries(&links);
        assert_eq!(
            idx.context_predictions("前", "こ", entries.len()).len(),
            links.len()
        );
    }

    #[test]
    fn frecency_prioritizes_recent_entries_over_stale_ones() {
        let now = 1_800_000_000u64;
        let fresh = frecency_score(2, now - 60, now);
        let stale = frecency_score(5, now - 60 * 86_400, now);
        assert!(fresh > stale, "fresh={fresh} should beat stale={stale}");

        let mut idx = PersonalIndex::new(200);
        idx.replace_history_entries(
            &[
                ("きしゃ".into(), "貴社".into(), 6, now - 90 * 86_400),
                ("きしゃ".into(), "記者".into(), 2, now - 120),
            ],
            200,
        );
        let hits = idx.exact_matches("きしゃ");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].surface, "記者");
    }

    fn link(prev: &str, reading: &str, surface: &str) -> BigramRecord {
        BigramRecord {
            prev_surface: prev.into(),
            reading: reading.into(),
            surface: surface.into(),
            count: 1,
            last_used_unix: current_unix(),
        }
    }

    #[test]
    fn snapshot_and_delta_filter_secrets_and_sentence_boundaries() {
        let records = [
            link("お疲れ様です", "かくにん", "確認"),
            link("終わりました。", "つぎ", "次"),
            link("P@ssw0rd!", "ひみつ", "秘密"),
            link("sk-secret123", "てすと", "テスト"),
            link("改行\nあり", "てすと", "テスト"),
        ];
        let mut idx = PersonalIndex::new(200);
        for record in &records {
            idx.apply_learned_link(record);
        }
        assert_eq!(idx.bigrams.len(), 1);
        idx.replace_bigram_entries(&records);
        assert_eq!(idx.bigrams.len(), 1);
        assert_eq!(
            idx.context_predictions("お疲れ様です", "か", 1)[0].surface,
            "確認"
        );
    }

    #[test]
    fn repeated_absolute_counts_match_a_fresh_snapshot_without_inventing_links() {
        let mut idx = PersonalIndex::new(200);
        idx.apply_learned_word("きょう", "今日", 1, 0);
        idx.apply_learned_word("アシタ", "明日", 5, 0);
        assert!(idx.context_predictions("今日", "あ", 1).is_empty());
        let mut record = link("今日", "アシタ", "明日");
        record.last_used_unix = 0;
        record.count = 5;
        idx.apply_learned_link(&record);
        record.count = 2;
        for _ in 0..2 {
            idx.apply_learned_word("あした", "明日", 2, 0);
            idx.apply_learned_link(&record);
        }
        let mut snapshot = PersonalIndex::new(200);
        snapshot.replace_history_entries(&[("あした".into(), "明日".into(), 2, 0)], 200);
        snapshot.replace_bigram_entries(&[record]);
        assert_eq!(
            idx.exact_matches("あした")[0].boost,
            snapshot.exact_matches("あした")[0].boost
        );
        assert_eq!(
            idx.context_predictions("今日", "あ", 1)[0].boost,
            snapshot.context_predictions("今日", "あ", 1)[0].boost
        );
        assert!(snapshot
            .build_context_hint_prefix("てすとです", "")
            .is_empty());
    }

    #[test]
    fn zero_query_ranks_personal_ahead_of_builtin_and_guards_boundaries() {
        let mut idx = PersonalIndex::new(200);
        // Day-1 cold start: built-in follow-up works immediately
        let day1 = idx.zero_query_predictions("お疲れ様です", 4);
        assert_eq!(
            day1.first().map(|h| h.surface.as_str()),
            Some("よろしくお願いいたします")
        );
        assert_eq!(day1[0].source, "builtin_followup");

        // Personal learned chain outranks built-in fallback
        idx.apply_learned_link(&link(
            "お疲れ様です",
            "おせわになります",
            "お世話になります",
        ));
        let personalized = idx.zero_query_predictions("お疲れ様です", 4);
        assert_eq!(
            personalized.first().map(|h| h.surface.as_str()),
            Some("お世話になります")
        );
        assert_eq!(personalized[0].source, "personal_zero_query");
        assert!(personalized.iter().any(|h| h.surface == "よろしくお願いいたします"));

        // Boundary guards: empty, trailing space/newline, opening bracket, sentence-end punctuation
        for ctx in [
            "",
            "お疲れ様です ",
            "お疲れ様です\n",
            "お疲れ様です。",
            "お疲れ様です！",
            "お疲れ様です？",
            "「",
        ] {
            assert!(
                idx.zero_query_predictions(ctx, 4).is_empty(),
                "expected empty zero-query for {ctx:?}"
            );
        }
    }
}
