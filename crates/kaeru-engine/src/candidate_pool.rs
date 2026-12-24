//! Group contributions by origin for generation and tracing. The display order is
//! decided once, after context scoring and before reserving missing literals.
use crate::decoder::CandidateItem;
use crate::llama_ffi::DraftConfidence;
use crate::ranking::{rank, Evidence};
use crate::typo::EditKind;
use std::collections::HashMap;
use std::collections::HashSet;

pub const NUM_CANDIDATE_LAYERS: usize = 9;

/// Generation paths, numbered for ConversionTrace.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum CandidateLayer {
    /// User-registered dictionary & high-priority personal exact matches (empty when `private`).
    PersonalExact = 0,
    /// Explicit calculations and numeric forms (`1280*1.1=`, `１０：３０`, `５じ`).
    ExplicitDelegate = 1,
    /// Rank #1 exact surface (neural best, GraphRAG/Rescore winner, or unrecognized-kana acronym).
    PrimaryExact = 2,
    /// Repair proposals, separate from the exact anchor.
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
}

#[derive(Clone, Debug)]
struct RepairSupport {
    base: String,
    text: String,
    delta: f32,
    can_lead: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum RepairEvidence {
    Manual,
    Tagged(DraftConfidence),
    SameReading(DraftConfidence),
}

impl DraftConfidence {
    pub(crate) fn reliable_mean(self) -> bool {
        self.mean_logp >= -0.15
    }
}

impl RepairEvidence {
    fn supports_repair(self, delta: f32) -> bool {
        let (confidence, same_reading) = match self {
            Self::Manual => return false,
            Self::Tagged(c) => (c, false),
            Self::SameReading(c) => (c, true),
        };
        let Some(change) = confidence.change_logp else {
            return false;
        };
        // The changed token must beat all alternatives combined. An easy
        // prefix or suffix can otherwise mask an uncertain rewrite.
        if !(change >= -std::f32::consts::LN_2 && confidence.reliable_mean()) {
            return false;
        }
        let decisive = change >= 0.8_f32.ln() && confidence.mean_logp >= 0.95_f32.ln();
        delta
            >= if decisive {
                0.75
            } else if same_reading {
                1.0
            } else {
                1.5
            }
    }
}

/// Request-local accumulator. The two support components have different units.
#[derive(Clone, Debug)]
pub struct CandidatePool {
    buckets: [Vec<CandidateItem>; NUM_CANDIDATE_LAYERS],
    confidence: f32,
    evidence: HashMap<String, (f32, f32)>,
    repairs: Vec<RepairSupport>,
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
            confidence: 0.,
            evidence: HashMap::new(),
            repairs: Vec::new(),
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

    pub(crate) fn set_confidence(&mut self, margin: f32) {
        self.confidence = margin;
    }
    pub(crate) fn confidence(&self) -> f32 {
        self.confidence
    }
    pub(crate) fn add_repair(
        &mut self,
        item: CandidateItem,
        delta: Option<f32>,
        evidence: RepairEvidence,
    ) -> bool {
        let mut can_lead = false;
        if let (Some(base), Some(delta)) = (self.primary_exact(), delta.filter(|d| d.is_finite())) {
            can_lead = item.reading_verified && evidence.supports_repair(delta);
            self.repairs.push(RepairSupport {
                base: base.text.clone(),
                text: item.text.clone(),
                delta,
                can_lead,
            });
        }
        self.push(CandidateLayer::VerifiedTypoRepair, item);
        can_lead
    }

    pub(crate) fn support(&mut self, text: &str, model: f32, context: f32) {
        let entry = self.evidence.entry(text.to_owned()).or_default();
        if model.is_finite() && model != 0. {
            entry.0 = model;
        }
        if context.is_finite() {
            entry.1 = (entry.1 + context).clamp(-1., 1.);
        }
    }

    /// Returns the first candidate currently in `PrimaryExact`, if any.
    pub fn primary_exact(&self) -> Option<&CandidateItem> {
        self.buckets[CandidateLayer::PrimaryExact.index()].first()
    }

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

    /// Scale for synthetic scores used during enrichment, independent of bucket order.
    pub fn last_body_score(&self, default: f32) -> f32 {
        self.buckets
            .iter()
            .flatten()
            .map(|c| c.score)
            .reduce(f32::min)
            .unwrap_or(default)
    }

    pub fn finalize(
        mut self,
        max_candidates: usize,
    ) -> (Vec<CandidateItem>, [usize; NUM_CANDIDATE_LAYERS]) {
        let cap = max_candidates.max(1);
        let counts = self.layer_counts();
        let l8 = std::mem::take(&mut self.buckets[CandidateLayer::GuaranteedLiterals.index()]);
        let anchor_text = self.primary_exact().map(|c| c.text.clone());
        // Near-tied beams may differ by the last kanji across quantized KV
        // batches. A verified whole dictionary word corroborates the longer beam.
        let whole_word = self.primary_exact().and_then(|base| {
            if base.source != "cursor_beam" || !base.reading_verified {
                return None;
            }
            let words = &self.buckets[CandidateLayer::LexiconCommonKanji.index()];
            if words
                .iter()
                .any(|w| w.source == "lexicon_exact" && w.text == base.text)
            {
                return None;
            }
            self.buckets[CandidateLayer::ContextualAltsAndRewrites.index()]
                .iter()
                .find(|alt| {
                    alt.source == "cursor_beam"
                        && alt.reading_verified
                        && alt.edit_kind == EditKind::Exact
                        && alt.text != base.text
                        && alt.text.starts_with(&base.text)
                        && (base.score - alt.score).abs() < 0.2
                        && words
                            .iter()
                            .any(|w| w.source == "lexicon_exact" && w.text == alt.text)
                })
                .map(|alt| alt.text.clone())
        });
        let mut body = Vec::with_capacity(self.body_raw_len());
        for (group, items) in self.buckets.into_iter().enumerate() {
            for (i, item) in items.into_iter().enumerate() {
                let (model, context) = self.evidence.get(&item.text).copied().unwrap_or_default();
                // A weak beam is evidence against that path, not against a separate
                // exact dictionary hit. Keep positive context support on both.
                let (model, context) = if item.source == "lexicon_exact" {
                    (0., context.max(0.))
                } else {
                    (model, context)
                };
                let anchor = group == CandidateLayer::PrimaryExact.index() && i == 0;
                let personal = group == CandidateLayer::PersonalExact.index();
                let protected = (personal && item.source != "personal_history")
                    || group == CandidateLayer::ExplicitDelegate.index();
                let repair = item.edit_kind != EditKind::Exact;
                // Within one generator, position reflects lexicon cost, frequency
                // or search order. Never compare their synthetic raw scores.
                let support = 1. / (1. + i as f32 * 0.13);
                let prior = if group == CandidateLayer::ExplicitDelegate.index() {
                    0.98 * support
                } else if group == CandidateLayer::PrimaryExact.index() || protected {
                    support
                } else if personal {
                    (item.score / 4.).clamp(0., 1.)
                } else if repair {
                    support
                } else {
                    let quality = if group == CandidateLayer::KanaAndProperTail.index() {
                        0.24
                    } else if item.source == "tankanji" {
                        0.41
                    } else {
                        0.76
                    };
                    quality * support
                };
                let corroborated = !repair && whole_word.as_ref() == Some(&item.text);
                let e = Evidence {
                    prior: if corroborated {
                        1.
                    } else if anchor && whole_word.is_some() {
                        0.76 / 1.13
                    } else {
                        prior
                    },
                    // Quantized prefill can shift near-tied alternatives across a
                    // lexical score. Use half-nat bins, keeping the leader gap intact.
                    model: (model * 2.).round() * 0.15,
                    // A frequent spelling supports a candidate but is not
                    // independent context evidence for a different reading.
                    context: if repair { 0. } else { context },
                    cost: item.edit_kind.penalty() * 0.045
                        + if item.source == "lexicon_lattice"
                            && anchor_text.as_ref().is_some_and(|base| {
                                base.chars()
                                    .rev()
                                    .take(2)
                                    .ne(item.text.chars().rev().take(2))
                            })
                        {
                            0.35
                        } else {
                            0.
                        },
                    repair,
                    anchor,
                    protected,
                    corroborated,
                };
                body.push((item, e));
            }
        }
        let mut order = rank(
            body.iter().map(|(item, e)| (item.text.as_str(), *e)),
            self.confidence,
        );
        // Discard evidence against an anchor superseded by context.
        if let Some(&first) = order.first() {
            let mut changed = false;
            for support in self.repairs {
                if support.base != body[first].0.text {
                    continue;
                }
                if let Some((_, e)) = body
                    .iter_mut()
                    .find(|(c, e)| e.repair && c.text == support.text)
                {
                    e.context = (support.delta / 3.).clamp(-1., 1.);
                    e.corroborated = support.can_lead;
                    changed = true;
                }
            }
            if changed {
                order = rank(
                    body.iter().map(|(item, e)| (item.text.as_str(), *e)),
                    self.confidence,
                );
            }
        }
        let mut body: Vec<_> = body.into_iter().map(|(item, _)| Some(item)).collect();
        let body: Vec<_> = order
            .into_iter()
            .take(cap)
            .map(|i| body[i].take().unwrap())
            .collect();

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
    fn a_weak_beam_does_not_penalize_an_independent_dictionary_hit() {
        let order = |context| {
            let mut pool = CandidatePool::new();
            pool.push(CandidateLayer::PrimaryExact, mk("孝行", EditKind::Exact));
            pool.push(
                CandidateLayer::ContextualAltsAndRewrites,
                mk("高校", EditKind::Exact),
            );
            for text in ["高校", "行々"] {
                let mut word = mk(text, EditKind::Exact);
                word.source = "lexicon_exact".into();
                pool.push(CandidateLayer::LexiconCommonKanji, word);
            }
            pool.support("高校", 0., context);
            pool.finalize(3)
                .0
                .into_iter()
                .map(|i| i.text)
                .collect::<Vec<_>>()
        };
        assert_eq!(order(-0.15), ["孝行", "高校", "行々"]);
        assert_eq!(order(-0.15), order(-0.09));
        assert_eq!(order(1.)[0], "高校");
    }

    #[test]
    fn small_prefill_noise_does_not_swap_alternatives() {
        let order = |gap| {
            let mut pool = CandidatePool::new();
            pool.push(CandidateLayer::PrimaryExact, mk("形", EditKind::Exact));
            pool.push(
                CandidateLayer::ContextualAltsAndRewrites,
                mk("型", EditKind::Exact),
            );
            pool.push(
                CandidateLayer::LexiconCommonKanji,
                mk("方", EditKind::Exact),
            );
            pool.push(
                CandidateLayer::LexiconCommonKanji,
                mk("過多", EditKind::Exact),
            );
            pool.support("型", gap, 0.);
            pool.finalize(4)
                .0
                .into_iter()
                .map(|i| i.text)
                .collect::<Vec<_>>()
        };
        assert_eq!(order(-0.46), order(-0.58));
        assert_ne!(order(-0.46), order(-1.));
    }

    #[test]
    fn near_tied_abbreviation_needs_an_independent_whole_word_match() {
        let first = |gap: f32, dictionary| {
            let mut pool = CandidatePool::new();
            let mut short = mk("蕎", EditKind::Exact);
            short.source = "cursor_beam".into();
            let mut full = mk("蕎麦", EditKind::Exact);
            full.source = "cursor_beam".into();
            full.score = -gap;
            pool.push(CandidateLayer::PrimaryExact, short);
            pool.push(CandidateLayer::ContextualAltsAndRewrites, full.clone());
            if dictionary {
                full.source = "lexicon_exact".into();
                pool.push(CandidateLayer::LexiconCommonKanji, full);
            }
            pool.set_confidence(gap / 2.);
            pool.finalize(1).0.remove(0).text
        };
        assert_eq!(first(0.1f32, true), "蕎麦");
        assert_eq!(first(0.1, false), "蕎");
        assert_eq!(first(1., true), "蕎");
    }

    #[test]
    fn repair_needs_confirmation_against_the_actual_winner() {
        let mut pool = CandidatePool::new();
        pool.push(CandidateLayer::PrimaryExact, mk("ああ", EditKind::Exact));
        use RepairEvidence::{Manual, SameReading, Tagged};
        let strong = DraftConfidence {
            mean_logp: -0.01,
            change_logp: Some(-0.01),
        };
        for (delta, confirmed, first) in [
            (
                1.,
                SameReading(DraftConfidence {
                    mean_logp: -0.12,
                    ..strong
                }),
                "あ",
            ),
            (3., Manual, "ああ"),
            (0.5, Tagged(strong), "ああ"),
            (3., Tagged(strong), "あ"),
            (1., Tagged(strong), "あ"),
            (
                3.,
                Tagged(DraftConfidence {
                    change_logp: Some(-1.),
                    ..strong
                }),
                "ああ",
            ),
            (
                3.,
                Tagged(DraftConfidence {
                    change_logp: None,
                    ..strong
                }),
                "ああ",
            ),
            (
                1.,
                Tagged(DraftConfidence {
                    mean_logp: -0.12,
                    ..strong
                }),
                "ああ",
            ),
        ] {
            let mut trial = pool.clone();
            let can_lead = trial.add_repair(mk("あ", EditKind::CommonSlip), Some(delta), confirmed);
            assert_eq!(can_lead, first == "あ");
            let (out, _) = trial.finalize(10);
            assert_eq!(out[0].text, first, "{delta}, {confirmed:?}");
            assert_eq!(out.len(), 2);
        }
        pool.add_repair(mk("あ", EditKind::CommonSlip), Some(3.), Tagged(strong));
        pool.promote_to_primary(vec![mk("別", EditKind::Exact)]);
        assert_eq!(pool.clone().finalize(10).0[0].text, "別");
        pool.push(CandidateLayer::PersonalExact, mk("登録", EditKind::Exact));
        assert_eq!(pool.finalize(10).0[0].text, "登録");
    }

    #[test]
    fn explicit_registrations_keep_order_and_provenance_despite_model_evidence() {
        let mut pool = CandidatePool::new();
        for text in ["好", "幸"] {
            let mut entry = mk(text, EditKind::Exact);
            entry.source = "user_dictionary".into();
            pool.push(CandidateLayer::PersonalExact, entry);
        }
        pool.push(CandidateLayer::PrimaryExact, mk("幸", EditKind::Exact));
        pool.push(CandidateLayer::ExplicitDelegate, mk("幸", EditKind::Exact));
        pool.support("好", -1., -1.);
        pool.support("幸", 1., 1.);
        let (out, _) = pool.finalize(2);
        assert_eq!(out[0].text, "好");
        assert_eq!(out[1].text, "幸");
        assert!(out.iter().all(|c| c.source == "user_dictionary"));
    }

    #[test]
    fn typo_cannot_hijack_primary_exact() {
        let mut pool = CandidatePool::new();
        // Even if someone pushes a Typo into PrimaryExact first, it MUST be demoted to VerifiedTypoRepair!
        pool.push(
            CandidateLayer::PrimaryExact,
            mk("雰囲気", EditKind::CommonSlip),
        );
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
    fn explicit_choices_and_reserved_tail_literals() {
        let mut pool = CandidatePool::new();
        pool.push(
            CandidateLayer::GuaranteedLiterals,
            mk("こう", EditKind::Exact),
        );
        pool.push(
            CandidateLayer::GuaranteedLiterals,
            mk("コウ", EditKind::Exact),
        );
        for ch in ["高", "校", "行", "光", "好", "広"] {
            pool.push(CandidateLayer::RankedTankanji, mk(ch, EditKind::Exact));
        }
        pool.push(
            CandidateLayer::LexiconCommonKanji,
            mk("甲", EditKind::Exact),
        );
        pool.push(
            CandidateLayer::ContextualAltsAndRewrites,
            mk("候", EditKind::Exact),
        );
        pool.push(
            CandidateLayer::VerifiedTypoRepair,
            mk("こう（修正）", EditKind::Dakuten),
        );
        pool.push(CandidateLayer::PrimaryExact, mk("工", EditKind::Exact));
        pool.push(CandidateLayer::ExplicitDelegate, mk("100", EditKind::Exact));
        pool.push(CandidateLayer::PersonalExact, mk("Kaeru", EditKind::Exact));

        let (out, _) = pool.finalize(8);
        let texts: Vec<&str> = out.iter().map(|c| c.text.as_str()).collect();
        // Explicit choices and the literal reserve survive truncation.
        assert_eq!(
            texts,
            vec![
                "Kaeru",
                "100",
                "工",
                "こう（修正）",
                "候",
                "甲",
                "こう",
                "コウ"
            ]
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

#[cfg(test)]
mod contextual_tests {
    use super::*;

    #[test]
    fn stronger_context_can_outweigh_the_search_winner_only_when_uncertain() {
        let choice = |gap, support| {
            let mut pool = CandidatePool::new();
            pool.set_confidence(gap);
            for (layer, text) in [
                (CandidateLayer::PrimaryExact, "橋"),
                (CandidateLayer::LexiconCommonKanji, "箸"),
            ] {
                pool.push(
                    layer,
                    CandidateItem {
                        text: text.into(),
                        source: "test".into(),
                        score: 0.0,
                        edit_kind: EditKind::Exact,
                        reading_verified: true,
                    },
                );
            }
            pool.support("箸", 0.0, support);
            pool.finalize(2).0.remove(0).text
        };
        assert_eq!(choice(0.0, 0.0), "橋");
        assert_eq!(choice(0.0, 1.0), "箸");
        assert_eq!(choice(1.0, 1.0), "橋");
        assert_eq!(choice(0.0, f32::NAN), "橋");
    }
}
