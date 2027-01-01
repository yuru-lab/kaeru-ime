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
    assert_eq!(
        ConversionRouteFsm::classify(
            &roman_to_kana("pdfwohiraku", true),
            "pdfwohiraku",
            true,
            None,
            &lex,
        ),
        ConversionRoute::MixedAsciiJapanese {
            segments: vec![
                MixedSegment::Ascii {
                    raw_span: "pdf".into(),
                    resolved_word: "pdf".into(),
                    is_english_dict: false,
                },
                MixedSegment::Japanese {
                    kana: "をひらく".into(),
                    raw: "wohiraku".into(),
                },
            ],
            full_raw: "pdfwohiraku".into(),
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

#[test]
fn uppercase_mixed_decomposition_handles_symbols_words_and_guards_english() {
    let eng = EnglishAssist::from_tsv(
        "typo\t2000000\nrust\t4000000\ncode\t250000000\napple\t3000000\natom\t1000000\nat\t50000000\ntype\t4000000\nscript\t2000000\ngit\t3000000\nhub\t3000000\n",
        None,
    )
    .unwrap();

    assert_eq!(
        ConversionRouteFsm::decompose_uppercase_mixed_segments("AtoB", Some(&eng)),
        Some(vec![
            MixedSegment::Ascii {
                raw_span: "A".into(),
                resolved_word: "A".into(),
                is_english_dict: false,
            },
            MixedSegment::Japanese {
                kana: "と".into(),
                raw: "to".into(),
            },
            MixedSegment::Ascii {
                raw_span: "B".into(),
                resolved_word: "B".into(),
                is_english_dict: false,
            },
        ])
    );
    assert_eq!(
        ConversionRouteFsm::decompose_uppercase_mixed_segments("Cgengo", Some(&eng)),
        Some(vec![
            MixedSegment::Ascii {
                raw_span: "C".into(),
                resolved_word: "C".into(),
                is_english_dict: false,
            },
            MixedSegment::Japanese {
                kana: "げんご".into(),
                raw: "gengo".into(),
            },
        ])
    );
    assert_eq!(
        ConversionRouteFsm::decompose_uppercase_mixed_segments("Asan", Some(&eng)),
        Some(vec![
            MixedSegment::Ascii {
                raw_span: "A".into(),
                resolved_word: "A".into(),
                is_english_dict: false,
            },
            MixedSegment::Japanese {
                kana: "さん".into(),
                raw: "san".into(),
            },
        ])
    );
    assert_eq!(
        ConversionRouteFsm::decompose_uppercase_mixed_segments("Ssaizu", Some(&eng)),
        Some(vec![
            MixedSegment::Ascii {
                raw_span: "S".into(),
                resolved_word: "S".into(),
                is_english_dict: false,
            },
            MixedSegment::Japanese {
                kana: "さいず".into(),
                raw: "saizu".into(),
            },
        ])
    );
    assert_eq!(
        ConversionRouteFsm::decompose_uppercase_mixed_segments("AIwotsukau", Some(&eng)),
        Some(vec![
            MixedSegment::Ascii {
                raw_span: "AI".into(),
                resolved_word: "AI".into(),
                is_english_dict: false,
            },
            MixedSegment::Japanese {
                kana: "をつかう".into(),
                raw: "wotsukau".into(),
            },
        ])
    );
    assert_eq!(
        ConversionRouteFsm::decompose_uppercase_mixed_segments("Rustwotsukau", Some(&eng)),
        Some(vec![
            MixedSegment::Ascii {
                raw_span: "Rust".into(),
                resolved_word: "Rust".into(),
                is_english_dict: true,
            },
            MixedSegment::Japanese {
                kana: "をつかう".into(),
                raw: "wotsukau".into(),
            },
        ])
    );

    // Must NOT misclassify real English words, prefixes, acronyms, CamelCase, or URLs
    for keep_ascii in [
        "Apple",
        "Rust",
        "Typ",
        "At",
        "Ato",
        "API",
        "TypeScript",
        "GitHub",
        "https://example.com",
    ] {
        assert_eq!(
            ConversionRouteFsm::decompose_uppercase_mixed_segments(keep_ascii, Some(&eng)),
            None,
            "must NOT split {keep_ascii}"
        );
    }
}
