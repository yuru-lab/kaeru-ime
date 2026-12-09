//! One browser scratchpad session. No OS registration or background input capture.
use crate::dictionary::{expand_reading_variants, normalize};
use crate::engine::Engine;
use crate::native::{NativeConversion, NativeSegment, NativeSpanCandidate};
use crate::resident::MozcWorker;
use crate::{
    validate_request, Candidate, CandidateMetadata, EditKind, InputKind, Request, SegmentChoice,
    SegmentOption, Snapshot,
};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct SentenceCandidate {
    pub text: String,
    /// Original converter indices per segment; spans and unmatched user entries use None.
    pub native_indices: Vec<Option<u32>>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct SegmentCandidate {
    pub text: String,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_index: Option<u32>,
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

#[derive(Clone, Debug, Default, Serialize)]
pub struct CombinedChoice {
    text: String,
    native_indices: Vec<Option<u32>>,
    segment_texts: Vec<String>,
    mozc_cost: Option<i32>,
    mozc_rank: Option<u32>,
    native_ranks: Vec<u32>,
    span_overrides: Vec<NativeSpanCandidate>,
    #[serde(skip)]
    pool_score: i64,
}

/// A deliberately small candidate menu: baseline, then one-segment alternatives
/// in round-robin order. No generated word is inserted into a Mozc candidate.
pub fn sentence_candidates(
    conversion: &NativeConversion,
) -> Result<Vec<SentenceCandidate>, String> {
    sentence_candidates_with_limit(conversion, 8)
}

pub fn sentence_candidates_with_limit(
    conversion: &NativeConversion,
    max_choices: usize,
) -> Result<Vec<SentenceCandidate>, String> {
    conversion.validate()?;
    if !conversion.span_candidates.is_empty() {
        return Ok(native_candidate_pool(conversion)?
            .into_iter()
            .take(max_choices.clamp(1, 64))
            .map(|c| SentenceCandidate {
                text: c.text,
                native_indices: c.native_indices,
            })
            .collect());
    }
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
        if text.chars().count() <= 256 && seen.insert(text.clone()) {
            choices.push(SentenceCandidate {
                text,
                native_indices: selected.iter().map(|c| Some(c.index)).collect(),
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
    choices.truncate(max_choices.clamp(1, 64));
    if choices.is_empty() {
        return Err("native candidates exceed browser prototype limit".into());
    }
    Ok(choices)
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

fn apply_segment_history(
    engine: &Engine,
    reading: &str,
    private: bool,
    candidates: &mut Vec<SegmentCandidate>,
) {
    if private || !engine.history_enabled() || candidates.len() <= 1 {
        return;
    }
    let req = Request {
        reading: reading.to_string(),
        context: String::new(),
        kind: InputKind::Normal,
        private: false,
    };
    let mut temp: Vec<Candidate> = candidates
        .iter()
        .map(|c| Candidate {
            text: c.text.clone(),
            source: c.source.clone(),
        })
        .collect();
    engine.apply_history(&req, &mut temp);
    let mut reordered = Vec::with_capacity(candidates.len());
    for item in temp {
        if let Some(pos) = candidates.iter().position(|c| c.text == item.text) {
            reordered.push(candidates.remove(pos));
        }
    }
    reordered.append(candidates);
    *candidates = reordered;
}

fn build_native_segment_state(
    index: usize,
    seg: &NativeSegment,
    engine: &Engine,
    private: bool,
    user_surfaces: &mut HashSet<String>,
) -> SegmentState {
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();
    let user_entries = engine
        .dictionary()
        .user_entries_with_particles(&seg.reading);
    let mut extra_user = 0usize;
    for entry in user_entries {
        if seen.insert(entry.text.clone()) {
            let matching_native = seg
                .candidates
                .iter()
                .find(|c| c.text == entry.text)
                .map(|c| c.index);
            if matching_native.is_none() {
                extra_user += 1;
            }
            user_surfaces.insert(entry.text.clone());
            candidates.push(SegmentCandidate {
                text: entry.text,
                source: "user_dictionary".into(),
                native_index: matching_native,
                cost: None,
            });
        }
    }
    for cand in &seg.candidates {
        if seen.insert(cand.text.clone()) {
            candidates.push(SegmentCandidate {
                text: cand.text.clone(),
                source: "mozc".into(),
                native_index: Some(cand.index),
                cost: Some(cand.cost),
            });
        }
    }
    candidates.truncate(64);
    apply_segment_history(engine, &seg.reading, private, &mut candidates);
    let selected_text = candidates
        .first()
        .map(|c| c.text.clone())
        .unwrap_or_else(|| seg.reading.clone());
    SegmentState {
        index,
        reading: seg.reading.clone(),
        selected_index: 0,
        selected_text,
        total_candidates: (seg.total_candidates as usize).saturating_add(extra_user),
        candidates,
    }
}

fn build_sample_segment_state(
    index: usize,
    reading: &str,
    engine: &Engine,
    private: bool,
) -> SegmentState {
    let mut raw = engine.dictionary().lookup(reading);
    let req = Request {
        reading: normalize(reading),
        context: String::new(),
        kind: InputKind::Normal,
        private,
    };
    engine.apply_history(&req, &mut raw);
    let candidates: Vec<SegmentCandidate> = raw
        .into_iter()
        .take(64)
        .map(|c| SegmentCandidate {
            text: c.text,
            source: c.source,
            native_index: None,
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

fn build_combined_choices(
    segments: &[SegmentState],
    focused_segment: usize,
    include_other_segment_alternatives: bool,
    full_user_entries: &[Candidate],
    span_candidates: &[NativeSpanCandidate],
    user_surfaces: &mut HashSet<String>,
) -> Result<Vec<CombinedChoice>, String> {
    if segments.is_empty() || focused_segment >= segments.len() {
        return Err("invalid segment state".into());
    }
    if include_other_segment_alternatives
        && segments
            .iter()
            .any(|s| s.candidates.iter().any(|c| c.cost.is_some()))
    {
        return build_lattice_choices(segments, full_user_entries, span_candidates, user_surfaces);
    }
    let mut choices = Vec::new();
    let mut seen = HashSet::new();

    if segments.len() > 1 && focused_segment == 0 {
        for entry in full_user_entries {
            if entry.text.chars().count() <= 256 && seen.insert(entry.text.clone()) {
                user_surfaces.insert(entry.text.clone());
                let mut seg_texts: Vec<String> =
                    segments.iter().map(|s| s.selected_text.clone()).collect();
                seg_texts[0] = entry.text.clone();
                choices.push(CombinedChoice {
                    text: entry.text.clone(),
                    native_indices: segments
                        .iter()
                        .map(|s| {
                            s.candidates
                                .get(s.selected_index)
                                .and_then(|c| c.native_index)
                        })
                        .collect(),
                    segment_texts: seg_texts,
                    ..Default::default()
                });
            }
        }
    }

    let mut add_multi_variant = |overrides: &[(usize, usize)]| {
        let mut text = String::new();
        let mut native_indices = Vec::with_capacity(segments.len());
        let mut segment_texts = Vec::with_capacity(segments.len());
        let mut has_user = false;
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
            if cand.source == "user_dictionary" {
                has_user = true;
            }
            text.push_str(&cand.text);
            native_indices.push(cand.native_index);
            segment_texts.push(cand.text.clone());
        }
        if text.chars().count() <= 256 && seen.insert(text.clone()) {
            if has_user {
                user_surfaces.insert(text.clone());
            }
            choices.push(CombinedChoice {
                text,
                native_indices,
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

fn build_lattice_choices(
    segments: &[SegmentState],
    full_user_entries: &[Candidate],
    span_candidates: &[NativeSpanCandidate],
    user_surfaces: &mut HashSet<String>,
) -> Result<Vec<CombinedChoice>, String> {
    let n = segments.len();
    let mut edges = vec![Vec::new(); n];
    let mut baseline = CombinedChoice {
        mozc_cost: Some(0),
        mozc_rank: Some(0),
        ..Default::default()
    };
    for (i, seg) in segments.iter().enumerate() {
        let selected = seg
            .candidates
            .get(seg.selected_index)
            .ok_or("invalid selected candidate")?;
        baseline.text.push_str(&selected.text);
        baseline.segment_texts.push(selected.text.clone());
        baseline.native_indices.push(selected.native_index);
        baseline.mozc_rank = baseline
            .mozc_rank
            .zip(selected.native_index)
            .and_then(|(a, b)| a.checked_add(b));
        if let Some(rank) = selected.native_index {
            baseline.native_ranks.push(rank);
        }
        baseline.mozc_cost = baseline
            .mozc_cost
            .zip(selected.cost)
            .map(|(a, b)| a.saturating_add(b));
        let mut seen = HashSet::new();
        for cand in std::iter::once(selected).chain(seg.candidates.iter().take(24)) {
            if !seen.insert(cand.text.clone()) {
                continue;
            }
            if n > 1 && cand.text != selected.text && cand.source != "user_dictionary" {
                let lexical = |s: &str| {
                    s.chars()
                        .any(|ch| ('一'..='鿿').contains(&ch) || ch == '々' || ch.is_numeric())
                };
                let delta = cand
                    .cost
                    .unwrap_or(0)
                    .saturating_sub(selected.cost.unwrap_or(0));
                if !lexical(&cand.text)
                    && (!lexical(&selected.text)
                        || delta <= 5
                        || seg.reading.chars().count() > 6
                        || cand.text.chars().any(|ch| ('ァ'..='ヿ').contains(&ch)))
                {
                    continue;
                }
                if delta > 5500 && !matches!(cand.text.as_str(), "十" | "10" | "１０") {
                    continue;
                }
            }
            if cand.source == "user_dictionary" {
                user_surfaces.insert(cand.text.clone());
            }
            edges[i].push((
                NativeSpanCandidate {
                    start_segment: i as u32,
                    end_segment: (i + 1) as u32,
                    reading: seg.reading.clone(),
                    text: cand.text.clone(),
                    cost: cand.cost.unwrap_or(0),
                    native_ranks: cand.native_index.into_iter().collect(),
                },
                cand.native_index,
                cand.cost,
                false,
            ));
        }
    }
    if baseline.text.chars().count() > 256 {
        return Err("native baseline exceeds candidate limit".into());
    }
    for sc in span_candidates {
        let start = sc.start_segment as usize;
        let end = sc.end_segment as usize;
        if start >= end || end > n {
            return Err("invalid lattice span".into());
        }
        let reading: String = segments[start..end]
            .iter()
            .map(|s| s.reading.as_str())
            .collect();
        if reading != sc.reading {
            return Err("lattice span reading mismatch".into());
        }
        edges[start].push((sc.clone(), None, Some(sc.cost), true));
    }
    // shortcut: retain 64 cost-prior paths; expand pruning only after measuring missed candidates and latency.
    let mut paths: Vec<Vec<CombinedChoice>> = vec![Vec::new(); n + 1];
    paths[0].push(CombinedChoice {
        mozc_cost: Some(0),
        mozc_rank: Some(0),
        ..Default::default()
    });
    for pos in 0..n {
        paths[pos].sort_by_key(|c| c.pool_score);
        let mut seen = HashSet::new();
        paths[pos].retain(|c| seen.insert(c.text.clone()));
        paths[pos].truncate(64);
        let prefixes = std::mem::take(&mut paths[pos]);
        for prefix in prefixes {
            for (edge, native_index, cost, is_span) in &edges[pos] {
                let end = edge.end_segment as usize;
                let mut next = prefix.clone();
                let baseline_text: String = segments[pos..end]
                    .iter()
                    .map(|s| s.selected_text.as_str())
                    .collect();
                if edge.text != baseline_text {
                    let baseline_cost: i64 = segments[pos..end]
                        .iter()
                        .map(|s| i64::from(s.candidates[s.selected_index].cost.unwrap_or(0)))
                        .sum();
                    let delta = (i64::from(cost.unwrap_or(0)) - baseline_cost).max(0);
                    next.pool_score += delta
                        + if *is_span { 500 } else { 200 }
                        + if prefix.pool_score > 0 { 1500 } else { 0 };
                }
                next.text.push_str(&edge.text);
                if next.text.chars().count() > 256 {
                    continue;
                }
                next.segment_texts.push(edge.text.clone());
                next.segment_texts.resize(end, String::new());
                next.native_indices.push(*native_index);
                next.native_indices.resize(end, None);
                let rank = if edge.native_ranks.is_empty() {
                    None
                } else {
                    edge.native_ranks
                        .iter()
                        .try_fold(0u32, |a, &r| a.checked_add(r))
                };
                next.mozc_rank = next.mozc_rank.zip(rank).and_then(|(a, b)| a.checked_add(b));
                next.native_ranks.extend_from_slice(&edge.native_ranks);
                next.mozc_cost = next.mozc_cost.zip(*cost).map(|(a, b)| a.saturating_add(b));
                if *is_span {
                    next.span_overrides.push(edge.clone());
                }
                paths[end].push(next);
            }
        }
    }
    let mut choices = Vec::new();
    for entry in full_user_entries {
        if entry.text.chars().count() > 256 {
            continue;
        }
        user_surfaces.insert(entry.text.clone());
        let mut choice = baseline.clone();
        choice.text = entry.text.clone();
        choice.segment_texts = vec![String::new(); n];
        choice.segment_texts[0] = entry.text.clone();
        choice.mozc_cost = None;
        choice.mozc_rank = None;
        choice.native_ranks.clear();
        choice.native_indices = vec![None; n];
        choice.span_overrides = vec![NativeSpanCandidate {
            start_segment: 0,
            end_segment: n as u32,
            reading: segments.iter().map(|s| s.reading.as_str()).collect(),
            text: entry.text.clone(),
            cost: 0,
            native_ranks: Vec::new(),
        }];
        choices.push(choice);
    }
    choices.push(baseline);
    paths[n].sort_by_key(|c| c.pool_score);
    choices.append(&mut paths[n]);
    let mut seen = HashSet::new();
    choices.retain(|c| seen.insert(c.text.clone()));
    choices.truncate(64);
    Ok(choices)
}

/// The same bounded pool used by interactive conversion, without user history.
pub fn native_candidate_pool(conversion: &NativeConversion) -> Result<Vec<CombinedChoice>, String> {
    conversion.validate()?;
    let segments: Vec<SegmentState> = conversion
        .segments
        .iter()
        .enumerate()
        .map(|(i, s)| SegmentState {
            index: i,
            reading: s.reading.clone(),
            selected_index: 0,
            selected_text: s.candidates[0].text.clone(),
            total_candidates: s.total_candidates as usize,
            candidates: s
                .candidates
                .iter()
                .map(|c| SegmentCandidate {
                    text: c.text.clone(),
                    source: "mozc".into(),
                    native_index: Some(c.index),
                    cost: Some(c.cost),
                })
                .collect(),
        })
        .collect();
    let choices = build_lattice_choices(
        &segments,
        &[],
        &conversion.span_candidates,
        &mut HashSet::new(),
    )?;
    Ok(choices)
}

// Spans have no per-segment native index; merge their readings before editing or learning.
fn choice_segment_states(segments: &[SegmentState], choice: &CombinedChoice) -> Vec<SegmentState> {
    let mut result = Vec::new();
    let mut i = 0;
    while i < segments.len() {
        let mut seg = segments[i].clone();
        let text = choice
            .segment_texts
            .get(i)
            .cloned()
            .unwrap_or_else(|| seg.selected_text.clone());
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
                native_index: None,
                cost: Some(span.cost),
            }];
            i = end;
        } else {
            i += 1;
        }
        seg.index = result.len();
        if let Some(pos) = seg.candidates.iter().position(|c| c.text == text) {
            seg.selected_index = pos;
        } else {
            seg.candidates.insert(
                0,
                SegmentCandidate {
                    text: text.clone(),
                    source: "external_ime".into(),
                    native_index: None,
                    cost: None,
                },
            );
            seg.selected_index = 0;
        }
        seg.selected_text = text;
        seg.total_candidates = seg.total_candidates.max(seg.candidates.len());
        result.push(seg);
    }
    result
}

fn context_ends_with_word(context: &str) -> bool {
    let Some(last) = context.chars().last() else {
        return false;
    };
    !matches!(
        last,
        '。' | '、'
            | '．'
            | '，'
            | '.'
            | ','
            | '!'
            | '！'
            | '?'
            | '？'
            | '・'
            | '：'
            | ':'
            | '；'
            | ';'
            | '「'
            | '」'
            | '『'
            | '』'
            | '（'
            | '）'
            | '('
            | ')'
            | '['
            | ']'
            | '【'
            | '】'
            | '〈'
            | '〉'
            | '《'
            | '》'
            | '\n'
            | '\r'
            | '\t'
            | ' '
            | '　'
    )
}

fn context_ends_with_number_prefix(context: &str) -> bool {
    context.chars().last().is_some_and(|c| {
        matches!(
            c,
            '第' | '十' | '百' | '千' | '万' | '億' | '兆' | '０'..='９' | '0'..='9'
        )
    })
}

fn is_leading_particle_reading(reading: &str) -> bool {
    matches!(
        reading,
        "に" | "は"
            | "を"
            | "が"
            | "で"
            | "と"
            | "へ"
            | "の"
            | "も"
            | "や"
            | "か"
            | "ね"
            | "よ"
            | "わ"
            | "にて"
            | "には"
            | "にも"
            | "へと"
            | "への"
            | "での"
            | "との"
            | "では"
            | "とは"
            | "から"
            | "まで"
            | "より"
            | "だけ"
            | "ばかり"
            | "くらい"
            | "ぐらい"
            | "ほど"
            | "など"
            | "こそ"
            | "さえ"
            | "でも"
            | "しか"
            | "について"
            | "によって"
            | "において"
            | "にたいして"
            | "にとって"
            | "にしたがって"
    )
}

fn is_compound_particle_reading(reading: &str) -> bool {
    is_leading_particle_reading(reading)
        || matches!(
            reading,
            "にかんして"
                | "にさいして"
                | "にあたって"
                | "にむけて"
                | "につれて"
                | "にともなって"
                | "にくらべて"
                | "にくわえて"
                | "にかわって"
                | "にはんして"
                | "にさきだって"
                | "をめぐって"
                | "をつうじて"
                | "をとおして"
                | "をはじめ"
                | "をもとに"
                | "として"
                | "としては"
                | "としても"
                | "とともに"
                | "のほど"
                | "などが"
                | "などを"
                | "などに"
                | "などの"
                | "などは"
        )
}

fn starts_with_dependent_kana(reading: &str) -> bool {
    reading.chars().next().is_some_and(|c| {
        matches!(
            c,
            'っ' | 'ん' | 'ー' | 'ゃ' | 'ゅ' | 'ょ' | 'ぁ' | 'ぃ' | 'ぅ' | 'ぇ' | 'ぉ' | 'ゎ'
        )
    })
}

fn segment_is_counter(seg: &SegmentState) -> bool {
    const COUNTER_READINGS: &[&str] = &[
        "かい",
        "にん",
        "こ",
        "さつ",
        "じかん",
        "ばい",
        "ばん",
        "まい",
        "ほん",
        "だい",
        "けん",
        "しゃ",
        "めい",
        "にち",
        "がつ",
        "ねん",
        "しゅうかん",
        "かげつ",
        "ふん",
        "びょう",
        "ど",
        "わり",
        "えん",
        "きろ",
        "めーとる",
        "つ",
        "り",
        "ひき",
        "とう",
        "わ",
        "はい",
        "ちょう",
        "ごう",
        "じ",
        "ぶ",
        "しょう",
        "せつ",
        "こう",
        "たく",
        "しゅるい",
        "きょく",
        "めん",
        "りつ",
        "そく",
    ];
    const PARTICLES: &[&str] = &[
        "を",
        "が",
        "は",
        "も",
        "の",
        "に",
        "へ",
        "で",
        "と",
        "から",
        "まで",
        "より",
        "だけ",
        "ほど",
        "くらい",
        "ぐらい",
        "にする",
        "になる",
        "です",
        "だ",
    ];
    let r = seg.reading.as_str();
    for counter in COUNTER_READINGS {
        if r == *counter {
            return true;
        }
        if let Some(suffix) = r.strip_prefix(counter) {
            if PARTICLES.contains(&suffix) {
                return true;
            }
        }
    }
    false
}

fn promote_segment_candidate_by(
    seg: &mut SegmentState,
    predicate: impl Fn(&SegmentCandidate) -> bool,
) -> bool {
    if let Some(pos) = seg.candidates.iter().position(predicate) {
        if pos > 0 {
            let cand = seg.candidates.remove(pos);
            seg.candidates.insert(0, cand);
        }
        if let Some(first) = seg.candidates.first() {
            seg.selected_index = 0;
            seg.selected_text = first.text.clone();
        }
        true
    } else {
        false
    }
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

fn apply_sentence_and_context_patterns(
    request: &Request,
    segments: &mut [SegmentState],
    engine: &Engine,
) {
    if segments.is_empty() {
        return;
    }

    // 1. Disambiguate leading postpositional particles & compound particles at segment 0.
    let has_word_context = context_ends_with_word(&request.context);
    let first_reading = segments[0].reading.clone();
    let should_promote_leading_particle = if is_leading_particle_reading(&first_reading) {
        if has_word_context {
            !(first_reading == "に" && context_ends_with_number_prefix(&request.context))
        } else if segments.len() >= 2 {
            match first_reading.as_str() {
                "に" => !segment_is_counter(&segments[1]),
                "へ" | "にて" => true,
                _ => false,
            }
        } else {
            false
        }
    } else {
        false
    };
    if should_promote_leading_particle {
        promote_segment_candidate_by(&mut segments[0], |c| c.text == first_reading);
        apply_segment_history(
            engine,
            &first_reading,
            request.private,
            &mut segments[0].candidates,
        );
        if let Some(first) = segments[0].candidates.first() {
            segments[0].selected_index = 0;
            segments[0].selected_text = first.text.clone();
        }
    }

    // 2. Intra-sentence and cross-context collocation disambiguation.
    let mut clues = request.context.clone();
    for seg in segments.iter() {
        clues.push(' ');
        clues.push_str(&seg.reading);
        clues.push(' ');
        clues.push_str(&seg.selected_text);
    }

    for seg in segments.iter_mut() {
        let r = seg.reading.clone();
        let mut changed = false;

        if r.starts_with("かんてん") {
            let is_food = contains_any(
                &clues,
                &[
                    "食べ",
                    "たべ",
                    "作",
                    "つく",
                    "ゼリー",
                    "ぜりー",
                    "羊羹",
                    "ようかん",
                    "あんみつ",
                    "溶か",
                    "とか",
                    "固め",
                    "かため",
                    "冷や",
                    "ひや",
                    "牛乳",
                    "砂糖",
                    "レシピ",
                    "美味し",
                    "おいし",
                ],
            );
            if !is_food {
                changed = promote_segment_candidate_by(seg, |c| c.text.starts_with("観点"));
            }
        } else if r.starts_with("しょうてん") {
            if contains_any(
                &clues,
                &[
                    "あて",
                    "当て",
                    "あう",
                    "合",
                    "あわせ",
                    "しぼ",
                    "絞",
                    "ぼけ",
                    "ボケ",
                    "さだめ",
                    "定め",
                    "むけ",
                    "向け",
                ],
            ) {
                changed = promote_segment_candidate_by(seg, |c| c.text.starts_with("焦点"));
            }
        } else if r.starts_with("してん") {
            if contains_any(
                &clues,
                &[
                    "あて",
                    "当て",
                    "おく",
                    "置",
                    "かえ",
                    "変え",
                    "もつ",
                    "持",
                    "たかい",
                    "高い",
                    "ひろい",
                    "広い",
                    "あらた",
                    "新た",
                    "べつ",
                    "別",
                ],
            ) {
                changed = promote_segment_candidate_by(seg, |c| c.text.starts_with("視点"));
            }
        } else if r.starts_with("きゅうめい") {
            if contains_any(
                &clues,
                &[
                    "げんいん",
                    "原因",
                    "しんそう",
                    "真相",
                    "じったい",
                    "実態",
                    "じじつ",
                    "事実",
                    "なぞ",
                    "謎",
                    "りゆう",
                    "理由",
                ],
            ) {
                changed = promote_segment_candidate_by(seg, |c| c.text.starts_with("究明"));
            }
        } else if r.starts_with("かんき") {
            if contains_any(
                &clues,
                &[
                    "ちゅうい",
                    "注意",
                    "きょうみ",
                    "興味",
                    "かんしん",
                    "関心",
                    "いしき",
                    "意識",
                    "じゅよう",
                    "需要",
                    "せろん",
                    "世論",
                ],
            ) {
                changed = promote_segment_candidate_by(seg, |c| c.text.starts_with("喚起"));
            }
        } else if r.starts_with("ついきゅう") {
            if contains_any(
                &clues,
                &[
                    "せきにん",
                    "責任",
                    "ふせい",
                    "不正",
                    "ぎわく",
                    "疑惑",
                    "つみ",
                    "罪",
                    "もんだい",
                    "問題",
                    "きびしく",
                    "厳しく",
                ],
            ) {
                changed = promote_segment_candidate_by(seg, |c| c.text.starts_with("追及"));
            } else if contains_any(
                &clues,
                &[
                    "しんり",
                    "真理",
                    "ほんしつ",
                    "本質",
                    "がくもん",
                    "学問",
                    "げんり",
                    "原理",
                ],
            ) {
                changed = promote_segment_candidate_by(seg, |c| c.text.starts_with("追究"));
            } else if contains_any(
                &clues,
                &[
                    "りえき",
                    "利益",
                    "こうふく",
                    "幸福",
                    "りそう",
                    "理想",
                    "ゆめ",
                    "夢",
                ],
            ) {
                changed = promote_segment_candidate_by(seg, |c| c.text.starts_with("追求"));
            }
        } else if r.starts_with("いぎ") {
            if contains_any(
                &clues,
                &[
                    "となえ",
                    "唱え",
                    "もうし",
                    "申し",
                    "はさむ",
                    "挟む",
                    "はさん",
                    "挟ん",
                    "みとめ",
                    "認め",
                ],
            ) {
                changed = promote_segment_candidate_by(seg, |c| c.text.starts_with("異議"));
            }
        } else if r.starts_with("きかい") {
            if contains_any(
                &clues,
                &[
                    "こしょう",
                    "故障",
                    "うごく",
                    "動く",
                    "うごか",
                    "動か",
                    "そうさ",
                    "操作",
                    "しゅうり",
                    "修理",
                    "どうにゅう",
                    "導入",
                    "せっち",
                    "設置",
                    "せいぞう",
                    "製造",
                ],
            ) {
                changed = promote_segment_candidate_by(seg, |c| c.text.starts_with("機械"));
            } else if contains_any(
                &clues,
                &[
                    "える",
                    "得る",
                    "のがす",
                    "逃す",
                    "うかが",
                    "窺",
                    "伺",
                    "もうけ",
                    "設け",
                    "めぐまれ",
                    "恵まれ",
                ],
            ) {
                changed = promote_segment_candidate_by(seg, |c| c.text.starts_with("機会"));
            }
        } else if r.starts_with("かいとう") {
            if contains_any(
                &clues,
                &[
                    "もんだい",
                    "問題",
                    "てすと",
                    "テスト",
                    "しけん",
                    "試験",
                    "くいず",
                    "クイズ",
                    "せいかい",
                    "正解",
                    "ようし",
                    "用紙",
                ],
            ) {
                changed = promote_segment_candidate_by(seg, |c| c.text.starts_with("解答"));
            }
        } else if r == "たんを" {
            if contains_any(&clues, &["はっする", "発する", "はっし", "発し"]) {
                changed = promote_segment_candidate_by(seg, |c| c.text == "端を");
            }
        } else if r.starts_with("あげ")
            && contains_any(
                &clues,
                &[
                    "れいを",
                    "例を",
                    "なまえを",
                    "名前を",
                    "こうほを",
                    "候補を",
                    "りゆうを",
                    "理由を",
                    "こんきょを",
                    "根拠を",
                ],
            )
        {
            changed = promote_segment_candidate_by(seg, |c| c.text.starts_with("挙げ"));
        }

        if changed {
            apply_segment_history(engine, &r, request.private, &mut seg.candidates);
            if let Some(first) = seg.candidates.first() {
                seg.selected_index = 0;
                seg.selected_text = first.text.clone();
            }
        }
    }
}

struct ActiveSession {
    revision: u64,
    request: Request,
    is_native: bool,
    base_us: u64,
    start: Instant,
    mozc_revision: String,
    segments: Vec<SegmentState>,
    focused_segment: usize,
    segment_editing: bool,
    committed: bool,
    candidates: Vec<CombinedChoice>,
    user_surfaces: HashSet<String>,
}

pub struct Session {
    pub engine: Engine,
    native: Option<MozcWorker>,
    v2: Option<kaeru_engine::ConversionEngine<kaeru_engine::VocabTrie>>,
    native_budget: Duration,
    request_id: u64,
    active: Option<ActiveSession>,
    pub enable_legacy_rules: bool,
    pub candidate_cost_cutoff: i32,
    pub max_candidates: usize,
    pub style_rules: Vec<crate::config::StyleRule>,
    explicit_user_surfaces: HashSet<String>,
    last_v2_commit_surface: Option<String>,
}

impl Session {
    pub fn new(engine: Engine, native: Option<MozcWorker>, native_budget: Duration) -> Self {
        Self {
            engine,
            native,
            v2: None,
            native_budget,
            request_id: 0,
            active: None,
            enable_legacy_rules: true,
            candidate_cost_cutoff: 0,
            max_candidates: 64,
            style_rules: Vec::new(),
            explicit_user_surfaces: HashSet::new(),
            last_v2_commit_surface: None,
        }
    }
    pub fn is_v2(&self) -> bool {
        self.v2.is_some()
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
        if private {
            self.last_v2_commit_surface = None;
            return;
        }
        if let Some(prev) = prev_surface {
            self.engine.record_history_bigram(prev, reading, surface);
        }
        if let Some(v2) = self.v2.as_mut() {
            v2.personal
                .record_commit_with_prev(prev_surface, reading, surface, false);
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
        v2.check_retroactive_fix(
            before_prev,
            prev_reading,
            prev_committed,
            prev_alternatives,
            right_context,
            2.2,
        )
    }
    /// Records the user-accepted retroactive fix into both v2 PersonalIndex and persistent history.
    pub fn learn_retroactive_fix(&mut self, reading: &str, new_surface: &str) {
        if let Some(v2) = self.v2.as_mut() {
            v2.personal.record_commit(reading, new_surface, false);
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
    /// Fast live-conversion helper for Kaeru v2 while composing (bounded beam width 2, no Stage-2 rescore).
    pub fn live_convert_v2(
        &mut self,
        reading: &str,
        left_context: &str,
        private: bool,
        user_dict: &[crate::config::UserDictEntry],
    ) -> Vec<String> {
        self.live_convert_v2_with_raw_ascii(reading, "", left_context, private, user_dict)
    }
    /// Fast live-conversion helper for Kaeru v2 with raw ASCII keystrokes for bilingual English/acronym recovery.
    pub fn live_convert_v2_with_raw_ascii(
        &mut self,
        reading: &str,
        raw_ascii: &str,
        left_context: &str,
        private: bool,
        user_dict: &[crate::config::UserDictEntry],
    ) -> Vec<String> {
        let Some(v2) = self.v2.as_mut() else {
            return Vec::new();
        };
        let rchars = reading.chars().count();
        if rchars == 0 || rchars > 256 {
            return Vec::new();
        }
        let budget_ms = (350 + (rchars * 10) as u32).min(1600);
        let Ok(res) = v2.convert_live(&kaeru_engine::ConvertRequest {
            reading: reading.to_string(),
            left_context: left_context.to_string(),
            raw_ascii: raw_ascii.to_string(),
            private,
            max_candidates: 6,
            budget_ms,
            allow_typos: true,
        }) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let norm_r = normalize(reading);
        if !private {
            for entry in user_dict {
                if normalize(&entry.reading) == norm_r && seen.insert(entry.surface.clone()) {
                    out.push(entry.surface.clone());
                }
            }
        }
        for cand in res.candidates {
            let mut t = cand.text;
            for rule in &self.style_rules {
                if t.contains(&rule.from) {
                    t = t.replace(&rule.from, &rule.to);
                }
            }
            if !t.is_empty() && seen.insert(t.clone()) {
                out.push(t);
            }
        }
        out
    }
    /// Neural next-word / next-phrase continuation prediction (先の文字予測) for Kaeru v2.
    pub fn predict_v2_continuations(
        &mut self,
        reading: &str,
        left_context: &str,
        converted_prefix: Option<&str>,
        private: bool,
        max_items: usize,
    ) -> Vec<String> {
        let Some(v2) = self.v2.as_mut() else {
            return Vec::new();
        };
        if private || reading.chars().count() < 2 || reading.chars().count() > 64 {
            return Vec::new();
        }
        let owned_prefix: String;
        let prefix_surface = if let Some(s) = converted_prefix.filter(|s| !s.is_empty()) {
            s
        } else {
            let Ok(res) = v2.convert_live(&kaeru_engine::ConvertRequest {
                reading: reading.to_string(),
                left_context: left_context.to_string(),
                raw_ascii: String::new(),
                private,
                max_candidates: 1,
                budget_ms: 140,
                allow_typos: false,
            }) else {
                return Vec::new();
            };
            owned_prefix = res
                .candidates
                .into_iter()
                .next()
                .map(|c| c.text)
                .unwrap_or_default();
            if owned_prefix.is_empty() {
                return Vec::new();
            }
            &owned_prefix
        };
        v2.predict_continuations(left_context, prefix_surface, max_items, 120)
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
        self.v2 = Some(v2);
        self
    }
    pub fn maybe_unload_idle_v2(&mut self, idle_secs: u64) -> bool {
        self.v2
            .as_mut()
            .is_some_and(|v2| v2.maybe_unload_idle_rescorer(idle_secs))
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
            v2.personal.replace_user_entries(&pairs);
            v2.config.conversion_profile = cfg.conversion_profile.clone();
            v2.config.rewriters = cfg.rewriters.clone();
        }
        self.sync_v2_history(cfg.learning_history_enabled, cfg.history_limit);
        self.candidate_cost_cutoff = cfg.candidate_cost_cutoff;
        self.max_candidates = cfg.max_candidates.clamp(4, 64);
        self.style_rules = cfg.effective_style_rules();
    }
    pub fn sync_v2_history(&mut self, enabled: bool, limit: usize) {
        let Some(v2) = self.v2.as_mut() else {
            return;
        };
        if !enabled {
            v2.personal.clear_history();
            return;
        }
        let snap = self.engine.history_entries_snapshot();
        v2.personal.replace_history_entries(&snap, limit);
        let bg_snap = self.engine.history_bigrams_snapshot();
        v2.personal.replace_bigram_entries(&bg_snap);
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
            for hit in v2.personal.zero_query_predictions(left_context, limit) {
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
                || (!read_low.is_empty()
                    && read_low.is_ascii()
                    && read_low.starts_with(&p_low))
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
            for w in v2.predict_english_word(left_context, prefix, limit) {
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
            return v2.convert_uppercase_mixed(raw, left_context, private);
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
    ) -> Vec<String> {
        let trimmed = reading.trim();
        if trimmed.is_empty() || limit == 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let norm_reading = normalize(trimmed);
        // 1. User dictionary prefix matches first
        for entry in user_dict {
            let norm_entry = normalize(&entry.reading);
            if !norm_entry.is_empty()
                && norm_entry.starts_with(&norm_reading)
                && seen.insert(entry.surface.clone())
            {
                out.push(entry.surface.clone());
                if out.len() >= limit {
                    return out;
                }
            }
        }
        // 2a. Kaeru v2 Mozc-free neural + SudachiDict prefix prediction
        if let Some(v2) = self.v2.as_mut() {
            let left_ctx = context.split(" ||| ").next().unwrap_or("");
            if let Ok(pred) = v2.predict(&kaeru_engine::PredictRequest {
                prefix_reading: trimmed.to_string(),
                left_context: left_ctx.to_string(),
                private,
                limit,
                budget_ms: 150,
            }) {
                for cand in pred.candidates {
                    if seen.insert(cand.text.clone()) {
                        out.push(cand.text);
                        if out.len() >= limit {
                            break;
                        }
                    }
                }
            }
            return out;
        }
        // 2b. Native Mozc StartPrediction (< 3ms)
        if let Some(native) = self.native.as_mut() {
            if let Some(next_id) = self.request_id.checked_add(1) {
                self.request_id = next_id;
                let req = Request {
                    reading: trimmed.to_string(),
                    context: context.to_string(),
                    kind: InputKind::Normal,
                    private,
                };
                let mozc_limit = (limit.min(32)) as u32;
                if let Ok(pred) = native.predict(next_id, &req, mozc_limit, self.native_budget) {
                    for cand in pred.candidates {
                        if seen.insert(cand.text.clone()) {
                            out.push(cand.text);
                            if out.len() >= limit {
                                break;
                            }
                        }
                    }
                }
            }
            return out;
        }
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
                        return out;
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
        out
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
    pub fn poll_prediction_rerank(&mut self, revision: u64) -> Option<(Vec<String>, bool)> {
        let snap = self.engine.poll(revision)?;
        let pending = snap.detail == "reranking_pending";
        let texts = snap.candidates.into_iter().map(|c| c.text).collect();
        Some((texts, pending))
    }
    pub fn set_legacy_rules(&mut self, enabled: bool) {
        self.enable_legacy_rules = enabled;
    }
    pub fn status(&self) -> Value {
        json!({
            "engine": if self.v2.is_some() {
                "kaeru_v2"
            } else if self.native.is_some() {
                "mozc"
            } else {
                "sample_dictionary"
            },
            "model": self.engine.model_name,
            "history_enabled": self.engine.history_enabled(),
            "history_entries": self.engine.history_len(),
            "user_dictionary_entries": self.engine.dictionary().user_entry_count(),
            "scope": "single browser scratchpad; no OS input integration",
            "candidate_policy": "up to 64 distinct candidates (8 per page); per-segment selection and boundary resizing supported",
            "native_requests": self.native.as_ref().map(|n| n.requests_sent),
        })
    }
    pub fn cancel(&mut self) {
        self.engine.cancel_current();
        self.active = None;
    }
    fn next_native_conversion(&mut self, request: &Request) -> Result<NativeConversion, String> {
        self.request_id = self
            .request_id
            .checked_add(1)
            .ok_or("request sequence exhausted")?;
        self.native
            .as_mut()
            .unwrap()
            .convert(self.request_id, request, 64, self.native_budget)
            .map_err(|_| "Mozc conversion unavailable; no sample fallback was substituted".into())
    }
    fn convert_single_native_segment(
        &mut self,
        index: usize,
        reading: &str,
        private: bool,
        user_surfaces: &mut HashSet<String>,
    ) -> Result<(SegmentState, String), String> {
        let req = Request {
            reading: reading.to_string(),
            context: String::new(),
            kind: InputKind::Normal,
            private,
        };
        let conv = self.next_native_conversion(&req)?;
        let mozc_rev = conv.mozc_revision.clone();
        if conv.segments.len() == 1 {
            return Ok((
                build_native_segment_state(
                    index,
                    &conv.segments[0],
                    &self.engine,
                    private,
                    user_surfaces,
                ),
                mozc_rev,
            ));
        }
        let mut candidates = Vec::new();
        let mut seen = HashSet::new();
        for entry in self.engine.dictionary().user_entries(reading) {
            if seen.insert(entry.text.clone()) {
                user_surfaces.insert(entry.text.clone());
                candidates.push(SegmentCandidate {
                    text: entry.text,
                    source: "user_dictionary".into(),
                    native_index: Some(0),
                    cost: None,
                });
            }
        }
        for choice in sentence_candidates_with_limit(&conv, 64)? {
            if seen.insert(choice.text.clone()) {
                candidates.push(SegmentCandidate {
                    text: choice.text,
                    source: "mozc".into(),
                    native_index: choice.native_indices.first().copied().flatten(),
                    cost: None,
                });
            }
        }
        let hira = normalize(reading);
        let kata = to_katakana(&hira);
        for lit in [reading.to_string(), hira, kata] {
            if !lit.is_empty() && seen.insert(lit.clone()) {
                candidates.push(SegmentCandidate {
                    text: lit,
                    source: "mozc".into(),
                    native_index: Some(0),
                    cost: None,
                });
            }
        }
        candidates.truncate(64);
        apply_segment_history(&self.engine, reading, private, &mut candidates);
        let selected_text = candidates
            .first()
            .map(|c| c.text.clone())
            .unwrap_or_else(|| reading.to_string());
        let total = candidates.len();
        Ok((
            SegmentState {
                index,
                reading: reading.to_string(),
                selected_index: 0,
                selected_text,
                total_candidates: total,
                candidates,
            },
            mozc_rev,
        ))
    }
    fn maybe_split_merged_leading_particle(
        &mut self,
        request: &Request,
        conversion: &mut NativeConversion,
    ) {
        if !context_ends_with_word(&request.context) || conversion.segments.len() < 2 {
            return;
        }
        let s0_reading = &conversion.segments[0].reading;
        let s0_len = s0_reading.chars().count();
        if s0_len <= 1 || is_compound_particle_reading(s0_reading) {
            return;
        }
        let Some(first_char) = request.reading.chars().next() else {
            return;
        };
        if !matches!(
            first_char,
            'が' | 'に' | 'は' | 'を' | 'で' | 'と' | 'へ' | 'の' | 'も'
        ) {
            return;
        }
        let rest = &request.reading[first_char.len_utf8()..];
        if rest.chars().count() < 2 || starts_with_dependent_kana(rest) {
            return;
        }
        let rest_req = Request {
            reading: rest.to_string(),
            context: String::new(),
            kind: InputKind::Normal,
            private: request.private,
        };
        let Ok(rest_conv) = self.next_native_conversion(&rest_req) else {
            return;
        };
        let Some(r0) = rest_conv.segments.first() else {
            return;
        };
        if r0.reading.chars().count() < s0_len {
            return;
        }
        let p_req = Request {
            reading: first_char.to_string(),
            context: String::new(),
            kind: InputKind::Normal,
            private: request.private,
        };
        let Ok(p_conv) = self.next_native_conversion(&p_req) else {
            return;
        };
        if p_conv.segments.len() == 1 {
            let mut merged = Vec::with_capacity(1 + rest_conv.segments.len());
            let mut first_seg = p_conv.segments[0].clone();
            first_seg.index = 0;
            merged.push(first_seg);
            for (idx, mut seg) in rest_conv.segments.into_iter().enumerate() {
                seg.index = (idx + 1) as u32;
                merged.push(seg);
            }
            conversion.segments = merged;
            conversion.span_candidates.clear();
        }
    }
    pub fn submit(&mut self, request: Request) -> Result<Value, String> {
        self.submit_inner_options(request, "", &[], false, true)
    }
    pub fn submit_unified(
        &mut self,
        request: Request,
        user_dict: &[crate::config::UserDictEntry],
        include_prefix: bool,
        start_ai: bool,
    ) -> Result<Value, String> {
        self.submit_inner_options(request, "", user_dict, include_prefix, start_ai)
    }
    pub fn submit_unified_with_raw_ascii(
        &mut self,
        request: Request,
        raw_ascii: &str,
        user_dict: &[crate::config::UserDictEntry],
        include_prefix: bool,
        start_ai: bool,
    ) -> Result<Value, String> {
        self.submit_inner_options(request, raw_ascii, user_dict, include_prefix, start_ai)
    }
    fn submit_inner_options(
        &mut self,
        request: Request,
        raw_ascii: &str,
        user_dict: &[crate::config::UserDictEntry],
        include_prefix: bool,
        start_ai: bool,
    ) -> Result<Value, String> {
        self.cancel();
        validate_request(&request).map_err(str::to_owned)?;
        // Gate before Mozc receives anything, including for empty compositions.
        if request.kind != InputKind::Normal || request.reading.is_empty() {
            let snapshot = if self.native.is_some() {
                self.engine.submit_external(request, Vec::new())?
            } else {
                self.engine.submit(request)?
            };
            return Ok(json!(snapshot));
        }
        let start = Instant::now();
        // Fast path: 100% Mozc-free Kaeru v2 Neural Reading-Cursor Engine
        if let Some(v2) = self.v2.as_mut() {
            let is_live_prediction = include_prefix && !start_ai;
            let reading_chars = request.reading.chars().count();
            let v2_budget_ms = (800 + (reading_chars * 14) as u32).min(2800);
            let v2_cands: Vec<kaeru_engine::CandidateItem> = if is_live_prediction {
                // Ultra-fast (<1ms) live prefix prediction while typing (no blocking beam search on every keystroke)
                v2.predict(&kaeru_engine::PredictRequest {
                    prefix_reading: request.reading.clone(),
                    left_context: String::new(), // skip slow LM per-keystroke; instant trie+history+phrases!
                    private: request.private,
                    limit: self.max_candidates.clamp(8, 16),
                    budget_ms: 40,
                })?
                .candidates
            } else {
                // For short/single-word Space conversion (<= 6 chars), always offer rich Kanji
                // variety (48..=64 candidates across pages) so single-kanji & homophone lists
                // never feel truncated!
                let conv_max_cands = if reading_chars <= 6 {
                    self.max_candidates.max(48).clamp(48, 64)
                } else {
                    self.max_candidates.clamp(12, 48)
                };
                v2.convert(&kaeru_engine::ConvertRequest {
                    reading: request.reading.clone(),
                    left_context: request.context.clone(),
                    raw_ascii: raw_ascii.to_string(),
                    private: request.private,
                    max_candidates: conv_max_cands,
                    budget_ms: v2_budget_ms,
                    allow_typos: true,
                })?
                .candidates
            };
            let base_us = start.elapsed().as_micros() as u64;
            let apply_style = |raw: &str, rules: &[crate::config::StyleRule]| -> String {
                let mut text = raw.to_string();
                for rule in rules {
                    if text.contains(&rule.from) {
                        text = text.replace(&rule.from, &rule.to);
                    }
                }
                text
            };
            let mut texts: Vec<String> = Vec::with_capacity(v2_cands.len() + 2);
            let mut seg_cands: Vec<SegmentCandidate> = Vec::with_capacity(v2_cands.len() + 2);
            let mut seen = HashSet::new();
            let mut user_surfaces = HashSet::new();
            for cand in v2_cands {
                let text = apply_style(&cand.text, &self.style_rules);
                if !text.is_empty() && text.chars().count() <= 256 && seen.insert(text.clone()) {
                    if cand.source == "user_dictionary" {
                        user_surfaces.insert(text.clone());
                    }
                    texts.push(text.clone());
                    seg_cands.push(SegmentCandidate {
                        text,
                        source: cand.source,
                        native_index: None,
                        cost: None,
                    });
                }
            }
            if include_prefix && !user_dict.is_empty() {
                let norm_r = normalize(&request.reading);
                let mut insert_at = 0usize;
                for entry in user_dict {
                    let norm_e = normalize(&entry.reading);
                    if !norm_e.is_empty()
                        && norm_e.starts_with(&norm_r)
                        && seen.insert(entry.surface.clone())
                    {
                        user_surfaces.insert(entry.surface.clone());
                        texts.insert(insert_at, entry.surface.clone());
                        seg_cands.insert(
                            insert_at,
                            SegmentCandidate {
                                text: entry.surface.clone(),
                                source: "user_dictionary".into(),
                                native_index: None,
                                cost: None,
                            },
                        );
                        insert_at += 1;
                    }
                }
            }
            let norm_hira = normalize(&request.reading);
            for lit in [norm_hira.clone(), to_katakana(&norm_hira)] {
                if !lit.is_empty()
                    && lit.chars().count() <= 256
                    && seen.insert(lit.clone())
                    && texts.len() < 64
                {
                    texts.push(lit.clone());
                    seg_cands.push(SegmentCandidate {
                        text: lit,
                        source: "literal".into(),
                        native_index: None,
                        cost: None,
                    });
                }
            }
            let selected_text = texts
                .first()
                .cloned()
                .unwrap_or_else(|| request.reading.clone());

            // Pure-Rust Bunsetsu Segmentation for multi-clause Space conversion!
            let segments: Vec<SegmentState> = if !is_live_prediction {
                let segmented =
                    v2.segment_and_candidates(&request.reading, &selected_text, request.private, 48);
                if segmented.len() > 1 {
                    segmented
                        .into_iter()
                        .enumerate()
                        .map(|(idx, (seg_r, seg_s, items))| {
                            let mut sc_list = Vec::with_capacity(items.len());
                            let mut sc_seen = HashSet::new();
                            let styled_sel = apply_style(&seg_s, &self.style_rules);
                            if sc_seen.insert(styled_sel.clone()) {
                                sc_list.push(SegmentCandidate {
                                    text: styled_sel.clone(),
                                    source: "cursor_beam".into(),
                                    native_index: None,
                                    cost: None,
                                });
                            }
                            for item in items {
                                let t = apply_style(&item.text, &self.style_rules);
                                if !t.is_empty() && sc_seen.insert(t.clone()) {
                                    sc_list.push(SegmentCandidate {
                                        text: t,
                                        source: item.source,
                                        native_index: None,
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
            } else {
                vec![SegmentState {
                    index: 0,
                    reading: request.reading.clone(),
                    selected_index: 0,
                    selected_text: selected_text.clone(),
                    total_candidates: seg_cands.len(),
                    candidates: seg_cands.clone(),
                }]
            };

            let meta: Vec<CandidateMetadata> = texts
                .iter()
                .enumerate()
                .map(|(idx, _)| CandidateMetadata {
                    candidate_id: idx as u32,
                    original_reading: request.reading.clone(),
                    candidate_reading: request.reading.clone(),
                    edit_kind: EditKind::Exact,
                    mozc_rank: None,
                    mozc_cost: None,
                })
                .collect();
            let mut snapshot =
                self.engine
                    .submit_external_with_metadata(request.clone(), texts, meta)?;
            for (cand, sc) in snapshot.candidates.iter_mut().zip(seg_cands.iter()) {
                if cand.text == sc.text && !sc.source.is_empty() {
                    cand.source = sc.source.clone();
                }
            }
            let n_segs = segments.len();
            let seg0_texts: Vec<String> = segments.iter().map(|s| s.selected_text.clone()).collect();
            let seg0_concat: String = seg0_texts.iter().map(|s| s.as_str()).collect();
            let candidates: Vec<CombinedChoice> = snapshot
                .candidates
                .iter()
                .map(|c| {
                    if n_segs == 1 {
                        CombinedChoice {
                            text: c.text.clone(),
                            native_indices: vec![None],
                            segment_texts: vec![c.text.clone()],
                            ..Default::default()
                        }
                    } else if c.text == seg0_concat {
                        CombinedChoice {
                            text: c.text.clone(),
                            native_indices: vec![None; n_segs],
                            segment_texts: seg0_texts.clone(),
                            ..Default::default()
                        }
                    } else {
                        let mut st = vec![String::new(); n_segs];
                        st[0] = c.text.clone();
                        CombinedChoice {
                            text: c.text.clone(),
                            native_indices: vec![None; n_segs],
                            segment_texts: st,
                            span_overrides: vec![NativeSpanCandidate {
                                start_segment: 0,
                                end_segment: n_segs as u32,
                                reading: request.reading.clone(),
                                text: c.text.clone(),
                                cost: 0,
                                native_ranks: Vec::new(),
                            }],
                            ..Default::default()
                        }
                    }
                })
                .collect();
            self.active = Some(ActiveSession {
                revision: snapshot.revision,
                request,
                is_native: false,
                base_us,
                start,
                mozc_revision: String::new(),
                segments,
                focused_segment: 0,
                segment_editing: false,
                committed: false,
                candidates,
                user_surfaces,
            });
            return Ok(self.project(snapshot));
        }

        let typo_variants = expand_reading_variants(&request.reading, self.enable_legacy_rules);
        let enable_legacy_rules = self.enable_legacy_rules;
        if self.native.is_none() {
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
                    build_combined_choices(&segs, 0, true, &full_u, &[], user_surfaces)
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
                            native_indices: vec![None; segs.len().max(1)],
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
                                            native_index: None,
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
                                    adjusted.native_indices = vec![None; corr_segments.len()];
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
                            native_indices: vec![None; segments.len().max(1)],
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
                            native_index: None,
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
                                native_index: None,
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
                        native_indices: vec![None; segments.len()],
                        segment_texts: seg_texts,
                        ..Default::default()
                    }
                })
                .collect();
            self.active = Some(ActiveSession {
                revision: snapshot.revision,
                request,
                is_native: false,
                base_us: snapshot.base_us,
                start,
                mozc_revision: String::new(),
                segments,
                focused_segment: 0,
                segment_editing: false,
                committed: false,
                candidates,
                user_surfaces,
            });
            return Ok(self.project(snapshot));
        }

        let mut conversion = self.next_native_conversion(&request)?;
        if self.enable_legacy_rules {
            self.maybe_split_merged_leading_particle(&request, &mut conversion);
        }
        let base_us = start.elapsed().as_micros() as u64;
        let mut user_surfaces = HashSet::new();
        let mut segments: Vec<SegmentState> = conversion
            .segments
            .iter()
            .enumerate()
            .map(|(i, s)| {
                build_native_segment_state(i, s, &self.engine, request.private, &mut user_surfaces)
            })
            .collect();
        if self.enable_legacy_rules {
            apply_sentence_and_context_patterns(&request, &mut segments, &self.engine);
        }
        let full_user = self.engine.dictionary().user_entries(&request.reading);
        let mut choices = build_combined_choices(
            &segments,
            0,
            true,
            &full_user,
            &conversion.span_candidates,
            &mut user_surfaces,
        )?;
        let orig_surface_set: HashSet<String> = choices.iter().map(|c| c.text.clone()).collect();
        let mut active_typo: Option<(String, EditKind)> = None;

        if let Some((corr_reading, edit_kind)) = typo_variants.first().cloned() {
            let corr_req = Request {
                reading: corr_reading.clone(),
                context: request.context.clone(),
                kind: request.kind.clone(),
                private: request.private,
            };
            if let Ok(mut corr_conv) = self.next_native_conversion(&corr_req) {
                if self.enable_legacy_rules {
                    self.maybe_split_merged_leading_particle(&corr_req, &mut corr_conv);
                }
                let mut corr_segments: Vec<SegmentState> = corr_conv
                    .segments
                    .iter()
                    .enumerate()
                    .map(|(i, s)| {
                        build_native_segment_state(
                            i,
                            s,
                            &self.engine,
                            request.private,
                            &mut user_surfaces,
                        )
                    })
                    .collect();
                if self.enable_legacy_rules {
                    apply_sentence_and_context_patterns(
                        &corr_req,
                        &mut corr_segments,
                        &self.engine,
                    );
                }
                let corr_user = self.engine.dictionary().user_entries(&corr_reading);
                let preserve_exact_top1 = edit_kind == EditKind::Dakuten
                    && segments.len() == 1
                    && segments[0].candidates.first().is_some_and(|c| {
                        c.source != "literal" && normalize(&c.text) != normalize(&request.reading)
                    });
                if let Ok(mut corr_choices) = build_combined_choices(
                    &corr_segments,
                    0,
                    true,
                    &corr_user,
                    &corr_conv.span_candidates,
                    &mut user_surfaces,
                ) {
                    // Keep original-reading candidates in their original order and provenance.
                    corr_choices.retain(|c| !orig_surface_set.contains(&c.text));
                    for choice in &mut corr_choices {
                        choice.segment_texts = vec![String::new(); segments.len()];
                        choice.segment_texts[0] = choice.text.clone();
                        choice.native_indices = vec![None; segments.len()];
                        choice.span_overrides = vec![NativeSpanCandidate {
                            start_segment: 0,
                            end_segment: segments.len() as u32,
                            reading: segments.iter().map(|s| s.reading.as_str()).collect(),
                            text: choice.text.clone(),
                            cost: choice.mozc_cost.unwrap_or(0),
                            native_ranks: Vec::new(),
                        }];
                    }
                    active_typo = Some((corr_reading, edit_kind));
                    if preserve_exact_top1 {
                        for (insert_pos, corr) in corr_choices.into_iter().take(2).enumerate() {
                            if !choices.iter().any(|c| c.text == corr.text) {
                                choices.truncate(63);
                                let idx = (insert_pos + 1).min(choices.len());
                                choices.insert(idx, corr.clone());
                                if segments.len() == 1 {
                                    segments[0].candidates.truncate(63);
                                    let seg_idx =
                                        (insert_pos + 1).min(segments[0].candidates.len());
                                    let corr_cost = corr_segments
                                        .first()
                                        .and_then(|s| {
                                            s.candidates.iter().find(|c| c.text == corr.text)
                                        })
                                        .and_then(|c| c.cost);
                                    segments[0].candidates.insert(
                                        seg_idx,
                                        SegmentCandidate {
                                            text: corr.text,
                                            source: "typo_correction".into(),
                                            native_index: None,
                                            cost: corr_cost,
                                        },
                                    );
                                    segments[0].total_candidates = segments[0].candidates.len();
                                }
                            }
                        }
                    } else {
                        corr_choices.truncate(4);
                        for orig in choices {
                            if !corr_choices.iter().any(|c| c.text == orig.text)
                                && corr_choices.len() < 64
                            {
                                corr_choices.push(orig);
                            }
                        }
                        choices = corr_choices;
                    }
                }
            }
        }

        let mut demoted_choices: Vec<CombinedChoice> = Vec::new();
        if self.candidate_cost_cutoff > 0 && choices.len() > 2 {
            if let Some(base_cost) = choices.first().and_then(|c| c.mozc_cost) {
                let hira = normalize(&request.reading);
                let kata = to_katakana(&hira);
                let cutoff = self.candidate_cost_cutoff;
                let mut filtered = Vec::with_capacity(choices.len());
                for (idx, choice) in choices.into_iter().enumerate() {
                    let keep = idx == 0
                        || user_surfaces.contains(&choice.text)
                        || choice.text == hira
                        || choice.text == kata
                        || choice
                            .mozc_cost
                            .is_none_or(|c| c.saturating_sub(base_cost) <= cutoff);
                    if keep {
                        filtered.push(choice);
                    } else {
                        demoted_choices.push(choice);
                    }
                }
                choices = filtered;
            }
        }
        if include_prefix {
            let norm_reading = normalize(&request.reading);
            let mut existing: HashSet<String> = choices
                .iter()
                .chain(demoted_choices.iter())
                .map(|c| c.text.clone())
                .collect();
            let mut prefix_items: Vec<(String, Option<i32>)> = Vec::new();
            for entry in user_dict {
                let norm_entry = normalize(&entry.reading);
                if !norm_entry.is_empty()
                    && norm_entry.starts_with(&norm_reading)
                    && existing.insert(entry.surface.clone())
                {
                    prefix_items.push((entry.surface.clone(), Some(0)));
                }
            }
            if let Some(native) = self.native.as_mut() {
                if let Some(next_id) = self.request_id.checked_add(1) {
                    self.request_id = next_id;
                    if let Ok(pred) = native.predict(next_id, &request, 12, self.native_budget) {
                        for cand in pred.candidates {
                            if normalize(&cand.key) != norm_reading
                                && existing.insert(cand.text.clone())
                            {
                                prefix_items.push((cand.text, Some(cand.cost)));
                            }
                        }
                    }
                }
            }
            let make_prefix_choice = |text: String, rank: Option<u32>| CombinedChoice {
                text: text.clone(),
                native_indices: vec![None; segments.len().max(1)],
                segment_texts: {
                    let mut st = vec![String::new(); segments.len().max(1)];
                    st[0] = text;
                    st
                },
                mozc_rank: rank,
                mozc_cost: None,
                ..Default::default()
            };
            let base_cost = choices
                .first()
                .and_then(|c| c.mozc_cost)
                .unwrap_or(i32::MAX);
            let best_pred_cost = prefix_items
                .first()
                .and_then(|(_, cost)| *cost)
                .unwrap_or(i32::MAX);
            let base_has_suffix = conversion
                .segments
                .first()
                .and_then(|s| s.candidates.first())
                .is_some_and(|c| {
                    !c.content_reading.is_empty() && c.content_reading != request.reading
                });
            let prepend_prefix = !prefix_items.is_empty()
                && request.reading.chars().count() <= 4
                && (segments.len() > 1
                    || base_has_suffix
                    || (base_cost > 8000 && best_pred_cost.saturating_add(1500) < base_cost));
            if prepend_prefix {
                let mut merged = Vec::with_capacity(choices.len() + 4);
                for (i, (text, _)) in prefix_items.into_iter().take(4).enumerate() {
                    merged.push(make_prefix_choice(text, Some(i as u32)));
                }
                merged.extend(choices);
                choices = merged;
            } else {
                for (text, _) in prefix_items.into_iter().take(3) {
                    choices.push(make_prefix_choice(text, None));
                }
            }
        }
        if !self.style_rules.is_empty() && !choices.is_empty() {
            // Proofreading / style rule boost: if the top candidate contains a discouraged
            // surface (`rule.from`), ensure the preferred surface (`rule.to`) is promoted to #1.
            let top_text = choices[0].text.clone();
            let mut rewritten = top_text.clone();
            for rule in &self.style_rules {
                if rewritten.contains(&rule.from) {
                    rewritten = rewritten.replace(&rule.from, &rule.to);
                }
            }
            if rewritten != top_text {
                if let Some(pos) = choices.iter().position(|c| c.text == rewritten) {
                    let preferred = choices.remove(pos);
                    choices.insert(0, preferred);
                } else if let Some(pos) = demoted_choices.iter().position(|c| c.text == rewritten) {
                    let preferred = demoted_choices.remove(pos);
                    choices.insert(0, preferred);
                } else {
                    let mut preferred = choices[0].clone();
                    preferred.text = rewritten.clone();
                    preferred.mozc_rank = Some(0);
                    preferred.segment_texts = vec![rewritten.clone()];
                    preferred.native_indices = vec![None; segments.len().max(1)];
                    choices.insert(0, preferred);
                }
                user_surfaces.insert(choices[0].text.clone());
            }
        }
        let natural_count = choices.len();
        choices.extend(demoted_choices);
        if choices.len() > 64 {
            choices.truncate(64);
        }
        let ai_limit = if self.max_candidates > 0 {
            natural_count.min(self.max_candidates).max(1)
        } else {
            natural_count.max(1)
        };

        let metadata: Vec<CandidateMetadata> = choices
            .iter()
            .enumerate()
            .map(|(idx, choice)| {
                let is_orig = orig_surface_set.contains(&choice.text);
                let (cand_reading, edit_kind) = match (&active_typo, is_orig) {
                    (Some((cr, ek)), false) => (cr.clone(), *ek),
                    _ => (request.reading.clone(), EditKind::Exact),
                };
                let mozc_cost = choice.mozc_cost.or_else(|| {
                    if choice.segment_texts.len() == segments.len() {
                        let mut total_cost = 0i32;
                        let mut found_all = true;
                        for (seg_i, seg_text) in choice.segment_texts.iter().enumerate() {
                            if let Some(c) = segments[seg_i]
                                .candidates
                                .iter()
                                .find(|cand| &cand.text == seg_text)
                                .and_then(|cand| cand.cost)
                            {
                                total_cost = total_cost.saturating_add(c);
                            } else {
                                found_all = false;
                                break;
                            }
                        }
                        found_all.then_some(total_cost)
                    } else {
                        None
                    }
                });
                CandidateMetadata {
                    candidate_id: idx as u32,
                    original_reading: request.reading.clone(),
                    candidate_reading: cand_reading,
                    edit_kind,
                    mozc_rank: choice.mozc_rank,
                    mozc_cost,
                }
            })
            .collect();

        let seg_choices: Vec<SegmentChoice> = segments
            .iter()
            .map(|s| SegmentChoice {
                reading: s.reading.clone(),
                options: s
                    .candidates
                    .iter()
                    .take(16)
                    .map(|c| SegmentOption {
                        text: c.text.clone(),
                        cost: c.cost,
                    })
                    .collect(),
            })
            .collect();

        let prev_ai = self.engine.ai_enabled_flag();
        if !start_ai {
            self.engine.set_ai_enabled(false);
        }
        self.engine.set_ai_candidate_limit(Some(ai_limit));
        let cand_objs: Vec<Candidate> = choices
            .iter()
            .map(|c| Candidate {
                text: c.text.clone(),
                source: if user_surfaces.contains(&c.text) {
                    "user_dictionary".into()
                } else {
                    "external_ime".into()
                },
            })
            .collect();
        let snapshot_res = self.engine.submit_external_candidates_with_segments(
            request.clone(),
            cand_objs,
            metadata,
            seg_choices,
        );
        if !start_ai {
            self.engine.set_ai_enabled(prev_ai);
        }
        let snapshot = snapshot_res?;
        self.active = Some(ActiveSession {
            revision: snapshot.revision,
            request,
            is_native: true,
            base_us,
            start,
            mozc_revision: conversion.mozc_revision,
            segments,
            focused_segment: 0,
            segment_editing: false,
            committed: false,
            candidates: choices,
            user_surfaces,
        });
        Ok(self.project(snapshot))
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
        let choices = build_combined_choices(
            &active.segments,
            segment,
            false,
            &[],
            &[],
            &mut user_surfaces,
        )?;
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
        let (is_native, private, old_segments) = {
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
                active.is_native,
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

        if is_native {
            let (first_seg, _) = self.convert_single_native_segment(
                segment,
                &first_reading,
                private,
                &mut user_surfaces,
            )?;
            new_segments.push(first_seg);
            if !rest_reading.is_empty() {
                let rest_req = Request {
                    reading: rest_reading,
                    context: String::new(),
                    kind: InputKind::Normal,
                    private,
                };
                let rest_conv = self.next_native_conversion(&rest_req)?;
                for s in &rest_conv.segments {
                    let idx = new_segments.len();
                    new_segments.push(build_native_segment_state(
                        idx,
                        s,
                        &self.engine,
                        private,
                        &mut user_surfaces,
                    ));
                }
            }
        } else if let Some(v2) = self.v2.as_mut() {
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
                        native_index: None,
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
                        native_index: None,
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
                let rest_top = rest_res
                    .candidates
                    .first()
                    .map(|c| c.text.clone())
                    .unwrap_or_else(|| rest_reading.clone());
                let segmented =
                    v2.segment_and_candidates(&rest_reading, &rest_top, private, 16);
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
                                native_index: None,
                                cost: None,
                            });
                        }
                    }
                    let sel = rc_list
                        .first()
                        .map(|c| c.text.clone())
                        .unwrap_or(seg_s);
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
            build_combined_choices(&new_segments, segment, false, &[], &[], &mut user_surfaces)?;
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
        if !self.explicit_user_surfaces.is_empty() && snapshot.candidates.len() > 2 {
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
                        native_indices: vec![None; n],
                        span_overrides: vec![NativeSpanCandidate {
                            start_segment: 0,
                            end_segment: n as u32,
                            reading: active.segments.iter().map(|s| s.reading.as_str()).collect(),
                            text: candidate.text.clone(),
                            cost: 0,
                            native_ranks: Vec::new(),
                        }],
                        ..Default::default()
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
            if active.is_native {
                result["base_us"] = json!(active.base_us);
                result["total_us"] = json!(active.start.elapsed().as_micros() as u64);
                let origins: Vec<SentenceCandidate> = active
                    .candidates
                    .iter()
                    .map(|c| SentenceCandidate {
                        text: c.text.clone(),
                        native_indices: c.native_indices.clone(),
                    })
                    .collect();
                result["native"] = json!({
                    "mozc_revision": active.mozc_revision,
                    "segment_readings": active.segments.iter().map(|s| s.reading.clone()).collect::<Vec<_>>(),
                    "candidate_origins": origins,
                    "selection_policy": if active.segment_editing {
                        "per_segment_interactive"
                    } else {
                        "multi_boundary_beam64"
                    },
                });
                if let Some(candidates) = result["candidates"].as_array_mut() {
                    for candidate in candidates {
                        let is_user = candidate["text"]
                            .as_str()
                            .is_some_and(|t| active.user_surfaces.contains(t));
                        if candidate["source"] != "zenz_verified_draft" {
                            candidate["source"] =
                                json!(if is_user { "user_dictionary" } else { "mozc" });
                        }
                    }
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
        let committed_text = self.engine.commit_text(revision, text)?;
        if let Some(active) = self.active.as_mut().filter(|a| a.revision == revision) {
            if !active.committed {
                active.committed = true;
                let prev_surface = self.last_v2_commit_surface.clone();
                let reading = active.request.reading.clone();
                let is_normal_public =
                    !active.request.private && active.request.kind == InputKind::Normal;
                if is_normal_public {
                    if let Some(prev) = prev_surface.as_deref() {
                        self.engine
                            .record_history_bigram(prev, &reading, &committed_text);
                    }
                    if let Some(v2) = self.v2.as_mut() {
                        v2.personal.record_commit_with_prev(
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
                                    v2.personal.record_segment_chain(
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
            if v2.personal.remove_history_entry(reading, surface) {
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
                    if let Some(first_r) = v2.kanji.multi_readings(&sub).into_iter().next() {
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
                } else if let Some(first_r) = v2.kanji.single_readings(ch).into_iter().next() {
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_rank_is_stable_when_menu_position_changes() {
        let mut conv = NativeConversion::from_bytes(include_bytes!(
            "../tests/fixtures/native_snapshot_synthetic.json"
        ))
        .unwrap();
        let pool = native_candidate_pool(&conv).unwrap();
        assert_eq!(
            pool.iter().find(|c| c.text == "箸").unwrap().mozc_rank,
            Some(1)
        );
        conv.segments[0].candidates.reverse();
        let pool = native_candidate_pool(&conv).unwrap();
        assert_eq!(
            pool.iter().find(|c| c.text == "箸").unwrap().mozc_rank,
            Some(1)
        );
    }

    #[test]
    fn typo_overlap_does_not_replace_the_exact_reading_baseline() {
        struct KeepBaseline;
        impl crate::model::Reranker for KeepBaseline {
            fn name(&self) -> &'static str {
                "onnx_cross_encoder_plan_v2"
            }
            fn rank(
                &mut self,
                _: &Request,
                c: &[Candidate],
                _: Duration,
            ) -> Result<Vec<usize>, String> {
                Ok((0..c.len()).collect())
            }
            fn rank_with_metadata(
                &mut self,
                _: &Request,
                c: &[Candidate],
                m: &[CandidateMetadata],
                _: Duration,
                _: &crate::model::CancellationToken,
            ) -> Result<Vec<usize>, String> {
                let base = m
                    .iter()
                    .position(|x| x.edit_kind == EditKind::Exact)
                    .unwrap();
                Ok(std::iter::once(base)
                    .chain((0..c.len()).filter(|&i| i != base))
                    .collect())
            }
        }
        let mut dictionary = crate::dictionary::Dictionary::demo();
        dictionary.add("かいき", "原", "sample_dictionary");
        dictionary.add("かいき", "会議", "sample_dictionary");
        dictionary.add("あ", "甲", "sample_dictionary");
        let mut session = Session::new(
            Engine::new(
                dictionary,
                Some(Box::new(KeepBaseline)),
                Duration::from_secs(2),
            ),
            None,
            Duration::from_secs(2),
        );
        session.set_legacy_rules(false);
        let initial = session
            .submit(Request {
                reading: "かいきにあ".into(),
                context: String::new(),
                kind: InputKind::Normal,
                private: false,
            })
            .unwrap();
        let revision = initial["revision"].as_u64().unwrap();
        let started = Instant::now();
        loop {
            let snapshot = session.poll(revision).unwrap();
            if snapshot["phase"] == "reranked" {
                assert_eq!(snapshot["candidates"][0]["text"], "原に甲");
                break;
            }
            assert!(started.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn generated_surface_keeps_full_pool_projection_aligned() {
        let engine = Engine::new(
            crate::dictionary::Dictionary::demo(),
            None,
            Duration::from_secs(2),
        );
        let mut session = Session::new(engine, None, Duration::from_secs(2));
        let initial = session
            .submit(Request {
                reading: "はし".into(),
                context: String::new(),
                kind: InputKind::Normal,
                private: false,
            })
            .unwrap();
        let revision = initial["revision"].as_u64().unwrap();
        let active = session.active.as_mut().unwrap();
        let template = active.candidates[0].clone();
        active.candidates = (0..64)
            .map(|i| {
                let mut choice = template.clone();
                choice.text = format!("候補{i}");
                choice.segment_texts[0] = choice.text.clone();
                choice
            })
            .collect();
        let mut candidates = vec![Candidate {
            text: "検証済み候補".into(),
            source: "zenz_verified_draft".into(),
        }];
        candidates.extend(active.candidates.iter().take(63).map(|c| Candidate {
            text: c.text.clone(),
            source: "mozc".into(),
        }));
        let mut snapshot = session.engine.poll(revision).unwrap();
        snapshot.candidates = candidates;
        snapshot.phase = "reranked".into();
        let projected = session.project(snapshot);
        for field in [
            "candidates",
            "candidate_segments",
            "candidate_segment_texts",
            "candidate_span_overrides",
        ] {
            assert_eq!(projected[field].as_array().unwrap().len(), 64, "{field}");
        }
        assert_eq!(
            projected["candidate_segments"][0][0]["selected_text"],
            "検証済み候補"
        );
    }

    #[test]
    fn generated_surface_is_projected_and_committed_as_a_whole_reading() {
        struct VerifiedFixture;
        impl crate::model::Reranker for VerifiedFixture {
            fn name(&self) -> &'static str {
                "resident_zenz_onnx_hybrid"
            }
            fn rank(
                &mut self,
                _: &Request,
                c: &[Candidate],
                _: Duration,
            ) -> Result<Vec<usize>, String> {
                Ok((0..c.len()).collect())
            }
            fn rerank_with_metadata(
                &mut self,
                _: &Request,
                c: &[Candidate],
                _: &[CandidateMetadata],
                _: Duration,
                _: &crate::model::CancellationToken,
            ) -> Result<Vec<Candidate>, String> {
                let mut result = vec![Candidate {
                    text: "検証済み候補".into(),
                    source: "zenz_verified_draft".into(),
                }];
                result.extend_from_slice(c);
                Ok(result)
            }
        }
        let engine = Engine::new(
            crate::dictionary::Dictionary::demo(),
            Some(Box::new(VerifiedFixture)),
            Duration::from_secs(2),
        );
        let mut session = Session::new(engine, None, Duration::from_secs(2));
        let first = session
            .submit(Request {
                reading: "きょうははれ".into(),
                context: String::new(),
                kind: InputKind::Normal,
                private: false,
            })
            .unwrap();
        let rev = first["revision"].as_u64().unwrap();
        let started = Instant::now();
        loop {
            let snapshot = session.poll(rev).unwrap();
            if snapshot["phase"] == "reranked" {
                assert_eq!(
                    snapshot["candidate_segments"][0][0]["reading"],
                    "きょうははれ"
                );
                assert_eq!(
                    snapshot["candidate_segments"][0][0]["selected_text"],
                    "検証済み候補"
                );
                break;
            }
            assert!(started.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            session.commit(rev, "検証済み候補").unwrap()["text"],
            "検証済み候補"
        );
    }

    #[test]
    fn lattice_spans_compose_without_overlapping_and_survive_editing() {
        let mut conv = NativeConversion::from_bytes(include_bytes!(
            "../tests/fixtures/native_snapshot_synthetic.json"
        ))
        .unwrap();
        for index in 1..3 {
            let mut seg = conv.segments[0].clone();
            seg.index = index;
            conv.segments.push(seg);
        }
        conv.reading = "はしはしはし".into();
        conv.span_candidates = vec![
            NativeSpanCandidate {
                start_segment: 0,
                end_segment: 2,
                reading: "はしはし".into(),
                text: "架橋".into(),
                cost: 5000,
                native_ranks: Vec::new(),
            },
            NativeSpanCandidate {
                start_segment: 1,
                end_segment: 3,
                reading: "はしはし".into(),
                text: "橋梁".into(),
                cost: 6000,
                native_ranks: Vec::new(),
            },
        ];
        let mut engine = Engine::new(
            crate::dictionary::Dictionary::demo(),
            None,
            Duration::from_millis(30),
        );
        engine.set_history(true);
        let request = Request {
            reading: conv.reading.clone(),
            context: String::new(),
            kind: InputKind::Normal,
            private: false,
        };
        let mut user = HashSet::new();
        let segments: Vec<_> = conv
            .segments
            .iter()
            .enumerate()
            .map(|(i, s)| build_native_segment_state(i, s, &engine, false, &mut user))
            .collect();
        let choices =
            build_combined_choices(&segments, 0, true, &[], &conv.span_candidates, &mut user)
                .unwrap();
        assert_eq!(choices[0].text, "橋橋橋");
        assert!(choices.iter().any(|c| c.text == "架橋箸"));
        assert!(!choices.iter().any(|c| c.text == "架橋橋梁"));
        for c in &choices {
            assert_eq!(c.text, c.segment_texts.concat());
        }
        let selected = choices.iter().position(|c| c.text == "架橋箸").unwrap();
        let chosen = &choices[selected];
        assert_eq!(&chosen.native_indices[..2], &[None, None]);
        let tail_cost = conv.segments[2]
            .candidates
            .iter()
            .find(|c| c.text == "箸")
            .unwrap()
            .cost;
        assert_eq!(chosen.mozc_cost, Some(5000 + tail_cost));
        let states = choice_segment_states(&segments, chosen);
        assert_eq!(
            states
                .iter()
                .map(|s| s.reading.as_str())
                .collect::<Vec<_>>(),
            vec!["はしはし", "はし"]
        );
        assert_eq!(states[0].candidates[0].native_index, None);
        assert_eq!(
            states
                .iter()
                .map(|s| s.selected_text.as_str())
                .collect::<String>(),
            chosen.text
        );
        let snapshot = engine
            .submit_external(
                request.clone(),
                choices.iter().map(|c| c.text.clone()).collect(),
            )
            .unwrap();
        let mut session = Session::new(engine, None, Duration::from_millis(30));
        session.active = Some(ActiveSession {
            revision: snapshot.revision,
            request,
            is_native: false,
            base_us: 0,
            start: Instant::now(),
            mozc_revision: conv.mozc_revision,
            segments,
            focused_segment: 0,
            segment_editing: false,
            committed: false,
            candidates: choices,
            user_surfaces: user,
        });
        let edited = session
            .select_segment(snapshot.revision, 1, None, Some(selected))
            .unwrap();
        assert_eq!(edited["segments"][0]["reading"], "はしはし");
        assert_eq!(edited["segments"][1]["selected_text"], "箸");
        let rev = edited["revision"].as_u64().unwrap();
        assert_eq!(session.commit(rev, "架橋箸").unwrap()["text"], "架橋箸");
        let mut history_candidates: Vec<Candidate> = ["橋橋", "架橋"]
            .iter()
            .map(|t| Candidate {
                text: t.to_string(),
                source: "mozc".into(),
            })
            .collect();
        let history_request = Request {
            reading: "はしはし".into(),
            context: String::new(),
            kind: InputKind::Normal,
            private: false,
        };
        session
            .engine
            .apply_history(&history_request, &mut history_candidates);
        assert_eq!(history_candidates[0].text, "架橋");
    }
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
        assert_eq!(candidates[1].native_indices, vec![Some(1)]);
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
        assert_eq!(choices[2].native_indices, vec![Some(0), Some(1)]);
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
    #[test]
    fn multi_segment_free_combination_and_boundary_resize() {
        let engine = Engine::new(
            crate::dictionary::Dictionary::demo(),
            None,
            Duration::from_millis(30),
        );
        let mut session = Session::new(engine, None, Duration::from_millis(30));
        // "きしゃのきしゃ" -> ["きしゃの", "きしゃ"]
        let initial = session
            .submit(Request {
                reading: "きしゃのきしゃ".into(),
                context: String::new(),
                kind: InputKind::Normal,
                private: false,
            })
            .unwrap();
        let rev1 = initial["revision"].as_u64().unwrap();
        assert_eq!(initial["segments"].as_array().unwrap().len(), 2);
        assert_eq!(initial["segments"][0]["reading"], "きしゃの");
        assert_eq!(initial["segments"][1]["reading"], "きしゃ");

        // Sentence index 2 is "記者の汽車", sentence index 3 is "貴社の記者".
        assert_eq!(initial["candidates"][2]["text"], "記者の汽車");
        assert_eq!(initial["candidates"][3]["text"], "貴社の記者");

        // Verify selecting sentence index 2 ("記者の汽車") preserves both segments ("記者の" + "汽車")
        let mut session_check = Session::new(
            Engine::new(
                crate::dictionary::Dictionary::demo(),
                None,
                Duration::from_millis(30),
            ),
            None,
            Duration::from_millis(30),
        );
        let init_check = session_check
            .submit(Request {
                reading: "きしゃのきしゃ".into(),
                context: String::new(),
                kind: InputKind::Normal,
                private: false,
            })
            .unwrap();
        let step_check = session_check
            .select_segment(init_check["revision"].as_u64().unwrap(), 1, None, Some(2))
            .unwrap();
        assert_eq!(step_check["segments"][0]["selected_text"], "記者の");
        assert_eq!(step_check["segments"][1]["selected_text"], "汽車");
        assert_eq!(step_check["candidates"][0]["text"], "記者の汽車");

        // Select sentence index 3 ("貴社の記者") and switch focus to segment 1
        let step2 = session.select_segment(rev1, 1, None, Some(3)).unwrap();
        let rev2 = step2["revision"].as_u64().unwrap();
        assert_eq!(step2["focused_segment"], 1);
        assert_eq!(step2["segments"][0]["selected_text"], "貴社の");
        assert_eq!(step2["segments"][1]["selected_text"], "記者");
        // Select "帰社" (index 3) for segment 1
        let step3 = session.select_segment(rev2, 1, Some(3), None).unwrap();
        let rev3 = step3["revision"].as_u64().unwrap();
        assert_eq!(step3["segments"][1]["selected_text"], "帰社");
        assert_eq!(step3["candidates"][3]["text"], "貴社の帰社");
        let committed = session.commit(rev3, "貴社の帰社").unwrap();
        assert_eq!(committed["text"], "貴社の帰社");

        // Now test segment boundary resizing on "きょうははれ" -> ["きょうは", "はれ"]
        let conv = session
            .submit(Request {
                reading: "きょうははれ".into(),
                context: String::new(),
                kind: InputKind::Normal,
                private: false,
            })
            .unwrap();
        let r_conv = conv["revision"].as_u64().unwrap();
        assert_eq!(conv["segments"][0]["reading"], "きょうは");
        // Shrink segment 0 by 1 char: "きょう" + "ははれ"
        let shrunk = session.resize_segment(r_conv, 0, -1).unwrap();
        let r_shrunk = shrunk["revision"].as_u64().unwrap();
        assert_eq!(shrunk["segments"][0]["reading"], "きょう");
        assert_eq!(shrunk["segments"][0]["selected_text"], "今日");
        // Grow segment 0 by 1 char back to "きょうは" + "はれ"
        let grown = session.resize_segment(r_shrunk, 0, 1).unwrap();
        assert_eq!(grown["segments"][0]["reading"], "きょうは");
        assert_eq!(grown["segments"][1]["reading"], "はれ");
    }
    #[test]
    fn sentence_and_contextual_particle_collocation_patterns() {
        let engine = Engine::new(
            crate::dictionary::Dictionary::demo(),
            None,
            Duration::from_millis(30),
        );
        let mut session = Session::new(engine, None, Duration::from_millis(30));

        // 1. Leading particle "に" after committed context "今日" + collocation "観点を" + "当てると"
        let r1 = session
            .submit(Request {
                reading: "にかんてんをあてると".into(),
                context: "今日".into(),
                kind: InputKind::Normal,
                private: false,
            })
            .unwrap();
        assert_eq!(r1["candidates"][0]["text"], "に観点を当てると");

        // 2. Intra-sentence collocation "しょうてんをあてると" -> "焦点を当てると"
        let r2 = session
            .submit(Request {
                reading: "しょうてんをあてると".into(),
                context: String::new(),
                kind: InputKind::Normal,
                private: false,
            })
            .unwrap();
        assert_eq!(r2["candidates"][0]["text"], "焦点を当てると");

        // 3. Cross-context collocation "原因" + "をきゅうめいする" -> "を究明する"
        let r3 = session
            .submit(Request {
                reading: "をきゅうめいする".into(),
                context: "原因".into(),
                kind: InputKind::Normal,
                private: false,
            })
            .unwrap();
        assert_eq!(r3["candidates"][0]["text"], "を究明する");
    }
    #[test]
    fn typo_and_mistyping_correction_pipeline() {
        let engine = Engine::new(
            crate::dictionary::Dictionary::demo(),
            None,
            Duration::from_millis(30),
        );
        let mut session = Session::new(engine, None, Duration::from_millis(30));

        for (reading, context, expected) in [
            ("かんてんおあてると", "", "観点を当てると"),
            ("にかんてんおあてると", "今日", "に観点を当てると"),
            ("きようはいいてんき", "", "今日はいい天気"),
            ("きょうわいいてんき", "", "今日はいい天気"),
            ("きようわはれ", "", "今日は晴れ"),
            ("おねがいしまし", "", "お願いします"),
            ("ありがとうございまし", "", "ありがとうございます"),
            ("ありかとうございます", "", "ありがとうございます"),
            ("こんにちわ", "", "こんにちは"),
            ("すいません", "", "すみません"),
            ("げにんをきゅうめいする", "", "原因を究明する"),
            ("げにんおきゅうめいする", "", "原因を究明する"),
            ("かいきにさんかする", "", "会議に参加する"),
            ("どこえいく", "", "どこへ行く"),
            ("ふにき", "", "雰囲気"),
        ] {
            let res = session
                .submit(Request {
                    reading: reading.into(),
                    context: context.into(),
                    kind: InputKind::Normal,
                    private: false,
                })
                .unwrap();
            assert_eq!(
                res["candidates"][0]["text"], expected,
                "failed typo correction for reading={reading}"
            );
        }
    }
}
