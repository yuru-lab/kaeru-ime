use kaeru_engine::reading_cursor::{
    is_kanji, japanese_number_reading, match_reading_slice, ReadingAligner,
};
use kaeru_engine::KanjiReadingsTable;
use std::path::Path;

#[test]
fn aligner_blocks_hallucination_and_allows_jukujikun_and_typos() {
    let klex = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.experiments/v2-assets/lexicon/kanji_readings.klex");
    if !klex.is_file() {
        return;
    }
    let table = KanjiReadingsTable::open(&klex).unwrap();
    let aligner = ReadingAligner::new(&table, None);

    assert!(aligner.verify_surface("やきかき", "焼き牡蠣", 0).complete);
    assert!(aligner.verify_surface("きもの", "着物", 0).complete);
    assert!(aligner.verify_surface("ばくそくすいろん", "爆速推論", 0).complete);
    assert!(aligner.verify_surface("さんびゃく", "３００", 0).complete);
    let mixed = aligner.verify_surface("ふらったーでかいはつする", "Flutterで開発する", 0);
    assert!(
        mixed.complete,
        "lost the Japanese suffix at the Latin boundary: {mixed:?}"
    );
    let wowow = aligner.verify_surface(
        "ワウワウガセイサクニカタンスルコトハ",
        "WOWOWが制作に加担することは",
        0,
    );
    assert!(wowow.complete, "lost the WOWOW reading during pruning: {wowow:?}");

    assert!(!aligner.verify_surface("やきかき", "下記", 1).complete);
    assert!(!aligner.verify_surface("きもの", "履物", 1).complete);
    assert!(!aligner.verify_surface("ありがとう", "ありがとうございます！", 1).complete);
    assert!(!aligner.verify_surface("やきかき", "焼き牡蠣😊", 1).complete);

    let r_typo = aligner.verify_surface("ふいんき", "雰囲気", 1);
    assert!(r_typo.complete);
    assert_eq!(r_typo.typo_edits, 1);
    assert!(r_typo.penalty > 0.0);

    let r_n = aligner.verify_surface("げにん", "原因", 1);
    assert!(r_n.complete);
    assert_eq!(r_n.typo_edits, 1);

    let r_mixed = aligner.verify_surface(
        "ただちにしゅうせいしてさい提出します",
        "直ちに修正して再提出します",
        0,
    );
    assert!(r_mixed.complete, "mixed kana+kanji reading failed: {r_mixed:?}");
    assert_eq!(r_mixed.typo_edits, 0);
    assert_eq!(r_mixed.penalty, 0.0);
}

#[test]
fn aligner_core_rules_without_external_klex_assets() {
    assert!(is_kanji('漢'));
    assert!(is_kanji('提'));
    assert!(!is_kanji('あ'));
    assert!(!is_kanji('ア'));
    assert!(!is_kanji('A'));

    assert_eq!(japanese_number_reading(0), "ぜろ");
    assert_eq!(japanese_number_reading(300), "さんびゃく");
    assert_eq!(japanese_number_reading(2026), "にせんにじゅうろく");
    assert_eq!(japanese_number_reading(808), "はっぴゃくはち");

    let rchars: Vec<char> = "ふいんき".chars().collect();
    let pat: Vec<char> = "ふんいき".chars().collect();
    assert!(match_reading_slice(&rchars, 0, &pat, 0).is_empty());
    let m = match_reading_slice(&rchars, 0, &pat, 1);
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].0, 4);
    assert_eq!(m[0].1, 1);

    let r_genin: Vec<char> = "げにん".chars().collect();
    let p_genin: Vec<char> = "げんいん".chars().collect();
    let m2 = match_reading_slice(&r_genin, 0, &p_genin, 1);
    assert!(m2.iter().any(|&(end, edits, _)| end == 3 && edits == 1));
}
