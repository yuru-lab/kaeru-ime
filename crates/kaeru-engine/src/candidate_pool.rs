//! Priority-layered candidate pool (`CandidatePool`) enforcing conversion ranking invariants by construction.
//!
//! Replaces scattered `Vec::insert(0, ...)` and ad-hoc `sort_by` calls with 9 explicit,
//! totally ordered layers (`CandidateLayer`).
//!
//! Invariants enforced mechanically:
//! 1. **Rank #1 Exact Guard**: Any candidate with `edit_kind != EditKind::Exact` pushed into
//!    `PrimaryExact` is automatically demoted to `VerifiedTypoRepair` — a typo repair can NEVER
//!    hijack Rank #1.
//! 2. **Strict Layer Precedence**:
//!    `PersonalExact > ExplicitDelegate > PrimaryExact > VerifiedTypoRepair > ContextualAltsAndRewrites
//!     > LexiconCommonKanji > RankedTankanji > KanaAndProperTail > GuaranteedLiterals`.
//! 3. **Single Deduplication & Reserved Tail Literals**:
//!    `finalize(max_candidates)` deduplicates once (highest layer wins) and guarantees up to 2 tail
//!    slots for `GuaranteedLiterals` (hiragana / katakana fallbacks) whenever `max_candidates >= 3`.
use crate::decoder::CandidateItem;
use crate::typo::EditKind;
use std::collections::HashSet;

pub const NUM_CANDIDATE_LAYERS: usize = 9;

/// Strict priority layers forming the ranking constitution of Kaeru IME.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(usize)]
pub enum CandidateLayer {
    /// User-registered dictionary & high-priority personal exact matches (empty when `private`).
    PersonalExact = 0,
    /// Explicit calculator delegates (`1280*1.1=`, `ぜいこみ1280`).
    ExplicitDelegate = 1,
    /// Rank #1 exact surface (neural best, GraphRAG/Rescore winner, or unrecognized-kana acronym).
    PrimaryExact = 2,
    /// Verified typo repairs — strictly Rank #2+ by construction.
    VerifiedTypoRepair = 3,
    /// Date/digit-width rewriters, neural runner-up beams, phrase homophones (`期待：`), auxiliary ASCII.
    ContextualAltsAndRewrites = 4,
    /// Common SudachiDict Kanji compounds & frequent standalone 1-char Kanji.
    LexiconCommonKanji = 5,
    /// Vocab-normalized reading-rank × BPE-frequency single Kanji (`単漢字`) & Kyujitai/Itaiji.
    RankedTankanji = 6,
    /// Clean kana dictionary words, rare/archaic single Kanji, proper nouns (`pos_cat == 2`), extra ASCII.
    KanaAndProperTail = 7,
    /// Reserved tail slots (up to 2) for hiragana / katakana / raw literal fallback.
    GuaranteedLiterals = 8,
}

impl CandidateLayer {
    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    pub const ALL: [CandidateLayer; NUM_CANDIDATE_LAYERS] = [
        CandidateLayer::PersonalExact,
        CandidateLayer::ExplicitDelegate,
        CandidateLayer::PrimaryExact,
        CandidateLayer::VerifiedTypoRepair,
        CandidateLayer::ContextualAltsAndRewrites,
        CandidateLayer::LexiconCommonKanji,
        CandidateLayer::RankedTankanji,
        CandidateLayer::KanaAndProperTail,
        CandidateLayer::GuaranteedLiterals,
    ];
}

/// Priority-bucketed candidate accumulator with structural invariant enforcement.
#[derive(Clone, Debug)]
pub struct CandidatePool {
    buckets: [Vec<CandidateItem>; NUM_CANDIDATE_LAYERS],
}

impl Default for CandidatePool {
    fn default() -> Self {
        Self::new()
    }
}

impl CandidatePool {
    pub fn new() -> Self {
        Self {
            buckets: std::array::from_fn(|_| Vec::new()),
        }
    }

    /// Inserts a candidate into `layer`.
    ///
    /// Structural Guard: non-`Exact` typo candidates are NEVER permitted in `PrimaryExact`
    /// and are automatically routed into `VerifiedTypoRepair`.
    pub fn push(&mut self, layer: CandidateLayer, item: CandidateItem) {
        if item.text.is_empty() {
            return;
        }
        let target = if layer == CandidateLayer::PrimaryExact && item.edit_kind != EditKind::Exact {
            CandidateLayer::VerifiedTypoRepair
        } else {
            layer
        };
        self.buckets[target.index()].push(item);
    }

    /// Promotes exact item(s) to `PrimaryExact`, demoting any existing `PrimaryExact` items cleanly
    /// to the front of `ContextualAltsAndRewrites` (used e.g. for unrecognized Katakana fallback
    /// acronym promotion `イメ -> IME`).
    pub fn promote_to_primary(&mut self, items: Vec<CandidateItem>) {
        let valid: Vec<CandidateItem> = items
            .into_iter()
            .filter(|c| !c.text.is_empty() && c.edit_kind == EditKind::Exact)
            .collect();
        if valid.is_empty() {
            return;
        }
        let prev = std::mem::take(&mut self.buckets[CandidateLayer::PrimaryExact.index()]);
        if !prev.is_empty() {
            let ctx = &mut self.buckets[CandidateLayer::ContextualAltsAndRewrites.index()];
            let mut merged = prev;
            merged.append(ctx);
            *ctx = merged;
        }
        self.buckets[CandidateLayer::PrimaryExact.index()] = valid;
    }

    /// Prepends an item to the front of `layer` (respecting the `PrimaryExact` exactness guard).
    pub fn push_front(&mut self, layer: CandidateLayer, item: CandidateItem) {
        if item.text.is_empty() {
            return;
        }
        let target = if layer == CandidateLayer::PrimaryExact && item.edit_kind != EditKind::Exact {
            CandidateLayer::VerifiedTypoRepair
        } else {
            layer
        };
        self.buckets[target.index()].insert(0, item);
    }

    /// Returns the first candidate currently in `PrimaryExact`, if any.
    pub fn primary_exact(&self) -> Option<&CandidateItem> {
        self.buckets[CandidateLayer::PrimaryExact.index()].first()
    }

    /// Returns the highest-priority candidate currently in any non-literal layer (0..=7).
    pub fn top_body_candidate(&self) -> Option<&CandidateItem> {
        for layer in &CandidateLayer::ALL[..8] {
            if let Some(first) = self.buckets[layer.index()].first() {
                return Some(first);
            }
        }
        None
    }

    /// Returns true if no candidates exist in layers 0..=7 (ignoring `GuaranteedLiterals`).
    pub fn is_body_empty(&self) -> bool {
        self.top_body_candidate().is_none()
    }

    /// Returns true if `layer` currently contains at least one candidate.
    pub fn has_layer(&self, layer: CandidateLayer) -> bool {
        !self.buckets[layer.index()].is_empty()
    }

    /// Returns a read-only slice of candidates currently stored in `layer`.
    pub fn layer_items(&self, layer: CandidateLayer) -> &[CandidateItem] {
        &self.buckets[layer.index()]
    }

    /// Returns total candidates currently accumulated across layers 0..=7 (before deduplication).
    pub fn body_raw_len(&self) -> usize {
        self.buckets[..8].iter().map(Vec::len).sum()
    }

    /// Returns per-layer item counts for `ConversionTrace`.
    pub fn layer_counts(&self) -> [usize; NUM_CANDIDATE_LAYERS] {
        std::array::from_fn(|i| self.buckets[i].len())
    }

    /// Returns the minimum score currently present in layers 0..=7, or `default`.
    pub fn last_body_score(&self, default: f32) -> f32 {
        for layer in CandidateLayer::ALL[..8].iter().rev() {
            if let Some(last) = self.buckets[layer.index()].last() {
                return last.score;
            }
        }
        default
    }

    /// Merges all 9 layers in strict precedence order, deduplicating by `text` (highest layer wins),
    /// reserving up to 2 tail slots for missing `GuaranteedLiterals` when `max_candidates >= 3`,
    /// and truncating cleanly to `max_candidates.max(1)`.
    pub fn finalize(self, max_candidates: usize) -> (Vec<CandidateItem>, [usize; NUM_CANDIDATE_LAYERS]) {
        let cap = max_candidates.max(1);
        let counts = self.layer_counts();
        let [l0, l1, l2, l3, l4, l5, l6, l7, l8] = self.buckets;

        // 1. Deduplicate body layers (0..=7) in strict precedence order
        let mut seen: HashSet<String> = HashSet::with_capacity(cap.min(128));
        let mut body: Vec<CandidateItem> = Vec::with_capacity(cap.min(128));
        for bucket in [l0, l1, l2, l3, l4, l5, l6, l7] {
            for item in bucket {
                if !item.text.is_empty() && seen.insert(item.text.clone()) {
                    body.push(item);
                }
            }
        }

        // 2. Deduplicate `GuaranteedLiterals` (up to 2 tail literals)
        let mut literals: Vec<CandidateItem> = Vec::with_capacity(2);
        let mut lit_seen: HashSet<String> = HashSet::new();
        for item in l8 {
            if !item.text.is_empty() && lit_seen.insert(item.text.clone()) {
                literals.push(item);
            }
        }

        // 3. Reserve tail slots ONLY for literals not already present in the kept prefix of `body`
        if body.is_empty() {
            literals.truncate(cap);
            return (literals, counts);
        }

        // Determine how many tail literals will be appended if we reserve up to 2 slots
        let reserve_max = if cap >= 3 { 2 } else { 0 };
        let mut body_keep = body.len().min(cap);
        if reserve_max > 0 {
            let tentative_body_cap = cap.saturating_sub(reserve_max).max(1);
            let tentative_present: HashSet<&str> = body
                .iter()
                .take(tentative_body_cap)
                .map(|c| c.text.as_str())
                .collect();
            let missing_lits = literals
                .iter()
                .filter(|l| !tentative_present.contains(l.text.as_str()))
                .count()
                .min(reserve_max);
            body_keep = body.len().min(cap.saturating_sub(missing_lits).max(1));
        }

        let mut out: Vec<CandidateItem> = body.into_iter().take(body_keep).collect();
        let out_texts: HashSet<String> = out.iter().map(|c| c.text.clone()).collect();
        for lit in literals {
            if out.len() >= cap {
                break;
            }
            if !out_texts.contains(&lit.text) {
                out.push(lit);
            }
        }
        out.truncate(cap);
        (out, counts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(text: &str, edit_kind: EditKind) -> CandidateItem {
        CandidateItem {
            text: text.into(),
            source: "test".into(),
            score: 0.0,
            edit_kind,
            reading_verified: true,
        }
    }

    #[test]
    fn typo_cannot_hijack_primary_exact() {
        let mut pool = CandidatePool::new();
        // Even if someone pushes a Typo into PrimaryExact first, it MUST be demoted to VerifiedTypoRepair!
        pool.push(CandidateLayer::PrimaryExact, mk("雰囲気", EditKind::CommonSlip));
        pool.push(CandidateLayer::PrimaryExact, mk("不陰気", EditKind::Exact));
        let (out, counts) = pool.finalize(10);
        assert_eq!(out[0].text, "不陰気");
        assert_eq!(out[0].edit_kind, EditKind::Exact);
        assert_eq!(out[1].text, "雰囲気");
        assert_eq!(out[1].edit_kind, EditKind::CommonSlip);
        assert_eq!(counts[CandidateLayer::PrimaryExact.index()], 1);
        assert_eq!(counts[CandidateLayer::VerifiedTypoRepair.index()], 1);
    }

    #[test]
    fn strict_layer_order_and_reserved_tail_literals() {
        let mut pool = CandidatePool::new();
        pool.push(CandidateLayer::GuaranteedLiterals, mk("こう", EditKind::Exact));
        pool.push(CandidateLayer::GuaranteedLiterals, mk("コウ", EditKind::Exact));
        for ch in ["高", "校", "行", "光", "好", "広"] {
            pool.push(CandidateLayer::RankedTankanji, mk(ch, EditKind::Exact));
        }
        pool.push(CandidateLayer::LexiconCommonKanji, mk("甲", EditKind::Exact));
        pool.push(CandidateLayer::ContextualAltsAndRewrites, mk("候", EditKind::Exact));
        pool.push(CandidateLayer::VerifiedTypoRepair, mk("こう（修正）", EditKind::Dakuten));
        pool.push(CandidateLayer::PrimaryExact, mk("工", EditKind::Exact));
        pool.push(CandidateLayer::ExplicitDelegate, mk("100", EditKind::Exact));
        pool.push(CandidateLayer::PersonalExact, mk("Kaeru", EditKind::Exact));

        let (out, _) = pool.finalize(8);
        let texts: Vec<&str> = out.iter().map(|c| c.text.as_str()).collect();
        // Layers 0..=5 fill first 6 slots; last 2 slots reserved for `こう` & `コウ`!
        assert_eq!(
            texts,
            vec!["Kaeru", "100", "工", "こう（修正）", "候", "甲", "こう", "コウ"]
        );
    }

    #[test]
    fn promote_to_primary_preserves_old_primary_as_contextual_alt() {
        let mut pool = CandidatePool::new();
        pool.push(CandidateLayer::PrimaryExact, mk("イメ", EditKind::Exact));
        pool.promote_to_primary(vec![mk("IME", EditKind::Exact), mk("ime", EditKind::Exact)]);
        let (out, _) = pool.finalize(8);
        let texts: Vec<&str> = out.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, vec!["IME", "ime", "イメ"]);
    }
}
