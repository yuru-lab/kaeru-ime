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
    joyo_by_reading: HashMap<String, Vec<char>>,
    joyo_all_by_reading: HashMap<String, Vec<char>>,
}

impl TankanjiIndex {
    /// Builds an exhaustive `reading -> Vec<(rank, char)>` index from `KanjiReadingsTable`,
    /// official Joyo standalone readings from `data/joyo_kanji.tsv`, and standard
    /// Shinjitai↔Kyujitai/Itaiji propagation from `data/itaiji_variants.tsv`.
    pub fn from_kanji_table(table: &KanjiReadingsTable) -> Self {
        let mut buckets: HashMap<String, Vec<(usize, char)>> = HashMap::new();

        table.for_each_single(|ch, rank, rd| {
            let norm = normalize_hiragana(rd);
            if norm.is_empty() || norm.chars().count() > 8 {
                return;
            }
            buckets.entry(norm).or_default().push((rank, ch));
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
            ranked.shrink_to_fit();
            by_reading_ranked.insert(rd, ranked);
        }

        let mut joyo_by_reading: HashMap<String, Vec<char>> = HashMap::with_capacity(1024);
        let mut joyo_all_by_reading: HashMap<String, Vec<char>> = HashMap::with_capacity(2048);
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
                        let bucket = joyo_by_reading.entry(rd.clone()).or_default();
                        if !bucket.contains(&ch) {
                            bucket.push(ch);
                        }
                        let all_bucket = joyo_all_by_reading.entry(rd).or_default();
                        if !all_bucket.contains(&ch) {
                            all_bucket.push(ch);
                        }
                    }
                }
            }
            if let Some(all_col) = cols.next() {
                for rd_raw in all_col.split(',') {
                    let rd = normalize_hiragana(rd_raw);
                    if !rd.is_empty() {
                        let all_bucket = joyo_all_by_reading.entry(rd).or_default();
                        if !all_bucket.contains(&ch) {
                            all_bucket.push(ch);
                        }
                    }
                }
            }
        }
        for v in joyo_by_reading.values_mut() {
            v.shrink_to_fit();
        }
        for v in joyo_all_by_reading.values_mut() {
            v.shrink_to_fit();
        }

        let mut idx = Self {
            by_reading_ranked,
            joyo_by_reading,
            joyo_all_by_reading,
        };
        idx.extend_variants_tsv(DEFAULT_ITAIJI_TSV);
        idx
    }

    /// Propagates Shinjitai↔Kyujitai/Itaiji variant mappings from TSV text:
    /// - `base_char<TAB>v1,v2,...`: propagates EVERY reading of `base_char` to `v1,v2,...`
    /// - `@reading<TAB>c1,c2,...`: attaches direct readings for standalone rare kanji
    pub fn extend_variants_tsv(&mut self, raw: &str) {
        let mut direct_rules: Vec<(String, Vec<char>)> = Vec::new();
        let mut variant_rules: Vec<(char, Vec<char>)> = Vec::new();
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
                    direct_rules.push((rd, variants));
                }
            } else if let Some(base_ch) = key_col.chars().next() {
                variant_rules.push((base_ch, variants));
            }
        }

        // Snapshot pre-itaiji base readings only for referenced base characters (non-transitive,
        // avoiding a persistent 80k-node `readings_by_kanji` map in RAM).
        if !variant_rules.is_empty() {
            let mut needed_bases: HashMap<char, Vec<(String, u8)>> =
                HashMap::with_capacity(variant_rules.len());
            for &(base_ch, _) in &variant_rules {
                needed_bases.entry(base_ch).or_default();
            }
            for (rd, rlist) in &self.by_reading_ranked {
                for &(rank, ch) in rlist {
                    if let Some(hits) = needed_bases.get_mut(&ch) {
                        hits.push((rd.clone(), rank));
                    }
                }
            }
            for (base_ch, variants) in variant_rules {
                if let Some(hits) = needed_bases.get(&base_ch) {
                    for (rd, base_rank) in hits {
                        let Some(rlist) = self.by_reading_ranked.get_mut(rd) else {
                            continue;
                        };
                        for &ch in &variants {
                            if !rlist.iter().any(|&(_, c)| c == ch) {
                                rlist.push((base_rank.saturating_add(1), ch));
                            }
                        }
                    }
                }
            }
        }

        for (rd, variants) in direct_rules {
            let rlist = self.by_reading_ranked.entry(rd).or_default();
            for ch in variants {
                if !rlist.iter().any(|&(_, c)| c == ch) {
                    rlist.push((1, ch));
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

    /// Returns true if `ch` has `reading` as any official Joyo Kanji reading (standalone or okurigana stem).
    #[inline]
    pub fn is_joyo_reading(&self, reading: &str, ch: char) -> bool {
        if let Some(chars) = self.joyo_all_by_reading.get(reading) {
            return chars.contains(&ch);
        }
        let norm = normalize_hiragana(reading);
        self.joyo_all_by_reading
            .get(&norm)
            .is_some_and(|chars| chars.contains(&ch))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extend_variants_tsv_is_non_transitive_across_rules_and_direct_entries() {
        let mut idx = TankanjiIndex::default();
        idx.by_reading_ranked
            .insert("たか".to_string(), vec![(0, '高')]);

        // In one TSV pass:
        // - `高 -> 髙` propagates `たか` from pre-existing `高` to `髙`
        // - `髙 -> 䯨` must NOT transitively copy `たか` from newly added `髙` to `䯨`
        // - `@レア -> 稀` + `稀 -> 希` must NOT transitively copy `れあ` to `希`
        idx.extend_variants_tsv("高\t髙\n髙\t䯨\n@れあ\t稀\n稀\t希\n");

        let taka_chars: Vec<char> = idx.lookup_ranked("たか").iter().map(|&(_, c)| c).collect();
        assert!(taka_chars.contains(&'高'));
        assert!(taka_chars.contains(&'髙'));
        assert!(
            !taka_chars.contains(&'䯨'),
            "variant propagation must be non-transitive within one TSV pass: {taka_chars:?}"
        );

        let rea_chars: Vec<char> = idx.lookup_ranked("れあ").iter().map(|&(_, c)| c).collect();
        assert_eq!(rea_chars, vec!['稀']);
    }
}
