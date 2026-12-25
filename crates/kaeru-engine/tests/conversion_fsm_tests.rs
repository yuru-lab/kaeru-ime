//! End-to-end tests for `ConversionPipelineFsm`, `CandidatePool`, and `ConversionTrace`.
use kaeru_engine::{
    romaji::roman_to_kana, CandidateLayer, ConversionEngine, ConvertRequest, DecoderMode,
    EngineConfig, EnglishAssist, KanjiReadingsTable, KnowledgeGraph, LlamaConfig, LlamaRuntime,
    PersonalIndex, PipelineStage, PromptFormat, VocabTrie,
};
use std::path::Path;

const ZENZ: &str = ".experiments/v2-assets/models/zenz-v3.2-small-gguf/ggml-model-Q5_K_M.gguf";

fn try_load_real_engine(model: &str) -> Option<ConversionEngine<VocabTrie>> {
    try_load_with_sequences(model, 6)
}

fn try_load_with_sequences(model: &str, n_seq_max: u32) -> Option<ConversionEngine<VocabTrie>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dylib_candidates: &[&str] = if cfg!(windows) {
        &[
            ".experiments/llama-build-v2/bin/Release/llama.dll",
            ".experiments/llama-build-v2/bin/llama.dll",
        ]
    } else if cfg!(target_os = "macos") {
        &[".experiments/llama-build-v2/bin/libllama.dylib"]
    } else {
        &[".experiments/llama-build-v2/bin/libllama.so"]
    };
    let dylib = dylib_candidates
        .iter()
        .map(|rel| root.join(rel))
        .find(|p| p.is_file())?;
    let model = root.join(model);
    let lex_dir = root.join(".experiments/v2-assets/lexicon");
    if !model.is_file()
        || !lex_dir.join("kanji_readings.klex").is_file()
        || !lex_dir.join("vocab_trie.klex").is_file()
    {
        return None;
    }
    let kanji = KanjiReadingsTable::open(&lex_dir.join("kanji_readings.klex")).ok()?;
    let vocab = VocabTrie::open(&lex_dir.join("vocab_trie.klex")).ok()?;
    let llama = LlamaRuntime::load(
        &dylib,
        &model,
        LlamaConfig {
            n_ctx: 512,
            n_batch: 192,
            n_seq_max,
            n_threads: 4,
            n_gpu_layers: 0,
            gpt2_pretokenizer_compat: true,
        },
    )
    .ok()?;
    let mut eng = ConversionEngine::new(
        llama,
        kanji,
        vocab,
        PersonalIndex::new(200),
        EngineConfig {
            mode: DecoderMode::ReadingCursorBeam,
            prompt_format: PromptFormat::ZenzV3,
            beam_width: 1,
            rescore_alpha: 0.0,
            ..Default::default()
        },
    );
    let gpath = lex_dir.join("knowledge.kgraph");
    if gpath.is_file() {
        if let Ok(g) = KnowledgeGraph::open(&gpath) {
            eng = eng.with_graph(g);
        }
    }
    if let Ok(ea) = EnglishAssist::load_from_dir(&lex_dir) {
        eng = eng.with_english(ea);
    }
    Some(eng)
}

#[test]
fn conversion_fsm_traces_all_routes_and_layer_invariants() {
    let Some(mut eng) = try_load_real_engine(ZENZ) else {
        eprintln!("skipping conversion_fsm_tests: local model/lexicon assets not present");
        return;
    };

    // 1. Empty route short-circuits immediately
    let res_empty = eng
        .convert(&ConvertRequest {
            reading: String::new(),
            ..Default::default()
        })
        .unwrap();
    assert!(res_empty.candidates.is_empty());
    assert_eq!(res_empty.trace.route, "Empty");
    assert_eq!(
        res_empty.trace.stages,
        vec![PipelineStage::ClassifyRoute, PipelineStage::Done]
    );

    // 2. StandaloneAscii route
    let res_ascii = eng
        .convert(&ConvertRequest {
            reading: roman_to_kana("typo", true),
            raw_ascii: "typo".into(),
            max_candidates: 8,
            budget_ms: 2000,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(res_ascii.candidates[0].text, "typo");
    assert_eq!(res_ascii.trace.route, "StandaloneAscii");
    assert_eq!(
        res_ascii.trace.stages,
        vec![
            PipelineStage::ClassifyRoute,
            PipelineStage::BuildStandaloneAscii,
            PipelineStage::ApplyPersonal,
            PipelineStage::FinalizePool,
            PipelineStage::Done,
        ]
    );

    // 3. Multi-ASCII flat MixedAsciiJapanese route (zero recursion!)
    let res_multi = eng
        .convert(&ConvertRequest {
            reading: roman_to_kana("rustdetypowotyekku", true),
            raw_ascii: "rustdetypowotyekku".into(),
            max_candidates: 8,
            budget_ms: 5000,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(res_multi.candidates[0].text, "rustでtypoをチェック");
    assert_eq!(res_multi.trace.route, "MixedAsciiJapanese");
    assert_eq!(
        res_multi.trace.stages,
        vec![
            PipelineStage::ClassifyRoute,
            PipelineStage::ComposeMixedSegments,
            PipelineStage::ApplyPersonal,
            PipelineStage::FinalizePool,
            PipelineStage::Done,
        ]
    );

    // 4. Automatic conversion must preserve the full candidate order and all layers.
    let req_kou = ConvertRequest {
        reading: "こう".into(),
        max_candidates: 48,
        budget_ms: 5000,
        allow_typos: true,
        ..Default::default()
    };
    let (promote, demand) = std::sync::mpsc::channel();
    promote.send(()).unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let prepared = eng
        .with_inference_limits(
            end,
            Default::default(),
            Some(kaeru_engine::llama_ffi::GenerationGate { until: end, demand }),
            |engine| engine.convert(&req_kou),
        )
        .unwrap();
    let full_res = eng.convert(&req_kou).unwrap();
    assert_eq!(prepared.trace, full_res.trace);
    assert!(
        prepared
            .candidates
            .iter()
            .map(|c| (&c.text, &c.source))
            .eq(full_res.candidates.iter().map(|c| (&c.text, &c.source))),
        "automatic and explicit conversions must have identical candidate order and sources"
    );
    assert!(
        full_res.trace.stages.contains(&PipelineStage::EvaluateTypo),
        "Conversion with allow_typos must traverse EvaluateTypo: {:?}",
        full_res.trace.stages
    );
    assert!(
        full_res.trace.layer_counts[CandidateLayer::RankedTankanji.index()] >= 30,
        "Conversion on `こう` must populate rich RankedTankanji layer, got {:?}",
        full_res.trace.layer_counts
    );

    // 5. Without verified keystrokes a repair must remain a manual choice.
    let res_typo = eng
        .convert(&ConvertRequest {
            reading: "ふいんき".into(),
            max_candidates: 12,
            budget_ms: 5000,
            allow_typos: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        res_typo.candidates[0].edit_kind,
        kaeru_engine::EditKind::Exact,
        "Reading-only Rank #1 must be EditKind::Exact, got {:?}",
        res_typo.candidates
    );
    assert!(
        res_typo
            .candidates
            .iter()
            .skip(1)
            .take(3)
            .any(|c| c.text == "雰囲気" && c.source == "kaeru_neural_typo"),
        "`ふいんき` must offer `雰囲気` in Rank #2..#4 via VerifiedTypoRepair, got {:?}",
        res_typo.candidates
    );
    assert!(
        res_typo.trace.layer_counts[CandidateLayer::VerifiedTypoRepair.index()] >= 1,
        "VerifiedTypoRepair layer count must be >= 1: {:?}",
        res_typo.trace.layer_counts
    );

    assert!(
        res_typo.trace.stages.windows(3).any(|steps| steps
            == [
                PipelineStage::RescoreContext,
                PipelineStage::ResolveAnchor,
                PipelineStage::EvaluateTypo
            ]),
        "compare repairs only after exact rescoring: {:?}",
        res_typo.trace.stages
    );

    // 6. ExplicitDelegate (calculator) > PrimaryExact invariant
    let res_calc = eng
        .convert(&ConvertRequest {
            reading: "ぜいこみ1280".into(),
            max_candidates: 8,
            budget_ms: 3000,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(res_calc.candidates[0].text, "1,408円");
    assert!(
        res_calc.trace.layer_counts[CandidateLayer::ExplicitDelegate.index()] >= 1,
        "ExplicitDelegate layer must hold calculator result: {:?}",
        res_calc.trace.layer_counts
    );

    // 7. Short 2-3 letter pure-kana ASCII acronyms (`ai` -> `AI`/`ai`, `ui` -> `UI`/`ui`, `id` -> `ID`/`id`)
    //    MUST always appear cleanly in candidates even when neural beam falls back to lexicon!
    for (raw, expected_upper) in [("ai", "AI"), ("ui", "UI"), ("id", "ID"), ("it", "IT")] {
        let res = eng
            .convert(&ConvertRequest {
                reading: roman_to_kana(raw, true),
                raw_ascii: raw.into(),
                max_candidates: 16,
                budget_ms: 3000,
                ..Default::default()
            })
            .unwrap();
        let texts: Vec<&str> = res.candidates.iter().map(|c| c.text.as_str()).collect();
        assert!(
            texts.contains(&expected_upper) && texts.contains(&raw),
            "`{raw}` must offer both `{expected_upper}` and `{raw}` in top candidates, got {:?}",
            texts
        );
    }
}

#[test]
fn automatic_cancellation_survives_new_stage_and_next_manual_conversion_recovers() {
    use std::sync::{atomic::AtomicBool, Arc};
    use std::time::{Duration, Instant};

    let Some(mut engine) = try_load_real_engine(ZENZ) else {
        eprintln!("skipping cancellation test: local model/lexicon assets not present");
        return;
    };
    let req = ConvertRequest {
        reading: "あしたのかいぎ".into(),
        budget_ms: 2000,
        ..Default::default()
    };
    let expected = engine.convert(&req).unwrap().candidates[0].text.clone();
    let budget = Duration::from_secs(2);
    for (cancelled, deadline) in [(true, Instant::now() + budget), (false, Instant::now())] {
        let cancel = Arc::new(AtomicBool::new(cancelled));
        let result = engine.with_inference_limits(deadline, cancel, None, |eng| {
            eng.llama.set_deadline(budget);
            assert!(eng.llama.is_aborted(), "new stage ignored the job limit");
            eng.llama.clear_deadline();
            eng.convert(&req)
        });
        assert!(
            result.is_err(),
            "stopped preview resumed at the next decode stage: {result:?}"
        );
        assert!(
            !engine.llama.is_aborted(),
            "job limit leaked into manual conversion"
        );
    }

    // Interrupt a CPU decode inside llama.cpp, leaving a potentially partial KV prefix.
    let tokens = engine.llama.tokenize_prompt_str("あしたのかいぎ").unwrap();
    engine.llama.set_deadline(Duration::ZERO);
    let interrupted = engine.llama.eval_prefix_cached(&tokens);
    engine.llama.clear_deadline();
    assert!(
        interrupted.is_err(),
        "expired CPU decode should abort in llama.cpp: {interrupted:?}"
    );
    assert_eq!(engine.convert(&req).unwrap().candidates[0].text, expected);
}

#[test]
fn full_prediction_rescores_the_same_contextual_pool() {
    let Some(mut engine) = try_load_real_engine(ZENZ) else {
        eprintln!("skipping prediction test: local model/lexicon assets not present");
        return;
    };
    let lexical = engine.lexical_predictor();
    let req = kaeru_engine::PredictRequest {
        prefix_reading: "へ".into(),
        left_context: "ライブ変換".into(),
        private: false,
        limit: 12,
        budget_ms: 2000,
    };
    let quick = lexical.predict(&req).candidates;
    assert!(
        quick
            .iter()
            .any(|c| c.source == "context_vocab" && c.text == "変換"),
        "quick prediction lost the context match for 変換: {quick:?}"
    );
    let scored = engine.predict(&req).unwrap().candidates;
    let mut quick_texts: Vec<_> = quick.iter().map(|c| &c.text).collect();
    let mut scored_texts: Vec<_> = scored.iter().map(|c| &c.text).collect();
    quick_texts.sort();
    scored_texts.sort();
    assert_eq!(quick_texts, scored_texts);
    assert!(
        scored
            .iter()
            .any(|c| quick.iter().any(|q| q.text == c.text && q.score != c.score)),
        "the model did not change any lexical score: {scored:?}"
    );
}

#[test]
fn ordinary_clause_endings_keep_the_kanji_alternative_without_typo_repair() {
    // Match the resident decoder's KV capacity and self-rescoring for short inputs.
    let Some(mut engine) = try_load_with_sequences("models/kaeru-large-Q5_K_M.gguf", 10) else {
        eprintln!("skipping clause test: install Kaeru Large, lexicon and libllama");
        return;
    };
    engine.config.self_rescore_alpha = 0.35;
    let mut req = ConvertRequest {
        allow_typos: false,
        max_candidates: 48,
        budget_ms: 5000,
        ..Default::default()
    };
    for (keys, expected, alternate) in [
        ("shiryoukamo", "資料かも", "資料化も"),
        ("kaigidane", "会議だね", "会議種"),
    ] {
        req.raw_ascii = keys.into();
        req.reading = roman_to_kana(keys, true);
        let result = engine.convert(&req).unwrap();
        assert_eq!(
            result.candidates[0].text, expected,
            "{keys} with repairs off"
        );
        assert_eq!(
            result.candidates[0].edit_kind,
            kaeru_engine::EditKind::Exact
        );
        assert!(
            result.candidates.iter().any(|c| c.text == alternate),
            "lost {alternate} for {keys}"
        );
    }

    // 県下 ranks below the first eight homophones for けんか in the v0.3.2 lexicon.
    req.left_context = "市内も".into();
    req.raw_ascii = "kennkamo".into();
    req.reading = roman_to_kana(&req.raw_ascii, true);
    let result = engine.convert(&req).unwrap();
    assert_eq!(result.candidates[0].text, "県下も", "preserve the compound");
}

#[test]
fn typed_correction_uses_the_same_fsm_before_and_after_space() {
    let Some(mut engine) = try_load_real_engine("models/kaeru-large-Q5_K_M.gguf") else {
        eprintln!("skipping typed correction test: install Kaeru Large, lexicon and libllama");
        return;
    };
    let mut req = ConvertRequest {
        raw_ascii: "rennrakukudasasai".into(),
        reading: "れんらくくだささい".into(),
        budget_ms: 5000,
        ..Default::default()
    };
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let automatic = engine
        .with_inference_limits(until, Default::default(), None, |e| e.convert(&req))
        .unwrap();
    let manual = engine.convert(&req).unwrap();
    assert_eq!(manual.trace, automatic.trace);
    assert!(manual
        .trace
        .stages
        .contains(&PipelineStage::VerifyCorrection));
    assert!(!manual.trace.stages.contains(&PipelineStage::ExpandReadings));
    assert_eq!(manual.candidates[0].text, "連絡ください");
    assert!(manual
        .candidates
        .iter()
        .map(|c| &c.text)
        .eq(automatic.candidates.iter().map(|c| &c.text)));
    req.raw_ascii.clear();
    let reading_only = engine.convert(&req).unwrap();
    assert!(reading_only
        .trace
        .stages
        .contains(&PipelineStage::ExpandReadings));
    assert!(!reading_only
        .trace
        .stages
        .contains(&PipelineStage::VerifyCorrection));
    req.allow_typos = false;
    assert!(!engine
        .convert(&req)
        .unwrap()
        .trace
        .stages
        .contains(&PipelineStage::EvaluateTypo));

    req.allow_typos = true;
    for (keys, expected) in [
        ("yoyakuwotorikekesu", "予約を取り消す"),
        ("kennsakukekawohixyouzisuru", "検索結果を表示する"),
        ("osakinisitureisiasu", "お先に失礼します"),
        ("shiryoukana", "資料かな"),
        ("toshokayo", "図書かよ"),
        ("shiryoukan", "資料館"),
        ("shiryoukannna", "資料館な"),
    ] {
        req.raw_ascii = keys.into();
        req.reading = roman_to_kana(keys, true);
        let result = engine.convert(&req).unwrap();
        assert_eq!(
            result.candidates[0].text, expected,
            "check repair evidence for {keys}: {:?}",
            result.candidates
        );
    }
    req.raw_ascii = "kipuwonakusita".into();
    req.reading = roman_to_kana(&req.raw_ascii, true);
    let manual = engine.convert(&req).unwrap();
    assert!(manual.trace.stages.contains(&PipelineStage::ExpandReadings));
    assert!(
        manual
            .candidates
            .iter()
            .take(10)
            .any(|c| c.text == "切符をなくした"),
        "a weak tagged proposal hid the dictionary repair: {:?}",
        manual.candidates
    );
    req.raw_ascii = "fukuwokiru".into();
    req.reading = roman_to_kana(&req.raw_ascii, true);
    let agreed = engine.convert(&req).unwrap();
    assert_eq!(agreed.candidates[0].text, "服を着る");
    assert!(
        !agreed.trace.stages.contains(&PipelineStage::ExpandReadings),
        "strong ordinary agreement should avoid lexical search: {:?}",
        agreed.trace.stages
    );
    for (keys, expected) in [
        ("jissoushimashitta", "実装しました"),
        ("osewaninateorimasu", "お世話になっております"),
        ("gakouniiku", "学校に行く"),
        ("gakouniokureru", "学校に遅れる"),
        ("siryoukana", "資料館な"),
        ("toshokayo", "図書館よ"),
        ("toshokamo", "図書館も"),
    ] {
        req.raw_ascii = keys.into();
        req.reading = roman_to_kana(keys, true);
        let result = engine.convert(&req).unwrap();
        assert!(
            result
                .candidates
                .iter()
                .skip(1)
                .take(9)
                .any(|c| c.text == expected
                    && c.reading_verified
                    && c.edit_kind != kaeru_engine::EditKind::Exact),
            "expected a verified manual choice {expected} for {keys}, got {:?}",
            result.candidates
        );
    }
}

#[test]
fn registrations_are_ordered_and_private_conversion_excludes_personal_lattice_edges() {
    let Some(mut engine) = try_load_real_engine("models/kaeru-large-Q5_K_M.gguf") else {
        eprintln!("skipping dictionary test: install Kaeru Large, lexicon and libllama");
        return;
    };
    let lexical = engine.lexical_predictor();
    let reading = "くろねこ";
    let entries = ["極秘黒猫", "追加黒猫"];
    for text in entries {
        lexical.personal_mut().add_user_entry(reading, text);
    }

    let mut req = ConvertRequest {
        reading: reading.into(),
        budget_ms: 5000,
        max_candidates: 64,
        allow_typos: false,
        ..Default::default()
    };
    let public = engine.convert(&req).unwrap().candidates;
    assert!(public.iter().take(2).map(|c| c.text.as_str()).eq(entries));
    req.private = true;
    let private = engine.convert(&req).unwrap().candidates;
    req.left_context = "極秘黒猫 ||| 追加黒猫".into();
    let injected = engine.convert(&req).unwrap().candidates;
    assert!(
        private.iter().map(|c| &c.text).eq(injected.iter().map(|c| &c.text)),
        "Private results changed with surrounding text. Check prompt and KV isolation."
    );
    req.private = false;
    req.left_context.clear();
    let restored = engine.convert(&req).unwrap().candidates;
    assert!(restored.iter().take(2).map(|c| c.text.as_str()).eq(entries));
    assert!(
        !private.iter().any(|c| entries.contains(&c.text.as_str())),
        "a private candidate used a personal lattice edge: {:?}",
        private.iter().find(|c| entries.contains(&c.text.as_str()))
    );
    let mut pred = kaeru_engine::PredictRequest {
        prefix_reading: reading.into(),
        left_context: "隣の".into(),
        private: false,
        limit: 8,
        budget_ms: 2000,
    };
    let full = engine.predict(&pred).unwrap().candidates;
    assert!(full.iter().take(2).map(|c| c.text.as_str()).eq(entries));
    pred.private = true;
    let private = engine.predict(&pred).unwrap().candidates;
    assert!(!private.iter().any(|c| entries.contains(&c.text.as_str())));
}

#[test]
fn mixed_number_compounds_preserve_digits_without_left_context() {
    let Some(mut engine) = try_load_real_engine("models/kaeru-large-Q5_K_M.gguf") else {
        eprintln!("skipping compound test: install Kaeru Large, lexicon and libllama");
        return;
    };
    for (reading, narrow, wide) in [
        ("だい３しゃ", "第3者", "第３者"),
        ("3かくかんけい", "3角関係", "３角関係"),
    ] {
        let result = engine
            .convert(&ConvertRequest {
                reading: reading.into(),
                budget_ms: 5000,
                max_candidates: 16,
                ..Default::default()
            })
            .unwrap();
        for expected in [narrow, wide] {
            assert!(
                result
                    .candidates
                    .iter()
                    .any(|c| c.text == expected && c.reading_verified),
                "missing verified numeric variant {expected} for {reading}: {:?}",
                result.candidates
            );
        }
    }
}
