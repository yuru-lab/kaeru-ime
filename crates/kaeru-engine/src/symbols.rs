//! Data-driven Japanese IME symbol & special-character lookup engine.
//!
//! Zero hardcoded symbol lists in Rust logic: loads default mappings from `data/symbols.tsv`
//! (embedded at compile time) and supports runtime extension/override from external TSV files.
use crate::decoder::CandidateItem;
use crate::typo::{normalize_hiragana, EditKind};
use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

const DEFAULT_SYMBOLS_TSV: &str = include_str!("../../../data/symbols.tsv");

/// Runtime-extensible symbol lookup table (`reading -> ordered unique symbols`).
#[derive(Clone, Debug, Default)]
pub struct SymbolTable {
    by_reading: HashMap<String, Vec<String>>,
}

impl SymbolTable {
    /// Parses a reading, space-separated symbols, optional category and optional
    /// space-separated alternative readings, separated by tabs.
    pub fn from_tsv(raw: &str) -> Self {
        let mut table = Self::default();
        table.extend_from_tsv(raw);
        table
    }

    /// Extends or appends symbols from TSV text (deduplicated, preserving order).
    pub fn extend_from_tsv(&mut self, raw: &str) {
        for line in raw.trim_start_matches('\u{feff}').lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let mut cols = trimmed.split('\t');
            let Some(rd_raw) = cols.next() else { continue };
            let Some(syms_raw) = cols.next() else { continue };
            let _category = cols.next();
            let aliases = cols.next().unwrap_or_default().split_whitespace();
            for reading in std::iter::once(rd_raw).chain(aliases) {
                let rd = normalize_hiragana(reading);
                if rd.is_empty() {
                    continue;
                }
                let entry = self.by_reading.entry(rd).or_default();
                for sym in syms_raw.split_whitespace() {
                    if !entry.iter().any(|x| x == sym) {
                        entry.push(sym.to_string());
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

    /// Returns all symbols registered for a reading (O(1) lookup).
    pub fn lookup(&self, reading: &str) -> &[String] {
        let norm = normalize_hiragana(reading);
        self.by_reading
            .get(&norm)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Returns matching symbols as `CandidateItem`s for symbol rewriting.
    pub fn candidates(&self, reading: &str, base_score: f32) -> Vec<CandidateItem> {
        self.lookup(reading)
            .iter()
            .enumerate()
            .map(|(i, sym)| CandidateItem {
                text: sym.clone(),
                source: "symbol".into(),
                score: base_score - (i as f32) * 0.05,
                edit_kind: EditKind::Exact,
                reading_verified: true,
            })
            .collect()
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
pub fn lookup_symbols(reading: &str) -> &'static [String] {
    default_symbol_table().lookup(reading)
}

/// Convenience `CandidateItem` builder against the default `data/symbols.tsv` table.
pub fn symbol_candidates(reading: &str, base_score: f32) -> Vec<CandidateItem> {
    default_symbol_table().candidates(reading, base_score)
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
        .flat_map(|(_, symbols)| symbols.iter().filter_map(|s| s.parse::<char>().ok()))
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
