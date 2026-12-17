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
        session.set_legacy_rules(false);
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
    #[test]
    fn multi_segment_free_combination_and_boundary_resize() {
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
        let rev1 = initial["revision"].as_u64().unwrap();
        assert_eq!(initial["segments"].as_array().unwrap().len(), 2);
        assert_eq!(initial["segments"][0]["reading"], "きしゃの");
        assert_eq!(initial["segments"][1]["reading"], "きしゃ");

        // Sentence index 2 is "記者の汽車", sentence index 3 is "貴社の記者".
        assert_eq!(initial["candidates"][2]["text"], "記者の汽車");
        assert_eq!(initial["candidates"][3]["text"], "貴社の記者");

        // Verify selecting sentence index 2 ("記者の汽車") preserves both segments ("記者の" + "汽車")
        let mut session_check = Session::new(Engine::new(
            crate::dictionary::Dictionary::demo(),
            None,
            Duration::from_millis(30),
        ));
        let init_check = session_check
            .submit(Request {
                reading: "きしゃのきしゃ".into(),
                context: String::new(),
                kind: InputKind::Normal,
                private: false,
            })
            .unwrap();
        let step_check = session_check
            .select_segment(init_check["revision"].as_u64().unwrap(), 1, None, Some(2))
            .unwrap();
        assert_eq!(step_check["segments"][0]["selected_text"], "記者の");
        assert_eq!(step_check["segments"][1]["selected_text"], "汽車");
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
        let committed = session.commit(rev3, "貴社の帰社").unwrap();
        assert_eq!(committed["text"], "貴社の帰社");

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
fn selected_segment_repair_is_not_an_exact_history_pair() {
    let mut session = Session::new(Engine::new(
        crate::dictionary::Dictionary::demo(),
        None,
        Duration::from_millis(30),
    ));
    session.engine.set_history(true);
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
    session.last_v2_commit_surface = Some("先日".into());
    session.commit(result["revision"].as_u64().unwrap(), &text).unwrap();
    assert_eq!(session.engine.history_len(), 0);
    assert!(session.engine.history_bigrams_snapshot().is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn prepared_space_does_not_wait_for_completion_model() {
    use kaeru_engine::{KanjiReadingsTable, LlamaConfig, LlamaRuntime, PersonalIndex, VocabTrie};
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let model = root.join("models/kaeru-large-Q5_K_M.gguf");
    let lib = root.join(".experiments/llama-build-v2/bin/libllama.so");
    let lex = root.join(".experiments/v2-assets/lexicon");
    if !model.is_file() || !lib.is_file() || !lex.is_dir() {
        eprintln!(
            "skipped prepared conversion test: install Kaeru Large, libllama and the lexicon"
        );
        return;
    }
    let engine = NeuralEngine::new(
        LlamaRuntime::load(
            &lib,
            &model,
            LlamaConfig {
                gpt2_pretokenizer_compat: true,
                ..Default::default()
            },
        )
        .unwrap(),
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
        Instant::now() + Duration::from_secs(3),
        Arc::default(),
        None,
        Delivery {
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
