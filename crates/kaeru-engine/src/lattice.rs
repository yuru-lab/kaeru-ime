//! Pure-Rust Lattice builder & A* N-best path search over `LexiconProvider` + `PersonalIndex`.
//!
//! Serves two roles:
//! 1. **Strategy A (Neural-Guided Lattice)**: Generates top-K clean, 0%-hallucination paths
//!    (including controlled typo variants) in <0.5ms for batched Causal LM scoring.
//! 2. **Strategy B / H Complement**: Supplies clean, diverse 2nd..10th candidates and a
//!    100%-reliable zero-hallucination safety fallback.
use crate::lexicon::{latin_entry, LexiconProvider};
use crate::personal::PersonalIndex;
use crate::typo::{expand_typo_variants, normalize_hiragana, to_katakana, EditKind};
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashSet};
use std::rc::Rc;

#[derive(Clone, Debug)]
pub struct LatticePath {
    pub surface: String,
    pub effective_reading: String,
    pub edit_kind: EditKind,
    pub typo_penalty: f32,
    pub lattice_cost: i64,
}

#[derive(Clone)]
pub(crate) struct Node {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) surface: String,
    pub(crate) wcost: i64,
    pub(crate) pos_cat: u8,
}

/// Lightweight POS-category transition cost matrix (0=other, 1=noun, 2=proper, 3=verb,
/// 4=adj, 5=adv, 6=particle, 7=aux, 8=affix, 9=symbol).
#[inline]
pub(crate) fn transition_cost(prev_pos: u8, next_pos: u8) -> i64 {
    match (prev_pos, next_pos) {
        // BOS (255) -> content word good, particle/aux penalized
        (255, 6 | 7) => 2200,
        (255, _) => 0,
        // Noun / Proper -> Particle / Aux / Noun compound
        (1 | 2, 6) => -600,
        (1 | 2, 7) => -200,
        (1 | 2, 1 | 2 | 8) => 150,
        // Verb / Adj -> Aux / Particle / Verb
        (3 | 4, 7) => -700,
        (3 | 4, 6) => -400,
        (3 | 4, 3) => 100,
        // Particle -> Content word (natural clause flow), Particle -> Particle slight penalty
        (6, 1..=5) => -400,
        (6, 6) => 300,
        // Aux -> Particle / Punct / Aux
        (7, 6 | 9 | 7) => -300,
        // Prefix/Suffix -> Noun/Verb
        (8, 1..=3) => -200,
        // Punctuation -> anything
        (9, _) | (_, 9) => -100,
        _ => 200,
    }
}

pub struct LatticeBuilder<'a> {
    lexicon: &'a dyn LexiconProvider,
    personal: Option<&'a PersonalIndex>,
}

impl<'a> LatticeBuilder<'a> {
    pub fn new(lexicon: &'a dyn LexiconProvider, personal: Option<&'a PersonalIndex>) -> Self {
        Self { lexicon, personal }
    }

    /// Generates top-`max_paths` diverse, 0%-hallucination paths across the exact reading
    /// and (when `allow_typos`) controlled typo reading variants.
    pub fn generate_nbest(
        &self,
        reading: &str,
        max_paths: usize,
        allow_typos: bool,
    ) -> Vec<LatticePath> {
        let norm = normalize_hiragana(reading);
        if norm.is_empty() || max_paths == 0 {
            return Vec::new();
        }
        let mut results = self.nbest_for_single_reading(&norm, EditKind::Exact, 0.0, max_paths);

        if allow_typos {
            let variants = expand_typo_variants(&norm, self.lexicon);
            for (vread, kind, pen) in variants.into_iter().take(2) {
                let extra = self.nbest_for_single_reading(&vread, kind, pen, 4);
                for p in extra {
                    if !results.iter().any(|r| r.surface == p.surface) {
                        results.push(p);
                    }
                }
            }
        }

        // Always ensure pure katakana & pure hiragana literals exist near the tail for completeness
        let kata = to_katakana(&norm);
        for lit in [kata, norm.clone()] {
            if !results.iter().any(|r| r.surface == lit) && results.len() < max_paths + 2 {
                results.push(LatticePath {
                    surface: lit,
                    effective_reading: norm.clone(),
                    edit_kind: EditKind::Exact,
                    typo_penalty: 0.0,
                    lattice_cost: 60_000,
                });
            }
        }
        results.truncate(max_paths);
        results
    }

    /// The same dictionary filters and fallback edges feed both decoders.
    pub(crate) fn nodes_with_bos(&self, reading: &str) -> Vec<Node> {
        self.nodes_from_edges(reading, self.lexicon.lattice_edges(reading))
    }

    pub(crate) fn nodes_from_edges(
        &self,
        reading: &str,
        edges: Vec<crate::lexicon::LatticeEdge>,
    ) -> Vec<Node> {
        let chars: Vec<char> = reading.chars().collect();
        let n = chars.len();
        if n == 0 {
            return Vec::new();
        }

        let mut nodes: Vec<Node> = Vec::new();
        // Node 0 = BOS
        nodes.push(Node {
            start: 0,
            end: 0,
            surface: String::new(),
            wcost: 0,
            pos_cat: 255,
        });

        // 1. Dictionary edges from VocabTrie (Apache-2.0 SudachiDict + curated modern TSV)
        for edge in edges {
            // Filter stray lowercase ASCII words (`men`, `le`) and CJK Ext-B+ rare glyphs (`𥝱`)
            // when converting non-ASCII kana readings.
            let first_r = chars.get(edge.start_char).copied().unwrap_or(' ');
            if !first_r.is_ascii()
                && !edge.surface.is_empty()
                && ((edge.surface.bytes().all(|b| b.is_ascii_lowercase())
                    && !latin_entry(&edge.surface).is_some_and(|entry| {
                        entry.readings.iter().any(|r| {
                            r.chars().eq(chars[edge.start_char..edge.end_char].iter().copied())
                        })
                    }))
                    || edge.surface.chars().any(|c| (c as u32) >= 0x20000))
            {
                continue;
            }
            // Length reward slightly favors natural longer words over fragmented 1-char splits
            let span = (edge.end_char - edge.start_char) as i64;
            let adjusted = (edge.cost as i64) - (span - 1) * 450;
            nodes.push(Node {
                start: edge.start_char,
                end: edge.end_char,
                surface: edge.surface,
                wcost: adjusted,
                pos_cat: edge.pos_cat,
            });
        }

        // 2. PersonalIndex user dictionary / learned history edges (strong priority)
        if let Some(personal) = self.personal {
            for (s, e, surf, boost) in personal.substring_matches(reading) {
                let wcost = (1500.0 - boost * 600.0) as i64;
                nodes.push(Node {
                    start: s,
                    end: e,
                    surface: surf,
                    wcost,
                    pos_cat: 1,
                });
            }
        }

        // 3. Fallback single-char hiragana & contiguous katakana/punct edges so lattice is ALWAYS connected
        for i in 0..n {
            let ch = chars[i];
            let s = ch.to_string();
            let is_punct = matches!(
                ch,
                '、' | '。' | '！' | '？' | '（' | '）' | '「' | '」' | '・' | 'ー'
            );
            nodes.push(Node {
                start: i,
                end: i + 1,
                surface: s,
                wcost: if is_punct { 500 } else { 11500 },
                pos_cat: if is_punct { 9 } else { 0 },
            });
            // Katakana chunk fallback for unknown loanwords (2..=10 chars)
            if ('ぁ'..='ゖ').contains(&ch) || ch == 'ー' {
                for len in 2..=10.min(n - i) {
                    if chars[i..i + len]
                        .iter()
                        .all(|&c| ('ぁ'..='ゖ').contains(&c) || c == 'ー')
                    {
                        let sub: String = chars[i..i + len].iter().collect();
                        let kata = to_katakana(&sub);
                        nodes.push(Node {
                            start: i,
                            end: i + len,
                            surface: kata,
                            wcost: 9500 + (len as i64) * 900,
                            pos_cat: 1,
                        });
                    } else {
                        break;
                    }
                }
            }
        }

        nodes
    }

    fn nbest_for_single_reading(
        &self,
        reading: &str,
        edit_kind: EditKind,
        typo_penalty: f32,
        limit: usize,
    ) -> Vec<LatticePath> {
        let n = reading.chars().count();
        if n == 0 {
            return Vec::new();
        }
        let nodes = self.nodes_with_bos(reading);

        // Group nodes by end position and start position
        let mut nodes_by_start: Vec<Vec<usize>> = vec![Vec::new(); n + 1];
        let mut nodes_by_end: Vec<Vec<usize>> = vec![Vec::new(); n + 1];
        nodes_by_end[0].push(0); // BOS ends at 0
        for (idx, nd) in nodes.iter().enumerate().skip(1) {
            nodes_by_start[nd.start].push(idx);
            nodes_by_end[nd.end].push(idx);
        }

        // Forward Viterbi DP: best_fwd[idx] = min cost from BOS to `idx` (inclusive of `idx.wcost`)
        let mut best_fwd = vec![i64::MAX / 4; nodes.len()];
        best_fwd[0] = 0;
        for pos in 0..n {
            let prevs = &nodes_by_end[pos];
            if prevs.is_empty() {
                continue;
            }
            for &cur_idx in &nodes_by_start[pos] {
                let cur = &nodes[cur_idx];
                let mut best = i64::MAX / 4;
                for &p_idx in prevs {
                    let prev_cost = best_fwd[p_idx];
                    if prev_cost >= i64::MAX / 8 {
                        continue;
                    }
                    let c = prev_cost + transition_cost(nodes[p_idx].pos_cat, cur.pos_cat) + cur.wcost;
                    if c < best {
                        best = c;
                    }
                }
                best_fwd[cur_idx] = best;
            }
        }

        // Backward A* N-best search from EOS -> BOS
        #[derive(Clone)]
        struct SuffixLink {
            node_idx: usize,
            next: Option<Rc<SuffixLink>>,
            g_cost: i64,
            f_cost: i64,
        }
        impl PartialEq for SuffixLink {
            fn eq(&self, other: &Self) -> bool {
                self.f_cost == other.f_cost
            }
        }
        impl Eq for SuffixLink {}
        impl PartialOrd for SuffixLink {
            fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
                Some(self.cmp(other))
            }
        }
        impl Ord for SuffixLink {
            fn cmp(&self, other: &Self) -> Ordering {
                // Reverse for min-heap
                other.f_cost.cmp(&self.f_cost)
            }
        }

        let mut heap: BinaryHeap<SuffixLink> = BinaryHeap::new();
        for &end_idx in &nodes_by_end[n] {
            if best_fwd[end_idx] < i64::MAX / 8 {
                heap.push(SuffixLink {
                    node_idx: end_idx,
                    next: None,
                    g_cost: nodes[end_idx].wcost,
                    f_cost: best_fwd[end_idx],
                });
            }
        }

        let mut completed: Vec<LatticePath> = Vec::with_capacity(limit);
        let mut seen: HashSet<String> = HashSet::new();
        let mut expansions = 0usize;
        let max_expansions = (limit * 400).clamp(2000, 20000);

        while let Some(cur) = heap.pop() {
            if cur.node_idx == 0 {
                // Reconstruct forward surface
                let mut surf = String::new();
                let mut link = cur.next.as_ref();
                while let Some(l) = link {
                    surf.push_str(&nodes[l.node_idx].surface);
                    link = l.next.as_ref();
                }
                if !surf.is_empty() && seen.insert(surf.clone()) {
                    completed.push(LatticePath {
                        surface: surf,
                        effective_reading: reading.to_string(),
                        edit_kind,
                        typo_penalty,
                        lattice_cost: cur.g_cost,
                    });
                    if completed.len() >= limit {
                        break;
                    }
                }
                continue;
            }
            if expansions >= max_expansions {
                break;
            }
            let cur_node = &nodes[cur.node_idx];
            let cur_rc = Rc::new(cur.clone());
            // Keep top-12 predecessors by forward cost for fast expansion
            let prevs = &nodes_by_end[cur_node.start];
            let mut scored_prevs: Vec<(i64, i64, usize)> = prevs
                .iter()
                .filter_map(|&p_idx| {
                    let pf = best_fwd[p_idx];
                    if pf >= i64::MAX / 8 {
                        return None;
                    }
                    let tc = transition_cost(nodes[p_idx].pos_cat, cur_node.pos_cat);
                    let new_g = cur.g_cost + tc + nodes[p_idx].wcost;
                    let new_f = pf + cur.g_cost + tc;
                    Some((new_f, new_g, p_idx))
                })
                .collect();
            scored_prevs.sort_unstable_by_key(|x| x.0);
            for (new_f, new_g, p_idx) in scored_prevs.into_iter().take(12) {
                heap.push(SuffixLink {
                    node_idx: p_idx,
                    next: Some(Rc::clone(&cur_rc)),
                    g_cost: new_g,
                    f_cost: new_f,
                });
                expansions += 1;
            }
        }

        completed
    }
}
