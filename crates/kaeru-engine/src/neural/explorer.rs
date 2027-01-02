//! Stage 1 Explorer (`explorer.k3`): INT8 BiGRU lattice scorer borrowing shared mmap lexicons.
//!
//! Holds only model weights (~1.47 MiB) and dynamic numeral/date rules; never owns or duplicates
//! `VocabTrie`, `TankanjiIndex`, or `NeuralLexicons`, so 60s idle unload drops weights only.
use super::{
    forms::{self, Radix},
    graph,
    network::{Block, Encoder},
    weights::{ExplorerEmbedding, Linear, Matrix, Norm, Vocab, Weights},
    InferenceGate, NeuralCandidate, NeuralError, NeuralLexicons,
};
use crate::{
    lattice::{LatticeBuilder, Node},
    lexicon::VocabTrie,
    tankanji::TankanjiIndex,
    typo::{normalize_hiragana, to_katakana},
};
use ndarray::{s, Array1, Axis};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::BufReader,
    path::Path,
};

pub(super) const DEFAULT_LATIN_COST_BASE: i64 = 10_500;
pub(super) const DEFAULT_EXPLORER_DEPTH: usize = 2;
/// Dictionary cost below which a multi-kana span is considered to have well-attested everyday words.
const ATTESTED_SPAN_WCOST_LIMIT: i64 = 9_000;
/// Cost threshold above which bare 1-kanji stems on 2-kana spans (e.g. `うつ -> 映/移/写`,
/// `はし -> 走`) are filtered from Explorer when everyday words exist on the same span.
const BARE_SINGLE_KANJI_WCOST_2KANA: i64 = 15_500;
/// Cost threshold above which bare 1-kanji archaic/stem entries on 3+-kana spans (e.g. `かえる -> 入`)
/// are filtered when everyday words exist; removable once CharLM scores EOS directly.
const BARE_SINGLE_KANJI_WCOST_3PLUS_KANA: i64 = 13_000;

fn transduce_latin_and_separators(
    letters: &VocabTrie,
    latin_cost_base: i64,
    suffix: &str,
    mut emit: impl FnMut(usize, &str, i64),
) {
    letters.visit_prefixes_raw(suffix, |width, start, count| {
        for rank in 0..count {
            let (word, _, _, _) = letters.read_entry_ref(start + rank);
            if word.is_empty() {
                continue;
            }
            emit(
                width,
                word,
                (latin_cost_base - 450 * (width as i64 - 1)).max(3000),
            );
        }
    });
    let is_kana = |ch: char| matches!(ch, 'ぁ'..='ゖ' | 'ー');
    let mut input = suffix.chars().peekable();
    let mut out = String::new();
    let mut weight = 17_000;
    for width in 1..=10 {
        let Some(ch) = input.next().filter(|&c| is_kana(c)) else {
            break;
        };
        out.push(if ch == 'ー' {
            ch
        } else {
            char::from_u32(ch as u32 + 0x60).unwrap()
        });
        if !input.peek().is_some_and(|&c| is_kana(c)) {
            break;
        }
        out.push('・');
        emit(width, &out, weight);
        out.pop();
        weight += 900;
    }
}

/// Stage 1 lattice edge scorer (`explorer.k3`).
pub(super) struct Explorer {
    vocab: Vocab,
    /// Compact Q8/F32 embedding table (~0.8 MiB Q8 vs 3.0 MiB FP32).
    embedding: ExplorerEmbedding,
    pub(super) transitions: Option<Matrix>,
    /// Compact `(char.left [d_bi, d_emb], char.right [d_bi, d_emb])` projections (24 KB vs 2.0 MiB precomputed).
    bigram_proj: Option<(Matrix, Matrix)>,
    encoder: Encoder,
    query: Linear,
    /// Compact `base.spelling.weight [32, d_emb]` projection (12 KB vs 1.0 MiB precomputed).
    spelling_proj: Matrix,
    cost_weight: f32,
    project: Linear,
    norm: Norm,
    ends: Linear,
    word: Matrix,
    tag: Matrix,
    length: Matrix,
    scale: Linear,
    score: Linear,
    initial: Linear,
    block: Block,
    rules: &'static Radix,
}

pub(super) struct ScoredLattice {
    pub(super) reading_len: usize,
    pub(super) edges: Vec<Node>,
    pub(super) scores: Vec<f32>,
}

impl Explorer {
    pub(super) fn open(path: &Path) -> Result<Self, String> {
        let file =
            File::open(path).map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
        let (vocab, mut w) = Weights::read(BufReader::new(file))?;
        let hidden = 2 * w.gru_width;
        let d_emb = w.d_emb;
        let d_blk = w.d_blk;
        let d_bi = w.d_bi;
        let embedding = w.embedding("base.base.emb.weight", 8192, d_emb)?;
        let transitions = w
            .has("transitions")
            .then(|| w.matrix("transitions", 11, 10))
            .transpose()?;
        let bigram_proj = if w.has("char.left.weight") {
            Some((
                w.matrix("char.left.weight", d_bi, d_emb)?,
                w.matrix("char.right.weight", d_bi, d_emb)?,
            ))
        } else {
            None
        };
        let spelling_proj = w.matrix("base.spelling.weight", 32, d_emb)?;
        let encoder = Encoder::load(&mut w)?;
        Ok(Self {
            vocab,
            embedding,
            transitions,
            bigram_proj,
            encoder,
            query: w.linear("base.query", hidden, 59)?,
            spelling_proj,
            cost_weight: w.scalar("base.cost_weight")?,
            project: w.linear("base.base.project.0", hidden, d_emb)?,
            norm: w.norm("base.base.project.1", d_emb)?,
            ends: w.linear("base.base.ends", 2 * hidden, d_emb)?,
            word: w.matrix("base.base.word.weight", d_emb, d_emb)?,
            tag: w.matrix("base.base.tag.weight", 10, d_emb)?,
            length: w.matrix("base.base.length.weight", 17, d_emb)?,
            scale: w.linear("base.base.scale", 2, d_emb)?,
            score: w.linear("base.base.score", d_emb, 1)?,
            initial: w.linear("add.project", hidden + d_emb, d_blk)?,
            block: Block::load(&mut w)?,
            rules: forms::shared_rules(),
        })
    }

    fn id(&self, c: char) -> usize {
        self.vocab.get(&c).copied().unwrap_or(1)
    }

    /// Build and score the Mode-F lattice (full VocabTrie + words.klex + Tankanji + Latin +
    /// optional reserve.klex & dynamic rules) using Explorer's learned neural EdgeGate.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn score_lattice(
        &self,
        reading: &str,
        left_context: &str,
        trie: &VocabTrie,
        tankanji: &TankanjiIndex,
        lexicons: &NeuralLexicons,
        depth: usize,
        include_reserve: bool,
        gate: &InferenceGate,
    ) -> Result<ScoredLattice, NeuralError> {
        gate.check()?;
        if !(1..=6).contains(&depth) {
            return Err(NeuralError::InvalidInput(format!(
                "Expected 1..6 explorer steps, got {depth}"
            )));
        }
        let reading = normalize_hiragana(reading);
        let chars: Vec<_> = reading.chars().collect();
        let n = chars.len();
        if n == 0 {
            return Ok(ScoredLattice {
                reading_len: 0,
                edges: Vec::new(),
                scores: Vec::new(),
            });
        }
        if n > 128 {
            return Err(NeuralError::InvalidInput(format!(
                "Reading length {n} exceeds 128-char limit; split at phrase boundary"
            )));
        }

        let mut ids: Vec<_> = left_context
            .chars()
            .rev()
            .take(32)
            .map(|c| self.id(c))
            .collect();
        ids.reverse();
        ids.push(3);
        let start = ids.len();
        ids.extend(to_katakana(&reading).chars().map(|c| self.id(c)));

        gate.check()?;
        let h = self.encoder.encode(&self.embedding, &ids, gate)?;
        gate.check()?;

        let query = self.query.apply(h.slice(s![start.., ..]));
        let query_emb = query.slice(s![.., ..32]).dot(&self.spelling_proj);
        let edge_gate = EdgeGate {
            model: self,
            chars: &chars,
            query,
            query_emb,
        };

        // Primary dictionary + words.klex extras (Mode F: full spans gated by neural EdgeGate).
        let mut base = LatticeBuilder::new(trie, None)
            .nodes_from_edges(&reading, trie.edges_with_limit(&reading, usize::MAX));
        if !base.is_empty() {
            base.remove(0);
        }
        // Track short native Japanese spans (<= 2 kana) that already have a common non-ASCII
        // dictionary word (`cost < 6500`) BEFORE `words.klex` extends `base`.
        let common_native_spans: HashSet<(usize, usize)> = base
            .iter()
            .filter(|n| {
                n.end > n.start
                    && (n.end - n.start) <= 2
                    && n.wcost < 6500
                    && !n.surface.is_ascii()
            })
            .map(|n| (n.start, n.end))
            .collect();
        gate.check()?;
        if let Some(extras) = &lexicons.words {
            extras.extend(&reading, &mut base, usize::MAX);
        }
        gate.check()?;

        // Expand Tankanji + bilingual_spare Latin/separator candidates.
        let mut extra = Vec::new();
        let mut extra_logits = Vec::new();
        let mut reserve = Vec::new();
        self.expand_secondary(&reading, &base, tankanji, lexicons, gate, |s_pos, e_pos, text, wcost| {
            let Some(g) = edge_gate.logit(s_pos, e_pos, text, 1, wcost) else {
                // Keep gate-rejected Latin/spare edges (wcost < 18000) in reserve,
                // never re-inject gate-rejected single-kanji kun-yomi bare stems (wcost >= 18000)
                // or gate-rejected lowercase bilingual_spare edges over common short native spans.
                let suppress_native_spare = common_native_spans.contains(&(s_pos, e_pos))
                    && text.is_ascii()
                    && !text.bytes().any(|b| b.is_ascii_uppercase());
                if include_reserve && wcost < 18_000 && !suppress_native_spare {
                    reserve.push(Node {
                        start: s_pos,
                        end: e_pos,
                        surface: text.into(),
                        wcost,
                        pos_cat: 1,
                    });
                }
                return;
            };
            extra_logits.push(g);
            extra.push(Node {
                start: s_pos,
                end: e_pos,
                surface: text.into(),
                wcost,
                pos_cat: 1,
            });
        })?;

        gate.check()?;
        let (mut edges, mut logits) =
            edge_gate.partition(base, include_reserve.then_some(&mut reserve));
        edges.append(&mut extra);
        logits.append(&mut extra_logits);
        gate.check()?;

        // Append sparse reserve.klex edges (filtering bare single-kanji stems when inflected word exists)
        // and dynamic numeral/date/unit rules when beam reserve is requested.
        if include_reserve {
            if let Some(supplement) = &lexicons.reserve {
                let more = supplement.edges_with_limit(&reading, usize::MAX);
                gate.check()?;
                let multi_prefix: HashSet<(usize, usize, char)> = edges
                    .iter()
                    .filter_map(|p| {
                        let mut cs = p.surface.chars();
                        let first = cs.next()?;
                        cs.next()?;
                        Some((p.start, p.end, first))
                    })
                    .collect();
                for (idx, e) in more.into_iter().enumerate() {
                    if idx & 255 == 0 {
                        gate.check()?;
                    }
                    let mut cs = e.surface.chars();
                    let single_char = match (cs.next(), cs.next()) {
                        (Some(c0), None) => Some(c0),
                        _ => None,
                    };
                    let is_bare_stem = single_char.is_some_and(|c0| {
                        (e.cost as i64) >= BARE_SINGLE_KANJI_WCOST_2KANA
                            || ((e.end_char - e.start_char) >= 2
                                && multi_prefix.contains(&(e.start_char, e.end_char, c0)))
                    });
                    let is_native_span = common_native_spans.contains(&(e.start_char, e.end_char));
                    let skip_native_oov = is_native_span
                        && single_char.is_some_and(|c0| {
                            crate::reading_cursor::is_kanji(c0) && !self.vocab.contains_key(&c0)
                        });
                    let skip_native_ascii = is_native_span
                        && e.surface.is_ascii()
                        && (e.pos_cat == 2 || e.cost >= 10_000);
                    if !is_bare_stem && !skip_native_oov && !skip_native_ascii {
                        reserve.push(Node {
                            start: e.start_char,
                            end: e.end_char,
                            surface: e.surface,
                            wcost: e.cost as i64,
                            pos_cat: if e.pos_cat < 10 { e.pos_cat } else { 0 },
                        });
                    }
                }
            }
            gate.check()?;
            forms::append(self.rules, &reading, &edges, &mut reserve);
        }

        gate.check()?;
        let (surface, base_scores) = self.score_edges(&h, start, &edges, &logits, gate)?;
        let mut mean = pool(h.nrows() - start, &edges, &surface, &base_scores);
        let mut state = h.dot(&self.initial.weight.slice(s![.., ..h.ncols()]).t());
        state += &self.initial.bias;
        let project = |m: &Matrix| m.dot(&self.initial.weight.slice(s![.., h.ncols()..]).t());
        state
            .slice_mut(s![start.., ..])
            .scaled_add(16., &project(&mean));
        let mut memory = None;
        let mut scores = base_scores.clone();
        let mut last_readout = None;

        for t in 0..depth {
            gate.check()?;
            let readout = self
                .block
                .step(&mut state, &mut memory)
                .slice_move(s![start.., ..]);
            for (i, e) in edges.iter().enumerate() {
                scores[i] = base_scores[i] + alignment(&readout, e, &surface, i);
            }
            if t + 1 == depth {
                if !scores.iter().all(|v| v.is_finite()) {
                    return Err(NeuralError::Model(
                        "Explorer produced a non-finite edge score. Check explorer.k3".into(),
                    ));
                }
                last_readout = Some(readout);
            } else {
                let next = pool(mean.nrows(), &edges, &surface, &scores);
                state
                    .slice_mut(s![start.., ..])
                    .scaled_add(16., &project(&(&next - &mean)));
                mean = next;
            }
        }

        // Merge scored reserve edges and filter bare okurigana-less single-kanji stems.
        let mut merged_e = Vec::with_capacity(edges.len() + reserve.len());
        let mut merged_s = Vec::with_capacity(scores.len() + reserve.len());
        merged_e.extend(edges);
        merged_s.extend(scores);
        if !reserve.is_empty() {
            gate.check()?;
            let readout = last_readout.expect("depth >= 1");
            let r_logits: Vec<_> = reserve
                .iter()
                .map(|e| edge_gate.raw(e.start, e.end, &e.surface, e.pos_cat, e.wcost))
                .collect();
            let (r_surface, mut r_scores) = self.score_edges(&h, start, &reserve, &r_logits, gate)?;
            for (j, e) in reserve.iter().enumerate() {
                r_scores[j] += alignment(&readout, e, &r_surface, j);
            }
            for (node, sc) in reserve.into_iter().zip(r_scores) {
                if sc.is_finite() {
                    merged_e.push(node);
                    merged_s.push(sc);
                }
            }
        }

        let okurigana_stems: HashSet<(usize, usize, char)> = merged_e
            .iter()
            .filter_map(|p| {
                let mut pc = p.surface.chars();
                let p0 = pc.next()?;
                let p1 = pc.next()?;
                (('\u{4E00}'..='\u{9FFF}').contains(&p0)
                    && ('\u{3041}'..='\u{3096}').contains(&p1))
                .then_some((p.start, p.end, p0))
            })
            .collect();
        let mut span_min_wcost: HashMap<(usize, usize), i64> = HashMap::new();
        for p in &merged_e {
            if p.end.saturating_sub(p.start) >= 2 {
                span_min_wcost
                    .entry((p.start, p.end))
                    .and_modify(|cur| {
                        if p.wcost < *cur {
                            *cur = p.wcost;
                        }
                    })
                    .or_insert(p.wcost);
            }
        }
        gate.check()?;
        let mut filtered_e = Vec::with_capacity(merged_e.len());
        let mut filtered_s = Vec::with_capacity(merged_s.len());
        for (idx, (e, sc)) in merged_e.into_iter().zip(merged_s).enumerate() {
            if idx & 255 == 0 {
                gate.check()?;
            }
            let span_len = e.end - e.start;
            let single_kanji_cutoff = if span_len >= 3 {
                BARE_SINGLE_KANJI_WCOST_3PLUS_KANA
            } else {
                BARE_SINGLE_KANJI_WCOST_2KANA
            };
            let is_bare_or_high_cost_single_kanji = span_len >= 2 && {
                let mut cs = e.surface.chars();
                match (cs.next(), cs.next()) {
                    (Some(c0), None) if ('\u{4E00}'..='\u{9FFF}').contains(&c0) => {
                        okurigana_stems.contains(&(e.start, e.end, c0))
                            || (e.wcost >= single_kanji_cutoff
                                && span_min_wcost
                                    .get(&(e.start, e.end))
                                    .copied()
                                    .unwrap_or(i64::MAX)
                                    < ATTESTED_SPAN_WCOST_LIMIT)
                    }
                    _ => false,
                }
            };
            if !is_bare_or_high_cost_single_kanji {
                filtered_e.push(e);
                filtered_s.push(sc);
            }
        }

        Ok(ScoredLattice {
            reading_len: n,
            edges: filtered_e,
            scores: filtered_s,
        })
    }

    /// Top-K Viterbi decode directly on Explorer scores (used by 2-stage fast skip mode).
    pub(super) fn decode_fast(&self, lattice: &ScoredLattice, limit: usize) -> Vec<NeuralCandidate> {
        graph::decode_fast(
            lattice.reading_len,
            &lattice.edges,
            &lattice.scores,
            self.transitions.as_ref(),
            limit,
        )
    }

    fn expand_secondary(
        &self,
        r: &str,
        base: &[Node],
        tankanji: &TankanjiIndex,
        lexicons: &NeuralLexicons,
        gate: &InferenceGate,
        mut emit: impl FnMut(usize, usize, &str, i64),
    ) -> Result<(), NeuralError> {
        let seen: HashSet<_> = base
            .iter()
            .map(|e| (e.start, e.end, e.surface.as_str()))
            .collect();
        let mut attested_counts: HashMap<(usize, usize), usize> = HashMap::new();
        for e in base {
            if e.end.saturating_sub(e.start) >= 2 && e.wcost < ATTESTED_SPAN_WCOST_LIMIT {
                *attested_counts.entry((e.start, e.end)).or_insert(0) += 1;
            }
        }
        let char_offsets: Vec<usize> = r.char_indices().map(|(b, _)| b).chain([r.len()]).collect();
        let n = char_offsets.len() - 1;
        for (i, (byte, ch)) in r.char_indices().enumerate() {
            gate.check()?;
            let suffix = &r[byte..];
            let mut offer = |width: usize, word: &str, cost: i64| {
                if !seen.contains(&(i, i + width, word)) {
                    emit(i, i + width, word, cost);
                }
            };

            // Single-character katakana fallback + TankanjiIndex single-kanji readings (Mode F).
            if ('ぁ'..='ゖ').contains(&ch) {
                let kata = char::from_u32(ch as u32 + 0x60).unwrap();
                offer(1, kata.encode_utf8(&mut [0; 4]), 15_500);
            }
            for width in 1..=8.min(n - i) {
                let sub = &r[char_offsets[i]..char_offsets[i + width]];
                if sub.chars().any(char::is_whitespace) {
                    continue;
                }
                // If `base` (`vocab_trie` + `words.klex`) already has multiple attested dictionary
                // words for this multi-kana span (e.g. `はし` -> 橋/箸/端, `かな` -> かな/仮名),
                // do not flood the phrase lattice with bare kun-yomi verb/bound stems (`はし` -> 走,
                // `かな` -> 金) from `TankanjiIndex`. Standalone single-kanji variety is still
                // provided in full by `CandidateLayer::RankedTankanji`.
                if attested_counts.get(&(i, i + width)).copied().unwrap_or(0) >= 2 {
                    continue;
                }
                let raw = tankanji.lookup_ranked(sub);
                if raw.is_empty() {
                    continue;
                }
                // Gate secondary lattice injection to primary single-kanji on/kun readings so
                // high-rank compound-split artifacts in `kanji_readings.klex` (e.g. `しりょう -> 料`,
                // `もだい -> 台`, `かよ -> 代`) never pollute phrase beam decoding.
                let max_prio: u8 = match width {
                    1 => 1,
                    2 => 3,
                    3 => 1,
                    _ => 0,
                };
                // Rank single-kanji candidates by Explorer's frequency-ordered 8,192 vocab ID
                // (primary reading priority first, then corpus frequency), avoiding codepoint bias.
                let mut ordered: Vec<(u8, usize, char)> = raw
                    .iter()
                    .filter(|&&(prio, _)| prio <= max_prio)
                    .map(|&(prio, kch)| {
                        (
                            prio.min(1),
                            self.vocab.get(&kch).copied().unwrap_or(usize::MAX),
                            kch,
                        )
                    })
                    .collect();
                ordered.sort_unstable();
                let mut buf = [0u8; 4];
                for (rank, &(_, _, kch)) in ordered.iter().enumerate() {
                    offer(width, kch.encode_utf8(&mut buf), 18_000 + rank as i64 * 25);
                }
            }

            if let Some(letters) = &lexicons.bilingual_spare {
                transduce_latin_and_separators(letters, DEFAULT_LATIN_COST_BASE, suffix, offer);
            }
        }
        Ok(())
    }

    fn score_edges(
        &self,
        h: &Matrix,
        start: usize,
        edges: &[Node],
        logits: &[f32],
        gate: &InferenceGate,
    ) -> Result<(Matrix, Vec<f32>), NeuralError> {
        gate.check()?;
        let hidden = h.slice(s![start.., ..]);
        let projected = self.norm.apply(self.project.apply(hidden));
        let mut left = hidden.dot(&self.ends.weight.slice(s![.., ..hidden.ncols()]).t());
        left += &self.ends.bias;
        let right = hidden.dot(&self.ends.weight.slice(s![.., hidden.ncols()..]).t());
        let d_emb = self.embedding.ncols();
        let mut surface = Matrix::zeros((edges.len(), d_emb));
        let mut features = Matrix::zeros((edges.len(), 2));
        for (i, e) in edges.iter().enumerate() {
            if i & 127 == 0 {
                gate.check()?;
            }
            let mut value = surface.row_mut(i);
            let dst = value.as_slice_mut().unwrap();
            let mut cnt = 0usize;
            for c in e.surface.chars() {
                self.embedding.add_row_into(self.id(c), dst);
                cnt += 1;
            }
            if cnt > 0 {
                let inv = 1.0 / cnt as f32;
                for x in dst.iter_mut() {
                    *x *= inv;
                }
            }
            features[[i, 0]] = edge_cost(e);
            features[[i, 1]] = (e.end - e.start).min(16) as f32 / 8.;
        }
        gate.check()?;
        let feat = self.scale.apply(features.view());
        let mut values = surface.dot(&self.word.t());
        let mut scores = Vec::with_capacity(edges.len());
        let mut emb_prev = vec![0.0_f32; d_emb];
        let mut emb_next = vec![0.0_f32; d_emb];
        let d_bi = self.bigram_proj.as_ref().map_or(0, |(l, _)| l.nrows());
        let mut left_bi = vec![0.0_f32; d_bi];
        let mut right_bi = vec![0.0_f32; d_bi];
        for (i, e) in edges.iter().enumerate() {
            if i & 127 == 0 {
                gate.check()?;
            }
            let mut v = values.row_mut(i);
            v += &left.row(e.start);
            v += &right.row(e.end - 1);
            v += &self.tag.row((e.pos_cat as usize).min(9));
            v += &self.length.row((e.end - e.start).min(16));
            v += &feat.row(i);
            v.mapv_inplace(f32::tanh);
            let raw = v.dot(&self.score.weight.row(0)) + self.score.bias[0];
            let g = logits[i];
            let log_sigmoid = g.min(0.) - (-g.abs()).exp().ln_1p();
            let mut score =
                raw + 0.4 * alignment(&projected, e, &surface, i) - edge_cost(e) + 0.4 * log_sigmoid;
            if let Some((w_left, w_right)) = &self.bigram_proj {
                let mut ids = e.surface.chars().map(|ch| self.id(ch));
                if let Some(prev) = ids.next() {
                    self.embedding.write_row(prev, &mut emb_prev);
                    let mut sum = 0.0_f32;
                    let mut pairs = 0usize;
                    let wl_sl = w_left.as_slice().unwrap();
                    let wr_sl = w_right.as_slice().unwrap();
                    for next in ids {
                        self.embedding.write_row(next, &mut emb_next);
                        for k in 0..d_bi {
                            let lr = &wl_sl[k * d_emb..(k + 1) * d_emb];
                            let rr = &wr_sl[k * d_emb..(k + 1) * d_emb];
                            let mut la = 0.0_f32;
                            let mut ra = 0.0_f32;
                            for j in 0..d_emb {
                                la += lr[j] * emb_prev[j];
                                ra += rr[j] * emb_next[j];
                            }
                            left_bi[k] = la;
                            right_bi[k] = ra;
                        }
                        let mut dot = 0.0_f32;
                        for k in 0..d_bi {
                            dot += left_bi[k] * right_bi[k];
                        }
                        sum += dot;
                        pairs += 1;
                        std::mem::swap(&mut emb_prev, &mut emb_next);
                    }
                    if pairs > 0 {
                        score += 0.15 * (sum / pairs as f32).tanh();
                    }
                }
            }
            scores.push(score);
        }
        Ok((surface, scores))
    }
}

struct EdgeGate<'a> {
    model: &'a Explorer,
    chars: &'a [char],
    query: Matrix,
    query_emb: Matrix,
}

impl EdgeGate<'_> {
    fn raw(&self, start: usize, end: usize, text: &str, tag: u8, wcost: i64) -> f32 {
        let Some(first) = text.chars().next() else {
            return f32::NEG_INFINITY;
        };
        let row = self.query.row(start);
        let q_emb = self.query_emb.row(start);
        let width = (end - start).min(16);
        let tag_idx = (tag as usize).min(9);
        self.model
            .embedding
            .dot_row(self.model.id(first), q_emb.as_slice().unwrap())
            + row[32 + width]
            + row[49 + tag_idx]
            - self.model.cost_weight * (wcost as f32 / 2000.)
    }

    fn logit(&self, start: usize, end: usize, text: &str, tag: u8, wcost: i64) -> Option<f32> {
        let first = text.chars().next()?;
        let g = self.raw(start, end, text, tag, wcost);
        let width = end - start;
        let required = matches!(first, '0'..='9' | '０'..='９' | 'A'..='Z' | 'Ａ'..='Ｚ')
            || (width == 1 && first == self.chars[start] && text.len() == first.len_utf8());
        (required || g >= -6.).then_some(g)
    }

    fn partition(
        &self,
        mut edges: Vec<Node>,
        mut rejected: Option<&mut Vec<Node>>,
    ) -> (Vec<Node>, Vec<f32>) {
        let mut logits = Vec::with_capacity(edges.len());
        edges.retain_mut(|e| {
            if e.pos_cat >= 10 {
                e.pos_cat = 0;
            }
            if let Some(g) = self.logit(e.start, e.end, &e.surface, e.pos_cat, e.wcost) {
                logits.push(g);
                true
            } else {
                if let Some(buffer) = &mut rejected {
                    buffer.push(Node {
                        surface: std::mem::take(&mut e.surface),
                        ..*e
                    });
                }
                false
            }
        });
        (edges, logits)
    }
}

fn edge_cost(e: &Node) -> f32 {
    e.wcost as f32 / 2000.
}

fn alignment(q: &Matrix, e: &Node, surface: &Matrix, i: usize) -> f32 {
    let v = surface.row(i);
    (q.row(e.start).dot(&v) + q.row(e.end - 1).dot(&v)) * 0.5
}

fn pool(n: usize, edges: &[Node], surface: &Matrix, scores: &[f32]) -> Matrix {
    let mut peak = vec![f32::NEG_INFINITY; n];
    for (e, &s) in edges.iter().zip(scores) {
        peak[e.start] = peak[e.start].max(s);
    }
    let mut denom = Array1::<f32>::zeros(n);
    let mut mean = Matrix::zeros((n, surface.ncols()));
    for (i, e) in edges.iter().enumerate() {
        let w = (scores[i] - peak[e.start]).exp();
        denom[e.start] += w;
        mean.row_mut(e.start).scaled_add(w, &surface.row(i));
    }
    for i in 0..n {
        if denom[i] == 0.0 {
            denom[i] = 1.0;
        }
    }
    mean / denom.insert_axis(Axis(1))
}
