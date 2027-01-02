//! Strict 11-layer deterministic candidate pool.
//!
//! Candidates are grouped by provenance layer and finalized in strict tier order
//! without cross-layer score-decay interleaving.
use crate::decoder::CandidateItem;
use crate::neural::RepairEvidence as NeuralRepairEvidence;
use crate::typo::EditKind;
use std::collections::{HashMap, HashSet};

pub const NUM_CANDIDATE_LAYERS: usize = 11;

/// Generation paths, numbered in strict display priority order for `ConversionTrace`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum CandidateLayer {
    /// User-registered dictionary (protected, registration order) & personal history.
    PersonalExact = 0,
    /// Explicit calculations and numeric forms (`1280*1.1=`, `１０：３０`, `５じ`).
    ExplicitDelegate = 1,
    /// Rank #1 exact surface (neural best, contextual rescore winner, or acronym promotion).
    PrimaryExact = 2,
    /// Confirmed or manual typo repair proposals, separate from the exact anchor.
    VerifiedTypoRepair = 3,
    /// Neural runner-up beams, date/counter/digit-width rewriters, phrase homophones, direct non-kana symbols, rescued ASCII.
    ContextualAltsAndRewrites = 4,
    /// Common exact-word Kanji homophones (Joyo-aware + CharLM-ordered).
    LexiconCommonKanji = 5,
    /// Hiragana / katakana / raw literals (also 2-slot tail-reserved on small display caps).
    GuaranteedLiterals = 6,
    /// Kana-reading non-emoji symbols (`※`, `①`, `→`, `（）`, `㍽`, math, Greek, units).
    Symbols = 7,
    /// Primary single-kanji (`単漢字`: Joyo + primary `rank <= 1` common in-vocab + direct Itaiji).
    RankedTankanji = 8,
    /// Kana-reading emoji and kaomoji (VS16-deduplicated).
    EmojiAndKaomoji = 9,
    /// Rare/secondary/OOV tankanji, archaic high-cost lexicon words, proper nouns (`pos_cat == 2`), extra ASCII.
    KanaAndProperTail = 10,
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
    Neural(NeuralRepairEvidence),
}

impl RepairEvidence {
    fn supports_repair(self, delta: f32) -> bool {
        let ev = match self {
            Self::Manual => return false,
            Self::Neural(ev) => ev,
        };
        if !ev.edit_verified || !ev.nat_gain.is_finite() || !ev.min_char_logp.is_finite() {
            return false;
        }
        // Guard against uncertain character transitions masking an unnatural rewrite.
        // In a character-level LM, particle-to-kanji word boundaries (`の予`, `を始`, `がい`)
        // routinely sit around -3.5..-6.0 nats while broken katakana/nonsense sits at -7.5..-12.0.
        // Keep the strict -3.2 floor for modest gains, and relax to -6.2 only when the repair
        // delivers an overwhelming CharLM gain (>= 6.0 nats, >400x more likely).
        let min_char_floor = if ev.nat_gain >= 6.0 { -6.2 } else { -3.2 };
        if ev.min_char_logp < min_char_floor {
            return false;
        }
        let decisive = ev.min_char_logp >= -1.2;
        delta >= if decisive { 1.0 } else { 1.5 }
    }
}

/// Request-local candidate accumulator finalized in strict tier order.
#[derive(Clone, Debug)]
pub struct CandidatePool {
    buckets: [Vec<CandidateItem>; NUM_CANDIDATE_LAYERS],
    confidence: f32,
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

    /// Inserts a deterministic exact rewrite ahead of lower-priority items in `layer`.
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

    /// Returns total candidates currently accumulated across core word layers `0..=5`
    /// (`PersonalExact` through `LexiconCommonKanji`, before deduplication).
    pub fn body_raw_len(&self) -> usize {
        self.buckets[..=CandidateLayer::LexiconCommonKanji.index()]
            .iter()
            .map(Vec::len)
            .sum()
    }

    /// Returns per-layer item counts for `ConversionTrace`.
    pub fn layer_counts(&self) -> [usize; NUM_CANDIDATE_LAYERS] {
        std::array::from_fn(|i| self.buckets[i].len())
    }

    pub fn finalize(
        mut self,
        max_candidates: usize,
    ) -> (Vec<CandidateItem>, [usize; NUM_CANDIDATE_LAYERS]) {
        let counts = self.layer_counts();
        let whole_word = self.corroborated_word();

        // 1. Split PersonalExact into protected user_dictionary (registration order) and
        //    learned_history (`personal_history`, sorted by score desc, never displacing PrimaryExact).
        let personal = std::mem::take(&mut self.buckets[CandidateLayer::PersonalExact.index()]);
        let mut user_registered = Vec::new();
        let mut learned_history = Vec::new();
        for item in personal {
            if item.source == "personal_history" {
                learned_history.push(item);
            } else {
                user_registered.push(item);
            }
        }
        learned_history.sort_by(|a, b| b.score.total_cmp(&a.score));

        let explicit_delegate =
            std::mem::take(&mut self.buckets[CandidateLayer::ExplicitDelegate.index()]);
        let mut primary_exact =
            std::mem::take(&mut self.buckets[CandidateLayer::PrimaryExact.index()]);
        let mut contextual_alts =
            std::mem::take(&mut self.buckets[CandidateLayer::ContextualAltsAndRewrites.index()]);

        // 2. Apply near-tied whole-word corroboration cleanly within PrimaryExact.
        if let Some(ref corroborated) = whole_word {
            if let Some(pos) = contextual_alts
                .iter()
                .position(|c| c.edit_kind == EditKind::Exact && c.text == *corroborated)
            {
                let item = contextual_alts.remove(pos);
                primary_exact.insert(0, item);
            }
        }

        // 3. Determine pre-repair leader (user_registered > ExplicitDelegate > PrimaryExact).
        //    learned_history NEVER displaces PrimaryExact[0].
        let pre_repair_leader = user_registered
            .first()
            .or_else(|| explicit_delegate.first())
            .or_else(|| primary_exact.first())
            .map(|c| c.text.as_str());
        let primary_is_leader =
            user_registered.is_empty() && explicit_delegate.is_empty() && !primary_exact.is_empty();

        // 4. Filter and rank VerifiedTypoRepair strictly against the actual pre-repair leader.
        let mut repair_support: HashMap<String, (f32, bool)> = HashMap::new();
        let mut max_any_delta: HashMap<String, f32> = HashMap::new();
        for sup in &self.repairs {
            max_any_delta
                .entry(sup.text.clone())
                .and_modify(|d| *d = d.max(sup.delta))
                .or_insert(sup.delta);
        }
        if let Some(leader) = pre_repair_leader {
            for sup in &self.repairs {
                if sup.base == leader {
                    repair_support
                        .entry(sup.text.clone())
                        .and_modify(|e| {
                            if sup.delta > e.0 {
                                *e = (sup.delta, sup.can_lead);
                            }
                        })
                        .or_insert((sup.delta, sup.can_lead));
                }
            }
        }

        let mut repairs: Vec<(usize, CandidateItem)> =
            std::mem::take(&mut self.buckets[CandidateLayer::VerifiedTypoRepair.index()])
                .into_iter()
                .enumerate()
                .collect();
        repairs.sort_by(|(idx_a, a), (idx_b, b)| {
            let sup_a = repair_support.get(&a.text);
            let sup_b = repair_support.get(&b.text);
            sup_b
                .is_some()
                .cmp(&sup_a.is_some())
                .then_with(|| {
                    let da = sup_a.map_or(f32::NEG_INFINITY, |s| s.0);
                    let db = sup_b.map_or(f32::NEG_INFINITY, |s| s.0);
                    db.total_cmp(&da)
                })
                .then_with(|| a.edit_kind.penalty().total_cmp(&b.edit_kind.penalty()))
                .then_with(|| idx_a.cmp(idx_b))
        });

        let lexicon_common =
            std::mem::take(&mut self.buckets[CandidateLayer::LexiconCommonKanji.index()]);
        let guaranteed_literals =
            std::mem::take(&mut self.buckets[CandidateLayer::GuaranteedLiterals.index()]);
        let symbols = std::mem::take(&mut self.buckets[CandidateLayer::Symbols.index()]);
        let ranked_tankanji =
            std::mem::take(&mut self.buckets[CandidateLayer::RankedTankanji.index()]);
        let emoji_kaomoji =
            std::mem::take(&mut self.buckets[CandidateLayer::EmojiAndKaomoji.index()]);
        let kana_proper_tail =
            std::mem::take(&mut self.buckets[CandidateLayer::KanaAndProperTail.index()]);

        // 5. Exact-over-repair dedup guard: collect all EditKind::Exact texts across every layer
        //    so a repair candidate can NEVER shadow an exact match with repair provenance.
        let mut exact_texts = HashSet::new();
        for slice in [
            user_registered.as_slice(),
            explicit_delegate.as_slice(),
            primary_exact.as_slice(),
            learned_history.as_slice(),
            contextual_alts.as_slice(),
            lexicon_common.as_slice(),
            guaranteed_literals.as_slice(),
            symbols.as_slice(),
            ranked_tankanji.as_slice(),
            emoji_kaomoji.as_slice(),
            kana_proper_tail.as_slice(),
        ] {
            for item in slice {
                if item.edit_kind == EditKind::Exact && !item.text.is_empty() {
                    exact_texts.insert(item.text.clone());
                }
            }
        }

        let mut filtered_repairs: Vec<CandidateItem> = repairs
            .into_iter()
            .map(|(_, item)| item)
            .filter(|item| !exact_texts.contains(&item.text))
            .collect();

        let promoted_repair = if primary_is_leader {
            filtered_repairs
                .first()
                .and_then(|top| {
                    repair_support
                        .get(&top.text)
                        .filter(|s| s.1)
                        .map(|_| ())
                })
                .map(|_| filtered_repairs.remove(0))
        } else {
            None
        };

        let mut strong_repairs = Vec::new();
        let mut weak_repairs = Vec::new();
        for item in filtered_repairs {
            let is_negative_delta = repair_support
                .get(&item.text)
                .map(|(delta, _)| *delta <= 0.0)
                .unwrap_or_else(|| max_any_delta.get(&item.text).is_some_and(|&d| d <= 0.0));
            if is_negative_delta {
                weak_repairs.push(item);
            } else {
                strong_repairs.push(item);
            }
        }

        // 6. Emit layers in strict deterministic tier order with first-seen-wins deduplication.
        let mut reserve_literals = Vec::new();
        {
            let mut seen_lit = HashSet::new();
            for lit in &guaranteed_literals {
                if !lit.text.is_empty() && seen_lit.insert(lit.text.clone()) {
                    reserve_literals.push(lit.clone());
                }
            }
        }

        let mut out = Vec::with_capacity(max_candidates.max(1));
        let mut seen = HashSet::new();
        let mut emit = |items: Vec<CandidateItem>| {
            for item in items {
                if !item.text.is_empty() && seen.insert(item.text.clone()) {
                    out.push(item);
                }
            }
        };

        emit(user_registered);
        emit(explicit_delegate);
        if let Some(promoted) = promoted_repair {
            emit(vec![promoted]);
        }
        emit(primary_exact);
        emit(strong_repairs);
        emit(learned_history);
        emit(contextual_alts);
        emit(lexicon_common);
        emit(guaranteed_literals);
        emit(symbols);
        emit(ranked_tankanji);
        emit(emoji_kaomoji);
        emit(weak_repairs);
        emit(kana_proper_tail);

        // 7. Truncate to display cap while guaranteeing up to 2 tail slots for missing literals.
        let cap = max_candidates.max(1);
        out.truncate(cap);
        if cap >= 3 && !reserve_literals.is_empty() {
            reserve_literals.truncate(2);
            let to_add: Vec<CandidateItem> = reserve_literals
                .iter()
                .filter(|lit| !out.iter().any(|c| c.text == lit.text))
                .cloned()
                .collect();
            if !to_add.is_empty() {
                let mut need_drop = (out.len() + to_add.len()).saturating_sub(cap);
                let mut idx = out.len();
                while need_drop > 0 && idx > 0 {
                    idx -= 1;
                    if !reserve_literals.iter().any(|lit| lit.text == out[idx].text) {
                        out.remove(idx);
                        need_drop -= 1;
                    }
                }
                for lit in to_add {
                    if out.len() >= cap {
                        break;
                    }
                    out.push(lit);
                }
            }
        }

        (out, counts)
    }

    fn corroborated_word(&self) -> Option<String> {
        // Near-tied beams may differ by the last kanji across quantized batches.
        // A verified whole dictionary word corroborates the longer beam.
        let base = self.primary_exact()?;
        if !matches!(base.source.as_str(), "neural_beam" | "neural_fast") || !base.reading_verified
        {
            return None;
        }
        let words = self.layer_items(CandidateLayer::LexiconCommonKanji);
        if words
            .iter()
            .any(|w| w.source == "lexicon_exact" && w.text == base.text)
        {
            return None;
        }
        self.layer_items(CandidateLayer::ContextualAltsAndRewrites)
            .iter()
            .find(|alt| {
                matches!(alt.source.as_str(), "neural_beam" | "neural_fast")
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
    fn near_tied_abbreviation_needs_an_independent_whole_word_match() {
        let first = |gap: f32, dictionary| {
            let mut pool = CandidatePool::new();
            let mut short = mk("蕎", EditKind::Exact);
            short.source = "neural_beam".into();
            let mut full = mk("蕎麦", EditKind::Exact);
            full.source = "neural_beam".into();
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
        assert_eq!(first(0.2, true), "蕎");
        assert_eq!(first(1., true), "蕎");
    }

    #[test]
    fn repair_needs_confirmation_against_the_actual_winner() {
        let mut pool = CandidatePool::new();
        pool.push(CandidateLayer::PrimaryExact, mk("ああ", EditKind::Exact));
        use RepairEvidence::{Manual, Neural};
        let strong = NeuralRepairEvidence {
            nat_gain: 3.0,
            min_char_logp: -0.5,
            edit_verified: true,
        };
        for (delta, confirmed, first) in [
            (1.1, Neural(strong), "あ"),
            (3., Manual, "ああ"),
            (0.5, Neural(strong), "ああ"),
            (3., Neural(strong), "あ"),
            (
                3.,
                Neural(NeuralRepairEvidence {
                    min_char_logp: -4.0,
                    ..strong
                }),
                "ああ",
            ),
            (
                10.,
                Neural(NeuralRepairEvidence {
                    nat_gain: 10.0,
                    min_char_logp: -5.0,
                    edit_verified: true,
                }),
                "あ",
            ),
            (
                10.,
                Neural(NeuralRepairEvidence {
                    nat_gain: 10.0,
                    min_char_logp: -7.0,
                    edit_verified: true,
                }),
                "ああ",
            ),
            (
                3.,
                Neural(NeuralRepairEvidence {
                    edit_verified: false,
                    ..strong
                }),
                "ああ",
            ),
            (
                1.2,
                Neural(NeuralRepairEvidence {
                    min_char_logp: -2.0,
                    ..strong
                }),
                "ああ",
            ),
            (
                1.8,
                Neural(NeuralRepairEvidence {
                    min_char_logp: -2.0,
                    ..strong
                }),
                "あ",
            ),
        ] {
            let mut trial = pool.clone();
            let can_lead = trial.add_repair(mk("あ", EditKind::CommonSlip), Some(delta), confirmed);
            assert_eq!(can_lead, first == "あ");
            let (out, _) = trial.finalize(10);
            assert_eq!(out[0].text, first, "{delta}, {confirmed:?}");
            assert_eq!(out.len(), 2);
        }
        pool.add_repair(mk("あ", EditKind::CommonSlip), Some(3.), Neural(strong));
        pool.promote_to_primary(vec![mk("別", EditKind::Exact)]);
        assert_eq!(pool.clone().finalize(10).0[0].text, "別");
        pool.push(CandidateLayer::PersonalExact, mk("登録", EditKind::Exact));
        assert_eq!(pool.finalize(10).0[0].text, "登録");
    }

    #[test]
    fn repair_support_only_applies_while_leader_stays_the_same() {
        let mut pool = CandidatePool::new();
        pool.push(CandidateLayer::PrimaryExact, mk("橋", EditKind::Exact));
        pool.push(
            CandidateLayer::LexiconCommonKanji,
            mk("箸", EditKind::Exact),
        );
        let repair = CandidateItem {
            source: "kaeru_neural_typo".into(),
            score: -2.5,
            ..mk("半紙", EditKind::CommonSlip)
        };
        pool.add_repair(
            repair,
            Some(3.),
            RepairEvidence::Neural(NeuralRepairEvidence {
                nat_gain: 3.0,
                min_char_logp: -0.5,
                edit_verified: true,
            }),
        );

        // Same leader ("橋") -> corroborated repair leads
        let (out, counts) = pool.clone().finalize(3);
        let texts: Vec<_> = out.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, ["半紙", "橋", "箸"]);
        assert_eq!(counts, [0, 0, 1, 1, 0, 1, 0, 0, 0, 0, 0]);
        let item = out.iter().find(|c| c.text == "半紙").unwrap();
        assert_eq!((item.source.as_str(), item.score), ("kaeru_neural_typo", -2.5));
        assert_eq!(item.edit_kind, EditKind::CommonSlip);
        assert!(item.reading_verified);

        // Leader replaced via promote_to_primary ("箸") -> repair base no longer matches
        let mut promoted = pool.clone();
        promoted.promote_to_primary(vec![mk("箸", EditKind::Exact)]);
        let texts: Vec<_> = promoted
            .finalize(3)
            .0
            .into_iter()
            .map(|c| c.text)
            .collect();
        assert_eq!(texts, ["箸", "半紙", "橋"]);

        // Leader replaced by ExplicitDelegate -> repair cannot lead
        let mut delegated = pool.clone();
        delegated.push(CandidateLayer::ExplicitDelegate, mk("100", EditKind::Exact));
        let texts: Vec<_> = delegated
            .finalize(4)
            .0
            .into_iter()
            .map(|c| c.text)
            .collect();
        assert_eq!(texts, ["100", "橋", "半紙", "箸"]);
    }

    #[test]
    fn manual_support_reorders_repairs_below_the_winner() {
        let mut pool = CandidatePool::new();
        pool.push(CandidateLayer::PrimaryExact, mk("橋", EditKind::Exact));
        for (text, delta) in [("半紙", None), ("発し", Some(3.))] {
            pool.add_repair(
                mk(text, EditKind::CommonSlip),
                delta,
                RepairEvidence::Manual,
            );
        }
        let (out, _) = pool.finalize(3);
        let texts: Vec<_> = out.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, ["橋", "発し", "半紙"]);
    }

    #[test]
    fn literal_slots_preserve_the_ranked_prefix_and_skip_duplicates() {
        let mut pool = CandidatePool::new();
        for text in ["こう", "こう", "コウ"] {
            pool.push(
                CandidateLayer::GuaranteedLiterals,
                mk(text, EditKind::Exact),
            );
        }
        let display = |pool: &CandidatePool, limit| {
            pool.clone()
                .finalize(limit)
                .0
                .into_iter()
                .map(|c| c.text)
                .collect::<Vec<_>>()
        };
        assert_eq!(display(&pool, 0), ["こう"]);
        assert_eq!(display(&pool, 3), ["こう", "コウ"]);
        for text in ["高", "校", "光"] {
            pool.push(
                CandidateLayer::LexiconCommonKanji,
                mk(text, EditKind::Exact),
            );
        }
        assert_eq!(display(&pool, 1), ["高"]);
        assert_eq!(display(&pool, 2), ["高", "校"]);
        assert_eq!(display(&pool, 3), ["高", "こう", "コウ"]);
        pool.push(CandidateLayer::PrimaryExact, mk("こう", EditKind::Exact));
        assert_eq!(display(&pool, 3), ["こう", "高", "コウ"]);
    }

    #[test]
    fn explicit_registrations_keep_order_and_provenance() {
        let mut pool = CandidatePool::new();
        for text in ["好", "幸"] {
            let mut entry = mk(text, EditKind::Exact);
            entry.source = "user_dictionary".into();
            pool.push(CandidateLayer::PersonalExact, entry);
        }
        pool.push(CandidateLayer::PrimaryExact, mk("幸", EditKind::Exact));
        pool.push(CandidateLayer::ExplicitDelegate, mk("幸", EditKind::Exact));
        let (out, _) = pool.finalize(2);
        assert_eq!(out[0].text, "好");
        assert_eq!(out[1].text, "幸");
        assert!(out.iter().all(|c| c.source == "user_dictionary"));
    }

    #[test]
    fn typo_cannot_hijack_primary_exact() {
        let mut pool = CandidatePool::new();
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

    #[test]
    fn strict_layer_order_never_interleaves_symbols_kanji_tankanji_and_emoji() {
        let mut pool = CandidatePool::new();
        pool.push(CandidateLayer::PrimaryExact, mk("顔", EditKind::Exact));
        for w in ["薫", "香"] {
            pool.push(CandidateLayer::LexiconCommonKanji, mk(w, EditKind::Exact));
        }
        pool.push(
            CandidateLayer::GuaranteedLiterals,
            mk("かお", EditKind::Exact),
        );
        pool.push(
            CandidateLayer::GuaranteedLiterals,
            mk("カオ", EditKind::Exact),
        );
        for s in ["※", "○"] {
            pool.push(CandidateLayer::Symbols, mk(s, EditKind::Exact));
        }
        for k in ["貌", "馨"] {
            pool.push(CandidateLayer::RankedTankanji, mk(k, EditKind::Exact));
        }
        for e in ["😀", "😃", "😄", "😊", "😂"] {
            pool.push(CandidateLayer::EmojiAndKaomoji, mk(e, EditKind::Exact));
        }
        for t in ["郎", "央", "夫"] {
            pool.push(CandidateLayer::KanaAndProperTail, mk(t, EditKind::Exact));
        }
        let (out, _) = pool.finalize(32);
        let texts: Vec<&str> = out.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(
            texts,
            vec![
                "顔", "薫", "香", "かお", "カオ", "※", "○", "貌", "馨", "😀", "😃", "😄", "😊",
                "😂", "郎", "央", "夫"
            ]
        );
    }

    #[test]
    fn tankanji_stem_respects_ranked_tankanji_layer() {
        let mut pool = CandidatePool::new();
        pool.push(CandidateLayer::PrimaryExact, mk("顔", EditKind::Exact));
        pool.push(
            CandidateLayer::LexiconCommonKanji,
            mk("花緒", EditKind::Exact),
        );
        pool.push(
            CandidateLayer::GuaranteedLiterals,
            mk("かお", EditKind::Exact),
        );
        let mut stem = mk("貌", EditKind::Exact);
        stem.source = "tankanji_stem".into();
        pool.push(CandidateLayer::RankedTankanji, stem);

        let (out, _) = pool.finalize(10);
        let texts: Vec<&str> = out.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, vec!["顔", "花緒", "かお", "貌"]);
    }

    #[test]
    fn personal_history_never_displaces_primary_exact() {
        let mut pool = CandidatePool::new();
        pool.push(CandidateLayer::PrimaryExact, mk("箸", EditKind::Exact));
        let mut hist = mk("橋", EditKind::Exact);
        hist.source = "personal_history".into();
        hist.score = 10.0;
        pool.push(CandidateLayer::PersonalExact, hist);
        pool.push(
            CandidateLayer::LexiconCommonKanji,
            mk("端", EditKind::Exact),
        );

        let (out, _) = pool.finalize(10);
        let texts: Vec<&str> = out.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, vec!["箸", "橋", "端"]);
    }

    #[test]
    fn verified_repair_never_shadows_exact_candidate_in_later_layer() {
        let mut pool = CandidatePool::new();
        pool.push(CandidateLayer::PrimaryExact, mk("橋", EditKind::Exact));
        let mut repair = mk("箸", EditKind::CommonSlip);
        repair.source = "kaeru_neural_typo".into();
        pool.add_repair(
            repair,
            Some(4.0),
            RepairEvidence::Neural(NeuralRepairEvidence {
                nat_gain: 4.0,
                min_char_logp: -0.5,
                edit_verified: true,
            }),
        );
        let mut exact = mk("箸", EditKind::Exact);
        exact.source = "lexicon_exact".into();
        pool.push(CandidateLayer::LexiconCommonKanji, exact);

        let (out, _) = pool.finalize(10);
        assert_eq!(out[0].text, "橋");
        assert_eq!(out[1].text, "箸");
        assert_eq!(out[1].edit_kind, EditKind::Exact);
        assert_eq!(out[1].source, "lexicon_exact");
    }

    #[test]
    fn negative_delta_repairs_never_crowd_contextual_alts() {
        let mut pool = CandidatePool::new();
        pool.push(
            CandidateLayer::PrimaryExact,
            mk("顔を洗う", EditKind::Exact),
        );
        pool.push(
            CandidateLayer::ContextualAltsAndRewrites,
            mk("顔をあわす", EditKind::Exact),
        );
        pool.push(
            CandidateLayer::GuaranteedLiterals,
            mk("かおをあらう", EditKind::Exact),
        );
        pool.add_repair(
            mk("顔を煽ら", EditKind::CommonSlip),
            Some(-8.9),
            RepairEvidence::Manual,
        );
        let (out, _) = pool.finalize(10);
        let texts: Vec<&str> = out.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, vec!["顔を洗う", "顔をあわす", "かおをあらう", "顔を煽ら"]);
    }

    #[test]
    fn negative_delta_repairs_stay_weak_after_leader_change() {
        let mut pool = CandidatePool::new();
        pool.push(
            CandidateLayer::PrimaryExact,
            mk("顔を洗う", EditKind::Exact),
        );
        pool.push(
            CandidateLayer::ContextualAltsAndRewrites,
            mk("顔をあわす", EditKind::Exact),
        );
        pool.add_repair(
            mk("顔を煽ら", EditKind::CommonSlip),
            Some(-8.9),
            RepairEvidence::Manual,
        );
        // Simulate a leader change after add_repair (e.g. user registration or promote_to_primary).
        let mut reg = mk("顔洗う", EditKind::Exact);
        reg.source = "user_dictionary".into();
        pool.push(CandidateLayer::PersonalExact, reg);

        let (out, _) = pool.finalize(10);
        let texts: Vec<&str> = out.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, vec!["顔洗う", "顔を洗う", "顔をあわす", "顔を煽ら"]);
    }

    #[test]
    fn literal_already_at_tail_does_not_truncate_valid_cap_slot() {
        let mut pool = CandidatePool::new();
        pool.push(CandidateLayer::PrimaryExact, mk("顔", EditKind::Exact));
        pool.push(
            CandidateLayer::LexiconCommonKanji,
            mk("薫", EditKind::Exact),
        );
        pool.push(
            CandidateLayer::LexiconCommonKanji,
            mk("馨", EditKind::Exact),
        );
        pool.push(
            CandidateLayer::GuaranteedLiterals,
            mk("かお", EditKind::Exact),
        );
        pool.push(CandidateLayer::Symbols, mk("📱", EditKind::Exact));

        let (out, _) = pool.finalize(5);
        let texts: Vec<&str> = out.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, vec!["顔", "薫", "馨", "かお", "📱"]);
    }
}
