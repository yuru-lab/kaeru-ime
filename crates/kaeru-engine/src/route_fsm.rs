//! Explicit, deterministic Finite State Machine (FSM) for Kaeru IME conversion routing.
//!
//! Replaces ad-hoc branching with mutually exclusive, auditable states:
//! 1. `ProvenanceGate`: verifies `raw_ascii` strictly matches `reading` via `roman_to_kana`,
//!    preventing stale/partial `raw_ascii` after BackSpace (`これは` + `"ha"` -> `"HA"`).
//! 2. `ConversionRoute`: classifies every input into exactly ONE route:
//!    - `Empty`
//!    - `StandaloneAscii` (`typo`, `tpyo`, `cpu`, `rust`, `github`)
//!    - `MixedAsciiJapanese` — flat, zero-recursion `[Jp, Ascii, Jp, Ascii, ...]` segment list
//!      (`typowotyekku`, `fsmdemoderukasubekidesune`, `iinodeha?rust`, `rustdetypowotyekku`)
//!    - `RomajiConsonantRescue` (`arigtou` -> `ありgとう` -> `ありがとう`)
//!    - `PureJapanese` (`きたい`, `いいのでは？`, `ime`, `imewotsukuru`)
use crate::english::{damerau_levenshtein, EnglishAssist};
use crate::lexicon::LexiconProvider;
use crate::romaji::{roman_to_kana, tokenize_romaji, RomajiToken};
use crate::typo::{normalize_hiragana, rescue_stranded_romaji_consonant};

/// One flat segment inside a bilingual `MixedAsciiJapanese` route (zero recursion!).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MixedSegment {
    /// Contiguous Japanese reading span (guaranteed free of resolved English/ASCII spans).
    Japanese { kana: String, raw: String },
    /// Embedded English word, distance-1 English typo, acronym, or identifier.
    Ascii {
        raw_span: String,
        resolved_word: String,
        is_english_dict: bool,
    },
}

/// Mutually exclusive conversion route produced by `ConversionRouteFsm::classify`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConversionRoute {
    /// Empty reading -> return no candidates immediately.
    Empty,
    /// Standalone English word, distance-1 English typo, acronym, or identifier.
    StandaloneAscii {
        norm_kana: String,
        raw_span: String,
        resolved_word: String,
        is_english_dict: bool,
    },
    /// Bilingual mixed sentence decomposed into a flat `[Jp, Ascii, Jp, Ascii, ...]` sequence.
    MixedAsciiJapanese {
        segments: Vec<MixedSegment>,
        full_raw: String,
    },
    /// Japanese reading with a single stranded romaji consonant (`ありgとう` -> `ありがとう`).
    RomajiConsonantRescue {
        rescued_kana: String,
        raw_fallback: String,
    },
    /// Standard Japanese conversion (with optional provenance-verified `raw_ascii` for Katakana-fallback acronyms).
    PureJapanese {
        norm_kana: String,
        verified_raw_ascii: Option<String>,
    },
}

impl ConversionRoute {
    /// Static tag name for lightweight `ConversionTrace` logging (zero heap allocation).
    pub const fn tag(&self) -> &'static str {
        match self {
            ConversionRoute::Empty => "Empty",
            ConversionRoute::StandaloneAscii { .. } => "StandaloneAscii",
            ConversionRoute::MixedAsciiJapanese { .. } => "MixedAsciiJapanese",
            ConversionRoute::RomajiConsonantRescue { .. } => "RomajiConsonantRescue",
            ConversionRoute::PureJapanese { .. } => "PureJapanese",
        }
    }
}

/// Stateless, deterministic conversion routing FSM.
pub struct ConversionRouteFsm;

impl ConversionRouteFsm {
    #[inline]
    pub fn is_jp_boundary_char(c: char) -> bool {
        matches!(
            c,
            'は' | 'が' | 'を' | 'に' | 'で' | 'の' | 'と' | 'も' | 'へ' | 'か' | 'だ' | 'な'
                | '、' | '。' | '「' | '」' | '（' | '）' | '？' | '！' | '：'
        )
    }

    #[inline]
    fn is_jp_boundary_kana(kana: &str) -> bool {
        let mut chs = kana.chars();
        matches!((chs.next(), chs.next()), (Some(c), None) if Self::is_jp_boundary_char(c))
    }

    /// Stage 1 (Provenance Gate): accepts `raw_ascii` ONLY if it is valid ASCII graphic text
    /// containing at least one letter AND its `roman_to_kana` output matches `norm` exactly.
    pub fn verify_raw_ascii<'a>(norm: &str, raw_ascii: &'a str) -> Option<&'a str> {
        let raw_trimmed = raw_ascii.trim();
        let valid_shape = (2..=128).contains(&raw_trimmed.len())
            && raw_trimmed.bytes().all(|b| b.is_ascii_graphic())
            && raw_trimmed.bytes().any(|b| b.is_ascii_alphabetic());
        if !valid_shape {
            return None;
        }
        if normalize_hiragana(&roman_to_kana(raw_trimmed, true)) == norm {
            Some(raw_trimmed)
        } else {
            None
        }
    }

    /// Finds the highest-confidence English word / acronym byte span `[bs..be]` in `raw` covering
    /// the first dangling-ASCII cluster (e.g. `typowotyekku` -> `"typo"`, `korehatypodesu` -> `"typo"`,
    /// `rustwobenkyou` -> `"rust"`, `fsmdemoderukasubekidesune` -> `"fsm"`, `cpuwotsukau` -> `"cpu"`).
    /// Returns `(byte_start, byte_end, resolved_word, is_english_exact)`.
    pub fn find_dangling_english_span(
        raw: &str,
        tokens: &[RomajiToken],
        english: Option<&EnglishAssist>,
    ) -> Option<(usize, usize, String, bool)> {
        let d0 = tokens.iter().position(|t| t.is_dangling_ascii)?;
        let mut d1 = d0;
        let mut i = d0 + 1;
        while i < tokens.len() {
            if tokens[i].is_dangling_ascii {
                d1 = i;
                i += 1;
            } else if i + 1 < tokens.len()
                && tokens[i + 1].is_dangling_ascii
                && !Self::is_jp_boundary_kana(&tokens[i].kana)
                && tokens[i].kana != "っ"
            {
                // Bridge a single non-particle kana inside an identifier (e.g. `gi|t|hu|b` in `github`)
                d1 = i + 1;
                i += 2;
            } else {
                break;
            }
        }

        let mut tok_starts: Vec<usize> = Vec::with_capacity(tokens.len() + 1);
        let mut off = 0usize;
        for t in tokens {
            tok_starts.push(off);
            off += t.raw.len();
        }
        tok_starts.push(off);
        let d_bs = tok_starts[d0];
        let d_be = tok_starts[d1 + 1];

        let mut best: Option<(f32, usize, usize, String, bool)> = None;

        // Tier 1 & 2: Byte-level English dictionary / curated Latin tech-entry (`data/extra_dict.tsv`)
        // / distance-1 spell search around `[d_bs..d_be]`. Checking `latin_entry(word)` catches
        // acronyms whose trailing consonant collides with 3-letter romaji digraphs (e.g. `pdf` + `wo`
        // tokenized as `p|d|fwo` in `pdfwohiraku`) even when absent from `english_freq.tsv`.
        const LATIN_DICT_FALLBACK_LOG_FREQ: f32 = 14.0;
        let bs_min = d_bs.saturating_sub(8);
        let be_max = (d_be + 8).min(raw.len());
        for bs in bs_min..=d_bs {
            if !raw.is_char_boundary(bs) {
                continue;
            }
            for be in d_be..=be_max {
                if !raw.is_char_boundary(be) || be <= bs {
                    continue;
                }
                let word = &raw[bs..be];
                if !(2..=24).contains(&word.len())
                    || !word.bytes().all(|b| b.is_ascii_alphabetic())
                {
                    continue;
                }
                let eng_lf = english.and_then(|eng| eng.word_log_freq(word));
                let exact_lf = eng_lf.or_else(|| {
                    crate::lexicon::latin_entry(word)
                        .filter(|entry| !entry.readings.is_empty())
                        .map(|_| LATIN_DICT_FALLBACK_LOG_FREQ)
                });
                let spell_fix = if exact_lf.is_none() && word.len() >= 4 {
                    english.and_then(|eng| {
                        let fixed = eng.correct_word(None, word);
                        let dl = damerau_levenshtein(
                            word.to_ascii_lowercase().as_bytes(),
                            fixed.to_ascii_lowercase().as_bytes(),
                        );
                        (dl == 1 && !fixed.eq_ignore_ascii_case(word)).then_some(fixed)
                    })
                } else {
                    None
                };
                if exact_lf.is_none() && spell_fix.is_none() {
                    continue;
                }
                let left_kana = roman_to_kana(&raw[..bs], true);
                if left_kana.chars().any(|c| c.is_ascii_alphabetic()) {
                    continue;
                }
                let right_kana = roman_to_kana(&raw[be..], true);
                let left_clean = bs == 0
                    || left_kana
                        .chars()
                        .last()
                        .is_some_and(Self::is_jp_boundary_char);
                let right_clean = be == raw.len()
                    || right_kana
                        .chars()
                        .next()
                        .is_some_and(|c| Self::is_jp_boundary_char(c) || c == 'っ');
                let is_interior = bs > 0 && be < raw.len();
                if is_interior && !(left_clean && right_clean) {
                    continue;
                }
                if !(bs == 0 && be == raw.len()) && !left_clean && !right_clean {
                    continue;
                }
                if right_kana
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphabetic())
                {
                    continue;
                }
                let b_bonus = (if left_clean { 18.0 } else { 0.0 })
                    + (if right_clean { 18.0 } else { 0.0 });
                if let Some(lf) = exact_lf {
                    let partial_2char_pen = if word.len() <= 2 && !(bs == 0 && be == raw.len()) {
                        -45.0
                    } else {
                        0.0
                    };
                    let sc = 100.0
                        + lf * 1.5
                        + (word.len() as f32) * 3.0
                        + b_bonus
                        + partial_2char_pen;
                    if best.as_ref().is_none_or(|b| sc > b.0) {
                        best = Some((sc, bs, be, word.to_string(), eng_lf.is_some()));
                    }
                } else if let Some(fixed) = spell_fix {
                    let full_span_bonus = if bs == 0 && be == raw.len() {
                        55.0 + english
                            .and_then(|eng| eng.word_log_freq(&fixed))
                            .unwrap_or(10.0)
                            * 1.2
                    } else {
                        0.0
                    };
                    let sc = 60.0 + (word.len() as f32) * 2.0 + b_bonus + full_span_bonus;
                    if best.as_ref().is_none_or(|b| sc > b.0) {
                        best = Some((sc, bs, be, fixed, false));
                    }
                }
            }
        }
        if let Some((_, bs, be, w, exact)) = best {
            return Some((bs, be, w, exact));
        }

        // Tier 3: Acronym / identifier fallback (`fsm`, `cpu`, `github`, `xyz`)
        let mut s = d0;
        let mut e = d1 + 1;
        let mut cur_len: usize = tokens[s..e].iter().map(|t| t.raw.len()).sum();
        let mut left_steps = 0usize;
        while s > 0
            && left_steps < 2
            && !Self::is_jp_boundary_kana(&tokens[s - 1].kana)
            && tokens[s - 1].kana != "っ"
            && tokens[s - 1]
                .raw
                .bytes()
                .all(|b| b.is_ascii_alphabetic() || matches!(b, b'-' | b'_'))
            && cur_len + tokens[s - 1].raw.len() <= 16
        {
            s -= 1;
            cur_len += tokens[s].raw.len();
            left_steps += 1;
        }
        let mut right_steps = 0usize;
        while e < tokens.len()
            && right_steps < 2
            && !Self::is_jp_boundary_kana(&tokens[e].kana)
            && tokens[e].kana != "っ"
            && tokens[e]
                .raw
                .bytes()
                .all(|b| b.is_ascii_alphabetic() || matches!(b, b'-' | b'_'))
            && cur_len + tokens[e].raw.len() <= 16
        {
            cur_len += tokens[e].raw.len();
            e += 1;
            right_steps += 1;
        }
        let bs = tok_starts[s];
        let be = tok_starts[e];
        let word = &raw[bs..be];
        if word.len() >= 2 {
            Some((bs, be, word.to_string(), false))
        } else {
            None
        }
    }

    /// Iteratively decomposes a mixed raw ASCII string into flat `[Jp, Ascii, Jp, Ascii, ...]`
    /// segments with zero recursion (bounded to at most 8 ASCII spans per utterance).
    pub fn decompose_mixed_segments(
        raw: &str,
        english: Option<&EnglishAssist>,
    ) -> Vec<MixedSegment> {
        let mut segments: Vec<MixedSegment> = Vec::new();
        let mut cur = 0usize;
        let mut ascii_spans = 0usize;
        const MAX_ASCII_SPANS: usize = 8;

        while cur < raw.len() {
            let slice = &raw[cur..];
            if ascii_spans >= MAX_ASCII_SPANS {
                let tail_kana = normalize_hiragana(&roman_to_kana(slice, true));
                if !tail_kana.is_empty() {
                    segments.push(MixedSegment::Japanese {
                        kana: tail_kana,
                        raw: slice.to_string(),
                    });
                }
                break;
            }
            let tokens = tokenize_romaji(slice, true);
            if !tokens.iter().any(|t| t.is_dangling_ascii) {
                let tail_kana = normalize_hiragana(&roman_to_kana(slice, true));
                if !tail_kana.is_empty() {
                    segments.push(MixedSegment::Japanese {
                        kana: tail_kana,
                        raw: slice.to_string(),
                    });
                }
                break;
            }
            let Some((bs, be, resolved_word, is_english_dict)) =
                Self::find_dangling_english_span(slice, &tokens, english)
            else {
                let tail_kana = normalize_hiragana(&roman_to_kana(slice, true));
                if !tail_kana.is_empty() {
                    segments.push(MixedSegment::Japanese {
                        kana: tail_kana,
                        raw: slice.to_string(),
                    });
                }
                break;
            };
            if bs > 0 {
                let left_raw = &slice[..bs];
                let left_kana = normalize_hiragana(&roman_to_kana(left_raw, true));
                if !left_kana.is_empty() {
                    segments.push(MixedSegment::Japanese {
                        kana: left_kana,
                        raw: left_raw.to_string(),
                    });
                }
            }
            segments.push(MixedSegment::Ascii {
                raw_span: slice[bs..be].to_string(),
                resolved_word,
                is_english_dict,
            });
            ascii_spans += 1;
            cur += be;
        }
        segments
    }

    /// Classifies `(reading, raw_ascii)` deterministically into a single `ConversionRoute`.
    pub fn classify(
        reading: &str,
        raw_ascii: &str,
        allow_typos: bool,
        english: Option<&EnglishAssist>,
        lexicon: &dyn LexiconProvider,
    ) -> ConversionRoute {
        let norm = normalize_hiragana(reading);
        if norm.is_empty() {
            return ConversionRoute::Empty;
        }

        let verified_raw = Self::verify_raw_ascii(&norm, raw_ascii);
        let has_dangling_ascii = norm.chars().any(|c| c.is_ascii_alphabetic());

        if has_dangling_ascii {
            if let Some(raw) = verified_raw {
                let tokens = tokenize_romaji(raw, true);
                let first_span = Self::find_dangling_english_span(raw, &tokens, english);
                let ascii_alpha_count = norm.chars().filter(|c| c.is_ascii_alphabetic()).count();
                let kana_count = norm
                    .chars()
                    .filter(|c| ('\u{3041}'..='\u{3096}').contains(c) || *c == 'ー')
                    .count();

                let span_is_eng_exact =
                    first_span.as_ref().is_some_and(|(_, _, _, exact)| *exact);
                if !span_is_eng_exact
                    && allow_typos
                    && ascii_alpha_count == 1
                    && kana_count >= 2
                {
                    if let Some(fixed_kana) = rescue_stranded_romaji_consonant(&norm, lexicon) {
                        return ConversionRoute::RomajiConsonantRescue {
                            rescued_kana: fixed_kana,
                            raw_fallback: raw.to_string(),
                        };
                    }
                }

                if first_span.is_some() {
                    let segments = Self::decompose_mixed_segments(raw, english);
                    if segments.len() == 1 {
                        if let Some(MixedSegment::Ascii {
                            raw_span,
                            resolved_word,
                            is_english_dict,
                        }) = segments.into_iter().next()
                        {
                            return ConversionRoute::StandaloneAscii {
                                norm_kana: norm,
                                raw_span,
                                resolved_word,
                                is_english_dict,
                            };
                        }
                    } else if segments
                        .iter()
                        .any(|s| matches!(s, MixedSegment::Ascii { .. }))
                    {
                        return ConversionRoute::MixedAsciiJapanese {
                            segments,
                            full_raw: raw.to_string(),
                        };
                    }
                }
            }
        }

        ConversionRoute::PureJapanese {
            norm_kana: norm,
            verified_raw_ascii: verified_raw.map(str::to_string),
        }
    }

    /// Splits a raw ASCII string starting with an uppercase letter into alternating `[Ascii, Japanese, ...]`
    /// segments (`AtoB` -> `[A, と, B]`, `Cgengo` -> `[C, げんご]`, `Rustwotsukau` -> `[Rust, をつかう]`),
    /// returning `None` for real English words/prefixes, CamelCase identifiers, acronyms, or non-kana tails.
    pub fn decompose_uppercase_mixed_segments(
        raw: &str,
        english: Option<&EnglishAssist>,
    ) -> Option<Vec<MixedSegment>> {
        let bytes = raw.as_bytes();
        if bytes.len() < 3
            || !bytes.iter().all(|b| b.is_ascii_alphabetic())
            || !bytes[0].is_ascii_uppercase()
            || bytes.iter().all(|b| b.is_ascii_uppercase())
        {
            return None;
        }

        if let Some(eng) = english {
            if eng.contains_exact(raw) || !eng.predict_words("", raw, 1).is_empty() {
                return None;
            }
            // Protect multi-word CamelCase English identifiers (TypeScript, GitHub, PullRequest, OpenAI)
            let mut camel_parts: Vec<&str> = Vec::new();
            let mut p = 0usize;
            while p < bytes.len() {
                if bytes[p].is_ascii_uppercase() {
                    let mut u = p + 1;
                    while u < bytes.len() && bytes[u].is_ascii_uppercase() {
                        u += 1;
                    }
                    if u - p >= 2 && u < bytes.len() && bytes[u].is_ascii_lowercase() {
                        camel_parts.push(&raw[p..u - 1]);
                        p = u - 1;
                        continue;
                    }
                    let mut end = u;
                    while end < bytes.len() && bytes[end].is_ascii_lowercase() {
                        end += 1;
                    }
                    camel_parts.push(&raw[p..end]);
                    p = end;
                } else {
                    camel_parts.clear();
                    break;
                }
            }
            if camel_parts.len() >= 2
                && camel_parts.iter().all(|part| {
                    part.len() >= 2
                        && (part.bytes().all(|b| b.is_ascii_uppercase())
                            || eng.contains_exact(part))
                })
            {
                return None;
            }
        }

        let mut segments: Vec<MixedSegment> = Vec::new();
        let mut i = 0usize;
        while i < bytes.len() {
            if !bytes[i].is_ascii_uppercase() {
                return None;
            }
            let mut u_end = i + 1;
            while u_end < bytes.len() && bytes[u_end].is_ascii_uppercase() {
                u_end += 1;
            }
            let next_upper = (u_end..bytes.len())
                .find(|&k| bytes[k].is_ascii_uppercase())
                .unwrap_or(bytes.len());

            // Pattern 1A: Capitalized real English word (len >= 3) + clean Japanese romaji (`Rustwotsukau`, `Gitde`)
            let mut matched_eng = false;
            if u_end == i + 1 && next_upper.saturating_sub(i) >= 4 {
                if let Some(eng) = english {
                    for w_end in ((i + 3)..next_upper).rev() {
                        let candidate = &raw[i..w_end];
                        if !eng.contains_exact(candidate) {
                            continue;
                        }
                        let jp_raw = &raw[w_end..next_upper];
                        let tokens = tokenize_romaji(jp_raw, true);
                        if tokens.iter().any(|t| t.is_dangling_ascii) {
                            continue;
                        }
                        let jp_kana = normalize_hiragana(&roman_to_kana(jp_raw, true));
                        if jp_kana.is_empty() {
                            continue;
                        }
                        let starts_boundary = jp_kana
                            .chars()
                            .next()
                            .is_some_and(Self::is_jp_boundary_char);
                        if candidate.len() >= 4 || starts_boundary || jp_kana.chars().count() >= 2 {
                            segments.push(MixedSegment::Ascii {
                                raw_span: candidate.to_string(),
                                resolved_word: candidate.to_string(),
                                is_english_dict: true,
                            });
                            segments.push(MixedSegment::Japanese {
                                kana: jp_kana,
                                raw: jp_raw.to_string(),
                            });
                            i = next_upper;
                            matched_eng = true;
                            break;
                        }
                    }
                }
            }
            if matched_eng {
                continue;
            }

            // Pattern 1B: Uppercase symbol / acronym (`A`, `B`, `C`, `AI`) + clean Japanese romaji
            let sym = &raw[i..u_end];
            segments.push(MixedSegment::Ascii {
                raw_span: sym.to_string(),
                resolved_word: sym.to_string(),
                is_english_dict: false,
            });
            if next_upper > u_end {
                let jp_raw = &raw[u_end..next_upper];
                let tokens = tokenize_romaji(jp_raw, true);
                if tokens.iter().any(|t| t.is_dangling_ascii) {
                    return None;
                }
                let jp_kana = normalize_hiragana(&roman_to_kana(jp_raw, true));
                if jp_kana.is_empty() {
                    return None;
                }
                if next_upper == bytes.len()
                    && jp_kana.chars().count() < 2
                    && !Self::is_jp_boundary_kana(&jp_kana)
                {
                    return None;
                }
                segments.push(MixedSegment::Japanese {
                    kana: jp_kana,
                    raw: jp_raw.to_string(),
                });
            }
            i = next_upper;
        }

        let has_ascii = segments
            .iter()
            .any(|s| matches!(s, MixedSegment::Ascii { .. }));
        let has_jp = segments
            .iter()
            .any(|s| matches!(s, MixedSegment::Japanese { .. }));
        if has_ascii && has_jp {
            Some(segments)
        } else {
            None
        }
    }
}
