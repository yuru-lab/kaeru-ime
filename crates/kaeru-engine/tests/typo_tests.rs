use kaeru_engine::lexicon::{LatticeEdge, LexiconEntry, PrefixEntry};
use kaeru_engine::typo::{
    expand_qwerty_soft_variants, expand_typo_variants, qwerty_kana_distance, qwerty_key_distance,
    EditKind,
};
use kaeru_engine::{LexiconProvider, VocabTrie};

struct MockLexicon {
    words: Vec<(&'static str, &'static str, i16)>,
}

impl LexiconProvider for MockLexicon {
    fn exact_lookup(&self, reading: &str, limit: usize) -> Vec<LexiconEntry> {
        self.words
            .iter()
            .filter(|(r, _, _)| *r == reading)
            .take(limit)
            .map(|(_, s, c)| LexiconEntry {
                surface: (*s).to_string(),
                cost: *c,
                pos_cat: 1,
                flags: 0,
            })
            .collect()
    }

    fn prefix_lookup(&self, _reading_prefix: &str, _limit: usize) -> Vec<PrefixEntry> {
        Vec::new()
    }

    fn lattice_edges(&self, reading: &str) -> Vec<LatticeEdge> {
        let chars: Vec<char> = reading.chars().collect();
        let mut edges = Vec::new();
        for s in 0..chars.len() {
            for e in (s + 1)..=chars.len() {
                let sub: String = chars[s..e].iter().collect();
                for (r, surf, cost) in &self.words {
                    if *r == sub {
                        edges.push(LatticeEdge {
                            start_char: s,
                            end_char: e,
                            surface: (*surf).to_string(),
                            cost: *cost,
                            pos_cat: 1,
                            flags: 0,
                        });
                    }
                }
            }
        }
        edges
    }
}

#[test]
fn lowercase_lattice_edges_require_a_matching_reading() {
    let lex = MockLexicon {
        words: vec![("びーぴーえす", "bps", 2000), ("びー", "bps", 2000)],
    };
    let lattice = kaeru_engine::lattice::LatticeBuilder::new(&lex, None);
    for (reading, expected) in [("びーぴーえす", true), ("びー", false)] {
        let paths = lattice.generate_nbest(reading, 8, false);
        assert_eq!(paths.iter().any(|p| p.surface == "bps"), expected, "{reading}: {paths:?}");
    }
}

#[test]
fn algorithmic_typo_recovery_fixes_unseen_typos_without_word_lists() {
    let lex = MockLexicon {
        words: vec![
            ("ふんいき", "雰囲気", 2800),
            ("げんいん", "原因", 2800),
            ("しんかんせん", "新幹線", 2600),
            ("かいしゃ", "会社", 2500),
            ("ありがとう", "ありがとう", 2500),
            ("とうきょう", "東京", 2200),
            ("いく", "行く", 2500),
            ("いい", "いい", 3000),
            ("かっこう", "格好", 3500),
            ("かいきにっしょく", "皆既日食", 4000),
            ("きような", "器用な", 4200),
            ("ひと", "人", 2500),
            ("わいん", "ワイン", 3200),
        ],
    };

    let v1 = expand_typo_variants("ふいんきがいい", &lex);
    assert!(v1.iter().any(|(r, _, _)| r == "ふんいきがいい"), "got {v1:?}");

    let v2 = expand_typo_variants("げにん", &lex);
    assert!(v2.iter().any(|(r, _, _)| r == "げんいん"), "got {v2:?}");

    let v3 = expand_typo_variants("しかんせん", &lex);
    assert!(v3.iter().any(|(r, _, _)| r == "しんかんせん"), "got {v3:?}");

    let v4 = expand_typo_variants("かいしや", &lex);
    assert!(v4.iter().any(|(r, _, _)| r == "かいしゃ"), "got {v4:?}");

    let v5 = expand_typo_variants("ありかとう", &lex);
    assert!(v5.iter().any(|(r, _, _)| r == "ありがとう"), "got {v5:?}");

    let v6 = expand_typo_variants("とうきょうえいく", &lex);
    assert!(v6.iter().any(|(r, _, _)| r == "とうきょうへいく"), "got {v6:?}");

    assert!(expand_typo_variants("かっこう", &lex).is_empty());
    assert!(expand_typo_variants("かいきにっしょく", &lex).is_empty());
    assert!(expand_typo_variants("きようなひとだ", &lex).is_empty());
    assert!(expand_typo_variants("わいん", &lex).is_empty());
}

#[test]
fn qwerty_soft_typing_rescues_adjacent_key_slips_with_zero_false_positives() {
    assert!((qwerty_key_distance('u', 'i').unwrap() - 1.0).abs() < 0.01);
    assert!((qwerty_key_distance('i', 'o').unwrap() - 1.0).abs() < 0.01);
    assert!((qwerty_key_distance('r', 't').unwrap() - 1.0).abs() < 0.01);
    assert!(qwerty_kana_distance('こ', 'き').is_some());
    assert!(qwerty_kana_distance('い', 'う').is_some());
    assert!(qwerty_kana_distance('ろ', 'と').is_some());

    let lex = MockLexicon {
        words: vec![
            ("てんき", "天気", 3200),
            ("いい", "いい", 3000),
            ("がっこう", "学校", 2800),
            ("てすと", "テスト", 3100),
            ("べんきょう", "勉強", 3300),
            ("かっこう", "格好", 3500),
            ("きもの", "着物", 3400),
            ("きような", "器用な", 4200),
            ("ひと", "人", 2500),
        ],
    };

    let r1 = expand_qwerty_soft_variants("てんこがいい", &lex);
    assert!(r1.iter().any(|(r, k, _)| r == "てんきがいい" && *k == EditKind::AdjacentKey));

    let r2 = expand_qwerty_soft_variants("がっこい", &lex);
    assert!(r2.iter().any(|(r, k, _)| r == "がっこう" && *k == EditKind::AdjacentKey));

    let r3 = expand_qwerty_soft_variants("てすろ", &lex);
    assert!(r3.iter().any(|(r, k, _)| r == "てすと" && *k == EditKind::AdjacentKey));

    let r4 = expand_qwerty_soft_variants("べんきょい", &lex);
    assert!(r4.iter().any(|(r, k, _)| r == "べんきょう" && *k == EditKind::AdjacentKey));

    assert!(expand_qwerty_soft_variants("かっこう", &lex).is_empty());
    assert!(expand_qwerty_soft_variants("きもの", &lex).is_empty());
    assert!(expand_qwerty_soft_variants("きようなひとだ", &lex).is_empty());
}

#[test]
fn qwerty_soft_typing_real_sudachi_vocab_probe() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.experiments/v2-assets/lexicon/vocab_trie.klex");
    if !path.is_file() {
        return;
    }
    let vocab = VocabTrie::open(&path).unwrap();
    let positive = [
        ("てんこがいい", "てんきがいい"),
        ("がっこいにいく", "がっこうにいく"),
        ("べんきょいする", "べんきょうする"),
        ("てすろをじっこう", "てすとをじっこう"),
        ("ぷろぐらむんぐ", "ぷろぐらみんぐ"),
        ("でんわばんごい", "でんわばんごう"),
        ("ありがとい", "ありがとう"),
        ("りょこいにいく", "りょこうにいく"),
        ("もめだいがある", "もんだいがある"),
        ("しんぶめをよむ", "しんぶんをよむ"),
        ("かいぎしちでおこなう", "かいぎしつでおこなう"),
        ("きょうしちにいく", "きょうしつにいく"),
    ];
    let mut hits = 0;
    for (bad, good) in positive {
        let v = expand_qwerty_soft_variants(bad, &vocab);
        if v.iter().any(|(r, _, _)| r == good) {
            hits += 1;
        }
    }
    assert!(hits >= 8, "expected >=8/12 QWERTY hits, got {hits}/12");

    let negative = [
        "かっこう",
        "かいきにっしょく",
        "わいん",
        "かえるがいる",
        "きようなひとだ",
        "きもの",
        "やきかき",
        "かきをごかくにんください",
    ];
    for valid in negative {
        let v = expand_qwerty_soft_variants(valid, &vocab);
        assert!(v.is_empty(), "false positive on valid reading {valid}: {v:?}");
    }
}

#[test]
fn real_sudachi_general_typo_recovery_probe() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.experiments/v2-assets/lexicon/vocab_trie.klex");
    if !path.is_file() {
        return;
    }
    let vocab = VocabTrie::open(&path).unwrap();
    let endings = expand_typo_variants("きょうはさむいでし", &vocab);
    assert!(endings.iter().any(|(r, _, _)| r == "きょうはさむいです"), "{endings:?}");
    for (input, unwanted) in [
        ("わたしのでし", "わたしのです"),
        ("もうしわけありませせん", "もうしわけありませんせん"),
    ] {
        let variants = expand_typo_variants(input, &vocab);
        assert!(!variants.iter().any(|(r, _, _)| r == unwanted), "{input}: {variants:?}");
    }
    let positives = [
        ("こんにちわ", "こんにちは"),
        ("こんばんわ", "こんばんは"),
        ("すいません", "すみません"),
        ("ふいんきがいい", "ふんいきがいい"),
        ("げにんをしらべる", "げんいんをしらべる"),
        ("きようははれ", "きょうははれ"),
        ("かいしやにいく", "かいしゃにいく"),
        ("しりようをつくる", "しりょうをつくる"),
        ("ありかとうございます", "ありがとうございます"),
        ("もだいがある", "もんだいがある"),
        ("かいきにでる", "かいぎにでる"),
        ("きょうわあめ", "きょうはあめ"),
        ("ごはんおたべる", "ごはんをたべる"),
        ("とうきょうえいく", "とうきょうへいく"),
        ("よろしくおねがいしまし", "よろしくおねがいします"),
        ("ありがとうございまし", "ありがとうございます"),
        ("てにんにきく", "てんいんにきく"),
        ("しぱいした", "しっぱいした"),
        ("しゅみれーしょん", "しみゅれーしょん"),
        ("じゅびをする", "じゅんびをする"),
    ];
    let mut hits = 0usize;
    for (bad, good) in positives {
        let v = expand_typo_variants(bad, &vocab);
        let ok = v.iter().any(|(r, _, _)| r == good);
        if ok {
            hits += 1;
        }
        let ex = vocab.exact_lookup(bad, 1);
        let ex_good = vocab.exact_lookup(good, 1);
        eprintln!(
            "POS {:<14} -> {:<14} | ok={:<5} | got={:?} | ex_bad={:?} | ex_good={:?}",
            bad,
            good,
            ok,
            v,
            ex.first().map(|e| (&e.surface, e.cost)),
            ex_good.first().map(|e| (&e.surface, e.cost))
        );
    }
    let negatives = [
        "かっこう",
        "かいきにっしょく",
        "わいん",
        "かえるがいる",
        "きようなひとだ",
        "きもの",
        "やきかき",
        "かきをごかくにんください",
    ];
    let mut fps = 0usize;
    for valid in negatives {
        let v = expand_typo_variants(valid, &vocab);
        if !v.is_empty() {
            fps += 1;
        }
        assert!(v.is_empty(), "false positive on valid reading {valid}: {v:?}");
    }
    assert!(hits >= 12, "expected >=12/20 pure algorithmic typo hits, got {hits}/20");
    assert_eq!(fps, 0);
}
