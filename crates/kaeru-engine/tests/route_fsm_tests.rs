//! Unit tests for the explicit `ConversionRouteFsm` state transitions, provenance invariants,
//! and zero-recursion flat `MixedSegment` decomposition.
use kaeru_engine::{
    romaji::roman_to_kana, ConversionRoute, ConversionRouteFsm, EnglishAssist, LatticeEdge,
    LexiconEntry, LexiconProvider, MixedSegment, PrefixEntry,
};

struct TinyLex;
impl LexiconProvider for TinyLex {
    fn exact_lookup(&self, reading: &str, _limit: usize) -> Vec<LexiconEntry> {
        if reading == "ありがとう" {
            vec![LexiconEntry {
                surface: "ありがとう".into(),
                cost: 2500,
                pos_cat: 5,
                flags: 0,
            }]
        } else {
            Vec::new()
        }
    }
    fn prefix_lookup(&self, _prefix: &str, _limit: usize) -> Vec<PrefixEntry> {
        Vec::new()
    }
    fn lattice_edges(&self, reading: &str) -> Vec<LatticeEdge> {
        if reading == "ありがとう" {
            vec![LatticeEdge {
                start_char: 0,
                end_char: 5,
                surface: "ありがとう".into(),
                cost: 2500,
                pos_cat: 5,
                flags: 0,
            }]
        } else {
            Vec::new()
        }
    }
}

fn tiny_english() -> EnglishAssist {
    EnglishAssist::from_tsv("typo\t2000000\nrust\t4000000\ncode\t250000000\n", None).unwrap()
}

#[test]
fn route_fsm_enforces_provenance_and_mutually_exclusive_routes() {
    let lex = TinyLex;
    let eng = tiny_english();

    // 1. Provenance Gate rejects mismatched `raw_ascii` (e.g. BackSpace `これは` + `"ha"`)
    assert_eq!(
        ConversionRouteFsm::classify("これは", "ha", true, Some(&eng), &lex),
        ConversionRoute::PureJapanese {
            norm_kana: "これは".into(),
            verified_raw_ascii: None,
        }
    );

    // 2. Standalone English / Acronym
    assert!(matches!(
        ConversionRouteFsm::classify(&roman_to_kana("typo", true), "typo", true, Some(&eng), &lex),
        ConversionRoute::StandaloneAscii { ref resolved_word, is_english_dict: true, .. } if resolved_word == "typo"
    ));
    assert!(matches!(
        ConversionRouteFsm::classify(&roman_to_kana("fsm", true), "fsm", true, Some(&eng), &lex),
        ConversionRoute::StandaloneAscii { ref raw_span, is_english_dict: false, .. } if raw_span == "fsm"
    ));

    // 3. Flat, zero-recursion Mixed English + Japanese decomposition
    assert_eq!(
        ConversionRouteFsm::classify(
            &roman_to_kana("typowotyekku", true),
            "typowotyekku",
            true,
            Some(&eng),
            &lex,
        ),
        ConversionRoute::MixedAsciiJapanese {
            segments: vec![
                MixedSegment::Ascii {
                    raw_span: "typo".into(),
                    resolved_word: "typo".into(),
                    is_english_dict: true,
                },
                MixedSegment::Japanese {
                    kana: "をちぇっく".into(),
                    raw: "wotyekku".into(),
                },
            ],
            full_raw: "typowotyekku".into(),
        }
    );
    assert_eq!(
        ConversionRouteFsm::classify(
            &roman_to_kana("fsmdemoderukasubekidesune", true),
            "fsmdemoderukasubekidesune",
            true,
            Some(&eng),
            &lex,
        ),
        ConversionRoute::MixedAsciiJapanese {
            segments: vec![
                MixedSegment::Ascii {
                    raw_span: "fsm".into(),
                    resolved_word: "fsm".into(),
                    is_english_dict: false,
                },
                MixedSegment::Japanese {
                    kana: "でもでるかすべきですね".into(),
                    raw: "demoderukasubekidesune".into(),
                },
            ],
            full_raw: "fsmdemoderukasubekidesune".into(),
        }
    );
    // Multiple embedded English words in one sentence -> flat 4-segment sequence (zero recursion!)
    assert_eq!(
        ConversionRouteFsm::classify(
            &roman_to_kana("rustdetypowotyekku", true),
            "rustdetypowotyekku",
            true,
            Some(&eng),
            &lex,
        ),
        ConversionRoute::MixedAsciiJapanese {
            segments: vec![
                MixedSegment::Ascii {
                    raw_span: "rust".into(),
                    resolved_word: "rust".into(),
                    is_english_dict: true,
                },
                MixedSegment::Japanese {
                    kana: "で".into(),
                    raw: "de".into(),
                },
                MixedSegment::Ascii {
                    raw_span: "typo".into(),
                    resolved_word: "typo".into(),
                    is_english_dict: true,
                },
                MixedSegment::Japanese {
                    kana: "をちぇっく".into(),
                    raw: "wotyekku".into(),
                },
            ],
            full_raw: "rustdetypowotyekku".into(),
        }
    );
    assert_eq!(
        ConversionRouteFsm::classify(
            &roman_to_kana("rustwobenkyou", true),
            "rustwobenkyou",
            true,
            Some(&eng),
            &lex,
        ),
        ConversionRoute::MixedAsciiJapanese {
            segments: vec![
                MixedSegment::Ascii {
                    raw_span: "rust".into(),
                    resolved_word: "rust".into(),
                    is_english_dict: true,
                },
                MixedSegment::Japanese {
                    kana: "をべんきょう".into(),
                    raw: "wobenkyou".into(),
                },
            ],
            full_raw: "rustwobenkyou".into(),
        }
    );

    // 4. Romaji stranded consonant rescue (`arigtou` -> `ありがとう`)
    assert_eq!(
        ConversionRouteFsm::classify(
            &roman_to_kana("arigtou", true),
            "arigtou",
            true,
            Some(&eng),
            &lex,
        ),
        ConversionRoute::RomajiConsonantRescue {
            rescued_kana: "ありがとう".into(),
            raw_fallback: "arigtou".into(),
        }
    );

    // 5. Pure Japanese
    assert_eq!(
        ConversionRouteFsm::classify("いいのでは？", "iinodeha?", true, Some(&eng), &lex),
        ConversionRoute::PureJapanese {
            norm_kana: "いいのでは？".into(),
            verified_raw_ascii: Some("iinodeha?".into()),
        }
    );
}
