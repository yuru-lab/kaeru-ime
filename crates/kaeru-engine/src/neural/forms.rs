//! Dynamic numeral, calendar date, SI unit, and Latin-letter lattice rules.
use crate::{lattice::Node, reading_cursor::japanese_number_reading};
use std::sync::OnceLock;

pub(super) fn shared_rules() -> &'static Radix {
    static RULES: OnceLock<Radix> = OnceLock::new();
    RULES.get_or_init(rules)
}

/// Path-compressed trie for rule-generated reading prefixes.
#[derive(Default)]
pub(super) struct Radix {
    children: Vec<(String, Radix)>,
    outputs: Vec<String>,
}

impl Radix {
    pub(super) fn insert(&mut self, key: &str, outputs: Vec<String>) {
        if key.is_empty() {
            for text in outputs {
                if !self.outputs.contains(&text) {
                    self.outputs.push(text);
                }
            }
            return;
        }
        let first = key.chars().next().unwrap();
        let pos = self
            .children
            .binary_search_by_key(&first, |(s, _)| s.chars().next().unwrap());
        match pos {
            Err(i) => self.children.insert(
                i,
                (
                    key.into(),
                    Radix {
                        outputs,
                        ..Self::default()
                    },
                ),
            ),
            Ok(i) => {
                let (label, node) = &mut self.children[i];
                let common = key
                    .chars()
                    .zip(label.chars())
                    .take_while(|(a, b)| a == b)
                    .map(|(c, _)| c.len_utf8())
                    .sum();
                if common < label.len() {
                    let rest = label.split_off(common);
                    let old = std::mem::take(node);
                    node.children.push((rest, old));
                }
                node.insert(&key[common..], outputs);
            }
        }
    }

    pub(super) fn prefixes(&self, mut suffix: &str, mut visit: impl FnMut(usize, &[String])) {
        let mut node = self;
        let mut width = 0;
        while let Some(first) = suffix.chars().next() {
            let Ok(index) = node
                .children
                .binary_search_by_key(&first, |(s, _)| s.chars().next().unwrap())
            else {
                break;
            };
            let (label, next) = &node.children[index];
            let Some(rest) = suffix.strip_prefix(label) else {
                break;
            };
            width += label.chars().count();
            if !next.outputs.is_empty() {
                visit(width, &next.outputs);
            }
            node = next;
            suffix = rest;
        }
    }
}

pub(super) fn rules() -> Radix {
    let mut trie = Radix::default();
    for n in 1..=9999 {
        let y = japanese_number_reading(n);
        let mut add = |ending: &str, spelling: String| {
            let digit = japanese_number_reading(n % 10);
            if let Some(prefix) = y.strip_suffix(&digit) {
                trie.insert(&format!("{prefix}{ending}"), vec![spelling]);
            }
        };
        match n % 10 {
            1 => add("いっ", n.to_string()),
            4 => {
                add("し", n.to_string());
                add("よ", n.to_string());
                if n <= 31 {
                    add("よっか", format!("{n}日"));
                }
            }
            6 => add("ろっ", n.to_string()),
            7 => add("しち", n.to_string()),
            8 => add("はっ", n.to_string()),
            9 => add("く", n.to_string()),
            _ => (),
        }
        if n <= 31 {
            trie.insert(&format!("{y}にち"), vec![format!("{n}日")]);
        }
        if n <= 999 && n % 10 == 0 {
            if let Some(prefix) = y.strip_suffix("じゅう") {
                trie.insert(&format!("{prefix}じっ"), vec![n.to_string()]);
            }
        }
    }
    for (i, y) in "ついたち ふつか みっか よっか いつか むいか なのか ようか ここのか とおか"
        .split_whitespace()
        .enumerate()
    {
        trie.insert(y, vec![format!("{}日", i + 1)]);
    }
    trie.insert("はつか", vec!["20日".into()]);
    let names = "えー びー しー でぃー いー えふ じー えいち あい じぇー けー える えむ えぬ おー ぴー きゅー あーる えす てぃー ゆー ぶい だぶりゅー えっくす わい ぜっと";
    for (ch, y) in ('A'..='Z').zip(names.split_whitespace()) {
        if let Some(short) = y.strip_suffix('ー') {
            trie.insert(
                short,
                vec![ch.to_string(), ch.to_ascii_lowercase().to_string()],
            );
        }
    }
    for (key, word) in [
        ("めーとる", "m"),
        ("きろめーとる", "km"),
        ("せんちめーとる", "cm"),
        ("みりめーとる", "mm"),
        ("ぐらむ", "g"),
        ("きろぐらむ", "kg"),
        ("まいる", "mi"),
        ("ふぃーと", "ft"),
        ("いんち", "in"),
        ("へるつ", "Hz"),
        ("りっとる", "L"),
        ("まいなす", "-"),
        ("ぷらす", "+"),
        ("すらっしゅ", "/"),
        ("どっと", "."),
        ("しぃー", "C"),
        ("でぃ", "D"),
        ("てぃ", "T"),
        ("ゔぃ", "V"),
        ("えくす", "X"),
    ] {
        trie.insert(key, vec![word.into(), word.to_ascii_lowercase()]);
    }
    trie
}

pub(super) fn append(rules: &Radix, r: &str, normal: &[Node], reserve: &mut Vec<Node>) {
    let chars: Vec<_> = r.chars().collect();
    for (i, (byte, _)) in r.char_indices().enumerate() {
        rules.prefixes(&r[byte..], |width, words| {
            for w in words {
                if chars.get(i + width - 1).copied() == Some('っ')
                    && !chars.get(i + width).is_some_and(|ch| {
                        "かきくけこさしすせそたちつてとはひふへほぱぴぷぺぽ".contains(*ch)
                    })
                {
                    continue;
                }
                reserve.push(Node {
                    start: i,
                    end: i + width,
                    surface: w.clone(),
                    pos_cat: 1,
                    wcost: 8000,
                });
            }
        });
    }
    // Only decorate lexical tokens, never create zero-width punctuation arcs.
    for node in normal {
        let word = &node.surface;
        let Some(next) = chars.get(node.end) else {
            continue;
        };
        let marks: &[char] = if word.chars().all(|c| c.is_ascii_digit()) && next.is_ascii_digit() {
            &['-', '.']
        } else if node.end - node.start >= 2
            && word
                .chars()
                .all(|c| matches!(c, 'ァ'..='ヶ' | 'ー' | '一'..='鿿') || c.is_ascii_alphabetic())
            && matches!(next, 'ぁ'..='ゖ' | 'ー')
        {
            &['・', '-', '/', '＝']
        } else {
            continue;
        };
        for mark in marks {
            reserve.push(Node {
                surface: format!("{word}{mark}"),
                wcost: node.wcost.max(6000) + 7000,
                ..*node
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readings_consume_their_full_span_and_stop_at_the_boundary() {
        let trie = rules();
        let forms = |s: &str| {
            let mut v = vec![];
            append(&trie, s, &[], &mut v);
            v.into_iter()
                .filter(|e| e.start == 0 && e.end == s.chars().count())
                .map(|e| e.surface)
                .collect::<Vec<_>>()
        };
        for (key, value) in [
            ("じゅうしち", "17"),
            ("にじゅうよっか", "24日"),
            ("めーとる", "m"),
            ("てぃ", "T"),
        ] {
            assert!(forms(key).contains(&value.to_string()));
        }
        assert!(forms("はっ").is_empty());
        let mut v = vec![];
        append(&trie, "はっかい", &[], &mut v);
        assert!(v
            .iter()
            .any(|e| e.start == 0 && e.end == 2 && e.surface == "8"));
        assert!(v.iter().all(|e| e.end > e.start));
    }
}
