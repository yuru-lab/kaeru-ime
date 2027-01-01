use kaeru_engine::{
    neural::{
        DecodeMode, InferenceGate, NeuralAssets, NeuralEngine, NeuralError, NeuralLexicons,
        ResidentState, CHARLM_FILENAME, CHARLM_MAGIC, EXPLORER_FILENAME, EXPLORER_MAGIC,
    },
    EngineConfig, KanjiReadingsTable, LexicalPredictor, ResidentEngine, TankanjiIndex, VocabTrie,
};
use std::{
    path::PathBuf,
    sync::{atomic::AtomicBool, Arc},
    time::{Duration, Instant},
};

#[test]
fn neural_assets_and_lexicons_fail_closed_on_corrupt_or_missing_files() {
    let dir = std::env::temp_dir().join(format!(
        "kaeru-neural-int-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();

    // Missing model files fail validation.
    let assets = NeuralAssets::from_dir(&dir);
    assert!(assets.validate_headers().is_err());

    // Wrong magic fails validation.
    std::fs::write(dir.join(EXPLORER_FILENAME), b"GGUF0000").unwrap();
    std::fs::write(dir.join(CHARLM_FILENAME), CHARLM_MAGIC).unwrap();
    assert!(assets.validate_headers().is_err());

    // Valid magic passes header validation (full open still rejects truncated body).
    std::fs::write(dir.join(EXPLORER_FILENAME), EXPLORER_MAGIC).unwrap();
    assets.validate_headers().unwrap();
    assert!(NeuralEngine::open(&assets).is_err());

    // Empty lexicon directory opens cleanly with optional lexicons absent.
    let lex_dir = dir.join("lex");
    std::fs::create_dir_all(&lex_dir).unwrap();
    assert!(NeuralLexicons::open(&lex_dir, None).is_ok());

    // Corrupt words.klex fails closed.
    std::fs::write(lex_dir.join("words.klex"), b"CORRUPT!").unwrap();
    assert!(NeuralLexicons::open(&lex_dir, None).is_err());

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
#[ignore = "requires local kaeru-v2-20m assets via KAERU_NEURAL_MODEL_DIR and KAERU_NEURAL_LEXICON_DIR"]
fn real_model_conversion_unload_reload_cancel_and_ajimee_parity() {
    let model_dir = PathBuf::from(
        std::env::var_os("KAERU_NEURAL_MODEL_DIR")
            .expect("KAERU_NEURAL_MODEL_DIR must be set when running ignored real-model test"),
    );
    let lex_dir = PathBuf::from(
        std::env::var_os("KAERU_NEURAL_LEXICON_DIR")
            .expect("KAERU_NEURAL_LEXICON_DIR must be set when running ignored real-model test"),
    );

    let assets = NeuralAssets::from_dir(&model_dir);
    assets.validate_headers().expect("valid v2 model headers");

    let t_open = Instant::now();
    let kanji = KanjiReadingsTable::open(&lex_dir.join("kanji_readings.klex")).unwrap();
    let tankanji = Arc::new(TankanjiIndex::from_kanji_table(&kanji));
    let vocab = VocabTrie::open(&lex_dir.join("vocab_trie.klex")).unwrap();
    let lexical = Arc::new(LexicalPredictor::new(kanji, vocab, None));
    let lexicons = Arc::new(NeuralLexicons::open(&lex_dir, Some(&model_dir)).unwrap());

    let mut resident = ResidentEngine::new_dormant(
        assets,
        Arc::clone(&lexicons),
        Arc::clone(&tankanji),
        Arc::clone(&lexical),
        EngineConfig::default(),
    );
    assert_eq!(resident.state(), ResidentState::Dormant);

    let _ = resident.get().expect("load locked kaeru-v2-20m");
    let open_ms = t_open.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(resident.state(), ResidentState::Loaded);
    let engine = resident.get().unwrap().neural();

    let gate = InferenceGate::none();

    // 1. Core Japanese conversion (both Beam and Fast).
    let res = engine
        .convert(
            "きょうはいいてんき",
            "",
            "",
            &[],
            &lexical.lexicon,
            &tankanji,
            &lexicons,
            DecodeMode::Beam,
            8,
            &gate,
        )
        .unwrap();
    assert_eq!(res.candidates[0].text, "今日はいい天気");
    assert!(res.decode_calls >= 1);

    // 2. Right-context homophone disambiguation (`かぜ` -> `風邪` vs `風`).
    let cold = engine
        .convert(
            "かぜ",
            "",
            "をひいた",
            &[],
            &lexical.lexicon,
            &tankanji,
            &lexicons,
            DecodeMode::Beam,
            5,
            &gate,
        )
        .unwrap();
    assert_eq!(cold.candidates[0].text, "風邪");

    let wind = engine
        .convert(
            "かぜ",
            "",
            "がふく",
            &[],
            &lexical.lexicon,
            &tankanji,
            &lexicons,
            DecodeMode::Beam,
            5,
            &gate,
        )
        .unwrap();
    assert_eq!(wind.candidates[0].text, "風");

    // 3. Stateless Bayesian correction memory (exact + contextual transfer without harming control).
    let corr = vec![("かなえ".to_string(), "佳苗".to_string())];
    let exact = engine
        .convert(
            "かなえ",
            "",
            "",
            &corr,
            &lexical.lexicon,
            &tankanji,
            &lexicons,
            DecodeMode::Beam,
            5,
            &gate,
        )
        .unwrap();
    assert_eq!(exact.candidates[0].text, "佳苗");

    let control = engine
        .convert(
            "ゆめをかなえる",
            "",
            "",
            &corr,
            &lexical.lexicon,
            &tankanji,
            &lexicons,
            DecodeMode::Beam,
            5,
            &gate,
        )
        .unwrap();
    assert!(
        !control.candidates[0].text.contains("佳苗"),
        "control sentence polluted: {:?}",
        control.candidates[0].text
    );

    // 3b. Whitespace-padded reading + corrections and internal whitespace must never panic.
    let padded = engine
        .convert(
            "   かなえ ",
            "",
            "",
            &corr,
            &lexical.lexicon,
            &tankanji,
            &lexicons,
            DecodeMode::Beam,
            5,
            &gate,
        )
        .unwrap();
    assert_eq!(padded.candidates[0].text, "佳苗");

    let spaced = engine
        .convert(
            "あ い",
            "",
            "",
            &[],
            &lexical.lexicon,
            &tankanji,
            &lexicons,
            DecodeMode::Beam,
            5,
            &gate,
        )
        .unwrap();
    assert!(!spaced.candidates.is_empty());

    // 4. Cooperative cancellation aborts promptly both pre-entry and mid-flight on a 128-char reading.
    let cancel_flag = Arc::new(AtomicBool::new(true));
    let cancel_gate = InferenceGate::from_cancel(cancel_flag);
    let t_cancel = Instant::now();
    let aborted = engine.convert(
        "きょうはいいてんきなのでこうえんへさんぽにいきます",
        "",
        "",
        &[],
        &lexical.lexicon,
        &tankanji,
        &lexicons,
        DecodeMode::Beam,
        8,
        &cancel_gate,
    );
    assert_eq!(aborted.unwrap_err(), NeuralError::Cancelled);
    assert!(t_cancel.elapsed() < Duration::from_millis(5));

    let mid_flag = Arc::new(AtomicBool::new(false));
    let mid_trigger = Arc::clone(&mid_flag);
    let cancel_sent = Arc::new(std::sync::Mutex::new(None::<Instant>));
    let cancel_sent_bg = Arc::clone(&cancel_sent);
    let bg = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(5));
        *cancel_sent_bg.lock().unwrap() = Some(Instant::now());
        mid_trigger.store(true, std::sync::atomic::Ordering::Release);
    });
    let long_reading = "きょうはいいてんきなのでこうえんへさんぽにいってからともだちとかふぇでこーひーをのんでえいがをみてばんごはんをたべてかえりました";
    let mid_res = engine.convert(
        long_reading,
        "きのうはあめでしたが",
        "",
        &[],
        &lexical.lexicon,
        &tankanji,
        &lexicons,
        DecodeMode::Beam,
        8,
        &InferenceGate::from_cancel(mid_flag),
    );
    let abort_done = Instant::now();
    bg.join().unwrap();
    assert_eq!(mid_res.unwrap_err(), NeuralError::Cancelled);
    let sent_at = cancel_sent.lock().unwrap().expect("cancel fired");
    let abort_latency = abort_done.saturating_duration_since(sent_at);
    eprintln!(
        "SLICE1_MID_CANCEL_MS: {:.2}ms",
        abort_latency.as_secs_f64() * 1000.0
    );
    assert!(
        abort_latency < Duration::from_millis(25),
        "mid-flight cancellation took too long: {abort_latency:?}"
    );

    // 5. Optional AJIMEE v1 parity benchmark (`TankanjiIndex` vs historical `single_kanji.tsv`).
    if let Some(ajimee_path) = std::env::var_os("KAERU_AJIMEE_V1").map(PathBuf::from) {
        let raw = std::fs::read_to_string(&ajimee_path).unwrap();
        let mut total = 0usize;
        let mut exact_hits = 0usize;
        let mut latencies_ms = Vec::new();
        let mut fast_lat_ms = Vec::new();
        let mut fast_hits = 0usize;
        for line in raw.lines().filter(|l| !l.trim().is_empty()) {
            let (reading, left, golds): (String, String, Vec<String>) =
                serde_json::from_str(line).unwrap();
            let t_fast = Instant::now();
            let out_fast = engine
                .convert(
                    &reading,
                    &left,
                    "",
                    &[],
                    &lexical.lexicon,
                    &tankanji,
                    &lexicons,
                    DecodeMode::Fast,
                    8,
                    &gate,
                )
                .unwrap();
            fast_lat_ms.push(t_fast.elapsed().as_secs_f64() * 1000.0);
            if out_fast
                .candidates
                .first()
                .is_some_and(|c| golds.iter().any(|g| g == &c.text))
            {
                fast_hits += 1;
            }
            let t0 = Instant::now();
            let out = engine
                .convert(
                    &reading,
                    &left,
                    "",
                    &[],
                    &lexical.lexicon,
                    &tankanji,
                    &lexicons,
                    DecodeMode::Beam,
                    8,
                    &gate,
                )
                .unwrap();
            latencies_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            total += 1;
            if out
                .candidates
                .first()
                .is_some_and(|c| golds.iter().any(|g| g == &c.text))
            {
                exact_hits += 1;
            }
        }
        latencies_ms.sort_by(|a, b| a.total_cmp(b));
        fast_lat_ms.sort_by(|a, b| a.total_cmp(b));
        let p50 = latencies_ms[latencies_ms.len() / 2];
        let fast_p50 = fast_lat_ms[fast_lat_ms.len() / 2];
        let pct = 100.0 * exact_hits as f64 / total.max(1) as f64;
        let fast_pct = 100.0 * fast_hits as f64 / total.max(1) as f64;
        eprintln!(
            "SLICE1_AJIMEE_V1_PARITY: beam={exact_hits}/{total} ({pct:.2}%, p50={p50:.2}ms), fast={fast_hits}/{total} ({fast_pct:.2}%, p50={fast_p50:.2}ms), open={open_ms:.1}ms"
        );
        assert!(
            pct >= 85.0,
            "TankanjiIndex AJIMEE v1 parity regressed: {exact_hits}/{total} ({pct:.2}%)"
        );
    }

    // 6. Live cpu_threads switching while Loaded, then 60s idle unload drops weights & worker
    // pool while preserving shared Arc<LexicalPredictor> & reloads with persisted cpu_threads.
    resident.set_cpu_threads(4);
    assert_eq!(resident.active_cpu_threads(), Some(4));
    resident.set_cpu_threads(1);
    assert_eq!(resident.active_cpu_threads(), Some(1));
    resident.set_cpu_threads(2);
    assert_eq!(resident.active_cpu_threads(), Some(2));

    resident.unload();
    assert_eq!(resident.state(), ResidentState::Dormant);
    assert_eq!(resident.active_cpu_threads(), None);
    assert!(Arc::ptr_eq(resident.lexical(), &lexical));

    let t_reload = Instant::now();
    let _ = resident.get().expect("reload after idle unload");
    assert_eq!(resident.active_cpu_threads(), Some(2));
    let reload_ms = t_reload.elapsed().as_secs_f64() * 1000.0;
    eprintln!("SLICE1_RELOAD_MS: open={open_ms:.1}ms, reload={reload_ms:.1}ms");

    // 7. Live disable unloads immediately and stays Disabled.
    resident.set_disabled(true);
    assert_eq!(resident.state(), ResidentState::Disabled);
    assert!(resident.get().is_err());
}
