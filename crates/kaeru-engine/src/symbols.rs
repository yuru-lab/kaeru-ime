//! Data-driven Japanese IME symbol & special-character lookup engine.
//!
//! Zero hardcoded symbol lists in Rust logic: loads default mappings from `data/symbols.tsv`
//! (embedded at compile time) and supports runtime extension/override from external TSV files.
use crate::typo::normalize_hiragana;
use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

const DEFAULT_SYMBOLS_TSV: &str = include_str!("../../../data/symbols.tsv");

/// Symbol category parsed from column 3 of `data/symbols.tsv`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SymbolCategory {
    Emoji,
    Kaomoji,
    Punct,
    Arrow,
    Bracket,
    Math,
    Shape,
    Greek,
    Box,
    General,
    Unit,
    Numeral,
    Misc,
}

impl SymbolCategory {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim).unwrap_or("") {
            "emoji" => Self::Emoji,
            "kaomoji" => Self::Kaomoji,
            "punct" => Self::Punct,
            "arrow" => Self::Arrow,
            "bracket" => Self::Bracket,
            "math" => Self::Math,
            "shape" => Self::Shape,
            "greek" => Self::Greek,
            "box" => Self::Box,
            "general" => Self::General,
            "unit" => Self::Unit,
            "numeral" => Self::Numeral,
            _ => Self::Misc,
        }
    }

    #[inline]
    pub const fn is_emoji_or_kaomoji(self) -> bool {
        matches!(self, Self::Emoji | Self::Kaomoji)
    }
}

/// A single symbol/emoji entry with its parsed category.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolEntry {
    pub text: String,
    pub category: SymbolCategory,
}

impl PartialEq<str> for SymbolEntry {
    fn eq(&self, other: &str) -> bool {
        self.text == other
    }
}

impl PartialEq<&str> for SymbolEntry {
    fn eq(&self, other: &&str) -> bool {
        self.text == *other
    }
}

fn canonical_symbol_key(sym: &str) -> String {
    sym.chars().filter(|&c| c != '\u{FE0F}').collect()
}

/// Runtime-extensible symbol lookup table (`reading -> ordered unique categorized symbols`).
#[derive(Clone, Debug, Default)]
pub struct SymbolTable {
    by_reading: HashMap<String, Vec<SymbolEntry>>,
}

impl SymbolTable {
    /// Parses a reading, space-separated symbols, optional category and optional
    /// space-separated alternative readings, separated by tabs.
    pub fn from_tsv(raw: &str) -> Self {
        let mut table = Self::default();
        table.extend_from_tsv(raw);
        table
    }

    /// Extends or appends symbols from TSV text (VS16-canonicalized & deduplicated, preserving order).
    pub fn extend_from_tsv(&mut self, raw: &str) {
        for line in raw.trim_start_matches('\u{feff}').lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let mut cols = trimmed.split('\t');
            let Some(rd_raw) = cols.next() else { continue };
            let Some(syms_raw) = cols.next() else { continue };
            let category = SymbolCategory::parse(cols.next());
            let aliases = cols.next().unwrap_or_default().split_whitespace();
            for reading in std::iter::once(rd_raw).chain(aliases) {
                let rd = normalize_hiragana(reading);
                if rd.is_empty() {
                    continue;
                }
                let entry_list = self.by_reading.entry(rd).or_default();
                for sym in syms_raw.split_whitespace() {
                    let key = canonical_symbol_key(sym);
                    if let Some(existing) = entry_list
                        .iter_mut()
                        .find(|x| canonical_symbol_key(&x.text) == key)
                    {
                        if sym.contains('\u{FE0F}') && !existing.text.contains('\u{FE0F}') {
                            existing.text = sym.to_string();
                        }
                        if category == SymbolCategory::Emoji {
                            existing.category = SymbolCategory::Emoji;
                        }
                    } else {
                        entry_list.push(SymbolEntry {
                            text: sym.to_string(),
                            category,
                        });
                    }
                }
            }
        }
    }

    /// Loads additional symbol definitions from an external TSV file on disk.
    pub fn extend_from_file(&mut self, path: &Path) -> Result<(), String> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| format!("failed to read symbol TSV {}: {e}", path.display()))?;
        self.extend_from_tsv(&raw);
        Ok(())
    }

    /// Returns all categorized symbols registered for a reading (O(1) lookup).
    pub fn lookup(&self, reading: &str) -> &[SymbolEntry] {
        let norm = normalize_hiragana(reading);
        self.by_reading
            .get(&norm)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn reading_count(&self) -> usize {
        self.by_reading.len()
    }
}

/// Process-wide default `SymbolTable` loaded once from `data/symbols.tsv`.
pub fn default_symbol_table() -> &'static SymbolTable {
    static DEFAULT: OnceLock<SymbolTable> = OnceLock::new();
    DEFAULT.get_or_init(|| SymbolTable::from_tsv(DEFAULT_SYMBOLS_TSV))
}

/// Convenience O(1) lookup against the default `data/symbols.tsv` table.
pub fn lookup_symbols(reading: &str) -> &'static [SymbolEntry] {
    default_symbol_table().lookup(reading)
}

#[test]
fn basic_symbols_have_standalone_candidates_under_kana_readings() {
    // Independent inventory: JIS X 0208 rows 1–2 (except space), 6, 8 and CP932
    // row 13 plus its differing mappings for rows 1–2.
    let expected = concat!(
        "、。，．・：；？！゛゜´｀¨＾￣＿ヽヾゝゞ〃仝々〆〇ー―‐／＼〜‖｜…‥‘’“”",
        "（）〔〕［］｛｝〈〉《》「」『』【】＋−±×÷＝≠＜＞≦≧∞∴♂♀°′″℃￥＄¢£％＃＆＊＠§☆★○●◎◇",
        "◆□■△▲▽▼※〒→←↑↓〓∈∋⊆⊇⊂⊃∪∩∧∨¬⇒⇔∀∃∠⊥⌒∂∇≡≒≪≫√∽∝∵∫∬Å‰♯♭♪†‡¶◯",
        "ΑΒΓΔΕΖΗΘΙΚΛΜΝΞΟΠΡΣΤΥΦΧΨΩαβγδεζηθικλμνξοπρστυφχψω",
        "─│┌┐┘└├┬┤┴┼━┃┏┓┛┗┣┳┫┻╋┠┯┨┷┿┝┰┥┸╂",
        "～∥－￠￡￢①②③④⑤⑥⑦⑧⑨⑩⑪⑫⑬⑭⑮⑯⑰⑱⑲⑳ⅠⅡⅢⅣⅤⅥⅦⅧⅨⅩ",
        "㍉㌔㌢㍍㌘㌧㌃㌶㍑㍗㌍㌦㌣㌫㍊㌻㎜㎝㎞㎎㎏㏄㎡㍻〝〟№㏍℡㊤㊥㊦㊧㊨㈱㈲㈹㍾㍽㍼∮∑∟⊿",
    );
    let named: std::collections::HashSet<_> = default_symbol_table()
        .by_reading
        .iter()
        .filter(|(reading, _)| reading.chars().all(|c| matches!(c, 'ぁ'..='ゖ' | 'ー')))
        .flat_map(|(_, symbols)| symbols.iter().filter_map(|s| s.text.parse::<char>().ok()))
        .collect();
    let missing: String = expected
        .chars()
        .chain(('!'..='~').filter(char::is_ascii_punctuation))
        .filter(|c| !named.contains(c))
        .collect();
    assert!(
        missing.is_empty(),
        "expected kana readings for every basic symbol, missing {missing}. Add names in data/symbols.tsv"
    );
}

#[test]
fn vs16_dedup_upgrades_form_and_category_to_emoji() {
    let tbl = SymbolTable::from_tsv("はれ\t☀\tmisc\nはれ\t☀️\temoji\n");
    let entries = tbl.lookup("はれ");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].text, "☀️");
    assert_eq!(entries[0].category, SymbolCategory::Emoji);
}
