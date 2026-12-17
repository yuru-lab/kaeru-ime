//! Core IME conversion session coordinating Kaeru v2 (`kaeru-engine`), history, and demo fallback.
mod segments;
#[cfg(test)]
mod tests;

pub use segments::{to_katakana, CombinedChoice, SegmentCandidate, SegmentState, SpanOverride};

use crate::diag_log::{log, Ai, Cause, LogEvent, Op, Route};
use crate::dictionary::{expand_reading_variants, normalize};
use crate::engine::Engine;
use crate::{validate_request, CandidateMetadata, EditKind, InputKind, Request, Snapshot};
use segments::{
    apply_sentence_and_context_patterns, build_combined_choices, build_sample_segment_state,
    choice_segment_states,
};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::{atomic::AtomicBool, Arc, Mutex};
use std::time::{Duration, Instant};

type Model = kaeru_engine::decoder::ResidentEngine<kaeru_engine::VocabTrie>;
type NeuralEngine = kaeru_engine::ConversionEngine<kaeru_engine::VocabTrie>;

pub(crate) struct Delivery {
    pub full: std::sync::mpsc::Sender<Prepared>,
    pub demanded: Arc<AtomicBool>,
}

pub(crate) struct Prepared {
    request: kaeru_engine::ConvertRequest,
    personal: Arc<kaeru_engine::PersonalIndex>,
    rules: Vec<crate::config::StyleRule>,
    conversion: Conversion,
}

struct Conversion {
    result: kaeru_engine::ConvertResult,
    segments: Vec<(String, String, Vec<kaeru_engine::CandidateItem>)>,
}

fn style(raw: &str, rules: &[crate::config::StyleRule]) -> String {
    let mut text = raw.to_owned();
    for rule in rules {
        if text.contains(&rule.from) {
            text = text.replace(&rule.from, &rule.to);
        }
    }
    text
}

impl Conversion {
    fn reusable(&self) -> bool {
        !self.result.candidates.is_empty()
            && !self
                .result
                .candidates
                .iter()
                .chain(self.segments.iter().flat_map(|(_, _, items)| items))
                .any(|c| {
                    matches!(
                        c.source.as_str(),
                        "delegate_date" | "delegate_epoch" | "delegate_uuid"
                    )
                })
    }

    fn new(
        engine: &NeuralEngine,
        request: &kaeru_engine::ConvertRequest,
        result: kaeru_engine::ConvertResult,
        rules: &[crate::config::StyleRule],
    ) -> Self {
        // Finish all model-dependent work before handing the result to Space.
        let mut segments = Vec::new();
        if let Some((leader, text)) = result.candidates.iter().find_map(|c| {
            let text = style(&c.text, rules);
            (!text.is_empty() && text.chars().count() <= 256).then_some((c, text))
        }) {
            // The original reading has no verified segment boundaries for a repair.
            if leader.source != "kaeru_neural_typo" {
                let parts =
                    engine.segment_and_candidates(&request.reading, &text, request.private, 48);
                if parts.len() > 1 {
                    segments.extend(parts);
                }
            }
        }
        Self { result, segments }
    }
}

fn full_request(
    reading: String,
    raw_ascii: String,
    left_context: String,
    private: bool,
    limit: usize,
) -> kaeru_engine::ConvertRequest {
    let len = reading.chars().count();
    kaeru_engine::ConvertRequest {
        reading,
        raw_ascii,
        left_context,
        private,
        max_candidates: if len <= 6 {
            limit.clamp(48, 64)
        } else {
            limit.clamp(12, 48)
        },
        budget_ms: (800 + len * 14).min(2800) as u32,
        allow_typos: true,
    }
}

struct Neural {
    model: Arc<Mutex<Model>>,
    lexical: Arc<kaeru_engine::LexicalPredictor<kaeru_engine::VocabTrie>>,
}

impl Neural {
    fn convert(
        &self,
        request: &kaeru_engine::ConvertRequest,
        rules: &[crate::config::StyleRule],
        prepared: Option<Prepared>,
    ) -> Result<Conversion, String> {
        if let Some(ready) = prepared {
            if ready.request == *request
                && ready.rules == rules
                && Arc::ptr_eq(&ready.personal, &self.lexical.personal())
            {
                return Ok(ready.conversion);
            }
        }
        let mut state = self.lock();
        let engine = state.get()?;
        let result = engine.convert(request)?;
        log_neural_conversion(&result, request.reading.chars().count(), request.private);
        Ok(Conversion::new(engine, request, result, rules))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Model> {
        self.model.lock().expect("neural inference worker panicked")
    }
}

fn log_neural_conversion(result: &kaeru_engine::ConvertResult, reading_len: usize, private: bool) {
    if private {
        return;
    }
    let (route, ai) = match result.trace.route {
        "StandaloneAscii" => (Route::Ascii, Ai::Skipped),
        "MixedAsciiJapanese" => (Route::Mixed, Ai::Used),
        "RomajiConsonantRescue" => (Route::Rescue, Ai::Used),
        "PureJapanese" => (Route::Neural, Ai::Used),
        _ => return,
    };
    log(LogEvent::SlowConversion {
        route,
        reading_len,
        candidates: result.candidates.len(),
        elapsed: Duration::from_micros(result.elapsed_us),
        ai,
    });
}

fn append_unique(out: &mut Vec<String>, items: impl IntoIterator<Item = String>, limit: usize) {
    let mut items = items.into_iter();
    while out.len() < limit {
        let Some(word) = items.next() else { break };
        if !out.contains(&word) {
            out.push(word);
        }
    }
}

fn user_prefix(reading: &str, dict: &[crate::config::UserDictEntry], limit: usize) -> Vec<String> {
    let norm = normalize(reading);
    let mut out = Vec::new();
    append_unique(
        &mut out,
        dict.iter()
            .filter(|e| normalize(&e.reading).starts_with(&norm))
            .map(|e| e.surface.clone()),
        limit,
    );
    out
}

mod ranking;
pub(crate) use ranking::Popup;

struct ActiveSession {
    revision: u64,
    request: Request,
    segments: Vec<SegmentState>,
    focused_segment: usize,
    segment_editing: bool,
    committed: bool,
    candidates: Vec<CombinedChoice>,
    user_surfaces: HashSet<String>,
}

#[cfg(test)]
pub(crate) type TestConvertFn = fn(&str, &str, &str) -> Vec<String>;

pub struct Session {
    pub engine: Engine,
    v2: Option<Neural>,
    active: Option<ActiveSession>,
    pub enable_legacy_rules: bool,
    pub candidate_cost_cutoff: i32,
    pub max_candidates: usize,
    pub style_rules: Vec<crate::config::StyleRule>,
    explicit_user_surfaces: HashSet<String>,
    last_v2_commit_surface: Option<String>,
    #[cfg(test)]
    test_english: Option<kaeru_engine::EnglishAssist>,
    #[cfg(test)]
    test_convert: Option<TestConvertFn>,
}

impl Session {
    pub fn new(engine: Engine) -> Self {
        Self {
            engine,
            v2: None,
            active: None,
            enable_legacy_rules: true,
            candidate_cost_cutoff: 0,
            max_candidates: 64,
            style_rules: Vec::new(),
            explicit_user_surfaces: HashSet::new(),
            last_v2_commit_surface: None,
            #[cfg(test)]
            test_english: None,
            #[cfg(test)]
            test_convert: None,
        }
    }
    pub fn is_v2(&self) -> bool {
        #[cfg(test)]
        {
            self.v2.is_some() || self.test_convert.is_some()
        }
        #[cfg(not(test))]
        self.v2.is_some()
    }
    /// Never teach the exact converter that a longer completion is the typed prefix.
    /// A generated continuation without a verified reading isn't a learning pair.
    pub(crate) fn prediction_reading(&self, reading: &str, text: &str) -> Option<String> {
        if !self.is_v2() {
            return Some(reading.to_owned());
        }
        let kana = kaeru_engine::typo::normalize_hiragana(text);
        if kana
            .chars()
            .all(|c| ('ぁ'..='ゖ').contains(&c) || c == 'ー')
        {
            return kana.starts_with(reading).then_some(kana);
        }
        let lex = &self.v2.as_ref()?.lexical;
        let aligner = kaeru_engine::ReadingAligner::new(&lex.kanji, None);
        if aligner.verify_surface(reading, text, 0).complete {
            return Some(reading.to_owned());
        }
        let mut matches = lex
            .kanji
            .multi_readings(text)
            .into_iter()
            .filter(|r| r.starts_with(reading));
        let full = matches.next()?;
        matches.next().is_none().then(|| full.to_owned())
    }

    pub fn clear_v2_commit_chain(&mut self) {
        self.last_v2_commit_surface = None;
    }
    pub fn record_v2_commit_with_prev(
        &mut self,
        prev_surface: Option<&str>,
        reading: &str,
        surface: &str,
        private: bool,
    ) {
        if private || !self.engine.history_enabled() {
            self.last_v2_commit_surface = None;
            return;
        }
        if let Some(prev) = prev_surface {
            self.engine.record_history_bigram(prev, reading, surface);
        }
        if let Some(v2) = self.v2.as_mut() {
            v2.lexical.personal_mut().record_commit_with_prev(
                prev_surface,
                reading,
                surface,
                false,
            );
        }
        self.last_v2_commit_surface = if kaeru_engine::should_break_chain(surface) {
            None
        } else {
            Some(surface.to_string())
        };
    }
    /// Post-commit retroactive context verification (`before + candidate + right_context`) for Kaeru v2.
    pub fn check_retroactive_fix_v2(
        &mut self,
        before_prev: &str,
        prev_reading: &str,
        prev_committed: &str,
        prev_alternatives: &[String],
        right_context: &str,
    ) -> Option<kaeru_engine::RetroactiveFix> {
        let v2 = self.v2.as_mut()?;
        v2.lock().get().ok()?.check_retroactive_fix(
            before_prev,
            prev_reading,
            prev_committed,
            prev_alternatives,
            right_context,
            1.1,
        )
    }
    /// Records the user-accepted retroactive fix into both v2 PersonalIndex and persistent history.
    pub fn learn_retroactive_fix(&mut self, reading: &str, new_surface: &str) {
        if !self.engine.history_enabled() {
            return;
        }
        if let Some(v2) = self.v2.as_mut() {
            v2.lexical
                .personal_mut()
                .record_commit(reading, new_surface, false);
        }
        self.engine.record_segment_history(
            &Request {
                reading: reading.to_string(),
                context: String::new(),
                kind: InputKind::Normal,
                private: false,
            },
            new_surface,
        );
    }
    pub(crate) fn live_commit(
        &self,
        reading: &str,
        raw_ascii: &str,
        context: &str,
        prepared: Option<Prepared>,
    ) -> Option<String> {
        if !(2..=256).contains(&reading.chars().count()) {
            return None;
        }
        #[cfg(test)]
        if let Some(f) = self.test_convert {
            return f(reading, raw_ascii, context).into_iter().next();
        }
        let model = self.v2.as_ref()?;
        let req = full_request(
            reading.into(),
            raw_ascii.into(),
            context.into(),
            false,
            self.max_candidates,
        );
        let ready = model.convert(&req, &self.style_rules, prepared).ok()?;
        Self::display_candidates(&ready.result, &self.style_rules)
            .into_iter()
            .next()
    }

    fn display_candidates(
        res: &kaeru_engine::ConvertResult,
        style_rules: &[crate::config::StyleRule],
    ) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for cand in res.candidates.iter().take(6) {
            let t = style(&cand.text, style_rules);
            if !t.is_empty() && seen.insert(t.clone()) {
                out.push(t);
            }
        }
        out
    }
    /// Capture only the immutable inputs. The worker cannot access the resident controller.
    pub(crate) fn conversion_task(
        &self,
        reading: String,
        raw: String,
        context: String,
        cfg: Arc<crate::config::UserConfig>,
        prefix: (Vec<String>, Vec<f32>),
    ) -> impl FnOnce(
        Instant,
        Arc<AtomicBool>,
        Option<kaeru_engine::llama_ffi::GenerationGate>,
        Delivery,
    ) -> Vec<String>
           + Send
           + 'static {
        let model = self.v2.as_ref().map(|v| Arc::clone(&v.model));
        let max_candidates = self.max_candidates;
        let rules = self.style_rules.clone();
        let live = cfg.live_conversion_enabled;
        let neural = cfg.prediction_ai_rerank;
        let limit = cfg.prediction_limit;
        #[cfg(test)]
        let fake = self.test_convert;
        move |deadline, cancel, gate, delivery| {
            let (mut prefix, priors) = prefix;
            let dict = &cfg.user_dictionary;
            let len = reading.chars().count();
            if !(1..=256).contains(&len) {
                return Vec::new();
            }
            #[cfg(test)]
            if let Some(test) = fake {
                let converted = test(&reading, &raw, &context);
                return if live {
                    converted
                } else {
                    Popup::new(converted, &reading).rank(prefix, &priors, &[], &[], limit)
                };
            }
            let Some(model) = model else {
                return Vec::new();
            };
            let Ok(mut engine) = model.lock() else {
                return Vec::new();
            };
            if Instant::now() >= deadline || cancel.load(std::sync::atomic::Ordering::Relaxed) {
                return Vec::new();
            }
            let Ok(engine) = engine.get() else {
                log(LogEvent::RequestFailed {
                    op: Op::LiveConvert,
                    cause: Cause::ConversionFailed,
                });
                return Vec::new();
            };
            engine.with_inference_limits(deadline, Arc::clone(&cancel), gate, |v2| {
                let req = full_request(reading.clone(), raw, context, false, max_candidates);
                let personal = v2.lexical_predictor().personal();
                let Ok(result) = v2.convert(&req) else {
                    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                        return Vec::new();
                    }
                    log(LogEvent::RequestFailed {
                        op: Op::LiveConvert,
                        cause: Cause::ConversionFailed,
                    });
                    return Vec::new();
                };
                if Instant::now() >= deadline || cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    return Vec::new();
                }
                log_neural_conversion(&result, len, false);
                let converted = Self::display_candidates(&result, &rules);
                let confidence = result.confidence;
                let protected = result.candidates.first().is_some_and(|c| {
                    matches!(
                        c.source.as_str(),
                        "user_dictionary" | "delegate_calc" | "delegate_number"
                    )
                });
                let context = req.left_context.clone();
                let conversion = Conversion::new(v2, &req, result, &rules);
                if Instant::now() >= deadline || cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    return Vec::new();
                }
                if conversion.reusable() {
                    let _ = delivery.full.send(Prepared {
                        request: req,
                        personal,
                        rules,
                        conversion,
                    });
                }
                drop(delivery.full);
                if live || delivery.demanded.load(std::sync::atomic::Ordering::Acquire) {
                    return converted;
                }
                let left = context.split(" ||| ").next().unwrap_or_default();
                let mut rescored = Vec::new();
                if !left.is_empty() && !priors.is_empty() {
                    if let Ok(pred) = v2.predict(&kaeru_engine::PredictRequest {
                        prefix_reading: reading.clone(),
                        left_context: left.to_owned(),
                        private: false,
                        limit,
                        budget_ms: 150,
                    }) {
                        rescored = pred.candidates;
                    }
                }
                if len < 2 {
                    if !rescored.is_empty() {
                        prefix = user_prefix(&reading, dict, limit);
                        append_unique(&mut prefix, rescored.into_iter().map(|c| c.text), limit);
                    }
                    return prefix;
                }
                let mut extra = Vec::new();
                if neural && !cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    extra = v2.predict_japanese_neural(&context, &reading, 2, 90);
                    if (3..=64).contains(&len) {
                        if let Some(top) = converted.first() {
                            extra.extend(v2.predict_continuations(left, top, 2, 120));
                        }
                    }
                }
                Popup {
                    converted,
                    reading: &reading,
                    confidence,
                    protected,
                }
                .rank(prefix, &priors, &rescored, &extra, limit)
            })
        }
    }

    /// Context-aware Kaeru v2 neural English prefix completion (`\u{ee0a}`, ~10–15 ms).
    pub fn predict_v2_english_neural(
        &mut self,
        left_context: &str,
        prefix: &str,
        private: bool,
        user_dict: &[crate::config::UserDictEntry],
    ) -> Option<String> {
        let v2 = self.v2.as_mut()?;
        if private {
            return None;
        }
        let user_words: Vec<&str> = user_dict
            .iter()
            .filter(|e| e.surface.is_ascii() && e.surface.bytes().all(|b| b.is_ascii_alphabetic()))
            .map(|e| e.surface.as_str())
            .collect();
        v2.lock()
            .get()
            .ok()?
            .predict_english_neural(left_context, prefix, &user_words, 80)
    }
    pub fn with_v2_engine(
        mut self,
        v2: kaeru_engine::ConversionEngine<kaeru_engine::VocabTrie>,
    ) -> Self {
        self.engine.model_name = if v2.has_rescorer() {
            "kaeru_v2_two_stage".into()
        } else {
            "kaeru_v2_cursor_beam".into()
        };
        self.v2 = Some(Neural {
            lexical: v2.lexical_predictor(),
            model: Arc::new(Mutex::new(Model::Loaded(Box::new(v2)))),
        });
        self
    }
    pub(crate) fn idle_task(&self) -> Option<impl Fn() + Send + 'static> {
        let model = Arc::clone(&self.v2.as_ref()?.model);
        Some(move || {
            if let Ok(mut engine) = model.try_lock() {
                engine.unload();
            }
        })
    }

    pub fn apply_user_config(&mut self, cfg: &crate::config::UserConfig) {
        self.engine.set_ai_enabled(cfg.ai_rerank_enabled);
        self.engine.set_history_limit(cfg.history_limit);
        self.engine.set_history(cfg.learning_history_enabled);
        self.explicit_user_surfaces = cfg
            .user_dictionary
            .iter()
            .map(|e| e.surface.clone())
            .collect();
        let mut all_entries = cfg.user_dictionary.clone();
        for path in &cfg.extra_dictionaries {
            all_entries.extend(crate::config::load_extra_tsv_entries(std::path::Path::new(
                path,
            )));
        }
        self.engine
            .dictionary_mut()
            .replace_user_entries(&all_entries);
        if let Some(v2) = self.v2.as_mut() {
            let pairs: Vec<(String, String)> = all_entries
                .iter()
                .map(|e| (e.reading.clone(), e.surface.clone()))
                .collect();
            v2.lexical.personal_mut().replace_user_entries(&pairs);
            let mut model = v2.lock();
            let config = model.config_mut();
            config.conversion_profile = cfg.conversion_profile.clone();
            config.rewriters = cfg.rewriters.clone();
        }
        self.sync_v2_history(cfg.learning_history_enabled, cfg.history_limit);
        self.candidate_cost_cutoff = cfg.candidate_cost_cutoff;
        self.max_candidates = cfg.max_candidates.clamp(4, 64);
        self.style_rules = cfg.effective_style_rules();
    }
    pub fn sync_v2_history(&mut self, enabled: bool, limit: usize) {
        self.clear_v2_commit_chain();
        let Some(v2) = self.v2.as_mut() else {
            return;
        };
        if !enabled {
            v2.lexical.personal_mut().clear_history();
            return;
        }
        let snap = self.engine.history_entries_snapshot();
        v2.lexical
            .personal_mut()
            .replace_history_entries(&snap, limit);
        let bg_snap = self.engine.history_bigrams_snapshot();
        v2.lexical.personal_mut().replace_bigram_entries(&bg_snap);
    }

    /// Zero-query next-phrase predictions immediately after committing a word/clause.
    /// Ranks personal Frecency-weighted bigram chains first, falling back to lightweight
    /// built-in Japanese follow-ups when slots remain.
    pub fn zero_query_predictions(
        &self,
        left_context: &str,
        private: bool,
        limit: usize,
    ) -> Vec<String> {
        if private || limit == 0 {
            return Vec::new();
        }
        if let Some(v2) = self.v2.as_ref() {
            let mut out = Vec::new();
            for hit in v2
                .lexical
                .personal()
                .zero_query_predictions(left_context, limit)
            {
                if !out.contains(&hit.surface) {
                    out.push(hit.surface);
                }
            }
            return out;
        }
        let mut out = self.engine.history_zero_query_bigrams(left_context, limit);
        if out.len() < limit {
            for surf in kaeru_engine::builtin_followup_predictions(left_context) {
                if out.len() >= limit {
                    break;
                }
                if !out.iter().any(|s| s == surf) {
                    out.push(surf.to_string());
                }
            }
        }
        out
    }

    /// Confidence-gated Kaeru v2 neural Zero-Query next-phrase predictions after a Japanese commit
    /// (~15–20 ms, invoked only after a brief typing pause so fast typing stays 0ms).
    pub fn zero_query_neural_predictions(
        &mut self,
        left_context: &str,
        private: bool,
        limit: usize,
    ) -> Vec<String> {
        if private || limit == 0 {
            return Vec::new();
        }
        let Some(v2) = self.v2.as_mut() else {
            return Vec::new();
        };
        v2.lock()
            .get()
            .map(|engine| engine.predict_zero_query_neural(left_context, limit, 90))
            .unwrap_or_default()
    }

    /// Exposes the loaded `EnglishAssist` spell-correction and bigram completion engine (if available).
    pub fn english_assist(&self) -> Option<&kaeru_engine::EnglishAssist> {
        let loaded = self.v2.as_ref().and_then(|v2| v2.lexical.english.as_ref());
        #[cfg(test)]
        {
            loaded.or(self.test_english.as_ref())
        }
        #[cfg(not(test))]
        loaded
    }

    #[cfg(test)]
    pub(crate) fn set_test_english(&mut self, eng: kaeru_engine::EnglishAssist) {
        self.test_english = Some(eng);
    }

    #[cfg(test)]
    pub(crate) fn set_test_convert(&mut self, f: TestConvertFn) {
        self.test_convert = Some(f);
    }

    /// Context-aware English word completion for temporary ASCII mode, combining ASCII
    /// `user_dictionary` entries and `EnglishAssist` while preserving input casing.
    pub fn predict_english_word(
        &self,
        left_context: &str,
        prefix: &str,
        limit: usize,
        user_dict: &[crate::config::UserDictEntry],
    ) -> Vec<String> {
        if prefix.len() < 2
            || limit == 0
            || kaeru_engine::is_url_or_path_token(prefix)
            || !prefix.bytes().all(|b| b.is_ascii_alphabetic())
        {
            return Vec::new();
        }
        let p_low = prefix.to_ascii_lowercase();
        let mut out = Vec::new();
        for entry in user_dict {
            if !entry.surface.is_ascii() {
                continue;
            }
            let surf_low = entry.surface.to_ascii_lowercase();
            let read_low = entry.reading.to_ascii_lowercase();
            if surf_low.starts_with(&p_low)
                || (!read_low.is_empty() && read_low.is_ascii() && read_low.starts_with(&p_low))
            {
                let cased = kaeru_engine::apply_word_case(prefix, &entry.surface);
                if cased != prefix && !out.contains(&cased) {
                    out.push(cased);
                    if out.len() >= limit {
                        return out;
                    }
                }
            }
        }
        if let Some(v2) = self.v2.as_ref() {
            for w in v2.lexical.predict_english_word(left_context, prefix, limit) {
                let cased = kaeru_engine::apply_word_case(prefix, &w);
                if cased != prefix && !out.contains(&cased) {
                    out.push(cased);
                    if out.len() >= limit {
                        break;
                    }
                }
            }
        }
        out
    }

    /// Converts an uppercase-started mixed ASCII+Japanese token (`AtoB`, `Cgengo`, `Rustwotsukau`)
    /// into natural mixed candidates (`["AとB"]`, `["C言語", "Cげんご"]`).
    pub fn convert_uppercase_mixed(
        &mut self,
        raw: &str,
        left_context: &str,
        private: bool,
        user_dict: &[crate::config::UserDictEntry],
    ) -> Vec<String> {
        if let Some(v2) = self.v2.as_mut() {
            return v2
                .lock()
                .get()
                .map(|engine| engine.convert_uppercase_mixed(raw, left_context, private))
                .unwrap_or_default();
        }
        let Some(segments) =
            kaeru_engine::ConversionRouteFsm::decompose_uppercase_mixed_segments(raw, None)
        else {
            return Vec::new();
        };
        let mut primary = String::new();
        let mut hira_fallback = String::new();
        for seg in &segments {
            match seg {
                kaeru_engine::MixedSegment::Ascii { raw_span, .. } => {
                    primary.push_str(raw_span);
                    hira_fallback.push_str(raw_span);
                }
                kaeru_engine::MixedSegment::Japanese { kana, .. } => {
                    hira_fallback.push_str(kana);
                    let dict_hit = user_dict
                        .iter()
                        .find(|e| normalize(&e.reading) == *kana)
                        .map(|e| e.surface.clone())
                        .or_else(|| {
                            self.engine
                                .dictionary()
                                .lookup(kana)
                                .into_iter()
                                .next()
                                .map(|c| c.text)
                        })
                        .unwrap_or_else(|| kana.clone());
                    primary.push_str(&dict_hit);
                }
            }
        }
        let mut out = Vec::new();
        if !primary.is_empty() {
            out.push(primary);
        }
        if !hira_fallback.is_empty() && !out.contains(&hira_fallback) {
            out.push(hira_fallback);
        }
        out
    }

    pub fn predict(
        &mut self,
        reading: &str,
        context: &str,
        private: bool,
        limit: usize,
        user_dict: &[crate::config::UserDictEntry],
    ) -> (Vec<String>, Vec<f32>) {
        let trimmed = reading.trim();
        if trimmed.is_empty() || limit == 0 {
            return Default::default();
        }
        let mut out = user_prefix(trimmed, user_dict, limit);
        if out.len() == limit {
            return (out, vec![]);
        }
        if let Some(v2) = &self.v2 {
            let pred = v2.lexical.predict(&kaeru_engine::PredictRequest {
                prefix_reading: trimmed.to_owned(),
                left_context: context.split(" ||| ").next().unwrap_or_default().to_owned(),
                private,
                limit,
                budget_ms: 0,
            });
            let mut priors = vec![4.5; out.len()];
            for item in pred.candidates {
                if !out.contains(&item.text) {
                    priors.push(item.score);
                    out.push(item.text);
                    if out.len() == limit {
                        break;
                    }
                }
            }
            return (out, priors);
        }
        let norm_reading = normalize(trimmed);
        let mut seen: HashSet<_> = out.iter().cloned().collect();
        // 3. Fallback history + sample dictionary lookup (for tests / demo / no-AI mode)
        if !private && self.engine.history_enabled() {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let mut hist_hits: Vec<(String, f32)> = self
                .engine
                .history_entries_snapshot()
                .into_iter()
                .filter(|(r, _, _, _)| normalize(r).starts_with(&norm_reading))
                .map(|(_, s, c, ts)| (s, kaeru_engine::frecency_score(c, ts, now)))
                .collect();
            hist_hits.sort_by(|a, b| b.1.total_cmp(&a.1));
            for (s, _) in hist_hits {
                if seen.insert(s.clone()) {
                    out.push(s);
                    if out.len() >= limit {
                        return (out, vec![]);
                    }
                }
            }
        }
        for cand in self.engine.dictionary().lookup(trimmed) {
            if seen.insert(cand.text.clone()) {
                out.push(cand.text);
                if out.len() >= limit {
                    break;
                }
            }
        }
        (out, vec![])
    }
    pub fn start_prediction_rerank(
        &mut self,
        reading: &str,
        context: &str,
        private: bool,
        candidates: &[String],
    ) -> Option<u64> {
        if !self.engine.ai_enabled() || private || candidates.len() < 2 || reading.trim().is_empty()
        {
            return None;
        }
        let req = Request {
            reading: reading.to_string(),
            context: context.to_string(),
            kind: InputKind::Normal,
            private,
        };
        let metadata: Vec<CandidateMetadata> = candidates
            .iter()
            .enumerate()
            .map(|(idx, _)| CandidateMetadata {
                candidate_id: idx as u32,
                original_reading: reading.to_string(),
                candidate_reading: reading.to_string(),
                edit_kind: EditKind::Exact,
                mozc_rank: Some(idx as u32),
                mozc_cost: None,
            })
            .collect();
        let snap = self
            .engine
            .submit_external_with_metadata(req, candidates.to_vec(), metadata)
            .ok()?;
        (snap.detail == "reranking_pending").then_some(snap.revision)
    }
    pub fn set_legacy_rules(&mut self, enabled: bool) {
        self.enable_legacy_rules = enabled;
    }
    pub fn status(&self) -> Value {
        json!({
            "engine": if self.v2.is_some() {
                "kaeru_v2"
            } else {
                "sample_dictionary"
            },
            "model": self.engine.model_name,
            "history_enabled": self.engine.history_enabled(),
            "history_entries": self.engine.history_len(),
            "user_dictionary_entries": self.engine.dictionary().user_entry_count(),
            "scope": "single browser scratchpad; no OS input integration",
            "candidate_policy": "up to 64 distinct candidates (8 per page); per-segment selection and boundary resizing supported",
        })
    }
    pub fn cancel(&mut self) {
        self.engine.cancel_current();
        self.active = None;
    }
    pub fn submit(&mut self, request: Request) -> Result<Value, String> {
        self.submit_inner_options(request, "", &[], false, true, None)
    }
    pub fn submit_unified(
        &mut self,
        request: Request,
        user_dict: &[crate::config::UserDictEntry],
        include_prefix: bool,
        start_ai: bool,
    ) -> Result<Value, String> {
        self.submit_inner_options(request, "", user_dict, include_prefix, start_ai, None)
    }
    pub fn submit_unified_with_raw_ascii(
        &mut self,
        request: Request,
        raw_ascii: &str,
        user_dict: &[crate::config::UserDictEntry],
        include_prefix: bool,
        start_ai: bool,
    ) -> Result<Value, String> {
        self.submit_inner_options(
            request,
            raw_ascii,
            user_dict,
            include_prefix,
            start_ai,
            None,
        )
    }
    pub(crate) fn submit_inner_options(
        &mut self,
        request: Request,
        raw_ascii: &str,
        user_dict: &[crate::config::UserDictEntry],
        include_prefix: bool,
        start_ai: bool,
        prepared: Option<Prepared>,
    ) -> Result<Value, String> {
        self.cancel();
        validate_request(&request).map_err(str::to_owned)?;
        // Gate before Mozc receives anything, including for empty compositions.
        if request.kind != InputKind::Normal || request.reading.is_empty() {
            let snapshot = self.engine.submit(request)?;
            return Ok(json!(snapshot));
        }
        // Fast path: 100% Mozc-free Kaeru v2 Neural Reading-Cursor Engine
        if let Some(model) = &self.v2 {
            let req = full_request(
                request.reading.clone(),
                raw_ascii.into(),
                request.context.clone(),
                request.private,
                self.max_candidates,
            );
            let ready = model.convert(&req, &self.style_rules, prepared)?;
            let v2_cands = ready.result.candidates;
            let mut seg_cands: Vec<SegmentCandidate> = Vec::with_capacity(v2_cands.len() + 2);
            let mut seen = HashSet::new();
            let mut user_surfaces = HashSet::new();
            for cand in v2_cands {
                let text = style(&cand.text, &self.style_rules);
                if !text.is_empty() && text.chars().count() <= 256 && seen.insert(text.clone()) {
                    if cand.source == "user_dictionary" {
                        user_surfaces.insert(text.clone());
                    }
                    seg_cands.push(SegmentCandidate {
                        text,
                        source: cand.source,
                        cost: None,
                    });
                }
            }
            let norm_hira = normalize(&request.reading);
            for lit in [norm_hira.clone(), to_katakana(&norm_hira)] {
                if !lit.is_empty()
                    && lit.chars().count() <= 256
                    && seen.insert(lit.clone())
                    && seg_cands.len() < 64
                {
                    seg_cands.push(SegmentCandidate {
                        text: lit,
                        source: "literal".into(),
                        cost: None,
                    });
                }
            }
            let selected_text = seg_cands
                .first()
                .map(|c| c.text.clone())
                .unwrap_or_else(|| request.reading.clone());

            let segments: Vec<SegmentState> = {
                let segmented = ready.segments;
                if segmented.len() > 1 {
                    segmented
                        .into_iter()
                        .enumerate()
                        .map(|(idx, (seg_r, seg_s, items))| {
                            let mut sc_list = Vec::with_capacity(items.len());
                            let mut sc_seen = HashSet::new();
                            let styled_sel = style(&seg_s, &self.style_rules);
                            if sc_seen.insert(styled_sel.clone()) {
                                sc_list.push(SegmentCandidate {
                                    text: styled_sel.clone(),
                                    source: "cursor_beam".into(),
                                    cost: None,
                                });
                            }
                            for item in items {
                                let t = style(&item.text, &self.style_rules);
                                if !t.is_empty() && sc_seen.insert(t.clone()) {
                                    sc_list.push(SegmentCandidate {
                                        text: t,
                                        source: item.source,
                                        cost: None,
                                    });
                                }
                            }
                            SegmentState {
                                index: idx,
                                reading: seg_r,
                                selected_index: 0,
                                selected_text: styled_sel,
                                total_candidates: sc_list.len(),
                                candidates: sc_list,
                            }
                        })
                        .collect()
                } else {
                    vec![SegmentState {
                        index: 0,
                        reading: request.reading.clone(),
                        selected_index: 0,
                        selected_text: selected_text.clone(),
                        total_candidates: seg_cands.len(),
                        candidates: seg_cands.clone(),
                    }]
                }
            };

            let candidates = seg_cands
                .into_iter()
                .map(|c| crate::Candidate {
                    text: c.text,
                    source: c.source,
                })
                .collect();
            let snapshot = self.engine.submit_external_candidates_with_segments(
                request.clone(),
                candidates,
                Vec::new(),
                Vec::new(),
            )?;
            let n_segs = segments.len();
            let seg0_texts: Vec<String> =
                segments.iter().map(|s| s.selected_text.clone()).collect();
            let seg0_concat: String = seg0_texts.iter().map(|s| s.as_str()).collect();
            let candidates: Vec<CombinedChoice> = snapshot
                .candidates
                .iter()
                .map(|c| {
                    if n_segs == 1 {
                        CombinedChoice {
                            text: c.text.clone(),
                            segment_texts: vec![c.text.clone()],
                            ..Default::default()
                        }
                    } else if c.text == seg0_concat {
                        CombinedChoice {
                            text: c.text.clone(),
                            segment_texts: seg0_texts.clone(),
                            ..Default::default()
                        }
                    } else {
                        let mut st = vec![String::new(); n_segs];
                        st[0] = c.text.clone();
                        CombinedChoice {
                            text: c.text.clone(),
                            segment_texts: st,
                            span_overrides: vec![SpanOverride {
                                start_segment: 0,
                                end_segment: n_segs as u32,
                                reading: request.reading.clone(),
                                text: c.text.clone(),
                            }],
                        }
                    }
                })
                .collect();
            self.active = Some(ActiveSession {
                revision: snapshot.revision,
                request,
                segments,
                focused_segment: 0,
                segment_editing: false,
                committed: false,
                candidates,
                user_surfaces,
            });
            return Ok(self.project(snapshot));
        }

        let started = Instant::now();
        let typo_variants = expand_reading_variants(&request.reading, self.enable_legacy_rules);
        let enable_legacy_rules = self.enable_legacy_rules;
        {
            let mut user_surfaces = HashSet::new();
            let build_sample_for = |reading_str: &str, user_surfaces: &mut HashSet<String>| {
                let req_for = Request {
                    reading: reading_str.to_string(),
                    context: request.context.clone(),
                    kind: request.kind.clone(),
                    private: request.private,
                };
                let seg_readings = self.engine.dictionary().segment_readings(reading_str);
                let mut segs: Vec<SegmentState> = seg_readings
                    .iter()
                    .enumerate()
                    .map(|(i, r)| build_sample_segment_state(i, r, &self.engine, request.private))
                    .collect();
                if enable_legacy_rules {
                    apply_sentence_and_context_patterns(&req_for, &mut segs, &self.engine);
                }
                let full_u = self.engine.dictionary().user_entries(reading_str);
                let mut ch = if segs.is_empty() {
                    Vec::new()
                } else {
                    build_combined_choices(&segs, 0, true, &full_u, user_surfaces)
                        .unwrap_or_default()
                };
                let hira = normalize(reading_str);
                let kata = to_katakana(&hira);
                for lit in [hira, kata] {
                    if !lit.is_empty() && !ch.iter().any(|c| c.text == lit) && ch.len() < 64 {
                        let mut seg_texts: Vec<String> =
                            segs.iter().map(|s| s.selected_text.clone()).collect();
                        if let Some(first_seg) = seg_texts.first_mut() {
                            *first_seg = lit.clone();
                        } else {
                            seg_texts.push(lit.clone());
                        }
                        ch.push(CombinedChoice {
                            text: lit,
                            segment_texts: seg_texts,
                            ..Default::default()
                        });
                    }
                }
                (segs, ch)
            };

            let (mut segments, orig_choices) =
                build_sample_for(&request.reading, &mut user_surfaces);
            let orig_surface_set: HashSet<String> =
                orig_choices.iter().map(|c| c.text.clone()).collect();
            let mut built_choices = orig_choices;
            let mut active_typo: Option<(String, EditKind)> = None;

            if let Some((corr_reading, edit_kind)) = typo_variants.first().cloned() {
                let (mut corr_segments, mut corr_choices) =
                    build_sample_for(&corr_reading, &mut user_surfaces);
                corr_choices.retain(|c| !orig_surface_set.contains(&c.text));
                let preserve_exact_top1 = edit_kind == EditKind::Dakuten
                    && segments.len() == 1
                    && segments[0].candidates.first().is_some_and(|c| {
                        c.source != "literal"
                            && c.source != "sample_segmentation"
                            && normalize(&c.text) != normalize(&request.reading)
                    });
                if !corr_choices.is_empty() {
                    active_typo = Some((corr_reading, edit_kind));
                    if preserve_exact_top1 {
                        // Tier 2 Suggestion: keep exact reading's #1 at index 0, insert typo #1 at index 1.
                        for (insert_pos, corr) in corr_choices.into_iter().take(2).enumerate() {
                            if !built_choices.iter().any(|c| c.text == corr.text)
                                && built_choices.len() < 64
                            {
                                let idx = (insert_pos + 1).min(built_choices.len());
                                built_choices.insert(idx, corr.clone());
                                if segments.len() == 1 && segments[0].candidates.len() < 64 {
                                    let seg_idx =
                                        (insert_pos + 1).min(segments[0].candidates.len());
                                    segments[0].candidates.insert(
                                        seg_idx,
                                        SegmentCandidate {
                                            text: corr.text,
                                            source: "typo_correction".into(),
                                            cost: None,
                                        },
                                    );
                                    segments[0].total_candidates = segments[0].candidates.len();
                                }
                            }
                        }
                    } else {
                        for orig in built_choices {
                            if !corr_choices.iter().any(|c| c.text == orig.text)
                                && corr_choices.len() < 64
                            {
                                let mut adjusted = orig;
                                if adjusted.segment_texts.len() != corr_segments.len() {
                                    adjusted.segment_texts = corr_segments
                                        .iter()
                                        .map(|s| s.selected_text.clone())
                                        .collect();
                                    if let Some(first) = adjusted.segment_texts.first_mut() {
                                        *first = adjusted.text.clone();
                                    }
                                }
                                corr_choices.push(adjusted);
                            }
                        }
                        if corr_segments.len() == 1 && segments.len() == 1 {
                            for cand in &segments[0].candidates {
                                if !corr_segments[0]
                                    .candidates
                                    .iter()
                                    .any(|c| c.text == cand.text)
                                    && corr_segments[0].candidates.len() < 64
                                {
                                    corr_segments[0].candidates.push(cand.clone());
                                }
                            }
                            corr_segments[0].total_candidates = corr_segments[0].candidates.len();
                        }
                        segments = corr_segments;
                        built_choices = corr_choices;
                    }
                }
            }

            if include_prefix && !user_dict.is_empty() {
                let norm_r = normalize(&request.reading);
                let mut prefix_hits = Vec::new();
                for entry in user_dict {
                    let norm_e = normalize(&entry.reading);
                    if !norm_e.is_empty()
                        && norm_e.starts_with(&norm_r)
                        && !built_choices.iter().any(|c| c.text == entry.surface)
                    {
                        user_surfaces.insert(entry.surface.clone());
                        prefix_hits.push(CombinedChoice {
                            text: entry.surface.clone(),
                            segment_texts: vec![entry.surface.clone()],
                            ..Default::default()
                        });
                    }
                }
                if !prefix_hits.is_empty() {
                    prefix_hits.extend(built_choices);
                    built_choices = prefix_hits;
                }
            }

            let build_meta = |texts: &[String]| -> Vec<CandidateMetadata> {
                texts
                    .iter()
                    .enumerate()
                    .map(|(idx, text)| {
                        let is_orig = orig_surface_set.contains(text);
                        let (cand_reading, edit_kind) = match (&active_typo, is_orig) {
                            (Some((cr, ek)), false) => (cr.clone(), *ek),
                            _ => (request.reading.clone(), EditKind::Exact),
                        };
                        CandidateMetadata {
                            candidate_id: idx as u32,
                            original_reading: request.reading.clone(),
                            candidate_reading: cand_reading,
                            edit_kind,
                            mozc_rank: None,
                            mozc_cost: None,
                        }
                    })
                    .collect()
            };

            let snapshot = if segments.len() <= 1 && typo_variants.is_empty() && !include_prefix {
                let texts: Vec<String> = segments
                    .first()
                    .map(|s| s.candidates.iter().map(|c| c.text.clone()).collect())
                    .unwrap_or_default();
                let s = if texts.is_empty() {
                    self.engine.submit(request.clone())?
                } else {
                    let meta = build_meta(&texts);
                    self.engine
                        .submit_external_with_metadata(request.clone(), texts, meta)?
                };
                if let Some(seg) = segments.first_mut() {
                    seg.candidates = s
                        .candidates
                        .iter()
                        .map(|c| SegmentCandidate {
                            text: c.text.clone(),
                            source: c.source.clone(),
                            cost: None,
                        })
                        .collect();
                    seg.total_candidates = seg.candidates.len();
                    if let Some(first) = seg.candidates.first() {
                        seg.selected_text = first.text.clone();
                    }
                }
                s
            } else {
                let texts: Vec<String> = built_choices.iter().map(|c| c.text.clone()).collect();
                let meta = build_meta(&texts);
                let s = self
                    .engine
                    .submit_external_with_metadata(request.clone(), texts, meta)?;
                if segments.len() == 1 {
                    if let Some(seg) = segments.first_mut() {
                        seg.candidates = s
                            .candidates
                            .iter()
                            .map(|c| SegmentCandidate {
                                text: c.text.clone(),
                                source: c.source.clone(),
                                cost: None,
                            })
                            .collect();
                        seg.total_candidates = seg.candidates.len();
                        if let Some(first) = seg.candidates.first() {
                            seg.selected_text = first.text.clone();
                        }
                    }
                }
                s
            };
            if start_ai && !request.private {
                log(LogEvent::SlowConversion {
                    route: Route::Dictionary,
                    reading_len: request.reading.chars().count(),
                    candidates: snapshot.candidates.len(),
                    elapsed: started.elapsed(),
                    ai: if snapshot.detail == "reranking_pending" {
                        Ai::Pending
                    } else {
                        Ai::Skipped
                    },
                });
            }
            let candidates = snapshot
                .candidates
                .iter()
                .map(|c| {
                    let seg_texts = if segments.len() == 1 {
                        vec![c.text.clone()]
                    } else if let Some(found) = built_choices.iter().find(|ch| ch.text == c.text) {
                        found.segment_texts.clone()
                    } else {
                        segments.iter().map(|s| s.selected_text.clone()).collect()
                    };
                    CombinedChoice {
                        text: c.text.clone(),
                        segment_texts: seg_texts,
                        ..Default::default()
                    }
                })
                .collect();
            self.active = Some(ActiveSession {
                revision: snapshot.revision,
                request,
                segments,
                focused_segment: 0,
                segment_editing: false,
                committed: false,
                candidates,
                user_surfaces,
            });
            Ok(self.project(snapshot))
        }
    }
    pub fn select_segment(
        &mut self,
        revision: u64,
        segment: usize,
        candidate_index: Option<usize>,
        select_current: Option<usize>,
    ) -> Result<Value, String> {
        let Some(active) = self.active.as_mut() else {
            return Err("no active conversion".into());
        };
        if active.revision != revision || active.committed {
            return Err("stale revision".into());
        }
        if segment >= active.segments.len() {
            return Err("invalid segment index".into());
        }
        if let Some(current_choice) = select_current {
            if active.segment_editing {
                let cur_seg = active.focused_segment;
                if let Some(chosen_text) = active.segments[cur_seg]
                    .candidates
                    .get(current_choice)
                    .map(|c| c.text.clone())
                {
                    active.segments[cur_seg].selected_index = current_choice;
                    active.segments[cur_seg].selected_text = chosen_text;
                }
            } else if let Some(choice) = active.candidates.get(current_choice) {
                if !choice.span_overrides.is_empty() {
                    active.segments = choice_segment_states(&active.segments, choice);
                    if segment >= active.segments.len() {
                        return Err("invalid segment index".into());
                    }
                }
                let seg_texts = if choice.span_overrides.is_empty() {
                    choice.segment_texts.clone()
                } else {
                    active
                        .segments
                        .iter()
                        .map(|s| s.selected_text.clone())
                        .collect()
                };
                for (i, seg) in active.segments.iter_mut().enumerate() {
                    if let Some(seg_text) = seg_texts.get(i) {
                        seg.selected_text = seg_text.clone();
                        if let Some(pos) = seg.candidates.iter().position(|c| &c.text == seg_text) {
                            if i == segment && candidate_index.is_none() && pos > 0 {
                                let cand = seg.candidates.remove(pos);
                                seg.candidates.insert(0, cand);
                                seg.selected_index = 0;
                            } else {
                                seg.selected_index = pos;
                            }
                        }
                    }
                }
            }
        }
        active.focused_segment = segment;
        active.segment_editing = true;
        if let Some(cand_idx) = candidate_index {
            let chosen = active.segments[segment]
                .candidates
                .get(cand_idx)
                .ok_or("invalid candidate index")?
                .text
                .clone();
            active.segments[segment].selected_index = cand_idx;
            active.segments[segment].selected_text = chosen;
        }
        let mut user_surfaces = active.user_surfaces.clone();
        let choices =
            build_combined_choices(&active.segments, segment, false, &[], &mut user_surfaces)?;
        let mut edit_req = active.request.clone();
        edit_req.private = true;
        let mut snapshot = self
            .engine
            .submit_external(edit_req, choices.iter().map(|c| c.text.clone()).collect())?;
        snapshot.detail = "segment_editing".into();
        let active = self.active.as_mut().unwrap();
        active.revision = snapshot.revision;
        active.candidates = choices;
        active.user_surfaces = user_surfaces;
        Ok(self.project(snapshot))
    }
    pub fn resize_segment(
        &mut self,
        revision: u64,
        segment: usize,
        delta: isize,
    ) -> Result<Value, String> {
        self.resize_selected_segment(revision, segment, delta, None)
    }
    pub fn resize_selected_segment(
        &mut self,
        revision: u64,
        segment: usize,
        delta: isize,
        select_current: Option<usize>,
    ) -> Result<Value, String> {
        let (private, old_segments) = {
            let Some(active) = self.active.as_ref() else {
                return Err("no active conversion".into());
            };
            if active.revision != revision || active.committed {
                return Err("stale revision".into());
            }
            if segment >= active.segments.len() || delta == 0 || !(-32..=32).contains(&delta) {
                return Err("invalid segment resize parameters".into());
            }
            (
                active.request.private,
                if active.segment_editing {
                    active.segments.clone()
                } else {
                    let choice = active
                        .candidates
                        .get(select_current.unwrap_or(0))
                        .ok_or("invalid candidate index")?;
                    choice_segment_states(&active.segments, choice)
                },
            )
        };
        if segment >= old_segments.len() {
            return Err("invalid segment index".into());
        }
        let tail_reading: String = old_segments[segment..]
            .iter()
            .map(|s| s.reading.as_str())
            .collect();
        let tail_chars: Vec<char> = tail_reading.chars().collect();
        let cur_len = old_segments[segment].reading.chars().count();
        let new_len_isize = cur_len as isize + delta;
        if new_len_isize < 1 || (new_len_isize as usize) > tail_chars.len() {
            return Err("segment boundary cannot move further".into());
        }
        let new_len = new_len_isize as usize;
        let first_reading: String = tail_chars[..new_len].iter().collect();
        let rest_reading: String = tail_chars[new_len..].iter().collect();

        let mut new_segments: Vec<SegmentState> = old_segments[..segment].to_vec();
        let mut user_surfaces = self
            .active
            .as_ref()
            .map(|a| a.user_surfaces.clone())
            .unwrap_or_default();

        if let Some(v2) = self.v2.as_mut() {
            let mut state = v2.lock();
            let v2 = state.get()?;
            let base_left = self
                .active
                .as_ref()
                .map(|a| a.request.context.split(" ||| ").next().unwrap_or(""))
                .unwrap_or("")
                .to_string();
            let mut left_ctx = base_left;
            for seg in &new_segments {
                left_ctx.push_str(&seg.selected_text);
            }
            let first_res = v2.convert(&kaeru_engine::ConvertRequest {
                reading: first_reading.clone(),
                left_context: left_ctx.clone(),
                raw_ascii: String::new(),
                private,
                max_candidates: 48,
                budget_ms: 350,
                allow_typos: true,
            })?;
            log_neural_conversion(&first_res, new_len, private);
            let mut sc_list = Vec::new();
            let mut sc_seen = HashSet::new();
            for cand in first_res.candidates {
                let mut t = cand.text;
                for rule in &self.style_rules {
                    if t.contains(&rule.from) {
                        t = t.replace(&rule.from, &rule.to);
                    }
                }
                if !t.is_empty() && sc_seen.insert(t.clone()) {
                    if cand.source == "user_dictionary" {
                        user_surfaces.insert(t.clone());
                    }
                    sc_list.push(SegmentCandidate {
                        text: t,
                        source: cand.source,
                        cost: None,
                    });
                }
            }
            let norm_first = normalize(&first_reading);
            for lit in [norm_first.clone(), to_katakana(&norm_first)] {
                if !lit.is_empty() && sc_seen.insert(lit.clone()) {
                    sc_list.push(SegmentCandidate {
                        text: lit,
                        source: "literal".into(),
                        cost: None,
                    });
                }
            }
            let first_sel = sc_list
                .first()
                .map(|c| c.text.clone())
                .unwrap_or_else(|| first_reading.clone());
            left_ctx.push_str(&first_sel);
            new_segments.push(SegmentState {
                index: segment,
                reading: first_reading,
                selected_index: 0,
                selected_text: first_sel,
                total_candidates: sc_list.len(),
                candidates: sc_list,
            });

            if !rest_reading.is_empty() {
                let rest_budget = (400 + (rest_reading.chars().count() * 12) as u32).min(1500);
                let rest_res = v2.convert(&kaeru_engine::ConvertRequest {
                    reading: rest_reading.clone(),
                    left_context: left_ctx,
                    raw_ascii: String::new(),
                    private,
                    max_candidates: 8,
                    budget_ms: rest_budget,
                    allow_typos: true,
                })?;
                log_neural_conversion(&rest_res, rest_reading.chars().count(), private);
                let rest_top = rest_res
                    .candidates
                    .first()
                    .map(|c| c.text.clone())
                    .unwrap_or_else(|| rest_reading.clone());
                let segmented = v2.segment_and_candidates(&rest_reading, &rest_top, private, 16);
                for (seg_r, seg_s, items) in segmented {
                    let idx = new_segments.len();
                    let mut rc_list = Vec::new();
                    let mut rc_seen = HashSet::new();
                    for item in items {
                        let mut t = item.text;
                        for rule in &self.style_rules {
                            if t.contains(&rule.from) {
                                t = t.replace(&rule.from, &rule.to);
                            }
                        }
                        if !t.is_empty() && rc_seen.insert(t.clone()) {
                            rc_list.push(SegmentCandidate {
                                text: t,
                                source: item.source,
                                cost: None,
                            });
                        }
                    }
                    let sel = rc_list.first().map(|c| c.text.clone()).unwrap_or(seg_s);
                    new_segments.push(SegmentState {
                        index: idx,
                        reading: seg_r,
                        selected_index: 0,
                        selected_text: sel,
                        total_candidates: rc_list.len(),
                        candidates: rc_list,
                    });
                }
            }
        } else {
            new_segments.push(build_sample_segment_state(
                segment,
                &first_reading,
                &self.engine,
                private,
            ));
            if !rest_reading.is_empty() {
                for r in self.engine.dictionary().segment_readings(&rest_reading) {
                    let idx = new_segments.len();
                    new_segments.push(build_sample_segment_state(idx, &r, &self.engine, private));
                }
            }
        }

        let choices =
            build_combined_choices(&new_segments, segment, false, &[], &mut user_surfaces)?;
        let edit_req = {
            let active = self.active.as_ref().unwrap();
            let mut r = active.request.clone();
            r.private = true;
            r
        };
        let mut snapshot = self
            .engine
            .submit_external(edit_req, choices.iter().map(|c| c.text.clone()).collect())?;
        snapshot.detail = "segment_editing".into();
        let active = self.active.as_mut().unwrap();
        active.revision = snapshot.revision;
        active.segments = new_segments;
        active.focused_segment = segment;
        active.segment_editing = true;
        active.candidates = choices;
        active.user_surfaces = user_surfaces;
        Ok(self.project(snapshot))
    }
    fn project(&mut self, mut snapshot: Snapshot) -> Value {
        if self.v2.is_none()
            && !self.explicit_user_surfaces.is_empty()
            && snapshot.candidates.len() > 2
        {
            // Keep explicitly user-registered words visible near the top (at most rank 2)
            // even after AI reranking, so personal names/terms never vanish off page 1.
            let is_pinned = |text: &str| {
                self.explicit_user_surfaces
                    .iter()
                    .any(|s| text == s || text.starts_with(s.as_str()))
            };
            let mut insert_at = 1usize;
            let mut idx = 2usize;
            while idx < snapshot.candidates.len() && insert_at < 4 {
                if is_pinned(&snapshot.candidates[idx].text) {
                    let item = snapshot.candidates.remove(idx);
                    snapshot.candidates.insert(insert_at, item);
                    insert_at += 1;
                }
                idx += 1;
            }
        }
        let revision = snapshot.revision;
        let mut result = json!(snapshot);
        if let Some(active) = self.active.as_mut().filter(|a| a.revision == revision) {
            for candidate in &snapshot.candidates {
                if matches!(
                    candidate.source.as_str(),
                    "zenz_verified_draft" | "mozc_segment_refined"
                ) && !active.candidates.iter().any(|c| c.text == candidate.text)
                {
                    let n = active.segments.len();
                    let mut texts = vec![String::new(); n];
                    texts[0] = candidate.text.clone();
                    active.candidates.push(CombinedChoice {
                        text: candidate.text.clone(),
                        segment_texts: texts,
                        span_overrides: vec![SpanOverride {
                            start_segment: 0,
                            end_segment: n as u32,
                            reading: active.segments.iter().map(|s| s.reading.as_str()).collect(),
                            text: candidate.text.clone(),
                        }],
                    });
                }
            }
            let order_texts: Vec<String> =
                snapshot.candidates.iter().map(|c| c.text.clone()).collect();
            let mut reordered_choices = Vec::with_capacity(active.candidates.len());
            for text in &order_texts {
                if let Some(pos) = active.candidates.iter().position(|c| &c.text == text) {
                    reordered_choices.push(active.candidates.remove(pos));
                }
            }
            reordered_choices.append(&mut active.candidates);
            reordered_choices.truncate(snapshot.candidates.len());
            active.candidates = reordered_choices;

            if !active.segment_editing && snapshot.phase == "reranked" {
                if active.segments.len() == 1 {
                    let seg = &mut active.segments[0];
                    let mut reordered_seg = Vec::with_capacity(seg.candidates.len());
                    for text in &order_texts {
                        if let Some(pos) = seg.candidates.iter().position(|c| &c.text == text) {
                            reordered_seg.push(seg.candidates.remove(pos));
                        }
                    }
                    reordered_seg.append(&mut seg.candidates);
                    seg.candidates = reordered_seg;
                    seg.selected_index = 0;
                    if let Some(first) = seg.candidates.first() {
                        seg.selected_text = first.text.clone();
                    }
                } else if let Some(top) = active.candidates.first() {
                    for (i, seg) in active.segments.iter_mut().enumerate() {
                        if let Some(seg_text) = top.segment_texts.get(i) {
                            seg.selected_text = seg_text.clone();
                            if let Some(pos) =
                                seg.candidates.iter().position(|c| &c.text == seg_text)
                            {
                                seg.selected_index = pos;
                            }
                        }
                    }
                }
            }
            let candidate_segment_texts: Vec<Vec<String>> = active
                .candidates
                .iter()
                .map(|c| c.segment_texts.clone())
                .collect();
            result["candidate_segment_texts"] = json!(candidate_segment_texts);
            if !active.segment_editing {
                let candidate_segments: Vec<Value> = active
                    .candidates
                    .iter()
                    .map(|c| {
                        json!(choice_segment_states(&active.segments, c)
                            .iter()
                            .map(|s| {
                                json!({"reading": s.reading, "selected_text": s.selected_text})
                            })
                            .collect::<Vec<_>>())
                    })
                    .collect();
                result["candidate_segments"] = json!(candidate_segments);
            }
            result["candidate_span_overrides"] = json!(active
                .candidates
                .iter()
                .map(|c| &c.span_overrides)
                .collect::<Vec<_>>());
            result["segments"] = json!(active.segments);
            result["focused_segment"] = json!(active.focused_segment);
            result["selected_index"] =
                json!(active.segments[active.focused_segment].selected_index);
        }
        result
    }
    pub fn poll(&mut self, revision: u64) -> Result<Value, String> {
        let snapshot = self.engine.poll(revision).ok_or("stale revision")?;
        Ok(self.project(snapshot))
    }
    pub(crate) fn is_repaired_segment(&self, index: usize, text: &str) -> bool {
        self.active
            .as_ref()
            .and_then(|a| a.segments.get(index))
            .is_some_and(|s| {
                s.candidates
                    .iter()
                    .any(|c| c.source == "kaeru_neural_typo" && c.text == text)
            })
    }

    pub(crate) fn is_repair(&self, text: &str) -> bool {
        self.engine.is_repair(text)
            || self.active.as_ref().is_some_and(|a| {
                a.segment_editing
                    && a.candidates
                        .iter()
                        .find(|c| c.text == text)
                        .is_some_and(|c| {
                            c.segment_texts
                                .iter()
                                .enumerate()
                                .any(|(i, t)| self.is_repaired_segment(i, t))
                        })
            })
    }

    pub fn commit(&mut self, revision: u64, text: &str) -> Result<Value, String> {
        let committed_text = self.engine.commit_text(revision, text)?;
        let repaired = self.is_repair(&committed_text);
        if let Some(active) = self.active.as_mut().filter(|a| a.revision == revision) {
            if !active.committed {
                active.committed = true;
                let prev_surface = self.last_v2_commit_surface.clone();
                let reading = active.request.reading.clone();
                let is_normal_public =
                    !active.request.private && active.request.kind == InputKind::Normal;
                if is_normal_public && self.engine.history_enabled() && !repaired {
                    if let Some(prev) = prev_surface.as_deref() {
                        self.engine
                            .record_history_bigram(prev, &reading, &committed_text);
                    }
                    if let Some(v2) = self.v2.as_mut() {
                        v2.lexical.personal_mut().record_commit_with_prev(
                            prev_surface.as_deref(),
                            &reading,
                            &committed_text,
                            false,
                        );
                    }
                    let mut chain_tail = committed_text.clone();
                    if active.segments.len() > 1 {
                        if let Some(choice) =
                            active.candidates.iter().find(|c| c.text == committed_text)
                        {
                            let seg_pairs: Vec<(String, String)> =
                                choice_segment_states(&active.segments, choice)
                                    .into_iter()
                                    .map(|seg| (seg.reading, seg.selected_text))
                                    .collect();
                            if !seg_pairs.is_empty() {
                                if let Some(v2) = self.v2.as_mut() {
                                    v2.lexical.personal_mut().record_segment_chain(
                                        prev_surface.as_deref(),
                                        &seg_pairs,
                                        false,
                                    );
                                }
                                self.engine.record_segment_chain_history(
                                    prev_surface.as_deref(),
                                    &seg_pairs,
                                );
                                if let Some((_, last_seg)) = seg_pairs.last() {
                                    chain_tail = last_seg.clone();
                                }
                            }
                        }
                    }
                    self.last_v2_commit_surface = if kaeru_engine::should_break_chain(&chain_tail) {
                        None
                    } else {
                        Some(chain_tail)
                    };
                } else {
                    self.last_v2_commit_surface = None;
                }
            }
        }
        Ok(json!({"text": committed_text}))
    }
    /// Removes a specific learned `(reading, surface)` entry from both v2 personal index and persisted history.
    pub fn delete_learning_entry(&mut self, reading: &str, surface: &str) -> bool {
        let mut removed = self.engine.delete_history_entry(reading, surface);
        if let Some(v2) = self.v2.as_mut() {
            if v2
                .lexical
                .personal_mut()
                .remove_history_entry(reading, surface)
            {
                removed = true;
            }
        }
        removed
    }

    /// Resolves a surface string (kanji/katakana/hiragana mix) into a normalized hiragana reading
    /// for reconversion (`Henkan` while `Idle` with text selected).
    pub fn reading_for_surface(&self, surface: &str) -> String {
        let trimmed = surface.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        let mut hist = self.engine.history_entries_snapshot();
        hist.sort_by_key(|e| std::cmp::Reverse((e.2, e.3)));
        if let Some((r, _, _, _)) = hist.iter().find(|(_, s, _, _)| s == trimmed) {
            return normalize(r);
        }
        if let Some(v2) = self.v2.as_ref() {
            let chars: Vec<char> = trimmed.chars().collect();
            let n = chars.len();
            let mut out = String::with_capacity(trimmed.len() * 2);
            let mut i = 0;
            while i < n {
                let mut matched = false;
                let max_len = (n - i).min(8);
                for len in (2..=max_len).rev() {
                    let sub: String = chars[i..i + len].iter().collect();
                    if let Some(first_r) = v2.lexical.kanji.multi_readings(&sub).into_iter().next()
                    {
                        out.push_str(first_r);
                        i += len;
                        matched = true;
                        break;
                    }
                }
                if matched {
                    continue;
                }
                let ch = chars[i];
                if ('\u{3041}'..='\u{3096}').contains(&ch) || ch == 'ー' {
                    out.push(ch);
                } else if ('\u{30A1}'..='\u{30F6}').contains(&ch) {
                    out.push(char::from_u32(ch as u32 - 0x60).unwrap_or(ch));
                } else if let Some(first_r) =
                    v2.lexical.kanji.single_readings(ch).into_iter().next()
                {
                    out.push_str(first_r);
                } else {
                    out.push(ch);
                }
                i += 1;
            }
            return normalize(&out);
        }
        normalize(trimmed)
    }
}
