use crate::dictionary::normalize;
use crate::engine::Engine;
use crate::{InputKind, Request};
use serde::Serialize;
use std::collections::HashSet;

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct SegmentCandidate {
    pub text: String,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<i32>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct SegmentState {
    pub index: usize,
    pub reading: String,
    pub selected_index: usize,
    pub selected_text: String,
    pub total_candidates: usize,
    pub candidates: Vec<SegmentCandidate>,
}

impl SegmentState {
    pub(super) fn select(&mut self, index: usize) -> bool {
        let Some(candidate) = self.candidates.get(index) else {
            return false;
        };
        self.selected_index = index;
        self.selected_text.clone_from(&candidate.text);
        true
    }
}

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct SpanOverride {
    pub start_segment: u32,
    pub end_segment: u32,
    pub reading: String,
    pub text: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct CombinedChoice {
    pub(crate) text: String,
    pub(crate) segment_texts: Vec<String>,
    pub(crate) span_overrides: Vec<SpanOverride>,
}

pub fn to_katakana(reading: &str) -> String {
    reading
        .chars()
        .map(|c| {
            if ('ぁ'..='ゖ').contains(&c) {
                char::from_u32(c as u32 + 0x60).unwrap_or(c)
            } else {
                c
            }
        })
        .collect()
}

pub(crate) fn build_sample_segment_state(
    index: usize,
    reading: &str,
    engine: &Engine,
    private: bool,
    rules: &[crate::config::StyleRule],
) -> SegmentState {
    let mut raw = engine.dictionary().lookup_for(reading, private);
    let mut seen = HashSet::new();
    raw.retain_mut(|c| {
        c.text = super::styled_candidate(&c.text, &c.source, rules);
        seen.insert(c.text.clone())
    });
    let req = Request {
        reading: normalize(reading),
        context: String::new(),
        kind: InputKind::Normal,
        private,
    };
    engine.apply_learning(&req, &mut raw);
    let candidates: Vec<SegmentCandidate> = raw
        .into_iter()
        .take(64)
        .map(|c| SegmentCandidate {
            text: c.text,
            source: c.source,
            cost: None,
        })
        .collect();
    let selected_text = candidates
        .first()
        .map(|c| c.text.clone())
        .unwrap_or_else(|| reading.to_string());
    let total_candidates = candidates.len();
    SegmentState {
        index,
        reading: reading.to_string(),
        selected_index: 0,
        selected_text,
        total_candidates,
        candidates,
    }
}

pub(crate) fn build_combined_choices(
    segments: &[SegmentState],
    focused_segment: usize,
    include_other_segment_alternatives: bool,
) -> Result<Vec<CombinedChoice>, String> {
    if segments.is_empty() || focused_segment >= segments.len() {
        return Err("invalid segment state".into());
    }
    let mut choices = Vec::new();
    let mut seen = HashSet::new();

    let mut add_multi_variant = |overrides: &[(usize, usize)]| {
        let mut text = String::new();
        let mut segment_texts = Vec::with_capacity(segments.len());
        for (i, seg) in segments.iter().enumerate() {
            let pick = if let Some((_, cand_idx)) = overrides.iter().find(|(s, _)| *s == i) {
                seg.candidates.get(*cand_idx)
            } else {
                seg.candidates
                    .get(seg.selected_index)
                    .or_else(|| seg.candidates.first())
            };
            let Some(cand) = pick else {
                return;
            };
            text.push_str(&cand.text);
            segment_texts.push(cand.text.clone());
        }
        if text.chars().count() <= 256 && seen.insert(text.clone()) {
            choices.push(CombinedChoice {
                text,
                segment_texts,
                ..Default::default()
            });
        }
    };

    if include_other_segment_alternatives && segments.len() > 1 {
        add_multi_variant(&[(focused_segment, segments[focused_segment].selected_index)]);
        for rank in 0..4 {
            for (seg_idx, seg) in segments.iter().enumerate() {
                if rank < seg.candidates.len() {
                    add_multi_variant(&[(seg_idx, rank)]);
                }
            }
        }
        let mut cross_pairs = Vec::new();
        for s1 in 0..segments.len() {
            for s2 in (s1 + 1)..segments.len() {
                for r1 in 1..=2 {
                    for r2 in 1..=2 {
                        if r1 < segments[s1].candidates.len() && r2 < segments[s2].candidates.len()
                        {
                            let cost1 = segments[s1].candidates[r1]
                                .cost
                                .unwrap_or((r1 as i32) * 500);
                            let cost2 = segments[s2].candidates[r2]
                                .cost
                                .unwrap_or((r2 as i32) * 500);
                            cross_pairs.push((cost1.saturating_add(cost2), s1, r1, s2, r2));
                        }
                    }
                }
            }
        }
        cross_pairs.sort_by_key(|(cost, s1, r1, s2, r2)| (*cost, *s1, *r1, *s2, *r2));
        for (_, s1, r1, s2, r2) in cross_pairs {
            add_multi_variant(&[(s1, r1), (s2, r2)]);
        }
        for rank in 4..64 {
            for (seg_idx, seg) in segments.iter().enumerate() {
                if rank < seg.candidates.len() {
                    add_multi_variant(&[(seg_idx, rank)]);
                }
            }
        }
    } else {
        for cand_idx in 0..segments[focused_segment].candidates.len() {
            add_multi_variant(&[(focused_segment, cand_idx)]);
        }
    }

    choices.truncate(64);
    if choices.is_empty() {
        return Err("candidates exceed browser prototype limit".into());
    }
    Ok(choices)
}

// Spans have no per-segment native index; merge their readings before editing or learning.
pub(crate) fn choice_segment_states(segments: &[SegmentState], choice: &CombinedChoice) -> Vec<SegmentState> {
    let mut result = Vec::new();
    let mut i = 0;
    while i < segments.len() {
        let mut seg = segments[i].clone();
        let text = choice.segment_texts.get(i).unwrap_or(&seg.selected_text);
        if let Some(span) = choice
            .span_overrides
            .iter()
            .find(|s| s.start_segment as usize == i)
        {
            let end = span.end_segment as usize;
            seg.reading = segments[i..end]
                .iter()
                .map(|s| s.reading.as_str())
                .collect();
            seg.candidates = vec![SegmentCandidate {
                text: text.clone(),
                source: "mozc_lattice".into(),
                cost: None,
            }];
            i = end;
        } else {
            i += 1;
        }
        seg.index = result.len();
        let index = if let Some(pos) = seg.candidates.iter().position(|c| &c.text == text) {
            pos
        } else {
            seg.candidates.insert(
                0,
                SegmentCandidate {
                    text: text.clone(),
                    source: "external_ime".into(),
                    cost: None,
                },
            );
            0
        };
        seg.select(index);
        seg.total_candidates = seg.total_candidates.max(seg.candidates.len());
        result.push(seg);
    }
    result
}
