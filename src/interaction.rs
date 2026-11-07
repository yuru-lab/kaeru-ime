//! One browser scratchpad session. No OS registration or background input capture.
use crate::engine::Engine;
use crate::native::NativeConversion;
use crate::resident::MozcWorker;
use crate::{validate_request, InputKind, Request, Snapshot};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Serialize)]
pub struct SentenceCandidate {
    pub text: String,
    /// Original converter indices, one per segment. These are not OS session IDs.
    pub native_indices: Vec<u32>,
}

/// A deliberately small candidate menu: baseline, then one-segment alternatives
/// in round-robin order. No generated word is inserted into a Mozc candidate.
/// Full segment editing and multi-segment lattice search are not implemented.
pub fn sentence_candidates(
    conversion: &NativeConversion,
) -> Result<Vec<SentenceCandidate>, String> {
    conversion.validate()?;
    let mut choices = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |segment: usize, rank: usize| {
        let selected: Vec<_> = conversion
            .segments
            .iter()
            .enumerate()
            .map(|(i, s)| &s.candidates[if i == segment { rank } else { 0 }])
            .collect();
        let text: String = selected.iter().map(|c| c.text.as_str()).collect();
        if text.chars().count() <= 128 && seen.insert(text.clone()) {
            choices.push(SentenceCandidate {
                text,
                native_indices: selected.iter().map(|c| c.index).collect(),
            });
        }
    };
    add(0, 0);
    // Each segment has at most 64 candidates, enforced by validate().
    for rank in 1..64 {
        for (segment, s) in conversion.segments.iter().enumerate() {
            if rank < s.candidates.len() {
                add(segment, rank);
            }
        }
    }
    choices.truncate(8);
    if choices.is_empty() {
        return Err("native candidates exceed browser prototype limit".into());
    }
    Ok(choices)
}

struct ActiveNative {
    revision: u64,
    base_us: u64,
    start: Instant,
    mozc_revision: String,
    segment_readings: Vec<String>,
    candidates: Vec<SentenceCandidate>,
}

pub struct Session {
    pub engine: Engine,
    native: Option<MozcWorker>,
    native_budget: Duration,
    request_id: u64,
    active: Option<ActiveNative>,
}

impl Session {
    pub fn new(engine: Engine, native: Option<MozcWorker>, native_budget: Duration) -> Self {
        Self {
            engine,
            native,
            native_budget,
            request_id: 0,
            active: None,
        }
    }
    pub fn status(&self) -> Value {
        json!({
            "engine": if self.native.is_some() { "mozc" } else { "sample_dictionary" },
            "model": self.engine.model_name,
            "history_enabled": self.engine.history_enabled(),
            "history_entries": self.engine.history_len(),
            "scope": "single browser scratchpad; no OS input integration",
            "candidate_policy": "up to 8 distinct complete strings; baseline plus one-segment alternatives",
            "native_requests": self.native.as_ref().map(|n| n.requests_sent),
        })
    }
    pub fn cancel(&mut self) {
        self.engine.cancel_current();
        self.active = None;
    }
    pub fn submit(&mut self, request: Request) -> Result<Value, String> {
        self.cancel();
        validate_request(&request).map_err(str::to_owned)?;
        if self.native.is_none() {
            let snapshot = self.engine.submit(request)?;
            return Ok(json!(snapshot));
        }
        // Gate before Mozc receives anything, including for empty compositions.
        if request.kind != InputKind::Normal || request.reading.is_empty() {
            let snapshot = self.engine.submit_external(request, Vec::new())?;
            return Ok(json!(snapshot));
        }
        let start = Instant::now();
        self.request_id = self
            .request_id
            .checked_add(1)
            .ok_or("request sequence exhausted")?;
        let conversion = self
            .native
            .as_mut()
            .unwrap()
            .convert(self.request_id, &request, 16, self.native_budget)
            .map_err(|_| "Mozc conversion unavailable; no sample fallback was substituted")?;
        let candidates = sentence_candidates(&conversion)?;
        let snapshot = self
            .engine
            .submit_external(request, candidates.iter().map(|c| c.text.clone()).collect())?;
        self.active = Some(ActiveNative {
            revision: snapshot.revision,
            base_us: start.elapsed().as_micros() as u64,
            start,
            mozc_revision: conversion.mozc_revision,
            segment_readings: conversion
                .segments
                .iter()
                .map(|s| s.reading.clone())
                .collect(),
            candidates,
        });
        Ok(self.project(snapshot))
    }
    fn project(&self, snapshot: Snapshot) -> Value {
        let revision = snapshot.revision;
        let mut result = json!(snapshot);
        if let Some(active) = self.active.as_ref().filter(|a| a.revision == revision) {
            result["base_us"] = json!(active.base_us);
            result["total_us"] = json!(active.start.elapsed().as_micros() as u64);
            result["native"] = json!({
                "mozc_revision":active.mozc_revision,
                "segment_readings":active.segment_readings,
                "candidate_origins":active.candidates,
                "selection_policy":"baseline_plus_one_segment_alternatives",
            });
            if let Some(candidates) = result["candidates"].as_array_mut() {
                for candidate in candidates {
                    candidate["source"] = json!("mozc");
                }
            }
        }
        result
    }
    pub fn poll(&mut self, revision: u64) -> Result<Value, String> {
        let snapshot = self.engine.poll(revision).ok_or("stale revision")?;
        Ok(self.project(snapshot))
    }
    pub fn commit(&mut self, revision: u64, text: &str) -> Result<Value, String> {
        let text = self.engine.commit_text(revision, text)?;
        Ok(json!({"text":text}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_candidate_identity_and_duplicate_surfaces() {
        let conversion = NativeConversion::from_bytes(include_bytes!(
            "../tests/fixtures/native_snapshot_synthetic.json"
        ))
        .unwrap();
        let candidates = sentence_candidates(&conversion).unwrap();
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].text, "橋");
        assert_eq!(candidates[1].text, "箸");
        assert_eq!(candidates[1].native_indices, vec![1]);
    }
    #[test]
    fn multi_segment_choices_are_whole_sentences() {
        let mut conversion = NativeConversion::from_bytes(include_bytes!(
            "../tests/fixtures/native_snapshot_synthetic.json"
        ))
        .unwrap();
        let mut second = conversion.segments[0].clone();
        second.index = 1;
        conversion.segments.push(second);
        conversion.reading = "はしはし".into();
        let choices = sentence_candidates(&conversion).unwrap();
        assert_eq!(
            choices.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
            vec!["橋橋", "箸橋", "橋箸"]
        );
        assert_eq!(choices[2].native_indices, vec![0, 1]);
    }
    #[test]
    fn cancel_invalidates_commit_and_poll() {
        let engine = Engine::new(
            crate::dictionary::Dictionary::demo(),
            None,
            Duration::from_millis(30),
        );
        let mut session = Session::new(engine, None, Duration::from_millis(30));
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
}
