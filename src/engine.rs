use crate::diag_log::{log, Ai, LogEvent, Route};
use crate::dictionary::Dictionary;
use crate::learning::Learning;
use crate::model::{CancellationToken, Reranker};
use crate::{
    validate_request, Candidate, CandidateMetadata, InputKind, Request, SegmentChoice, Snapshot,
};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

struct Job {
    revision: u64,
    request: Request,
    candidates: Vec<Candidate>,
    metadata: Vec<CandidateMetadata>,
    segments: Vec<SegmentChoice>,
    start: Instant,
}
struct ResultMessage {
    revision: u64,
    result: Result<Vec<Candidate>, String>,
    elapsed: Duration,
}
struct Pending {
    job: Mutex<Option<Job>>,
    wake: Condvar,
    closed: std::sync::atomic::AtomicBool,
}

struct Current {
    request: Request,
    snapshot: Snapshot,
    start: Instant,
    waiting: bool,
    committed: Option<String>,
}

pub(crate) const CORRECTION: &str = "typo_correction";

pub(crate) fn is_repair_source(source: &str) -> bool {
    matches!(source, "kaeru_neural_typo" | CORRECTION)
}

enum CandidateInput {
    Dictionary,
    External(Vec<Candidate>),
    Ranked(Vec<Candidate>),
}

pub struct Engine {
    dictionary: Dictionary,
    pub(crate) learning: Learning,
    sequence: Arc<AtomicU64>,
    pending: Option<Arc<Pending>>,
    worker: Option<std::thread::JoinHandle<()>>,
    rx: Option<Arc<Mutex<Option<ResultMessage>>>>,
    current: Option<Current>,
    budget: Duration,
    ai_enabled: bool,
    ai_candidate_limit: Option<usize>,
    pub model_name: String,
}
impl Engine {
    pub fn new(
        dictionary: Dictionary,
        reranker: Option<Box<dyn Reranker>>,
        budget: Duration,
    ) -> Self {
        let sequence = Arc::new(AtomicU64::new(0));
        let mut engine = Self {
            dictionary,
            learning: Learning::default(),
            sequence: sequence.clone(),
            pending: None,
            worker: None,
            rx: None,
            current: None,
            budget,
            ai_enabled: true,
            ai_candidate_limit: None,
            model_name: "disabled".into(),
        };
        if let Some(mut model) = reranker {
            engine.model_name = model.name().into();
            let pending = Arc::new(Pending {
                job: Mutex::new(None),
                wake: Condvar::new(),
                closed: std::sync::atomic::AtomicBool::new(false),
            });
            let work = pending.clone();
            let rx = Arc::new(Mutex::new(None));
            let results = rx.clone();
            let worker = std::thread::spawn(move || loop {
                let mut queued = work.job.lock().unwrap();
                while queued.is_none() && !work.closed.load(Ordering::Acquire) {
                    queued = work.wake.wait(queued).unwrap();
                }
                if work.closed.load(Ordering::Acquire) {
                    break;
                }
                let job = queued.take().unwrap();
                drop(queued);
                if sequence.load(Ordering::Acquire) != job.revision || job.start.elapsed() >= budget
                {
                    continue;
                }
                let remaining = budget.saturating_sub(job.start.elapsed());
                let result = model
                    .rerank_with_segments(
                        &job.request,
                        &job.candidates,
                        &job.metadata,
                        &job.segments,
                        remaining,
                        &CancellationToken::new(sequence.clone(), job.revision),
                    )
                    .and_then(|ranked| {
                        let mut seen = std::collections::HashSet::new();
                        for c in &ranked {
                            if c.text.is_empty()
                                || c.text.chars().count() > 256
                                || c.text.chars().any(char::is_control)
                                || !seen.insert(&c.text)
                            {
                                return Err("invalid reranked candidate".into());
                            }
                            let allowed_generated = (c.source == "zenz_verified_draft"
                                && matches!(
                                    model.name(),
                                    "resident_zenz_onnx_hybrid" | "resident_zenz_verified"
                                ))
                                || (c.source == "mozc_segment_refined"
                                    && model.name().contains("shared_decision"));
                            if !job.candidates.iter().any(|old| old.text == c.text)
                                && !allowed_generated
                            {
                                return Err("unverified generated candidate".into());
                            }
                        }
                        if ranked.len() > job.candidates.len() + 1 {
                            return Err("too many generated candidates".into());
                        }
                        Ok(ranked)
                    });
                if sequence.load(Ordering::Acquire) == job.revision {
                    *results.lock().unwrap() = Some(ResultMessage {
                        revision: job.revision,
                        result,
                        elapsed: job.start.elapsed(),
                    });
                }
            });
            engine.pending = Some(pending);
            engine.worker = Some(worker);
            engine.rx = Some(rx);
        }
        engine
    }
    pub fn submit(&mut self, request: Request) -> Result<Snapshot, String> {
        self.submit_inner(request, CandidateInput::Dictionary, Vec::new(), Vec::new())
    }
    /// Accept real IME candidates without replacing their text with generated words.
    /// The caller must supply trusted input-scope flags and enforce its own UI epoch.
    pub fn submit_external(
        &mut self,
        request: Request,
        texts: Vec<String>,
    ) -> Result<Snapshot, String> {
        self.submit_external_with_metadata(request, texts, Vec::new())
    }
    pub fn submit_external_with_metadata(
        &mut self,
        request: Request,
        texts: Vec<String>,
        metadata: Vec<CandidateMetadata>,
    ) -> Result<Snapshot, String> {
        self.submit_external_with_segments(request, texts, metadata, Vec::new())
    }
    pub fn submit_external_with_segments(
        &mut self,
        request: Request,
        texts: Vec<String>,
        metadata: Vec<CandidateMetadata>,
        segments: Vec<SegmentChoice>,
    ) -> Result<Snapshot, String> {
        let candidates = texts
            .into_iter()
            .enumerate()
            .map(|(i, text)| {
                let edited = metadata
                    .get(i)
                    .is_some_and(|m| m.edit_kind.is_reading_modified());
                Candidate {
                    text,
                    source: if edited { CORRECTION } else { "external_ime" }.into(),
                }
            })
            .collect();
        self.submit_inner(
            request,
            CandidateInput::External(candidates),
            metadata,
            segments,
        )
    }

    pub(crate) fn submit_ranked(
        &mut self,
        request: Request,
        candidates: Vec<Candidate>,
    ) -> Result<Snapshot, String> {
        self.submit_inner(
            request,
            CandidateInput::Ranked(candidates),
            Vec::new(),
            Vec::new(),
        )
    }

    fn submit_inner(
        &mut self,
        request: Request,
        input: CandidateInput,
        mut metadata: Vec<CandidateMetadata>,
        segments: Vec<SegmentChoice>,
    ) -> Result<Snapshot, String> {
        validate_request(&request).map_err(str::to_owned)?;
        if let (
            InputKind::Normal,
            CandidateInput::External(candidates) | CandidateInput::Ranked(candidates),
        ) = (&request.kind, &input)
        {
            if candidates.len() > 64 {
                return Err("at most 64 external candidates are supported".into());
            }
            let mut seen = std::collections::HashSet::new();
            for c in candidates {
                if c.text.is_empty()
                    || c.text.chars().count() > 256
                    || c.text.chars().any(char::is_control)
                    || !seen.insert(&c.text)
                {
                    return Err("invalid or duplicate external candidate".into());
                }
            }
        }
        let start = Instant::now();
        let revision = self.sequence.fetch_add(1, Ordering::AcqRel) + 1;
        // Purge already-arrived old results. No typed text is logged or persisted.
        if let Some(rx) = &self.rx {
            *rx.lock().unwrap() = None;
        }
        let sensitive = request.kind != InputKind::Normal;
        let already_ranked = matches!(input, CandidateInput::Ranked(_));
        let mut candidates = match input {
            _ if sensitive => Vec::new(),
            CandidateInput::Dictionary => self
                .dictionary
                .lookup_for(&request.reading, request.private),
            CandidateInput::External(items) | CandidateInput::Ranked(items) => items,
        };
        let before_learning = if !metadata.is_empty() && metadata.len() == candidates.len() {
            candidates.iter().map(|c| c.text.clone()).collect()
        } else {
            Vec::new()
        };
        // Preserve the order chosen by the neural pipeline or an explicit segment edit.
        if !already_ranked {
            self.apply_learning(&request, &mut candidates);
        }
        if !before_learning.is_empty() {
            let mut reordered_meta = Vec::with_capacity(candidates.len());
            for c in &candidates {
                if let Some(pos) = before_learning.iter().position(|t| t == &c.text) {
                    reordered_meta.push(metadata[pos].clone());
                }
            }
            if reordered_meta.len() == candidates.len() {
                metadata = reordered_meta;
            }
        }
        // This mode verifies the original reading, including on timeout or rejection.
        if self.model_name == "resident_zenz_verified" && metadata.len() == candidates.len() {
            if let Some(base) = metadata
                .iter()
                .position(|m| m.edit_kind == crate::EditKind::Exact)
            {
                let original = candidates.remove(base);
                candidates.insert(0, original);
                let original_meta = metadata.remove(base);
                metadata.insert(0, original_meta);
            }
        }
        let base_us = start.elapsed().as_micros() as u64;
        let mut snapshot = Snapshot {
            revision,
            candidates: candidates.clone(),
            phase: if sensitive { "suppressed" } else { "base" }.into(),
            detail: if sensitive {
                "sensitive_input_excluded"
            } else if self.pending.is_none() {
                "model_disabled"
            } else {
                "local_dictionary"
            }
            .into(),
            base_us,
            total_us: base_us,
        };
        let mut waiting = false;
        if !already_ranked
            && !sensitive
            && !request.private
            && !candidates.is_empty()
            && self.ai_enabled
        {
            if let Some(pending) = &self.pending {
                let default_limit = if self.model_name.contains("zenz")
                    || self.model_name.contains("context_rule")
                    || self.model_name.contains("shared_decision")
                {
                    64
                } else if self.model_name.contains("diff_v1") || self.model_name.contains("plan_v2")
                {
                    12
                } else {
                    8
                };
                let limit = self
                    .ai_candidate_limit
                    .map_or(default_limit, |n| n.clamp(1, default_limit));
                let model_candidates: Vec<Candidate> =
                    candidates.iter().take(limit).cloned().collect();
                let model_metadata: Vec<CandidateMetadata> =
                    metadata.into_iter().take(limit).collect();
                *pending.job.lock().map_err(|_| "worker queue unavailable")? = Some(Job {
                    revision,
                    request: request.clone(),
                    candidates: model_candidates,
                    metadata: model_metadata,
                    segments,
                    start,
                });
                pending.wake.notify_one();
                waiting = true;
                snapshot.detail = "reranking_pending".into();
            }
        } else if request.private && !sensitive {
            snapshot.detail = "private_mode_model_and_learning_disabled".into();
        }
        self.current = Some(Current {
            request: if sensitive {
                Request {
                    reading: String::new(),
                    context: String::new(),
                    kind: InputKind::Sensitive,
                    private: true,
                }
            } else {
                request
            },
            snapshot: snapshot.clone(),
            start,
            waiting,
            committed: None,
        });
        Ok(snapshot)
    }
    pub fn poll(&mut self, revision: u64) -> Option<Snapshot> {
        let current = self.current.as_mut()?;
        if current.snapshot.revision != revision {
            return None;
        }
        let was_waiting = current.waiting;
        if let Some(rx) = &self.rx {
            if let Some(message) = rx.lock().unwrap().take() {
                if message.revision == revision && current.waiting {
                    current.waiting = false;
                    if message.elapsed > self.budget {
                        current.snapshot.detail = "deadline_fallback".into();
                    } else {
                        match message.result {
                            Ok(mut reordered) => {
                                for old in &current.snapshot.candidates {
                                    if let Some(item) =
                                        reordered.iter_mut().find(|c| c.text == old.text)
                                    {
                                        if is_repair_source(&old.source) {
                                            item.source.clone_from(&old.source);
                                        }
                                    } else {
                                        reordered.push(old.clone());
                                    }
                                }
                                self.dictionary
                                    .prioritize_registered(&current.request, &mut reordered);
                                reordered.truncate(64);
                                current.snapshot.candidates = reordered;
                                current.snapshot.phase = "reranked".into();
                                current.snapshot.detail = self.model_name.clone();
                            }
                            Err(_) => {
                                current.snapshot.detail = "model_error_fallback".into();
                            }
                        }
                    }
                    current.snapshot.total_us = message.elapsed.as_micros() as u64;
                }
            }
        }
        if current.waiting && current.start.elapsed() > self.budget {
            current.waiting = false;
            current.snapshot.detail = "deadline_fallback".into();
            current.snapshot.total_us = current.start.elapsed().as_micros() as u64;
        }
        if was_waiting && !current.waiting {
            log(LogEvent::SlowConversion {
                route: Route::Dictionary,
                reading_len: current.request.reading.chars().count(),
                candidates: current.snapshot.candidates.len(),
                elapsed: Duration::from_micros(current.snapshot.total_us),
                ai: match current.snapshot.detail.as_str() {
                    "deadline_fallback" => Ai::Deadline,
                    "model_error_fallback" => Ai::Failed,
                    _ => Ai::Used,
                },
            });
        }
        Some(current.snapshot.clone())
    }
    pub fn commit(&mut self, revision: u64, index: usize) -> Result<String, String> {
        let current = self.current.as_mut().ok_or("no active conversion")?;
        if current.snapshot.revision != revision {
            return Err("stale revision".into());
        }
        let text = current
            .snapshot
            .candidates
            .get(index)
            .ok_or("invalid candidate")?
            .text
            .clone();
        self.commit_text(revision, &text)
    }

    pub(crate) fn can_commit(&self, revision: u64) -> bool {
        self.current
            .as_ref()
            .is_some_and(|c| c.snapshot.revision == revision && c.committed.is_none())
    }

    pub(crate) fn freeze_text(&mut self, revision: u64, text: &str) -> Result<bool, String> {
        let current = self.current.as_mut().ok_or("no active conversion")?;
        if current.snapshot.revision != revision {
            return Err("stale revision".into());
        }
        if let Some(committed) = &current.committed {
            return if committed == text {
                Ok(false)
            } else {
                Err("conversion already committed".into())
            };
        }
        if !current.snapshot.candidates.iter().any(|c| c.text == text) {
            return Err("candidate is not in this conversion".into());
        }
        current.committed = Some(text.to_owned());
        // Freeze chosen candidates; a later result can never change a committed value.
        current.waiting = false;
        self.sequence.fetch_add(1, Ordering::AcqRel);
        current.snapshot.phase = "committed".into();
        current.snapshot.detail = "candidate_committed".into();
        Ok(true)
    }
    pub(crate) fn is_repair(&self, text: &str) -> bool {
        self.current.as_ref().is_some_and(|current| {
            current
                .snapshot
                .candidates
                .iter()
                .any(|c| c.text == text && is_repair_source(&c.source))
        })
    }

    pub fn commit_text(&mut self, revision: u64, text: &str) -> Result<String, String> {
        if self.freeze_text(revision, text)? && !self.is_repair(text) {
            let request = &self.current.as_ref().unwrap().request;
            if !crate::learning::is_excluded_from_learning(request, text)
                && self.dictionary().contains_word(&request.reading, text)
            {
                self.learning.learn(
                    vec![(request.reading.clone(), text.into())],
                    None,
                    Default::default(),
                );
            }
        }
        Ok(text.to_owned())
    }
    pub fn cancel_current(&mut self) {
        self.sequence.fetch_add(1, Ordering::AcqRel);
        if let Some(pending) = &self.pending {
            if let Ok(mut job) = pending.job.lock() {
                job.take();
            }
        }
        self.current = None;
    }
    pub fn configure_learning_storage(&mut self, path: std::path::PathBuf) {
        self.learning.configure_storage(path);
    }
    pub fn reload_learning_if_changed(&mut self) -> bool {
        self.learning.reload_if_changed()
    }
    pub fn set_learning(&mut self, enabled: bool) {
        self.learning.set_enabled(enabled);
    }
    pub fn set_learning_limit(&mut self, limit: usize) {
        self.learning.set_max_entries(limit);
    }
    pub fn learning_enabled(&self) -> bool {
        self.learning.enabled()
    }
    pub fn learning_len(&self) -> usize {
        self.learning.len()
    }
    pub fn learning_entries_snapshot(&self) -> Vec<(String, String, u32, u64)> {
        self.learning.entries_snapshot()
    }
    pub fn learning_bigrams_snapshot(&self) -> Vec<kaeru_engine::BigramRecord> {
        self.learning.bigrams_snapshot()
    }
    pub fn learning_zero_query_bigrams(&self, left_context: &str, limit: usize) -> Vec<String> {
        self.learning.zero_query_bigrams(left_context, limit)
    }
    pub fn dictionary(&self) -> &Dictionary {
        &self.dictionary
    }
    pub fn dictionary_mut(&mut self) -> &mut Dictionary {
        &mut self.dictionary
    }
    pub fn set_ai_enabled(&mut self, enabled: bool) {
        self.ai_enabled = enabled;
    }
    pub fn set_ai_candidate_limit(&mut self, limit: Option<usize>) {
        self.ai_candidate_limit = limit;
    }
    pub fn ai_enabled_flag(&self) -> bool {
        self.ai_enabled
    }
    pub fn ai_enabled(&self) -> bool {
        self.ai_enabled && self.pending.is_some()
    }
    pub fn apply_learning(&self, request: &Request, candidates: &mut [Candidate]) {
        self.learning.apply(request, candidates);
        self.dictionary.prioritize_registered(request, candidates);
    }
    pub fn delete_learning_entry(&mut self, reading: &str, surface: &str) -> bool {
        self.learning.delete_entry(reading, surface)
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.cancel_current();
        if let Some(pending) = &self.pending {
            // Predicate changes and wakeups share the waiter's mutex. Otherwise
            // an idle worker could miss the close notification before wait().
            let mut queued = pending.job.lock().unwrap();
            queued.take();
            pending.closed.store(true, Ordering::Release);
            pending.wake.notify_all();
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn verified_generation_starts_with_original_reading_baseline() {
        let mut e = Engine::new(Dictionary::demo(), None, Duration::from_millis(1));
        e.model_name = "resident_zenz_verified".into();
        let metadata = vec![
            CandidateMetadata {
                edit_kind: crate::EditKind::Dakuten,
                ..Default::default()
            },
            CandidateMetadata {
                edit_kind: crate::EditKind::Exact,
                ..Default::default()
            },
        ];
        let snapshot = e
            .submit_external_with_metadata(
                r("かいき"),
                vec!["会議".into(), "回帰".into()],
                metadata,
            )
            .unwrap();
        assert_eq!(snapshot.candidates[0].text, "回帰");
        assert_eq!(
            e.poll(snapshot.revision).unwrap().candidates[0].text,
            "回帰"
        );
    }
    use super::*;
    use crate::model::DemoReranker;
    fn r(reading: &str) -> Request {
        Request {
            reading: reading.into(),
            context: "ご飯を食べる".into(),
            kind: InputKind::Normal,
            private: false,
        }
    }
    fn engine(delay: u64, budget: u64) -> Engine {
        Engine::new(
            Dictionary::demo(),
            Some(Box::new(DemoReranker {
                delay: Duration::from_millis(delay),
            })),
            Duration::from_millis(budget),
        )
    }
    #[test]
    fn repeatedly_drop_idle_worker_without_losing_wakeup() {
        for _ in 0..500 {
            drop(engine(0, 30));
        }
    }
    #[test]
    fn immediate_base() {
        let mut e = engine(100, 30);
        let now = Instant::now();
        let s = e.submit(r("はし")).unwrap();
        assert_eq!(s.phase, "base");
        assert_eq!(s.candidates[0].text, "橋");
        assert!(now.elapsed() < Duration::from_millis(30));
    }
    #[test]
    fn rerank() {
        let mut e = engine(1, 100);
        let s = e.submit(r("はし")).unwrap();
        std::thread::sleep(Duration::from_millis(10));
        let s = e.poll(s.revision).unwrap();
        assert_eq!(s.phase, "reranked");
        assert_eq!(s.candidates[0].text, "箸");
    }
    #[test]
    fn delayed_client_poll_preserves_in_budget_rerank() {
        let mut e = engine(2, 30);
        let s = e.submit(r("はし")).unwrap();
        std::thread::sleep(Duration::from_millis(40));
        let s = e.poll(s.revision).unwrap();
        assert_eq!(s.phase, "reranked");
        assert_eq!(s.candidates[0].text, "箸");
    }
    #[test]
    fn deadline() {
        let mut e = engine(50, 10);
        let s = e.submit(r("はし")).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let s = e.poll(s.revision).unwrap();
        assert_eq!(s.phase, "base");
        assert_eq!(s.detail, "deadline_fallback");
    }
    #[test]
    fn stale_result() {
        let mut e = engine(10, 100);
        let first = e.submit(r("はし")).unwrap();
        let second = e.submit(r("あめ")).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        assert!(e.poll(first.revision).is_none());
        assert_eq!(e.poll(second.revision).unwrap().candidates[0].text, "雨");
    }
    #[test]
    fn password_excluded() {
        let mut e = engine(1, 100);
        let mut req = r("secret");
        req.kind = InputKind::Password;
        let s = e.submit(req).unwrap();
        assert_eq!(s.phase, "suppressed");
        assert!(s.candidates.is_empty());
        assert!(e.current.as_ref().unwrap().request.reading.is_empty());
    }
    #[test]
    fn private_model_excluded() {
        let mut e = engine(1, 100);
        let mut req = r("はし");
        req.private = true;
        let s = e.submit(req).unwrap();
        std::thread::sleep(Duration::from_millis(10));
        assert_eq!(e.poll(s.revision).unwrap().phase, "base");
    }
    #[test]
    fn commit_freezes() {
        let mut e = engine(20, 100);
        let s = e.submit(r("はし")).unwrap();
        assert_eq!(e.commit(s.revision, 0).unwrap(), "橋");
        std::thread::sleep(Duration::from_millis(30));
        let p = e.poll(s.revision).unwrap();
        assert_eq!(p.phase, "committed");
        assert_eq!(p.candidates[0].text, "橋");
    }
    #[test]
    fn invalid_commit() {
        let mut e = engine(1, 100);
        let s = e.submit(r("はし")).unwrap();
        assert!(e.commit(s.revision, 999).is_err());
        assert!(e.commit(s.revision + 1, 0).is_err());
    }
    #[test]
    fn corrected_surface_is_not_learned_under_the_mistyped_reading() {
        let mut e = Engine::new(Dictionary::demo(), None, Duration::from_millis(30));
        e.set_learning(true);
        let s = e
            .submit_ranked(
                r("おねががい"),
                vec![
                    Candidate {
                        text: "御願い".into(),
                        source: "kaeru_neural_typo".into(),
                    },
                    Candidate {
                        text: "お願い".into(),
                        source: "kaeru_neural_typo".into(),
                    },
                ],
            )
            .unwrap();
        e.commit_text(s.revision, "お願い").unwrap();
        assert!(e.is_repair("お願い") && e.is_repair("御願い"));
        assert_eq!(e.learning_len(), 0);
    }
    #[test]
    fn learning_changes_rank() {
        let mut e = Engine::new(Dictionary::demo(), None, Duration::from_millis(30));
        e.set_learning(true);
        let s = e.submit(r("はし")).unwrap();
        e.commit(s.revision, 1).unwrap();
        let s = e.submit(r("はし")).unwrap();
        assert_eq!(s.candidates[0].text, "箸");
        e.set_learning(false);
        assert_eq!(e.learning_len(), 0);
    }
    #[test]
    fn length_limit() {
        let mut e = engine(1, 100);
        assert!(e.submit(r(&"あ".repeat(200))).is_ok());
        assert!(e.submit(r(&"あ".repeat(257))).is_err());
    }
    #[test]
    fn external_candidates_preserved() {
        let mut e = Engine::new(Dictionary::demo(), None, Duration::from_millis(30));
        let s = e
            .submit_external(r("はし"), vec!["箸".into(), "橋".into()])
            .unwrap();
        assert_eq!(s.candidates.len(), 2);
        assert_eq!(s.candidates[0].source, "external_ime");
        assert_eq!(s.candidates[0].text, "箸");
    }
    #[test]
    fn external_candidates_validated() {
        let mut e = engine(1, 100);
        assert!(e
            .submit_external(r("はし"), vec!["橋".into(), "橋".into()])
            .is_err());
        assert!(e.submit_external(r("はし"), vec!["x".repeat(257)]).is_err());
    }
    #[test]
    fn duplicate_commit_idempotent() {
        let mut e = Engine::new(Dictionary::demo(), None, Duration::from_millis(30));
        e.set_learning(true);
        let s = e.submit(r("はし")).unwrap();
        assert_eq!(e.commit_text(s.revision, "箸").unwrap(), "箸");
        assert_eq!(e.commit_text(s.revision, "箸").unwrap(), "箸");
        assert!(e.commit_text(s.revision, "橋").is_err());
        let second = e.submit(r("はし")).unwrap();
        e.commit_text(second.revision, "橋").unwrap();
        assert_eq!(e.submit(r("はし")).unwrap().candidates[0].text, "橋");
    }
    #[test]
    fn ai_candidate_limit_reranks_prefix_and_preserves_tail() {
        let mut e = engine(1, 200);
        e.set_ai_candidate_limit(Some(2));
        // Case 1: "箸" is inside the top-2 AI range -> AI promotes it to #1, tail stays intact
        let s1 = e
            .submit_external(
                r("はし"),
                vec!["橋".into(), "箸".into(), "端".into(), "嘴".into()],
            )
            .unwrap();
        std::thread::sleep(Duration::from_millis(30));
        let after1 = e.poll(s1.revision).unwrap();
        assert_eq!(after1.phase, "reranked");
        let texts1: Vec<&str> = after1.candidates.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts1, vec!["箸", "橋", "端", "嘴"]);
        // Tail candidates beyond the AI range remain fully committable.
        assert_eq!(e.commit_text(after1.revision, "嘴").unwrap(), "嘴");

        // Case 2: "箸" is outside the top-2 AI range (index 2) -> untouched by AI, still preserved
        let s2 = e
            .submit_external(
                r("はし"),
                vec!["橋".into(), "端".into(), "箸".into(), "嘴".into()],
            )
            .unwrap();
        std::thread::sleep(Duration::from_millis(30));
        let after2 = e.poll(s2.revision).unwrap();
        assert_eq!(after2.phase, "reranked");
        let texts2: Vec<&str> = after2.candidates.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts2, vec!["橋", "端", "箸", "嘴"]);
        assert_eq!(e.commit_text(after2.revision, "箸").unwrap(), "箸");
    }
}
