//! Automated Kanji-presence, homophone-coverage, and anti-garbage candidate quality regression tests.
//!
//! Runs against the Pure Rust v2 engine (`explorer.k3` + `charlm.kclm` + mmap `.klex` lexicons)
//! when `KAERU_NEURAL_MODEL_DIR` and `KAERU_NEURAL_LEXICON_DIR` are set.
use kaeru_engine::{
    ConversionEngine, ConvertRequest, EngineConfig, EnglishAssist, KanjiReadingsTable,
    NeuralAssets, NeuralEngine, NeuralLexicons, PersonalIndex, VocabTrie,
};
use std::path::PathBuf;
use std::sync::Arc;

fn has_kanji(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c, '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}'))
}

fn load_flagship_engine() -> Option<ConversionEngine> {
    let model_dir = std::env::var_os("KAERU_NEURAL_MODEL_DIR").map(PathBuf::from)?;
    let lex_dir = std::env::var_os("KAERU_NEURAL_LEXICON_DIR").map(PathBuf::from)?;
    let assets = NeuralAssets::from_dir(&model_dir);
    let neural = NeuralEngine::open(&assets).ok()?;
    let kanji = KanjiReadingsTable::open(&lex_dir.join("kanji_readings.klex")).ok()?;
    let vocab = VocabTrie::open(&lex_dir.join("vocab_trie.klex")).ok()?;
    let lexicons = Arc::new(NeuralLexicons::open(&lex_dir, Some(&model_dir)).ok()?);
    let mut engine = ConversionEngine::new(
        neural,
        assets,
        lexicons,
        kanji,
        vocab,
        PersonalIndex::new(200),
        EngineConfig::default(),
    );
    if let Ok(eng) = EnglishAssist::load_from_dir(&lex_dir) {
        engine = engine.with_english(eng);
    }
    Some(engine)
}

#[test]
fn kanji_candidates_homophones_and_clean_typo_guard_regression() {
    let Some(mut eng) = load_flagship_engine() else {
        return;
    };

    let conv = |e: &mut ConversionEngine, ctx: &str, reading: &str| -> Vec<String> {
        e.convert(&ConvertRequest {
            reading: reading.to_string(),
            left_context: ctx.to_string(),
            raw_ascii: String::new(),
            private: false,
            max_candidates: 12,
            budget_ms: 5000,
            allow_typos: true,
        })
        .expect("convert ok")
        .candidates
        .into_iter()
        .map(|c| c.text)
        .collect()
    };

    let conv_raw = |e: &mut ConversionEngine, reading: &str, raw: &str| -> Vec<String> {
        e.convert(&ConvertRequest {
            reading: reading.to_string(),
            left_context: String::new(),
            raw_ascii: raw.to_string(),
            private: false,
            max_candidates: 12,
            budget_ms: 5000,
            allow_typos: true,
        })
        .expect("convert ok")
        .candidates
        .into_iter()
        .map(|c| c.text)
        .collect()
    };

    // 1. Kanji MUST appear in Top-1 / Top-3 for standard everyday words & sentences
    for (reading, must_top1_kanji) in [
        ("にほんご", true),
        ("へんかん", true),
        ("きょうははれです", true),
        ("きょうのてんき", true),
        ("にほんごをうつ", true),
        ("かんじ", true),
        ("はし", false), // top-3 must have Kanji even if top-1 is kana
        ("き", false),
        ("あめ", false),
    ] {
        let cands = conv(&mut eng, "", reading);
        assert!(!cands.is_empty(), "empty candidates for {reading}");
        if must_top1_kanji {
            assert!(
                has_kanji(&cands[0]),
                "Top-1 for `{reading}` must contain Kanji, got {cands:?}"
            );
        }
        assert!(
            cands.iter().take(5).any(|c| has_kanji(c)),
            "Top-5 for `{reading}` must contain Kanji, got {cands:?}"
        );
    }

    // 2. Major homophones MUST appear in candidate list even at fast beam_width=1!
    let c_kanji = conv(&mut eng, "", "かんじがでない");
    assert!(
        c_kanji.iter().take(5).any(|c| c == "漢字が出ない"),
        "`かんじがでない` must offer `漢字が出ない` in Top-5, got {c_kanji:?}"
    );
    let c_hashi = conv(&mut eng, "", "はし");
    for expected in ["橋", "箸", "端"] {
        assert!(
            c_hashi.iter().take(6).any(|c| c == expected),
            "`はし` must offer `{expected}` in Top-6, got {c_hashi:?}"
        );
    }

    // 3. Clean typo-free sentences MUST NOT be polluted by rejected typo garbage!
    let c_hare = conv(&mut eng, "", "きょうははれです");
    assert_eq!(c_hare[0], "今日は晴れです");
    assert!(
        !c_hare.iter().any(|c| c.contains("共犯")),
        "clean sentence polluted by typo garbage: {c_hare:?}"
    );
    let c_yoro = conv(&mut eng, "", "よろしくおねがいします");
    assert_eq!(c_yoro[0], "よろしくお願いします");
    assert!(
        !c_yoro.iter().any(|c| c.contains("しすま")),
        "clean sentence polluted by typo garbage: {c_yoro:?}"
    );

    // 4. Context + Micro-GraphRAG disambiguation
    let c_eat = conv(&mut eng, "ご飯を食べるために", "はし");
    assert_eq!(c_eat[0], "箸", "expected 箸 in eating context, got {c_eat:?}");
    let c_oyster = conv(&mut eng, "広島名物の焼き", "かき");
    assert_eq!(c_oyster[0], "牡蠣", "expected 牡蠣 in Hiroshima oyster context, got {c_oyster:?}");

    // 5. Strong typo candidates strictly at Rank #2 / #3 (NEVER hijacking Rank #1!)
    for (bad, expected_repair) in [
        ("ふいんきがいい", "雰囲気がいい"),
        ("こんにちわ", "こんにちは"),
        ("こんばんわ", "こんばんは"),
        ("すいません", "すみません"),
        ("げにんをしらべる", "原因を調べる"),
        ("もだいがある", "問題がある"),
        ("かいきにでる", "会議に出る"),
        ("しゅみれーしょん", "シミュレーション"),
    ] {
        let res = eng
            .convert(&ConvertRequest {
                reading: bad.to_string(),
                left_context: String::new(),
                raw_ascii: String::new(),
                private: false,
                max_candidates: 12,
                budget_ms: 5000,
                allow_typos: true,
            })
            .expect("convert ok");
        assert_eq!(
            res.candidates[0].edit_kind,
            kaeru_engine::EditKind::Exact,
            "Rank #1 for `{bad}` MUST stay Exact (never hijacked by typo), got {:?}",
            res.candidates
        );
        let texts: Vec<String> = res.candidates.iter().map(|c| c.text.clone()).collect();
        assert!(
            texts.iter().skip(1).take(2).any(|x| x == expected_repair),
            "typo `{bad}` must offer `{expected_repair}` at Rank #2/#3, got {texts:?}"
        );
    }
    // Multi-variant typo candidate richness: `しぱいした` surfaces BOTH `失敗した` AND `心配した` at Rank #2/#3!
    let c_shipai = conv(&mut eng, "", "しぱいした");
    assert!(
        c_shipai.iter().skip(1).take(3).any(|x| x == "失敗した")
            && c_shipai.iter().skip(1).take(3).any(|x| x == "心配した"),
        "`しぱいした` should offer both `失敗した` and `心配した` right below Rank #1, got {c_shipai:?}"
    );

    // 6. Seamless English & Acronym recovery in Romaji/Hiragana mode (`typo` != `tyぽ`, `ime` -> `IME`/`ime`)
    let c_typo_en = conv_raw(&mut eng, "tyぽ", "typo");
    assert_eq!(c_typo_en[0], "typo", "`typo` must NOT mangle to `tyぽ`, got {c_typo_en:?}");

    let c_tpyo_en = conv_raw(&mut eng, "tぴょ", "tpyo");
    assert_eq!(c_tpyo_en[0], "typo", "`tpyo` should spell-correct to `typo`, got {c_tpyo_en:?}");

    let c_rust_en = conv_raw(&mut eng, "るst", "rust");
    assert_eq!(c_rust_en[0], "rust", "`rust` must NOT mangle to `るst`, got {c_rust_en:?}");

    let c_cpu_en = conv_raw(&mut eng, "cぷ", "cpu");
    assert_eq!(c_cpu_en[0], "CPU", "`cpu` should recover `CPU`, got {c_cpu_en:?}");

    let c_ime_en = conv_raw(&mut eng, "いめ", "ime");
    assert_eq!(c_ime_en[0], "IME", "`ime` should promote `IME` over `イメ`, got {c_ime_en:?}");
    assert!(
        c_ime_en.iter().take(3).any(|x| x == "ime"),
        "`ime` should also offer lowercase `ime` in Top-3, got {c_ime_en:?}"
    );

    let c_api_en = conv_raw(&mut eng, "あぴ", "api");
    assert_eq!(c_api_en[0], "API", "`api` should promote `API` over `アピ`, got {c_api_en:?}");

    // Valid Japanese words MUST remain Rank 1 while offering English cleanly after Kanji homophones
    let c_make = conv_raw(&mut eng, "まけ", "make");
    assert!(has_kanji(&c_make[0]), "`まけ` must keep Japanese at Rank 1, got {c_make:?}");
    assert!(
        c_make.iter().take(6).any(|x| x == "make"),
        "`まけ` (`make`) should offer `make` in Top-6, got {c_make:?}"
    );

    // `よう` (`you`) must rank Kanji (`要`/`用`/`様`) strictly before `YOU`/`you`
    let c_you = conv_raw(&mut eng, "よう", "you");
    let pos_you_ascii = c_you
        .iter()
        .position(|x| x == "YOU" || x == "you")
        .unwrap_or(c_you.len());
    for target in ["要", "用", "様"] {
        let pos_k = c_you.iter().position(|x| x == target);
        assert!(
            pos_k.is_some_and(|p| p < pos_you_ascii),
            "`よう` (`you`) must rank `{target}` before `YOU`/`you`, got {c_you:?}"
        );
    }

    // Stranded romaji consonant typo rescue (`arigtou` -> `ありgとう` -> `ありがとう`)
    let c_arig = conv_raw(&mut eng, "ありgとう", "arigtou");
    assert_eq!(c_arig[0], "ありがとう", "`arigtou` should rescue `ありがとう`, got {c_arig:?}");

    // 7. Mixed English + Japanese sentences MUST NOT swallow Japanese into raw ASCII!
    let c_typo_check = conv_raw(&mut eng, "tyぽをちぇっく", "typowotyekku");
    assert_eq!(
        c_typo_check[0], "typoをチェック",
        "`typowotyekku` must convert to `typoをチェック` (NOT swallow whole string), got {c_typo_check:?}"
    );
    let c_mid_typo = conv_raw(&mut eng, "これはtyぽです", "korehatypodesu");
    assert_eq!(
        c_mid_typo[0], "これはtypoです",
        "`korehatypodesu` must convert to `これはtypoです`, got {c_mid_typo:?}"
    );
    let c_rust_study = conv_raw(
        &mut eng,
        &kaeru_engine::romaji::roman_to_kana("rustwobenkyou", true),
        "rustwobenkyou",
    );
    assert_eq!(
        c_rust_study[0], "rustを勉強",
        "`rustwobenkyou` must convert to `rustを勉強`, got {c_rust_study:?}"
    );
    let c_cpu_use = conv_raw(&mut eng, "cぷをつかう", "cpuwotsukau");
    assert_eq!(
        c_cpu_use[0], "CPUを使う",
        "`cpuwotsukau` must convert to `CPUを使う`, got {c_cpu_use:?}"
    );
    let c_ime_make = conv_raw(&mut eng, "いめをつくる", "imewotsukuru");
    assert_eq!(
        c_ime_make[0], "IMEを作る",
        "`imewotsukuru` must convert to `IMEを作る`, got {c_ime_make:?}"
    );
    let c_api_call = conv_raw(&mut eng, "あぴをよぶ", "apiwoyobu");
    assert_eq!(
        c_api_call[0], "APIを呼ぶ",
        "`apiwoyobu` must convert to `APIを呼ぶ`, got {c_api_call:?}"
    );
    let c_double_en = conv_raw(&mut eng, "るstでtyぽをちぇっく", "rustdetypowotyekku");
    assert_eq!(
        c_double_en[0], "rustでtypoをチェック",
        "`rustdetypowotyekku` must handle multiple English words, got {c_double_en:?}"
    );
    let c_rust_nado = conv_raw(&mut eng, "るstなどのげんご", "rustnadonogengo");
    assert_eq!(
        c_rust_nado[0], "rustなどの言語",
        "`rustnadonogengo` must convert to `rustなどの言語`, got {c_rust_nado:?}"
    );
    let c_rust_toka = conv_raw(&mut eng, "るsっとかの", "rusttokano");
    assert_eq!(
        c_rust_toka[0], "rustとかの",
        "`rusttokano` must convert to `rustとかの`, got {c_rust_toka:?}"
    );
    let c_ii_rust = conv_raw(&mut eng, "いいのでは？るst", "iinodeha?rust");
    assert_eq!(
        c_ii_rust[0], "いいのでは？rust",
        "`iinodeha?rust` must NOT mangle `いいのでは` into `意味のでは`, got {c_ii_rust:?}"
    );
    let c_ime_mid = conv_raw(
        &mut eng,
        &kaeru_engine::romaji::roman_to_kana("kaeruimewotsukattatesutodesu", true),
        "kaeruimewotsukattatesutodesu",
    );
    assert!(
        c_ime_mid[0].contains("IME") && c_ime_mid[0].contains("テスト"),
        "`kaeruimewotsukattatesutodesu` must promote mid-sentence `イメ` -> `IME` while keeping `テスト`, got {c_ime_mid:?}"
    );
    let c_fsm_model = conv_raw(
        &mut eng,
        &kaeru_engine::romaji::roman_to_kana("fsmdemoderukasubekidesune", true),
        "fsmdemoderukasubekidesune",
    );
    assert_eq!(
        c_fsm_model[0], "FSMでモデル化すべきですね",
        "`fsmdemoderukasubekidesune` must convert to `FSMでモデル化すべきですね`, got {c_fsm_model:?}"
    );
    let c_kitai_colon = conv(&mut eng, "飛行機の", "きたい：");
    assert!(
        c_kitai_colon.iter().take(6).any(|c| c == "期待："),
        "`きたい：` (even with 機体 context) must offer `期待：` in Top-6, got {c_kitai_colon:?}"
    );
    let c_kitai_suru = conv(&mut eng, "飛行機の", "きたいしている");
    assert!(
        c_kitai_suru.iter().take(6).any(|c| c == "期待している")
            && c_kitai_suru.iter().take(6).any(|c| c == "機体している"),
        "`きたいしている` must offer homophone alternatives, got {c_kitai_suru:?}"
    );

    // 9. Rich Kanji variety when converting single-kanji & common homophone readings!
    for (reading, min_kanji, must_include) in [
        ("せい", 25, &["生", "正", "性", "政", "製", "精", "清", "静", "成"][..]),
        ("こう", 25, &["甲", "功", "工", "公", "高", "校", "行", "光", "広"][..]),
        ("き", 25, &["木", "気", "機", "期", "記", "起", "帰", "喜"][..]),
        ("きたい", 8, &["期待", "機体", "気体"][..]),
    ] {
        let res = eng
            .convert(&ConvertRequest {
                reading: reading.to_string(),
                left_context: String::new(),
                raw_ascii: String::new(),
                private: false,
                max_candidates: 48,
                budget_ms: 5000,
                allow_typos: true,
            })
            .expect("convert ok");
        let texts: Vec<String> = res.candidates.into_iter().map(|c| c.text).collect();
        let kanji_count = texts.iter().filter(|t| has_kanji(t)).count();
        assert!(
            kanji_count >= min_kanji,
            "`{reading}` must offer >= {min_kanji} Kanji varieties, got {kanji_count}: {texts:?}"
        );
        for &w in must_include {
            assert!(
                texts.iter().any(|t| t == w),
                "`{reading}` missing common Kanji `{w}` in {texts:?}"
            );
        }
    }

    // 8. Natural pure-Hiragana phrases & partial-backspace `raw_ascii` MUST NEVER become `HA` / `II` / `deha`!
    let c_bs_mismatch = conv_raw(&mut eng, "これは", "ha");
    assert_eq!(
        c_bs_mismatch[0], "これは",
        "mismatched partial raw_ascii `ha` on `これは` must NEVER become `HA`, got {c_bs_mismatch:?}"
    );
    for (reading, raw, forbidden) in [
        ("では", "deha", "deha"),
        ("には", "niha", "niha"),
        ("これは", "koreha", "HA"),
        ("いい", "ii", "II"),
        ("あれ", "are", "are"),
        ("まあ", "maa", "MAA"),
        ("ねえ", "nee", "NEE"),
    ] {
        let c = conv_raw(&mut eng, reading, raw);
        assert_ne!(
            c[0], forbidden,
            "`{reading}` (`{raw}`) must NEVER hijack Rank #1 into `{forbidden}`, got {c:?}"
        );
    }
    for (reading, must_top1) in [
        ("いいのでは", "いいのでは"),
        ("いいのでは？", "いいのでは？"),
        ("いいのではない", "いいのではない"),
        ("いいですか", "いいですか"),
        ("いいかな", "いいかな"),
        ("それでいい", "それでいい"),
        ("どうかな", "どうかな"),
        ("そうなんだ", "そうなんだ"),
    ] {
        let c = conv(&mut eng, "", reading);
        assert_eq!(
            c[0], must_top1,
            "natural hiragana `{reading}` over-corrected by typo engine: got {c:?}"
        );
    }

    // 10. Counter expressions (`にかい`, `にかいは`, `すぺーすをにかい`, `よんかい`) MUST survive noisy
    //     `left_context` (previous lines, katakana, English, trailing spaces) without collapsing to `ニカイ`
    //     or truncated stems like `に書い`!
    for ctx in [
        "",
        "前の行のテキスト\n",
        "テキストを打ってスペースを押したとき",
        "Windows ",
        "ニカイ",
        "スペースを",
        "にかい ー＞",
    ] {
        let c = conv(&mut eng, ctx, "にかい");
        assert!(
            c.len() >= 6,
            "`にかい` with ctx={ctx:?} must offer rich candidates, got {c:?}"
        );
        assert_ne!(
            c[0], "ニカイ",
            "`にかい` with ctx={ctx:?} must NOT collapse to katakana ニカイ, got {c:?}"
        );
        assert_ne!(
            c[0], "に書い",
            "`にかい` with ctx={ctx:?} must NOT collapse to truncated stem に書い, got {c:?}"
        );
        for must in ["2回", "２回", "二回"] {
            assert!(
                c.iter().take(8).any(|x| x == must),
                "`にかい` with ctx={ctx:?} missing `{must}` in Top-8, got {c:?}"
            );
        }
    }
    for ctx in ["", "テキストを打ってスペースを押したとき", "Windows ", "ニカイ", "スペースを"] {
        let c = conv(&mut eng, ctx, "にかいは");
        assert!(
            c.iter().take(8).any(|x| x == "2回は") && c.iter().take(8).any(|x| x == "２回は"),
            "`にかいは` with ctx={ctx:?} must include `2回は`/`２回は`, got {c:?}"
        );
    }
    let c_phrase = conv(&mut eng, "", "すぺーすをにかい");
    assert!(
        c_phrase.iter().any(|x| x == "スペースを2回") && c_phrase.len() >= 6,
        "`すぺーすをにかい` must offer `スペースを2回` and rich candidates, got {c_phrase:?}"
    );

    // 11. High-cost bare 1-kanji verb stems and symbols must never hijack standalone word Rank #1-#2
    let c_kaeru = conv(&mut eng, "", "かえる");
    assert_ne!(
        c_kaeru[0], "入",
        "`かえる` must NOT be hijacked by high-cost bare kanji `入`, got {c_kaeru:?}"
    );
    assert!(
        c_kaeru.iter().take(4).any(|x| x == "変える" || x == "帰る" || x == "返る"),
        "`かえる` must offer everyday verbs in Top-4, got {c_kaeru:?}"
    );
    let c_utsu = conv(&mut eng, "", "うつ");
    assert_ne!(
        c_utsu[0], "映",
        "`うつ` must NOT be hijacked by bare verb stem `映`, got {c_utsu:?}"
    );
    assert!(
        c_utsu.iter().take(8).any(|x| x == "打つ") && c_utsu.iter().take(8).any(|x| x == "鬱"),
        "`うつ` must offer both `打つ` and `鬱` in Top-8, got {c_utsu:?}"
    );
    let c_taishou = conv(&mut eng, "", "たいしょう");
    assert!(
        c_taishou.iter().take(3).all(|x| x != "㍽"),
        "`たいしょう` must rank everyday homophones ahead of compatibility symbol `㍽`, got {c_taishou:?}"
    );

    // 12. Joyo 3+ kana single-kanji & 4-kana Itaiji variants must remain reachable in standalone lookup
    let conv_wide = |e: &mut ConversionEngine, reading: &str| -> Vec<String> {
        e.convert(&ConvertRequest {
            reading: reading.to_string(),
            left_context: String::new(),
            raw_ascii: String::new(),
            private: false,
            max_candidates: 64,
            budget_ms: 5000,
            allow_typos: false,
        })
        .expect("convert ok")
        .candidates
        .into_iter()
        .map(|c| c.text)
        .collect()
    };
    let c_shou = conv_wide(&mut eng, "しょう");
    for must in ["小", "正", "生", "勝"] {
        assert!(
            c_shou.iter().any(|x| x == must),
            "`しょう` must retain Joyo single kanji `{must}`, got {c_shou:?}"
        );
    }
    let c_watanabe = conv_wide(&mut eng, "わたなべ");
    assert!(
        c_watanabe.iter().any(|x| x == "邊"),
        "`わたなべ` must retain 4-kana Itaiji variant `邊`, got {c_watanabe:?}"
    );
    // Crowded 1-kana readings must prioritize Joyo Kanji inside the 64-candidate lookup window
    let c_i = conv_wide(&mut eng, "い");
    for must in ["囲", "威", "胃", "偉", "違", "慰"] {
        assert!(
            c_i.iter().any(|x| x == must),
            "`い` must surface Joyo kanji `{must}` inside Top-64, got {c_i:?}"
        );
    }
    let c_ka = conv_wide(&mut eng, "か");
    for must in ["果", "過", "化", "可"] {
        assert!(
            c_ka.iter().any(|x| x == must),
            "`か` must surface Joyo kanji `{must}` inside Top-64, got {c_ka:?}"
        );
    }

    // 13. Slice A2 mixed & typo regressions (including private-mode intra-utterance context)
    let c_pdf = conv_raw(
        &mut eng,
        &kaeru_engine::romaji::roman_to_kana("pdfwohiraku", true),
        "pdfwohiraku",
    );
    assert_eq!(
        c_pdf[0], "PDFを開く",
        "`pdfwohiraku` must convert to `PDFを開く`, got {c_pdf:?}"
    );
    let c_py_priv: Vec<String> = eng
        .convert(&ConvertRequest {
            reading: kaeru_engine::romaji::roman_to_kana("pythondekaku", true),
            left_context: "ラーメンを食べるための".into(),
            raw_ascii: "pythondekaku".into(),
            private: true,
            max_candidates: 8,
            budget_ms: 5000,
            allow_typos: true,
        })
        .expect("convert ok")
        .candidates
        .into_iter()
        .map(|c| c.text)
        .collect();
    assert!(
        c_py_priv.iter().take(2).any(|x| x == "Pythonで書く"),
        "`pythondekaku` (private) must offer `Pythonで書く` in Top-2 (not `で各`), got {c_py_priv:?}"
    );
    // Non-empty external left_context must remain isolated when `private: true` on mixed routes
    let c_hashi_priv = eng
        .convert(&ConvertRequest {
            reading: kaeru_engine::romaji::roman_to_kana("rustnohashi", true),
            left_context: "ラーメンを食べるための".into(),
            raw_ascii: "rustnohashi".into(),
            private: true,
            max_candidates: 6,
            budget_ms: 5000,
            allow_typos: true,
        })
        .expect("convert ok")
        .candidates;
    let c_hashi_empty = eng
        .convert(&ConvertRequest {
            reading: kaeru_engine::romaji::roman_to_kana("rustnohashi", true),
            left_context: String::new(),
            raw_ascii: "rustnohashi".into(),
            private: true,
            max_candidates: 6,
            budget_ms: 5000,
            allow_typos: true,
        })
        .expect("convert ok")
        .candidates;
    assert_eq!(
        c_hashi_priv[0].text, c_hashi_empty[0].text,
        "private mixed conversion must ignore external left_context"
    );
    for (raw, expected) in [
        ("fuinnkigaii", "雰囲気がいい"),
        ("kouchikushiteimau", "構築しています"),
        ("kaigiwohajimamesu", "会議を始めます"),
        ("dennshaninoriokuremashia", "電車に乗り遅れました"),
    ] {
        let c = conv_raw(&mut eng, &kaeru_engine::romaji::roman_to_kana(raw, true), raw);
        assert_eq!(
            c[0], expected,
            "typo `{raw}` must promote `{expected}` to Rank #1, got {c:?}"
        );
    }
    let c_shimau = conv(&mut eng, "", "たべてしまう");
    assert_eq!(
        c_shimau[0], "食べてしまう",
        "grammatical `たべてしまう` must NOT be over-corrected, got {c_shimau:?}"
    );
}
