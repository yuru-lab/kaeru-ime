use crate::{Candidate, EditKind};
use kaeru_engine::reading_cursor::{dropped_consonant, match_reading_slice};
use kaeru_engine::segmenter::is_noun_particle;
use kaeru_engine::typo::{is_dakuten_pair, is_particle_or_slip_pair, is_small_kana_pair};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

#[derive(Clone)]
pub struct Dictionary {
    entries: BTreeMap<String, Vec<Candidate>>,
    registered: BTreeMap<String, Vec<Candidate>>,
    readings_by_surface: HashMap<String, Vec<String>>,
}

impl Default for Dictionary {
    fn default() -> Self {
        Self::demo()
    }
}
impl Dictionary {
    pub fn demo() -> Self {
        let mut d = Self {
            entries: BTreeMap::new(),
            registered: BTreeMap::new(),
            readings_by_surface: HashMap::new(),
        };
        for line in include_str!("../data/demo_dictionary.tsv").lines() {
            if let Some((reading, value)) = line.split_once('\t') {
                for text in value.split('|') {
                    d.add(reading, text, "sample_dictionary");
                }
            }
        }
        d
    }
    pub fn add(&mut self, reading: &str, text: &str, source: &str) {
        let entries = if source == "user_dictionary" {
            &mut self.registered
        } else {
            &mut self.entries
        };
        let reading = normalize(reading);
        let values = entries.entry(reading.clone()).or_default();
        if !values.iter().any(|x| x.text == text) {
            if source == "user_dictionary" {
                self.readings_by_surface.entry(text.to_owned()).or_default().push(reading);
            }
            values.push(Candidate {
                text: text.to_owned(),
                source: source.to_owned(),
            });
        }
    }
    pub fn replace_user_entries(&mut self, entries: &[crate::config::UserDictEntry]) {
        self.registered.clear();
        self.readings_by_surface.clear();
        for e in entries {
            self.add(&e.reading, &e.surface, "user_dictionary");
        }
    }
    /// Import exported Mozc user dictionaries. POS/comment fields are retained in
    /// the original file, not interpreted by this prototype's minimal converter.
    /// The import is atomic: no partial dictionary is applied on invalid input.
    pub fn import_mozc(&mut self, path: &Path) -> Result<usize, String> {
        let metadata = std::fs::metadata(path).map_err(|e| e.to_string())?;
        if metadata.len() > 5 * 1024 * 1024 {
            return Err("dictionary exceeds 5 MiB".into());
        }
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        self.import_text(&text)
    }
    pub fn import_text(&mut self, text: &str) -> Result<usize, String> {
        let mut rows = Vec::new();
        for (i, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
            if line.starts_with('#') || line.trim().is_empty() {
                continue;
            }
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() < 3
                || cols[0].is_empty()
                || cols[1].is_empty()
                || cols[0].chars().count() > 128
                || cols[1].chars().count() > 128
                || cols[0].chars().chain(cols[1].chars()).any(char::is_control)
            {
                return Err(format!("invalid Mozc TSV at line {}", i + 1));
            }
            rows.push((cols[0].to_owned(), cols[1].to_owned()));
        }
        let n = rows.len();
        for (reading, text) in rows {
            self.add(&reading, &text, "user_dictionary");
        }
        Ok(n)
    }
    pub(crate) fn contains_word(&self, reading: &str, surface: &str) -> bool {
        let r = normalize(reading);
        [&self.entries, &self.registered].iter().any(|d| {
            d.get(&r)
                .is_some_and(|entries| entries.iter().any(|e| e.text == surface))
        })
    }
    pub(crate) fn has_registration(&self, reading: &str) -> bool {
        self.registered.contains_key(&normalize(reading))
    }

    pub(crate) fn registered_prefix(&self, reading: &str) -> impl Iterator<Item = (&str, &str)> {
        let prefix = normalize(reading);
        self.registered
            .range(prefix.clone()..)
            .take_while(move |(key, _)| key.starts_with(&prefix))
            .flat_map(|(key, items)| items.iter().map(move |c| (key.as_str(), c.text.as_str())))
    }

    /// Match the longest registered suffix and allow all its readings.
    pub(crate) fn registered_continuations<'a>(
        &'a self,
        context: &'a str,
    ) -> impl Iterator<Item = String> + 'a {
        use kaeru_engine::personal::is_secret_like_string;
        let boundary = context.char_indices().find_map(|(i, _)| {
            let prefix = &context[i..];
            self.readings_by_surface.get(prefix).map(|keys| (prefix, keys))
        });
        boundary.into_iter().flat_map(move |(prefix, keys)| {
            keys.iter().flat_map(move |key| {
                self.registered_prefix(key)
                    .filter(move |(r, s)| *r != key && !is_secret_like_string(s))
                    .filter_map(move |(_, s)| s.strip_prefix(prefix))
                    .filter(|suffix| !is_secret_like_string(suffix))
                    .map(str::to_owned)
            })
        })
    }

    /// Match the neural prefix prior: exact first, then the shortest untyped suffix.
    pub(crate) fn prefix_surfaces(&self, reading: &str) -> impl Iterator<Item = &str> {
        let mut hits: Vec<_> = self.registered_prefix(reading).collect();
        hits.sort_by_key(|(key, _)| key.len());
        hits.into_iter().map(|(_, text)| text)
    }

    pub(crate) fn prioritize_registered(
        &self,
        request: &crate::Request,
        candidates: &mut [Candidate],
    ) {
        if request.private || self.registered.is_empty() {
            return;
        }
        if let Some(entries) = self.registered.get(&normalize(&request.reading)) {
            candidates.sort_by_key(|c| {
                entries
                    .iter()
                    .position(|e| e.text == c.text)
                    .unwrap_or(usize::MAX)
            });
        }
    }

    pub fn user_entry_count(&self) -> usize {
        self.registered.values().map(Vec::len).sum()
    }

    fn entries_for(&self, key: &str, private: bool) -> impl Iterator<Item = &Candidate> {
        self.registered
            .get(key)
            .filter(|_| !private)
            .into_iter()
            .chain(self.entries.get(key))
            .flatten()
    }

    pub fn lookup(&self, reading: &str) -> Vec<Candidate> {
        self.lookup_for(reading, false)
    }
    pub(crate) fn lookup_for(&self, reading: &str, private: bool) -> Vec<Candidate> {
        let reading = normalize(reading);
        if reading.is_empty() {
            return Vec::new();
        }
        let mut results: Vec<Candidate> = Vec::new();
        for item in self.entries_for(&reading, private) {
            if !results.iter().any(|c| c.text == item.text) {
                results.push(item.clone());
                if results.len() == 64 {
                    return results;
                }
            }
        }
        // Transparent small demo segmentation, not a Mozc-quality lattice.
        if results.is_empty() {
            let chars: Vec<char> = reading.chars().collect();
            let mut memo = HashMap::new();
            if let Some(parts) = self.segment_parts(&chars, 0, private, &mut memo) {
                if let Some((first, tail)) = parts.split_first() {
                    let suffix: String = tail
                        .iter()
                        .filter_map(|p| self.entries_for(p, private).next())
                        .map(|c| c.text.as_str())
                        .collect();
                    for entry in self.entries_for(first, private).take(64) {
                        let combined = format!("{}{suffix}", entry.text);
                        if !results.iter().any(|x| x.text == combined) {
                            results.push(Candidate {
                                text: combined,
                                source: "sample_segmentation".into(),
                            });
                        }
                    }
                }
            }
        }
        let katakana: String = reading
            .chars()
            .map(|c| {
                if ('ぁ'..='ゖ').contains(&c) {
                    char::from_u32(c as u32 + 0x60).unwrap_or(c)
                } else {
                    c
                }
            })
            .collect();
        for text in [reading, katakana] {
            if !results.iter().any(|x| x.text == text) {
                results.push(Candidate {
                    text,
                    source: "literal".into(),
                });
            }
        }
        results.truncate(64);
        results
    }
    pub fn segment_readings(&self, reading: &str, private: bool) -> Vec<String> {
        let trimmed = reading.trim();
        let norm = normalize(trimmed);
        if norm.is_empty() {
            return Vec::new();
        }
        if self.entries_for(&norm, private).next().is_some() {
            return vec![trimmed.to_string()];
        }
        let orig_chars: Vec<char> = trimmed.chars().collect();
        let norm_chars: Vec<char> = norm.chars().collect();
        if orig_chars.len() != norm_chars.len() {
            return vec![trimmed.to_string()];
        }
        let mut memo = HashMap::new();
        let Some(parts) = self.segment_parts(&norm_chars, 0, private, &mut memo) else {
            return vec![trimmed.to_string()];
        };
        let mut ranges: Vec<(usize, usize)> = Vec::new();
        let mut cursor = 0usize;
        for part in parts {
            let len = part.chars().count();
            let next = cursor + len;
            if (len == 1 && part.starts_with(is_noun_particle))
                || matches!(
                    part.as_str(),
                    "です" | "ます" | "した" | "する" | "。" | "、"
                )
            {
                if let Some(last) = ranges.last_mut() {
                    last.1 = next;
                } else {
                    ranges.push((cursor, next));
                }
            } else {
                ranges.push((cursor, next));
            }
            cursor = next;
        }
        ranges
            .into_iter()
            .map(|(s, e)| orig_chars[s..e].iter().collect())
            .collect()
    }
    fn segment_parts(
        &self,
        chars: &[char],
        start: usize,
        private: bool,
        memo: &mut HashMap<usize, Option<Vec<String>>>,
    ) -> Option<Vec<String>> {
        if start == chars.len() {
            return Some(Vec::new());
        }
        if let Some(v) = memo.get(&start) {
            return v.clone();
        }
        let mut result = None;
        for end in (start + 1..=chars.len()).rev() {
            let part: String = chars[start..end].iter().collect();
            if self.entries_for(&part, private).next().is_some() {
                if let Some(mut rest) = self.segment_parts(chars, end, private, memo) {
                    let mut combined = vec![part];
                    combined.append(&mut rest);
                    result = Some(combined);
                    break;
                }
            }
        }
        memo.insert(start, result.clone());
        result
    }

    /// Only sample readings can supply a repair. Registrations are exact-only.
    pub(crate) fn typo_correction(
        &self,
        reading: &str,
        private: bool,
    ) -> Option<(String, EditKind)> {
        let norm = normalize(reading);
        let input: Vec<_> = norm.chars().collect();
        // Match the engine's short-reading search window.
        if !(3..=24).contains(&input.len()) {
            return None;
        }
        if self.entries.contains_key(&norm) {
            // A voicing alternative can remain manually selectable below the exact hit.
            return self.entries.keys().find_map(|word| {
                let mut diff = norm.chars().zip(word.chars()).filter(|(a, b)| a != b);
                let (a, b) = diff.next()?;
                (is_dakuten_pair(a, b)
                    && diff.next().is_none()
                    && word.chars().count() == input.len())
                .then(|| (word.clone(), EditKind::Dakuten))
            });
        }
        if !private
            && !self.registered.is_empty()
            && self
                .segment_parts(&input, 0, private, &mut HashMap::new())
                .is_some()
        {
            return None;
        }

        // Two edits cover a misspelled word plus its particle, or two small kana.
        // Keep the path with fewest edits, then fewest words, at each input boundary.
        let words: Vec<_> = self
            .entries
            .keys()
            .map(|word| (word, word.chars().collect::<Vec<_>>()))
            .collect();
        let mut best = vec![None; input.len() + 1];
        best[0] = Some((0, 0, String::new(), EditKind::Exact));
        for start in 0..input.len() {
            let Some((edits, parts, prefix, first)) = best[start].take() else {
                continue;
            };
            for (word, target) in &words {
                let Some((end, changes, kind)) = match_word(&input, start, target, 2 - edits)
                else {
                    continue;
                };
                let cost = (edits + changes, parts + 1);
                if best[end]
                    .as_ref()
                    .is_none_or(|(n, p, _, _)| cost < (*n, *p))
                {
                    let kind = if first == EditKind::Exact {
                        kind
                    } else {
                        first
                    };
                    best[end] = Some((cost.0, cost.1, format!("{prefix}{word}"), kind));
                }
            }
        }
        let (edits, _, text, kind) = best.pop()??;
        (edits != 0).then_some((text, kind))
    }
}

fn match_word(
    input: &[char],
    start: usize,
    word: &[char],
    budget: u8,
) -> Option<(usize, u8, EditKind)> {
    let typed = &input[start..];
    if word.is_empty() {
        return None;
    }
    if typed.starts_with(word) {
        return Some((start + word.len(), 0, EditKind::Exact));
    }
    if budget == 0 || word.len() > typed.len() + budget as usize {
        return None;
    }
    if let [particle] = word {
        return (start > 0
            && is_noun_particle(*particle)
            && is_particle_or_slip_pair(typed[0], *particle))
        .then_some((start + 1, 1, EditKind::ParticleSlip));
    }
    if word.len() < 3 {
        return None;
    }
    let at = typed.iter().zip(word).take_while(|(a, b)| a == b).count();
    let intended = word[at];
    let actual = typed.get(at).copied();
    // A word boundary cannot supply the preceding ん of a cross-kanji match.
    if at == 0 && !is_dakuten_pair(typed[0], intended) && typed.get(1) != Some(&intended) {
        return None;
    }
    if at > 0
        && actual.is_some_and(|c| {
            is_particle_or_slip_pair(c, intended) || dropped_consonant(c, intended)
        })
        && typed[at + 1..].starts_with(&word[at + 1..])
    {
        return Some((start + word.len(), 1, EditKind::TrailingSlip));
    }
    let (end, edits, _) = match_reading_slice(input, start, word, budget)
        .into_iter()
        .min_by_key(|&(_, edits, _)| edits)?;
    let kind = match actual {
        Some(c) if is_dakuten_pair(c, intended) => EditKind::Dakuten,
        Some(c) if is_small_kana_pair(c, intended) => EditKind::SmallKana,
        _ if word.len() == end - start => EditKind::Transposition,
        _ if intended == 'っ' => EditKind::SmallKana,
        _ => EditKind::SingleNOmission,
    };
    Some((end, edits, kind))
}

pub fn normalize(value: &str) -> String {
    value
        .trim()
        .chars()
        .map(|c| {
            if ('ァ'..='ヶ').contains(&c) {
                char::from_u32(c as u32 - 0x60).unwrap_or(c)
            } else {
                c
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn typo_requires_complete_dictionary_coverage() {
        let mut d = Dictionary::demo();
        let input = "りようせんおみる";
        assert_eq!(d.typo_correction(input, false), None);
        d.add("りょうせん", "稜線", "user_dictionary");
        assert_eq!(d.typo_correction(input, true), None);
        d.add("りょうせん", "稜線", "sample_dictionary");
        assert_eq!(
            d.typo_correction(input, false),
            Some(("りょうせんをみる".into(), EditKind::SmallKana))
        );
        assert_eq!(d.typo_correction("りようせんおみる未知", false), None);
        assert_eq!(d.typo_correction("りょうせんをみる", false), None);
        assert_eq!(d.typo_correction(&input.repeat(4), false), None);
        assert_eq!(d.typo_correction("にゆうりよくおみる", false), None);
        assert_eq!(
            d.typo_correction("にゆうりよく", false),
            Some(("にゅうりょく".into(), EditKind::SmallKana))
        );
        d.add("りようせん", "利用線", "user_dictionary");
        assert_eq!(d.typo_correction("りようせんをみる", false), None);
        assert_eq!(
            d.typo_correction("りようせんをみる", true),
            Some(("りょうせんをみる".into(), EditKind::SmallKana))
        );
    }

    #[test]
    fn homophones() {
        assert_eq!(Dictionary::demo().lookup("はし")[0].text, "橋");
    }
    #[test]
    fn katakana() {
        assert_eq!(Dictionary::demo().lookup("ハシ")[0].text, "橋");
    }
    #[test]
    fn literal_fallback() {
        assert_eq!(
            Dictionary::demo().lookup("みとうろく")[0].text,
            "みとうろく"
        );
    }
    #[test]
    fn segmentation() {
        assert_eq!(
            Dictionary::demo().lookup("きょうははれ")[0].text,
            "今日は晴れ"
        );
    }
    #[test]
    fn empty() {
        assert!(Dictionary::demo().lookup("").is_empty());
    }
    #[test]
    fn import() {
        let mut d = Dictionary::demo();
        assert_eq!(
            d.import_text("\u{feff}かえる\tカエル🐸\t名詞\tコメント\n")
                .unwrap(),
            1
        );
        assert_eq!(d.lookup("かえる")[0].text, "カエル🐸");
    }
    #[test]
    fn import_atomic() {
        let mut d = Dictionary::demo();
        assert!(d.import_text("かえる\t蛙\t名詞\ninvalid").is_err());
        assert_eq!(d.lookup("かえる")[0].text, "かえる");
    }
    #[test]
    fn duplicate() {
        let mut d = Dictionary::demo();
        d.add("はし", "橋", "test");
        assert_eq!(
            d.lookup("はし").iter().filter(|x| x.text == "橋").count(),
            1
        );
    }
}
