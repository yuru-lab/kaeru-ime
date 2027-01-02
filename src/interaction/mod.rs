//! Core IME conversion session coordinating Kaeru v2 (`kaeru-engine`), learning, and demo fallback.
mod segments;
#[cfg(test)]
mod tests;

pub use segments::{to_katakana, CombinedChoice, SegmentCandidate, SegmentState, SpanOverride};

use crate::diag_log::{log, Ai, Cause, LogEvent, Op, Route};
use crate::dictionary::normalize;
use crate::engine::{is_repair_source, Engine, CORRECTION};
use crate::{validate_request, CandidateMetadata, EditKind, InputKind, Request, Snapshot};
use segments::{
    build_combined_choices, build_sample_segment_state, choice_segment_states,
};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::{atomic::AtomicBool, Arc, Mutex};
use std::time::{Duration, Instant};

type Model = kaeru_engine::decoder::ResidentEngine;
type NeuralEngine = kaeru_engine::ConversionEngine;

pub(crate) struct Delivery<'a> {
    pub repairs: &'a mut Vec<String>,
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
    if rules.is_empty() {
        return raw.to_owned();
    }
    let mut text = String::with_capacity(raw.len());
    let mut rest = raw;
    while !rest.is_empty() {
        let rule = rules
            .iter()
            .filter(|r| !r.from.is_empty() && rest.starts_with(&r.from))
            .max_by_key(|r| r.from.len());
        if let Some(r) = rule {
            // A preferred spelling can itself start with the old spelling.
            let used = if r.to.starts_with(&r.from) && rest.starts_with(&r.to) {
                r.to.len()
            } else {
                r.from.len()
            };
            text.push_str(&r.to);
            rest = &rest[used..];
            if text.len() > 4 * 256 {
                return raw.to_owned();
            }
        } else {
            let ch = rest.chars().next().unwrap();
            text.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    if text.is_empty() || text.chars().count() > 256 || text.chars().any(char::is_control) {
        return raw.to_owned();
    }
    text
}

fn styled_candidate(raw: &str, source: &str, rules: &[crate::config::StyleRule]) -> String {
    match source {
        "user_dictionary" | "literal" => raw.to_owned(),
        _ => style(raw, rules),
    }
}

fn project_neural_candidate(
    c: kaeru_engine::CandidateItem,
    rules: &[crate::config::StyleRule],
) -> SegmentCandidate {
    let text = styled_candidate(&c.text, &c.source, rules);
    // Lattice, timeout and tagged corrections can all change the reading.
    let source = if c.edit_kind != kaeru_engine::EditKind::Exact && !is_repair_source(&c.source) {
        CORRECTION.into()
    } else {
        c.source
    };
    SegmentCandidate {
        text,
        source,
        cost: None,
    }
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
            let text = styled_candidate(&c.text, &c.source, rules);
            (!text.is_empty() && text.chars().count() <= 256).then_some((c, text))
        }) {
            // The original reading has no verified segment boundaries for a repair.
            if leader.edit_kind == kaeru_engine::EditKind::Exact
                && leader.source != "user_dictionary"
            {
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

#[derive(Clone)]
struct Neural {
    clear_pending: Arc<AtomicBool>,
    model: Arc<Mutex<Model>>,
    lexical: Arc<kaeru_engine::LexicalPredictor<kaeru_engine::VocabTrie>>,
}

impl Neural {
    fn convert_lexical_fallback(
        &self,
        request: &kaeru_engine::ConvertRequest,
        rewriters: &kaeru_engine::RewriterConfig,
    ) -> Conversion {
        Conversion {
            result: self.lexical.convert_lexical(request, rewriters),
            segments: Vec::new(),
        }
    }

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
        let rewriters = state.config().rewriters.clone();
        let Ok(engine) = state.get() else {
            return Ok(self.convert_lexical_fallback(request, &rewriters));
        };
        let result = match engine.convert(request) {
            Ok(res) => res,
            Err(_) => return Ok(self.convert_lexical_fallback(request, &rewriters)),
        };
        log_neural_conversion(&result, request.reading.chars().count(), request.private);
        Ok(Conversion::new(engine, request, result, rules))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Model> {
        let mut state = self.model.lock().expect("neural inference worker panicked");
        self.clear_if_pending(&mut state);
        state
    }

    fn clear_if_pending(&self, state: &mut Model) {
        if self.clear_pending.swap(false, std::sync::atomic::Ordering::AcqRel) {
            if let Model::Loaded(engine) = state {
                engine.clear_context();
            }
        }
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

mod ranking;
pub(crate) use ranking::Popup;

struct ActiveSession {
    revision: u64,
    request: Request,
    segments: Vec<SegmentState>,
    focused_segment: usize,
    segment_editing: bool,
    candidates: Vec<CombinedChoice>,
}

#[cfg(test)]
pub(crate) type TestConvertFn = fn(&str, &str, &str) -> Vec<String>;

struct LearnedWords {
    words: Vec<(String, String)>,
    standalone: bool,
    explicit_correction: Option<(String, String)>,
}

pub struct Session {
    pub engine: Engine,
    v2: Option<Neural>,
    active: Option<ActiveSession>,
    pub candidate_cost_cutoff: i32,
    pub max_candidates: usize,
    pub style_rules: Vec<crate::config::StyleRule>,
    pub(crate) last_word: Option<(String, String)>,
    staging: Option<crate::learning::Revocation>,
    pending_learning: Option<LearnedWords>,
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
            candidate_cost_cutoff: 0,
            max_candidates: 64,
            style_rules: Vec::new(),
            last_word: None,
            staging: None,
            pending_learning: None,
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
        if text.is_empty() {
            return None;
        }
        let normalized = normalize(reading);
        let reading = normalized.as_str();
        if self
            .active
            .as_ref()
            .is_some_and(|a| a.request.reading == reading)
            && self.is_repair(text)
        {
            return None;
        }
        if !reading.is_empty() {
            let mut matches = self
                .engine
                .dictionary()
                .registered_prefix(reading)
                .filter_map(|(r, s)| (s == text).then_some(r));
            if let Some(first) = matches.next() {
                return (first == reading || matches.next().is_none()).then(|| first.to_owned());
            }
        }
        let kana = kaeru_engine::typo::normalize_hiragana(text);
        if kana
            .chars()
            .all(|c| ('ぁ'..='ゖ').contains(&c) || c == 'ー')
        {
            return kana.starts_with(reading).then_some(kana);
        }
        if !self.is_v2() {
            if reading.is_empty() {
                return None;
            }
            if self
                .engine
                .dictionary()
                .lookup(reading)
                .iter()
                .any(|c| c.text == text)
            {
                return Some(reading.to_owned());
            }
            if !self.engine.learning_enabled() {
                return None;
            }
            let mut matches = self
                .engine
                .learning_entries_snapshot()
                .into_iter()
                .filter_map(|(r, s, _, _)| (s == text && r.starts_with(reading)).then_some(r));
            let first = matches.next()?;
            return matches.next().is_none().then_some(first);
        }
        let lex = &self.v2.as_ref()?.lexical;
        let aligner = kaeru_engine::ReadingAligner::new(&lex.kanji, None);
        if !reading.is_empty() && aligner.verify_surface(reading, text, 0).complete {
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

    pub(crate) fn can_commit(&self, revision: u64) -> bool {
        self.active.as_ref().is_some_and(|a| a.revision == revision)
            && self.engine.can_commit(revision)
    }

    pub(crate) fn break_chain(&mut self) {
        self.last_word = None;
    }

    pub(crate) fn clear_context(&mut self) {
        self.pending_learning = None;
        self.break_chain();
        if let Some(v2) = &mut self.v2 {
            v2.clear_pending.store(true, std::sync::atomic::Ordering::Release);
            if let Ok(mut state) = v2.model.try_lock() {
                v2.clear_if_pending(&mut state);
            }
            v2.lexical.personal_mut().clear_session_context();
        }
    }

    pub(crate) fn record_explicit_correction(&mut self, reading: &str, surface: &str) {
        if !self.engine.learning_enabled() || reading.trim().is_empty() || surface.trim().is_empty()
        {
            return;
        }
        if self.staging.is_some() {
            // Delivery confirmation is active (macOS/Windows): only record if host delivery
            // succeeds and learning was not excluded or revoked.
            if let Some(pending) = self.pending_learning.as_mut() {
                pending.explicit_correction = Some((reading.to_owned(), surface.to_owned()));
            }
            return;
        }
        if let Some(v2) = self.v2.as_ref() {
            v2.lexical
                .personal_mut()
                .record_explicit_correction(reading, surface);
        }
    }

    pub(crate) fn record_word(&mut self, reading: &str, surface: &str) {
        let request = Request {
            reading: reading.into(),
            context: String::new(),
            kind: InputKind::Normal,
            private: false,
        };
        self.learn(&request, surface, &[]);
    }

    fn learn(&mut self, request: &Request, text: &str, segments: &[(String, String)]) {
        if !self.engine.learning_enabled()
            || crate::learning::is_excluded_from_learning(request, text)
        {
            self.break_chain();
            return;
        }
        if self.engine.reload_learning_if_changed() {
            self.sync_v2_learning();
        }
        use kaeru_engine::LexiconProvider;

        let mono = [(request.reading.clone(), text.to_owned())];
        let units = if segments.is_empty() {
            &mono[..]
        } else {
            segments
        };
        let mut words = Vec::new();
        for (r, s) in units {
            if self.engine.dictionary().contains_word(r, s) {
                words.push((r.clone(), s.clone()));
                continue;
            }
            let Some(v2) = self.v2.as_ref() else {
                // The dictionary-only path cannot establish arbitrary phrase boundaries.
                if crate::learning::is_noun_compound_part(r, s)
                    || (r == s
                        && r.chars().all(|c| ('ぁ'..='ん').contains(&c))
                        && r.chars().count() <= 6)
                {
                    words.push((r.clone(), s.clone()));
                }
                continue;
            };
            // Keep the lexicon noun, never its polite verb ending or the entire clause.
            if let Some((stem, noun)) = ["しました", "します", "いたします", "いたしました"]
                .iter()
                .find_map(|suffix| r.strip_suffix(suffix).zip(s.strip_suffix(suffix)))
                .filter(|(stem, noun)| {
                    v2.lexical.lexicon.exact_lookup(stem, 64).iter()
                        .any(|e| matches!(e.pos_cat, 1 | 2) && e.surface == *noun)
                })
            {
                words.push((stem.to_owned(), noun.to_owned()));
                continue;
            }
            if segments.is_empty()
                && r.chars().count() <= 12
                && s.chars().count() <= 8
                && v2
                    .lexical
                    .lexicon
                    .exact_lookup(r, usize::MAX)
                    .iter()
                    .any(|e| matches!(e.pos_cat, 1..=5) && e.surface == *s)
            {
                words.push((r.clone(), s.clone()));
                continue;
            }
            let mut chunk = Vec::new();
            let mut rest = s.as_str();
            let mut pos = 0;
            let n = r.chars().count();
            let edges = v2.lexical.lexicon.lattice_edges(r);
            if segments.is_empty() && n <= 6 && s.chars().count() <= 4 {
                let single_stem = s.chars().count() == 2
                    && kaeru_engine::reading_cursor::is_kanji(s.chars().next().unwrap())
                    && matches!(s.chars().last(), Some('ぁ'..='ん'))
                    && kaeru_engine::ReadingAligner::new(&v2.lexical.kanji, None)
                        .verify_surface(r, s, 0)
                        .complete;
                let bound = edges
                    .iter()
                    .filter(|a| a.start_char == 0 && a.end_char < n && s.starts_with(&a.surface))
                    .any(|a| {
                        edges.iter().any(|b| {
                            b.start_char == a.end_char
                                && b.end_char == n
                                && matches!(
                                    (a.pos_cat, b.pos_cat),
                                    (8, 1..=4) | (1..=5, 7) | (3, 6)
                                )
                                && s[a.surface.len()..] == b.surface
                        })
                    });
                if single_stem || bound {
                    words.push((r.clone(), s.clone()));
                    continue;
                }
            }
            while pos < n {
                let Some(e) = edges
                    .iter()
                    .filter(|e| {
                        e.start_char == pos
                            && e.end_char > pos
                            && !e.surface.is_empty()
                            && rest.starts_with(&e.surface)
                    })
                    .max_by_key(|e| (e.end_char, e.surface.len(), std::cmp::Reverse(e.cost)))
                else {
                    break;
                };
                let size = e.end_char - pos;
                let content = match e.pos_cat {
                    1 | 2 => true,
                    3 => e
                        .surface
                        .ends_with(['う', 'く', 'ぐ', 'す', 'つ', 'ぬ', 'ぶ', 'む', 'る']),
                    4 => e.surface.ends_with('い'),
                    _ => false,
                };
                if content
                    && size <= 12
                    && e.surface.chars().count() <= 8
                    && e.surface
                        .chars()
                        .any(kaeru_engine::reading_cursor::is_kanji)
                {
                    chunk.push((
                        r.chars().skip(pos).take(size).collect::<String>(),
                        e.surface.clone(),
                    ));
                }
                rest = &rest[e.surface.len()..];
                pos = e.end_char;
            }
            if pos == n && rest.is_empty() {
                words.extend(chunk);
            }
        }
        let single = words.len() == 1 && words[0].0 == request.reading && words[0].1 == text;
        let learned = LearnedWords {
            words,
            standalone: single,
            explicit_correction: None,
        };
        if self.staging.is_some() {
            self.pending_learning = Some(learned);
        } else {
            self.accept_learning(learned, Default::default());
        }
    }
    pub(crate) fn stage_learning(&mut self, revoked: crate::learning::Revocation) {
        self.staging = Some(revoked);
        self.pending_learning = None;
    }
    pub(crate) fn finish_learning(&mut self, applied: bool) {
        let Some(revoked) = self.staging.take() else {
            return;
        };
        if let Some(learning) = self.pending_learning.take() {
            if applied
                && !revoked.load(std::sync::atomic::Ordering::Acquire)
                && !self.engine.reload_learning_if_changed()
            {
                self.accept_learning(learning, revoked);
            } else {
                self.sync_v2_learning();
            }
        }
    }
    fn accept_learning(&mut self, learning: LearnedWords, revoked: crate::learning::Revocation) {
        let previous = self.last_word.take().filter(|_| learning.standalone);
        let next = learning
            .standalone
            .then(|| (normalize(&learning.words[0].0), learning.words[0].1.clone()))
            .filter(|(_, s)| !kaeru_engine::should_break_chain(s));
        let explicit = learning.explicit_correction;
        let words_empty = learning.words.is_empty();
        let learned_ok = self
            .engine
            .learning
            .learn(learning.words.clone(), previous.clone(), revoked.clone());
        if learned_ok {
            self.last_word = next;
            if let Some(v2) = self.v2.as_ref() {
                let mut personal = v2.lexical.personal_mut();
                self.engine
                    .learning
                    .reflect(&mut personal, &learning.words, previous.as_ref());
                if let Some((r, s)) = explicit {
                    personal.record_explicit_correction(&r, &s);
                }
            }
        } else if words_empty
            && !revoked.load(std::sync::atomic::Ordering::Acquire)
            && self.engine.learning_enabled()
        {
            if let (Some(v2), Some((r, s))) = (self.v2.as_ref(), explicit) {
                v2.lexical.personal_mut().record_explicit_correction(&r, &s);
            }
        } else if !self.engine.learning_enabled() {
            self.refresh_personal_learning();
        }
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
    pub(crate) fn live_commit(
        &self,
        reading: &str,
        raw_ascii: &str,
        context: &str,
        prepared: Option<Prepared>,
    ) -> Option<(String, bool)> {
        #[cfg(test)]
        if let Some(f) = self.test_convert {
            return f(reading, raw_ascii, context)
                .into_iter()
                .next()
                .map(|text| (text, false));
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
        let first = Self::display_candidates(&ready.result, &self.style_rules).next();
        first
    }

    fn display_candidates<'a>(
        res: &'a kaeru_engine::ConvertResult,
        style_rules: &'a [crate::config::StyleRule],
    ) -> impl Iterator<Item = (String, bool)> + 'a {
        let mut seen = HashSet::new();
        res.candidates.iter().take(6).filter_map(move |cand| {
            let text = styled_candidate(&cand.text, &cand.source, style_rules);
            let repair =
                cand.edit_kind != kaeru_engine::EditKind::Exact || is_repair_source(&cand.source);
            (!text.is_empty() && text.chars().count() <= 256 && seen.insert(text.clone()))
                .then_some((text, repair))
        })
    }
    /// Capture only the immutable inputs. The worker cannot access the resident controller.
    pub(crate) fn conversion_task(
        &self,
        reading: String,
        raw: String,
        context: String,
        cfg: Arc<crate::config::UserConfig>,
        prefix: (Vec<String>, Vec<f32>),
    ) -> impl FnOnce(Instant, Arc<AtomicBool>, Delivery<'_>) -> Vec<String> + Send + 'static {
        let model = self.v2.clone();
        let max_candidates = self.max_candidates;
        let rules = self.style_rules.clone();
        let live = cfg.live_conversion_enabled;
        let neural = cfg.prediction_ai_rerank;
        let limit = cfg.prediction_limit;
        #[cfg(test)]
        let fake = self.test_convert;
        move |deadline, cancel, delivery| {
            let (prefix, priors) = prefix;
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
            let Ok(mut engine) = model.model.lock() else {
                return Vec::new();
            };
            if Instant::now() >= deadline || cancel.load(std::sync::atomic::Ordering::Acquire) {
                return Vec::new();
            }
            model.clear_if_pending(&mut engine);
            if engine.is_disabled() {
                return Vec::new();
            }
            let Ok(engine) = engine.get() else {
                log(LogEvent::RequestFailed {
                    op: Op::LiveConvert,
                    cause: Cause::ConversionFailed,
                });
                return Vec::new();
            };
            engine.with_inference_limits(deadline, Arc::clone(&cancel), |v2| {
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
                let mut live_converted = Vec::new();
                let mut popup_converted = Vec::new();
                let mut live_seen = HashSet::new();
                let mut popup_seen = HashSet::new();
                let mut protected = 0usize;
                let mut protected_prefix_open = true;
                for (raw_idx, cand) in result.candidates.iter().take(6).enumerate() {
                    let text = styled_candidate(&cand.text, &cand.source, &rules);
                    if text.is_empty() || text.chars().count() > 256 {
                        continue;
                    }
                    let repair = cand.edit_kind != kaeru_engine::EditKind::Exact
                        || is_repair_source(&cand.source);
                    if live_seen.insert(text.clone()) {
                        if repair {
                            delivery.repairs.push(text.clone());
                        }
                        live_converted.push(text.clone());
                    }
                    // Exclude non-anchor Layer-6 literal items from `Popup.converted` so they
                    // never displace prefix completions in the typing popup.
                    if raw_idx > 0 && cand.source == "literal" {
                        continue;
                    }
                    if popup_seen.insert(text.clone()) {
                        let is_protected = matches!(
                            cand.source.as_str(),
                            "user_dictionary" | "delegate_calc" | "delegate_number"
                        );
                        if protected_prefix_open && is_protected {
                            protected += 1;
                        } else {
                            protected_prefix_open = false;
                        }
                        popup_converted.push(text);
                    }
                }
                let confidence = result.confidence;
                let context = req.left_context.clone();
                let conversion = Conversion::new(v2, &req, result, &rules);
                if Instant::now() >= deadline || cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    return Vec::new();
                }
                if conversion.reusable() {
                    let _ = delivery.full.send(Prepared {
                        request: req,
                        personal,
                        rules: rules.clone(),
                        conversion,
                    });
                }
                drop(delivery.full);
                if live || delivery.demanded.load(std::sync::atomic::Ordering::Acquire) {
                    return live_converted;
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
                        for c in &mut rescored {
                            c.text = styled_candidate(&c.text, &c.source, &rules);
                        }
                    }
                }
                if len < 2 {
                    if rescored.is_empty() {
                        return prefix;
                    }
                    let mut words = Vec::new();
                    append_unique(
                        &mut words,
                        rescored.into_iter().map(|c| c.text).chain(prefix),
                        limit,
                    );
                    return words;
                }
                let mut extra = Vec::new();
                if neural && !cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    let top = popup_converted.first().filter(|_| (3..=64).contains(&len));
                    extra = v2.predict_popup(&context, &reading, top.map(String::as_str));
                    for c in &mut extra {
                        if let Some((anchor, suffix)) =
                            top.and_then(|t| c.text.strip_prefix(t).map(|s| (t, s)))
                        {
                            c.text = format!("{anchor}{}", style(suffix, &rules));
                        } else {
                            c.text = style(&c.text, &rules);
                        }
                    }
                }
                let incomplete_prefix =
                    v2.is_incomplete_prefix(&reading, popup_converted.first().map(String::as_str));
                Popup {
                    converted: popup_converted,
                    reading: &reading,
                    confidence,
                    protected,
                    incomplete_prefix,
                }
                .rank(prefix, &priors, &rescored, &extra, limit)
            })
        }
    }

    /// Context-aware Kaeru v2 neural English prefix completion (CharLM Mode 1).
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
    pub fn with_v2_engine(mut self, v2: kaeru_engine::ConversionEngine) -> Self {
        self.engine.model_name = "kaeru_v2_20m".into();
        self.v2 = Some(Neural {
            clear_pending: Arc::default(),
            lexical: v2.lexical_predictor(),
            model: Arc::new(Mutex::new(Model::Loaded(Box::new(v2)))),
        });
        self
    }

    pub fn with_v2_resident(mut self, resident: Model) -> Self {
        self.engine.model_name = if resident.is_disabled() {
            "none".into()
        } else {
            "kaeru_v2_20m".into()
        };
        let lexical = Arc::clone(resident.lexical());
        self.v2 = Some(Neural {
            clear_pending: Arc::default(),
            lexical,
            model: Arc::new(Mutex::new(resident)),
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
        if self.active.is_some() {
            self.cancel();
        }
        self.engine.set_ai_enabled(cfg.ai_rerank_enabled);
        self.engine.set_learning_limit(cfg.learning_limit);
        self.engine.set_learning(!cfg.private_enabled);
        let mut all_entries = cfg.dictionary_entries();
        all_entries.retain(|e| {
            !e.reading.trim().is_empty()
                && !e.surface.trim().is_empty()
                && e.reading.chars().count() <= 256
                && e.surface.chars().count() <= 256
                && !e
                    .reading
                    .chars()
                    .chain(e.surface.chars())
                    .any(char::is_control)
        });
        self.engine
            .dictionary_mut()
            .replace_user_entries(&all_entries);
        if let Some(v2) = self.v2.as_mut() {
            let pairs: Vec<(String, String)> = all_entries
                .into_iter()
                .map(|e| (e.reading, e.surface))
                .collect();
            v2.lexical.personal_mut().replace_user_entries(&pairs);
            let mut model = v2.lock();
            let neural_enabled = cfg.ai_rerank_enabled && cfg.active_model != "none";
            model.set_disabled(!neural_enabled);
            model.set_cpu_threads(cfg.cpu_threads);
            let config = model.config_mut();
            config.conversion_profile = cfg.conversion_profile.clone();
            config.rewriters = cfg.rewriters.clone();
        }
        self.sync_v2_learning();
        self.candidate_cost_cutoff = cfg.candidate_cost_cutoff;
        self.max_candidates = cfg.max_candidates.clamp(4, 64);
        self.style_rules = cfg.effective_style_rules();
    }
    pub(crate) fn sync_v2_learning(&mut self) {
        self.clear_context();
        self.refresh_personal_learning();
    }

    fn refresh_personal_learning(&mut self) {
        let Some(v2) = self.v2.as_mut() else {
            return;
        };
        if !self.engine.learning_enabled() {
            v2.lexical.personal_mut().clear_history();
            return;
        }
        self.engine.learning.project(&mut v2.lexical.personal_mut());
    }

    /// Learned continuations first, then the uncommitted part of a registered phrase.
    pub fn zero_query_predictions(
        &self,
        left_context: &str,
        private: bool,
        limit: usize,
    ) -> Vec<String> {
        if private || limit == 0 || !kaeru_engine::can_trigger_zero_query(left_context) {
            return Vec::new();
        }
        let mut out = if let Some(v2) = self.v2.as_ref() {
            v2.lexical
                .personal()
                .zero_query_predictions(left_context, limit)
                .into_iter()
                .map(|hit| hit.surface)
                .collect()
        } else {
            self.engine.learning_zero_query_bigrams(left_context, limit)
        };
        if out.len() == limit {
            return out;
        }
        let dict = self.engine.dictionary();
        append_unique(&mut out, dict.registered_continuations(left_context), limit);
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
        let words = v2
            .lock()
            .get()
            .map(|engine| engine.predict_zero_query_neural(left_context, limit, 90))
            .unwrap_or_default();
        let mut out = Vec::new();
        append_unique(
            &mut out,
            words.iter().map(|w| style(w, &self.style_rules)),
            limit,
        );
        out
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
                    let dict_hit = self
                        .engine
                        .dictionary()
                        .lookup_for(kana, private)
                        .into_iter()
                        .next()
                        .map(|c| styled_candidate(&c.text, &c.source, &self.style_rules))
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
    ) -> (Vec<String>, Vec<f32>) {
        let trimmed = reading.trim();
        if private || trimmed.is_empty() || limit == 0 {
            return Default::default();
        }
        let mut out = Vec::new();
        if let Some(v2) = &self.v2 {
            let pred = v2.lexical.predict(&kaeru_engine::PredictRequest {
                prefix_reading: trimmed.to_owned(),
                left_context: context.split(" ||| ").next().unwrap_or_default().to_owned(),
                private,
                limit,
                budget_ms: 0,
            });
            let mut priors = Vec::with_capacity(pred.candidates.len());
            for mut item in pred.candidates {
                item.text = styled_candidate(&item.text, &item.source, &self.style_rules);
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
        append_unique(
            &mut out,
            self.engine
                .dictionary()
                .prefix_surfaces(trimmed)
                .map(str::to_owned),
            limit,
        );
        if out.len() == limit {
            return (out, vec![]);
        }
        let norm_reading = normalize(trimmed);
        let mut seen: HashSet<_> = out.iter().cloned().collect();
        // History and sample dictionary lookup for the demo engine.
        if self.engine.learning_enabled() {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let mut hist_hits: Vec<(String, f32)> = self
                .engine
                .learning_entries_snapshot()
                .into_iter()
                .filter(|(r, _, _, _)| normalize(r).starts_with(&norm_reading))
                .map(|(_, s, c, ts)| (s, kaeru_engine::frecency_score(c, ts, now)))
                .collect();
            hist_hits.sort_by(|a, b| b.1.total_cmp(&a.1));
            for (s, _) in hist_hits {
                let s = style(&s, &self.style_rules);
                if seen.insert(s.clone()) {
                    out.push(s);
                    if out.len() >= limit {
                        return (out, vec![]);
                    }
                }
            }
        }
        for mut cand in self.engine.dictionary().lookup(trimmed) {
            cand.text = styled_candidate(&cand.text, &cand.source, &self.style_rules);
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
    pub fn status(&self) -> Value {
        json!({
            "engine": if self.v2.is_some() {
                "kaeru_v2"
            } else {
                "sample_dictionary"
            },
            "model": self.engine.model_name,
            "learning_enabled": self.engine.learning_enabled(),
            "learning_entries": self.engine.learning_len(),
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
        self.submit_inner_options(request, "", false, true, None)
    }
    pub fn submit_unified(
        &mut self,
        request: Request,
        include_prefix: bool,
        start_ai: bool,
    ) -> Result<Value, String> {
        self.submit_inner_options(request, "", include_prefix, start_ai, None)
    }
    pub fn submit_unified_with_raw_ascii(
        &mut self,
        request: Request,
        raw_ascii: &str,
        include_prefix: bool,
        start_ai: bool,
    ) -> Result<Value, String> {
        self.submit_inner_options(request, raw_ascii, include_prefix, start_ai, None)
    }
    pub(crate) fn submit_inner_options(
        &mut self,
        request: Request,
        raw_ascii: &str,
        include_prefix: bool,
        start_ai: bool,
        prepared: Option<Prepared>,
    ) -> Result<Value, String> {
        self.cancel();
        let mut request = request;
        if request.private {
            request.context.clear();
        }
        let rules: &[_] = if request.private {
            &[]
        } else {
            &self.style_rules
        };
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
            let ready = model.convert(&req, rules, prepared)?;
            let v2_cands = ready.result.candidates;
            let mut seg_cands: Vec<SegmentCandidate> = Vec::with_capacity(v2_cands.len());
            let mut seen = HashSet::new();
            for cand in v2_cands {
                let candidate = project_neural_candidate(cand, rules);
                if !candidate.text.is_empty()
                    && candidate.text.chars().count() <= 256
                    && seen.insert(candidate.text.clone())
                {
                    seg_cands.push(candidate);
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
                            let mut sc_list = Vec::with_capacity(items.len() + 1);
                            let mut sc_seen = HashSet::new();
                            for item in items {
                                let candidate = project_neural_candidate(item, rules);
                                if !candidate.text.is_empty()
                                    && candidate.text.chars().count() <= 256
                                    && sc_seen.insert(candidate.text.clone())
                                {
                                    sc_list.push(candidate);
                                }
                            }
                            if !seg_s.is_empty() && sc_seen.insert(seg_s.clone()) {
                                // Keep any leading protected registrations / explicit delegates ahead of seg_s.
                                let insert_at = sc_list
                                    .iter()
                                    .take_while(|c| {
                                        matches!(
                                            c.source.as_str(),
                                            "user_dictionary" | "delegate_calc" | "delegate_number"
                                        )
                                    })
                                    .count();
                                sc_list.insert(
                                    insert_at,
                                    SegmentCandidate {
                                        text: seg_s.clone(),
                                        source: "neural_beam".into(),
                                        cost: None,
                                    },
                                );
                            }
                            let selected_index = sc_list
                                .iter()
                                .position(|c| c.text == seg_s)
                                .unwrap_or(0);
                            let selected_text = sc_list
                                .get(selected_index)
                                .map(|c| c.text.clone())
                                .unwrap_or(seg_s);
                            SegmentState {
                                index: idx,
                                reading: seg_r,
                                selected_index,
                                selected_text,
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
            let snapshot = self.engine.submit_ranked(request.clone(), candidates)?;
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
                candidates,
            });
            return Ok(self.project(snapshot));
        }

        let started = Instant::now();
        let exact_registration =
            !request.private && self.engine.dictionary().has_registration(&request.reading);
        let correction = if exact_registration {
            None
        } else {
            self.engine
                .dictionary()
                .typo_correction(&request.reading, request.private)
        };
        {
            let build_sample_for = |reading_str: &str, sample_only: bool| {
                let seg_readings = self
                    .engine
                    .dictionary()
                    .segment_readings(reading_str, sample_only);
                let segs: Vec<SegmentState> = seg_readings
                    .iter()
                    .enumerate()
                    .map(|(i, r)| {
                        build_sample_segment_state(i, r, &self.engine, sample_only, rules)
                    })
                    .collect();
                let mut ch = if segs.is_empty() {
                    Vec::new()
                } else {
                    build_combined_choices(&segs, 0, true).unwrap_or_default()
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

            let (mut segments, orig_choices) = build_sample_for(&request.reading, request.private);
            let orig_surface_set: HashSet<String> =
                orig_choices.iter().map(|c| c.text.clone()).collect();
            let mut built_choices = orig_choices;
            let mut active_typo: Option<(String, EditKind)> = None;

            if let Some((corr_reading, edit_kind)) = correction {
                // An inferred reading must never activate registrations or learned words.
                let (mut corr_segments, mut corr_choices) = build_sample_for(&corr_reading, true);
                corr_choices.retain(|c| !orig_surface_set.contains(&c.text));
                let preserve_exact_top1 = edit_kind == EditKind::Dakuten
                    && segments.len() == 1
                    && segments[0].candidates.first().is_some_and(|c| {
                        c.source != "literal" && c.source != "sample_segmentation"
                    });
                if !corr_choices.is_empty() {
                    active_typo = Some((corr_reading, edit_kind));
                    for segment in &mut corr_segments {
                        for candidate in &mut segment.candidates {
                            candidate.source = CORRECTION.into();
                        }
                    }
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
                                            source: CORRECTION.into(),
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

            if include_prefix && !request.private && !exact_registration {
                let mut prefix_hits = Vec::new();
                for surface in self.engine.dictionary().prefix_surfaces(&request.reading) {
                    if !built_choices
                        .iter()
                        .chain(&prefix_hits)
                        .any(|c| c.text == surface)
                    {
                        prefix_hits.push(CombinedChoice {
                            text: surface.to_owned(),
                            segment_texts: vec![surface.to_owned()],
                            ..Default::default()
                        });
                        if prefix_hits.len() == 64 {
                            break;
                        }
                    }
                }
                if !prefix_hits.is_empty() {
                    prefix_hits.extend(built_choices);
                    prefix_hits.truncate(64);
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

            let texts: Vec<String> =
                if segments.len() <= 1 && active_typo.is_none() && !include_prefix {
                    segments
                        .first()
                        .map(|s| s.candidates.iter().map(|c| c.text.clone()).collect())
                        .unwrap_or_default()
                } else {
                    built_choices.iter().map(|c| c.text.clone()).collect()
                };
            let snapshot = if texts.is_empty() {
                self.engine.submit(request.clone())?
            } else {
                let meta = build_meta(&texts);
                self.engine
                    .submit_external_with_metadata(request.clone(), texts, meta)?
            };
            if let [seg] = segments.as_mut_slice() {
                seg.candidates = snapshot
                    .candidates
                    .iter()
                    .map(|c| SegmentCandidate {
                        text: c.text.clone(),
                        source: c.source.clone(),
                        cost: None,
                    })
                    .collect();
                seg.total_candidates = seg.candidates.len();
                seg.select(0);
            }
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
                candidates,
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
        let Some(active) = self.active.as_ref() else {
            return Err("no active conversion".into());
        };
        if active.revision != revision || !self.engine.can_commit(revision) {
            return Err("stale revision".into());
        }
        let mut segments = active.segments.clone();
        if segment >= segments.len() {
            return Err("invalid segment index".into());
        }
        if let Some(current_choice) = select_current {
            if active.segment_editing {
                segments[active.focused_segment].select(current_choice);
            } else if let Some(choice) = active.candidates.get(current_choice) {
                if !choice.span_overrides.is_empty() {
                    segments = choice_segment_states(&segments, choice);
                    if segment >= segments.len() {
                        return Err("invalid segment index".into());
                    }
                }
                let seg_texts = if choice.span_overrides.is_empty() {
                    choice.segment_texts.clone()
                } else {
                    segments.iter().map(|s| s.selected_text.clone()).collect()
                };
                for (i, seg) in segments.iter_mut().enumerate() {
                    if let Some(seg_text) = seg_texts.get(i) {
                        if let Some(mut pos) =
                            seg.candidates.iter().position(|c| &c.text == seg_text)
                        {
                            if i == segment && candidate_index.is_none() && pos > 0 {
                                let cand = seg.candidates.remove(pos);
                                seg.candidates.insert(0, cand);
                                pos = 0;
                            }
                            seg.select(pos);
                        } else {
                            seg.selected_text.clone_from(seg_text);
                        }
                    }
                }
            }
        }
        if let Some(cand_idx) = candidate_index {
            if !segments[segment].select(cand_idx) {
                return Err("invalid candidate index".into());
            }
        }
        self.submit_edited_segments(segments, segment)
    }

    pub(crate) fn transform_focused_segment(
        &mut self,
        revision: u64,
        transform: kaeru_engine::KanaTransform,
    ) -> Result<Value, String> {
        let active = self
            .active
            .as_ref()
            .filter(|a| a.segment_editing && self.can_commit(revision))
            .ok_or("cannot transform a segment outside its active revision")?;
        let mut segments = active.segments.clone();
        let focused = active.focused_segment;
        let segment = &mut segments[focused];
        let text = kaeru_engine::apply_kana_transform(transform, &segment.reading, "");
        if text.is_empty() {
            return Err("segment transform produced empty text; keep the current selection".into());
        }
        segment.candidates.retain(|c| c.text != text);
        segment.candidates.insert(
            0,
            SegmentCandidate {
                text,
                source: "manual_transform".into(),
                cost: None,
            },
        );
        segment.candidates.truncate(64);
        segment.total_candidates = segment.candidates.len();
        segment.select(0);
        self.submit_edited_segments(segments, focused)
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
            if active.revision != revision || !self.engine.can_commit(revision) {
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

        let rules: &[_] = if private { &[] } else { &self.style_rules };
        let mut new_segments: Vec<SegmentState> = old_segments[..segment].to_vec();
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
                let candidate = project_neural_candidate(cand, rules);
                if !candidate.text.is_empty()
                    && candidate.text.chars().count() <= 256
                    && sc_seen.insert(candidate.text.clone())
                {
                    sc_list.push(candidate);
                    if sc_list.len() >= self.max_candidates {
                        break;
                    }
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
                let segmented = if rest_res.candidates.first().is_some_and(|c| {
                    c.edit_kind != kaeru_engine::EditKind::Exact || c.source == "user_dictionary"
                }) {
                    vec![(rest_reading, rest_top, rest_res.candidates)]
                } else {
                    v2.segment_and_candidates(&rest_reading, &rest_top, private, 16)
                        .collect()
                };
                for (seg_r, seg_s, items) in segmented {
                    let idx = new_segments.len();
                    let mut rc_list = Vec::new();
                    let mut rc_seen = HashSet::new();
                    for item in items {
                        let candidate = project_neural_candidate(item, rules);
                        if !candidate.text.is_empty()
                            && candidate.text.chars().count() <= 256
                            && rc_seen.insert(candidate.text.clone())
                        {
                            rc_list.push(candidate);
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
                rules,
            ));
            if !rest_reading.is_empty() {
                for r in self
                    .engine
                    .dictionary()
                    .segment_readings(&rest_reading, private)
                {
                    let idx = new_segments.len();
                    new_segments.push(build_sample_segment_state(
                        idx,
                        &r,
                        &self.engine,
                        private,
                        rules,
                    ));
                }
            }
        }

        self.submit_edited_segments(new_segments, segment)
    }

    fn submit_edited_segments(
        &mut self,
        new_segments: Vec<SegmentState>,
        segment: usize,
    ) -> Result<Value, String> {
        let choices = build_combined_choices(&new_segments, segment, false)?;
        let request = self.active.as_ref().unwrap().request.clone();
        let candidates = choices
            .iter()
            .map(|choice| crate::Candidate {
                text: choice.text.clone(),
                source: "segment_editing".into(),
            })
            .collect();
        let mut snapshot = self.engine.submit_ranked(request, candidates)?;
        snapshot.detail = "segment_editing".into();
        let active = self.active.as_mut().unwrap();
        active.revision = snapshot.revision;
        active.segments = new_segments;
        active.focused_segment = segment;
        active.segment_editing = true;
        active.candidates = choices;
        Ok(self.project(snapshot))
    }
    fn project(&mut self, snapshot: Snapshot) -> Value {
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
                    seg.select(0);
                } else if let Some(top) = active.candidates.first() {
                    for (i, seg) in active.segments.iter_mut().enumerate() {
                        if let Some(seg_text) = top.segment_texts.get(i) {
                            if let Some(pos) =
                                seg.candidates.iter().position(|c| &c.text == seg_text)
                            {
                                seg.select(pos);
                            } else {
                                seg.selected_text.clone_from(seg_text);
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
    fn segment_source_matches(&self, index: usize, text: &str, matches: fn(&str) -> bool) -> bool {
        self.active
            .as_ref()
            .and_then(|a| a.segments.get(index))
            .is_some_and(|s| {
                s.candidates
                    .iter()
                    .any(|c| c.text == text && matches(&c.source))
            })
    }

    pub(crate) fn is_repaired_segment(&self, index: usize, text: &str) -> bool {
        self.segment_source_matches(index, text, is_repair_source)
    }

    pub(crate) fn can_learn_segment(&self, index: usize, text: &str) -> bool {
        !self.is_repaired_segment(index, text)
            && !self.segment_source_matches(index, text, |s| s == "manual_transform")
    }

    fn edited_choice_matches(&self, text: &str, matches: impl Fn(usize, &str) -> bool) -> bool {
        self.active
            .as_ref()
            .filter(|a| a.segment_editing)
            .and_then(|a| a.candidates.iter().find(|c| c.text == text))
            .is_some_and(|c| {
                c.segment_texts
                    .iter()
                    .enumerate()
                    .any(|(i, t)| matches(i, t))
            })
    }

    pub(crate) fn is_repair(&self, text: &str) -> bool {
        self.engine.is_repair(text)
            || self.edited_choice_matches(text, |i, t| self.is_repaired_segment(i, t))
    }

    pub(crate) fn can_learn_choice(&self, text: &str) -> bool {
        !self.engine.is_repair(text)
            && !self.edited_choice_matches(text, |i, t| !self.can_learn_segment(i, t))
    }

    pub fn commit(&mut self, revision: u64, text: &str) -> Result<Value, String> {
        let active = self
            .active
            .as_ref()
            .filter(|a| a.revision == revision)
            .ok_or("stale revision")?;
        if self.engine.freeze_text(revision, text)? {
            if !self.can_learn_choice(text) {
                self.break_chain();
            } else {
                let mut segments = Vec::new();
                if active.segments.len() > 1 {
                    if let Some(choice) = active.candidates.iter().find(|c| c.text == text) {
                        segments = choice_segment_states(&active.segments, choice)
                            .into_iter()
                            .map(|seg| (seg.reading, seg.selected_text))
                            .collect();
                        // A whole-span override replaces every segment with a single choice.
                        if segments.len() < 2
                            || segments.iter().map(|(r, _)| r.as_str()).collect::<String>()
                                != active.request.reading
                            || segments.iter().map(|(_, s)| s.as_str()).collect::<String>() != text
                        {
                            segments.clear();
                        }
                    }
                }
                self.learn(&active.request.clone(), text, &segments);
            }
        }
        Ok(json!({"text": text}))
    }
    /// Removes a specific learned `(reading, surface)` entry from both v2 personal index and persisted learning.
    pub fn delete_learning_entry(&mut self, reading: &str, surface: &str) -> bool {
        self.clear_context();
        let removed = self.engine.delete_learning_entry(reading, surface);
        if removed {
            self.refresh_personal_learning();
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
        let mut hist = self.engine.learning_entries_snapshot();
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
