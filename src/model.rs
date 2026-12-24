use crate::{validate_request, Candidate, CandidateMetadata, InputKind, Request, SegmentChoice};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone)]
pub struct CancellationToken {
    sequence: Arc<AtomicU64>,
    revision: u64,
}

impl CancellationToken {
    pub(crate) fn new(sequence: Arc<AtomicU64>, revision: u64) -> Self {
        Self { sequence, revision }
    }

    pub fn never() -> Self {
        Self::new(Arc::new(AtomicU64::new(0)), 0)
    }

    pub fn is_cancelled(&self) -> bool {
        self.sequence.load(Ordering::Acquire) != self.revision
    }
}

pub(crate) fn validate_model_scope(request: &Request) -> Result<(), String> {
    validate_request(request).map_err(str::to_owned)?;
    if request.kind != InputKind::Normal || request.private {
        return Err("input scope excludes model inference".into());
    }
    Ok(())
}

pub trait Reranker: Send + 'static {
    fn rerank_with_segments(
        &mut self,
        request: &Request,
        candidates: &[Candidate],
        metadata: &[CandidateMetadata],
        _segments: &[SegmentChoice],
        budget: Duration,
        cancellation: &CancellationToken,
    ) -> Result<Vec<Candidate>, String> {
        self.rerank_with_metadata(request, candidates, metadata, budget, cancellation)
    }

    fn rerank_with_metadata(
        &mut self,
        request: &Request,
        candidates: &[Candidate],
        metadata: &[CandidateMetadata],
        budget: Duration,
        cancellation: &CancellationToken,
    ) -> Result<Vec<Candidate>, String> {
        let order = self.rank_with_metadata(request, candidates, metadata, budget, cancellation)?;
        validate_order(&order, candidates.len())?;
        Ok(order.into_iter().map(|i| candidates[i].clone()).collect())
    }

    fn name(&self) -> &'static str;

    fn rank(
        &mut self,
        request: &Request,
        candidates: &[Candidate],
        budget: Duration,
    ) -> Result<Vec<usize>, String>;

    fn rank_cancelable(
        &mut self,
        request: &Request,
        candidates: &[Candidate],
        budget: Duration,
        cancellation: &CancellationToken,
    ) -> Result<Vec<usize>, String> {
        if cancellation.is_cancelled() {
            return Err("superseded request".into());
        }
        let result = self.rank(request, candidates, budget);
        if cancellation.is_cancelled() {
            Err("superseded request".into())
        } else {
            result
        }
    }

    fn rank_with_metadata(
        &mut self,
        request: &Request,
        candidates: &[Candidate],
        _metadata: &[CandidateMetadata],
        budget: Duration,
        cancellation: &CancellationToken,
    ) -> Result<Vec<usize>, String> {
        self.rank_cancelable(request, candidates, budget, cancellation)
    }
}

/// Deterministic test double for unit/protocol tests (`--demo-rules`).
pub struct DemoReranker {
    pub delay: Duration,
}

impl Reranker for DemoReranker {
    fn name(&self) -> &'static str {
        "context_rule_test_double_not_ai"
    }

    fn rank(&mut self, r: &Request, c: &[Candidate], _: Duration) -> Result<Vec<usize>, String> {
        validate_model_scope(r)?;
        std::thread::sleep(self.delay);
        // The demo uses co-occurrence in sample sentences and keeps dictionary order on ties.
        let mut order: Vec<usize> = (0..c.len()).collect();
        let context: Vec<_> = r.context.chars().filter(|&ch| kaeru_engine::reading_cursor::is_kanji(ch)).collect();
        if !context.is_empty() {
            order.sort_by_cached_key(|&i| {
                let overlap = include_str!("../data/demo_sentences.txt")
                    .lines()
                    .filter(|line| line.contains(&c[i].text))
                    .map(|line| context.iter().filter(|&&ch| line.contains(ch)).count())
                    .max()
                    .unwrap_or(0);
                std::cmp::Reverse(overlap)
            });
        }
        Ok(order)
    }
}

pub fn validate_order(order: &[usize], n: usize) -> Result<(), String> {
    if order.len() != n {
        return Err("order length mismatch".into());
    }
    let mut seen = vec![false; n];
    for &i in order {
        if i >= n || seen[i] {
            return Err("invalid candidate permutation".into());
        }
        seen[i] = true;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_order_accepts_permutations_and_rejects_duplicates() {
        assert!(validate_order(&[1, 0, 2], 3).is_ok());
        assert!(validate_order(&[0, 0, 2], 3).is_err());
        assert!(validate_order(&[0, 1], 3).is_err());
        assert!(validate_order(&[0, 1, 3], 3).is_err());
    }

    #[test]
    fn demo_reranker_respects_privacy_scope() {
        let mut demo = DemoReranker {
            delay: Duration::from_millis(0),
        };
        let req = Request {
            reading: "はし".into(),
            context: "ご飯を食べる".into(),
            kind: InputKind::Normal,
            private: true,
        };
        assert!(demo.rank(&req, &[], Duration::from_millis(10)).is_err());
    }
}
