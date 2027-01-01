//! Read-only mmap extra lexicon (`words.klex`) and Explorer lattice beam decoding.
use super::NeuralCandidate;
use crate::{
    lattice::{transition_cost, Node},
    lexicon::VocabTrie,
    rewriters::japanese_counter_candidates,
    to_fullwidth_ascii,
};
use std::{collections::HashSet, path::Path};

const EXTRA_FLAG_COUNTER: u8 = 1;
const EXTRA_FLAG_LATIN: u8 = 2;

/// Read-only mmap extras dictionary (`words.klex`, KRUVOC01 format).
pub(super) struct Extras(VocabTrie);

impl Extras {
    pub fn open(path: &Path) -> Result<Self, String> {
        Ok(Self(VocabTrie::open(path)?))
    }

    pub fn extend(&self, r: &str, edges: &mut Vec<Node>, limit: usize) {
        let ix: Vec<_> = r.char_indices().map(|(i, _)| i).chain([r.len()]).collect();
        let n = ix.len() - 1;
        let seen: HashSet<_> = edges
            .iter()
            .map(|e| (e.start, e.end, e.surface.as_str()))
            .collect();
        let mut choices = Vec::new();
        let next_accepts_sokuon = |j: usize| {
            r[ix[j]..].starts_with(|ch: char| {
                "かきくけこさしすせそたちつてとはひふへほぱぴぷぺぽ".contains(ch)
            })
        };
        for i in 0..n {
            for j in i + 1..=n.min(i + 24) {
                let k = &r[ix[i]..ix[j]];
                if (2..=14).contains(&(j - i)) && k.starts_with(|c| ('ぁ'..='ゖ').contains(&c)) {
                    let len = (j - i) as i64;
                    let cost = if len >= 3 { 4500 } else { 8000 } - 450 * (len - 1);
                    for w in japanese_counter_candidates(k) {
                        if w.starts_with(|c: char| c.is_ascii_digit()) {
                            for form in [w.clone(), to_fullwidth_ascii(&w)] {
                                if !seen.contains(&(i, j, form.as_str())) {
                                    choices.push(((0_i32, -len, -2_i64, i, form), j, cost, 1_u8));
                                }
                            }
                        }
                    }
                }
            }
            self.0.visit_prefixes_raw(&r[ix[i]..], |width, start, count| {
                if width > 24 {
                    return;
                }
                let j = i + width;
                let k = &r[ix[i]..ix[j]];
                let len = width as i64;
                let mut word_rank = 0_i64;
                for offset in 0..count {
                    let (w, wcost, tag, flags) = self.0.read_entry_ref(start + offset);
                    if w.is_empty() || seen.contains(&(i, j, w)) {
                        if flags == 0 {
                            word_rank += 1;
                        }
                        continue;
                    }
                    let (a, b, c) = match flags {
                        EXTRA_FLAG_COUNTER => {
                            if k.ends_with('っ') && !next_accepts_sokuon(j) {
                                continue;
                            }
                            (0, -len, -2)
                        }
                        EXTRA_FLAG_LATIN => (0, -len, -1),
                        _ => {
                            let rk = word_rank;
                            word_rank += 1;
                            (1, rk, -len)
                        }
                    };
                    choices.push(((a, b, c, i, w.to_owned()), j, i64::from(wcost), tag));
                }
            });
        }
        choices.sort_unstable();
        let mut added = HashSet::new();
        let (mut out, mut inc) = (vec![0; n + 1], vec![0; n + 1]);
        for ((_, _, _, i, w), j, cost, tag) in choices {
            if out[i] < limit && inc[j] < limit && added.insert((i, j, w.clone())) {
                edges.push(Node {
                    start: i,
                    end: j,
                    surface: w,
                    wcost: cost,
                    pos_cat: tag,
                });
                out[i] += 1;
                inc[j] += 1;
            }
        }
    }
}

type Beam = Vec<NeuralCandidate>;

fn offer(limit: usize, beam: &mut Beam, score: f64, word_cost: i64, text: &str, suffix: &str) {
    if limit == 0 || (beam.len() == limit && score < beam[limit - 1].score) {
        return;
    }
    let word = [text, suffix].concat();
    if let Some(k) = beam.iter().position(|c| c.text == word) {
        if beam[k].score >= score {
            return;
        }
        beam.remove(k);
    }
    let k = beam.partition_point(|a| a.score > score || (a.score == score && a.text > word));
    beam.insert(
        k,
        NeuralCandidate {
            score,
            word_cost,
            text: word,
        },
    );
    beam.truncate(limit);
}

/// Top-K Viterbi beam decode on the Explorer-scored lattice (used by fast 2-stage skip mode).
pub(super) fn decode_fast(
    n: usize,
    edges: &[Node],
    scores: &[f32],
    transitions: Option<&super::weights::Matrix>,
    limit: usize,
) -> Beam {
    if limit == 0 || n == 0 || edges.is_empty() {
        return Beam::new();
    }
    let transition = |p: usize, t: usize| {
        transitions.map_or_else(
            || -(transition_cost(if p == 10 { 255 } else { p as u8 }, t as u8) as f64) / 2000.,
            |tr| tr[[p, t]] as f64,
        )
    };
    let mut starts = vec![vec![]; n];
    for (edge, &s) in edges.iter().zip(scores) {
        if edge.start < n && edge.end <= n && edge.start < edge.end {
            starts[edge.start].push((edge, s as f64));
        }
    }
    let mut states = vec![vec![Beam::new(); 11]; n + 1];
    offer(limit, &mut states[0][10], 0., 0, "", "");
    for (i, arcs) in starts.iter().enumerate() {
        let mut cache = vec![Beam::new(); 10];
        for &(edge, s) in arcs {
            let t = (edge.pos_cat as usize).min(9);
            if cache[t].is_empty() {
                for (p, items) in states[i].iter().enumerate() {
                    let adj = transition(p, t);
                    for item in items {
                        offer(limit, &mut cache[t], item.score + adj, item.word_cost, &item.text, "");
                    }
                }
            }
            for item in &cache[t] {
                offer(
                    limit,
                    &mut states[edge.end][t],
                    item.score + s,
                    item.word_cost + edge.wcost,
                    &item.text,
                    &edge.surface,
                );
            }
        }
    }
    let mut out = Beam::new();
    for items in &states[n] {
        for item in items {
            offer(limit, &mut out, item.score, item.word_cost, &item.text, "");
        }
    }
    out
}
