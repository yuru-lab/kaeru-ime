//! Configurable conversion rewriters.
//!
//! Each capability is an independent `RewriterPlugin` controlled by its own toggle in `RewriterConfig`:
//!   - `date_weekday`  (default ON) : relative dates, explicit dates (`12/25`, `12がつ25にち` -> `12月25日(金)`), era
//!   - `calc`          (default ON) : tax, discount (`20%びき3980`), split-bill (`わりかん12500/4`), arithmetic
//!   - `number_format` (default ON) : comma grouping, `万` notation, numeral variants, counters
//!   - `symbols`       (default ON) : data-driven `data/symbols.tsv` lookup
//!   - `unix_epoch`    (default OFF): Unix Epoch ↔ ISO8601 / JST bidirectional conversion (developer opt-in)
//!   - `uuid`          (default OFF): RFC 9562 UUID v7 / v4 generation (developer opt-in)
//!   - `base_convert`  (default OFF): Hex (`0xff`) / Binary (`0b1010`) / Decimal conversion (developer opt-in)
use crate::candidate_pool::CandidateLayer;
use crate::decoder::CandidateItem;
use crate::typo::{normalize_hiragana, EditKind};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const WEEKDAY_JA: [&str; 7] = ["日", "月", "火", "水", "木", "金", "土"];

fn default_true() -> bool {
    true
}

/// Per-plugin ON/OFF configuration for deterministic rewriters (serializable in `config.json`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct RewriterConfig {
    /// Relative & explicit dates with automatic weekday calculation (`きょう`, `12/25` -> `12月25日(金)`).
    #[serde(default = "default_true")]
    pub date_weekday: bool,
    /// Tax, discount, split-bill & safe arithmetic evaluation (`ぜいこみ1280`, `1280*1.1=`).
    #[serde(default = "default_true")]
    pub calc: bool,
    /// Comma grouping, `万` notation, numeral variants, era years and counters (`５じ` -> `5時`).
    #[serde(default = "default_true")]
    pub number_format: bool,
    /// Data-driven symbol catalog (`data/symbols.tsv`).
    #[serde(default = "default_true")]
    pub symbols: bool,
    /// Developer opt-in: Unix Epoch ↔ JST / ISO8601 bidirectional conversion.
    #[serde(default)]
    pub unix_epoch: bool,
    /// Developer opt-in: Instant RFC 9562 UUID v7 / v4 generation (`ゆーゆーあいでぃー` / `uuid`).
    #[serde(default)]
    pub uuid: bool,
    /// Developer opt-in: Hex (`0xff`) / Binary (`0b1010`) / Decimal base conversion.
    #[serde(default)]
    pub base_convert: bool,
}

impl Default for RewriterConfig {
    fn default() -> Self {
        Self {
            date_weekday: true,
            calc: true,
            number_format: true,
            symbols: true,
            unix_epoch: false,
            uuid: false,
            base_convert: false,
        }
    }
}

/// Clean interface for an isolated deterministic rewriter plugin.
pub trait RewriterPlugin {
    fn id(&self) -> &'static str;
    fn is_enabled(&self, cfg: &RewriterConfig) -> bool;
    fn rewrite(&self, norm_reading: &str) -> Vec<CandidateItem>;
}

fn make_cand(text: String, source: &str, score: f32) -> CandidateItem {
    CandidateItem {
        text,
        source: source.into(),
        score,
        edit_kind: EditKind::Exact,
        reading_verified: true,
    }
}

pub struct DateWeekdayPlugin;
impl RewriterPlugin for DateWeekdayPlugin {
    fn id(&self) -> &'static str {
        "date_weekday"
    }
    fn is_enabled(&self, cfg: &RewriterConfig) -> bool {
        cfg.date_weekday
    }
    fn rewrite(&self, norm_reading: &str) -> Vec<CandidateItem> {
        let Some((y, m, d, hh, mm)) = local_ymd_hm() else {
            return Vec::new();
        };
        natural_date_candidates(norm_reading, y, m, d, hh, mm)
            .into_iter()
            .enumerate()
            .map(|(i, s)| make_cand(s, "delegate_date", -4.0 - (i as f32) * 0.1))
            .collect()
    }
}

pub struct CalcPlugin;
impl RewriterPlugin for CalcPlugin {
    fn id(&self) -> &'static str {
        "calc"
    }
    fn is_enabled(&self, cfg: &RewriterConfig) -> bool {
        cfg.calc
    }
    fn rewrite(&self, norm_reading: &str) -> Vec<CandidateItem> {
        natural_calc_candidates(norm_reading)
            .into_iter()
            .enumerate()
            .map(|(i, s)| make_cand(s, "delegate_calc", -3.5 - (i as f32) * 0.1))
            .collect()
    }
}

pub struct NumberFormatPlugin;
impl RewriterPlugin for NumberFormatPlugin {
    fn id(&self) -> &'static str {
        "number_format"
    }
    fn is_enabled(&self, cfg: &RewriterConfig) -> bool {
        cfg.number_format
    }
    fn rewrite(&self, norm_reading: &str) -> Vec<CandidateItem> {
        let ascii_digits = to_ascii_digits_and_ops(norm_reading);
        if ascii_digits.is_empty() {
            return Vec::new();
        }
        // Structured numeric expressions typed in Japanese romaji mode:
        // e.g. `０。１。５` -> `0.1.5` / `０．１．５`, `３。１４` -> `3.14`,
        // `１９２。１６８。０。１` -> `192.168.0.1`, `１０：３０` -> `10:30`,
        // `１、０００` -> `1,000`, `５０％` -> `50%`, `２０２６ー１１ー２９` -> `2026-11-29`.
        if !ascii_digits.chars().all(|c| c.is_ascii_digit()) {
            if norm_reading.is_ascii() {
                return Vec::new();
            }
            if let Some((ascii_expr, is_date_sep)) = parse_structured_numeric_expr(norm_reading) {
                let mut out = Vec::new();
                let primary_src = if is_date_sep { "rewriter" } else { "delegate_number" };
                out.push(make_cand(ascii_expr.clone(), primary_src, -3.55));
                let fw: String = ascii_expr
                    .chars()
                    .map(|c| match c {
                        '!'..='~' => char::from_u32(c as u32 + 0xFEE0).unwrap_or(c),
                        _ => c,
                    })
                    .collect();
                if fw != ascii_expr {
                    out.push(make_cand(fw, "rewriter", -4.1));
                }
                return out;
            }
            // Keep kana homophones such as ごじ (5時 / 誤字) open to context.
            let explicit_digits = ascii_digits.starts_with(|c: char| c.is_ascii_digit());
            return japanese_counter_candidates(norm_reading)
                .into_iter()
                .enumerate()
                .map(|(i, s)| {
                    let source = if explicit_digits && i == 0 {
                        "delegate_number"
                    } else {
                        "rewriter"
                    };
                    make_cand(s, source, -4.0 - (i as f32) * 0.1)
                })
                .collect();
        }
        let mut out = Vec::new();
        let mut push = |s: String| {
            if !s.is_empty() && !out.iter().any(|c: &CandidateItem| c.text == s) {
                let score = -4.0 - (out.len() as f32) * 0.1;
                out.push(make_cand(s, "rewriter", score));
            }
        };
        let fw: String = ascii_digits
            .chars()
            .map(|c| char::from_u32(c as u32 + 0xFEE0).unwrap_or(c))
            .collect();
        push(ascii_digits.clone());
        push(fw);

        if let Ok(val) = ascii_digits.parse::<u64>() {
            if val >= 1_000 {
                push(format_with_commas(val as i64));
            }
            if val >= 10_000 && val % 10_000 == 0 {
                push(format!("{}万", val / 10_000));
            }
        }
        if ascii_digits.len() == 4 {
            if let Ok(year) = ascii_digits.parse::<i32>() {
                if (1926..=2100).contains(&year) {
                    if let Some(era) = japanese_era_year(year) {
                        push(era);
                    }
                    push(format!("{year}年"));
                }
            }
        }
        if ascii_digits.len() <= 6 {
            let kanji_digits: String = ascii_digits
                .chars()
                .map(|c| match c {
                    '0' => '〇',
                    '1' => '一',
                    '2' => '二',
                    '3' => '三',
                    '4' => '四',
                    '5' => '五',
                    '6' => '六',
                    '7' => '七',
                    '8' => '八',
                    '9' => '九',
                    _ => c,
                })
                .collect();
            push(kanji_digits);
        }
        out
    }
}

pub struct UnixEpochPlugin;
impl RewriterPlugin for UnixEpochPlugin {
    fn id(&self) -> &'static str {
        "unix_epoch"
    }
    fn is_enabled(&self, cfg: &RewriterConfig) -> bool {
        cfg.unix_epoch
    }
    fn rewrite(&self, norm_reading: &str) -> Vec<CandidateItem> {
        let mut out = Vec::new();
        if matches!(norm_reading, "えぽっく" | "たいむすたんぷ" | "いま" | "epoch") {
            if let Ok(dur) = SystemTime::now().duration_since(UNIX_EPOCH) {
                let secs = dur.as_secs() as i64;
                let (y, m, d, hh, mm, ss) = jst_ymdhms_from_epoch(secs);
                out.push(make_cand(secs.to_string(), "delegate_epoch", -3.8));
                out.push(make_cand(
                    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}+09:00"),
                    "delegate_epoch",
                    -3.9,
                ));
                out.push(make_cand(format!("{y:04}{m:02}{d:02}"), "delegate_epoch", -4.0));
            }
            return out;
        }
        let ascii = to_ascii_digits_and_ops(norm_reading);
        if ascii.chars().all(|c| c.is_ascii_digit()) {
            let secs_opt = if ascii.len() == 10 {
                ascii.parse::<i64>().ok().filter(|&s| (1_000_000_000..=2_500_000_000).contains(&s))
            } else if ascii.len() == 13 {
                ascii
                    .parse::<i64>()
                    .ok()
                    .map(|ms| ms / 1000)
                    .filter(|&s| (1_000_000_000..=2_500_000_000).contains(&s))
            } else {
                None
            };
            if let Some(secs) = secs_opt {
                let (y, m, d, hh, mm, ss) = jst_ymdhms_from_epoch(secs);
                let wd = WEEKDAY_JA[weekday_sun0(y, m, d)];
                out.push(make_cand(
                    format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}:{ss:02} JST"),
                    "delegate_epoch",
                    -3.6,
                ));
                out.push(make_cand(
                    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}+09:00"),
                    "delegate_epoch",
                    -3.7,
                ));
                out.push(make_cand(
                    format!("{y}年{m}月{d}日({wd}) {hh:02}:{mm:02}:{ss:02}"),
                    "delegate_epoch",
                    -3.8,
                ));
            }
        }
        out
    }
}

pub struct UuidPlugin;
impl RewriterPlugin for UuidPlugin {
    fn id(&self) -> &'static str {
        "uuid"
    }
    fn is_enabled(&self, cfg: &RewriterConfig) -> bool {
        cfg.uuid
    }
    fn rewrite(&self, norm_reading: &str) -> Vec<CandidateItem> {
        if !matches!(norm_reading, "ゆーゆーあいでぃー" | "uuid" | "ｕｕｉｄ") {
            return Vec::new();
        }
        vec![
            make_cand(generate_uuid_v7(), "delegate_uuid", -3.6),
            make_cand(generate_uuid_v4(), "delegate_uuid", -3.7),
        ]
    }
}

pub struct BaseConvertPlugin;
impl RewriterPlugin for BaseConvertPlugin {
    fn id(&self) -> &'static str {
        "base_convert"
    }
    fn is_enabled(&self, cfg: &RewriterConfig) -> bool {
        cfg.base_convert
    }
    fn rewrite(&self, norm_reading: &str) -> Vec<CandidateItem> {
        let ascii = to_ascii_digits_and_ops(norm_reading).to_ascii_lowercase();
        let mut out = Vec::new();
        if let Some(hex_body) = ascii.strip_prefix("0x") {
            if !hex_body.is_empty() && hex_body.len() <= 16 {
                if let Ok(v) = u64::from_str_radix(hex_body, 16) {
                    out.push(make_cand(v.to_string(), "delegate_base", -3.6));
                    if v <= 0xFFFF {
                        out.push(make_cand(format!("0b{v:b}"), "delegate_base", -3.7));
                    }
                }
            }
        } else if let Some(bin_body) = ascii.strip_prefix("0b") {
            if !bin_body.is_empty() && bin_body.len() <= 64 {
                if let Ok(v) = u64::from_str_radix(bin_body, 2) {
                    out.push(make_cand(v.to_string(), "delegate_base", -3.6));
                    out.push(make_cand(format!("0x{v:X}"), "delegate_base", -3.7));
                }
            }
        } else if !ascii.is_empty() && ascii.len() <= 5 && ascii.chars().all(|c| c.is_ascii_digit())
        {
            if let Ok(v) = ascii.parse::<u64>() {
                if v <= 65535 {
                    out.push(make_cand(format!("0x{v:X}"), "delegate_base", -4.2));
                    if v <= 255 {
                        out.push(make_cand(format!("0b{v:b}"), "delegate_base", -4.3));
                    }
                }
            }
        }
        out
    }
}

fn to_fullwidth_digits_str(n: u32) -> String {
    n.to_string()
        .chars()
        .map(|c| char::from_u32(c as u32 + 0xFEE0).unwrap_or(c))
        .collect()
}

pub(crate) fn number_to_kanji_counter(n: u32) -> Option<String> {
    const DIG: [&str; 10] = ["〇", "一", "二", "三", "四", "五", "六", "七", "八", "九"];
    match n {
        0..=9 => Some(DIG[n as usize].to_string()),
        10 => Some("十".to_string()),
        11..=19 => Some(format!("十{}", DIG[(n - 10) as usize])),
        20..=99 => {
            let tens = (n / 10) as usize;
            let ones = (n % 10) as usize;
            if ones == 0 {
                Some(format!("{}十", DIG[tens]))
            } else {
                Some(format!("{}十{}", DIG[tens], DIG[ones]))
            }
        }
        100 => Some("百".to_string()),
        200 | 300 | 400 | 500 | 600 | 700 | 800 | 900 => {
            Some(format!("{}百", DIG[(n / 100) as usize]))
        }
        1000 => Some("千".to_string()),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NumForm {
    Digits,
    /// Standard reading (`いち`, `に`, `さん`, `よん`, `ご`, `ろく`, `なな`, `はち`, `きゅう`, `じゅう`, ...)
    Normal,
    /// Geminated euphonic reading (`いっ`, `ろっ`, `はっ`, `じゅっ`, `じっ`, `ひゃっ`) — only valid before k/s/t/p counters
    Sokuon,
    /// `よ` (valid before `にん`, `じ`, `じかん`, `ねん`, `えん`)
    Yo,
    /// `し` / `しち` / `く` (valid before `がつ`, `じ`, `じかん`, `ねん`)
    AltTime,
}

pub(crate) fn parse_counter_digits(s: &str) -> Option<(u32, String)> {
    if !s.starts_with(|c| matches!(c, '0'..='9' | '０'..='９')) {
        return None;
    }
    let digits: String = s
        .chars()
        .map(crate::reading_cursor::normalize_width)
        .collect();
    if digits.len() > 1 && digits.starts_with('0') {
        return None;
    }
    Some((digits.parse().ok()?, digits))
}

fn parse_counter_number(s: &str) -> Option<(u32, NumForm)> {
    if let Some((n, _)) = parse_counter_digits(s) {
        return Some((n, NumForm::Digits));
    }
    // Simple 1-digit & round numbers
    let simple = match s {
        "ぜろ" | "れい" => Some((0, NumForm::Normal)),
        "いち" => Some((1, NumForm::Normal)),
        "いっ" => Some((1, NumForm::Sokuon)),
        "に" => Some((2, NumForm::Normal)),
        "さん" => Some((3, NumForm::Normal)),
        "よん" => Some((4, NumForm::Normal)),
        "よ" => Some((4, NumForm::Yo)),
        "し" => Some((4, NumForm::AltTime)),
        "ご" => Some((5, NumForm::Normal)),
        "ろく" => Some((6, NumForm::Normal)),
        "ろっ" => Some((6, NumForm::Sokuon)),
        "なな" => Some((7, NumForm::Normal)),
        "しち" => Some((7, NumForm::AltTime)),
        "はち" => Some((8, NumForm::Normal)),
        "はっ" => Some((8, NumForm::Sokuon)),
        "きゅう" => Some((9, NumForm::Normal)),
        "く" => Some((9, NumForm::AltTime)),
        "じゅう" => Some((10, NumForm::Normal)),
        "じゅっ" | "じっ" => Some((10, NumForm::Sokuon)),
        "ひゃく" => Some((100, NumForm::Normal)),
        "ひゃっ" => Some((100, NumForm::Sokuon)),
        "にひゃく" => Some((200, NumForm::Normal)),
        "さんびゃく" => Some((300, NumForm::Normal)),
        "よんひゃく" => Some((400, NumForm::Normal)),
        "ごひゃく" => Some((500, NumForm::Normal)),
        "ろっぴゃく" => Some((600, NumForm::Normal)),
        "ななひゃく" => Some((700, NumForm::Normal)),
        "はっぴゃく" => Some((800, NumForm::Normal)),
        "きゅうひゃく" => Some((900, NumForm::Normal)),
        "せん" => Some((1000, NumForm::Normal)),
        _ => None,
    };
    if simple.is_some() {
        return simple;
    }

    // 11..=99 (`じゅういち`, `にじゅう`, `にじゅうご`, `さんじゅっ`, ...)
    let (tens, rest) = if let Some(r) = s.strip_prefix("じゅう") {
        (10u32, r)
    } else if let Some(r) = s.strip_prefix("にじゅう") {
        (20, r)
    } else if let Some(r) = s.strip_prefix("にじゅっ").or_else(|| s.strip_prefix("にじっ")) {
        return if r.is_empty() {
            Some((20, NumForm::Sokuon))
        } else {
            None
        };
    } else if let Some(r) = s.strip_prefix("さんじゅう") {
        (30, r)
    } else if let Some(r) = s.strip_prefix("さんじゅっ").or_else(|| s.strip_prefix("さんじっ")) {
        return if r.is_empty() {
            Some((30, NumForm::Sokuon))
        } else {
            None
        };
    } else if let Some(r) = s.strip_prefix("よんじゅう") {
        (40, r)
    } else if let Some(r) = s.strip_prefix("よんじゅっ").or_else(|| s.strip_prefix("よんじっ")) {
        return if r.is_empty() {
            Some((40, NumForm::Sokuon))
        } else {
            None
        };
    } else if let Some(r) = s.strip_prefix("ごじゅう") {
        (50, r)
    } else if let Some(r) = s.strip_prefix("ごじゅっ").or_else(|| s.strip_prefix("ごじっ")) {
        return if r.is_empty() {
            Some((50, NumForm::Sokuon))
        } else {
            None
        };
    } else if let Some(r) = s.strip_prefix("ろくじゅう") {
        (60, r)
    } else if let Some(r) = s.strip_prefix("ななじゅう") {
        (70, r)
    } else if let Some(r) = s.strip_prefix("はちじゅう") {
        (80, r)
    } else {
        let r = s.strip_prefix("きゅうじゅう")?;
        (90, r)
    };

    if rest.is_empty() {
        return Some((tens, NumForm::Normal));
    }
    let (ones, form) = match rest {
        "いち" => (1, NumForm::Normal),
        "いっ" => (1, NumForm::Sokuon),
        "に" => (2, NumForm::Normal),
        "さん" => (3, NumForm::Normal),
        "よん" => (4, NumForm::Normal),
        "よ" => (4, NumForm::Yo),
        "ご" => (5, NumForm::Normal),
        "ろく" => (6, NumForm::Normal),
        "ろっ" => (6, NumForm::Sokuon),
        "なな" => (7, NumForm::Normal),
        "はち" => (8, NumForm::Normal),
        "はっ" => (8, NumForm::Sokuon),
        "きゅう" => (9, NumForm::Normal),
        _ => return None,
    };
    Some((tens + ones, form))
}

/// Generate counter forms for kana and digits even when the dictionary splits the expression.
pub fn japanese_counter_candidates(norm_reading: &str) -> Vec<String> {
    if norm_reading.is_empty() || norm_reading.chars().count() > 14 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let push_forms = |n: u32, suffixes: &[&str], out: &mut Vec<String>| {
        let fw = to_fullwidth_digits_str(n);
        let kanji = number_to_kanji_counter(n);
        for &suf in suffixes {
            for cand in [
                format!("{n}{suf}"),
                format!("{fw}{suf}"),
                kanji.as_ref().map(|k| format!("{k}{suf}")).unwrap_or_default(),
            ] {
                if !cand.is_empty() && !out.contains(&cand) {
                    out.push(cand);
                }
            }
        }
    };

    // Native Japanese (wago) and irregular readings
    match norm_reading {
        "ひとり" => {
            push_forms(1, &["人"], &mut out);
            return out;
        }
        "ふたり" => {
            push_forms(2, &["人"], &mut out);
            return out;
        }
        "ひとりめ" => {
            push_forms(1, &["人目"], &mut out);
            return out;
        }
        "ふたりめ" => {
            push_forms(2, &["人目"], &mut out);
            return out;
        }
        "ひとつ" => {
            push_forms(1, &["つ"], &mut out);
            return out;
        }
        "ふたつ" => {
            push_forms(2, &["つ"], &mut out);
            return out;
        }
        "みっつ" => {
            push_forms(3, &["つ"], &mut out);
            return out;
        }
        "よっつ" => {
            push_forms(4, &["つ"], &mut out);
            return out;
        }
        "いつつ" => {
            push_forms(5, &["つ"], &mut out);
            return out;
        }
        "むっつ" => {
            push_forms(6, &["つ"], &mut out);
            return out;
        }
        "ななつ" => {
            push_forms(7, &["つ"], &mut out);
            return out;
        }
        "やっつ" => {
            push_forms(8, &["つ"], &mut out);
            return out;
        }
        "ここのつ" => {
            push_forms(9, &["つ"], &mut out);
            return out;
        }
        "ついたち" => {
            push_forms(1, &["日"], &mut out);
            return out;
        }
        "ふつか" => {
            push_forms(2, &["日"], &mut out);
            return out;
        }
        "みっか" => {
            push_forms(3, &["日"], &mut out);
            return out;
        }
        "よっか" => {
            push_forms(4, &["日"], &mut out);
            return out;
        }
        "いつか" => {
            push_forms(5, &["日"], &mut out);
            return out;
        }
        "むいか" => {
            push_forms(6, &["日"], &mut out);
            return out;
        }
        "なのか" => {
            push_forms(7, &["日"], &mut out);
            return out;
        }
        "ようか" => {
            push_forms(8, &["日"], &mut out);
            return out;
        }
        "ここのか" => {
            push_forms(9, &["日"], &mut out);
            return out;
        }
        "とおか" => {
            push_forms(10, &["日"], &mut out);
            return out;
        }
        "はつか" => {
            push_forms(20, &["日"], &mut out);
            return out;
        }
        "はたち" => {
            push_forms(20, &["歳"], &mut out);
            return out;
        }
        _ => {}
    }

    // (reading_suffix, display_counters, allows_sokuon, allows_yo, allows_alt_time, min_n, max_n)
    type CounterSpec = (&'static str, &'static [&'static str], bool, bool, bool, u32, u32);
    const COUNTERS: &[CounterSpec] = &[
        ("ぱーせんと", &["%"], true, false, false, 0, 1000),
        ("しゅうかん", &["週間"], true, false, false, 1, 100),
        ("ねんかん", &["年間"], false, true, false, 1, 1000),
        ("しゅるい", &["種類"], true, false, false, 1, 1000),
        ("かげつ", &["ヶ月", "か月", "カ月"], true, false, false, 1, 100),
        ("じかん", &["時間"], false, true, true, 1, 1000),
        ("ぺーじ", &["ページ"], true, false, false, 1, 1000),
        ("かいめ", &["回目", "階目"], true, false, false, 1, 1000),
        ("がいめ", &["階目"], false, false, false, 3, 93),
        ("にんめ", &["人目"], false, true, false, 1, 1000),
        ("ばんめ", &["番目"], false, false, false, 1, 1000),
        ("まいめ", &["枚目"], false, false, false, 1, 1000),
        ("ねんめ", &["年目"], false, true, false, 1, 1000),
        ("にちめ", &["日目"], false, false, false, 1, 1000),
        ("ぎょう", &["行"], false, false, false, 1, 1000),
        ("びょう", &["秒"], false, false, false, 0, 1000),
        ("きょく", &["曲"], true, false, false, 1, 1000),
        ("しょう", &["章", "勝"], true, false, false, 1, 1000),
        ("かい", &["回", "階"], true, false, false, 0, 1000),
        ("がい", &["階"], false, false, false, 3, 93),
        ("こめ", &["個目"], true, false, false, 1, 1000),
        ("どめ", &["度目"], false, false, false, 1, 1000),
        ("にん", &["人"], false, true, false, 0, 1000),
        ("ほん", &["本"], false, false, false, 1, 1000),
        ("ぼん", &["本"], false, false, false, 3, 93),
        ("ぽん", &["本"], true, false, false, 1, 1000),
        ("まい", &["枚"], false, false, false, 0, 1000),
        ("けん", &["件"], true, false, false, 0, 1000),
        ("ばん", &["番"], false, false, false, 1, 1000),
        ("だい", &["台"], false, false, false, 0, 1000),
        ("さつ", &["冊"], true, false, false, 1, 1000),
        ("はい", &["杯"], false, false, false, 1, 1000),
        ("ばい", &["倍", "杯"], false, false, false, 0, 1000),
        ("ぱい", &["杯"], true, false, false, 1, 1000),
        ("ひき", &["匹"], false, false, false, 1, 1000),
        ("びき", &["匹"], false, false, false, 3, 93),
        ("ぴき", &["匹"], true, false, false, 1, 1000),
        ("ふん", &["分"], false, false, false, 0, 1000),
        ("ぷん", &["分"], true, false, false, 1, 1000),
        ("にち", &["日"], false, false, false, 1, 1000),
        ("がつ", &["月"], false, false, true, 1, 12),
        ("ねん", &["年"], false, true, true, 1, 1000),
        ("さい", &["歳", "才"], true, false, false, 0, 150),
        ("えん", &["円"], false, true, false, 0, 1000),
        ("めい", &["名"], false, false, false, 1, 1000),
        ("しゃ", &["社"], true, false, false, 1, 1000),
        ("もじ", &["文字"], false, false, false, 1, 1000),
        ("てん", &["点"], true, false, false, 0, 1000),
        ("わり", &["割"], false, false, false, 1, 10),
        ("こ", &["個"], true, false, false, 0, 1000),
        ("ど", &["度"], false, false, false, 0, 1000),
        ("じ", &["時"], false, true, true, 0, 24),
        ("わ", &["話"], false, false, false, 1, 1000),
        ("い", &["位"], false, false, false, 1, 10),
    ];

    for &(suf_r, displays, allow_sokuon, allow_yo, allow_alt_time, min_n, max_n) in COUNTERS {
        let Some(prefix) = norm_reading.strip_suffix(suf_r) else {
            continue;
        };
        if prefix.is_empty() {
            continue;
        }
        let Some((n, form)) = parse_counter_number(prefix) else {
            continue;
        };
        if n < min_n || n > max_n {
            continue;
        }
        match form {
            NumForm::Digits | NumForm::Normal => {}
            NumForm::Sokuon if allow_sokuon => {}
            NumForm::Yo if allow_yo => {}
            NumForm::AltTime if allow_alt_time => {}
            _ => continue,
        }
        if matches!(suf_r, "がい" | "がいめ" | "ぼん" | "びき") && n % 10 != 3 {
            continue;
        }
        let sokuon =
            form == NumForm::Sokuon || (form == NumForm::Digits && matches!(n % 10, 0 | 1 | 6 | 8));
        if matches!(suf_r, "ぽん" | "ぱい" | "ぴき") && !sokuon {
            continue;
        }
        if suf_r == "ぷん" && !sokuon && !matches!(n % 10, 3 | 4) {
            continue;
        }
        // Kana uses ひとり and ふたり, while digit input can use 1にん and 2にん.
        if form != NumForm::Digits && matches!(suf_r, "にん" | "にんめ") && matches!(n, 1 | 2)
        {
            continue;
        }
        let displays = match suf_r {
            "かい" if n == 0 => &displays[..1],      // 0回 only
            "ばい" if n % 10 != 3 => &displays[..1], // 杯 is read ばい after 3
            _ => displays,
        };
        push_forms(n, displays, &mut out);
        break;
    }

    out
}

fn is_pure_kana(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| matches!(c, 'ぁ'..='ゖ' | 'ァ'..='ヶ' | 'ー'))
}

/// Runs enabled plugins in deterministic order, assigning each rewrite its target `CandidateLayer`
/// and deduplicating by surface text.
pub fn run_rewriters(
    reading: &str,
    cfg: &RewriterConfig,
) -> Vec<(CandidateLayer, CandidateItem)> {
    let norm = normalize_hiragana(reading);
    if norm.is_empty() {
        return Vec::new();
    }
    let non_symbol_plugins: [&dyn RewriterPlugin; 6] = [
        &CalcPlugin,
        &DateWeekdayPlugin,
        &UnixEpochPlugin,
        &UuidPlugin,
        &BaseConvertPlugin,
        &NumberFormatPlugin,
    ];
    let mut out: Vec<(CandidateLayer, CandidateItem)> = Vec::new();
    for plugin in non_symbol_plugins {
        if !plugin.is_enabled(cfg) {
            continue;
        }
        for item in plugin.rewrite(&norm) {
            if !item.text.is_empty() && !out.iter().any(|(_, c)| c.text == item.text) {
                let layer = if matches!(item.source.as_str(), "delegate_calc" | "delegate_number") {
                    CandidateLayer::ExplicitDelegate
                } else {
                    CandidateLayer::ContextualAltsAndRewrites
                };
                out.push((layer, item));
            }
        }
    }
    if cfg.symbols {
        let pure_kana = is_pure_kana(&norm);
        for (i, entry) in crate::symbols::lookup_symbols(&norm).iter().enumerate() {
            if entry.text.is_empty() || out.iter().any(|(_, c)| c.text == entry.text) {
                continue;
            }
            let layer = if !pure_kana {
                CandidateLayer::ContextualAltsAndRewrites
            } else if entry.category.is_emoji_or_kaomoji() {
                CandidateLayer::EmojiAndKaomoji
            } else {
                CandidateLayer::Symbols
            };
            out.push((
                layer,
                CandidateItem {
                    text: entry.text.clone(),
                    source: "symbol".into(),
                    score: -4.0 - (i as f32) * 0.05,
                    edit_kind: EditKind::Exact,
                    reading_verified: true,
                },
            ));
        }
    }
    out
}

/// Convenience wrapper using default `RewriterConfig` (strips layer tags for unit checks).
pub fn special_rewrite_candidates(reading: &str) -> Vec<CandidateItem> {
    run_rewriters(reading, &RewriterConfig::default())
        .into_iter()
        .map(|(_, item)| item)
        .collect()
}

fn jst_ymdhms_from_epoch(epoch_secs: i64) -> (i32, u32, u32, u32, u32, u32) {
    let jst = epoch_secs + 9 * 3600;
    let days = jst.div_euclid(86400);
    let rem = jst.rem_euclid(86400) as u32;
    let (y, m, d) = civil_from_days(days);
    (y, m, d, rem / 3600, (rem % 3600) / 60, rem % 60)
}

fn random_bytes_16() -> [u8; 16] {
    let mut buf = [0u8; 16];
    #[cfg(unix)]
    {
        use std::io::Read;
        if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
            if f.read_exact(&mut buf).is_ok() {
                return buf;
            }
        }
    }
    // Portable fallback using monotonic counter + timestamp xorshift
    static CTR: AtomicU64 = AtomicU64::new(1);
    let c = CTR.fetch_add(1, Ordering::Relaxed);
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15);
    let mut s1 = t ^ c.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mut s2 = t.rotate_left(27) ^ c.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    s1 ^= s1 >> 30;
    s1 = s1.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    s2 ^= s2 >> 27;
    s2 = s2.wrapping_mul(0x94D0_49BB_1331_11EB);
    buf[0..8].copy_from_slice(&s1.to_be_bytes());
    buf[8..16].copy_from_slice(&s2.to_be_bytes());
    buf
}

fn format_uuid(b: &[u8; 16]) -> String {
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13],
        b[14], b[15]
    )
}

fn generate_uuid_v4() -> String {
    let mut b = random_bytes_16();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format_uuid(&b)
}

fn generate_uuid_v7() -> String {
    let mut b = random_bytes_16();
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    b[0] = ((ms >> 40) & 0xff) as u8;
    b[1] = ((ms >> 32) & 0xff) as u8;
    b[2] = ((ms >> 24) & 0xff) as u8;
    b[3] = ((ms >> 16) & 0xff) as u8;
    b[4] = ((ms >> 8) & 0xff) as u8;
    b[5] = (ms & 0xff) as u8;
    b[6] = (b[6] & 0x0f) | 0x70;
    b[8] = (b[8] & 0x3f) | 0x80;
    format_uuid(&b)
}

fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn parse_explicit_date(norm: &str, default_year: i32) -> Option<(i32, u32, u32, bool)> {
    let ascii: String = to_ascii_digits_and_ops(norm)
        .chars()
        .map(|c| match c {
            '・' => '/',
            'ー' => '-',
            _ => c,
        })
        .collect();
    // 1. `YYYY/M/D` or `YYYY-M-D` or `M/D` or `M-D`
    for sep in ['/', '-'] {
        if ascii.contains(sep) {
            let parts: Vec<&str> = ascii.split(sep).collect();
            if parts.len() == 2
                && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
            {
                let m = parts[0].parse::<u32>().ok()?;
                let d = parts[1].parse::<u32>().ok()?;
                if (1..=12).contains(&m) && (1..=days_in_month(default_year, m)).contains(&d) {
                    return Some((default_year, m, d, false));
                }
            } else if parts.len() == 3
                && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
            {
                let y = parts[0].parse::<i32>().ok()?;
                let m = parts[1].parse::<u32>().ok()?;
                let d = parts[2].parse::<u32>().ok()?;
                if (1900..=2100).contains(&y)
                    && (1..=12).contains(&m)
                    && (1..=days_in_month(y, m)).contains(&d)
                {
                    return Some((y, m, d, true));
                }
            }
        }
    }
    // 2. `[YYYYねん]MがつDにち`
    if let Some(gatsu_pos) = ascii.find("がつ") {
        let before = &ascii[..gatsu_pos];
        let after = &ascii[gatsu_pos + "がつ".len()..];
        let day_s = after.strip_suffix("にち")?;
        let (y, has_year, m_s) = if let Some(nen_pos) = before.find("ねん") {
            let y_s = &before[..nen_pos];
            let m_s = &before[nen_pos + "ねん".len()..];
            (y_s.parse::<i32>().ok()?, true, m_s)
        } else {
            (default_year, false, before)
        };
        let m = m_s.parse::<u32>().ok()?;
        let d = day_s.parse::<u32>().ok()?;
        if (1900..=2100).contains(&y)
            && (1..=12).contains(&m)
            && (1..=days_in_month(y, m)).contains(&d)
        {
            return Some((y, m, d, has_year));
        }
    }
    None
}

/// Natural-language Japanese date/time calculator (pure deterministic, testable with fixed clock).
pub fn natural_date_candidates(norm: &str, y: i32, m: u32, d: u32, hh: u32, mm: u32) -> Vec<String> {
    let mut out = Vec::new();
    let push_date = |out: &mut Vec<String>, ty: i32, tm: u32, td: u32, with_era: bool| {
        let wd = WEEKDAY_JA[weekday_sun0(ty, tm, td)];
        out.push(format!("{ty}年{tm}月{td}日"));
        out.push(format!("{tm}月{td}日({wd})"));
        out.push(format!("{ty}/{tm:02}/{td:02}"));
        if with_era {
            if let Some(era) = japanese_era_year(ty) {
                out.push(format!("{era}{tm}月{td}日"));
            }
        }
    };

    match norm {
        "きょう" | "ほんじつ" => push_date(&mut out, y, m, d, true),
        "あした" | "あす" => {
            if let Some((ny, nm, nd)) = offset_days(y, m, d, 1) {
                push_date(&mut out, ny, nm, nd, false);
            }
        }
        "あさって" => {
            if let Some((ny, nm, nd)) = offset_days(y, m, d, 2) {
                push_date(&mut out, ny, nm, nd, false);
            }
        }
        "きのう" => {
            if let Some((py, pm, pd)) = offset_days(y, m, d, -1) {
                push_date(&mut out, py, pm, pd, false);
            }
        }
        "おととい" => {
            if let Some((py, pm, pd)) = offset_days(y, m, d, -2) {
                push_date(&mut out, py, pm, pd, false);
            }
        }
        "いっしゅうかんご" | "1しゅうかんご" | "１しゅうかんご" => {
            if let Some((ny, nm, nd)) = offset_days(y, m, d, 7) {
                push_date(&mut out, ny, nm, nd, false);
            }
        }
        "いっしゅうかんまえ" | "1しゅうかんまえ" | "１しゅうかんまえ" => {
            if let Some((py, pm, pd)) = offset_days(y, m, d, -7) {
                push_date(&mut out, py, pm, pd, false);
            }
        }
        "いま" => {
            out.push(format!("{hh:02}:{mm:02}"));
            out.push(format!("{hh}時{mm}分"));
        }
        "ことし" => {
            out.push(format!("{y}年"));
            if let Some(era) = japanese_era_year(y) {
                out.push(era);
            }
        }
        "らいねん" => {
            out.push(format!("{}年", y + 1));
            if let Some(era) = japanese_era_year(y + 1) {
                out.push(era);
            }
        }
        "きょねん" => {
            out.push(format!("{}年", y - 1));
            if let Some(era) = japanese_era_year(y - 1) {
                out.push(era);
            }
        }
        "こんげつ" => {
            out.push(format!("{y}年{m}月"));
            out.push(format!("{m}月"));
        }
        "らいげつ" => {
            let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
            out.push(format!("{ny}年{nm}月"));
            out.push(format!("{nm}月"));
        }
        "せんげつ" => {
            let (py, pm) = if m == 1 { (y - 1, 12) } else { (y, m - 1) };
            out.push(format!("{py}年{pm}月"));
            out.push(format!("{pm}月"));
        }
        _ => {}
    }
    if !out.is_empty() {
        return out;
    }

    // Explicit calendar date -> automatic weekday (`12/25` -> `12月25日(金)`, `2026/12/25`, `12がつ25にち`)
    if let Some((ty, tm, td, has_year)) = parse_explicit_date(norm, y) {
        let wd = WEEKDAY_JA[weekday_sun0(ty, tm, td)];
        if has_year {
            out.push(format!("{ty}年{tm}月{td}日({wd})"));
            if let Some(era) = japanese_era_year(ty) {
                out.push(format!("{era}{tm}月{td}日({wd})"));
            }
            out.push(format!("{ty:04}-{tm:02}-{td:02}"));
        } else {
            out.push(format!("{tm}月{td}日({wd})"));
            out.push(format!("{ty}年{tm}月{td}日({wd})"));
            out.push(format!("{ty}/{tm:02}/{td:02}"));
        }
        return out;
    }

    // Relative weekday: `らいしゅうのもくようび` / `こんしゅうのきんようび` / `せんしゅうのげつようび`
    let week_prefixes: &[(&str, i64)] = &[
        ("らいしゅうの", 1),
        ("らいしゅう", 1),
        ("こんしゅうの", 0),
        ("こんしゅう", 0),
        ("せんしゅうの", -1),
        ("せんしゅう", -1),
        ("さらいしゅうの", 2),
        ("さらいしゅう", 2),
    ];
    for &(pref, week_delta) in week_prefixes {
        if let Some(rest) = norm.strip_prefix(pref) {
            if let Some(target_wd) = parse_jp_weekday_sun0(rest) {
                // ISO Monday-based week: Monday=0 .. Sunday=6
                let today_mon0 = ((weekday_sun0(y, m, d) as i64) + 6) % 7;
                let target_mon0 = ((target_wd as i64) + 6) % 7;
                let delta = week_delta * 7 + (target_mon0 - today_mon0);
                if let Some((ty, tm, td)) = offset_days(y, m, d, delta) {
                    let wd = WEEKDAY_JA[target_wd];
                    out.push(format!("{tm}月{td}日({wd})"));
                    out.push(format!("{ty}年{tm}月{td}日({wd})"));
                    out.push(format!("{ty}/{tm:02}/{td:02}"));
                    return out;
                }
            }
        }
    }

    // Relative days: `{N}にちご` / `{N}にちまえ` / `みっかご` / `とおかご`
    let ascii = to_ascii_digits_and_ops(norm);
    for (suf, sign) in [("にちご", 1i64), ("にちまえ", -1i64)] {
        if let Some(num_s) = ascii.strip_suffix(suf) {
            if let Some(n) = parse_small_jp_or_ascii_int(num_s) {
                if (1..=3650).contains(&n) {
                    if let Some((ty, tm, td)) = offset_days(y, m, d, sign * n) {
                        let wd = WEEKDAY_JA[weekday_sun0(ty, tm, td)];
                        out.push(format!("{tm}月{td}日({wd})"));
                        out.push(format!("{ty}年{tm}月{td}日"));
                        return out;
                    }
                }
            }
        }
    }
    for (kw, delta) in [
        ("みっかご", 3i64),
        ("よっかご", 4),
        ("いつかご", 5),
        ("とおかご", 10),
        ("みっかまえ", -3),
        ("とおかまえ", -10),
    ] {
        if norm == kw {
            if let Some((ty, tm, td)) = offset_days(y, m, d, delta) {
                let wd = WEEKDAY_JA[weekday_sun0(ty, tm, td)];
                out.push(format!("{tm}月{td}日({wd})"));
                out.push(format!("{ty}年{tm}月{td}日"));
                return out;
            }
        }
    }

    // Relative time: `{N}じかんご` / `{N}じかんまえ` / `{N}ふんご` / `{N}ぷんご`
    for (suf, mult_min) in [
        ("じかんご", 60i64),
        ("じかんまえ", -60),
        ("ふんご", 1),
        ("ぷんご", 1),
        ("ふんまえ", -1),
        ("ぷんまえ", -1),
    ] {
        if let Some(num_s) = ascii.strip_suffix(suf) {
            if let Some(n) = parse_small_jp_or_ascii_int(num_s) {
                if (1..=1440).contains(&n) {
                    let cur_min = (hh as i64) * 60 + (mm as i64);
                    let next_min = (cur_min + n * mult_min).rem_euclid(1440);
                    let nh = next_min / 60;
                    let nm = next_min % 60;
                    out.push(format!("{nh:02}:{nm:02}"));
                    out.push(format!("{nh}時{nm:02}分"));
                    return out;
                }
            }
        }
    }

    out
}

/// Natural-language Japanese tax & arithmetic calculator (`DELEGATE:CALC`, pure Rust, 0 hallucination).
pub fn natural_calc_candidates(norm: &str) -> Vec<String> {
    let mut out = Vec::new();
    let ascii = to_ascii_digits_and_ops(norm);

    // 1. Tax-included / Tax-excluded natural Japanese shortcuts: `ぜいこみ1280`, `ぜいぬき1100`
    if let Some(rest) = ascii.strip_prefix("ぜいこみ") {
        if let Ok(base) = rest.trim_end_matches("えん").parse::<f64>() {
            if base > 0.0 && base <= 1e11 {
                let t10 = (base * 1.10).round() as i64;
                let t8 = (base * 1.08).round() as i64;
                out.push(format!("{}円", format_with_commas(t10)));
                out.push(format!("{t10}"));
                out.push(format!("{}円（8%）", format_with_commas(t8)));
                return out;
            }
        }
    }
    if let Some(rest) = ascii.strip_prefix("ぜいぬき") {
        if let Ok(gross) = rest.trim_end_matches("えん").parse::<f64>() {
            if gross > 0.0 && gross <= 1e11 {
                let e10 = (gross / 1.10).round() as i64;
                let e8 = (gross / 1.08).round() as i64;
                out.push(format!("{}円", format_with_commas(e10)));
                out.push(format!("{e10}"));
                out.push(format!("{}円（8%税抜）", format_with_commas(e8)));
                return out;
            }
        }
    }

    // 1b. Discount & Split-bill natural shortcuts (`20%びき3980`, `わりかん12500/4`)
    if let Some(pos) = ascii.find("%びき").or_else(|| ascii.find("％びき")) {
        let pct_s = &ascii[..pos];
        let sep_len = if ascii[pos..].starts_with("%びき") {
            "%びき".len()
        } else {
            "％びき".len()
        };
        let price_s = ascii[pos + sep_len..].trim_end_matches("えん");
        if let (Ok(pct), Ok(price)) = (pct_s.parse::<f64>(), price_s.parse::<f64>()) {
            if (1.0..100.0).contains(&pct) && price > 0.0 && price <= 1e11 {
                let net = (price * (1.0 - pct / 100.0)).round() as i64;
                out.push(format!("{}円", format_with_commas(net)));
                out.push(format!("{net}"));
                return out;
            }
        }
    }
    if let Some(rest) = ascii.strip_prefix("わりかん") {
        if let Some((tot_s, n_s)) = rest.split_once('/') {
            if let (Ok(tot), Ok(n)) = (
                tot_s.trim_end_matches("えん").parse::<f64>(),
                n_s.trim_end_matches("にん").parse::<f64>(),
            ) {
                if tot > 0.0 && tot <= 1e11 && (2.0..=1000.0).contains(&n) {
                    let per = (tot / n).round() as i64;
                    out.push(format!("{}円", format_with_commas(per)));
                    out.push(format!("{per}"));
                    return out;
                }
            }
        }
    }

    // 2. Arithmetic expressions: `1280*1.1`, `1280*1.1=`, `(1500+2500)/4`
    //    Do not hijack explicit calendar dates (`12/25`, `2026-12-25`) unless `=` is explicitly typed!
    let has_eq = ascii.ends_with('=');
    let expr = ascii.trim_end_matches('=').trim();
    if !has_eq && parse_explicit_date(expr, 2026).is_some() {
        return out;
    }
    if expr.len() >= 3
        && expr.chars().any(|c| matches!(c, '+' | '-' | '*' | '/'))
        && expr.chars().any(|c| c.is_ascii_digit())
        && expr
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | '+' | '-' | '*' | '/' | '(' | ')' | ' '))
    {
        if let Some(val) = eval_arithmetic_expr(expr) {
            if val.is_finite() && val.abs() <= 1e13 {
                let fmt = format_clean_number(val);
                if has_eq {
                    out.push(fmt.clone());
                    out.push(format!("{expr}={fmt}"));
                } else {
                    out.push(fmt.clone());
                }
                if (val - val.round()).abs() < 1e-9 && val.abs() >= 1000.0 {
                    let with_c = format_with_commas(val.round() as i64);
                    if !out.contains(&with_c) {
                        out.push(with_c);
                    }
                }
            }
        }
    }

    out
}

fn to_ascii_digits_and_ops(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let is_digit = |c: char| c.is_ascii_digit() || ('０'..='９').contains(&c);
    chars
        .iter()
        .enumerate()
        .map(|(i, &c)| {
            let o = c as u32;
            if (0xFF10..=0xFF19).contains(&o) {
                char::from_u32(o - 0xFEE0).unwrap_or(c)
            } else {
                match c {
                    '＋' => '+',
                    '－' | '−' => '-',
                    '＊' | '×' => '*',
                    '／' | '÷' => '/',
                    '（' => '(',
                    '）' => ')',
                    '＝' => '=',
                    '．' => '.',
                    '％' => '%',
                    '：' => ':',
                    '。' if i > 0
                        && i + 1 < chars.len()
                        && is_digit(chars[i - 1])
                        && is_digit(chars[i + 1]) =>
                    {
                        '.'
                    }
                    _ => c,
                }
            }
        })
        .collect()
}

/// Converts a fullwidth/Japanese-punctuated numeric expression (version `０。１。５`,
/// decimal `３。１４`, IP `１９２。１６８。０。１`, time `１０：３０`, comma number `１、０００`,
/// percent `５０％`, hyphen/slash numbers `２０２６ー１１ー２９` / `１２・２５`) into clean ASCII.
/// Returns `(ascii, is_date_like_slash_or_hyphen)`.
fn parse_structured_numeric_expr(norm: &str) -> Option<(String, bool)> {
    let mut out = String::with_capacity(norm.len());
    let mut has_digit = false;
    let mut has_sep = false;
    let mut is_date_sep = false;

    for c in norm.chars() {
        let o = c as u32;
        if (0xFF10..=0xFF19).contains(&o) {
            out.push(char::from_u32(o - 0xFEE0).unwrap_or(c));
            has_digit = true;
        } else if c.is_ascii_digit() {
            out.push(c);
            has_digit = true;
        } else {
            let mapped = match c {
                '。' | '．' | '.' => '.',
                '、' | '，' | ',' => ',',
                '：' | ':' => ':',
                '％' | '%' => '%',
                'ー' | '－' | '−' | '-' => {
                    is_date_sep = true;
                    '-'
                }
                '・' | '／' | '/' => {
                    is_date_sep = true;
                    '/'
                }
                '＋' | '+' => '+',
                _ => return None,
            };
            out.push(mapped);
            has_sep = true;
        }
    }

    if !has_digit || !has_sep {
        return None;
    }
    let bytes = out.as_bytes();
    let starts_ok = bytes[0].is_ascii_digit()
        || (matches!(bytes[0], b'+' | b'-') && bytes.get(1).is_some_and(u8::is_ascii_digit));
    let ends_ok = bytes[bytes.len() - 1].is_ascii_digit() || bytes[bytes.len() - 1] == b'%';
    // Reject consecutive separators (e.g. `０。。１`) so accidental punctuation isn't misread
    let no_double_sep = !bytes
        .windows(2)
        .any(|w| !w[0].is_ascii_digit() && !w[1].is_ascii_digit());
    if starts_ok && ends_ok && no_double_sep {
        Some((out, is_date_sep))
    } else {
        None
    }
}

fn parse_jp_weekday_sun0(s: &str) -> Option<usize> {
    match s {
        "にちようび" | "にちよう" | "にち" => Some(0),
        "げつようび" | "げつよう" | "げつ" => Some(1),
        "かようび" | "かよう" | "か" => Some(2),
        "すいようび" | "すいよう" | "すい" => Some(3),
        "もくようび" | "もくよう" | "もく" => Some(4),
        "きんようび" | "きんよう" | "きん" => Some(5),
        "どようび" | "どよう" | "ど" => Some(6),
        _ => None,
    }
}

fn parse_small_jp_or_ascii_int(s: &str) -> Option<i64> {
    if let Ok(n) = s.parse::<i64>() {
        return Some(n);
    }
    match s {
        "いち" => Some(1),
        "に" => Some(2),
        "さん" => Some(3),
        "よん" | "よ" => Some(4),
        "ご" => Some(5),
        "ろく" => Some(6),
        "なな" => Some(7),
        "はち" => Some(8),
        "きゅう" => Some(9),
        "じゅう" => Some(10),
        "じゅうご" => Some(15),
        "にじゅう" => Some(20),
        "さんじゅう" => Some(30),
        _ => None,
    }
}

fn format_with_commas(n: i64) -> String {
    let neg = n < 0;
    let digits = n.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    for (i, ch) in digits.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    if neg {
        out.push('-');
    }
    out.chars().rev().collect()
}

fn format_clean_number(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 {
        format!("{}", v.round() as i64)
    } else {
        let s = format!("{v:.6}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// Safe recursive-descent arithmetic parser (`+`, `-`, `*`, `/`, unary `-`, parentheses).
fn eval_arithmetic_expr(s: &str) -> Option<f64> {
    struct Parser<'a> {
        bytes: &'a [u8],
        pos: usize,
    }
    impl<'a> Parser<'a> {
        fn skip_ws(&mut self) {
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }
        }
        fn peek(&mut self) -> Option<u8> {
            self.skip_ws();
            self.bytes.get(self.pos).copied()
        }
        fn parse_expr(&mut self) -> Option<f64> {
            let mut v = self.parse_term()?;
            while let Some(op) = self.peek() {
                if op == b'+' || op == b'-' {
                    self.pos += 1;
                    let rhs = self.parse_term()?;
                    v = if op == b'+' { v + rhs } else { v - rhs };
                } else {
                    break;
                }
            }
            Some(v)
        }
        fn parse_term(&mut self) -> Option<f64> {
            let mut v = self.parse_factor()?;
            while let Some(op) = self.peek() {
                if op == b'*' || op == b'/' {
                    self.pos += 1;
                    let rhs = self.parse_factor()?;
                    if op == b'/' {
                        if rhs.abs() < 1e-12 {
                            return None;
                        }
                        v /= rhs;
                    } else {
                        v *= rhs;
                    }
                } else {
                    break;
                }
            }
            Some(v)
        }
        fn parse_factor(&mut self) -> Option<f64> {
            let c = self.peek()?;
            if c == b'-' {
                self.pos += 1;
                return Some(-self.parse_factor()?);
            }
            if c == b'+' {
                self.pos += 1;
                return self.parse_factor();
            }
            if c == b'(' {
                self.pos += 1;
                let v = self.parse_expr()?;
                if self.peek() != Some(b')') {
                    return None;
                }
                self.pos += 1;
                return Some(v);
            }
            let start = self.pos;
            let mut has_dot = false;
            while self.pos < self.bytes.len() {
                let b = self.bytes[self.pos];
                if b.is_ascii_digit() {
                    self.pos += 1;
                } else if b == b'.' && !has_dot {
                    has_dot = true;
                    self.pos += 1;
                } else {
                    break;
                }
            }
            if self.pos == start {
                return None;
            }
            std::str::from_utf8(&self.bytes[start..self.pos])
                .ok()?
                .parse::<f64>()
                .ok()
        }
    }
    let mut p = Parser {
        bytes: s.as_bytes(),
        pos: 0,
    };
    let val = p.parse_expr()?;
    p.skip_ws();
    if p.pos == p.bytes.len() {
        Some(val)
    } else {
        None
    }
}

pub fn weekday_sun0(y: i32, m: u32, d: u32) -> usize {
    // 1970-01-01 (day 0) was Thursday (4)
    (days_from_civil(y, m, d) + 4).rem_euclid(7) as usize
}

fn japanese_era_year(year: i32) -> Option<String> {
    if year >= 2019 {
        let n = year - 2018;
        Some(if n == 1 {
            "令和元年".into()
        } else {
            format!("令和{n}年")
        })
    } else if year >= 1989 {
        let n = year - 1988;
        Some(if n == 1 {
            "平成元年".into()
        } else {
            format!("平成{n}年")
        })
    } else if year >= 1926 {
        let n = year - 1925;
        Some(if n == 1 {
            "昭和元年".into()
        } else {
            format!("昭和{n}年")
        })
    } else {
        None
    }
}

fn local_ymd_hm() -> Option<(i32, u32, u32, u32, u32)> {
    #[cfg(unix)]
    {
        let secs = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        let ptr = unsafe { libc::localtime_r(&secs, &mut tm) };
        if ptr.is_null() {
            return None;
        }
        Some((
            tm.tm_year + 1900,
            (tm.tm_mon + 1) as u32,
            tm.tm_mday as u32,
            tm.tm_hour as u32,
            tm.tm_min as u32,
        ))
    }
    #[cfg(not(unix))]
    {
        let secs = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
        // Fallback JST (UTC+9)
        let jst = secs + 9 * 3600;
        let days = jst.div_euclid(86400);
        let rem = jst.rem_euclid(86400) as u32;
        let (y, m, d) = civil_from_days(days);
        Some((y, m, d, rem / 3600, (rem % 3600) / 60))
    }
}

fn offset_days(y: i32, m: u32, d: u32, delta: i64) -> Option<(i32, u32, u32)> {
    let base = days_from_civil(y, m, d);
    Some(civil_from_days(base + delta))
}

fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = i64::from(y) - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + i64::from(m <= 2);
    (y as i32, m as u32, d as u32)
}
