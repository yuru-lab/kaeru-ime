//! One browser scratchpad session. No OS registration or background input capture.
use crate::dictionary::{generate_typo_correction_readings, normalize};
use crate::engine::Engine;
use crate::native::{NativeConversion, NativeSegment};
use crate::resident::MozcWorker;
use crate::{validate_request, Candidate, InputKind, Request, Snapshot};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct SentenceCandidate {
    pub text: String,
    /// Original converter indices, one per segment. These are not OS session IDs.
    pub native_indices: Vec<u32>,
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

#[derive(Clone, Debug)]
struct CombinedChoice {
    text: String,
    native_indices: Vec<u32>,
    segment_texts: Vec<String>,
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
    choices.truncate(max_choices.clamp(1, 64));
    if choices.is_empty() {
        return Err("native candidates exceed browser prototype limit".into());
    }
    Ok(choices)
}

fn to_katakana(reading: &str) -> String {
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
    let user_entries = engine.dictionary().user_entries(&seg.reading);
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
                native_index: Some(matching_native.unwrap_or(0)),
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
    user_surfaces: &mut HashSet<String>,
) -> Result<Vec<CombinedChoice>, String> {
    if segments.is_empty() || focused_segment >= segments.len() {
        return Err("invalid segment state".into());
    }
    let mut choices = Vec::new();
    let mut seen = HashSet::new();

    if segments.len() > 1 && focused_segment == 0 {
        for entry in full_user_entries {
            if entry.text.chars().count() <= 128 && seen.insert(entry.text.clone()) {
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
                                .unwrap_or(0)
                        })
                        .collect(),
                    segment_texts: seg_texts,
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
            native_indices.push(cand.native_index.unwrap_or(0));
            segment_texts.push(cand.text.clone());
        }
        if text.chars().count() <= 128 && seen.insert(text.clone()) {
            if has_user {
                user_surfaces.insert(text.clone());
            }
            choices.push(CombinedChoice {
                text,
                native_indices,
                segment_texts,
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
    native_budget: Duration,
    request_id: u64,
    active: Option<ActiveSession>,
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
                    native_index: choice.native_indices.first().copied(),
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
        }
    }
    pub fn submit(&mut self, request: Request) -> Result<Value, String> {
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
        let typo_readings = generate_typo_correction_readings(&request.reading);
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
                apply_sentence_and_context_patterns(&req_for, &mut segs, &self.engine);
                let full_u = self.engine.dictionary().user_entries(reading_str);
                let mut ch = if segs.is_empty() {
                    Vec::new()
                } else {
                    build_combined_choices(&segs, 0, true, &full_u, user_surfaces)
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
                            native_indices: vec![0; segs.len().max(1)],
                            segment_texts: seg_texts,
                        });
                    }
                }
                (segs, ch)
            };

            let (mut segments, orig_choices) =
                build_sample_for(&request.reading, &mut user_surfaces);
            let mut built_choices = orig_choices;

            if let Some(corr_reading) = typo_readings.first() {
                let (mut corr_segments, mut corr_choices) =
                    build_sample_for(corr_reading, &mut user_surfaces);
                if !corr_choices.is_empty() {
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
                                adjusted.native_indices = vec![0; corr_segments.len()];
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

            let snapshot = if segments.len() <= 1 && typo_readings.is_empty() {
                let texts: Vec<String> = segments
                    .first()
                    .map(|s| s.candidates.iter().map(|c| c.text.clone()).collect())
                    .unwrap_or_default();
                let s = if texts.is_empty() {
                    self.engine.submit(request.clone())?
                } else {
                    self.engine.submit_external(request.clone(), texts)?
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
                let s = self.engine.submit_external(request.clone(), texts)?;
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
                        native_indices: vec![0; segments.len()],
                        segment_texts: seg_texts,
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
        self.maybe_split_merged_leading_particle(&request, &mut conversion);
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
        apply_sentence_and_context_patterns(&request, &mut segments, &self.engine);
        let full_user = self.engine.dictionary().user_entries(&request.reading);
        let mut choices =
            build_combined_choices(&segments, 0, true, &full_user, &mut user_surfaces)?;

        if let Some(corr_reading) = typo_readings.first() {
            let corr_req = Request {
                reading: corr_reading.clone(),
                context: request.context.clone(),
                kind: request.kind.clone(),
                private: request.private,
            };
            if let Ok(mut corr_conv) = self.next_native_conversion(&corr_req) {
                self.maybe_split_merged_leading_particle(&corr_req, &mut corr_conv);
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
                apply_sentence_and_context_patterns(&corr_req, &mut corr_segments, &self.engine);
                let corr_user = self.engine.dictionary().user_entries(corr_reading);
                if let Ok(mut corr_choices) =
                    build_combined_choices(&corr_segments, 0, true, &corr_user, &mut user_surfaces)
                {
                    for orig in choices {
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
                                adjusted.native_indices = vec![0; corr_segments.len()];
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
                    choices = corr_choices;
                }
            }
        }

        let snapshot = self.engine.submit_external(
            request.clone(),
            choices.iter().map(|c| c.text.clone()).collect(),
        )?;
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
                let seg_texts = choice.segment_texts.clone();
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
        let choices =
            build_combined_choices(&active.segments, segment, false, &[], &mut user_surfaces)?;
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
                active.segments.clone(),
            )
        };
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
            build_combined_choices(&new_segments, segment, false, &[], &mut user_surfaces)?;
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
    fn project(&mut self, snapshot: Snapshot) -> Value {
        let revision = snapshot.revision;
        let mut result = json!(snapshot);
        if let Some(active) = self.active.as_mut().filter(|a| a.revision == revision) {
            let order_texts: Vec<String> =
                snapshot.candidates.iter().map(|c| c.text.clone()).collect();
            let mut reordered_choices = Vec::with_capacity(active.candidates.len());
            for text in &order_texts {
                if let Some(pos) = active.candidates.iter().position(|c| &c.text == text) {
                    reordered_choices.push(active.candidates.remove(pos));
                }
            }
            reordered_choices.append(&mut active.candidates);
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
                        "baseline_plus_one_segment_alternatives"
                    },
                });
                if let Some(candidates) = result["candidates"].as_array_mut() {
                    for candidate in candidates {
                        let is_user = candidate["text"]
                            .as_str()
                            .is_some_and(|t| active.user_surfaces.contains(t));
                        candidate["source"] =
                            json!(if is_user { "user_dictionary" } else { "mozc" });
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
                if active.segments.len() > 1
                    && !active.request.private
                    && active.request.kind == InputKind::Normal
                {
                    if let Some(choice) =
                        active.candidates.iter().find(|c| c.text == committed_text)
                    {
                        for (seg, seg_text) in
                            active.segments.iter().zip(choice.segment_texts.iter())
                        {
                            self.engine.record_segment_history(
                                &Request {
                                    reading: seg.reading.clone(),
                                    context: String::new(),
                                    kind: InputKind::Normal,
                                    private: false,
                                },
                                seg_text,
                            );
                        }
                    }
                }
            }
        }
        Ok(json!({"text": committed_text}))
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
