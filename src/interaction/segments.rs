use crate::dictionary::normalize;
use crate::engine::Engine;
use crate::{Candidate, InputKind, Request};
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

pub(crate) fn apply_segment_history(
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

pub(crate) fn build_sample_segment_state(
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
            if entry.text.chars().count() <= 256 && seen.insert(entry.text.clone()) {
                user_surfaces.insert(entry.text.clone());
                let mut seg_texts: Vec<String> =
                    segments.iter().map(|s| s.selected_text.clone()).collect();
                seg_texts[0] = entry.text.clone();
                choices.push(CombinedChoice {
                    text: entry.text.clone(),
                    segment_texts: seg_texts,
                    ..Default::default()
                });
            }
        }
    }

    let mut add_multi_variant = |overrides: &[(usize, usize)]| {
        let mut text = String::new();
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
            segment_texts.push(cand.text.clone());
        }
        if text.chars().count() <= 256 && seen.insert(text.clone()) {
            if has_user {
                user_surfaces.insert(text.clone());
            }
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
                cost: None,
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

pub(crate) fn apply_sentence_and_context_patterns(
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
