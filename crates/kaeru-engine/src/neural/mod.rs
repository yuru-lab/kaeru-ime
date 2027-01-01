//! Pure Rust v2 neural conversion & reranking engine (`explorer.k3` + `charlm.kclm`).
//!
//! Architecture & lifecycle invariants live in `docs/models/pure-rust-v2-engine.md`:
//! - Stage 1 (`Explorer`, `explorer.k3` ~1.47 MiB): INT8 BiGRU lattice edge scorer borrowing
//!   shared read-only mmap lexicons (`VocabTrie`, `TankanjiIndex`, `NeuralLexicons`).
//! - Stage 2 (`CharLm`, `charlm.kclm` ~18.39 MiB): 10-layer Dual-Mode causal Transformer
//!   with AVX2/AVX-VNNI (x86_64) and NEON/dotprod (aarch64) SIMD, Batch Prefix-Trie sharing,
//!   and stateless Phase 20a Bayesian correction memory.
//! - Zero `llama.cpp` / C++ FFI dependencies; single-threaded deterministic execution with
//!   cooperative `InferenceGate` cancellation and 60s idle weight unload (`ResidentEngine`).
pub mod charlm;
mod explorer;
mod forms;
mod graph;
mod network;
mod weights;

use crate::{lexicon::VocabTrie, tankanji::TankanjiIndex};
use charlm::{decode_lattice_beam, BeamConfig, CharLm};
use explorer::{Explorer, DEFAULT_EXPLORER_DEPTH};
use graph::Extras;
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Instant,
};

pub const EXPLORER_FILENAME: &str = "explorer.k3";
pub const CHARLM_FILENAME: &str = "charlm.kclm";
pub const EXPLORER_MAGIC: &[u8; 8] = b"KRUPH3SL";
pub const CHARLM_MAGIC: &[u8; 8] = b"KRCLM001";

/// Backend-agnostic cooperative cancellation and deadline gate checked at Explorer/CharLM
/// step and layer boundaries (< 2 ms abort latency).
#[derive(Clone, Debug, Default)]
pub struct InferenceGate {
    cancel: Option<Arc<AtomicBool>>,
    deadline: Option<Instant>,
}

impl InferenceGate {
    pub fn none() -> Self {
        Self::default()
    }

    pub fn from_cancel(cancel: Arc<AtomicBool>) -> Self {
        Self {
            cancel: Some(cancel),
            deadline: None,
        }
    }

    pub fn with_deadline(deadline: Instant) -> Self {
        Self {
            cancel: None,
            deadline: Some(deadline),
        }
    }

    pub fn from_parts(cancel: Option<Arc<AtomicBool>>, deadline: Option<Instant>) -> Self {
        Self { cancel, deadline }
    }

    /// Returns a gate that preserves this gate's cancel flag while tightening the deadline to
    /// the earlier of the existing deadline and `deadline`.
    pub fn with_tighter_deadline(&self, deadline: Instant) -> Self {
        let tighter = match self.deadline {
            Some(existing) => existing.min(deadline),
            None => deadline,
        };
        Self {
            cancel: self.cancel.clone(),
            deadline: Some(tighter),
        }
    }

    #[inline]
    pub fn is_cancelled(&self) -> bool {
        self.cancel
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
    }

    #[inline]
    pub fn deadline_exceeded(&self) -> bool {
        self.deadline.is_some_and(|dl| Instant::now() >= dl)
    }

    #[inline]
    pub fn check(&self) -> Result<(), NeuralError> {
        if self.is_cancelled() {
            return Err(NeuralError::Cancelled);
        }
        if self.deadline_exceeded() {
            return Err(NeuralError::DeadlineExceeded);
        }
        Ok(())
    }

    pub fn cancel(&self) {
        if let Some(flag) = &self.cancel {
            flag.store(true, Ordering::Release);
        }
    }
}

/// Backend-agnostic evidence returned by CharLM Mode 1 comparison for typo-repair clean guards.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RepairEvidence {
    /// Positive naturalness gain `log P(repair | ctx) - log P(exact | ctx)` in nats.
    pub nat_gain: f32,
    /// Lowest per-character log-probability across the repaired span.
    pub min_char_logp: f32,
    /// Whether the repair passed 1-edit-distance reading verification.
    pub edit_verified: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct NeuralCandidate {
    pub text: String,
    /// Larger is better; only comparable within one reading request.
    pub score: f64,
    #[serde(skip)]
    pub word_cost: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NeuralError {
    Cancelled,
    DeadlineExceeded,
    InvalidInput(String),
    Model(String),
}

impl std::fmt::Display for NeuralError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => write!(f, "neural inference cancelled"),
            Self::DeadlineExceeded => write!(f, "neural inference deadline exceeded"),
            Self::InvalidInput(msg) => write!(f, "invalid neural input: {msg}"),
            Self::Model(msg) => write!(f, "neural model error: {msg}"),
        }
    }
}

impl std::error::Error for NeuralError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeMode {
    /// Fast 2-stage skip gate (live preedit / rapid typing).
    Fast,
    /// Full CharLM-driven lattice beam (explicit Space / ambiguous / right-context / corrections).
    Beam,
}

#[derive(Debug, Clone)]
pub struct NeuralResult {
    pub candidates: Vec<NeuralCandidate>,
    pub decode_calls: usize,
    pub used_beam: bool,
}

/// Shared read-only mmap supplementary lexicons that survive 60s model weight unload.
pub struct NeuralLexicons {
    words: Option<Extras>,
    bilingual_spare: Option<VocabTrie>,
    reserve: Option<VocabTrie>,
}

impl NeuralLexicons {
    /// Open any present Pure Rust v2 mmap `.klex` lexicons from `lexicon_dir` (or fallback `model_dir`).
    pub fn open(lexicon_dir: &Path, fallback_dir: Option<&Path>) -> Result<Self, String> {
        let resolve = |name: &str| -> Option<PathBuf> {
            let p = lexicon_dir.join(name);
            if p.is_file() {
                return Some(p);
            }
            fallback_dir
                .map(|d| d.join(name))
                .filter(|p| p.is_file())
        };
        let words = resolve("words.klex")
            .map(|p| Extras::open(&p))
            .transpose()?;
        let bilingual_spare = resolve("bilingual_spare.klex")
            .map(|p| VocabTrie::open(&p))
            .transpose()?;
        let reserve = resolve("reserve.klex")
            .map(|p| VocabTrie::open(&p))
            .transpose()?;
        Ok(Self {
            words,
            bilingual_spare,
            reserve,
        })
    }

    pub fn empty() -> Self {
        Self {
            words: None,
            bilingual_spare: None,
            reserve: None,
        }
    }
}

/// Paths to Pure Rust v2 model weight binaries (`explorer.k3` + `charlm.kclm`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeuralAssets {
    pub explorer_path: PathBuf,
    pub charlm_path: PathBuf,
}

impl NeuralAssets {
    pub fn from_dir(model_dir: &Path) -> Self {
        Self {
            explorer_path: model_dir.join(EXPLORER_FILENAME),
            charlm_path: model_dir.join(CHARLM_FILENAME),
        }
    }

    pub fn validate_headers(&self) -> Result<(), String> {
        check_magic(&self.explorer_path, EXPLORER_MAGIC, "explorer.k3")?;
        check_magic(&self.charlm_path, CHARLM_MAGIC, "charlm.kclm")?;
        Ok(())
    }
}

fn check_magic(path: &Path, expected: &[u8; 8], label: &str) -> Result<(), String> {
    let mut f = File::open(path).map_err(|e| format!("Cannot open {label} ({}): {e}", path.display()))?;
    let mut magic = [0u8; 8];
    f.read_exact(&mut magic)
        .map_err(|e| format!("Truncated header in {label} ({}): {e}", path.display()))?;
    if &magic != expected {
        return Err(format!(
            "Invalid magic in {label} ({}): expected {:?}",
            path.display(),
            std::str::from_utf8(expected).unwrap_or("")
        ));
    }
    Ok(())
}

/// Locked production scoring parameters matching Kaeru-Bench blind (`JP-Core 87.22 / Axis E 94.64`).
pub const DEFAULT_W_PATH: f64 = 0.35;
pub const DEFAULT_W_LM: f64 = 1.0;
pub const DEFAULT_W_READ: f64 = 0.5;
pub const DEFAULT_W_RIGHT: f64 = 1.5;
pub const DEFAULT_TAU_SKIP: f64 = 2.2;
pub const DEFAULT_TAU_DUAL: f64 = 1.5;

/// Stateless Pure Rust v2 neural conversion engine (`Explorer` + `CharLm`).
/// Borrows shared mmap dictionaries so unloading drops only ~22 MiB of neural weights.
pub struct NeuralEngine {
    explorer: Explorer,
    charlm: CharLm,
}

impl NeuralEngine {
    pub fn open(assets: &NeuralAssets) -> Result<Self, String> {
        assets.validate_headers()?;
        let explorer = Explorer::open(&assets.explorer_path)?;
        let charlm = CharLm::open(&assets.charlm_path)?;
        Ok(Self { explorer, charlm })
    }

    pub fn charlm(&self) -> &CharLm {
        &self.charlm
    }

    /// Convert one reading with optional left/right context and stateless user correction pairs.
    #[allow(clippy::too_many_arguments)]
    pub fn convert(
        &self,
        reading: &str,
        left_context: &str,
        right_context: &str,
        corrections: &[(String, String)],
        trie: &VocabTrie,
        tankanji: &TankanjiIndex,
        lexicons: &NeuralLexicons,
        mode: DecodeMode,
        top_k: usize,
        gate: &InferenceGate,
    ) -> Result<NeuralResult, NeuralError> {
        gate.check()?;
        let reading = crate::typo::normalize_hiragana(reading);
        let top_k = top_k.max(1);
        let force_beam = mode == DecodeMode::Beam
            || !right_context.is_empty()
            || !corrections.is_empty();
        let lattice = self.explorer.score_lattice(
            &reading,
            left_context,
            trie,
            tankanji,
            lexicons,
            DEFAULT_EXPLORER_DEPTH,
            force_beam,
            gate,
        )?;
        if lattice.reading_len == 0 || lattice.edges.is_empty() {
            return Ok(NeuralResult {
                candidates: Vec::new(),
                decode_calls: 0,
                used_beam: false,
            });
        }

        if !force_beam {
            let mut cands = self.explorer.decode_fast(&lattice, top_k.max(10));
            if cands.len() <= 1 || (cands[0].score - cands[1].score) >= DEFAULT_TAU_SKIP {
                cands.truncate(top_k);
                return Ok(NeuralResult {
                    candidates: cands,
                    decode_calls: 1,
                    used_beam: false,
                });
            }
            gate.check()?;
            let texts: Vec<&str> = cands.iter().map(|c| c.text.as_str()).collect();
            let lm_u = self
                .charlm
                .score_candidates_gated(left_context, &texts, true, gate)?;
            for (c, u) in cands.iter_mut().zip(lm_u) {
                c.score = DEFAULT_W_PATH * c.score + DEFAULT_W_LM * u;
            }
            cands.sort_by(|a, b| b.score.total_cmp(&a.score));
            let mut decode_calls = 1;
            if cands.len() > 1 && (cands[0].score - cands[1].score) < DEFAULT_TAU_DUAL {
                gate.check()?;
                let top_n = cands.len().min(5);
                let top_texts: Vec<&str> = cands[..top_n].iter().map(|c| c.text.as_str()).collect();
                let lm_r = self.charlm.score_candidates_with_reading_gated(
                    left_context,
                    &reading,
                    &top_texts,
                    true,
                    gate,
                )?;
                for (c, r_sc) in cands[..top_n].iter_mut().zip(lm_r) {
                    c.score += DEFAULT_W_READ * r_sc;
                }
                cands[..top_n].sort_by(|a, b| b.score.total_cmp(&a.score));
                decode_calls += 1;
            }
            cands.truncate(top_k);
            return Ok(NeuralResult {
                candidates: cands,
                decode_calls,
                used_beam: false,
            });
        }

        let wide_beam = lattice.reading_len <= 24
            || !right_context.is_empty()
            || !corrections.is_empty();
        let cfg = BeamConfig {
            beam_width: if wide_beam { 10 } else { 8 },
            top_k,
            max_regret: if wide_beam { 8.0 } else { 6.0 },
            max_edges_per_pos: 24,
            w_path: DEFAULT_W_PATH,
            w_lm: DEFAULT_W_LM,
            w_read: DEFAULT_W_READ,
            w_right: DEFAULT_W_RIGHT,
            right_context: right_context.to_owned(),
            corrections: corrections.to_vec(),
            ..BeamConfig::default()
        };
        let (candidates, nodes_eval, _lm_rows) = decode_lattice_beam(
            lattice.reading_len,
            &lattice.edges,
            &lattice.scores,
            self.explorer.transitions.as_ref(),
            &reading,
            left_context,
            &self.charlm,
            &cfg,
            gate,
        )?;
        Ok(NeuralResult {
            candidates,
            decode_calls: nodes_eval.max(1),
            used_beam: true,
        })
    }

    pub fn score_candidates(
        &self,
        left_context: &str,
        candidates: &[&str],
        skip_lcp: bool,
        gate: &InferenceGate,
    ) -> Result<Vec<f64>, NeuralError> {
        self.charlm
            .score_candidates_gated(left_context, candidates, skip_lcp, gate)
    }

    pub fn score_right_context(
        &self,
        left_context: &str,
        right_context: &str,
        candidates: &[&str],
        gate: &InferenceGate,
    ) -> Result<Vec<f64>, NeuralError> {
        self.charlm
            .score_right_context_gated(left_context, right_context, candidates, gate)
    }
}

/// Lifecycle state mirroring `docs/models/pure-rust-v2-engine.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResidentState {
    Disabled,
    Dormant,
    Loaded,
    Failed,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn inference_gate_aborts_on_cancel_and_expired_deadline() {
        let flag = Arc::new(AtomicBool::new(false));
        let gate = InferenceGate::from_cancel(Arc::clone(&flag));
        assert!(gate.check().is_ok());

        let tighter = gate.with_tighter_deadline(Instant::now() - Duration::from_millis(1));
        assert_eq!(tighter.check(), Err(NeuralError::DeadlineExceeded));

        flag.store(true, Ordering::Release);
        assert_eq!(gate.check(), Err(NeuralError::Cancelled));
        assert_eq!(tighter.check(), Err(NeuralError::Cancelled));

        let expired = InferenceGate::with_deadline(Instant::now() - Duration::from_millis(1));
        assert_eq!(expired.check(), Err(NeuralError::DeadlineExceeded));
    }

    #[test]
    fn assets_validate_headers_rejects_bad_magic() {
        let dir = std::env::temp_dir().join(format!("kaeru-assets-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(EXPLORER_FILENAME), b"BADMAGIC").unwrap();
        std::fs::write(dir.join(CHARLM_FILENAME), CHARLM_MAGIC).unwrap();
        let assets = NeuralAssets::from_dir(&dir);
        assert!(assets.validate_headers().is_err());

        std::fs::write(dir.join(EXPLORER_FILENAME), EXPLORER_MAGIC).unwrap();
        assets.validate_headers().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
