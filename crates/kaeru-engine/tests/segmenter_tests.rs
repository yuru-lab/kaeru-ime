use kaeru_engine::segmenter::{split_reading_chunks, split_reading_chunks_with_lexicon};
use kaeru_engine::VocabTrie;

#[test]
fn split_reading_chunks_preserves_exact_text_and_respects_boundaries() {
    let long = "きょうはあさからあめがふっていたので、いえでゆっくりほんをよみながらあたたかいこーひーをのんでいました。そのあとゆうがたになってあめがやんだので、ちかくのすーぱーまでかいものにいってばんごはんのざいりょうをかいました。";
    let chunks = split_reading_chunks(long, 34);
    assert!(chunks.len() >= 3, "expected >= 3 chunks, got {:?}", chunks);
    assert_eq!(chunks.concat(), long);
    for c in &chunks {
        assert!(
            c.chars().count() <= 34,
            "chunk too long ({}): {}",
            c.chars().count(),
            c
        );
    }
    assert!(chunks[0].ends_with('、') || chunks[0].ends_with('で'));
}

#[test]
fn split_reading_chunks_handles_unpunctuated_long_input() {
    let long = "あしたのいべんとについてじぜんにきかくしょをかくにんしてさんかしゃのめいぼをせいりしておいてほしいのですがいつごろまでにできそうでしょうかおしえてください";
    let chunks = split_reading_chunks(long, 32);
    assert!(chunks.len() >= 3);
    assert_eq!(chunks.concat(), long);
    for c in &chunks {
        assert!(c.chars().count() <= 32);
    }
}

#[test]
fn split_reading_chunks_with_lexicon_never_slices_mid_word() {
    let lex_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.experiments/v2-assets/lexicon/vocab_trie.klex");
    if !lex_path.is_file() {
        return;
    }
    let lex = VocabTrie::open(&lex_path).expect("load vocab_trie.klex");
    let s1 = "をおさめたるーかすはそのしきんをえいぞう・おんきょうかんけいのでじたるかをちゅうしんとしたぎじゅつかいはつにとうしし、えいがかいにただい";
    let chunks1 = split_reading_chunks_with_lexicon(s1, 34, &lex);
    assert_eq!(chunks1.concat(), s1);
    assert!(
        chunks1.iter().any(|c| c.contains("でじたる")),
        "must NOT split inside でじたる: {:?}",
        chunks1
    );
    let s2 = "みたせばへんしんべるとをてにしたものがだれでもかめんらいだーになれるという、ここまでのへいせいらいだーでつちかわれたイメージのしゅうたいせいてきなさくひん";
    let chunks2 = split_reading_chunks_with_lexicon(s2, 34, &lex);
    assert_eq!(chunks2.concat(), s2);
    assert!(
        chunks2.iter().any(|c| c.contains("てきな")),
        "must NOT split inside てきな: {:?}",
        chunks2
    );
}
