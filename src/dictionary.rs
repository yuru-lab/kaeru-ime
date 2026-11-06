use crate::Candidate;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

#[derive(Clone)]
pub struct Dictionary {
    entries: BTreeMap<String, Vec<Candidate>>,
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
        let values = self.entries.entry(normalize(reading)).or_default();
        if !values.iter().any(|x| x.text == text) {
            values.push(Candidate {
                text: text.to_string(),
                source: source.to_string(),
            });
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
    pub fn lookup(&self, reading: &str) -> Vec<Candidate> {
        let reading = normalize(reading);
        if reading.is_empty() {
            return Vec::new();
        }
        let mut results = self.entries.get(&reading).cloned().unwrap_or_default();
        // Transparent small demo segmentation, not a Mozc-quality lattice.
        if results.is_empty() {
            let chars: Vec<char> = reading.chars().collect();
            let mut memo = HashMap::new();
            if let Some(value) = self.segment(&chars, 0, &mut memo) {
                results.push(Candidate {
                    text: value,
                    source: "sample_segmentation".into(),
                });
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
        results.truncate(8);
        results
    }
    fn segment(
        &self,
        chars: &[char],
        start: usize,
        memo: &mut HashMap<usize, Option<String>>,
    ) -> Option<String> {
        if start == chars.len() {
            return Some(String::new());
        }
        if let Some(v) = memo.get(&start) {
            return v.clone();
        }
        let mut result = None;
        for end in (start + 1..=chars.len()).rev() {
            let part: String = chars[start..end].iter().collect();
            if let Some(entries) = self.entries.get(&part) {
                if let Some(rest) = self.segment(chars, end, memo) {
                    result = Some(format!("{}{}", entries[0].text, rest));
                    break;
                }
            }
        }
        memo.insert(start, result.clone());
        result
    }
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
