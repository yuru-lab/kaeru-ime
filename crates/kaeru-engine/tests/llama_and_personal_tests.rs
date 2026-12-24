use kaeru_engine::llama_ffi::{log_sum_exp, top_k_log_probs, LlamaConfig, LlamaRuntime};
use kaeru_engine::{BigramRecord, PersonalIndex};
use std::path::Path;

#[test]
fn log_sum_exp_and_top_k_are_numerically_stable() {
    let logits = [1000.0f32, 1002.0, 999.0, 1001.0];
    let lse = log_sum_exp(&logits);
    assert!(lse.is_finite());
    assert!(lse > 1002.0 && lse < 1003.0);

    let top = top_k_log_probs(&logits, 2);
    assert_eq!(top.len(), 2);
    assert_eq!(top[0].0, 1);
    assert_eq!(top[1].0, 3);
    assert!(top[0].1 < 0.0 && top[0].1 > top[1].1);

    let all = top_k_log_probs(&logits, 10);
    assert_eq!(all.len(), 4);
    let prob_sum: f32 = all.iter().map(|&(_, lp)| lp.exp()).sum();
    assert!((prob_sum - 1.0).abs() < 1e-4);
}

#[test]
fn missing_dylib_returns_clean_error_without_panicking() {
    let res = LlamaRuntime::load(
        Path::new("/nonexistent/path/to/libllama_missing.so"),
        Path::new("/nonexistent/model.gguf"),
        LlamaConfig::default(),
    );
    assert!(res.is_err());
}

#[test]
fn secret_filtering_and_instant_prediction() {
    let mut idx = PersonalIndex::new(500);
    for (reading, surface) in [
        ("ぱす", "P@ssw0rd!"),
        ("ぴん", "1234"),
        ("とーくん", "sk-abc12345"),
    ] {
        idx.apply_learned_word(reading, surface, 1, 0);
        assert!(idx.exact_matches(reading).is_empty());
    }

    idx.add_user_entry("かえる", "Kaeru IME");
    idx.apply_learned_word("よろしくおねがいします", "よろしくお願いします", 1, 0);

    assert!(idx.is_authorized_pair("かえる", "Kaeru IME"));
    let preds = idx.prefix_predictions("よろし", 5);
    assert_eq!(preds.len(), 1);
    assert_eq!(preds[0].surface, "よろしくお願いします");

    for prev in ["お疲れ様です", "P@ssw0rd!"] {
        idx.apply_learned_link(&BigramRecord {
            prev_surface: prev.into(),
            reading: "かくにんします".into(),
            surface: "確認します".into(),
            count: 1,
            last_used_unix: 0,
        });
    }
    let bg = idx.context_predictions("いつもお疲れ様です", "か", 4);
    assert_eq!(bg.len(), 1);
    assert_eq!(bg[0].surface, "確認します");
    assert_eq!(bg[0].source, "personal_bigram");
    assert!(idx.context_predictions("P@ssw0rd!", "か", 4).is_empty());

    idx.apply_learned_word("せいりゅう", "聖竜の伝説", 1, 0);
    let hint_ud = idx.build_context_hint_prefix("かえるのさいしんばん", "");
    assert!(hint_ud.contains("Kaeru IME"), "got {hint_ud:?}");
    assert!(hint_ud.contains("聖竜"), "got {hint_ud:?}");
}

#[test]
fn zenz_prefill_rescore_real_model_probe() {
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
    let Some(dylib) = dylib_candidates
        .iter()
        .map(|rel| root.join(rel))
        .find(|p| p.is_file())
    else {
        return;
    };
    let model = root.join(".experiments/v2-assets/models/zenz-v3.2-small-gguf/ggml-model-Q5_K_M.gguf");
    if !model.is_file() {
        return;
    }
    let mut rt = LlamaRuntime::load(
        &dylib,
        &model,
        LlamaConfig {
            n_ctx: 512,
            n_batch: 256,
            n_seq_max: 7,
            n_threads: 1,
            n_gpu_layers: 0,
            gpt2_pretokenizer_compat: true,
        },
    )
    .expect("load zenz small");
    let prompt = "\u{ee02}ご飯を食べるために\u{ee00}ハシヲツカウ\u{ee01}";
    let p_true = rt.tokenize(prompt, true, true).expect("tok true");
    assert_eq!(rt.n_vocab(), 6000);

    let sufs = vec![
        rt.tokenize("箸を使う", false, false).unwrap(),
        rt.tokenize("橋を使う", false, false).unwrap(),
        rt.tokenize("端を使う", false, false).unwrap(),
    ];
    let t0 = std::time::Instant::now();
    let res = rt.score_suffixes_against_prefix(&p_true, &sufs, true);
    let dt = t0.elapsed().as_secs_f64() * 1000.0;
    eprintln!("prefill rescore 3 cands ({dt:.1}ms): {res:?}");
    let scores = res.expect("score_suffixes_against_prefix must succeed");
    assert!(
        scores[0] > scores[1] && scores[0] > scores[2],
        "箸を使う must beat 橋/端: {scores:?}"
    );
}

#[test]
fn replacing_personal_snapshot_erases_history_bigrams_and_session_terms() {
    let mut idx = kaeru_engine::PersonalIndex::new(200);
    idx.apply_learned_word("かえる", "カエル", 1, 0);
    idx.apply_learned_link(&BigramRecord {
        prev_surface: "私は".into(),
        reading: "かえる".into(),
        surface: "カエル".into(),
        count: 1,
        last_used_unix: 0,
    });
    assert!(idx
        .exact_matches("かえる")
        .iter()
        .any(|h| h.surface == "カエル"));
    assert!(!idx.context_predictions("私は", "かえる", 4).is_empty());

    assert!(idx
        .build_context_hint_prefix("てすとです", "")
        .contains("カエル"));
    idx.replace_history_entries(&[], 200);
    assert!(!idx
        .exact_matches("かえる")
        .iter()
        .any(|h| h.surface == "カエル"));
    assert!(idx.context_predictions("私は", "かえる", 4).is_empty());
    assert!(idx.build_context_hint_prefix("てすとです", "").is_empty());
}

#[test]
fn kaeru_v2_qwen3_bosless_pua_and_stop_token_probe() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dylib = root.join(".experiments/llama-build-v2/bin/libllama.so");
    let model = {
        let m = root.join("models/kaeru-large-Q4_K_M.gguf");
        if m.is_file() {
            m
        } else {
            root.join(".experiments/v2_models/kaeru-v2-tonosama-qwen3-gguf/kaeru-v2-tonosama-qwen3-Q4_K_M.gguf")
        }
    };
    if !dylib.is_file() || !model.is_file() {
        return;
    }
    let mut rt = LlamaRuntime::load(
        &dylib,
        &model,
        LlamaConfig {
            n_ctx: 512,
            n_batch: 192,
            n_seq_max: 6,
            n_threads: 2,
            n_gpu_layers: 0,
            gpt2_pretokenizer_compat: true,
        },
    )
    .expect("load kaeru v2 qwen3 gguf");

    assert_eq!(rt.n_vocab(), 14_336);
    assert!(rt.is_kaeru_v2());
    assert!(rt.has_v2_pua_tags());
    assert!(!rt.add_bos(), "Kaeru v2 MUST be BOS-less");
    assert!(!rt.prompt_parse_special());

    // Every PUA control token \u{ee00}..\u{ee0f} must tokenize to 1 token AND be a stop token!
    for code in 0xEE00u32..=0xEE0Fu32 {
        let ch = char::from_u32(code).unwrap();
        let s = ch.to_string();
        let toks = rt.tokenize_prompt_str(&s).expect("tok pua");
        assert_eq!(toks.len(), 1, "PUA U+{code:04X} must be 1 token, got {toks:?}");
        assert!(
            rt.is_stop_token(toks[0]),
            "PUA U+{code:04X} (id={}) must be flagged as stop token",
            toks[0]
        );
    }

    // BOS-less prompt tokenization & eval must work cleanly with right-context + EN tag
    let prompt = "\u{ee0b}\u{ee02}They went to \u{ee07} house.\u{ee00}there\u{ee01}";
    let pref = rt.tokenize_prompt_str(prompt).expect("tok v2 prompt");
    assert_ne!(pref[0], rt.bos_token(), "v2 prompt must NOT start with BOS");
    assert_eq!(rt.token_piece(pref[0]), "\u{ee0b}");
    let sufs = vec![
        rt.tokenize("their", false, false).unwrap(),
        rt.tokenize("there", false, false).unwrap(),
    ];
    let scores = rt
        .score_suffixes_against_prefix(&pref, &sufs, true)
        .expect("score_suffixes_against_prefix on v2");
    assert_eq!(scores.len(), 2);
    assert!(scores.iter().all(|s| s.is_finite()));
}

#[test]
fn kaeru_v2_neural_japanese_english_and_zero_query_predictions_probe() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir.parent().unwrap().parent().unwrap();
    let dylib = root.join(".experiments/llama-build-v2/bin/libllama.so");
    let model = root.join("models/kaeru-large-Q5_K_M.gguf");
    let lex_dir = root.join(".experiments/v2-assets/lexicon");
    if !dylib.exists() || !model.exists() || !lex_dir.join("vocab_trie.klex").exists() {
        eprintln!("[skip] kaeru-large GGUF or lexicon assets not present");
        return;
    }

    let rt = LlamaRuntime::load(
        &dylib,
        &model,
        LlamaConfig {
            n_ctx: 512,
            n_batch: 192,
            n_seq_max: 6,
            n_threads: 4,
            n_gpu_layers: 0,
            gpt2_pretokenizer_compat: true,
        },
    )
    .expect("load kaeru-large");
    let trie = kaeru_engine::VocabTrie::open(&lex_dir.join("vocab_trie.klex")).expect("trie");
    let kanji = kaeru_engine::KanjiReadingsTable::open(&lex_dir.join("kanji_readings.klex"))
        .expect("kanji");
    let mut eng_builder = kaeru_engine::ConversionEngine::new(
        rt,
        kanji,
        trie,
        kaeru_engine::PersonalIndex::new(1000),
        kaeru_engine::EngineConfig::default(),
    );
    if let Ok(en) = kaeru_engine::EnglishAssist::load_from_dir(&lex_dir) {
        eng_builder = eng_builder.with_english(en);
    }

    // 1. Contextual English neural prediction (`I am not huma` -> `human`, beats static `humans`!)
    let en_pred = eng_builder.predict_english_neural("I am not ", "huma", &[], 120);
    assert_eq!(en_pred.as_deref(), Some("human"));

    let spelling = eng_builder.assist_english("We use ", "Kubernetes", 24, 1000).unwrap();
    assert_eq!(spelling, "Kubernetes", "ASCII spelling changed a technical name");

    let req = kaeru_engine::ConvertRequest {
        left_context: "明日の".into(),
        reading: "よてい".into(),
        budget_ms: 2000,
        ..Default::default()
    };
    let surfaces = |res: kaeru_engine::ConvertResult| {
        res.candidates.into_iter().map(|c| c.text).collect::<Vec<_>>()
    };
    let expected = surfaces(eng_builder.convert(&req).unwrap());
    let mut resident = kaeru_engine::decoder::ResidentEngine::Loaded(Box::new(eng_builder));
    resident.unload();
    resident.unload();
    let eng_builder = resident.get().expect("reload both models after idle");
    assert_eq!(surfaces(eng_builder.convert(&req).unwrap()), expected);

    // 2. Contextual Japanese neural prefix prediction (`明日の` + `よて` -> `予定`)
    let jp_preds = eng_builder.predict_japanese_neural("明日の", "よて", 2, 120);
    assert!(
        jp_preds
            .iter()
            .any(|p| p.text.starts_with("予定") && p.mean_log_prob.is_finite()),
        "expected neural Japanese prefix prediction starting with 予定, got {jp_preds:?}"
    );

    eng_builder.predict_continuations("明日の", "予定", 2, 120);
    assert_eq!(
        surfaces(eng_builder.convert(&req).unwrap()),
        expected,
        "prediction changed the Space candidate order for 明日の + よてい"
    );

    // 3. Confidence-gated Zero-Query neural next-phrase prediction (`ご確認よろしく` -> `お願いします。`)
    let zq_preds = eng_builder.predict_zero_query_neural("ご確認よろしく", 2, 120);
    assert!(
        zq_preds.iter().any(|p| p.contains("お願い")),
        "expected neural zero-query prediction containing お願い, got {zq_preds:?}"
    );

    // 4. Post-commit retroactive BOR context fix (`箸` + `を渡る` -> `橋`)
    let retro = eng_builder.check_retroactive_fix(
        "",
        "はし",
        "箸",
        &[
            "走".into(),
            "端".into(),
            "は市".into(),
            "は死".into(),
            "橋".into(),
            "箸".into(),
        ],
        "を渡る",
        1.1,
    );
    assert_eq!(
        retro.as_ref().map(|r| r.new_surface.as_str()),
        Some("橋"),
        "expected retroactive fix to suggest 橋, got {retro:?}"
    );
}
