//! Advance the active predictions together, preserving seed order and KV ownership.
use crate::decoder::Completion;
use crate::llama_ffi::{top_k_log_probs, LlamaRuntime};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Prediction {
    Continuation,
    Reading,
    ZeroQuery,
}

struct Branch {
    pending: Option<i32>,
    text: String,
    logp: f32,
    tokens: usize,
}

fn boundary(c: char) -> bool {
    matches!(c, '。' | '、' | '！' | '？' | '!' | '?')
}

impl Prediction {
    fn clean(self, piece: &str) -> bool {
        !piece.is_empty()
            && !piece.chars().any(|c| {
                c.is_control()
                    || c.is_whitespace()
                    || c as u32 >= 0x1F000
                    || "「」（）()[]<>\"'".contains(c)
                    || (self != Self::Continuation && "『』".contains(c))
                    || (self == Self::ZeroQuery
                        && (c.is_ascii_digit() || ('０'..='９').contains(&c) || "/:".contains(c)))
            })
    }

    fn finished(self, text: &str) -> bool {
        match self {
            Self::Continuation => text.chars().count() >= 6 || text.chars().any(boundary),
            Self::Reading => text.chars().count() >= 14 || text.ends_with(['。', '！', '？']),
            Self::ZeroQuery => text.chars().count() >= 10 || text.ends_with(['。', '！', '？']),
        }
    }

    fn advance(self, b: &mut Branch, token: i32, lp: f32, piece: &str) {
        let min = match self {
            Self::Continuation => -3.2,
            Self::Reading => -2.2,
            Self::ZeroQuery => -2.0,
        };
        b.pending = None;
        if lp < min || !self.clean(piece) {
            return;
        }
        let end = piece
            .find(|c| {
                if self == Self::Continuation {
                    boundary(c)
                } else {
                    c == '、'
                }
            })
            .unwrap_or(piece.len());
        if end == 0 {
            return;
        }
        b.text.push_str(&piece[..end]);
        b.logp += lp;
        b.tokens += 1;
        if end == piece.len() && !self.finished(&b.text) {
            b.pending = Some(token);
        }
    }

    pub(crate) fn generate(
        self,
        lm: &mut LlamaRuntime,
        source: i32,
        first: i32,
        pos: i32,
        limit: usize,
    ) -> Result<Vec<Completion>, String> {
        let (k, min, cap, steps) = match self {
            Self::Continuation => (12, -4.5, 3, 4),
            Self::Reading => (6, -1.65, 2, 6),
            Self::ZeroQuery => (6, -1.45, 2, 6),
        };
        let mut seeds: Vec<Branch> = Vec::new();
        for (tok, lp) in top_k_log_probs(lm.logits_slice(first)?, k) {
            if lp < min || lm.is_stop_token(tok) {
                continue;
            }
            let piece = lm.token_piece(tok).trim_start_matches(' ');
            let punctuation = if self == Self::ZeroQuery {
                piece.starts_with(boundary)
            } else {
                piece.chars().all(boundary)
            };
            if punctuation || !self.clean(piece) || seeds.iter().any(|s| s.text == piece) {
                continue;
            }
            seeds.push(Branch {
                pending: (!self.finished(piece)).then_some(tok),
                text: piece.into(),
                logp: lp,
                tokens: 1,
            });
            if seeds.len() == limit.min(cap) {
                break;
            }
        }
        let decoded = self.decode(lm, source, pos, steps, &mut seeds);
        lm.keep_only_seq(0);
        decoded?;
        if lm.is_aborted() {
            return Ok(Vec::new());
        }
        Ok(seeds
            .into_iter()
            .map(|b| Completion {
                text: b.text,
                mean_log_prob: b.logp / b.tokens as f32,
            })
            .collect())
    }

    fn decode(
        self,
        lm: &mut LlamaRuntime,
        source: i32,
        pos: i32,
        steps: i32,
        seeds: &mut [Branch],
    ) -> Result<(), String> {
        let mut batch = Vec::with_capacity(seeds.len());
        for group in seeds.chunks_mut(lm.branch_capacity(source)) {
            for (i, b) in group.iter().enumerate() {
                if b.pending.is_some() {
                    let seq = (i + 1) as i32;
                    lm.rm_seq(seq, -1, -1);
                    lm.cp_seq(source, seq, 0, pos);
                }
            }
            for depth in 0..steps {
                batch.clear();
                for (i, b) in group.iter().enumerate() {
                    if let Some(tok) = b.pending {
                        batch.push(((i + 1) as i32, tok, pos + depth));
                    }
                }
                if lm.is_aborted() {
                    return Ok(());
                }
                if batch.is_empty() {
                    break;
                }
                let indices = lm.decode_step_multi(&batch)?;
                for (&(seq, _, _), idx) in batch.iter().zip(indices) {
                    let b = &mut group[seq as usize - 1];
                    b.pending = None;
                    if let Some(&(tok, lp)) = top_k_log_probs(lm.logits_slice(idx)?, 1).first() {
                        if !lm.is_stop_token(tok) {
                            self.advance(b, tok, lp, lm.token_piece(tok));
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

#[test]
fn branch_stops_at_its_own_boundary() {
    let mut b = Branch {
        pending: Some(3),
        text: "予定".into(),
        logp: -0.2,
        tokens: 1,
    };
    Prediction::Reading.advance(&mut b, 4, -0.5, "です、次");
    assert_eq!(
        (b.text.as_str(), b.pending, b.tokens),
        ("予定です", None, 2)
    );
    Prediction::Continuation.advance(&mut b, 5, -0.1, "。");
    assert_eq!(
        (b.text.as_str(), b.pending, b.tokens),
        ("予定です", None, 2)
    );
    assert!(!Prediction::ZeroQuery.clean("５月"));
    assert!(Prediction::Reading.clean("５月"));
}
