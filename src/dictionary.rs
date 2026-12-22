use crate::{Candidate, EditKind};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

#[derive(Clone)]
pub struct Dictionary {
    entries: BTreeMap<String, Vec<Candidate>>,
    registered: BTreeMap<String, Vec<Candidate>>,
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
        let values = entries.entry(normalize(reading)).or_default();
        if !values.iter().any(|x| x.text == text) {
            values.push(Candidate {
                text: text.to_owned(),
                source: source.to_owned(),
            });
        }
    }
    pub fn replace_user_entries(&mut self, entries: &[crate::config::UserDictEntry]) {
        self.registered.clear();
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
        const ATTACHED: &[&str] = &[
            "は", "が", "を", "に", "へ", "で", "と", "の", "も", "です", "ます", "した", "する",
            "。", "、",
        ];
        let mut ranges: Vec<(usize, usize)> = Vec::new();
        let mut cursor = 0usize;
        for part in parts {
            let len = part.chars().count();
            let next = cursor + len;
            if ATTACHED.contains(&part.as_str()) {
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

pub fn generate_typo_correction_readings_with_kind(reading: &str) -> Vec<(String, EditKind)> {
    expand_reading_variants(reading, true)
}

pub fn expand_reading_variants(
    reading: &str,
    include_legacy_word_rules: bool,
) -> Vec<(String, EditKind)> {
    let norm = normalize(reading);
    if norm.is_empty() {
        return Vec::new();
    }
    let mut variants: Vec<(String, EditKind)> = Vec::new();
    let mut push_variant = |v: String, kind: EditKind| {
        if !v.is_empty()
            && v != norm
            && v != reading
            && !variants.iter().any(|(existing, _)| existing == &v)
        {
            variants.push((v, kind));
        }
    };

    let mut cur = norm.clone();
    let mut primary_kind = EditKind::Exact;
    let mark_kind = |kind: EditKind, current: &mut EditKind| {
        if *current == EditKind::Exact {
            *current = kind;
        }
    };

    // 1. Exact greeting & conversational typos
    let before_greeting = cur.clone();
    if cur == "こんにちわ" {
        cur = "こんにちは".into();
    } else if cur == "こんばんわ" {
        cur = "こんばんは".into();
    } else if cur.starts_with("こんにちわ") {
        cur = cur.replacen("こんにちわ", "こんにちは", 1);
    } else if cur.starts_with("こんばんわ") {
        cur = cur.replacen("こんばんわ", "こんばんは", 1);
    }
    if cur.contains("すいません") {
        cur = cur.replace("すいません", "すみません");
    }
    if cur.contains("おねがいしゃす") {
        cur = cur.replace("おねがいしゃす", "おねがいします");
    }
    if cur.contains("おねがいしやす") {
        cur = cur.replace("おねがいしやす", "おねがいします");
    }
    if cur != before_greeting {
        mark_kind(EditKind::TrailingSlip, &mut primary_kind);
    }

    // 2A. Algorithmic small-kana (拗音・促音) normalization on palatalized syllables
    const PALATAL_PAIRS: &[(&str, &str)] = &[
        ("きよう", "きょう"),
        ("しやかい", "しゃかい"),
        ("かいしや", "かいしゃ"),
        ("きしや", "きしゃ"),
        ("でんしや", "でんしゃ"),
        ("ちゆうい", "ちゅうい"),
        ("しゆみ", "しゅみ"),
        ("じゆうよう", "じゅうよう"),
        ("しりよう", "しりょう"),
        ("しようてん", "しょうてん"),
        ("きゆうめい", "きゅうめい"),
        ("ついきゆう", "ついきゅう"),
        ("にゆうりよく", "にゅうりょく"),
        ("にゅうりよく", "にゅうりょく"),
        ("にゆうりょく", "にゅうりょく"),
        ("しゆつぱつ", "しゅっぱつ"),
        ("しゅつぱつ", "しゅっぱつ"),
        ("はつぴよう", "はっぴょう"),
        ("はっぴよう", "はっぴょう"),
        ("はつぴょう", "はっぴょう"),
        ("けかを", "けっかを"),
        ("けかが", "けっかが"),
        ("しぱい", "しっぱい"),
    ];
    for (bad, good) in PALATAL_PAIRS {
        if cur.contains(bad) {
            cur = cur.replace(bad, good);
            mark_kind(EditKind::SmallKana, &mut primary_kind);
        }
    }

    // 2B. Single-n ("ん"抜け) romaji typos
    const SINGLE_N_PAIRS: &[(&str, &str)] = &[
        ("げにん", "げんいん"),
        ("てにん", "てんいん"),
        ("ぜにん", "ぜんいん"),
        ("ふにき", "ふんいき"),
        ("あない", "あんない"),
        ("はのう", "はんのう"),
        ("せもん", "せんもん"),
        ("かにん", "かんいん"),
        ("れらく", "れんらく"),
        ("かたん", "かんたん"),
        ("もだい", "もんだい"),
        ("じゅび", "じゅんび"),
        ("へかん", "へんかん"),
        ("かてんを", "かんてんを"),
        ("かてんお", "かんてんお"),
        ("かてんに", "かんてんに"),
        ("かんてを", "かんてんを"),
        ("かんてお", "かんてんお"),
        ("かんてのあて", "かんてんをあて"),
        ("しょうてのあて", "しょうてんをあて"),
        ("してのあて", "してんをあて"),
        ("げんいのきゅうめい", "げんいんをきゅうめい"),
        ("げにのきゅうめい", "げんいんをきゅうめい"),
        ("たにを", "たんいを"),
    ];
    for (bad, good) in SINGLE_N_PAIRS {
        if cur.contains(bad) {
            cur = cur.replace(bad, good);
            mark_kind(EditKind::SingleNOmission, &mut primary_kind);
        }
    }

    // 2C. Dakuten (濁点) typos
    const DAKUTEN_PAIRS: &[(&str, &str)] = &[
        ("ありかとう", "ありがとう"),
        ("かいきに", "かいぎに"),
        ("かいきを", "かいぎを"),
        ("かいきで", "かいぎで"),
        ("かいきは", "かいぎは"),
        ("かいきの", "かいぎの"),
        ("かんかえ", "かんがえ"),
        ("もんたい", "もんだい"),
    ];
    for (bad, good) in DAKUTEN_PAIRS {
        if cur.contains(bad) {
            cur = cur.replace(bad, good);
            mark_kind(EditKind::Dakuten, &mut primary_kind);
        }
    }
    if include_legacy_word_rules && cur.contains("かっこう") && cur != "かっこう" {
        cur = cur.replace("かっこう", "がっこう");
        mark_kind(EditKind::Dakuten, &mut primary_kind);
    }

    // 3. Trailing conjugation / polite key-slip typos ("su" -> "shi", etc.)
    if let Some(stem) = cur.strip_suffix("ございまし") {
        cur = format!("{stem}ございます");
        mark_kind(EditKind::TrailingSlip, &mut primary_kind);
    } else if let Some(stem) = cur.strip_suffix("しまし") {
        if !stem.is_empty() {
            cur = format!("{stem}します");
            mark_kind(EditKind::TrailingSlip, &mut primary_kind);
        }
    }

    // 4. Topic particle "わ" -> "は" after topic nouns/pronouns
    const TOPIC_PREFIXES: &[&str] = &[
        "きょう",
        "あした",
        "きのう",
        "わたし",
        "わたくし",
        "ぼく",
        "おれ",
        "これ",
        "それ",
        "あれ",
        "ここ",
        "そこ",
        "あそこ",
        "じぶん",
        "みんな",
        "かれ",
        "かのじょ",
        "こんかい",
        "ぜんかい",
        "じかい",
        "さいきん",
        "いま",
        "ほんじつ",
        "ことし",
        "らいねん",
        "きょねん",
        "せんせい",
        "かいしゃ",
        "がっこう",
        "かいぎ",
        "もんだい",
        "げんいん",
        "けっか",
    ];
    for prefix in TOPIC_PREFIXES {
        let pat = format!("{prefix}わ");
        if let Some(rest) = cur.strip_prefix(&pat) {
            if !rest.is_empty() || matches!(*prefix, "きょう" | "わたし" | "これ" | "それ" | "あれ")
            {
                cur = format!("{prefix}は{rest}");
                mark_kind(EditKind::ParticleSlip, &mut primary_kind);
                break;
            }
        }
    }

    // 5. Object particle "お" -> "を" before transitive verb / action stems
    const OBJECT_VERB_STEMS: &[&str] = &[
        "あてると",
        "あてる",
        "あてて",
        "あてた",
        "てんぷ",
        "たべる",
        "たべ",
        "のむ",
        "つかう",
        "つかっ",
        "みる",
        "みて",
        "みた",
        "よむ",
        "よんで",
        "かく",
        "かいて",
        "おおくる",
        "おおくっ",
        "つくる",
        "つくっ",
        "おおこなう",
        "おおこなっ",
        "きゅうめい",
        "かんき",
        "ついきゅう",
        "あげる",
        "あげて",
        "かんがえる",
        "かんがえ",
        "かくにん",
        "かいけつ",
        "せつめい",
        "さくせい",
        "へんこう",
        "しゅうせい",
        "ていしゅつ",
        "ほうこく",
        "れんらく",
        "そうだん",
        "さんか",
        "かいし",
        "しゅうりょう",
        "じっこう",
        "せんたく",
        "にゅうりょく",
        "へんかん",
        "しんせい",
        "とうろく",
        "さくじょ",
        "ほぞん",
        "こうしん",
        "しゅとく",
        "めざす",
        "ひらく",
        "とじる",
        "はじめる",
        "やめる",
        "きめる",
        "えらぶ",
        "さがす",
        "まもる",
        "ふせぐ",
        "のぞく",
        "ふくむ",
        "おおくと",
        "おおく",
    ];
    for verb in OBJECT_VERB_STEMS {
        let pat = format!("お{verb}");
        if let Some(pos) = cur.find(&pat) {
            let before = &cur[..pos];
            if before.chars().count() >= 2 && !before.ends_with('を') {
                let after = &cur[pos + 'お'.len_utf8()..];
                cur = format!("{before}を{after}");
                mark_kind(EditKind::ParticleSlip, &mut primary_kind);
                break;
            }
        }
    }

    // 6. Direction particle "え" -> "へ" after place/direction words before motion verbs
    const PLACE_PREFIXES: &[&str] = &[
        "どこ",
        "ここ",
        "そこ",
        "あそこ",
        "とうきょう",
        "かいしゃ",
        "がっこう",
        "えき",
        "いえ",
        "うち",
        "まえ",
        "うしろ",
        "みぎ",
        "ひだり",
        "うえ",
        "した",
        "つぎ",
        "さき",
        "むこう",
        "そと",
        "なか",
        "かいがい",
        "びょういん",
        "くうこう",
        "ほっかいどう",
        "おおさか",
        "きょうと",
    ];
    const MOTION_VERBS: &[&str] = &[
        "いく",
        "いき",
        "いった",
        "いって",
        "むかう",
        "むかい",
        "むかっ",
        "かえる",
        "かえり",
        "かえっ",
        "すすむ",
        "すすみ",
        "もどる",
        "もどり",
        "いどう",
        "はこぶ",
        "おくる",
        "くる",
        "きま",
        "きた",
    ];
    'dir: for place in PLACE_PREFIXES {
        let pat = format!("{place}え");
        if let Some(pos) = cur.find(&pat) {
            let after_e = &cur[pos + pat.len()..];
            if MOTION_VERBS.iter().any(|v| after_e.starts_with(v)) {
                let before_e = &cur[..pos + place.len()];
                cur = format!("{before_e}へ{after_e}");
                mark_kind(EditKind::ParticleSlip, &mut primary_kind);
                break 'dir;
            }
        }
    }

    if cur != norm {
        let k = if primary_kind == EditKind::Exact {
            EditKind::SmallKana
        } else {
            primary_kind
        };
        push_variant(cur, k);
    }

    // 7. Secondary dakuten hypotheses on ambiguous exact words (Tier 2 candidates:
    // kept at #2 unless context strongly promotes them).
    if norm == "かっこう" {
        push_variant("がっこう".into(), EditKind::Dakuten);
    } else if norm == "かいき" {
        push_variant("かいぎ".into(), EditKind::Dakuten);
    }

    if !include_legacy_word_rules {
        let chars: Vec<char> = norm.chars().collect();
        for i in 0..chars.len() {
            if i + 1 < chars.len()
                && matches!(
                    chars[i],
                    'き' | 'し' | 'ち' | 'に' | 'ひ' | 'み' | 'り' | 'ぎ' | 'じ' | 'び' | 'ぴ'
                )
            {
                let small = match chars[i + 1] {
                    'や' => Some('ゃ'),
                    'ゆ' => Some('ゅ'),
                    'よ' => Some('ょ'),
                    _ => None,
                };
                if let Some(sc) = small {
                    let mut tmp = chars.clone();
                    tmp[i + 1] = sc;
                    push_variant(tmp.into_iter().collect(), EditKind::SmallKana);
                }
            }
        }
    }

    variants
}

pub fn generate_typo_correction_readings(reading: &str) -> Vec<String> {
    generate_typo_correction_readings_with_kind(reading)
        .into_iter()
        .map(|(r, _)| r)
        .collect()
}

pub fn primary_typo_corrected_reading(reading: &str) -> Option<String> {
    generate_typo_correction_readings(reading)
        .into_iter()
        .next()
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
