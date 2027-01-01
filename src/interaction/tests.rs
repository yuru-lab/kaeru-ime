use super::*;
use crate::Candidate;
use std::time::{Duration, Instant};

    #[test]
    fn typo_overlap_does_not_replace_the_exact_reading_baseline() {
        struct KeepBaseline;
        impl crate::model::Reranker for KeepBaseline {
            fn name(&self) -> &'static str {
                "onnx_cross_encoder_plan_v2"
            }
            fn rank(
                &mut self,
                _: &Request,
                c: &[Candidate],
                _: Duration,
            ) -> Result<Vec<usize>, String> {
                Ok((0..c.len()).collect())
            }
            fn rank_with_metadata(
                &mut self,
                _: &Request,
                c: &[Candidate],
                m: &[CandidateMetadata],
                _: Duration,
                _: &crate::model::CancellationToken,
            ) -> Result<Vec<usize>, String> {
                let base = m
                    .iter()
                    .position(|x| x.edit_kind == EditKind::Exact)
                    .unwrap();
                Ok(std::iter::once(base)
                    .chain((0..c.len()).filter(|&i| i != base))
                    .collect())
            }
        }
        let mut dictionary = crate::dictionary::Dictionary::demo();
        dictionary.add("かいき", "原", "sample_dictionary");
        dictionary.add("かいき", "会議", "sample_dictionary");
        dictionary.add("あ", "甲", "sample_dictionary");
        let mut session = Session::new(
            Engine::new(
                dictionary,
                Some(Box::new(KeepBaseline)),
                Duration::from_secs(2),
            )
        );
        let initial = session
            .submit(Request {
                reading: "かいきにあ".into(),
                context: String::new(),
                kind: InputKind::Normal,
                private: false,
            })
            .unwrap();
        let revision = initial["revision"].as_u64().unwrap();
        let started = Instant::now();
        loop {
            let snapshot = session.poll(revision).unwrap();
            if snapshot["phase"] == "reranked" {
                assert_eq!(snapshot["candidates"][0]["text"], "原に甲");
                break;
            }
            assert!(started.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn generated_surface_keeps_full_pool_projection_aligned() {
        let engine = Engine::new(
            crate::dictionary::Dictionary::demo(),
            None,
            Duration::from_millis(30),
        );
        let mut session = Session::new(engine);
        let initial = session
            .submit(Request {
                reading: "はし".into(),
                context: String::new(),
                kind: InputKind::Normal,
                private: false,
            })
            .unwrap();
        let revision = initial["revision"].as_u64().unwrap();
        let active = session.active.as_mut().unwrap();
        let template = active.candidates[0].clone();
        active.candidates = (0..64)
            .map(|i| {
                let mut choice = template.clone();
                choice.text = format!("候補{i}");
                choice.segment_texts[0] = choice.text.clone();
                choice
            })
            .collect();
        let mut candidates = vec![Candidate {
            text: "検証済み候補".into(),
            source: "zenz_verified_draft".into(),
        }];
        candidates.extend(active.candidates.iter().take(63).map(|c| Candidate {
            text: c.text.clone(),
            source: "mozc".into(),
        }));
        let mut snapshot = session.engine.poll(revision).unwrap();
        snapshot.candidates = candidates;
        snapshot.phase = "reranked".into();
        let projected = session.project(snapshot);
        for field in [
            "candidates",
            "candidate_segments",
            "candidate_segment_texts",
            "candidate_span_overrides",
        ] {
            assert_eq!(projected[field].as_array().unwrap().len(), 64, "{field}");
        }
        assert_eq!(
            projected["candidate_segments"][0][0]["selected_text"],
            "検証済み候補"
        );
    }

    #[test]
    fn generated_surface_is_projected_and_committed_as_a_whole_reading() {
        struct VerifiedFixture;
        impl crate::model::Reranker for VerifiedFixture {
            fn name(&self) -> &'static str {
                "resident_zenz_onnx_hybrid"
            }
            fn rank(
                &mut self,
                _: &Request,
                c: &[Candidate],
                _: Duration,
            ) -> Result<Vec<usize>, String> {
                Ok((0..c.len()).collect())
            }
            fn rerank_with_metadata(
                &mut self,
                _: &Request,
                c: &[Candidate],
                _: &[CandidateMetadata],
                _: Duration,
                _: &crate::model::CancellationToken,
            ) -> Result<Vec<Candidate>, String> {
                let mut result = vec![Candidate {
                    text: "検証済み候補".into(),
                    source: "zenz_verified_draft".into(),
                }];
                result.extend_from_slice(c);
                Ok(result)
            }
        }
        let engine = Engine::new(
            crate::dictionary::Dictionary::demo(),
            Some(Box::new(VerifiedFixture)),
            Duration::from_secs(2),
        );
        let mut session = Session::new(engine);
        let first = session
            .submit(Request {
                reading: "きょうははれ".into(),
                context: String::new(),
                kind: InputKind::Normal,
                private: false,
            })
            .unwrap();
        let rev = first["revision"].as_u64().unwrap();
        let started = Instant::now();
        loop {
            let snapshot = session.poll(rev).unwrap();
            if snapshot["phase"] == "reranked" {
                assert_eq!(
                    snapshot["candidate_segments"][0][0]["reading"],
                    "きょうははれ"
                );
                assert_eq!(
                    snapshot["candidate_segments"][0][0]["selected_text"],
                    "検証済み候補"
                );
                break;
            }
            assert!(started.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            session.commit(rev, "検証済み候補").unwrap()["text"],
            "検証済み候補"
        );
    }


    #[test]
    fn cancel_invalidates_commit_and_poll() {
        let engine = Engine::new(
            crate::dictionary::Dictionary::demo(),
            None,
            Duration::from_millis(30),
        );
        let mut session = Session::new(engine);
        let response = session
            .submit(Request {
                reading: "はし".into(),
                context: String::new(),
                kind: InputKind::Normal,
                private: false,
            })
            .unwrap();
        let revision = response["revision"].as_u64().unwrap();
        session.cancel();
        assert!(session.poll(revision).is_err());
        assert!(session.commit(revision, "橋").is_err());
    }

    fn two_segment_session() -> (Session, Value) {
        let engine = Engine::new(
            crate::dictionary::Dictionary::demo(),
            None,
            Duration::from_millis(30),
        );
        let mut session = Session::new(engine);
        // "きしゃのきしゃ" -> ["きしゃの", "きしゃ"]
        let initial = session
            .submit(Request {
                reading: "きしゃのきしゃ".into(),
                context: String::new(),
                kind: InputKind::Normal,
                private: false,
            })
            .unwrap();
        (session, initial)
    }

    #[test]
    fn segment_selection_preserves_duplicate_positions_and_rejects_invalid_edits() {
        let (mut session, initial) = two_segment_session();
        let revision = initial["revision"].as_u64().unwrap();
        let segment = &mut session.active.as_mut().unwrap().segments[1];
        let index = segment.candidates.len();
        segment.candidates.push(SegmentCandidate {
            text: segment.candidates[1].text.clone(),
            source: "external_ime".into(),
            cost: None,
        });
        segment.total_candidates += 1;
        let candidates = json!(segment.candidates);
        let edit = session
            .select_segment(revision, 1, Some(index), None)
            .unwrap();
        let current = edit["revision"].as_u64().unwrap();
        assert_eq!(edit["selected_index"], index);
        assert_eq!(edit["segments"][1]["selected_text"], "汽車");
        assert_eq!(edit["segments"][1]["candidates"], candidates);
        assert_eq!(edit["segments"][1]["total_candidates"], index + 1);
        assert_eq!(
            session.select_segment(current, 1, Some(index + 1), None),
            Err("invalid candidate index".into())
        );
        assert_eq!(
            session.select_segment(revision, 1, Some(0), None),
            Err("stale revision".into())
        );
        let moved = session
            .select_segment(current, 0, None, Some(index + 1))
            .unwrap();
        assert_eq!(moved["segments"][1], edit["segments"][1]);
        assert_eq!(moved["candidates"][0]["text"], "記者の汽車");
    }

    #[test]
    fn reranking_and_focus_keep_the_index_for_an_unlisted_sentence_spelling() {
        let (mut session, initial) = two_segment_session();
        let revision = initial["revision"].as_u64().unwrap();
        let mut snapshot = session.engine.poll(revision).unwrap();
        snapshot.phase = "reranked".into();
        snapshot.candidates.swap(0, 3);
        let ranked = session.project(snapshot.clone());
        assert_eq!(ranked["segments"][0]["selected_index"], 2);
        assert_eq!(ranked["segments"][0]["selected_text"], "貴社の");

        let literal = snapshot
            .candidates
            .iter()
            .position(|c| c.text == "キシャノキシャ")
            .unwrap();
        let active = session.active.as_ref().unwrap();
        let expanded = choice_segment_states(&active.segments, &active.candidates[literal]);
        assert_eq!(expanded[0].selected_index, 0);
        assert_eq!(expanded[0].candidates[0].source, "external_ime");
        assert_eq!(expanded[0].candidates[0].text, "キシャノキシャ");
        assert_eq!(
            expanded[0].total_candidates,
            active.segments[0].total_candidates + 1
        );

        let mut expected = ranked["segments"][0].clone();
        expected["selected_text"] = json!("キシャノキシャ");
        snapshot.candidates.swap(0, literal);
        assert_eq!(session.project(snapshot.clone())["segments"][0], expected);
        snapshot.candidates.swap(0, literal);
        session.project(snapshot);
        let edited = session
            .select_segment(revision, 1, None, Some(literal))
            .unwrap();
        assert_eq!(edited["segments"][0], expected);
    }

    #[test]
    fn multi_segment_free_combination_and_boundary_resize() {
        let (mut session, initial) = two_segment_session();
        let rev1 = initial["revision"].as_u64().unwrap();
        assert_eq!(initial["segments"].as_array().unwrap().len(), 2);
        assert_eq!(initial["segments"][0]["reading"], "きしゃの");
        assert_eq!(initial["segments"][1]["reading"], "きしゃ");

        // Sentence index 2 is "記者の汽車", sentence index 3 is "貴社の記者".
        assert_eq!(initial["candidates"][2]["text"], "記者の汽車");
        assert_eq!(initial["candidates"][3]["text"], "貴社の記者");

        // Verify selecting sentence index 2 ("記者の汽車") preserves both segments ("記者の" + "汽車")
        let (mut session_check, init_check) = two_segment_session();
        let step_check = session_check
            .select_segment(init_check["revision"].as_u64().unwrap(), 1, None, Some(2))
            .unwrap();
        assert_eq!(step_check["segments"][0]["selected_text"], "記者の");
        assert_eq!(step_check["segments"][1]["selected_index"], 0);
        assert_eq!(step_check["segments"][1]["selected_text"], "汽車");
        assert_eq!(step_check["segments"][1]["candidates"][0]["text"], "汽車");
        assert_eq!(step_check["segments"][1]["candidates"][1]["text"], "記者");
        assert_eq!(step_check["candidates"][0]["text"], "記者の汽車");

        // Select sentence index 3 ("貴社の記者") and switch focus to segment 1
        let step2 = session.select_segment(rev1, 1, None, Some(3)).unwrap();
        let rev2 = step2["revision"].as_u64().unwrap();
        assert_eq!(step2["focused_segment"], 1);
        assert_eq!(step2["segments"][0]["selected_text"], "貴社の");
        assert_eq!(step2["segments"][1]["selected_text"], "記者");
        // Select "帰社" (index 3) for segment 1
        let step3 = session.select_segment(rev2, 1, Some(3), None).unwrap();
        let rev3 = step3["revision"].as_u64().unwrap();
        assert_eq!(step3["segments"][1]["selected_text"], "帰社");
        assert_eq!(step3["candidates"][3]["text"], "貴社の帰社");
        session.engine.set_learning(true);
        let committed = session.commit(rev3, "貴社の帰社").unwrap();
        assert_eq!(committed["text"], "貴社の帰社");
        let learned = session.engine.learning_entries_snapshot();
        assert_eq!(learned.len(), 1, "{learned:?}");
        assert_eq!(
            (learned[0].0.as_str(), learned[0].1.as_str()),
            ("きしゃ", "帰社")
        );

        // Now test segment boundary resizing on "きょうははれ" -> ["きょうは", "はれ"]
        let conv = session
            .submit(Request {
                reading: "きょうははれ".into(),
                context: String::new(),
                kind: InputKind::Normal,
                private: false,
            })
            .unwrap();
        let r_conv = conv["revision"].as_u64().unwrap();
        assert_eq!(conv["segments"][0]["reading"], "きょうは");
        // Shrink segment 0 by 1 char: "きょう" + "ははれ"
        let shrunk = session.resize_segment(r_conv, 0, -1).unwrap();
        let r_shrunk = shrunk["revision"].as_u64().unwrap();
        assert_eq!(shrunk["segments"][0]["reading"], "きょう");
        assert_eq!(shrunk["segments"][0]["selected_text"], "今日");
        // Grow segment 0 by 1 char back to "きょうは" + "はれ"
        let grown = session.resize_segment(r_shrunk, 0, 1).unwrap();
        assert_eq!(grown["segments"][0]["reading"], "きょうは");
        assert_eq!(grown["segments"][1]["reading"], "はれ");
    }
    #[test]
    fn sentence_and_contextual_particle_collocation_patterns() {
        let engine = Engine::new(
            crate::dictionary::Dictionary::demo(),
            None,
            Duration::from_millis(30),
        );
        let mut session = Session::new(engine);

        // 1. Leading particle "に" after committed context "今日" + collocation "観点を" + "当てると"
        let r1 = session
            .submit(Request {
                reading: "にかんてんをあてると".into(),
                context: "今日".into(),
                kind: InputKind::Normal,
                private: false,
            })
            .unwrap();
        assert_eq!(r1["candidates"][0]["text"], "に観点を当てると");

        // 2. Intra-sentence collocation "しょうてんをあてると" -> "焦点を当てると"
        let r2 = session
            .submit(Request {
                reading: "しょうてんをあてると".into(),
                context: String::new(),
                kind: InputKind::Normal,
                private: false,
            })
            .unwrap();
        assert_eq!(r2["candidates"][0]["text"], "焦点を当てると");

        // 3. Cross-context collocation "原因" + "をきゅうめいする" -> "を究明する"
        let r3 = session
            .submit(Request {
                reading: "をきゅうめいする".into(),
                context: "原因".into(),
                kind: InputKind::Normal,
                private: false,
            })
            .unwrap();
        assert_eq!(r3["candidates"][0]["text"], "を究明する");
    }
    #[test]
    fn typo_and_mistyping_correction_pipeline() {
        let engine = Engine::new(
            crate::dictionary::Dictionary::demo(),
            None,
            Duration::from_millis(30),
        );
        let mut session = Session::new(engine);

        for (reading, context, expected) in [
            ("かんてんおあてると", "", "観点を当てると"),
            ("にかんてんおあてると", "今日", "に観点を当てると"),
            ("きようはいいてんき", "", "今日はいい天気"),
            ("きょうわいいてんき", "", "今日はいい天気"),
            ("きようわはれ", "", "今日は晴れ"),
            ("おねがいしまし", "", "お願いします"),
            ("ありがとうございまし", "", "ありがとうございます"),
            ("ありかとうございます", "", "ありがとうございます"),
            ("こんにちわ", "", "こんにちは"),
            ("すいません", "", "すみません"),
            ("げにんをきゅうめいする", "", "原因を究明する"),
            ("げにんおきゅうめいする", "", "原因を究明する"),
            ("かいきにさんかする", "", "会議に参加する"),
            ("どこえいく", "", "どこへ行く"),
            ("ふにき", "", "雰囲気"),
        ] {
            let res = session
                .submit(Request {
                    reading: reading.into(),
                    context: context.into(),
                    kind: InputKind::Normal,
                    private: false,
                })
                .unwrap();
            assert_eq!(
                res["candidates"][0]["text"], expected,
                "failed typo correction for reading={reading}"
            );
        }
    }

#[test]
fn selected_segment_repair_is_not_an_exact_learning_pair() {
    let mut session = Session::new(Engine::new(
        crate::dictionary::Dictionary::demo(),
        None,
        Duration::from_millis(30),
    ));
    session.engine.set_learning(true);
    let first = session
        .submit(Request {
            reading: "きしゃのきしゃ".into(),
            context: String::new(),
            kind: InputKind::Normal,
            private: false,
        })
        .unwrap();
    let edit = session.resize_segment(first["revision"].as_u64().unwrap(), 0, -1).unwrap();
    let segment = &mut session.active.as_mut().unwrap().segments[0];
    let index = segment.candidates.len();
    segment.candidates.push(SegmentCandidate {
        text: "帰社先".into(),
        source: "kaeru_neural_typo".into(),
        cost: None,
    });
    let result = session
        .select_segment(edit["revision"].as_u64().unwrap(), 0, Some(index), None)
        .unwrap();
    assert!(session.is_repaired_segment(0, "帰社先"));
    assert!(!session.is_repaired_segment(1, "帰社先"));
    let text = session.active.as_ref().unwrap().candidates.iter()
        .find(|c| c.text.starts_with("帰社先")).unwrap().text.clone();
    assert!(session.is_repair(&text));
    session.last_word = Some(("せんじつ".into(), "先日".into()));
    session.commit(result["revision"].as_u64().unwrap(), &text).unwrap();
    assert_eq!(session.engine.learning_len(), 0);
    assert!(session.engine.learning_bigrams_snapshot().is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn prepared_space_does_not_wait_for_completion_model() {
    use kaeru_engine::{
        ConversionEngine, KanjiReadingsTable, NeuralAssets, NeuralEngine, NeuralLexicons,
        PersonalIndex, VocabTrie,
    };
    let (Some(model_dir), Some(lex)) = (
        std::env::var_os("KAERU_NEURAL_MODEL_DIR").map(std::path::PathBuf::from),
        std::env::var_os("KAERU_NEURAL_LEXICON_DIR").map(std::path::PathBuf::from),
    ) else {
        eprintln!(
            "skipped prepared conversion test: set KAERU_NEURAL_MODEL_DIR and KAERU_NEURAL_LEXICON_DIR"
        );
        return;
    };
    let assets = NeuralAssets::from_dir(&model_dir);
    let neural = NeuralEngine::open(&assets).unwrap();
    let lexicons = Arc::new(NeuralLexicons::open(&lex, Some(&model_dir)).unwrap());
    let engine = ConversionEngine::new(
        neural,
        assets,
        lexicons,
        KanjiReadingsTable::open(&lex.join("kanji_readings.klex")).unwrap(),
        VocabTrie::open(&lex.join("vocab_trie.klex")).unwrap(),
        PersonalIndex::new(100),
        Default::default(),
    );
    let session = Session::new(Engine::new(
        crate::dictionary::Dictionary::demo(),
        None,
        Duration::from_secs(1),
    ))
    .with_v2_engine(engine);
    let (full, rx) = std::sync::mpsc::channel();
    session.conversion_task(
        "きょうはいいてんき".into(),
        "kyouhaiitenki".into(),
        String::new(),
        Arc::default(),
        Default::default(),
    )(
        Instant::now()
            + Duration::from_secs(if cfg!(debug_assertions) { 30 } else { 3 }),
        Arc::default(),
        Delivery {
            repairs: &mut Vec::new(),
            full,
            demanded: Arc::new(AtomicBool::new(true)),
        },
    );
    let mut ready = rx
        .recv()
        .expect("expected a complete conversion before prediction");
    let mut dynamic = ready.conversion.result.candidates[0].clone();
    dynamic.source = "delegate_epoch".into();
    ready
        .conversion
        .segments
        .push(("いま".into(), "今".into(), vec![dynamic]));
    assert!(
        !ready.conversion.reusable(),
        "time-dependent segment was cached"
    );
    ready.conversion.segments.pop();
    let request = ready.request.clone();
    let model = session.v2.as_ref().unwrap();
    std::thread::scope(|scope| {
        let guard = model.lock();
        let (tx, rx) = std::sync::mpsc::channel();
        scope.spawn(move || {
            let _ = tx.send(model.convert(&request, &[], Some(ready)).unwrap());
        });
        let result = rx.recv_timeout(Duration::from_secs(1));
        drop(guard);
        assert_eq!(
            result
                .expect("prepared Space waited for the prediction lock")
                .result
                .candidates[0]
                .text,
            "今日はいい天気",
        );
    });
}

#[test]
fn style_matches_original_text_once_and_preserves_preferred_spelling() {
    let rules = [
        ("サーバ", "サーバー"),
        ("猫", "ねこ"),
        ("ねこ", "ネコ"),
        ("猫舌", "ねこじた"),
    ]
    .map(|(from, to)| crate::config::StyleRule {
        from: from.into(),
        to: to.into(),
        note: None,
    });
    assert_eq!(
        style("サーバーとサーバ、猫と猫舌", &rules),
        "サーバーとサーバー、ねことねこじた"
    );
}

#[test]
fn registration_owns_duplicate_spelling_only_until_reload() {
    let mut dict = crate::dictionary::Dictionary::demo();
    dict.add("ハシ", "箸", "user_dictionary");
    assert_eq!(dict.lookup("はし")[0].text, "箸");
    assert_eq!(dict.lookup("はし")[0].source, "user_dictionary");
    dict.replace_user_entries(&[]);
    assert_eq!(dict.lookup("はし")[0].text, "橋");
    assert_eq!(dict.lookup("はし")[1].text, "箸");
}

#[test]
fn registration_beats_learning_and_style_across_conversion_and_prediction() {
    let mut session = Session::new(Engine::new(
        crate::dictionary::Dictionary::demo(),
        None,
        Duration::from_millis(30),
    ));
    let path = std::env::temp_dir().join(format!("kaeru-dictionary-{}.tsv", std::process::id()));
    std::fs::write(&path, "はし\t波志\nはしもと\t橋本\n").unwrap();
    let mut cfg = crate::config::UserConfig {
        private_enabled: false,
        user_dictionary: vec![crate::config::UserDictEntry {
            group: "食器".into(),
            reading: "ハシ".into(),
            surface: "箸".into(),
        }],
        extra_dictionaries: vec![path.to_string_lossy().into_owned()],
        style_rules: ["箸", "橋", "波志"]
            .map(|from| crate::config::StyleRule {
                from: from.into(),
                to: "はし表記".into(),
                note: None,
            })
            .to_vec(),
        ..Default::default()
    };
    session.apply_user_config(&cfg);
    std::fs::remove_file(path).unwrap();
    let mut req = Request {
        reading: "はし".into(),
        context: String::new(),
        private: false,
        kind: InputKind::Normal,
    };
    session.record_word(&req.reading, "はし表記");
    for prefix in [false, true] {
        let snap = session.submit_unified(req.clone(), prefix, false).unwrap();
        assert_eq!(snap["candidates"][0]["text"], "箸");
        assert_eq!(snap["candidates"][1]["text"], "波志");
    }
    let (words, _) = session.predict("はし", "", false, 8);
    assert_eq!(&words[..3], &["箸", "波志", "橋本"]);
    assert_eq!(
        session.prediction_reading("ハシ", "橋本").as_deref(),
        Some("はしもと")
    );
    req.private = true;
    let snap = session.submit_unified(req.clone(), true, false).unwrap();
    assert_eq!(snap["candidates"][0]["text"], "橋", "Private must not apply personal style rules");
    assert!(snap["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .all(|c| c["text"] != "波志"));
    assert!(session.predict("はし", "", true, 8).0.is_empty());
    req.private = false;
    cfg.user_dictionary.clear();
    cfg.extra_dictionaries.clear();
    cfg.style_rules.clear();
    session.apply_user_config(&cfg);
    assert_eq!(session.submit(req).unwrap()["candidates"][0]["text"], "橋");
    assert!(session.prediction_reading("はし", "橋本").is_none());
}

#[test]
fn private_segments_ignore_registrations_and_ambiguous_prefixes_do_not_teach() {
    let mut dict = crate::dictionary::Dictionary::demo();
    dict.add("あああ", "私用", "user_dictionary");
    dict.add("ああい", "私用", "user_dictionary");
    assert_eq!(dict.lookup("あああはし")[0].text, "私用橋");
    assert!(!dict
        .lookup_for("あああはし", true)
        .iter()
        .any(|c| c.text.contains("私用")));
    let session = Session::new(Engine::new(dict, None, Duration::from_millis(30)));
    assert!(session.prediction_reading("ああ", "私用").is_none());
    assert_eq!(
        session.prediction_reading("あああ", "私用").as_deref(),
        Some("あああ")
    );
    assert!(session.prediction_reading("はし", "橋の上").is_none());
}

#[test]
fn whole_span_override_never_creates_a_sentence_or_a_link_even_on_replay() {
    let mut session = Session::new(Engine::new(
        crate::dictionary::Dictionary::demo(),
        None,
        Duration::from_millis(30),
    ));
    session.engine.set_learning(true);
    session.record_word("まえ", "前");
    let reading = "きしゃのきしゃ";
    let snap = session
        .submit(Request {
            reading: reading.into(),
            context: String::new(),
            kind: InputKind::Normal,
            private: false,
        })
        .unwrap();
    let revision = snap["revision"].as_u64().unwrap();
    let active = session.active.as_mut().unwrap();
    assert_eq!(active.segments.len(), 2);
    let choice = &mut active.candidates[1];
    let text = choice.text.clone();
    choice.segment_texts = vec![text.clone(), String::new()];
    choice.span_overrides = vec![SpanOverride {
        start_segment: 0,
        end_segment: 2,
        reading: reading.into(),
        text: text.clone(),
    }];
    let merged = choice_segment_states(&active.segments, choice);
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].reading, reading);
    assert_eq!(merged[0].selected_index, 0);
    assert_eq!(merged[0].selected_text, text);
    assert_eq!(merged[0].candidates.len(), 1);
    assert_eq!(
        merged[0].total_candidates,
        active.segments[0].total_candidates
    );
    for _ in 0..2 {
        session.commit(revision, &text).unwrap();
    }
    assert!(!session.can_commit(revision));
    assert!(session.commit(revision, "別の候補").is_err());
    let pairs = session.engine.learning_entries_snapshot();
    assert_eq!(pairs.len(), 1);
    assert_eq!(pairs[0].1, "前");
    assert!(pairs.iter().all(|(r, _, n, _)| r != reading && *n == 1), "{pairs:?}");
    assert!(session.engine.learning_bigrams_snapshot().is_empty());
}

#[test]
fn demo_correction_never_enters_exact_learning_or_prefix_learning() {
    let mut session = Session::new(Engine::new(
        crate::dictionary::Dictionary::demo(),
        None,
        Duration::from_millis(30),
    ));
    session.engine.set_learning(true);
    let snapshot = session
        .submit(Request {
            reading: "ふにき".into(),
            context: String::new(),
            kind: InputKind::Normal,
            private: false,
        })
        .unwrap();
    let text = snapshot["candidates"][0]["text"].as_str().unwrap();
    assert_eq!(text, "雰囲気");
    assert!(session.prediction_reading("ふにき", text).is_none());
    session
        .commit(snapshot["revision"].as_u64().unwrap(), text)
        .unwrap();
    assert!(session.engine.learning_entries_snapshot().is_empty());
    assert!(session.is_repair(text));
}

#[test]
fn non_exact_lattice_candidates_keep_repair_status_when_projected() {
    for source in [
        "lexicon_lattice",
        "neural_lattice",
        "lexicon_lattice_timeout",
    ] {
        let candidate = kaeru_engine::CandidateItem {
            text: "雰囲気".into(),
            source: source.into(),
            score: 0.,
            edit_kind: kaeru_engine::EditKind::SingleNOmission,
            reading_verified: true,
        };
        assert!(is_repair_source(
            &project_neural_candidate(candidate.clone(), &[]).source
        ));
        let exact = kaeru_engine::CandidateItem {
            edit_kind: kaeru_engine::EditKind::Exact,
            ..candidate
        };
        assert_eq!(project_neural_candidate(exact, &[]).source, source);
    }
}

#[test]
fn only_the_original_reading_can_select_a_registration() {
    let mut dict = crate::dictionary::Dictionary::demo();
    dict.import_text("こうえん\t登録例\t名詞\n").unwrap();
    let mut session = Session::new(Engine::new(dict, None, Duration::from_millis(30)));
    for (reading, private, expected) in [
        ("こうえん", false, "登録例"),
        ("こえうん", false, "公園"),
        ("こうえん", true, "公園"),
        ("こえうん", true, "公園"),
    ] {
        let result = session.submit(Request {
            reading: reading.into(), context: String::new(), kind: InputKind::Normal, private,
        }).unwrap();
        let words = result["candidates"].as_array().unwrap();
        assert_eq!(words[0]["text"], expected, "{reading}, private={private}: {words:?}");
        if expected != "登録例" {
            assert!(words.iter().all(|w| w["text"] != "登録例"), "{words:?}");
        }
        session.cancel();
    }
}

#[test]
fn live_toggle_none_disables_resident_and_serves_lexical_fallback() {
    use kaeru_engine::{
        ConversionEngine, KanjiReadingsTable, NeuralAssets, NeuralEngine, NeuralLexicons,
        PersonalIndex, ResidentState, VocabTrie,
    };
    let (Some(model_dir), Some(lex)) = (
        std::env::var_os("KAERU_NEURAL_MODEL_DIR").map(std::path::PathBuf::from),
        std::env::var_os("KAERU_NEURAL_LEXICON_DIR").map(std::path::PathBuf::from),
    ) else {
        eprintln!(
            "skipped live toggle test: set KAERU_NEURAL_MODEL_DIR and KAERU_NEURAL_LEXICON_DIR"
        );
        return;
    };
    let assets = NeuralAssets::from_dir(&model_dir);
    let neural = NeuralEngine::open(&assets).unwrap();
    let lexicons = Arc::new(NeuralLexicons::open(&lex, Some(&model_dir)).unwrap());
    let engine = ConversionEngine::new(
        neural,
        assets,
        lexicons,
        KanjiReadingsTable::open(&lex.join("kanji_readings.klex")).unwrap(),
        VocabTrie::open(&lex.join("vocab_trie.klex")).unwrap(),
        PersonalIndex::new(100),
        Default::default(),
    );
    let mut session = Session::new(Engine::new(
        crate::dictionary::Dictionary::demo(),
        None,
        Duration::from_secs(1),
    ))
    .with_v2_engine(engine);

    // 1. Live disable via active_model = "none" drops neural weights immediately.
    let mut cfg = crate::config::UserConfig {
        active_model: "none".into(),
        ..Default::default()
    };
    session.apply_user_config(&cfg);
    assert_eq!(
        session.v2.as_ref().unwrap().lock().state(),
        ResidentState::Disabled
    );

    // 2. Conversion still succeeds via SudachiDict lexical fallback (no error!).
    let snap = session
        .submit_inner_options(
            Request {
                reading: "かんじ".into(),
                context: String::new(),
                kind: InputKind::Normal,
                private: false,
            },
            "kanji",
            false,
            true,
            None,
        )
        .expect("Disabled ResidentEngine must serve lexical fallback");
    let cands = snap["candidates"].as_array().unwrap();
    assert!(!cands.is_empty(), "lexical fallback returned no candidates");
    assert!(
        cands.iter().any(|c| c["text"] == "漢字"),
        "lexical fallback missing 漢字: {cands:?}"
    );
    session.cancel();

    // 3. Re-enabling returns to Dormant and loads on next conversion.
    cfg.active_model = "kaeru_v2_20m".into();
    cfg.ai_rerank_enabled = true;
    session.apply_user_config(&cfg);
    assert_eq!(
        session.v2.as_ref().unwrap().lock().state(),
        ResidentState::Dormant
    );
    let snap2 = session
        .submit_inner_options(
            Request {
                reading: "かんじ".into(),
                context: String::new(),
                kind: InputKind::Normal,
                private: false,
            },
            "kanji",
            false,
            true,
            None,
        )
        .expect("re-enabled ResidentEngine must convert");
    assert_eq!(
        session.v2.as_ref().unwrap().lock().state(),
        ResidentState::Loaded
    );
    assert!(snap2["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["text"] == "漢字"));
    session.cancel();
}

#[test]
fn explicit_correction_ring_records_and_isolates_private() {
    use kaeru_engine::{
        decoder::ResidentEngine, KanjiReadingsTable, LexicalPredictor, PersonalIndex,
        TankanjiIndex, VocabTrie,
    };
    let Some(lex) = std::env::var_os("KAERU_NEURAL_LEXICON_DIR").map(std::path::PathBuf::from)
    else {
        eprintln!("skipped explicit correction test: set KAERU_NEURAL_LEXICON_DIR");
        return;
    };
    let kanji = KanjiReadingsTable::open(&lex.join("kanji_readings.klex")).unwrap();
    let vocab = VocabTrie::open(&lex.join("vocab_trie.klex")).unwrap();
    let tankanji = Arc::new(TankanjiIndex::from_kanji_table(&kanji));
    let lexical = Arc::new(
        LexicalPredictor::new(kanji, vocab, None).with_personal(PersonalIndex::new(100)),
    );
    let resident = ResidentEngine::new_disabled(None, None, tankanji, lexical, Default::default());
    let mut session = Session::new(Engine::new(
        crate::dictionary::Dictionary::demo(),
        None,
        Duration::from_secs(1),
    ))
    .with_v2_resident(resident);

    // When learning is disabled (e.g. Private mode), explicit corrections are not recorded.
    session.record_explicit_correction("いがい", "遺骸");
    assert!(session
        .v2
        .as_ref()
        .unwrap()
        .lexical
        .personal()
        .explicit_corrections(8)
        .is_empty());

    // When learning is enabled, explicit corrections are recorded into the bounded ring.
    session.engine.set_learning(true);
    session.record_explicit_correction("いがい", "遺骸");
    let snap_ring = session
        .v2
        .as_ref()
        .unwrap()
        .lexical
        .personal()
        .explicit_corrections(8);
    assert_eq!(snap_ring, vec![("いがい".to_string(), "遺骸".to_string())]);

    // Staged delivery confirmation (macOS/Windows): unconfirmed, rejected, or revoked
    // commits must NEVER leak explicit corrections into PersonalIndex.
    let revoked_reject = crate::learning::Revocation::default();
    session.stage_learning(revoked_reject);
    session.learn(
        &Request {
            reading: "かなえ".into(),
            context: String::new(),
            kind: InputKind::Normal,
            private: false,
        },
        "佳苗",
        &[],
    );
    session.record_explicit_correction("かなえ", "佳苗");
    assert!(
        !session
            .v2
            .as_ref()
            .unwrap()
            .lexical
            .personal()
            .explicit_corrections(8)
            .iter()
            .any(|(r, _)| r == "かなえ"),
        "staged explicit correction must not appear before finish_learning(true)"
    );
    session.finish_learning(false);
    assert!(
        !session
            .v2
            .as_ref()
            .unwrap()
            .lexical
            .personal()
            .explicit_corrections(8)
            .iter()
            .any(|(r, _)| r == "かなえ"),
        "rejected delivery must discard staged explicit correction"
    );

    // Revoked delivery also discards staged explicit correction even if applied=true.
    let revoked_flag = crate::learning::Revocation::default();
    session.stage_learning(Arc::clone(&revoked_flag));
    session.learn(
        &Request {
            reading: "かなえ".into(),
            context: String::new(),
            kind: InputKind::Normal,
            private: false,
        },
        "佳苗",
        &[],
    );
    session.record_explicit_correction("かなえ", "佳苗");
    revoked_flag.store(true, std::sync::atomic::Ordering::Release);
    session.finish_learning(true);
    assert!(
        !session
            .v2
            .as_ref()
            .unwrap()
            .lexical
            .personal()
            .explicit_corrections(8)
            .iter()
            .any(|(r, _)| r == "かなえ"),
        "revoked delivery must discard staged explicit correction"
    );

    // Confirmed non-revoked delivery records the staged explicit correction.
    let ok_flag = crate::learning::Revocation::default();
    session.stage_learning(ok_flag);
    session.learn(
        &Request {
            reading: "かなえ".into(),
            context: String::new(),
            kind: InputKind::Normal,
            private: false,
        },
        "佳苗",
        &[],
    );
    session.record_explicit_correction("かなえ", "佳苗");
    session.finish_learning(true);
    assert!(session
        .v2
        .as_ref()
        .unwrap()
        .lexical
        .personal()
        .explicit_corrections(8)
        .iter()
        .any(|(r, s)| r == "かなえ" && s == "佳苗"));

    // Disabled resident with None assets + None lexicons still serves lexical fallback cleanly.
    let res = session
        .submit_inner_options(
            Request {
                reading: "とうきょう".into(),
                context: String::new(),
                kind: InputKind::Normal,
                private: true,
            },
            "toukyou",
            false,
            true,
            None,
        )
        .expect("Disabled resident with no neural assets must still convert lexically");
    assert!(res["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["text"] == "東京"));
    session.cancel();
}
