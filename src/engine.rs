use crate::dictionary::Dictionary;
use crate::history::History;
use crate::model::{validate_order, Reranker};
use crate::{validate_request, Candidate, InputKind, Request, Snapshot};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

struct Job {
    revision: u64,
    request: Request,
    candidates: Vec<Candidate>,
    start: Instant,
}
struct ResultMessage {
    revision: u64,
    result: Result<Vec<usize>, String>,
    start: Instant,
}
struct Current {
    request: Request,
    snapshot: Snapshot,
    start: Instant,
    waiting: bool,
    committed: Option<String>,
}

pub struct Engine {
    dictionary: Dictionary,
    history: History,
    sequence: Arc<AtomicU64>,
    tx: Option<mpsc::SyncSender<Job>>,
    rx: Option<mpsc::Receiver<ResultMessage>>,
    current: Option<Current>,
    budget: Duration,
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
            history: History::default(),
            sequence: sequence.clone(),
            tx: None,
            rx: None,
            current: None,
            budget,
            model_name: "disabled".into(),
        };
        if let Some(mut model) = reranker {
            engine.model_name = model.name().into();
            let (tx, jobs) = mpsc::sync_channel::<Job>(1);
            let (results, rx) = mpsc::sync_channel::<ResultMessage>(1);
            std::thread::spawn(move || {
                while let Ok(job) = jobs.recv() {
                    if sequence.load(Ordering::Acquire) != job.revision
                        || job.start.elapsed() >= budget
                    {
                        continue;
                    }
                    let remaining = budget.saturating_sub(job.start.elapsed());
                    let result = model
                        .rank(&job.request, &job.candidates, remaining)
                        .and_then(|order| {
                            validate_order(&order, job.candidates.len())?;
                            Ok(order)
                        });
                    if sequence.load(Ordering::Acquire) == job.revision {
                        let _ = results.try_send(ResultMessage {
                            revision: job.revision,
                            result,
                            start: job.start,
                        });
                    }
                }
            });
            engine.tx = Some(tx);
            engine.rx = Some(rx);
        }
        engine
    }
    pub fn submit(&mut self, request: Request) -> Result<Snapshot, String> {
        self.submit_inner(request, None)
    }
    /// Accept real IME candidates without replacing their text with generated words.
    /// The caller must supply trusted input-scope flags and enforce its own UI epoch.
    pub fn submit_external(
        &mut self,
        request: Request,
        texts: Vec<String>,
    ) -> Result<Snapshot, String> {
        if request.kind == InputKind::Normal {
            if texts.len() > 8 {
                return Err("at most 8 external candidates are supported".into());
            }
            let mut seen = std::collections::HashSet::new();
            for text in &texts {
                if text.is_empty()
                    || text.chars().count() > 128
                    || text.chars().any(char::is_control)
                    || !seen.insert(text.clone())
                {
                    return Err("invalid or duplicate external candidate".into());
                }
            }
        }
        let candidates = texts
            .into_iter()
            .map(|text| Candidate {
                text,
                source: "external_ime".into(),
            })
            .collect();
        self.submit_inner(request, Some(candidates))
    }
    fn submit_inner(
        &mut self,
        request: Request,
        external: Option<Vec<Candidate>>,
    ) -> Result<Snapshot, String> {
        validate_request(&request).map_err(str::to_owned)?;
        let start = Instant::now();
        let revision = self.sequence.fetch_add(1, Ordering::AcqRel) + 1;
        // Purge already-arrived old results. No typed text is logged or persisted.
        if let Some(rx) = &self.rx {
            while rx.try_recv().is_ok() {}
        }
        let sensitive = request.kind != InputKind::Normal;
        let mut candidates = if sensitive {
            Vec::new()
        } else {
            external.unwrap_or_else(|| self.dictionary.lookup(&request.reading))
        };
        self.history.apply(&request, &mut candidates);
        let base_us = start.elapsed().as_micros() as u64;
        let mut snapshot = Snapshot {
            revision,
            candidates: candidates.clone(),
            phase: if sensitive { "suppressed" } else { "base" }.into(),
            detail: if sensitive {
                "sensitive_input_excluded"
            } else if self.tx.is_none() {
                "model_disabled"
            } else {
                "local_dictionary"
            }
            .into(),
            base_us,
            total_us: base_us,
        };
        let mut waiting = false;
        if !sensitive && !request.private && !candidates.is_empty() {
            if let Some(tx) = &self.tx {
                match tx.try_send(Job {
                    revision,
                    request: request.clone(),
                    candidates,
                    start,
                }) {
                    Ok(()) => {
                        waiting = true;
                        snapshot.detail = "reranking_pending".into();
                    }
                    Err(_) => {
                        snapshot.detail = "worker_busy_fallback".into();
                    }
                }
            }
        } else if request.private && !sensitive {
            snapshot.detail = "private_mode_model_and_history_disabled".into();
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
        if let Some(rx) = &self.rx {
            while let Ok(message) = rx.try_recv() {
                if message.revision != revision || !current.waiting {
                    continue;
                }
                current.waiting = false;
                if message.start.elapsed() > self.budget {
                    current.snapshot.detail = "deadline_fallback".into();
                } else {
                    match message.result {
                        Ok(order) => {
                            let old = current.snapshot.candidates.clone();
                            current.snapshot.candidates =
                                order.into_iter().map(|i| old[i].clone()).collect();
                            current.snapshot.phase = "reranked".into();
                            current.snapshot.detail = self.model_name.clone();
                        }
                        Err(_) => {
                            current.snapshot.detail = "model_error_fallback".into();
                        }
                    }
                }
                current.snapshot.total_us = current.start.elapsed().as_micros() as u64;
            }
        }
        if current.waiting && current.start.elapsed() > self.budget {
            current.waiting = false;
            current.snapshot.detail = "deadline_fallback".into();
            current.snapshot.total_us = current.start.elapsed().as_micros() as u64;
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
        if let Some(committed) = &current.committed {
            return if committed == &text {
                Ok(committed.clone())
            } else {
                Err("conversion already committed".into())
            };
        }
        self.history.commit(&current.request, &text);
        current.committed = Some(text.clone());
        // Freeze chosen candidates; a later result can never change a committed value.
        current.waiting = false;
        self.sequence.fetch_add(1, Ordering::AcqRel);
        current.snapshot.phase = "committed".into();
        current.snapshot.detail = "candidate_committed".into();
        Ok(text)
    }
    pub fn commit_text(&mut self, revision: u64, text: &str) -> Result<String, String> {
        let current = self.current.as_ref().ok_or("no active conversion")?;
        if current.snapshot.revision != revision {
            return Err("stale revision".into());
        }
        let index = current
            .snapshot
            .candidates
            .iter()
            .position(|c| c.text == text)
            .ok_or("candidate is not in this conversion")?;
        self.commit(revision, index)
    }
    pub fn set_history(&mut self, enabled: bool) {
        self.history.set_enabled(enabled);
    }
    pub fn history_enabled(&self) -> bool {
        self.history.enabled()
    }
    pub fn history_len(&self) -> usize {
        self.history.len()
    }
    pub fn clear_history(&mut self) {
        self.history.clear();
    }
}

#[cfg(test)]
mod tests {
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
    fn history_changes_rank() {
        let mut e = Engine::new(Dictionary::demo(), None, Duration::from_millis(30));
        e.set_history(true);
        let s = e.submit(r("はし")).unwrap();
        e.commit(s.revision, 1).unwrap();
        let s = e.submit(r("はし")).unwrap();
        assert_eq!(s.candidates[0].text, "箸");
        e.set_history(false);
        assert_eq!(e.history_len(), 0);
    }
    #[test]
    fn length_limit() {
        let mut e = engine(1, 100);
        assert!(e.submit(r(&"あ".repeat(129))).is_err());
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
        assert!(e.submit_external(r("はし"), vec!["x".repeat(129)]).is_err());
    }
    #[test]
    fn duplicate_commit_idempotent() {
        let mut e = Engine::new(Dictionary::demo(), None, Duration::from_millis(30));
        e.set_history(true);
        let s = e.submit(r("はし")).unwrap();
        assert_eq!(e.commit_text(s.revision, "箸").unwrap(), "箸");
        assert_eq!(e.commit_text(s.revision, "箸").unwrap(), "箸");
        assert!(e.commit_text(s.revision, "橋").is_err());
        let second = e.submit(r("はし")).unwrap();
        e.commit_text(second.revision, "橋").unwrap();
        assert_eq!(e.submit(r("はし")).unwrap().candidates[0].text, "橋");
    }
}
