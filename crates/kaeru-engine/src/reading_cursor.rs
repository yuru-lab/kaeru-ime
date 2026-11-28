//! Monotonic Character-Level Reading Alignment Automaton (`ReadingAligner`).
//!
//! Used in two ways:
//! 1. **Strategy B (Mid-Decoding Cursor)**: Advances step-by-step on top-K tokens during
//!    beam search, killing reading hallucinations (`やきかき -> 下記`, `きもの -> 履物`)
//!    on the exact token where misalignment occurs.
//! 2. **Strategy H (Post-Hoc Alignment & Verification)**: Scores/verifies complete surfaces
//!    with bounded controlled typo tolerance (`EditKind` penalties).
use crate::lexicon::KanjiReadingsTable;
use crate::personal::PersonalIndex;
use crate::typo::{
    is_dakuten_pair, is_particle_or_slip_pair, is_small_kana_pair, normalize_hiragana,
    rendaku_variants, EditKind,
};
use std::collections::HashMap;

#[inline]
pub fn is_kanji(c: char) -> bool {
    let o = c as u32;
    (0x4E00..=0x9FFF).contains(&o) || (0x3400..=0x4DBF).contains(&o)
}

#[inline]
fn is_hiragana(c: char) -> bool {
    let o = c as u32;
    (0x3041..=0x3096).contains(&o)
}

#[inline]
fn is_katakana(c: char) -> bool {
    let o = c as u32;
    (0x30A1..=0x30F6).contains(&o)
}

#[inline]
fn kana_to_hira(c: char) -> char {
    let o = c as u32;
    if (0x30A1..=0x30F6).contains(&o) {
        char::from_u32(o - 0x60).unwrap_or(c)
    } else {
        c
    }
}

#[inline]
fn normalize_width(c: char) -> char {
    let o = c as u32;
    // Fullwidth ASCII !..~ -> halfwidth
    if (0xFF01..=0xFF5E).contains(&o) {
        char::from_u32(o - 0xFEE0).unwrap_or(c)
    } else if c == '　' {
        ' '
    } else {
        c
    }
}

/// Allowed all-lowercase ASCII tokens when aligning against non-ASCII hiragana readings
/// (SI units & common lowercase-prefixed brands like `km`, `cm`, `kg`, `ms`, `gb`, `iOS` -> `i` start).
/// Prevents bilingual English subwords like `men` (`めん`) or `le` (`れ`) from hijacking Japanese beams!
#[inline]
fn is_allowed_lowercase_ascii_for_kana(s: &str) -> bool {
    matches!(
        s,
        "km" | "cm"
            | "mm"
            | "kg"
            | "mg"
            | "ml"
            | "cc"
            | "ms"
            | "kb"
            | "mb"
            | "gb"
            | "tb"
            | "hz"
            | "khz"
            | "mhz"
            | "ghz"
            | "km/h"
            | "m/s"
            | "dpi"
            | "fps"
            | "bps"
            | "wifi"
            | "wi-fi"
    )
}

/// Standard Japanese kana pronunciations for uppercase Latin letters (`A..Z` / `Ａ..Ｚ`)
/// and digits (`0..9` / `０..９`). Allows genuine acronyms & alphanumerics (`API`, `MI6`, `Z`, `Tシャツ`, `QR`)
/// without falsely blocking them as hallucinations, while keeping lowercase English subwords blocked.
#[inline]
fn uppercase_ascii_or_digit_readings(ch: char) -> &'static [&'static str] {
    match normalize_width(ch) {
        'A' => &["えー", "えい"],
        'B' => &["びー"],
        'C' => &["しー"],
        'D' => &["でぃー", "でー"],
        'E' => &["いー"],
        'F' => &["えふ"],
        'G' => &["じー"],
        'H' => &["えいち", "えっち"],
        'I' => &["あい"],
        'J' => &["じぇー", "じぇい"],
        'K' => &["けー", "けい"],
        'L' => &["える"],
        'M' => &["えむ"],
        'N' => &["えぬ", "ん"],
        'O' => &["おー", "おう"],
        'P' => &["ぴー"],
        'Q' => &["きゅー"],
        'R' => &["あーる"],
        'S' => &["えす"],
        'T' => &["てぃー", "てー"],
        'U' => &["ゆー"],
        'V' => &["ぶい", "ヴぃ"],
        'W' => &["だぶりゅー", "だぶりゅ"],
        'X' => &["えっくす"],
        'Y' => &["わい"],
        'Z' => &["ぜっと", "ぜーた", "ずぃー"],
        '0' => &["ぜろ", "れい", "まる"],
        '1' => &["いち", "いっ", "ひと", "わん"],
        '2' => &["に", "にー", "ふた", "つー"],
        '3' => &["さん", "み", "みっ", "すりー"],
        '4' => &["よん", "し", "よ", "よっ", "ふぉー"],
        '5' => &["ご", "いつ", "ふぁいぶ"],
        '6' => &["ろく", "ろっ", "む", "むっ", "しっくす"],
        '7' => &["なな", "しち", "なの", "せぶん"],
        '8' => &["はち", "はっ", "や", "やっ", "よう", "えいと"],
        '9' => &["きゅう", "く", "ここの", "ないん"],
        _ => &[],
    }
}

/// Returns true if `s` is an all-lowercase ASCII string that should NOT match non-ASCII kana readings.
#[inline]
fn blocked_lowercase_ascii_for_kana(s: &str, reading_ch: char) -> bool {
    !reading_ch.is_ascii()
        && !s.is_empty()
        && s.bytes().all(|b| b.is_ascii_lowercase())
        && !is_allowed_lowercase_ascii_for_kana(s)
}

/// A single active frontier state inside the reading cursor automaton.
#[derive(Clone, Debug, PartialEq)]
pub struct CursorPoint {
    /// Current consumed position in `reading_chars` (0..=N).
    pub pos: usize,
    /// Number of controlled typo edits used so far.
    pub typo_edits: u8,
    /// Cumulative edit penalty (0.0 for exact alignment).
    pub penalty: f32,
    /// Pending multi-char surface buffer (e.g. "牡" waiting for "蠣", or "Git" waiting for "Hub").
    pub pending: String,
    /// Previous kanji character (for `々` repetition matching).
    pub prev_kanji: Option<char>,
}

/// Set of active frontier states for a beam prefix (deduplicated by `(pos, pending)` keeping min penalty).
#[derive(Clone, Debug, Default)]
pub struct CursorState {
    pub points: Vec<CursorPoint>,
}

impl CursorState {
    pub fn initial() -> Self {
        Self {
            points: vec![CursorPoint {
                pos: 0,
                typo_edits: 0,
                penalty: 0.0,
                pending: String::new(),
                prev_kanji: None,
            }],
        }
    }

    pub fn is_alive(&self) -> bool {
        !self.points.is_empty()
    }

    /// Returns the best (lowest) penalty among states that have consumed ALL reading chars with empty pending.
    pub fn complete_penalty(&self, reading_len: usize) -> Option<(u8, f32)> {
        let mut best: Option<(u8, f32)> = None;
        for p in &self.points {
            if p.pos == reading_len && p.pending.is_empty() {
                match best {
                    None => best = Some((p.typo_edits, p.penalty)),
                    Some((_, bp)) if p.penalty < bp => best = Some((p.typo_edits, p.penalty)),
                    _ => {}
                }
            }
        }
        best
    }

    pub fn max_pos(&self) -> usize {
        self.points.iter().map(|p| p.pos).max().unwrap_or(0)
    }

    pub fn min_penalty(&self) -> f32 {
        self.points
            .iter()
            .map(|p| p.penalty)
            .fold(f32::INFINITY, f32::min)
    }

    fn prune(&mut self) {
        if self.points.len() <= 1 {
            return;
        }
        let mut best: HashMap<(usize, String), CursorPoint> = HashMap::new();
        for pt in self.points.drain(..) {
            let key = (pt.pos, pt.pending.clone());
            match best.get(&key) {
                Some(old) if old.penalty <= pt.penalty => {}
                _ => {
                    best.insert(key, pt);
                }
            }
        }
        let mut vals: Vec<CursorPoint> = best.into_values().collect();
        vals.sort_by(|a, b| {
            a.penalty
                .total_cmp(&b.penalty)
                .then_with(|| b.pos.cmp(&a.pos))
        });
        vals.truncate(24);
        self.points = vals;
    }
}

#[derive(Clone, Debug)]
pub struct AlignmentReport {
    pub complete: bool,
    pub typo_edits: u8,
    pub penalty: f32,
    pub max_consumed_chars: usize,
    pub total_reading_chars: usize,
}

pub struct ReadingAligner<'a> {
    kanji: &'a KanjiReadingsTable,
    personal: Option<&'a PersonalIndex>,
}

impl<'a> ReadingAligner<'a> {
    pub fn new(kanji: &'a KanjiReadingsTable, personal: Option<&'a PersonalIndex>) -> Self {
        Self { kanji, personal }
    }

    /// Verifies a complete candidate surface against `reading`.
    pub fn verify_surface(
        &self,
        reading: &str,
        surface: &str,
        max_typos: u8,
    ) -> AlignmentReport {
        let norm = normalize_hiragana(reading);
        let rchars: Vec<char> = norm.chars().collect();
        if rchars.is_empty() {
            return AlignmentReport {
                complete: surface.is_empty(),
                typo_edits: 0,
                penalty: 0.0,
                max_consumed_chars: 0,
                total_reading_chars: 0,
            };
        }
        if let Some(p) = self.personal {
            if p.is_authorized_pair(&norm, surface) {
                return AlignmentReport {
                    complete: true,
                    typo_edits: 0,
                    penalty: 0.0,
                    max_consumed_chars: rchars.len(),
                    total_reading_chars: rchars.len(),
                };
            }
        }
        let state = self.advance(&rchars, &CursorState::initial(), surface, max_typos);
        if let Some((edits, pen)) = state.complete_penalty(rchars.len()) {
            AlignmentReport {
                complete: true,
                typo_edits: edits,
                penalty: pen,
                max_consumed_chars: rchars.len(),
                total_reading_chars: rchars.len(),
            }
        } else {
            AlignmentReport {
                complete: false,
                typo_edits: max_typos,
                penalty: f32::INFINITY,
                max_consumed_chars: state.max_pos(),
                total_reading_chars: rchars.len(),
            }
        }
    }

    /// Advances a cursor state by one emitted piece (1 or more chars, e.g. a single BPE/char token).
    pub fn advance(
        &self,
        rchars: &[char],
        state: &CursorState,
        piece: &str,
        max_typos: u8,
    ) -> CursorState {
        let mut cur = state.clone();
        for ch in piece.chars() {
            cur = self.advance_char(rchars, &cur, ch, max_typos);
            if !cur.is_alive() {
                break;
            }
        }
        cur
    }

    fn advance_char(
        &self,
        rchars: &[char],
        state: &CursorState,
        ch: char,
        max_typos: u8,
    ) -> CursorState {
        // Reject emojis & control chars immediately (hard anti-hallucination rule)
        if ch.is_control() || (ch as u32) >= 0x1F000 {
            return CursorState::default();
        }
        let mut next = CursorState::default();
        for pt in &state.points {
            self.step_point(rchars, pt, ch, max_typos, &mut next.points);
        }
        next.prune();
        next
    }

    fn step_point(
        &self,
        rchars: &[char],
        pt: &CursorPoint,
        ch: char,
        max_typos: u8,
        out: &mut Vec<CursorPoint>,
    ) {
        let n = rchars.len();

        // Path 1: Extend pending multi-char buffer (e.g., 牡 + 蠣 -> 牡蠣 = かき, or Git + H + u + b)
        if !pt.pending.is_empty() {
            if pt.pending.chars().count() < 12 {
                let mut combined = pt.pending.clone();
                combined.push(ch);
                // Check multi_readings exact match (blocking spurious lowercase English subwords like
                // `men` / `le` from hijacking Japanese hiragana beams in bilingual 36k models!)
                let allow_multi = pt.pos >= n
                    || !blocked_lowercase_ascii_for_kana(&combined, rchars[pt.pos]);
                if allow_multi {
                    for mr in self.kanji.multi_readings(&combined) {
                        let mchars: Vec<char> = mr.chars().collect();
                        for (end_pos, extra_edits, extra_pen) in
                            match_reading_slice(rchars, pt.pos, &mchars, max_typos - pt.typo_edits)
                        {
                            out.push(CursorPoint {
                                pos: end_pos,
                                typo_edits: pt.typo_edits + extra_edits,
                                penalty: pt.penalty + extra_pen,
                                pending: String::new(),
                                prev_kanji: if is_kanji(ch) { Some(ch) } else { pt.prev_kanji },
                            });
                        }
                    }
                }
                // Check digits/numbers accumulated in pending (e.g. "300" / "３００")
                if combined.chars().all(|c| normalize_width(c).is_ascii_digit()) {
                    for num_r in number_readings(&combined) {
                        let mchars: Vec<char> = num_r.chars().collect();
                        for (end_pos, extra_edits, extra_pen) in
                            match_reading_slice(rchars, pt.pos, &mchars, max_typos - pt.typo_edits)
                        {
                            out.push(CursorPoint {
                                pos: end_pos,
                                typo_edits: pt.typo_edits + extra_edits,
                                penalty: pt.penalty + extra_pen,
                                pending: String::new(),
                                prev_kanji: None,
                            });
                        }
                    }
                    if combined.len() < 8 && pt.pos < n {
                        out.push(CursorPoint {
                            pos: pt.pos,
                            typo_edits: pt.typo_edits,
                            penalty: pt.penalty,
                            pending: combined.clone(),
                            prev_kanji: None,
                        });
                    }
                }
                // Keep pending alive if a longer multi-char entry exists in table
                if self.kanji.has_longer_multi_prefix(&combined) {
                    out.push(CursorPoint {
                        pos: pt.pos,
                        typo_edits: pt.typo_edits,
                        penalty: pt.penalty,
                        pending: combined,
                        prev_kanji: pt.prev_kanji,
                    });
                }
            }
            return;
        }

        if pt.pos >= n {
            return;
        }

        // Start a pending multi-char buffer if `ch` starts a known multi-char jukujikun/foreign word
        let single_s = ch.to_string();
        if self.kanji.has_longer_multi_prefix(&single_s) {
            out.push(CursorPoint {
                pos: pt.pos,
                typo_edits: pt.typo_edits,
                penalty: pt.penalty,
                pending: single_s.clone(),
                prev_kanji: pt.prev_kanji,
            });
        }

        // Path 2: Digit character (starts or completes numeric reading like `300` / `３００`)
        let norm_c = normalize_width(ch);
        if norm_c.is_ascii_digit() {
            // Exact literal digit match (e.g. reading itself contains `3` or `３`)
            if normalize_width(rchars[pt.pos]) == norm_c {
                out.push(CursorPoint {
                    pos: pt.pos + 1,
                    typo_edits: pt.typo_edits,
                    penalty: pt.penalty,
                    pending: String::new(),
                    prev_kanji: None,
                });
            }
            // Start multi-digit pending buffer (for `300` -> `さんびゃく`)
            out.push(CursorPoint {
                pos: pt.pos,
                typo_edits: pt.typo_edits,
                penalty: pt.penalty,
                pending: single_s.clone(),
                prev_kanji: None,
            });
            for num_r in number_readings(&single_s) {
                let mchars: Vec<char> = num_r.chars().collect();
                for (end_pos, ee, ep) in
                    match_reading_slice(rchars, pt.pos, &mchars, max_typos - pt.typo_edits)
                {
                    out.push(CursorPoint {
                        pos: end_pos,
                        typo_edits: pt.typo_edits + ee,
                        penalty: pt.penalty + ep,
                        pending: String::new(),
                        prev_kanji: None,
                    });
                }
            }
            return;
        }

        // Path 3: Hiragana / Katakana / Punctuation / Exact ASCII literal
        if is_hiragana(ch) || is_katakana(ch) || ch == 'ー' || !is_kanji(ch) && ch != '々' {
            let h = kana_to_hira(ch);
            let r = rchars[pt.pos];
            // Exact match (or width-equivalent punctuation/ASCII)
            if h == r || normalize_width(ch) == normalize_width(r) {
                out.push(CursorPoint {
                    pos: pt.pos + 1,
                    typo_edits: pt.typo_edits,
                    penalty: pt.penalty,
                    pending: String::new(),
                    prev_kanji: pt.prev_kanji,
                });
                // Handle katakana prolonged vowel `ー` matching vowel in hiragana (e.g. ラーメン <-> らあめん)
            } else if ch == 'ー' && matches!(r, 'あ' | 'い' | 'う' | 'え' | 'お') {
                out.push(CursorPoint {
                    pos: pt.pos + 1,
                    typo_edits: pt.typo_edits,
                    penalty: pt.penalty + 0.15,
                    pending: String::new(),
                    prev_kanji: pt.prev_kanji,
                });
            } else if ch == 'っ' && r == 'つ' && pt.typo_edits < max_typos {
                out.push(CursorPoint {
                    pos: pt.pos + 1,
                    typo_edits: pt.typo_edits + 1,
                    penalty: pt.penalty + EditKind::SmallKana.penalty(),
                    pending: String::new(),
                    prev_kanji: pt.prev_kanji,
                });
            } else if pt.typo_edits < max_typos {
                // Controlled 1-char typo transitions
                if is_small_kana_pair(r, h) {
                    out.push(CursorPoint {
                        pos: pt.pos + 1,
                        typo_edits: pt.typo_edits + 1,
                        penalty: pt.penalty + EditKind::SmallKana.penalty(),
                        pending: String::new(),
                        prev_kanji: pt.prev_kanji,
                    });
                } else if is_dakuten_pair(r, h) {
                    out.push(CursorPoint {
                        pos: pt.pos + 1,
                        typo_edits: pt.typo_edits + 1,
                        penalty: pt.penalty + EditKind::Dakuten.penalty(),
                        pending: String::new(),
                        prev_kanji: pt.prev_kanji,
                    });
                } else if is_particle_or_slip_pair(r, h) {
                    out.push(CursorPoint {
                        pos: pt.pos + 1,
                        typo_edits: pt.typo_edits + 1,
                        penalty: pt.penalty + EditKind::ParticleSlip.penalty(),
                        pending: String::new(),
                        prev_kanji: pt.prev_kanji,
                    });
                }
                // Omitted 'ん' or 'っ' in input reading (e.g. `しぱい` -> `失敗`, `げにん` -> `原因`)
                if matches!(h, 'ん' | 'っ') {
                    out.push(CursorPoint {
                        pos: pt.pos,
                        typo_edits: pt.typo_edits + 1,
                        penalty: pt.penalty
                            + if h == 'ん' {
                                EditKind::SingleNOmission.penalty()
                            } else {
                                EditKind::SmallKana.penalty()
                            },
                        pending: String::new(),
                        prev_kanji: pt.prev_kanji,
                    });
                }
            }
            // Standard Japanese kana readings for uppercase Latin letters (`A-Z`/`Ａ-Ｚ`) & digits (`0-9`/`０-９`)
            for &ar in uppercase_ascii_or_digit_readings(ch) {
                let achars: Vec<char> = ar.chars().collect();
                for (end_pos, ee, ep) in
                    match_reading_slice(rchars, pt.pos, &achars, max_typos - pt.typo_edits)
                {
                    out.push(CursorPoint {
                        pos: end_pos,
                        typo_edits: pt.typo_edits + ee,
                        penalty: pt.penalty + ep + 0.05,
                        pending: String::new(),
                        prev_kanji: None,
                    });
                }
            }
            // Also check single-char ASCII/symbol entries in multi_readings (e.g. `％` -> `ぱーせんと`),
            // while blocking stray single lowercase ASCII letters from matching hiragana.
            if !blocked_lowercase_ascii_for_kana(&single_s, rchars[pt.pos]) {
                for mr in self.kanji.multi_readings(&single_s) {
                    let mchars: Vec<char> = mr.chars().collect();
                    for (end_pos, ee, ep) in
                        match_reading_slice(rchars, pt.pos, &mchars, max_typos - pt.typo_edits)
                    {
                        out.push(CursorPoint {
                            pos: end_pos,
                            typo_edits: pt.typo_edits + ee,
                            penalty: pt.penalty + ep,
                            pending: String::new(),
                            prev_kanji: None,
                        });
                    }
                }
            }
            return;
        }

        // Path 4: Kanji repetition mark `々`
        let target_kanji = if ch == '々' {
            match pt.prev_kanji {
                Some(pk) => pk,
                None => return,
            }
        } else {
            ch
        };

        // Path 5: Single Kanji matching (with automatic rendaku + sokuon assimilation!)
        // First, allow exact literal Kanji match when the input reading itself already contains
        // that Kanji (e.g. mixed kana+kanji input such as `ただちにしゅうせいしてさい提出します`).
        if rchars[pt.pos] == ch {
            out.push(CursorPoint {
                pos: pt.pos + 1,
                typo_edits: pt.typo_edits,
                penalty: pt.penalty,
                pending: String::new(),
                prev_kanji: Some(target_kanji),
            });
        }
        // Also allow Kanji numerals (`〇/一..九`) to match literal digits (`0..9` / `０..９`) in reading
        // so `だい３しゃ` can cleanly convert to `第三者` as well as `第3者`/`第３者`.
        let kanji_digit = match target_kanji {
            '〇' | '零' => Some('0'),
            '一' => Some('1'),
            '二' => Some('2'),
            '三' => Some('3'),
            '四' => Some('4'),
            '五' => Some('5'),
            '六' => Some('6'),
            '七' => Some('7'),
            '八' => Some('8'),
            '九' => Some('9'),
            _ => None,
        };
        if let Some(d) = kanji_digit {
            if normalize_width(rchars[pt.pos]) == d {
                out.push(CursorPoint {
                    pos: pt.pos + 1,
                    typo_edits: pt.typo_edits,
                    penalty: pt.penalty,
                    pending: String::new(),
                    prev_kanji: Some(target_kanji),
                });
            }
        }
        let readings = self.kanji.single_readings(target_kanji);
        let rem_typos = max_typos - pt.typo_edits;
        for kr in readings {
            let kchars: Vec<char> = kr.chars().collect();
            if kchars.is_empty() {
                continue;
            }
            // Exact (or bounded typo) match of kanji reading
            for (end_pos, ee, ep) in match_reading_slice(rchars, pt.pos, &kchars, rem_typos) {
                out.push(CursorPoint {
                    pos: end_pos,
                    typo_edits: pt.typo_edits + ee,
                    penalty: pt.penalty + ep,
                    pending: String::new(),
                    prev_kanji: Some(target_kanji),
                });
            }
            // Rendaku (voiced initial mora in compounds, e.g. 人々 -> ひとびと, 焼き鳥 -> やきどり)
            if pt.pos > 0 {
                for &rv in rendaku_variants(kchars[0]) {
                    let mut vchars = kchars.clone();
                    vchars[0] = rv;
                    for (end_pos, ee, ep) in match_reading_slice(rchars, pt.pos, &vchars, rem_typos)
                    {
                        out.push(CursorPoint {
                            pos: end_pos,
                            typo_edits: pt.typo_edits + ee,
                            penalty: pt.penalty + ep + 0.05,
                            pending: String::new(),
                            prev_kanji: Some(target_kanji),
                        });
                    }
                }
            }
            // Sokuon assimilation (final く/き/つ/ち -> っ, e.g. 学校: がく+こう -> がっこう)
            if kchars.len() >= 2
                && matches!(kchars.last(), Some('く' | 'き' | 'つ' | 'ち' | 'ふ'))
            {
                let mut schars = kchars.clone();
                *schars.last_mut().unwrap() = 'っ';
                for (end_pos, ee, ep) in match_reading_slice(rchars, pt.pos, &schars, rem_typos) {
                    out.push(CursorPoint {
                        pos: end_pos,
                        typo_edits: pt.typo_edits + ee,
                        penalty: pt.penalty + ep + 0.05,
                        pending: String::new(),
                        prev_kanji: Some(target_kanji),
                    });
                }
            }
        }
    }
}

/// Matches a target reading slice `pattern` starting at `rchars[start..]` with up to `max_typos` controlled edits.
pub fn match_reading_slice(
    rchars: &[char],
    start: usize,
    pattern: &[char],
    max_typos: u8,
) -> Vec<(usize, u8, f32)> {
    let mut results = Vec::new();
    // Fast path: exact match
    if start + pattern.len() <= rchars.len() && &rchars[start..start + pattern.len()] == pattern {
        results.push((start + pattern.len(), 0, 0.0));
        return results;
    }
    if max_typos == 0 {
        return results;
    }
    // Bounded small DP for controlled typos within a single kanji/jukujikun reading
    // (small-kana, dakuten, omitted 'ん'/'っ', transposition like ふいんき <-> ふんいき)
    let mut stack: Vec<(usize, usize, u8, f32)> = vec![(start, 0, 0, 0.0)];
    while let Some((ri, pi, edits, pen)) = stack.pop() {
        if pi == pattern.len() {
            if !results.iter().any(|&(e, _, _)| e == ri) {
                results.push((ri, edits, pen));
            }
            continue;
        }
        // Exact char
        if ri < rchars.len() && rchars[ri] == pattern[pi] {
            stack.push((ri + 1, pi + 1, edits, pen));
            continue;
        }
        if edits >= max_typos {
            continue;
        }
        // 1-char substitution (small kana / dakuten)
        if ri < rchars.len() {
            if is_small_kana_pair(rchars[ri], pattern[pi]) {
                stack.push((
                    ri + 1,
                    pi + 1,
                    edits + 1,
                    pen + EditKind::SmallKana.penalty(),
                ));
            } else if is_dakuten_pair(rchars[ri], pattern[pi]) {
                stack.push((
                    ri + 1,
                    pi + 1,
                    edits + 1,
                    pen + EditKind::Dakuten.penalty(),
                ));
            }
            // Adjacent swap (e.g. `ふいんき` <-> `ふんいき`)
            if ri + 1 < rchars.len()
                && pi + 1 < pattern.len()
                && rchars[ri] == pattern[pi + 1]
                && rchars[ri + 1] == pattern[pi]
            {
                stack.push((
                    ri + 2,
                    pi + 2,
                    edits + 1,
                    pen + EditKind::CommonSlip.penalty(),
                ));
            }
        }
        // Omitted 'ん' or 'っ' in input reading (e.g. `しぱい` -> `しっぱい`, `もだい` -> `もんだい`)
        if matches!(pattern[pi], 'ん' | 'っ') {
            stack.push((
                ri,
                pi + 1,
                edits + 1,
                pen + if pattern[pi] == 'ん' {
                    EditKind::SingleNOmission.penalty()
                } else {
                    EditKind::SmallKana.penalty()
                },
            ));
        }
        // Single-'n' romaji merger: `ん` + vowel/n-row typed as `な/に/ぬ/ね/の`
        // (e.g. `げんいん` typed as `げにん`, `あんない` -> `あない`, `ふんいき` -> `ふにき`).
        if ri < rchars.len() && pattern[pi] == 'ん' && pi + 1 < pattern.len() {
            let merged = match pattern[pi + 1] {
                'あ' | 'な' => Some('な'),
                'い' | 'に' => Some('に'),
                'う' | 'ぬ' => Some('ぬ'),
                'え' | 'ね' => Some('ね'),
                'お' | 'の' => Some('の'),
                _ => None,
            };
            if merged == Some(rchars[ri]) {
                stack.push((
                    ri + 1,
                    pi + 2,
                    edits + 1,
                    pen + EditKind::SingleNOmission.penalty(),
                ));
            }
        }
        // Cross-kanji boundary: `原`(げん) ends with `ん` while `因`(いん) starts with `い`,
        // typed as `げにん`: `原` consumes `げ` and leaves `に` for `因` (`い` <-> `に`).
        if ri < rchars.len()
            && pi + 1 == pattern.len()
            && pattern[pi] == 'ん'
            && matches!(rchars[ri], 'な' | 'に' | 'ぬ' | 'ね' | 'の')
        {
            stack.push((
                ri,
                pi + 1,
                edits + 1,
                pen + EditKind::SingleNOmission.penalty() * 0.5,
            ));
        }
        if ri < rchars.len() && pi == 0 {
            let nasal_match = match pattern[pi] {
                'あ' | 'な' => rchars[ri] == 'な',
                'い' | 'に' => rchars[ri] == 'に',
                'う' | 'ぬ' => rchars[ri] == 'ぬ',
                'え' | 'ね' => rchars[ri] == 'ね',
                'お' | 'の' => rchars[ri] == 'の',
                _ => false,
            };
            if nasal_match {
                stack.push((
                    ri + 1,
                    pi + 1,
                    edits + 1,
                    pen + EditKind::SingleNOmission.penalty(),
                ));
            }
        }
    }
    results
}

/// Basic Japanese readings for ASCII digit sequences (handles AJIMEE cases like `３００` <-> `さんびゃく`,
/// `８月１日` <-> `はちがつついたち`, `９月` <-> `くがつ`).
fn number_readings(num_str: &str) -> Vec<String> {
    let ascii: String = num_str.chars().map(normalize_width).collect();
    let Ok(val) = ascii.parse::<u64>() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    // Alternate single-digit readings (e.g. 4=し/よ/よん, 7=しち/なな, 9=く/きゅう, 1=いっ/ひと)
    match val {
        0 => out.extend(["ぜろ", "れい", "まる"].into_iter().map(String::from)),
        1 => out.extend(["いち", "いっ", "ひと"].into_iter().map(String::from)),
        2 => out.extend(["に", "ふた"].into_iter().map(String::from)),
        3 => out.extend(["さん", "み"].into_iter().map(String::from)),
        4 => out.extend(["よん", "し", "よ"].into_iter().map(String::from)),
        5 => out.extend(["ご", "いつ"].into_iter().map(String::from)),
        6 => out.extend(["ろく", "ろっ", "む"].into_iter().map(String::from)),
        7 => out.extend(["なな", "しち"].into_iter().map(String::from)),
        8 => out.extend(["はち", "はっ", "や"].into_iter().map(String::from)),
        9 => out.extend(["きゅう", "く", "ここの"].into_iter().map(String::from)),
        10 => out.extend(["じゅう", "じゅっ", "とお"].into_iter().map(String::from)),
        20 => out.extend(["にじゅう", "はた"].into_iter().map(String::from)),
        _ => {}
    }
    // Digit-by-digit reading (e.g. 300 -> さんぜろぜろ)
    let digit_map = [
        "ぜろ", "いち", "に", "さん", "よん", "ご", "ろく", "なな", "はち", "きゅう",
    ];
    let by_digit: String = ascii
        .bytes()
        .map(|b| digit_map[(b - b'0') as usize])
        .collect();
    if !out.contains(&by_digit) {
        out.push(by_digit);
    }
    // Natural Japanese number reading for 0..=9999
    if val <= 9999 {
        let nat = japanese_number_reading(val);
        if !out.contains(&nat) {
            out.push(nat);
        }
    }
    out
}

pub fn japanese_number_reading(val: u64) -> String {
    if val == 0 {
        return "ぜろ".into();
    }
    let mut s = String::new();
    let thou = val / 1000;
    let hund = (val / 100) % 10;
    let tens = (val / 10) % 10;
    let ones = val % 10;
    if thou > 0 {
        s.push_str(match thou {
            1 => "せん",
            2 => "にせん",
            3 => "さんぜん",
            4 => "よんせん",
            5 => "ごせん",
            6 => "ろくせん",
            7 => "ななせん",
            8 => "はっせん",
            9 => "きゅうせん",
            _ => "",
        });
    }
    if hund > 0 {
        s.push_str(match hund {
            1 => "ひゃく",
            2 => "にひゃく",
            3 => "さんびゃく",
            4 => "よんひゃく",
            5 => "ごひゃく",
            6 => "ろっぴゃく",
            7 => "ななひゃく",
            8 => "はっぴゃく",
            9 => "きゅうひゃく",
            _ => "",
        });
    }
    if tens > 0 {
        s.push_str(match tens {
            1 => "じゅう",
            2 => "にじゅう",
            3 => "さんじゅう",
            4 => "よんじゅう",
            5 => "ごじゅう",
            6 => "ろくじゅう",
            7 => "ななじゅう",
            8 => "はちじゅう",
            9 => "きゅうじゅう",
            _ => "",
        });
    }
    if ones > 0 {
        s.push_str(match ones {
            1 => "いち",
            2 => "に",
            3 => "さん",
            4 => "よん",
            5 => "ご",
            6 => "ろく",
            7 => "なな",
            8 => "はち",
            9 => "きゅう",
            _ => "",
        });
    }
    s
}
