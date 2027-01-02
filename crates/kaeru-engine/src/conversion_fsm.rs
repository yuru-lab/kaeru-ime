//! Explicit, non-recursive Finite State Machine (FSM) for Kaeru IME conversion execution.
//!
//! Orchestrates every conversion request through a deterministic, auditable sequence of
//! single-responsibility stages (`PipelineStage`) feeding a `CandidatePool`:
//!
//! ```text
//! ClassifyRoute
//!   ├── Empty                -> Done
//!   ├── StandaloneAscii      -> BuildStandaloneAscii -> ApplyPersonal -> FinalizePool -> Done
//!   ├── MixedAsciiJapanese   -> ComposeMixedSegments -> ApplyPersonal -> FinalizePool -> Done
//!   └── PureJapanese / RomajiConsonantRescue
//!         -> DecodeJapanese
//!         -> RescoreContext (exact beams only)
//!         -> ResolveAnchor (rewrites and dictionary when no beam completed)
//!         -> [EvaluateTypo -> [VerifyCorrection] -> [ExpandReadings]]
//!         -> EnrichCandidates (Acronym / Homophones / Kanji Tiers / Literals)
//!         -> ApplyPersonal (private == false only)
//!         -> FinalizePool (dedup + 2-slot literal reservation + trace)
//!         -> Done
//! ```
//!
//! Set `KAERU_TRACE=1` in the environment to print compact 1-line transition traces to stderr.
use crate::candidate_pool::{CandidateLayer, CandidatePool, NUM_CANDIDATE_LAYERS};
use crate::decoder::{CandidateItem, ConversionEngine, ConvertRequest, ConvertResult};
use crate::lexicon::{is_latin_acronym, LexiconProvider};
use crate::romaji::tokenize_romaji;
use crate::segmenter::is_noun_particle;
use crate::route_fsm::{ConversionRoute, ConversionRouteFsm, MixedSegment};
use crate::typo::{normalize_hiragana, to_katakana, EditKind};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use std::time::Instant;

/// Ordered stages of `ConversionPipelineFsm`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PipelineStage {
    ClassifyRoute,
    BuildStandaloneAscii,
    ComposeMixedSegments,
    DecodeJapanese,
    RescoreContext,
    ResolveAnchor,
    EvaluateTypo,
    VerifyCorrection,
    ExpandReadings,
    EnrichCandidates,
    ApplyPersonal,
    FinalizePool,
    Done,
}

/// Ultra-lightweight diagnostic trace recording exact FSM execution for tests & `KAERU_TRACE=1`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ConversionTrace {
    pub route: &'static str,
    pub stages: Vec<PipelineStage>,
    pub layer_counts: [usize; NUM_CANDIDATE_LAYERS],
}

impl ConversionTrace {
    pub fn format_one_line(&self, top1: &str, total_cands: usize, elapsed_us: u64) -> String {
        let stage_names: Vec<String> = self.stages.iter().map(|s| format!("{s:?}")).collect();
        format!(
            "[kaeru-fsm] route={} stages={} layers={:?} top1={:?} ({} cands, {:.2}ms)",
            self.route,
            stage_names.join("->"),
            self.layer_counts,
            top1,
            total_cands,
            (elapsed_us as f64) / 1000.0
        )
    }
}

fn trace_stderr_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var("KAERU_TRACE")
            .ok()
            .is_some_and(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false"))
    })
}

/// Internal FSM state carrier transitioning linearly from `ClassifyRoute` to `Done`.
struct PipelineContext {
    route: ConversionRoute,
    norm: String,
    verified_raw_ascii: Option<String>,
    rescued_raw_fallback: Option<String>,
    personal_fallback_key: Option<String>,
    effective_req: ConvertRequest,
    exact_beams: Vec<CandidateItem>,
    variants: Vec<(String, EditKind, f32)>,
    verified_correction_ran: bool,
    is_chunked: bool,
    pool: CandidatePool,
    stages: Vec<PipelineStage>,
}

/// Stateless driver executing the deterministic conversion FSM.
pub struct ConversionPipelineFsm;

impl ConversionPipelineFsm {
    /// Executes the full non-recursive conversion state machine for `req`.
    pub fn run(
        engine: &mut ConversionEngine,
        req: &ConvertRequest,
    ) -> Result<ConvertResult, String> {
        let automatic = engine.is_automatic();
        crate::release_metrics::measure(automatic, req.budget_ms, || {
            Self::run_pipeline(engine, req)
        })
    }

    fn run_pipeline(
        engine: &mut ConversionEngine,
        req: &ConvertRequest,
    ) -> Result<ConvertResult, String> {
        let t0 = Instant::now();
        let mut ctx = PipelineContext {
            route: ConversionRoute::Empty,
            norm: String::new(),
            verified_raw_ascii: None,
            rescued_raw_fallback: None,
            personal_fallback_key: None,
            effective_req: req.clone(),
            exact_beams: Vec::new(),
            variants: Vec::new(),
            verified_correction_ran: false,
            is_chunked: false,
            pool: CandidatePool::new(),
            stages: Vec::with_capacity(8),
        };

        let mut stage = PipelineStage::ClassifyRoute;
        loop {
            engine.check_gate()?;
            ctx.stages.push(stage);
            stage = match stage {
                PipelineStage::ClassifyRoute => Self::step_classify_route(engine, req, &mut ctx),
                PipelineStage::BuildStandaloneAscii => {
                    Self::step_build_standalone_ascii(&mut ctx)
                }
                PipelineStage::ComposeMixedSegments => {
                    Self::step_compose_mixed_segments(engine, req, &mut ctx)?
                }
                PipelineStage::DecodeJapanese => Self::step_decode_japanese(engine, req, &mut ctx)?,
                PipelineStage::ResolveAnchor => Self::step_resolve_anchor(engine, &mut ctx),
                PipelineStage::EvaluateTypo => {
                    ctx.variants =
                        crate::typo::expand_typo_variants(&ctx.norm, &engine.lexical.lexicon);
                    if engine.is_aborted() {
                        PipelineStage::EnrichCandidates
                    } else if ctx.verified_raw_ascii.is_some()
                        && crate::reading_cursor::ReadingAligner::correction_eligible(&ctx.norm)
                    {
                        PipelineStage::VerifyCorrection
                    } else if ctx.variants.is_empty() {
                        PipelineStage::EnrichCandidates
                    } else {
                        PipelineStage::ExpandReadings
                    }
                }
                PipelineStage::VerifyCorrection => {
                    ctx.verified_correction_ran = true;
                    let settled = engine.verify_correction(
                        &ctx.norm,
                        &ctx.effective_req,
                        &ctx.variants,
                        &mut ctx.pool,
                    );
                    if settled || engine.is_aborted() || ctx.variants.is_empty() {
                        PipelineStage::EnrichCandidates
                    } else {
                        PipelineStage::ExpandReadings
                    }
                }
                PipelineStage::ExpandReadings => {
                    if ctx.verified_correction_ran {
                        // `VerifyCorrection` already ran neural evaluation over `ctx.variants`;
                        // avoid duplicating 5-6 neural decodes and run only fast lexical lattice
                        // fallback for any missed manual repair (e.g. `kipuwonakusita`).
                        engine.expand_readings_lexical(
                            &ctx.norm,
                            &ctx.effective_req,
                            &ctx.variants,
                            &mut ctx.pool,
                        );
                    } else {
                        engine.expand_readings(
                            &ctx.norm,
                            &ctx.effective_req,
                            &ctx.variants,
                            &mut ctx.pool,
                        );
                    }
                    PipelineStage::EnrichCandidates
                }
                PipelineStage::RescoreContext => Self::step_rescore_context(engine, &mut ctx),
                PipelineStage::EnrichCandidates => Self::step_enrich_candidates(engine, &mut ctx)?,
                PipelineStage::ApplyPersonal => Self::step_apply_personal(engine, req, &mut ctx),
                PipelineStage::FinalizePool => PipelineStage::Done,
                PipelineStage::Done => break,
            };
        }

        let confidence = ctx.pool.confidence();
        let (candidates, layer_counts) = if matches!(ctx.route, ConversionRoute::Empty) {
            (Vec::new(), [0; NUM_CANDIDATE_LAYERS])
        } else {
            ctx.pool.finalize(req.max_candidates)
        };
        let elapsed_us = t0.elapsed().as_micros() as u64;
        let trace = ConversionTrace {
            route: ctx.route.tag(),
            stages: ctx.stages,
            layer_counts,
        };
        if trace_stderr_enabled() {
            let top1 = candidates.first().map(|c| c.text.as_str()).unwrap_or("");
            eprintln!(
                "{}",
                trace.format_one_line(top1, candidates.len(), elapsed_us)
            );
        }
        Ok(ConvertResult {
            candidates,
            confidence,
            elapsed_us,
            mode: engine.config.mode,
            trace,
        })
    }

    fn step_classify_route(
        engine: &ConversionEngine,
        req: &ConvertRequest,
        ctx: &mut PipelineContext,
    ) -> PipelineStage {
        let route = ConversionRouteFsm::classify(
            &req.reading,
            &req.raw_ascii,
            req.allow_typos,
            engine.lexical.english.as_ref(),
            &engine.lexical.lexicon,
        );
        let next = match &route {
            ConversionRoute::Empty => PipelineStage::Done,
            ConversionRoute::StandaloneAscii {
                norm_kana,
                raw_span,
                ..
            } => {
                ctx.norm = norm_kana.clone();
                ctx.personal_fallback_key = Some(raw_span.to_ascii_lowercase());
                PipelineStage::BuildStandaloneAscii
            }
            ConversionRoute::MixedAsciiJapanese { full_raw, .. } => {
                ctx.norm = normalize_hiragana(&req.reading);
                ctx.personal_fallback_key = Some(full_raw.to_ascii_lowercase());
                PipelineStage::ComposeMixedSegments
            }
            ConversionRoute::RomajiConsonantRescue {
                rescued_kana,
                raw_fallback,
            } => {
                ctx.norm = rescued_kana.clone();
                ctx.rescued_raw_fallback = Some(raw_fallback.clone());
                PipelineStage::DecodeJapanese
            }
            ConversionRoute::PureJapanese {
                norm_kana,
                verified_raw_ascii,
            } => {
                ctx.norm = norm_kana.clone();
                ctx.verified_raw_ascii = verified_raw_ascii.clone();
                PipelineStage::DecodeJapanese
            }
        };
        ctx.route = route;
        next
    }

    fn step_build_standalone_ascii(ctx: &mut PipelineContext) -> PipelineStage {
        if let ConversionRoute::StandaloneAscii {
            norm_kana,
            raw_span,
            resolved_word,
            is_english_dict,
        } = &ctx.route
        {
            let eng_forms =
                Self::ascii_display_forms(raw_span, resolved_word, *is_english_dict);
            for (idx, form) in eng_forms.into_iter().enumerate() {
                let layer = if idx == 0 {
                    CandidateLayer::PrimaryExact
                } else {
                    CandidateLayer::ContextualAltsAndRewrites
                };
                ctx.pool.push(
                    layer,
                    CandidateItem {
                        text: form,
                        source: "english_ascii".into(),
                        score: 1.0 - (idx as f32) * 0.15,
                        edit_kind: EditKind::Exact,
                        reading_verified: true,
                    },
                );
            }
            ctx.pool.push(
                CandidateLayer::GuaranteedLiterals,
                CandidateItem {
                    text: norm_kana.clone(),
                    source: "literal".into(),
                    score: -10.0,
                    edit_kind: EditKind::Exact,
                    reading_verified: true,
                },
            );
        }
        PipelineStage::ApplyPersonal
    }

    fn step_compose_mixed_segments(
        engine: &mut ConversionEngine,
        req: &ConvertRequest,
        ctx: &mut PipelineContext,
    ) -> Result<PipelineStage, String> {
        let (segments, full_raw) = match &ctx.route {
            ConversionRoute::MixedAsciiJapanese { segments, full_raw } => {
                (segments.clone(), full_raw.clone())
            }
            _ => return Ok(PipelineStage::FinalizePool),
        };

        let mut running_ctx = crate::decoder::effective_mixed_left_context(req.private, &req.left_context);
        // Store per-segment candidate choices so we can compose primary + alternates linearly
        let mut per_seg_choices: Vec<(bool, Vec<String>)> = Vec::with_capacity(segments.len());

        for seg in &segments {
            match seg {
                MixedSegment::Ascii {
                    raw_span,
                    resolved_word,
                    is_english_dict,
                } => {
                    let forms =
                        Self::ascii_display_forms(raw_span, resolved_word, *is_english_dict);
                    let primary = forms
                        .first()
                        .cloned()
                        .unwrap_or_else(|| resolved_word.clone());
                    running_ctx.push_str(&primary);
                    per_seg_choices.push((true, forms));
                }
                MixedSegment::Japanese { kana, .. } => {
                    let jp_cands =
                        engine.decode_pure_japanese_segment(&running_ctx, kana, req)?;
                    let best = jp_cands
                        .first()
                        .cloned()
                        .unwrap_or_else(|| kana.clone());
                    running_ctx.push_str(&best);
                    per_seg_choices.push((false, jp_cands));
                }
            }
        }

        // Compose primary full surface (join top choice of each segment)
        let primary_parts: Vec<&str> = per_seg_choices
            .iter()
            .map(|(_, choices)| choices.first().map(String::as_str).unwrap_or(""))
            .collect();
        let primary_full: String = primary_parts.concat();
        ctx.pool.push(
            CandidateLayer::PrimaryExact,
            CandidateItem {
                text: primary_full,
                source: "english_mixed".into(),
                score: 1.0,
                edit_kind: EditKind::Exact,
                reading_verified: true,
            },
        );

        // Offer alternate case/spelling variants for the first ASCII segment
        if let Some(first_ascii_idx) = per_seg_choices.iter().position(|(is_en, _)| *is_en) {
            for (alt_i, alt_en) in per_seg_choices[first_ascii_idx]
                .1
                .iter()
                .skip(1)
                .take(2)
                .enumerate()
            {
                let mut full = String::new();
                for (si, part) in primary_parts.iter().enumerate() {
                    if si == first_ascii_idx {
                        full.push_str(alt_en);
                    } else {
                        full.push_str(part);
                    }
                }
                ctx.pool.push(
                    CandidateLayer::ContextualAltsAndRewrites,
                    CandidateItem {
                        text: full,
                        source: "english_mixed".into(),
                        score: 0.8 - (alt_i as f32) * 0.2,
                        edit_kind: EditKind::Exact,
                        reading_verified: true,
                    },
                );
            }
        }

        // Offer alternate Japanese conversions for the last Japanese segment (e.g. particle-split alt)
        if let Some(last_jp_idx) = per_seg_choices.iter().rposition(|(is_en, _)| !*is_en) {
            for (alt_i, alt_jp) in per_seg_choices[last_jp_idx]
                .1
                .iter()
                .skip(1)
                .take(2)
                .enumerate()
            {
                let mut full = String::new();
                for (si, part) in primary_parts.iter().enumerate() {
                    if si == last_jp_idx {
                        full.push_str(alt_jp);
                    } else {
                        full.push_str(part);
                    }
                }
                ctx.pool.push(
                    CandidateLayer::ContextualAltsAndRewrites,
                    CandidateItem {
                        text: full,
                        source: "english_mixed".into(),
                        score: 0.4 - (alt_i as f32) * 0.2,
                        edit_kind: EditKind::Exact,
                        reading_verified: true,
                    },
                );
            }
        }

        ctx.pool.push(
            CandidateLayer::GuaranteedLiterals,
            CandidateItem {
                text: full_raw,
                source: "literal".into(),
                score: -8.0,
                edit_kind: EditKind::Exact,
                reading_verified: true,
            },
        );
        Ok(PipelineStage::ApplyPersonal)
    }

    fn step_decode_japanese(
        engine: &mut ConversionEngine,
        req: &ConvertRequest,
        ctx: &mut PipelineContext,
    ) -> Result<PipelineStage, String> {
        // Inject compact Kaeru-Duplex user-dict & topic hints into `left_context` (non-private only)
        if let Some(personal) = engine.lexical.personal_for(req.private) {
            let raw_left_only = req.left_context.split(" ||| ").next().unwrap_or("");
            let hint = personal.build_context_hint_prefix(&ctx.norm, raw_left_only);
            if !hint.is_empty() {
                ctx.effective_req.left_context = if req.left_context.is_empty() {
                    hint
                } else {
                    format!("{hint}{}", req.left_context)
                };
            }
        }

        let norm_chars = ctx.norm.chars().count();
        let (mut beams, is_chunked) =
            engine.decode_exact_beams(&ctx.norm, &ctx.effective_req, Some(&mut ctx.pool))?;

        // Context-distortion rescue for short utterances (`<= 8` chars)
        if !is_chunked
            && norm_chars <= 8
            && !ctx.effective_req.left_context.is_empty()
            && !beams.is_empty()
            && Self::needs_context_free_rescue(engine, &ctx.norm, &beams[0].text)
        {
            let mut no_ctx_req = ctx.effective_req.clone();
            no_ctx_req.left_context.clear();
            let mut rescue_pool = CandidatePool::new();
            let rescue_res =
                engine.decode_exact_beams(&ctx.norm, &no_ctx_req, Some(&mut rescue_pool));
            if let Ok((no_ctx_beams, _)) = rescue_res {
                if let Some(best_clean) = no_ctx_beams.first() {
                    if best_clean.text != beams[0].text
                        && !Self::needs_context_free_rescue(engine, &ctx.norm, &best_clean.text)
                    {
                        let anchor = beams[0].score.max(best_clean.score);
                        let mut merged: Vec<CandidateItem> =
                            Vec::with_capacity(no_ctx_beams.len() + beams.len());
                        for (idx, mut c) in no_ctx_beams.into_iter().enumerate() {
                            c.score = anchor + 0.5 - (idx as f32) * 0.25;
                            merged.push(c);
                        }
                        for mut c in beams {
                            if !merged.iter().any(|m| m.text == c.text) {
                                c.score = c.score.min(anchor - 0.5);
                                merged.push(c);
                            }
                        }
                        ctx.pool = rescue_pool;
                        beams = merged;
                    }
                }
            }
        }

        ctx.exact_beams = beams;
        ctx.is_chunked = is_chunked;

        Ok(PipelineStage::RescoreContext)
    }

    fn needs_context_free_rescue(
        engine: &ConversionEngine,
        norm: &str,
        top_text: &str,
    ) -> bool {
        if top_text.is_empty() {
            return false;
        }
        let is_kanji = |c: char| matches!(c, '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}');
        let norm_kata = to_katakana(norm);

        // Case 1: Unrecognized Katakana fallback (`ニカイ`, `ニカイハ`, `ニカイメ`) not present as a common lexicon word
        if top_text == norm_kata && top_text != norm {
            let is_known_kata = engine
                .lexical
                .lexicon
                .exact_lookup(norm, 8)
                .iter()
                .any(|e| e.surface == top_text && e.cost < 8000);
            if !is_known_kata {
                return true;
            }
        }

        // Helper: check if `norm` is a counter (`にかい`) or counter + trailing particle (`にかいは`)
        let is_counter_expr = engine.config.rewriters.number_format
            && (!crate::rewriters::japanese_counter_candidates(norm).is_empty()
                || [norm.strip_suffix(is_noun_particle), norm.strip_suffix("から"), norm.strip_suffix("まで")]
                    .into_iter()
                    .flatten()
                    .any(|stem| !crate::rewriters::japanese_counter_candidates(stem).is_empty()));

        // Case 2: Pure hiragana fallback on a counter expression (`ctx="あ"` + `にかい` -> `にかい`)
        if top_text == norm && is_counter_expr {
            return true;
        }

        // Case 3: Truncated particle + Kanji verb stem (`に書い`, `に描い`, `に買`) or particle-split
        //         mis-parse of a counter+particle phrase (`にかいは` -> `に下位は`)
        let chars: Vec<char> = top_text.chars().collect();
        if chars.len() >= 2
            && is_noun_particle(chars[0])
            && is_kanji(chars[1])
        {
            // Incomplete verb stem ending in `Kanji + い` (e.g. `に書い`, `に描い`) or bare `particle + 1 Kanji` (`に買`)
            let looks_truncated_stem = (chars.len() == 2 && is_kanji(chars[1]))
                || (chars.len() == 3 && is_kanji(chars[1]) && chars[2] == 'い');
            if looks_truncated_stem || is_counter_expr {
                let is_whole_lexicon_word = engine
                    .lexical
                    .lexicon
                    .exact_lookup(norm, 8)
                    .iter()
                    .any(|e| e.surface == top_text && e.cost < 9000);
                if !is_whole_lexicon_word {
                    return true;
                }
            }
        }

        false
    }

    fn step_rescore_context(
        engine: &mut ConversionEngine,
        ctx: &mut PipelineContext,
    ) -> PipelineStage {
        if !ctx.exact_beams.is_empty() {
            let left_ctx = if ctx.effective_req.private {
                ""
            } else {
                ctx.effective_req.left_context.as_str()
            };
            let is_counter = engine.config.rewriters.number_format
                && (!crate::rewriters::japanese_counter_candidates(&ctx.norm).is_empty()
                    || [
                        ctx.norm.strip_suffix(is_noun_particle),
                        ctx.norm.strip_suffix("から"),
                        ctx.norm.strip_suffix("まで"),
                    ]
                    .into_iter()
                    .flatten()
                    .any(|stem| !crate::rewriters::japanese_counter_candidates(stem).is_empty()));
            let initial_top = ctx.exact_beams[0].text.clone();
            if !left_ctx.is_empty() && !is_counter {
                engine.rescore_short_contextual_homophones(
                    &ctx.norm,
                    left_ctx,
                    &mut ctx.exact_beams,
                );
            }
            let best_score = ctx.exact_beams[0].score;
            if let Some(index) = preferred_short_beam(
                &ctx.norm,
                left_ctx,
                &ctx.exact_beams,
                |key| engine.lexical.lexicon.exact_lookup(key, 8),
            ) {
                ctx.exact_beams[..=index].rotate_right(1);
            }

            let top = &ctx.exact_beams[0];
            let particle_alt = noun_with_particles(&ctx.norm, top, |key| {
                engine.lexical.lexicon.exact_lookup(key, usize::MAX)
            })
            .or_else(|| {
                // Colloquial sentence-final `〜かよ` after a common noun (`としょかよ` -> `図書かよ`
                // instead of rare bureaucratic `図書課よ`), only when `stem + かよ` is already
                // an exact neural beam.
                let stem_r = ctx.norm.strip_suffix("かよ")?;
                let top_stem = top.text.strip_suffix('よ')?;
                let mut chs = top_stem.chars();
                let last_c = chs.next_back()?;
                if !crate::reading_cursor::is_kanji(last_c) {
                    return None;
                }
                let base_s = chs.as_str();
                let is_common_noun = engine
                    .lexical
                    .lexicon
                    .exact_lookup(stem_r, 8)
                    .iter()
                    .any(|e| e.pos_cat == 1 && e.surface == base_s && e.cost < 6000);
                if !is_common_noun {
                    return None;
                }
                let alt = format!("{base_s}かよ");
                ctx.exact_beams
                    .iter()
                    .any(|b| exact_beam(b) && b.text == alt)
                    .then_some(alt)
            });
            if let Some(text) = particle_alt {
                let stop = if ctx.norm.ends_with(CLAUSE_PUNCTUATION) {
                    ""
                } else {
                    "。"
                };
                let delta = engine.compare_naturalness_delta(
                    left_ctx,
                    &format!("{}{stop}", top.text),
                    &format!("{text}{stop}"),
                );
                let min_delta = if engine
                    .lexical
                    .lexicon
                    .exact_lookup(&ctx.norm, 8)
                    .iter()
                    .any(|e| e.surface == top.text)
                {
                    0.0
                } else {
                    -2.5
                };
                if delta.is_some_and(|d| d > min_delta) && !engine.is_aborted() {
                    let i = ctx
                        .exact_beams
                        .iter()
                        .position(|c| c.text == text && exact_beam(c));
                    if let Some(i) = i {
                        ctx.exact_beams[..=i].rotate_right(1);
                    } else {
                        ctx.exact_beams.insert(
                            0,
                            CandidateItem {
                                text,
                                source: "neural_beam".into(),
                                score: best_score,
                                edit_kind: EditKind::Exact,
                                reading_verified: true,
                            },
                        );
                    }
                }
            }
            if ctx.exact_beams[0].text != initial_top {
                ctx.pool.set_confidence(0.0);
            }
            let runner_up_margin =
                (ctx.norm.chars().count() as f32 * 0.65).clamp(4.5, 8.5);
            let has_common_native = engine
                .lexical
                .lexicon
                .exact_lookup(&ctx.norm, 8)
                .iter()
                .any(|e| e.cost < 6500 && !e.surface.is_ascii());
            for (idx, item) in ctx.exact_beams.drain(..).enumerate() {
                if idx == 0 {
                    ctx.pool.push(CandidateLayer::PrimaryExact, item);
                } else if item.score >= best_score - runner_up_margin
                    && !ConversionEngine::has_tail_kata_corruption(&item.text)
                {
                    let demote_ascii_runner_up = has_common_native && item.text.is_ascii() && {
                        let explicit_ascii_ok = crate::lexicon::latin_entry(&item.text).is_some()
                            || engine
                                .lexical
                                .english
                                .as_ref()
                                .and_then(|en| en.word_log_freq(&item.text))
                                .is_some_and(|lf| lf >= 15.0)
                            || ctx.verified_raw_ascii.as_deref().is_some_and(|raw| {
                                raw.len() <= 2 || raw.bytes().any(|b| b.is_ascii_uppercase())
                            });
                        !explicit_ascii_ok
                    };
                    if demote_ascii_runner_up {
                        ctx.pool.push(CandidateLayer::KanaAndProperTail, item);
                    } else {
                        ctx.pool
                            .push(CandidateLayer::ContextualAltsAndRewrites, item);
                    }
                }
            }
        }
        PipelineStage::ResolveAnchor
    }

    fn step_resolve_anchor(
        engine: &ConversionEngine,
        ctx: &mut PipelineContext,
    ) -> PipelineStage {
        let norm = ctx.norm.clone();

        // Explicit calculations and numeric forms take priority over model guesses;
        // symbols and emojis route directly to their typed layers (4 / 7 / 9).
        let rewrites = crate::rewriters::run_rewriters(&norm, &engine.config.rewriters);
        let top_score = ctx.pool.primary_exact().map(|c| c.score).unwrap_or(0.0);
        let mut front_rewrites: Vec<CandidateItem> = Vec::new();
        for (idx, (layer, mut rw)) in rewrites.into_iter().enumerate() {
            match layer {
                CandidateLayer::ExplicitDelegate => {
                    rw.score = top_score + 1.0 - (idx as f32) * 0.05;
                    ctx.pool.push(CandidateLayer::ExplicitDelegate, rw);
                }
                CandidateLayer::ContextualAltsAndRewrites if rw.source != "symbol" => {
                    front_rewrites.push(rw);
                }
                other => {
                    ctx.pool.push(other, rw);
                }
            }
        }
        for rw in front_rewrites.into_iter().rev() {
            ctx.pool
                .push_front(CandidateLayer::ContextualAltsAndRewrites, rw);
        }

        if engine.config.rewriters.number_format {
            if let Some(word) = Self::mixed_number_word(engine, &norm) {
                let wide = Self::opposite_digit_width(&word);
                for text in std::iter::once(word).chain(wide) {
                    ctx.pool.push(
                        CandidateLayer::LexiconCommonKanji,
                        CandidateItem {
                            text,
                            source: "lexicon_exact".into(),
                            score: top_score,
                            edit_kind: EditKind::Exact,
                            reading_verified: true,
                        },
                    );
                }
            }
        }
        // 2. Opposite-width digit variant for mixed Kanji+digit top candidate
        //    (`だい３しゃ` -> `第3者` + `第３者`, `2026ねん` -> `2026年` + `２０２６年`)
        if let Some(top_text) = ctx.pool.primary_exact().map(|c| c.text.clone()) {
            if let Some(alt) = Self::opposite_digit_width(&top_text) {
                if alt != top_text {
                    ctx.pool.push_front(
                        CandidateLayer::ContextualAltsAndRewrites,
                        CandidateItem {
                            text: alt,
                            source: "rewriter".into(),
                            score: top_score - 0.15,
                            edit_kind: EditKind::Exact,
                            reading_verified: true,
                        },
                    );
                }
            }
        }

        // 3. Emergency exact anchor if neural beam returned nothing
        //    Runs BEFORE `enrich_pure_kana_ascii` so pure-kana short acronyms (`ai` -> `AI`/`ai`)
        //    are ALWAYS enriched even when neural beam returns empty or AI is disabled!
        let should_eval_typo = ctx.effective_req.allow_typos
            && !ctx.pool.has_layer(CandidateLayer::ExplicitDelegate)
            && !ctx.is_chunked;
        let base_score = -12.0;
        if !ctx.pool.has_layer(CandidateLayer::PrimaryExact)
            && !ctx.pool.has_layer(CandidateLayer::ExplicitDelegate)
        {
            if let Some(exact_entry) = engine
                .lexical
                .lexicon
                .exact_lookup(&norm, 4)
                .into_iter()
                .find(|e| {
                    e.cost <= 12500 && !crate::lexicon::is_noisy_lexicon_surface(&e.surface, &norm)
                })
            {
                ctx.pool.push(
                    CandidateLayer::PrimaryExact,
                    CandidateItem {
                        text: exact_entry.surface,
                        source: "lexicon_exact".into(),
                        score: base_score + 0.5,
                        edit_kind: EditKind::Exact,
                        reading_verified: true,
                    },
                );
            } else {
                let lattice_fb = engine.lattice_candidates(
                    &norm,
                    &ctx.effective_req,
                    ctx.effective_req.allow_typos,
                    ctx.effective_req.max_candidates.min(8),
                    base_score,
                );
                for (i, item) in lattice_fb.into_iter().enumerate() {
                    let layer = if i == 0 && item.edit_kind == EditKind::Exact {
                        CandidateLayer::PrimaryExact
                    } else {
                        CandidateLayer::ContextualAltsAndRewrites
                    };
                    ctx.pool.push(layer, item);
                }
                if should_eval_typo && !ctx.pool.has_layer(CandidateLayer::PrimaryExact) {
                    ctx.pool.push(
                        CandidateLayer::PrimaryExact,
                        CandidateItem {
                            text: norm.clone(),
                            source: "literal".into(),
                            score: base_score + 0.5,
                            edit_kind: EditKind::Exact,
                            reading_verified: true,
                        },
                    );
                }
            }
        }

        if should_eval_typo {
            PipelineStage::EvaluateTypo
        } else {
            PipelineStage::EnrichCandidates
        }
    }

    fn step_enrich_candidates(
        engine: &ConversionEngine,
        ctx: &mut PipelineContext,
    ) -> Result<PipelineStage, String> {
        let norm = ctx.norm.clone();
        let base_score = -12.0;
        let anchor_score = ctx.pool.primary_exact().map(|c| c.score).unwrap_or(0.0);
        if let Some(raw_fb) = ctx.rescued_raw_fallback.take() {
            ctx.pool.push(
                CandidateLayer::ContextualAltsAndRewrites,
                CandidateItem {
                    text: raw_fb,
                    source: "english_ascii".into(),
                    score: anchor_score - 0.5,
                    edit_kind: EditKind::Exact,
                    reading_verified: true,
                },
            );
        } else {
            Self::enrich_pure_kana_ascii(engine, ctx, &norm, anchor_score);
        }

        // 5. Rich Kanji and homophone expansion
        let norm_chars = norm.chars().count();
        // 5a. Segment-Homophone Enrichment for phrases (`感じが出ない` -> `漢字が出ない`, `機体：` -> `期待：`, `きたいしている` -> `期待している`)
        if !ctx.is_chunked
            && ctx.pool.body_raw_len() < 12
            && (3..=24).contains(&norm_chars)
        {
            Self::enrich_phrase_homophones(engine, ctx, &norm)?;
        }

        // 5b. Short single-word / single-kanji rich Kanji variety (`<= 6` chars):
        //     LexiconCommonKanji (Joyo-aware + batched CharLM archaic filter) -> RankedTankanji -> KanaAndProperTail
        if !ctx.is_chunked && norm_chars <= 6 {
            let (t1_kanji, t2_kana, t3_proper) = engine.ordered_lexicon_homophones(
                &norm,
                ctx.effective_req.max_candidates.max(64),
                12500,
            );
            let (t1_common, t1_demoted) =
                engine.rank_and_filter_common_homophones(t1_kanji, ctx.effective_req.budget_ms)?;
            for (i, surf) in t1_common.into_iter().enumerate() {
                ctx.pool.push(
                    CandidateLayer::LexiconCommonKanji,
                    CandidateItem {
                        text: surf,
                        source: "lexicon_exact".into(),
                        score: base_score - (i as f32) * 0.20,
                        edit_kind: EditKind::Exact,
                        reading_verified: true,
                    },
                );
            }
            let (tk_primary, tk_secondary) =
                engine.ordered_tankanji_candidates(&norm, base_score - 5.0);
            for tk in tk_primary {
                ctx.pool.push(CandidateLayer::RankedTankanji, tk);
            }
            for tk in tk_secondary {
                ctx.pool.push(CandidateLayer::KanaAndProperTail, tk);
            }
            for (i, surf) in t2_kana
                .into_iter()
                .chain(t1_demoted)
                .chain(t3_proper)
                .enumerate()
            {
                ctx.pool.push(
                    CandidateLayer::KanaAndProperTail,
                    CandidateItem {
                        text: surf,
                        source: "lexicon_exact".into(),
                        score: base_score - 8.0 - (i as f32) * 0.1,
                        edit_kind: EditKind::Exact,
                        reading_verified: true,
                    },
                );
            }
        }

        // Promote an exact all-Kanji common lexicon word (e.g. `単漢字`, `片仮名`) to PrimaryExact
        // when neural Top-1 is NOT an exact lexicon word (e.g. `たん感じ`, `単冠地`).
        if !ctx.is_chunked && (3..=8).contains(&norm_chars) {
            if let Some(primary) = ctx.pool.primary_exact().cloned() {
                let is_hira = |c: char| ('\u{3041}'..='\u{3096}').contains(&c);
                let is_kanji =
                    |c: char| matches!(c, '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}');
                let leading_hira = primary.text.chars().take_while(|&c| is_hira(c)).count();
                let has_kanji_after =
                    leading_hira >= 2 && primary.text.chars().skip(leading_hira).any(is_kanji);
                if has_kanji_after {
                    let exact_hits = engine.lexical.lexicon.exact_lookup(&norm, 8);
                    let top_in_lex = exact_hits.iter().any(|e| e.surface == primary.text);
                    if !top_in_lex {
                        if let Some(kanji_word) = exact_hits.into_iter().find(|e| {
                            e.cost <= 5500
                                && e.surface.chars().count() >= 2
                                && e.surface.chars().all(is_kanji)
                        }) {
                            ctx.pool.promote_to_primary(vec![CandidateItem {
                                text: kanji_word.surface,
                                source: "lexicon_exact".into(),
                                score: primary.score + 0.5,
                                edit_kind: EditKind::Exact,
                                reading_verified: true,
                            }]);
                            ctx.pool.set_confidence(0.0);
                        }
                    }
                }
            }
        }

        // 6. Guaranteed hiragana & katakana literals (Layer 6 + reserved 2 tail slots on small cap)
        for lit in [norm.clone(), to_katakana(&norm)] {
            if !lit.is_empty() {
                ctx.pool.push(
                    CandidateLayer::GuaranteedLiterals,
                    CandidateItem {
                        text: lit,
                        source: "literal".into(),
                        score: base_score - 12.0,
                        edit_kind: EditKind::Exact,
                        reading_verified: true,
                    },
                );
            }
        }

        Ok(PipelineStage::ApplyPersonal)
    }

    fn step_apply_personal(
        engine: &ConversionEngine,
        req: &ConvertRequest,
        ctx: &mut PipelineContext,
    ) -> PipelineStage {
        if let Some(personal) = engine.lexical.personal_for(req.private) {
            let mut p_hits = personal.exact_matches(&ctx.norm);
            if p_hits.is_empty() {
                if let Some(ref fb_key) = ctx.personal_fallback_key {
                    p_hits = personal.exact_matches(fb_key);
                }
            }
            for hit in p_hits {
                ctx.pool.push(
                    CandidateLayer::PersonalExact,
                    CandidateItem {
                        text: hit.surface,
                        source: hit.source.into(),
                        score: hit.boost,
                        edit_kind: EditKind::Exact,
                        reading_verified: true,
                    },
                );
            }
        }
        PipelineStage::FinalizePool
    }

    fn ascii_display_forms(
        raw_span: &str,
        resolved_word: &str,
        is_english_dict: bool,
    ) -> Vec<String> {
        let is_pure_alpha = raw_span.bytes().all(|b| b.is_ascii_alphabetic());
        let prefer_upper = is_pure_alpha
            && raw_span.len() <= 4
            && (!is_english_dict || is_latin_acronym(raw_span));
        let mut forms: Vec<String> = Vec::with_capacity(4);
        let mut push_uniq = |s: String| {
            if !s.is_empty() && !forms.contains(&s) {
                forms.push(s);
            }
        };
        if !resolved_word.eq_ignore_ascii_case(raw_span) {
            push_uniq(resolved_word.to_string());
        }
        for f in ConversionEngine::build_ascii_case_candidates(raw_span, prefer_upper) {
            push_uniq(f);
        }
        forms
    }

    // Numbers in dictionary compounds are indexed by pronunciation, not digit width.
    fn mixed_number_word(
        engine: &ConversionEngine,
        reading: &str,
    ) -> Option<String> {
        let is_digit = |c: char| c.is_ascii_digit() || ('０'..='９').contains(&c);
        let start = reading.find(is_digit)?;
        let end = reading[start..]
            .find(|c| !is_digit(c))
            .map_or(reading.len(), |i| start + i);
        let (before, after) = (&reading[..start], &reading[end..]);
        if (before.is_empty() && after.is_empty()) || after.contains(is_digit) {
            return None;
        }
        let (n, digits) = crate::rewriters::parse_counter_digits(&reading[start..end])?;
        let numeral = crate::rewriters::number_to_kanji_counter(n)?;
        let spoken = crate::reading_cursor::japanese_number_reading(n.into());
        let key = format!("{before}{spoken}{after}");
        let aligner = crate::reading_cursor::ReadingAligner::new(&engine.lexical.kanji, None);
        engine
            .lexical
            .lexicon
            .exact_lookup(&key, 8)
            .into_iter()
            .find_map(|entry| {
                if entry.cost > 12500 || entry.surface.matches(&numeral).count() != 1 {
                    return None;
                }
                let text = entry.surface.replacen(&numeral, &digits, 1);
                aligner
                    .verify_surface(reading, &text, 0)
                    .complete
                    .then_some(text)
            })
    }

    fn opposite_digit_width(top_text: &str) -> Option<String> {
        let has_hw_digit = top_text.chars().any(|c| c.is_ascii_digit());
        let has_fw_digit = top_text
            .chars()
            .any(|c| (0xFF10..=0xFF19).contains(&(c as u32)));
        if has_hw_digit && !has_fw_digit {
            Some(
                top_text
                    .chars()
                    .map(|c| {
                        if c.is_ascii_digit() {
                            char::from_u32(c as u32 + 0xFEE0).unwrap_or(c)
                        } else {
                            c
                        }
                    })
                    .collect(),
            )
        } else if has_fw_digit && !has_hw_digit {
            Some(
                top_text
                    .chars()
                    .map(|c| {
                        let o = c as u32;
                        if (0xFF10..=0xFF19).contains(&o) {
                            char::from_u32(o - 0xFEE0).unwrap_or(c)
                        } else {
                            c
                        }
                    })
                    .collect(),
            )
        } else {
            None
        }
    }

    fn enrich_pure_kana_ascii(
        engine: &ConversionEngine,
        ctx: &mut PipelineContext,
        norm: &str,
        top_score: f32,
    ) {
        let Some(raw_trimmed) = ctx.verified_raw_ascii.as_deref() else {
            return;
        };
        let has_dangling_ascii = norm.chars().any(|c| c.is_ascii_alphabetic());
        if has_dangling_ascii
            || raw_trimmed.is_empty()
            || !raw_trimmed.bytes().all(|b| b.is_ascii_alphabetic())
            || norm.chars().count() < 2
        {
            return;
        }
        let Some(top_cand) = ctx.pool.primary_exact().cloned() else {
            return;
        };
        let norm_kata = to_katakana(norm);
        let top_has_kanji = top_cand
            .text
            .chars()
            .any(|c| matches!(c, '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}'));
        let lex_common = engine
            .lexical
            .lexicon
            .exact_lookup(norm, 4)
            .iter()
            .any(|e| e.cost < 6500 && !e.surface.is_ascii());
        // Strictly Katakana-only fallback (`イメ`, `アピ`, `コデ`) indicates unrecognized Japanese;
        // pure Hiragana (`では`, `には`, `これは`, `いい`, `あれ`, `まあ`, `ねえ`) is NEVER promoted!
        let jp_unrecognized_kana = top_cand.edit_kind == EditKind::Exact
            && !top_has_kanji
            && !lex_common
            && top_cand.text == norm_kata
            && top_cand.text != norm;
        let eng_freq = engine
            .lexical
            .english
            .as_ref()
            .and_then(|e| e.word_log_freq(raw_trimmed));
        let upper_count = raw_trimmed
            .bytes()
            .filter(|b| b.is_ascii_uppercase())
            .count();
        // Intentional capitalization (`Shift+Letter` in Hiragana mode: `Apple`, `React`, `GitHub`,
        // `KaeruIME`): promote the user's exact casing to Rank #1 when recognized or multi-cap,
        // keeping Japanese right behind at Rank #2.
        if upper_count >= 1
            && raw_trimmed.len() >= 2
            && (upper_count >= 2 || eng_freq.is_some() || jp_unrecognized_kana)
        {
            let promoted: Vec<CandidateItem> =
                ConversionEngine::build_ascii_case_candidates(raw_trimmed, false)
                    .into_iter()
                    .take(2)
                    .enumerate()
                    .map(|(idx, form)| CandidateItem {
                        text: form,
                        source: "english_ascii".into(),
                        score: top_score + 0.6 - (idx as f32) * 0.1,
                        edit_kind: EditKind::Exact,
                        reading_verified: true,
                    })
                    .collect();
            ctx.pool.promote_to_primary(promoted);
            return;
        }

        if (jp_unrecognized_kana && raw_trimmed.len() >= 3)
            || (raw_trimmed.len() <= 4
                && top_cand.text.is_ascii()
                && top_cand.text.eq_ignore_ascii_case(raw_trimmed))
        {
            let prefer_upper = if top_cand.text.is_ascii()
                && top_cand.text.eq_ignore_ascii_case(raw_trimmed)
            {
                top_cand.text.bytes().all(|b| b.is_ascii_uppercase())
            } else {
                is_latin_acronym(raw_trimmed) || raw_trimmed.len() == 3
            };
            let forms = if top_cand.text.is_ascii()
                && top_cand.text.eq_ignore_ascii_case(raw_trimmed)
            {
                Some(ConversionEngine::build_ascii_case_candidates(
                    raw_trimmed,
                    prefer_upper,
                ))
            } else if is_latin_acronym(raw_trimmed) {
                Some(ConversionEngine::build_ascii_case_candidates(
                    raw_trimmed,
                    true,
                ))
            } else if eng_freq.is_some_and(|lf| lf >= 14.4) {
                Some(ConversionEngine::build_ascii_case_candidates(
                    raw_trimmed,
                    false,
                ))
            } else if raw_trimmed.len() == 3 {
                Some(ConversionEngine::build_ascii_case_candidates(
                    raw_trimmed,
                    true,
                ))
            } else if raw_trimmed.len() == 4 {
                Some(ConversionEngine::build_ascii_case_candidates(
                    raw_trimmed,
                    false,
                ))
            } else {
                None
            };
            if let Some(forms) = forms {
                let promoted: Vec<CandidateItem> = forms
                    .into_iter()
                    .take(2)
                    .enumerate()
                    .map(|(idx, form)| CandidateItem {
                        text: form,
                        source: "english_ascii".into(),
                        score: top_score + 0.5 - (idx as f32) * 0.1,
                        edit_kind: EditKind::Exact,
                        reading_verified: true,
                    })
                    .collect();
                ctx.pool.promote_to_primary(promoted);
            }
            return;
        }

        // Japanese IS a valid word -> keep Japanese & Kanji homophones (`要`, `用`, `様`, `負け`, ...) ahead of English/ASCII,
        // offering English/acronym forms in `KanaAndProperTail` after Kanji candidates.
        let extra_forms = if raw_trimmed.len() <= 3 {
            Some(
                ConversionEngine::build_ascii_case_candidates(raw_trimmed, true)
                    .into_iter()
                    .take(2)
                    .collect(),
            )
        } else if eng_freq.is_some_and(|lf| lf >= 15.0) {
            Some(vec![raw_trimmed.to_string()])
        } else {
            None
        };
        if let Some(forms) = extra_forms {
            let target_layer = if raw_trimmed.len() == 2 || top_cand.text.is_ascii() {
                CandidateLayer::ContextualAltsAndRewrites
            } else {
                CandidateLayer::KanaAndProperTail
            };
            for (idx, form) in forms.into_iter().enumerate() {
                ctx.pool.push(
                    target_layer,
                    CandidateItem {
                        text: form,
                        source: "english_ascii".into(),
                        score: top_score - 1.5 - (idx as f32) * 0.1,
                        edit_kind: EditKind::Exact,
                        reading_verified: true,
                    },
                );
            }
        }

        // Unrecognized Katakana acronym/English span anywhere in a pure-kana sentence
        // (e.g. `imewotsukuru` -> `イメを作る` -> `IMEを作る`, `apiwoyobu` -> `APIを呼ぶ`,
        // `kaeruimewotsukattatesutodesu` -> `変えるイメを使ったテストです` -> `変えるIMEを使ったテストです`):
        // never touches real Japanese katakana words (`テスト`, `メモ`, `コーヒー`) because common
        // lexicon words (`cost < 6500`) are strictly preserved!
        if top_cand.edit_kind == EditKind::Exact {
            let top_owned = top_cand.text;
            let is_kata = |c: char| ('\u{30A1}'..='\u{30F6}').contains(&c) || c == 'ー';
            let mut kata_runs: Vec<(usize, usize)> = Vec::new();
            let mut cur_start: Option<usize> = None;
            for (bi, ch) in top_owned.char_indices() {
                if is_kata(ch) {
                    if cur_start.is_none() {
                        cur_start = Some(bi);
                    }
                } else if let Some(st) = cur_start.take() {
                    kata_runs.push((st, bi));
                }
            }
            if let Some(st) = cur_start {
                kata_runs.push((st, top_owned.len()));
            }

            if !kata_runs.is_empty() {
                let tokens = tokenize_romaji(raw_trimmed, true);
                let mut replacements: Vec<(usize, usize, Vec<String>)> = Vec::new();
                for (orig_ks, ke) in kata_runs {
                    let mut ks = orig_ks;
                    let mut kata_span = &top_owned[ks..ke];
                    let rest = &top_owned[ke..];
                    let mut hira_span = normalize_hiragana(kata_span);
                    let mut span_chars = hira_span.chars().count();
                    let followed_by_boundary = rest.is_empty()
                        || rest.chars().next().is_some_and(|c| {
                            is_noun_particle(c)
                                || matches!(c, 'っ' | '、' | '。' | '？' | '！' | '：' | '（' | '）')
                        });
                    // Split merged Katakana word + trailing acronym (`カエルイメ` -> `カエル` + `イメ`)
                    if span_chars >= 5 && followed_by_boundary {
                        let byte_starts: Vec<usize> =
                            kata_span.char_indices().map(|(b, _)| b).collect();
                        for tail_len in [2usize, 3] {
                            if span_chars >= tail_len + 2 {
                                let split_b = byte_starts[span_chars - tail_len];
                                let pfx_hira = normalize_hiragana(&kata_span[..split_b]);
                                if engine
                                    .lexical
                                    .lexicon
                                    .exact_lookup(&pfx_hira, 4)
                                    .iter()
                                    .any(|e| e.cost < 6500 && !e.surface.is_ascii())
                                {
                                    ks = orig_ks + split_b;
                                    kata_span = &top_owned[ks..ke];
                                    hira_span = normalize_hiragana(kata_span);
                                    span_chars = tail_len;
                                    break;
                                }
                            }
                        }
                    }
                    if !(2..=4).contains(&span_chars)
                        || !followed_by_boundary
                        || engine
                            .lexical
                            .lexicon
                            .exact_lookup(&hira_span, 4)
                            .iter()
                            .any(|e| e.cost < 6500 && !e.surface.is_ascii())
                    {
                        continue;
                    }
                    // Locate matching contiguous romaji token span whose kana equals `hira_span`
                    let mut matched_raw: Option<String> = None;
                    for ti in 0..tokens.len() {
                        let mut acc_kana = String::new();
                        let mut acc_raw = String::new();
                        for tok in &tokens[ti..] {
                            acc_kana.push_str(&tok.kana);
                            acc_raw.push_str(&tok.raw);
                            if acc_kana == hira_span {
                                if !acc_raw.is_empty()
                                    && acc_raw.bytes().all(|b| b.is_ascii_alphabetic())
                                {
                                    matched_raw = Some(acc_raw);
                                }
                                break;
                            }
                            if acc_kana.len() >= hira_span.len() {
                                break;
                            }
                        }
                        if matched_raw.is_some() {
                            break;
                        }
                    }
                    if let Some(acc_raw) = matched_raw {
                        let pref_freq = engine
                            .lexical
                            .english
                            .as_ref()
                            .and_then(|e| e.word_log_freq(&acc_raw));
                        let forms = if is_latin_acronym(&acc_raw) {
                            Some(ConversionEngine::build_ascii_case_candidates(
                                &acc_raw,
                                true,
                            ))
                        } else if pref_freq.is_some_and(|lf| lf >= 14.4) {
                            Some(ConversionEngine::build_ascii_case_candidates(
                                &acc_raw,
                                false,
                            ))
                        } else if acc_raw.len() == 3 || (ks == 0 && acc_raw.len() <= 3) {
                            Some(ConversionEngine::build_ascii_case_candidates(
                                &acc_raw,
                                true,
                            ))
                        } else {
                            None
                        };
                        if let Some(forms) = forms {
                            if !forms.is_empty() {
                                replacements.push((ks, ke, forms));
                            }
                        }
                    }
                }
                if !replacements.is_empty() {
                    let mut promoted: Vec<CandidateItem> = Vec::with_capacity(2);
                    for alt_idx in 0..2usize {
                        let mut rebuilt = String::with_capacity(top_owned.len());
                        let mut last = 0usize;
                        let mut changed = false;
                        for (ks, ke, forms) in &replacements {
                            rebuilt.push_str(&top_owned[last..*ks]);
                            let chosen = forms
                                .get(alt_idx)
                                .or_else(|| forms.first())
                                .map(String::as_str)
                                .unwrap_or(&top_owned[*ks..*ke]);
                            rebuilt.push_str(chosen);
                            last = *ke;
                            changed = true;
                        }
                        rebuilt.push_str(&top_owned[last..]);
                        if changed && !promoted.iter().any(|c| c.text == rebuilt) {
                            promoted.push(CandidateItem {
                                text: rebuilt,
                                source: "english_mixed".into(),
                                score: top_score + 0.5 - (alt_idx as f32) * 0.1,
                                edit_kind: EditKind::Exact,
                                reading_verified: true,
                            });
                        }
                    }
                    ctx.pool.promote_to_primary(promoted);
                    ctx.pool.set_confidence(0.0);
                }
            }
        }
    }

    fn enrich_phrase_homophones(
        engine: &ConversionEngine,
        ctx: &mut PipelineContext,
        norm: &str,
    ) -> Result<(), String> {
        let Some(top_cand) = ctx.pool.primary_exact().cloned() else {
            return Ok(());
        };
        let top_text = top_cand.text;
        let top_score = top_cand.score;
        let personal = engine.lexical.personal_for(ctx.effective_req.private);
        let mut segs = crate::segmenter::segment_surface(
            norm,
            &top_text,
            &engine.lexical.kanji,
            personal.as_deref(),
        );
        if segs.is_empty() {
            segs.push((norm.to_string(), top_text.clone()));
        }
        const TRAIL_SUFFIX: &[&str] = &[
            "している", "していた", "される", "できる", "から", "まで", "ので", "けど", "では",
            "には", "とは", "する", "した", "して", "です", "ます", "は", "が", "を", "に", "で",
            "と", "の", "へ", "も", "：", "、", "。", "？", "！",
        ];
        let mut added_homophones = 0usize;
        // Direct counter + trailing particle/suffix recovery for whole short phrases
        // (e.g. `にかいは` -> `2回は`/`２回は`/`二回は`/`2階は`, even if Top-1 mis-segmented as `に下位は` or `ニカイハ`!)
        if engine.config.rewriters.number_format && norm.chars().count() <= 16 {
            for &p in TRAIL_SUFFIX {
                if let Some(stem) = norm.strip_suffix(p) {
                    if stem.chars().count() >= 2 {
                        let counters = crate::rewriters::japanese_counter_candidates(stem);
                        if !counters.is_empty() {
                            for surf in counters {
                                let composed = format!("{surf}{p}");
                                if composed != top_text {
                                    ctx.pool.push(
                                        CandidateLayer::ContextualAltsAndRewrites,
                                        CandidateItem {
                                            text: composed,
                                            source: "rewriter".into(),
                                            score: top_score - 1.2 - (added_homophones as f32) * 0.15,
                                            edit_kind: EditKind::Exact,
                                            reading_verified: true,
                                        },
                                    );
                                    added_homophones += 1;
                                }
                            }
                            break;
                        }
                    }
                }
            }
        }
        for (si, (seg_r, seg_s)) in segs.iter().enumerate() {
            if added_homophones >= 12 {
                break;
            }
            if seg_r.chars().count() < 2 {
                continue;
            }
            let (stem_r, tail_p) = TRAIL_SUFFIX
                .iter()
                .find_map(|&p| {
                    if seg_r.ends_with(p)
                        && seg_s.ends_with(p)
                        && seg_r.len() > p.len()
                        && seg_s.len() > p.len()
                    {
                        Some((&seg_r[..seg_r.len() - p.len()], p))
                    } else {
                        None
                    }
                })
                .unwrap_or((seg_r.as_str(), ""));
            if stem_r.chars().count() < 2 || (segs.len() == 1 && tail_p.is_empty()) {
                continue;
            }
            let stem_s = &seg_s[..seg_s.len() - tail_p.len()];
            let mut seg_alts = 0usize;
            let (t1_kanji, _, _) = engine.ordered_lexicon_homophones(stem_r, 32, 9800);
            let (t1_filtered, _) = engine.rank_and_filter_common_homophones(
                t1_kanji,
                ctx.effective_req.budget_ms,
            )?;
            let mut stem_cands: Vec<String> = if engine.config.rewriters.number_format {
                crate::rewriters::japanese_counter_candidates(stem_r)
            } else {
                Vec::new()
            };
            for surf in t1_filtered {
                if !stem_cands.contains(&surf) {
                    stem_cands.push(surf);
                }
            }
            for surf in stem_cands {
                if surf == stem_s {
                    continue;
                }
                let mut composed = String::with_capacity(top_text.len() + 8);
                for (ci, (_, cs)) in segs.iter().enumerate() {
                    if ci == si {
                        composed.push_str(&surf);
                        composed.push_str(tail_p);
                    } else {
                        composed.push_str(cs);
                    }
                }
                if composed != top_text {
                    ctx.pool.push(
                        CandidateLayer::ContextualAltsAndRewrites,
                        CandidateItem {
                            text: composed,
                            source: "lexicon_homophone".into(),
                            score: top_score - 1.5 - (added_homophones as f32) * 0.20,
                            edit_kind: EditKind::Exact,
                            reading_verified: true,
                        },
                    );
                    added_homophones += 1;
                    seg_alts += 1;
                    if seg_alts >= 8 || added_homophones >= 12 {
                        break;
                    }
                }
            }
        }
        Ok(())
    }
}

const CLAUSE_PUNCTUATION: [char; 4] = ['、', '。', '？', '！'];

fn exact_beam(item: &CandidateItem) -> bool {
    matches!(item.source.as_str(), "neural_beam" | "neural_fast")
        && item.reading_verified
        && item.edit_kind == EditKind::Exact
}

fn noun_with_particles(
    reading: &str,
    top: &CandidateItem,
    lookup: impl Fn(&str) -> Vec<crate::lexicon::LexiconEntry>,
) -> Option<String> {
    if !exact_beam(top) {
        return None;
    }
    let word = reading.trim_end_matches(CLAUSE_PUNCTUATION);
    let surface = top.text.strip_suffix(&reading[word.len()..])?;
    let (stem, kanji, suffix) = crate::reading_cursor::split_final_kanji(surface)?;
    let typed = word.strip_suffix(suffix)?;
    let head = word.trim_end_matches(crate::typo::is_particle);
    if word[head.len()..].chars().count() < 2 {
        return None;
    }

    // Preserve the longest lexical prefix, including compounds followed by particles.
    let (end, entry) = word
        .char_indices()
        .map(|(i, _)| i)
        .chain([word.len()])
        .rev()
        .take_while(|&i| i >= head.len() && i > 0)
        .find_map(|i| {
            lookup(&word[..i])
                .into_iter()
                .find(|e| surface.starts_with(&e.surface))
                .map(|e| (i, e))
        })?;
    if entry.pos_cat != 1
        || entry.surface != stem
        || end >= typed.len()
        || word[end..].chars().count() < 2
    {
        return None;
    }

    // Keep a productive suffix if its cost beats the mean cost of the grammatical kana.
    let part = &typed[end..];
    let mut cost = 0;
    for c in part.chars() {
        let kana = c.to_string();
        let e = lookup(&kana)
            .into_iter()
            .find(|e| e.surface == kana && matches!(e.pos_cat, 6 | 7))?;
        cost += i32::from(e.cost);
    }
    let count = part.chars().count() as i32;
    let margin = if count == 1 { 1500 } else { 0 };
    if lookup(part)
        .iter()
        .any(|e| e.surface == kanji && i32::from(e.cost) * count + margin <= cost)
    {
        return None;
    }
    Some(entry.surface + &reading[end..])
}

fn preferred_short_beam(
    reading: &str,
    left: &str,
    beams: &[CandidateItem],
    lookup: impl Fn(&str) -> Vec<crate::lexicon::LexiconEntry>,
) -> Option<usize> {
    let top = beams.first()?;
    if beams.len() < 2 || !exact_beam(top) {
        return None;
    }
    let word = reading.trim_end_matches(CLAUSE_PUNCTUATION);
    let kanji = top.text.strip_suffix(&reading[word.len()..])?;
    if kanji.chars().count() != 1 || !crate::reading_cursor::is_kanji(kanji.chars().next()?) {
        return None;
    }
    // A rare longer reading of a noun can consume a separately typed particle.
    if let Some(stem) = word.strip_suffix(is_noun_particle) {
        let ending = &reading[stem.len()..];
        let alternative = beams.iter().position(|b| {
            exact_beam(b) && b.text.strip_suffix(ending) == Some(kanji) && top.score - b.score <= 4.
        });
        let noun_cost = |key: &str| {
            lookup(key)
                .into_iter()
                .find(|e| e.surface == kanji && e.pos_cat == 1)
                .map(|e| e.cost)
        };
        if let Some(index) = alternative {
            return (noun_cost(stem)? < noun_cost(word)?).then_some(index);
        }
    }
    // At sentence start only, a common kana spelling can compete with a noun.
    if !left.is_empty() || word.chars().count() != 2 {
        return None;
    }
    let index = beams
        .iter()
        .position(|b| exact_beam(b) && b.text == reading && top.score - b.score <= 2.5)?;
    let words = lookup(word);
    let noun = words
        .iter()
        .find(|e| e.surface == kanji && e.pos_cat == 1)?;
    let kana = words
        .iter()
        .find(|e| e.surface == word && matches!(e.pos_cat, 1 | 5))?;
    (kana.cost <= 5500 && kana.cost <= noun.cost.saturating_add(500)).then_some(index)
}

#[test]
fn particle_readings_preserve_compounds_and_dictionary_suffixes() {
    let lookup = |key: &str| {
        let (surface, pos_cat, cost) = match key {
            "しりょう" => ("資料", 1, 6480),
            "えいが" => ("映画", 1, 6190),
            "えいがか" => ("映画化", 1, 10090),
            "せんせい" => ("先生", 1, 2568),
            "がた" => ("方", 1, 5936),
            "が" => ("が", 6, 4785),
            "た" => ("た", 7, 7738),
            "か" => ("か", 6, 5253),
            "ね" => ("ね", 6, 5763),
            _ => return vec![],
        };
        vec![crate::lexicon::LexiconEntry {
            surface: surface.into(),
            pos_cat,
            cost,
            flags: 0,
        }]
    };
    for (reading, top, expected) in [
        ("しりょうかも", "資料化も", Some("資料かも")),
        ("しりょうかね？", "資料金？", Some("資料かね？")),
        ("しりょうか", "資料化", None),
        ("しりょうかも", "資料かも", None),
        ("えいがかも", "映画化も", None),
        ("せんせいがたも", "先生方も", None),
    ] {
        let mut beam = CandidateItem {
            text: top.into(),
            source: "neural_beam".into(),
            score: 0.,
            edit_kind: EditKind::Exact,
            reading_verified: true,
        };
        assert_eq!(
            noun_with_particles(reading, &beam, lookup).as_deref(),
            expected,
            "{reading}"
        );
        beam.reading_verified = false;
        assert_eq!(
            noun_with_particles(reading, &beam, lookup),
            None,
            "{reading}"
        );
    }
}

#[test]
fn short_beams_need_both_a_verified_alternative_and_dictionary_support() {
    let lookup = |reading: &str| {
        let words = match reading {
            "ゆめの" | "ゆめが" => vec![("夢", 8789)],
            "ゆめ" => vec![("夢", 4589), ("ゆめ", 7629)],
            "にえ" | "にえの" => vec![("贄", 7865)],
            "あと" => vec![("跡", 2851), ("後", 4900), ("あと", 5195)],
            _ => vec![],
        };
        words
            .into_iter()
            .map(|(text, cost)| crate::lexicon::LexiconEntry {
                surface: text.into(),
                cost,
                pos_cat: 1,
                flags: 0,
            })
            .collect()
    };
    let beam = |text: &str, score| CandidateItem {
        text: text.into(),
        source: "neural_beam".into(),
        score,
        edit_kind: EditKind::Exact,
        reading_verified: true,
    };
    for (reading, left, top, alt, gap, expected) in [
        ("ゆめの", "夢", "夢", "夢の", 0.6, Some(1)),
        ("ゆめが", "", "夢", "夢が", 0.6, Some(1)),
        ("ゆめが。", "", "夢。", "夢が。", 0.6, Some(1)),
        ("ゆめが", "", "夢", "夢の", 0.6, None),
        ("ゆめの", "", "夢", "夢野", 0.6, None),
        ("ゆめの", "", "夢", "夢の", 5., None),
        ("にえの", "", "贄", "贄の", 0.2, None),
        ("もの", "", "物", "物の", 0.2, None),
        ("あと、", "", "後、", "あと、", 2.1, Some(1)),
        ("あと、", "", "後、", "あと", 0.2, None),
        ("あと", "", "跡", "あと", 0.2, None),
        ("あと", "その", "後", "あと", 0.5, None),
        ("あと", "", "後", "あと", 3., None),
        ("ゆめ", "", "夢", "ゆめ", 0.4, None),
    ] {
        let mut beams = [beam(top, 0.), beam(alt, -gap)];
        let select = |items: &[CandidateItem]| preferred_short_beam(reading, left, items, lookup);
        assert_eq!(select(&beams), expected, "{left}|{reading} gap {gap}");
        beams[1].reading_verified = false;
        assert_eq!(select(&beams), None, "unverified {alt} must not lead");
        beams[1].reading_verified = true;
        beams[1].edit_kind = EditKind::CommonSlip;
        assert_eq!(select(&beams), None, "repair {alt} must not lead");
    }
}

#[test]
fn latin_dictionary_acronyms_prefer_uppercase_unless_the_user_supplies_casing() {
    for (raw, expected) in [
        ("json", "JSON"),
        ("html", "HTML"),
        ("mcp", "MCP"),
        ("mCp", "mCp"),
        ("git", "git"),
    ] {
        let forms = ConversionPipelineFsm::ascii_display_forms(raw, raw, true);
        assert_eq!(forms[0], expected, "case order for {raw}: {forms:?}");
    }
}
