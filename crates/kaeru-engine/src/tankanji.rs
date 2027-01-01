//! Data-driven exhaustive single-kanji (`単漢字`) & Shinjitai↔Kyujitai/Itaiji reverse-lookup index.
//!
//! Zero hardcoded character tables in Rust:
//!   1. Reads ALL 6,324+ single kanji readings from `KanjiReadingsTable` (`KRUKLX01`)
//!   2. Loads standard Shinjitai↔Kyujitai/Itaiji propagation rules from `data/itaiji_variants.tsv`
//!      (embedded default + runtime extensible via `extend_variants_tsv` / `extend_variants_file`)
//!   3. Embeds official 2,136 Joyo Kanji standalone ON / bare-KUN readings from `data/joyo_kanji.tsv`
//!      so `rank_tankanji_candidates` surfaces official Joyo readings in Tier 0 ahead of non-Joyo / secondary kanji
//!   4. Automatically propagates EVERY reading of a Shinjitai kanji (`高` -> `たか/こう/...`) to
//!      all its Kyujitai/Itaiji variants (`髙`).
use crate::lexicon::KanjiReadingsTable;
use crate::typo::normalize_hiragana;
use std::collections::HashMap;
use std::path::Path;

const DEFAULT_ITAIJI_TSV: &str = include_str!("../../../data/itaiji_variants.tsv");
const DEFAULT_JOYO_TSV: &str = include_str!("../../../data/joyo_kanji.tsv");

/// O(1) reverse index mapping normalized hiragana readings to ALL matching single Kanji characters.
#[derive(Clone, Debug, Default)]
pub struct TankanjiIndex {
    by_reading_ranked: HashMap<String, Vec<(u8, char)>>,
    readings_by_kanji: HashMap<char, Vec<String>>,
    joyo_by_reading: HashMap<String, Vec<char>>,
}

impl TankanjiIndex {
    /// Builds an exhaustive `reading -> Vec<(rank, char)>` index from `KanjiReadingsTable`,
    /// official Joyo standalone readings from `data/joyo_kanji.tsv`, and standard
    /// Shinjitai↔Kyujitai/Itaiji propagation from `data/itaiji_variants.tsv`.
    pub fn from_kanji_table(table: &KanjiReadingsTable) -> Self {
        let mut buckets: HashMap<String, Vec<(usize, char)>> = HashMap::new();
        let mut readings_by_kanji: HashMap<char, Vec<String>> = HashMap::new();

        table.for_each_single(|ch, rank, rd| {
            let norm = normalize_hiragana(rd);
            if norm.is_empty() || norm.chars().count() > 8 {
                return;
            }
            buckets.entry(norm.clone()).or_default().push((rank, ch));
            let rlist = readings_by_kanji.entry(ch).or_default();
            if !rlist.contains(&norm) {
                rlist.push(norm);
            }
        });

        let mut by_reading_ranked: HashMap<String, Vec<(u8, char)>> =
            HashMap::with_capacity(buckets.len() + 64);
        for (rd, mut items) in buckets {
            items.sort_unstable_by_key(|&(rank, ch)| (rank, ch as u32));
            let mut ranked = Vec::with_capacity(items.len());
            for (rank, ch) in items {
                if !ranked.iter().any(|&(_, c)| c == ch) {
                    ranked.push((rank.min(255) as u8, ch));
                }
            }
            by_reading_ranked.insert(rd, ranked);
        }

        let mut joyo_by_reading: HashMap<String, Vec<char>> = HashMap::with_capacity(1024);
        for line in DEFAULT_JOYO_TSV.lines() {
            let t = line.trim();
            if t.is_empty() || t.starts_with('#') {
                continue;
            }
            let mut cols = t.split('\t');
            let Some(ch) = cols.next().and_then(|s| s.chars().next()) else {
                continue;
            };
            if let Some(rds_col) = cols.next() {
                for rd_raw in rds_col.split(',') {
                    let rd = normalize_hiragana(rd_raw);
                    if !rd.is_empty() {
                        let bucket = joyo_by_reading.entry(rd).or_default();
                        if !bucket.contains(&ch) {
                            bucket.push(ch);
                        }
                    }
                }
            }
        }

        let mut idx = Self {
            by_reading_ranked,
            readings_by_kanji,
            joyo_by_reading,
        };
        idx.extend_variants_tsv(DEFAULT_ITAIJI_TSV);
        idx
    }

    /// Propagates Shinjitai↔Kyujitai/Itaiji variant mappings from TSV text:
    /// - `base_char<TAB>v1,v2,...`: propagates EVERY reading of `base_char` to `v1,v2,...`
    /// - `@reading<TAB>c1,c2,...`: attaches direct readings for standalone rare kanji
    pub fn extend_variants_tsv(&mut self, raw: &str) {
        for line in raw.trim_start_matches('\u{feff}').lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let mut cols = trimmed.split('\t');
            let Some(key_col) = cols.next().map(str::trim) else {
                continue;
            };
            let Some(val_col) = cols.next().map(str::trim) else {
                continue;
            };
            if key_col.is_empty() || val_col.is_empty() {
                continue;
            }
            let variants: Vec<char> = val_col
                .split(',')
                .filter_map(|s| s.trim().chars().next())
                .collect();
            if variants.is_empty() {
                continue;
            }
            if let Some(rd_raw) = key_col.strip_prefix('@') {
                let rd = normalize_hiragana(rd_raw);
                if !rd.is_empty() {
                    let rlist = self.by_reading_ranked.entry(rd).or_default();
                    for ch in variants {
                        if !rlist.iter().any(|&(_, c)| c == ch) {
                            rlist.push((1, ch));
                        }
                    }
                }
            } else if let Some(base_ch) = key_col.chars().next() {
                if let Some(rds) = self.readings_by_kanji.get(&base_ch) {
                    for rd in rds {
                        let Some(rlist) = self.by_reading_ranked.get_mut(rd) else {
                            continue;
                        };
                        let base_rank = rlist
                            .iter()
                            .find(|&&(_, c)| c == base_ch)
                            .map_or(2, |&(r, _)| r);
                        for &ch in &variants {
                            if !rlist.iter().any(|&(_, c)| c == ch) {
                                rlist.push((base_rank.saturating_add(1), ch));
                            }
                        }
                    }
                }
            }
        }
    }

    /// Extends variant mappings from an external TSV file on disk.
    pub fn extend_variants_file(&mut self, path: &Path) -> Result<(), String> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| format!("failed to read itaiji TSV {}: {e}", path.display()))?;
        self.extend_variants_tsv(&raw);
        Ok(())
    }

    /// Number of indexed readings.
    pub fn reading_count(&self) -> usize {
        self.by_reading_ranked.len()
    }

    /// Returns official Joyo Kanji whose standalone ON or bare-KUN reading matches `reading`.
    #[inline]
    pub fn joyo_chars(&self, reading: &str) -> &[char] {
        if let Some(chars) = self.joyo_by_reading.get(reading) {
            return chars.as_slice();
        }
        let norm = normalize_hiragana(reading);
        self.joyo_by_reading
            .get(&norm)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Returns ALL matching single kanji characters for `reading` paired with their
    /// reading-priority rank from `KanjiReadingsTable` (`0`/`1` = primary reading, `>= 2` = secondary/nanori).
    pub fn lookup_ranked(&self, reading: &str) -> &[(u8, char)] {
        let norm = normalize_hiragana(reading);
        self.by_reading_ranked
            .get(&norm)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}
