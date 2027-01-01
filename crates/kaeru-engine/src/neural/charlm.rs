//! Standalone Pure Rust 1-character causal Transformer LM (KRCLM001, FP32 & Q8) with Prefix-Trie scoring.
use super::{
    pool::{MatmulPool, MAX_CPU_THREADS},
    InferenceGate, NeuralCandidate, NeuralError,
};
use crate::lattice::{transition_cost, Node};
use ndarray::{s, Array2, ArrayView2};
use serde::Deserialize;
use std::{
    collections::HashMap,
    fs::File,
    io::{BufReader, Read},
    path::Path,
};

const PARALLEL_MIN_ROWS: usize = 256;
const PARALLEL_MIN_MACS: usize = 1_000_000;

#[derive(Clone, Copy)]
struct SendMutPtr(*mut f32);
impl SendMutPtr {
    #[inline]
    fn ptr(&self) -> *mut f32 {
        self.0
    }
}
// SAFETY: Used exclusively to write strictly disjoint `[r_start..r_end)` column slices per worker.
unsafe impl Send for SendMutPtr {}
unsafe impl Sync for SendMutPtr {}

fn shard_row_ranges(rows: usize, max_chunks: usize) -> Vec<(usize, usize)> {
    if rows == 0 || max_chunks <= 1 {
        return vec![(0, rows)];
    }
    // Align chunk size to 16 floats (64-byte cache line) to eliminate false sharing.
    let raw = rows.div_ceil(max_chunks);
    let step = raw.div_ceil(16) * 16;
    let mut ranges = Vec::with_capacity(max_chunks);
    let mut start = 0usize;
    while start < rows {
        let end = (start + step).min(rows);
        ranges.push((start, end));
        start = end;
    }
    ranges
}

pub const UNK_ID: usize = 1;
pub const SEP_R_ID: usize = 2;
pub const BOS_ID: usize = 3;
pub const SEP_Y_ID: usize = 3;
pub const MAX_LEFT_CONTEXT: usize = 32;
pub const MAX_READING_CTX: usize = 24;
pub const MAX_READING_LEN: usize = 128;
const RMS_EPS: f32 = 1e-6;
const ROPE_THETA: f32 = 10000.0;
const MAX_TENSOR_ELEMENTS: usize = 64 * 1024 * 1024;
const MAX_N_LAYERS: usize = 64;
const MAX_WINDOW_SIZE: usize = 4096;
const MAX_VOCAB_SIZE: usize = 65536;
const MAX_MODEL_DIM: usize = 16384;
const LM_HEAD_CHUNK_ROWS: usize = 16;

type TrieCandidatePaths = Vec<Vec<(usize, usize)>>;

fn read_exact_chunked(r: &mut impl Read, total: usize, label: &str) -> Result<Vec<u8>, String> {
    const CHUNK: usize = 64 * 1024;
    let mut out = Vec::with_capacity(total.min(CHUNK));
    let mut buf = [0u8; 8192];
    let mut remaining = total;
    while remaining > 0 {
        let want = remaining.min(buf.len());
        let n = r
            .read(&mut buf[..want])
            .map_err(|e| format!("Failed reading {label}: {e}"))?;
        if n == 0 {
            return Err(format!(
                "Truncated {label}: expected {total} bytes, got {}",
                out.len()
            ));
        }
        out.extend_from_slice(&buf[..n]);
        remaining -= n;
    }
    Ok(out)
}

/// Stream symmetric Q8 weights directly into a single `Vec<i8>` without allocating a duplicate
/// `Vec<u8>` buffer. `max_prealloc` bounds initial capacity to prevent OOM on truncated streams
/// while letting file-backed opens allocate exact tensor sizes in one shot (zero doubling).
fn read_exact_chunked_q8(
    r: &mut impl Read,
    total: usize,
    max_prealloc: usize,
    label: &str,
) -> Result<Vec<i8>, String> {
    let mut out = Vec::with_capacity(total.min(max_prealloc));
    let mut buf = [0u8; 8192];
    let mut remaining = total;
    while remaining > 0 {
        let want = remaining.min(buf.len());
        let n = r
            .read(&mut buf[..want])
            .map_err(|e| format!("Failed reading {label}: {e}"))?;
        if n == 0 {
            return Err(format!(
                "Truncated {label}: expected {total} bytes, got {}",
                out.len()
            ));
        }
        for &b in &buf[..n] {
            let v = b as i8;
            if v == i8::MIN {
                return Err(format!("Out-of-range symmetric q8 weight (-128) in {label}"));
            }
            out.push(v);
        }
        remaining -= n;
    }
    Ok(out)
}

/// Normalize hiragana (ぁ..ゖ) to katakana (ァ..ヶ), preserving katakana, ASCII, digits, and punctuation.
pub fn to_katakana(text: &str) -> String {
    text.chars()
        .map(|c| {
            if ('\u{3041}'..='\u{3096}').contains(&c) {
                char::from_u32(c as u32 + 0x60).unwrap_or(c)
            } else {
                c
            }
        })
        .collect()
}

#[derive(Debug, Clone, Deserialize)]
pub struct CharLmConfig {
    pub d_emb: usize,
    pub d_model: usize,
    pub n_layers: usize,
    pub n_q_heads: usize,
    pub n_kv_heads: usize,
    pub head_dim: usize,
    pub d_ff: usize,
    pub vocab_size: usize,
    pub window_size: usize,
}

#[derive(Deserialize)]
struct FileHeader {
    arm: String,
    cfg: CharLmConfig,
    lm_params: usize,
    quant: String,
    tensors: Vec<(String, Vec<usize>, String)>,
}

enum RawTensor {
    F32 {
        shape: Vec<usize>,
        data: Vec<f32>,
    },
    Q8 {
        shape: Vec<usize>,
        scales: Vec<f32>,
        data: Vec<i8>,
    },
    Q8Group32 {
        shape: Vec<usize>,
        scales: Vec<f32>,
        data: Vec<i8>,
    },
}

enum LinearWeight {
    /// Stored transposed as (in_dim, out_dim) contiguous for direct X.dot(&w_t).
    F32(Array2<f32>),
    /// Stored row-major (out_dim, in_dim) with per-row symmetric scales, values in [-127, 127].
    Q8 {
        rows: usize,
        cols: usize,
        scales: Vec<f32>,
        data: Vec<i8>,
    },
    /// Stored row-major (out_dim, in_dim) with 1 symmetric scale per 32 elements, values in [-127, 127].
    Q8Group32 {
        rows: usize,
        cols: usize,
        scales: Vec<f32>,
        bias: Vec<f32>,
        data: Vec<i8>,
    },
}

fn compute_q8_group32_bias(
    rows: usize,
    cols: usize,
    scales: &[f32],
    data: &[i8],
) -> Result<Vec<f32>, String> {
    // Only AVX-VNNI (`vpdpbusd` u8×i8 with +128 input bias) reads `w_bias`; skipping it on
    // aarch64 (macOS/iOS/Android) and non-VNNI x86_64 saves ~2 MiB of permanent dirty heap.
    #[cfg(target_arch = "x86_64")]
    let needs_bias = std::is_x86_feature_detected!("avxvnni")
        && std::is_x86_feature_detected!("avx2")
        && std::is_x86_feature_detected!("fma");
    #[cfg(not(target_arch = "x86_64"))]
    let needs_bias = false;
    if !needs_bias {
        if !scales.iter().all(|&s| (127.0_f32 * s).is_finite()) {
            return Err("Non-finite q8_32 scale value".into());
        }
        let _ = (rows, cols, data);
        return Ok(Vec::new());
    }

    let groups = cols / 32;
    let mut bias = vec![0.0_f32; rows * groups];
    for r in 0..rows {
        for g in 0..groups {
            let off = r * cols + g * 32;
            let sum: i32 = data[off..off + 32].iter().map(|&v| v as i32).sum();
            let val = -128.0_f32 * (sum as f32) * scales[r * groups + g];
            if !val.is_finite() {
                return Err("Non-finite q8_32 bias value".into());
            }
            bias[r * groups + g] = val;
        }
    }
    Ok(bias)
}

impl LinearWeight {
    fn from_raw(raw: RawTensor, expected_out: usize, expected_in: usize, name: &str) -> Result<Self, String> {
        match raw {
            RawTensor::F32 { shape, data } => {
                if shape != [expected_out, expected_in] {
                    return Err(format!("{name}: expected [{expected_out}, {expected_in}], got {shape:?}"));
                }
                let mat = Array2::from_shape_vec((expected_out, expected_in), data)
                    .map_err(|e| format!("{name}: {e}"))?;
                Ok(Self::F32(mat.t().as_standard_layout().into_owned()))
            }
            RawTensor::Q8 { shape, scales, data } => {
                if shape != [expected_out, expected_in] {
                    return Err(format!("{name}: expected [{expected_out}, {expected_in}], got {shape:?}"));
                }
                Ok(Self::Q8 {
                    rows: expected_out,
                    cols: expected_in,
                    scales,
                    data,
                })
            }
            RawTensor::Q8Group32 { shape, scales, data } => {
                if shape != [expected_out, expected_in] || !expected_in.is_multiple_of(32) {
                    return Err(format!("{name}: expected [{expected_out}, {expected_in}] (cols%32==0), got {shape:?}"));
                }
                let bias = compute_q8_group32_bias(expected_out, expected_in, &scales, &data)?;
                Ok(Self::Q8Group32 {
                    rows: expected_out,
                    cols: expected_in,
                    scales,
                    bias,
                    data,
                })
            }
        }
    }

    fn apply(&self, x: ArrayView2<f32>, pool: Option<&MatmulPool>) -> Array2<f32> {
        match self {
            Self::F32(w_t) => x.dot(w_t),
            Self::Q8 {
                rows,
                cols,
                scales,
                data,
            } => q8_matmul(x, *rows, *cols, scales, data, pool),
            Self::Q8Group32 {
                rows,
                cols,
                scales,
                bias,
                data,
            } => q8_group32_matmul(x, *rows, *cols, scales, bias, data, pool),
        }
    }
}

struct EmbeddingTable {
    vocab_size: usize,
    d_emb: usize,
    /// FP32 rows for F32 embeddings only (`None` for Q8/Q8Group32, where `gather()` dequantizes
    /// only the active batch rows on the fly — saving 8.0 MiB of dirty heap RAM on every OS).
    lookup: Option<Array2<f32>>,
    /// Linear weight for tied lm_head (F32 transposed or Q8 row-major).
    lm_head: LinearWeight,
}

impl EmbeddingTable {
    fn from_raw(raw: RawTensor, vocab_size: usize, d_emb: usize) -> Result<Self, String> {
        match raw {
            RawTensor::F32 { shape, data } => {
                if shape != [vocab_size, d_emb] {
                    return Err(format!("emb.weight: expected [{vocab_size}, {d_emb}], got {shape:?}"));
                }
                let lookup = Array2::from_shape_vec((vocab_size, d_emb), data)
                    .map_err(|e| format!("emb.weight: {e}"))?;
                let lm_head = LinearWeight::F32(lookup.t().as_standard_layout().into_owned());
                Ok(Self {
                    vocab_size,
                    d_emb,
                    lookup: Some(lookup),
                    lm_head,
                })
            }
            RawTensor::Q8 { shape, scales, data } => {
                if shape != [vocab_size, d_emb] {
                    return Err(format!("emb.weight: expected [{vocab_size}, {d_emb}], got {shape:?}"));
                }
                if !scales.iter().all(|&s| (127.0_f32 * s).is_finite()) {
                    return Err("Non-finite dequantized emb.weight".into());
                }
                let lm_head = LinearWeight::Q8 {
                    rows: vocab_size,
                    cols: d_emb,
                    scales,
                    data,
                };
                Ok(Self {
                    vocab_size,
                    d_emb,
                    lookup: None,
                    lm_head,
                })
            }
            RawTensor::Q8Group32 { shape, scales, data } => {
                if shape != [vocab_size, d_emb] || !d_emb.is_multiple_of(32) {
                    return Err(format!("emb.weight: expected [{vocab_size}, {d_emb}], got {shape:?}"));
                }
                if !scales.iter().all(|&s| (127.0_f32 * s).is_finite()) {
                    return Err("Non-finite dequantized q8_32 emb.weight".into());
                }
                let bias = compute_q8_group32_bias(vocab_size, d_emb, &scales, &data)?;
                let lm_head = LinearWeight::Q8Group32 {
                    rows: vocab_size,
                    cols: d_emb,
                    scales,
                    bias,
                    data,
                };
                Ok(Self {
                    vocab_size,
                    d_emb,
                    lookup: None,
                    lm_head,
                })
            }
        }
    }

    fn gather(&self, ids: &[usize]) -> Array2<f32> {
        let mut out = Array2::zeros((ids.len(), self.d_emb));
        match (&self.lookup, &self.lm_head) {
            (Some(lookup), _) => {
                for (i, &id) in ids.iter().enumerate() {
                    let clamped = if id < self.vocab_size { id } else { UNK_ID };
                    out.row_mut(i).assign(&lookup.row(clamped));
                }
            }
            (None, LinearWeight::Q8 { cols, scales, data, .. }) => {
                let out_sl = out.as_slice_mut().unwrap();
                for (i, &id) in ids.iter().enumerate() {
                    let clamped = if id < self.vocab_size { id } else { UNK_ID };
                    let s = scales[clamped];
                    let src = &data[clamped * cols..(clamped + 1) * cols];
                    let dst = &mut out_sl[i * cols..(i + 1) * cols];
                    for (d, &q) in dst.iter_mut().zip(src) {
                        *d = (q as f32) * s;
                    }
                }
            }
            (None, LinearWeight::Q8Group32 { cols, scales, data, .. }) => {
                let groups = cols / 32;
                let out_sl = out.as_slice_mut().unwrap();
                for (i, &id) in ids.iter().enumerate() {
                    let clamped = if id < self.vocab_size { id } else { UNK_ID };
                    let dst = &mut out_sl[i * cols..(i + 1) * cols];
                    let src = &data[clamped * cols..(clamped + 1) * cols];
                    for g in 0..groups {
                        let s = scales[clamped * groups + g];
                        let off = g * 32;
                        for k in 0..32 {
                            dst[off + k] = (src[off + k] as f32) * s;
                        }
                    }
                }
            }
            (None, LinearWeight::F32(_)) => unreachable!("F32 embedding always populates lookup"),
        }
        out
    }
}

struct Block {
    attn_norm: Vec<f32>,
    wq: LinearWeight,
    wk: LinearWeight,
    wv: LinearWeight,
    wo: LinearWeight,
    ff_norm: Vec<f32>,
    w_gate: LinearWeight,
    w_up: LinearWeight,
    w_down: LinearWeight,
}

pub struct CharLm {
    pub arm: String,
    pub quant: String,
    pub cfg: CharLmConfig,
    pub lm_params: usize,
    vocab: HashMap<char, usize>,
    emb: EmbeddingTable,
    proj_in: Option<LinearWeight>,
    blocks: Vec<Block>,
    final_norm: Vec<f32>,
    proj_out: Option<LinearWeight>,
    out_norm: Option<Vec<f32>>,
    rope_cos: Vec<f32>,
    rope_sin: Vec<f32>,
    rope_max_pos: usize,
    pool: Option<MatmulPool>,
}

impl CharLm {
    pub fn open(path: &Path, threads: usize) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
        let file_len = file
            .metadata()
            .map(|m| usize::try_from(m.len()).unwrap_or(64 * 1024))
            .unwrap_or(64 * 1024);
        Self::read_with_prealloc(BufReader::new(file), threads, file_len.max(64 * 1024))
    }

    pub fn read(r: impl Read, threads: usize) -> Result<Self, String> {
        Self::read_with_prealloc(r, threads, 64 * 1024)
    }

    fn read_with_prealloc(
        mut r: impl Read,
        threads: usize,
        max_prealloc: usize,
    ) -> Result<Self, String> {
        let mut magic = [0u8; 8];
        r.read_exact(&mut magic)
            .map_err(|e| format!("Missing CharLM magic: {e}"))?;
        if &magic != b"KRCLM001" {
            return Err("Invalid charlm.kclm magic (expected KRCLM001). Re-download Kaeru v2 model assets.".into());
        }
        let mut flag = [0u8; 1];
        r.read_exact(&mut flag)
            .map_err(|e| format!("Missing quant flag: {e}"))?;

        let mut vocab = HashMap::with_capacity(8188);
        for id in 4..8192 {
            let cp = read_u32(&mut r)?;
            let ch = char::from_u32(cp)
                .ok_or_else(|| format!("Invalid Unicode code point {cp} at vocab ID {id}"))?;
            if vocab.insert(ch, id).is_some() {
                return Err(format!("Duplicate character in CharLM vocab at ID {id}"));
            }
        }

        let header_len = read_u32(&mut r)? as usize;
        if header_len > 65536 {
            return Err(format!("Header length {header_len} exceeds 65536"));
        }
        let mut header_bytes = vec![0u8; header_len];
        r.read_exact(&mut header_bytes)
            .map_err(|e| format!("Truncated header: {e}"))?;
        let header: FileHeader =
            serde_json::from_slice(&header_bytes).map_err(|e| format!("Invalid JSON header: {e}"))?;
        let cfg = header.cfg;
        if cfg.d_emb == 0
            || cfg.d_emb > MAX_MODEL_DIM
            || cfg.d_model == 0
            || cfg.d_model > MAX_MODEL_DIM
            || cfg.d_ff == 0
            || cfg.d_ff > MAX_MODEL_DIM
            || cfg.n_layers == 0
            || cfg.n_layers > MAX_N_LAYERS
            || cfg.n_layers * 9 > header.tensors.len()
            || cfg.n_q_heads == 0
            || cfg.n_kv_heads == 0
            || cfg.head_dim == 0
            || !cfg.head_dim.is_multiple_of(2)
            || cfg.vocab_size < 4
            || cfg.vocab_size > MAX_VOCAB_SIZE
            || cfg.window_size == 0
            || cfg.window_size > MAX_WINDOW_SIZE
            || cfg.n_q_heads.checked_mul(cfg.head_dim) != Some(cfg.d_model)
            || !cfg.n_q_heads.is_multiple_of(cfg.n_kv_heads)
        {
            return Err(format!("Invalid attention/model config in charlm.kclm: {cfg:?}"));
        }

        let mut tensors = HashMap::with_capacity(header.tensors.len());
        for (name, shape, dtype) in header.tensors {
            let numel: usize = shape
                .iter()
                .try_fold(1usize, |a, &b| a.checked_mul(b))
                .filter(|&v| v > 0 && v <= MAX_TENSOR_ELEMENTS)
                .ok_or_else(|| format!("Invalid or oversized tensor shape {shape:?} for {name}"))?;
            let raw = match dtype.as_str() {
                "f32" => {
                    let bytes = numel
                        .checked_mul(4)
                        .ok_or_else(|| format!("Byte size overflow for {name}"))?;
                    let buf = read_exact_chunked(&mut r, bytes, &format!("f32 tensor {name}"))?;
                    let data: Vec<f32> = buf
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|&c| f32::from_le_bytes(c))
                        .collect();
                    if !data.iter().all(|v| v.is_finite()) {
                        return Err(format!("Non-finite values in tensor {name}"));
                    }
                    RawTensor::F32 { shape, data }
                }
                "q8" => {
                    if shape.len() != 2 {
                        return Err(format!("q8 tensor {name} must be 2D, got {shape:?}"));
                    }
                    let rows = shape[0];
                    let sbytes = rows
                        .checked_mul(4)
                        .ok_or_else(|| format!("Scale size overflow for {name}"))?;
                    let sbuf = read_exact_chunked(&mut r, sbytes, &format!("q8 scales {name}"))?;
                    let scales: Vec<f32> = sbuf
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|&c| f32::from_le_bytes(c))
                        .collect();
                    if !scales.iter().all(|v| v.is_finite()) {
                        return Err(format!("Non-finite scales in q8 tensor {name}"));
                    }
                    let data = read_exact_chunked_q8(
                        &mut r,
                        numel,
                        max_prealloc,
                        &format!("q8 data {name}"),
                    )?;
                    RawTensor::Q8 {
                        shape,
                        scales,
                        data,
                    }
                }
                "q8_32" => {
                    if shape.len() != 2 || !shape[1].is_multiple_of(32) {
                        return Err(format!("q8_32 tensor {name} must be 2D with cols%32==0, got {shape:?}"));
                    }
                    let n_scales = shape[0]
                        .checked_mul(shape[1] / 32)
                        .ok_or_else(|| format!("Scale count overflow for {name}"))?;
                    let sbytes = n_scales
                        .checked_mul(4)
                        .ok_or_else(|| format!("Scale size overflow for {name}"))?;
                    let sbuf = read_exact_chunked(&mut r, sbytes, &format!("q8_32 scales {name}"))?;
                    let scales: Vec<f32> = sbuf
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|&c| f32::from_le_bytes(c))
                        .collect();
                    if !scales.iter().all(|v| v.is_finite()) {
                        return Err(format!("Non-finite scales in q8_32 tensor {name}"));
                    }
                    let data = read_exact_chunked_q8(
                        &mut r,
                        numel,
                        max_prealloc,
                        &format!("q8_32 data {name}"),
                    )?;
                    RawTensor::Q8Group32 {
                        shape,
                        scales,
                        data,
                    }
                }
                other => return Err(format!("Unknown tensor dtype {other} for {name}")),
            };
            if tensors.insert(name.clone(), raw).is_some() {
                return Err(format!("Duplicate tensor {name}"));
            }
        }

        let mut trailing = [0u8; 1];
        if r.read(&mut trailing).map_err(|e| e.to_string())? != 0 {
            return Err("Unexpected trailing bytes in KRCLM001 file".into());
        }

        let take_vec = |tensors: &mut HashMap<String, RawTensor>,
                        name: &str,
                        len: usize|
         -> Result<Vec<f32>, String> {
            match tensors
                .remove(name)
                .ok_or_else(|| format!("Missing tensor {name}"))?
            {
                RawTensor::F32 { shape, data } if shape == [len] => Ok(data),
                _ => Err(format!("Expected 1D f32 tensor {name} of len {len}")),
            }
        };
        let take_lin = |tensors: &mut HashMap<String, RawTensor>,
                        name: &str,
                        out_dim: usize,
                        in_dim: usize|
         -> Result<LinearWeight, String> {
            let raw = tensors
                .remove(name)
                .ok_or_else(|| format!("Missing tensor {name}"))?;
            LinearWeight::from_raw(raw, out_dim, in_dim, name)
        };

        let emb = EmbeddingTable::from_raw(
            tensors
                .remove("emb.weight")
                .ok_or_else(|| "Missing emb.weight".to_string())?,
            cfg.vocab_size,
            cfg.d_emb,
        )?;
        let proj_in = if cfg.d_emb != cfg.d_model {
            Some(take_lin(&mut tensors, "proj_in.weight", cfg.d_model, cfg.d_emb)?)
        } else {
            None
        };
        let kv_dim = cfg.n_kv_heads * cfg.head_dim;
        let mut blocks = Vec::with_capacity(cfg.n_layers);
        for i in 0..cfg.n_layers {
            blocks.push(Block {
                attn_norm: take_vec(&mut tensors, &format!("blocks.{i}.attn_norm.weight"), cfg.d_model)?,
                wq: take_lin(&mut tensors, &format!("blocks.{i}.wq.weight"), cfg.d_model, cfg.d_model)?,
                wk: take_lin(&mut tensors, &format!("blocks.{i}.wk.weight"), kv_dim, cfg.d_model)?,
                wv: take_lin(&mut tensors, &format!("blocks.{i}.wv.weight"), kv_dim, cfg.d_model)?,
                wo: take_lin(&mut tensors, &format!("blocks.{i}.wo.weight"), cfg.d_model, cfg.d_model)?,
                ff_norm: take_vec(&mut tensors, &format!("blocks.{i}.ff_norm.weight"), cfg.d_model)?,
                w_gate: take_lin(&mut tensors, &format!("blocks.{i}.w_gate.weight"), cfg.d_ff, cfg.d_model)?,
                w_up: take_lin(&mut tensors, &format!("blocks.{i}.w_up.weight"), cfg.d_ff, cfg.d_model)?,
                w_down: take_lin(&mut tensors, &format!("blocks.{i}.w_down.weight"), cfg.d_model, cfg.d_ff)?,
            });
        }
        let final_norm = take_vec(&mut tensors, "final_norm.weight", cfg.d_model)?;
        let proj_out = if cfg.d_emb != cfg.d_model {
            Some(take_lin(&mut tensors, "proj_out.weight", cfg.d_emb, cfg.d_model)?)
        } else {
            None
        };
        let out_norm = if cfg.d_emb != cfg.d_model {
            Some(take_vec(&mut tensors, "out_norm.weight", cfg.d_emb)?)
        } else {
            None
        };
        if !tensors.is_empty() {
            return Err(format!("Unused tensors in KRCLM001: {:?}", tensors.keys().collect::<Vec<_>>()));
        }

        let rope_max_pos = 512;
        let half = cfg.head_dim / 2;
        let mut rope_cos = vec![0.0_f32; rope_max_pos * half];
        let mut rope_sin = vec![0.0_f32; rope_max_pos * half];
        let inv_freq: Vec<f32> = (0..half)
            .map(|k| 1.0 / ROPE_THETA.powf(k as f32 / half as f32))
            .collect();
        for p in 0..rope_max_pos {
            for k in 0..half {
                let angle = (p as f32) * inv_freq[k];
                rope_cos[p * half + k] = angle.cos();
                rope_sin[p * half + k] = angle.sin();
            }
        }

        Ok(Self {
            arm: header.arm,
            quant: header.quant,
            cfg,
            lm_params: header.lm_params,
            vocab,
            emb,
            proj_in,
            blocks,
            final_norm,
            proj_out,
            out_norm,
            rope_cos,
            rope_sin,
            rope_max_pos,
            pool: MatmulPool::new(threads),
        })
    }

    pub fn threads(&self) -> usize {
        self.pool.as_ref().map_or(1, MatmulPool::num_threads)
    }

    pub fn set_threads(&mut self, threads: usize) {
        let target = threads.clamp(1, MAX_CPU_THREADS);
        if self.threads() == target {
            return;
        }
        // Drop and join existing workers before spawning replacement threads.
        self.pool = None;
        self.pool = MatmulPool::new(target);
    }

    #[inline]
    pub fn id(&self, c: char) -> usize {
        self.vocab.get(&c).copied().unwrap_or(UNK_ID)
    }

    #[inline]
    pub fn vocab_id(&self, c: char) -> Option<usize> {
        self.vocab.get(&c).copied()
    }

    fn eval_candidate_trie_gated(
        &self,
        left_context: &str,
        candidates: &[&str],
        gate: &InferenceGate,
    ) -> Result<(CharLmSession<'_>, TrieCandidatePaths), NeuralError> {
        gate.check()?;
        let mut sess = self.new_session_gated(left_context, gate)?;
        let mut paths: Vec<Vec<(usize, usize)>> = Vec::with_capacity(candidates.len());
        let mut parents: Vec<usize> = Vec::new();
        for cand in candidates {
            let mut cur = sess.root_node();
            let mut steps = Vec::new();
            for ch in cand.chars() {
                let tok = self.id(ch);
                parents.push(cur);
                steps.push((cur, tok));
                cur = sess.ensure_child(cur, tok);
            }
            paths.push(steps);
        }
        if !parents.is_empty() {
            sess.ensure_log_probs_gated(&parents, gate)?;
        }
        Ok((sess, paths))
    }

    /// Score candidates with Mode 1 and return `(total_logp, min_char_logp)` per candidate.
    pub fn score_candidates_with_min_char_gated(
        &self,
        left_context: &str,
        candidates: &[&str],
        gate: &InferenceGate,
    ) -> Result<Vec<(f64, f32)>, NeuralError> {
        gate.check()?;
        if candidates.is_empty() {
            return Ok(Vec::new());
        }
        let (sess, paths) = self.eval_candidate_trie_gated(left_context, candidates, gate)?;
        let mut out = Vec::with_capacity(candidates.len());
        let base_steps = paths.first();
        for (ci, steps) in paths.iter().enumerate() {
            let lcp = if ci > 0 {
                base_steps.map_or(0, |base| {
                    base.iter()
                        .zip(steps.iter())
                        .take_while(|(a, b)| a.1 == b.1)
                        .count()
                })
            } else {
                0
            };
            let skip_bos_first = left_context.is_empty() && steps.len() > 1;
            let eval_start = if ci > 0 && lcp < steps.len() {
                lcp.max(usize::from(skip_bos_first))
            } else {
                usize::from(skip_bos_first)
            };
            let mut sum = 0.0_f64;
            let mut min_lp: Option<f32> = None;
            for (idx, &(p, tok)) in steps.iter().enumerate() {
                let lp = sess.log_prob(p, tok);
                sum += lp;
                if idx >= eval_start {
                    let lp32 = lp as f32;
                    min_lp = Some(match min_lp {
                        Some(cur) => cur.min(lp32),
                        None => lp32,
                    });
                }
            }
            let min_lp = min_lp.unwrap_or(0.0);
            if !sum.is_finite() || !min_lp.is_finite() {
                return Err(NeuralError::Model(
                    "CharLM produced a non-finite candidate score".into(),
                ));
            }
            out.push((sum, min_lp));
        }
        Ok(out)
    }

    /// Scores each candidate's internal continuation naturalness (mean log-prob per character).
    /// When `left_context` is empty and a candidate has >= 2 chars, excludes the cold-start
    /// `BOS -> char[0]` transition so short 3–4 char words (`新幹線`, `図書館`, `携帯電話`)
    /// are judged on internal coherence rather than first-character entropy.
    pub fn score_candidates_mean_continuation_gated(
        &self,
        left_context: &str,
        candidates: &[&str],
        gate: &InferenceGate,
    ) -> Result<Vec<f32>, NeuralError> {
        gate.check()?;
        if candidates.is_empty() {
            return Ok(Vec::new());
        }
        let (sess, paths) = self.eval_candidate_trie_gated(left_context, candidates, gate)?;
        let mut out = Vec::with_capacity(candidates.len());
        for steps in &paths {
            if steps.is_empty() {
                out.push(f32::NEG_INFINITY);
                continue;
            }
            let skip = usize::from(left_context.is_empty() && steps.len() > 1);
            let mut sum = 0.0_f64;
            for &(p, tok) in &steps[skip..] {
                sum += sess.log_prob(p, tok);
            }
            let denom = (steps.len() - skip).max(1) as f64;
            let mean = (sum / denom) as f32;
            if !mean.is_finite() {
                return Err(NeuralError::Model(
                    "CharLM produced a non-finite continuation score".into(),
                ));
            }
            out.push(mean);
        }
        Ok(out)
    }

    pub fn encode(&self, text: &str) -> Vec<usize> {
        text.chars().map(|c| self.id(c)).collect()
    }

    /// Score all candidate strings in one Prefix-Trie forward pass.
    /// If `skip_lcp` is true, omits `lm_head` on the longest common prefix of non-empty candidates.
    pub fn score_candidates(
        &self,
        left_context: &str,
        candidates: &[&str],
        skip_lcp: bool,
    ) -> Vec<f64> {
        self.score_candidates_gated(left_context, candidates, skip_lcp, &InferenceGate::none())
            .expect("ungated scoring cannot cancel")
    }

    pub fn score_candidates_gated(
        &self,
        left_context: &str,
        candidates: &[&str],
        skip_lcp: bool,
        gate: &InferenceGate,
    ) -> Result<Vec<f64>, NeuralError> {
        let mut ctx_ids: Vec<usize> = left_context
            .chars()
            .rev()
            .take(MAX_LEFT_CONTEXT)
            .map(|c| self.id(c))
            .collect();
        ctx_ids.reverse();
        let cand_ids: Vec<Vec<usize>> = candidates.iter().map(|s| self.encode(s)).collect();
        self.score_candidate_ids_with_prefix_gated(&ctx_ids, &cand_ids, skip_lcp, gate)
    }

    pub fn score_candidates_with_reading(
        &self,
        left_context: &str,
        reading: &str,
        candidates: &[&str],
        skip_lcp: bool,
    ) -> Vec<f64> {
        self.score_candidates_with_reading_gated(
            left_context,
            reading,
            candidates,
            skip_lcp,
            &InferenceGate::none(),
        )
        .expect("ungated scoring cannot cancel")
    }

    pub fn score_candidates_with_reading_gated(
        &self,
        left_context: &str,
        reading: &str,
        candidates: &[&str],
        skip_lcp: bool,
        gate: &InferenceGate,
    ) -> Result<Vec<f64>, NeuralError> {
        let prefix = self.build_reading_prefix_ids(left_context, reading);
        let cand_ids: Vec<Vec<usize>> = candidates.iter().map(|s| self.encode(s)).collect();
        self.score_candidate_ids_with_prefix_gated(&prefix, &cand_ids, skip_lcp, gate)
    }

    /// Score `log P(right_context[:24] | left_context + candidate)` for each candidate in ONE
    /// Batch Prefix-Trie pass, invoking `lm_head` only on the right-context suffix tokens.
    pub fn score_right_context_given_candidates(
        &self,
        left_context: &str,
        right_context: &str,
        candidates: &[&str],
    ) -> Vec<f64> {
        self.score_right_context_gated(
            left_context,
            right_context,
            candidates,
            &InferenceGate::none(),
        )
        .expect("ungated scoring cannot cancel")
    }

    pub fn score_right_context_gated(
        &self,
        left_context: &str,
        right_context: &str,
        candidates: &[&str],
        gate: &InferenceGate,
    ) -> Result<Vec<f64>, NeuralError> {
        gate.check()?;
        if candidates.is_empty() || right_context.is_empty() {
            return Ok(vec![0.0; candidates.len()]);
        }
        let mut ctx_ids: Vec<usize> = left_context
            .chars()
            .rev()
            .take(MAX_LEFT_CONTEXT)
            .map(|c| self.id(c))
            .collect();
        ctx_ids.reverse();
        let right_ids: Vec<usize> = right_context
            .chars()
            .take(MAX_LEFT_CONTEXT)
            .map(|c| self.id(c))
            .collect();
        if right_ids.is_empty() {
            return Ok(vec![0.0; candidates.len()]);
        }
        let cand_ids: Vec<Vec<usize>> = candidates.iter().map(|s| self.encode(s)).collect();

        let mut tokens: Vec<usize> = Vec::with_capacity(1 + ctx_ids.len() + 128);
        let mut parents: Vec<usize> = Vec::with_capacity(1 + ctx_ids.len() + 128);
        let mut depths: Vec<usize> = Vec::with_capacity(1 + ctx_ids.len() + 128);
        let mut children: Vec<HashMap<usize, usize>> = Vec::with_capacity(1 + ctx_ids.len() + 128);

        tokens.push(BOS_ID);
        parents.push(usize::MAX);
        depths.push(0);
        children.push(HashMap::new());
        for (idx, &tok) in ctx_ids.iter().enumerate() {
            tokens.push(tok);
            parents.push(idx);
            depths.push(idx + 1);
            children.push(HashMap::new());
        }
        let ctx_end = tokens.len() - 1;

        let mut right_steps: Vec<Vec<(usize, usize)>> = Vec::with_capacity(cand_ids.len());
        let last_r = right_ids.len() - 1;
        for cand in &cand_ids {
            let mut cur = ctx_end;
            for &tok in cand {
                cur = if let Some(&existing) = children[cur].get(&tok) {
                    existing
                } else {
                    let new_id = tokens.len();
                    children[cur].insert(tok, new_id);
                    tokens.push(tok);
                    parents.push(cur);
                    depths.push(depths[cur] + 1);
                    children.push(HashMap::new());
                    new_id
                };
            }
            let mut steps = Vec::with_capacity(right_ids.len());
            for (t, &tok) in right_ids.iter().enumerate() {
                steps.push((cur, tok));
                if t < last_r {
                    cur = if let Some(&existing) = children[cur].get(&tok) {
                        existing
                    } else {
                        let new_id = tokens.len();
                        children[cur].insert(tok, new_id);
                        tokens.push(tok);
                        parents.push(cur);
                        depths.push(depths[cur] + 1);
                        children.push(HashMap::new());
                        new_id
                    };
                }
            }
            right_steps.push(steps);
        }

        let mut parent_to_row = vec![usize::MAX; tokens.len()];
        let mut unique_parents = Vec::new();
        for steps in &right_steps {
            for &(p, _) in steps {
                if parent_to_row[p] == usize::MAX {
                    parent_to_row[p] = unique_parents.len();
                    unique_parents.push(p);
                }
            }
        }
        if unique_parents.is_empty() {
            return Ok(vec![0.0; candidates.len()]);
        }

        let h = self.forward_trie_gated(&tokens, &parents, &depths, gate)?;
        gate.check()?;
        let mut h_sel = Array2::zeros((unique_parents.len(), self.cfg.d_emb));
        for (row_idx, &node_idx) in unique_parents.iter().enumerate() {
            h_sel.row_mut(row_idx).assign(&h.row(node_idx));
        }
        let logits = self.apply_lm_head_gated(h_sel.view(), gate)?;

        let mut lse = vec![0.0_f64; unique_parents.len()];
        for (r, row) in logits.rows().into_iter().enumerate() {
            if r & 15 == 0 {
                gate.check()?;
            }
            let slice = row.as_slice().unwrap();
            let mut max_v = f32::NEG_INFINITY;
            for &v in slice {
                if v > max_v {
                    max_v = v;
                }
            }
            let cutoff = max_v - 20.0;
            let mut sum = 0.0_f64;
            for &v in slice {
                if v > cutoff {
                    sum += ((v - max_v) as f64).exp();
                }
            }
            let row_lse = (max_v as f64) + sum.ln();
            if !row_lse.is_finite() {
                return Err(NeuralError::Model(
                    "CharLM produced a non-finite logit in right-context scoring".into(),
                ));
            }
            lse[r] = row_lse;
        }

        let mut scores = Vec::with_capacity(candidates.len());
        for steps in &right_steps {
            let mut acc = 0.0_f64;
            for &(p, tok) in steps {
                let r = parent_to_row[p];
                let clamped = if tok < self.cfg.vocab_size { tok } else { UNK_ID };
                acc += (logits[[r, clamped]] as f64) - lse[r];
            }
            if !acc.is_finite() {
                return Err(NeuralError::Model(
                    "CharLM produced a non-finite right-context score".into(),
                ));
            }
            scores.push(acc);
        }
        Ok(scores)
    }

    pub fn score_candidate_ids(
        &self,
        left_context_ids: &[usize],
        candidates_ids: &[Vec<usize>],
        skip_lcp: bool,
    ) -> Vec<f64> {
        let ctx_start = left_context_ids.len().saturating_sub(MAX_LEFT_CONTEXT);
        let prefix = &left_context_ids[ctx_start..];
        self.score_candidate_ids_with_prefix(prefix, candidates_ids, skip_lcp)
    }

    fn build_reading_prefix_ids(&self, left_context: &str, reading: &str) -> Vec<usize> {
        let mut ctx_ids: Vec<usize> = left_context
            .chars()
            .rev()
            .take(MAX_READING_CTX)
            .map(|c| self.id(c))
            .collect();
        ctx_ids.reverse();
        let rd_kata = to_katakana(reading);
        let rd_ids: Vec<usize> = rd_kata
            .chars()
            .take(MAX_READING_LEN)
            .map(|c| self.id(c))
            .collect();
        let mut prefix = Vec::with_capacity(ctx_ids.len() + 1 + rd_ids.len() + 1);
        prefix.extend_from_slice(&ctx_ids);
        prefix.push(SEP_R_ID);
        prefix.extend_from_slice(&rd_ids);
        prefix.push(SEP_Y_ID);
        prefix
    }

    fn score_candidate_ids_with_prefix(
        &self,
        prefix: &[usize],
        candidates_ids: &[Vec<usize>],
        skip_lcp: bool,
    ) -> Vec<f64> {
        self.score_candidate_ids_with_prefix_gated(
            prefix,
            candidates_ids,
            skip_lcp,
            &InferenceGate::none(),
        )
        .expect("ungated scoring cannot cancel")
    }

    fn score_candidate_ids_with_prefix_gated(
        &self,
        prefix: &[usize],
        candidates_ids: &[Vec<usize>],
        skip_lcp: bool,
        gate: &InferenceGate,
    ) -> Result<Vec<f64>, NeuralError> {
        gate.check()?;
        if candidates_ids.is_empty() {
            return Ok(Vec::new());
        }
        let non_empty: Vec<&[usize]> = candidates_ids
            .iter()
            .filter(|c| !c.is_empty())
            .map(Vec::as_slice)
            .collect();
        if non_empty.is_empty() {
            return Ok(vec![0.0; candidates_ids.len()]);
        }

        let mut lcp = 0usize;
        if skip_lcp && non_empty.len() > 1 {
            let min_len = non_empty.iter().map(|c| c.len()).min().unwrap_or(0);
            while lcp < min_len && non_empty.iter().all(|c| c[lcp] == non_empty[0][lcp]) {
                lcp += 1;
            }
        }

        let mut tokens: Vec<usize> = Vec::with_capacity(1 + prefix.len() + 64);
        let mut parents: Vec<usize> = Vec::with_capacity(1 + prefix.len() + 64);
        let mut depths: Vec<usize> = Vec::with_capacity(1 + prefix.len() + 64);
        let mut children: Vec<HashMap<usize, usize>> = Vec::with_capacity(1 + prefix.len() + 64);

        tokens.push(BOS_ID);
        parents.push(usize::MAX);
        depths.push(0);
        children.push(HashMap::new());
        for (idx, &tok) in prefix.iter().enumerate() {
            tokens.push(tok);
            parents.push(idx);
            depths.push(idx + 1);
            children.push(HashMap::new());
        }
        let ctx_end = tokens.len() - 1;

        let mut cand_steps: Vec<Vec<(usize, usize)>> = Vec::with_capacity(candidates_ids.len());
        for cand in candidates_ids {
            if cand.is_empty() {
                cand_steps.push(Vec::new());
                continue;
            }
            let mut cur = ctx_end;
            let mut steps = Vec::with_capacity(cand.len().saturating_sub(lcp));
            let last_idx = cand.len() - 1;
            for (t, &tok) in cand.iter().enumerate() {
                if t >= lcp {
                    steps.push((cur, tok));
                }
                if t < last_idx {
                    let nxt = if let Some(&existing) = children[cur].get(&tok) {
                        existing
                    } else {
                        let new_id = tokens.len();
                        children[cur].insert(tok, new_id);
                        tokens.push(tok);
                        parents.push(cur);
                        depths.push(depths[cur] + 1);
                        children.push(HashMap::new());
                        new_id
                    };
                    cur = nxt;
                }
            }
            cand_steps.push(steps);
        }

        // Collect unique parent rows that actually need lm_head.
        let mut parent_to_row = vec![usize::MAX; tokens.len()];
        let mut unique_parents = Vec::new();
        for steps in &cand_steps {
            for &(p, _) in steps {
                if parent_to_row[p] == usize::MAX {
                    parent_to_row[p] = unique_parents.len();
                    unique_parents.push(p);
                }
            }
        }
        if unique_parents.is_empty() {
            return Ok(vec![0.0; candidates_ids.len()]);
        }

        let h = self.forward_trie_gated(&tokens, &parents, &depths, gate)?;
        gate.check()?;

        // Gather only the rows needed for lm_head.
        let mut h_sel = Array2::zeros((unique_parents.len(), self.cfg.d_emb));
        for (row_idx, &node_idx) in unique_parents.iter().enumerate() {
            h_sel.row_mut(row_idx).assign(&h.row(node_idx));
        }
        let logits = self.apply_lm_head_gated(h_sel.view(), gate)?;

        // Compute log_sum_exp per selected row once (skipping terms < max-20 whose exp < 2e-9).
        let mut lse = vec![0.0_f64; unique_parents.len()];
        for (r, row) in logits.rows().into_iter().enumerate() {
            if r & 15 == 0 {
                gate.check()?;
            }
            let slice = row.as_slice().unwrap();
            let mut max_v = f32::NEG_INFINITY;
            for &v in slice {
                if v > max_v {
                    max_v = v;
                }
            }
            let cutoff = max_v - 20.0;
            let mut sum = 0.0_f64;
            for &v in slice {
                if v > cutoff {
                    sum += ((v - max_v) as f64).exp();
                }
            }
            let row_lse = (max_v as f64) + sum.ln();
            if !row_lse.is_finite() {
                return Err(NeuralError::Model(
                    "CharLM produced a non-finite logit".into(),
                ));
            }
            lse[r] = row_lse;
        }

        let mut scores = Vec::with_capacity(candidates_ids.len());
        for steps in &cand_steps {
            let mut acc = 0.0_f64;
            for &(p, tok) in steps {
                let r = parent_to_row[p];
                let clamped = if tok < self.cfg.vocab_size { tok } else { UNK_ID };
                acc += (logits[[r, clamped]] as f64) - lse[r];
            }
            if !acc.is_finite() {
                return Err(NeuralError::Model(
                    "CharLM produced a non-finite candidate score".into(),
                ));
            }
            scores.push(acc);
        }
        Ok(scores)
    }

    fn apply_lm_head_gated(
        &self,
        h_sel: ArrayView2<f32>,
        gate: &InferenceGate,
    ) -> Result<Array2<f32>, NeuralError> {
        let total = h_sel.nrows();
        if total <= LM_HEAD_CHUNK_ROWS {
            gate.check()?;
            return Ok(self.emb.lm_head.apply(h_sel, self.pool.as_ref()));
        }
        let mut out = Array2::zeros((total, self.cfg.vocab_size));
        let mut start = 0usize;
        while start < total {
            gate.check()?;
            let end = (start + LM_HEAD_CHUNK_ROWS).min(total);
            let chunk = self
                .emb
                .lm_head
                .apply(h_sel.slice(s![start..end, ..]), self.pool.as_ref());
            out.slice_mut(s![start..end, ..]).assign(&chunk);
            start = end;
        }
        Ok(out)
    }

    pub fn new_session(&self, left_context: &str) -> CharLmSession<'_> {
        self.new_session_gated(left_context, &InferenceGate::none())
            .expect("ungated session cannot cancel")
    }

    pub fn new_session_gated(
        &self,
        left_context: &str,
        gate: &InferenceGate,
    ) -> Result<CharLmSession<'_>, NeuralError> {
        let mut ctx_ids: Vec<usize> = left_context
            .chars()
            .rev()
            .take(MAX_LEFT_CONTEXT)
            .map(|c| self.id(c))
            .collect();
        ctx_ids.reverse();
        self.new_session_prefix_ids_gated(&ctx_ids, gate)
    }

    pub fn new_session_ids(&self, left_context_ids: &[usize]) -> CharLmSession<'_> {
        let ctx_start = left_context_ids.len().saturating_sub(MAX_LEFT_CONTEXT);
        self.new_session_prefix_ids_gated(&left_context_ids[ctx_start..], &InferenceGate::none())
            .expect("ungated session cannot cancel")
    }

    fn new_session_prefix_ids_gated(
        &self,
        prefix: &[usize],
        gate: &InferenceGate,
    ) -> Result<CharLmSession<'_>, NeuralError> {
        gate.check()?;
        let n_layers = self.cfg.n_layers;
        let kv_dim = self.cfg.n_kv_heads * self.cfg.head_dim;
        let ctx_end = prefix.len();
        let mut sess = CharLmSession {
            lm: self,
            ctx_end,
            tokens: Vec::with_capacity(1 + prefix.len() + 128),
            parents: Vec::with_capacity(1 + prefix.len() + 128),
            depths: Vec::with_capacity(1 + prefix.len() + 128),
            children: Vec::with_capacity(1 + prefix.len() + 128),
            k_cache: vec![Vec::with_capacity((1 + prefix.len() + 128) * kv_dim); n_layers],
            v_cache: vec![Vec::with_capacity((1 + prefix.len() + 128) * kv_dim); n_layers],
            hidden_out: Vec::with_capacity((1 + prefix.len() + 128) * self.cfg.d_emb),
            log_probs: Vec::with_capacity(1 + prefix.len() + 128),
            evaluated: 0,
            lm_head_rows: 0,
        };
        sess.tokens.push(BOS_ID);
        sess.parents.push(usize::MAX);
        sess.depths.push(0);
        sess.children.push(HashMap::new());
        sess.log_probs.push(None);
        for (idx, &tok) in prefix.iter().enumerate() {
            sess.tokens.push(tok);
            sess.parents.push(idx);
            sess.depths.push(idx + 1);
            sess.children.push(HashMap::new());
            sess.log_probs.push(None);
        }
        sess.flush_gated(gate)?;
        Ok(sess)
    }

    fn forward_trie_gated(
        &self,
        tokens: &[usize],
        parents: &[usize],
        depths: &[usize],
        gate: &InferenceGate,
    ) -> Result<Array2<f32>, NeuralError> {
        gate.check()?;
        let n_nodes = tokens.len();
        let d_model = self.cfg.d_model;
        let n_q = self.cfg.n_q_heads;
        let n_kv = self.cfg.n_kv_heads;
        let head_dim = self.cfg.head_dim;
        let groups = n_q / n_kv;
        let window = self.cfg.window_size;
        let scale = 1.0 / (head_dim as f32).sqrt();

        // Precompute ancestor lists per node within sliding window W.
        let mut ancestors: Vec<Vec<usize>> = Vec::with_capacity(n_nodes);
        for u in 0..n_nodes {
            let mut list = Vec::with_capacity(depths[u].min(window) + 1);
            let mut v = u;
            let du = depths[u];
            while v != usize::MAX && (du - depths[v]) < window {
                list.push(v);
                v = parents[v];
            }
            ancestors.push(list);
        }

        let mut x = self.emb.gather(tokens);
        if let Some(proj) = &self.proj_in {
            x = proj.apply(x.view(), self.pool.as_ref());
        }

        let mut norm_buf = Array2::zeros((n_nodes, d_model));
        let mut attn_out = Array2::zeros((n_nodes, d_model));
        let mut probs = Vec::with_capacity(window.min(n_nodes));

        for block in &self.blocks {
            gate.check()?;
            rms_norm_into(x.view(), &block.attn_norm, &mut norm_buf);
            let mut q = block.wq.apply(norm_buf.view(), self.pool.as_ref());
            let mut k = block.wk.apply(norm_buf.view(), self.pool.as_ref());
            let v = block.wv.apply(norm_buf.view(), self.pool.as_ref());

            self.apply_rope_inplace(&mut q, depths, n_q);
            self.apply_rope_inplace(&mut k, depths, n_kv);

            let q_sl = q.as_slice().unwrap();
            let k_sl = k.as_slice().unwrap();
            let v_sl = v.as_slice().unwrap();
            let kv_stride = n_kv * head_dim;
            let out_sl = attn_out.as_slice_mut().unwrap();
            out_sl.fill(0.0);

            for (u, anc) in ancestors.iter().enumerate() {
                for qh in 0..n_q {
                    let kh = qh / groups;
                    let q_vec = &q_sl[u * d_model + qh * head_dim..u * d_model + (qh + 1) * head_dim];
                    probs.clear();
                    let mut peak = f32::NEG_INFINITY;
                    for &a in anc {
                        let k_vec = &k_sl[a * kv_stride + kh * head_dim..a * kv_stride + (kh + 1) * head_dim];
                        let s = dot_f32(q_vec, k_vec) * scale;
                        if s > peak {
                            peak = s;
                        }
                        probs.push(s);
                    }
                    let mut sum = 0.0_f32;
                    for p in &mut probs {
                        *p = (*p - peak).exp();
                        sum += *p;
                    }
                    let inv_sum = 1.0 / sum;
                    let o_vec = &mut out_sl[u * d_model + qh * head_dim..u * d_model + (qh + 1) * head_dim];
                    for (&a, &p) in anc.iter().zip(probs.iter()) {
                        let w = p * inv_sum;
                        let v_vec = &v_sl[a * kv_stride + kh * head_dim..a * kv_stride + (kh + 1) * head_dim];
                        for (dst, &val) in o_vec.iter_mut().zip(v_vec) {
                            *dst += w * val;
                        }
                    }
                }
            }

            let proj_o = block.wo.apply(attn_out.view(), self.pool.as_ref());
            x += &proj_o;
            gate.check()?;

            rms_norm_into(x.view(), &block.ff_norm, &mut norm_buf);
            let mut gate_buf = block.w_gate.apply(norm_buf.view(), self.pool.as_ref());
            let up = block.w_up.apply(norm_buf.view(), self.pool.as_ref());
            for (g, &u) in gate_buf.iter_mut().zip(up.iter()) {
                let sig = 1.0 / (1.0 + (-*g).exp());
                *g = (*g * sig) * u;
            }
            let down = block.w_down.apply(gate_buf.view(), self.pool.as_ref());
            x += &down;
        }

        rms_norm_into(x.view(), &self.final_norm, &mut norm_buf);
        let mut h = if let Some(proj) = &self.proj_out {
            proj.apply(norm_buf.view(), self.pool.as_ref())
        } else {
            norm_buf
        };
        if let Some(norm) = &self.out_norm {
            let mut out = Array2::zeros(h.raw_dim());
            rms_norm_into(h.view(), norm, &mut out);
            h = out;
        }
        Ok(h)
    }

    fn apply_rope_inplace(&self, mat: &mut Array2<f32>, depths: &[usize], n_heads: usize) {
        let head_dim = self.cfg.head_dim;
        let half = head_dim / 2;
        let stride = n_heads * head_dim;
        let sl = mat.as_slice_mut().unwrap();
        for (row_idx, &pos) in depths.iter().enumerate() {
            if pos < self.rope_max_pos {
                let cos = &self.rope_cos[pos * half..(pos + 1) * half];
                let sin = &self.rope_sin[pos * half..(pos + 1) * half];
                for h in 0..n_heads {
                    let base = row_idx * stride + h * head_dim;
                    for k in 0..half {
                        let x1 = sl[base + k];
                        let x2 = sl[base + half + k];
                        sl[base + k] = x1 * cos[k] - x2 * sin[k];
                        sl[base + half + k] = x1 * sin[k] + x2 * cos[k];
                    }
                }
            } else {
                for h in 0..n_heads {
                    let base = row_idx * stride + h * head_dim;
                    for k in 0..half {
                        let inv_freq = 1.0 / ROPE_THETA.powf(k as f32 / half as f32);
                        let angle = (pos as f32) * inv_freq;
                        let (s, c) = angle.sin_cos();
                        let x1 = sl[base + k];
                        let x2 = sl[base + half + k];
                        sl[base + k] = x1 * c - x2 * s;
                        sl[base + half + k] = x1 * s + x2 * c;
                    }
                }
            }
        }
    }
}

fn read_u32(r: &mut impl Read) -> Result<u32, String> {
    let mut bytes = [0u8; 4];
    r.read_exact(&mut bytes)
        .map_err(|e| format!("Truncated u32: {e}"))?;
    Ok(u32::from_le_bytes(bytes))
}

fn rms_norm_into(x: ArrayView2<f32>, weight: &[f32], out: &mut Array2<f32>) {
    let dim = weight.len();
    for (r, mut dst_row) in out.rows_mut().into_iter().enumerate() {
        let src = x.slice(s![r, ..]);
        let src_sl = src.as_slice().unwrap();
        let mut sum_sq = 0.0_f32;
        for &v in src_sl {
            sum_sq += v * v;
        }
        let inv = 1.0 / (sum_sq / (dim as f32) + RMS_EPS).sqrt();
        let dst_sl = dst_row.as_slice_mut().unwrap();
        for j in 0..dim {
            dst_sl[j] = src_sl[j] * inv * weight[j];
        }
    }
}

#[inline]
fn dot_f32(a: &[f32], b: &[f32]) -> f32 {
    let mut s0 = 0.0_f32;
    let mut s1 = 0.0_f32;
    let mut s2 = 0.0_f32;
    let mut s3 = 0.0_f32;
    let (ac, ar) = a.as_chunks::<4>();
    let (bc, br) = b.as_chunks::<4>();
    for (&[a0, a1, a2, a3], &[b0, b1, b2, b3]) in ac.iter().zip(bc) {
        s0 += a0 * b0;
        s1 += a1 * b1;
        s2 += a2 * b2;
        s3 += a3 * b3;
    }
    let mut sum = (s0 + s1) + (s2 + s3);
    for (&x, &y) in ar.iter().zip(br) {
        sum += x * y;
    }
    sum
}

/// Symmetric per-row int8 matmul: out[t, r] = sum_k x_q[t, k] * w_q[r, k] * (x_s[t] * w_s[r]).
fn q8_matmul(
    x: ArrayView2<f32>,
    rows: usize,
    cols: usize,
    w_scales: &[f32],
    w_data: &[i8],
    pool: Option<&MatmulPool>,
) -> Array2<f32> {
    let n_tokens = x.nrows();
    let mut x_q = vec![0_i8; n_tokens * cols];
    let mut x_scales = vec![0.0_f32; n_tokens];
    for t in 0..n_tokens {
        let row = x.row(t);
        let sl = row.as_slice().unwrap();
        let mut max_abs = 0.0_f32;
        for &v in sl {
            let av = v.abs();
            if av > max_abs {
                max_abs = av;
            }
        }
        let scale = if max_abs > 0.0 { max_abs / 127.0 } else { 1.0 };
        let inv = 1.0 / scale;
        x_scales[t] = scale;
        let dst = &mut x_q[t * cols..(t + 1) * cols];
        for (d, &v) in dst.iter_mut().zip(sl) {
            *d = (v * inv).round().clamp(-127.0, 127.0) as i8;
        }
    }

    let mut out = Array2::zeros((n_tokens, rows));
    let out_base = SendMutPtr(out.as_slice_mut().unwrap().as_mut_ptr());
    let run_range = |r0: usize, r1: usize| {
        let chunk_rows = r1 - r0;
        let ws = &w_scales[r0..r1];
        let wd = &w_data[r0 * cols..r1 * cols];
        // SAFETY: `[r0..r1)` are strictly disjoint across chunks and within `0..rows`.
        let out_ptr = unsafe { out_base.ptr().add(r0) };

        #[cfg(target_arch = "x86_64")]
        if cols.is_multiple_of(32) && std::is_x86_feature_detected!("avx2") {
            // SAFETY: AVX2 verified; all inputs in [-127, 127], cols % 32 == 0, disjoint columns.
            unsafe {
                q8_matmul_avx2(n_tokens, chunk_rows, cols, &x_scales, &x_q, ws, wd, out_ptr, rows);
            }
            return;
        }

        #[cfg(target_arch = "aarch64")]
        if cols.is_multiple_of(32) {
            if std::arch::is_aarch64_feature_detected!("dotprod") {
                // SAFETY: NEON + dotprod verified; cols % 32 == 0, disjoint columns.
                unsafe {
                    q8_matmul_neon_dotprod(n_tokens, chunk_rows, cols, &x_scales, &x_q, ws, wd, out_ptr, rows);
                }
                return;
            }
            // SAFETY: NEON is mandatory on aarch64; cols % 32 == 0, disjoint columns.
            unsafe {
                q8_matmul_neon(n_tokens, chunk_rows, cols, &x_scales, &x_q, ws, wd, out_ptr, rows);
            }
            return;
        }

        for t in 0..n_tokens {
            let xr = &x_q[t * cols..(t + 1) * cols];
            let xs = x_scales[t];
            for r in 0..chunk_rows {
                let wr = &wd[r * cols..(r + 1) * cols];
                let acc = dot_i8_scalar(xr, wr);
                // SAFETY: `t < n_tokens`, `r0 + r < rows`, disjoint across workers.
                unsafe {
                    *out_ptr.add(t * rows + r) = (acc as f32) * (xs * ws[r]);
                }
            }
        }
    };

    if let Some(p) = pool.filter(|_| {
        rows >= PARALLEL_MIN_ROWS
            && n_tokens.saturating_mul(rows).saturating_mul(cols) >= PARALLEL_MIN_MACS
    }) {
        let ranges = shard_row_ranges(rows, p.num_threads());
        p.parallel_for(ranges.len(), |ci| {
            let (r0, r1) = ranges[ci];
            run_range(r0, r1);
        });
    } else {
        run_range(0, rows);
    }
    out
}

#[inline]
fn dot_i8_scalar(a: &[i8], b: &[i8]) -> i32 {
    let mut sum = 0_i32;
    for (&x, &y) in a.iter().zip(b) {
        sum += (x as i32) * (y as i32);
    }
    sum
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn dot_i8_avx2(a: &[i8], b: &[i8]) -> i32 {
    use std::arch::x86_64::*;
    let ones = _mm256_set1_epi16(1);
    let mut acc = _mm256_setzero_si256();
    let mut i = 0usize;
    let n = a.len();
    while i < n {
        let va = _mm256_loadu_si256(a.as_ptr().add(i) as *const __m256i);
        let vb = _mm256_loadu_si256(b.as_ptr().add(i) as *const __m256i);
        // |a| (unsigned 0..127) and sign-flipped b (valid because a, b in [-127, 127], never -128).
        let abs_a = _mm256_sign_epi8(va, va);
        let sgn_b = _mm256_sign_epi8(vb, va);
        let prod16 = _mm256_maddubs_epi16(abs_a, sgn_b);
        let prod32 = _mm256_madd_epi16(prod16, ones);
        acc = _mm256_add_epi32(acc, prod32);
        i += 32;
    }
    let lo = _mm256_castsi256_si128(acc);
    let hi = _mm256_extracti128_si256(acc, 1);
    let sum128 = _mm_add_epi32(lo, hi);
    let shuf = _mm_shuffle_epi32(sum128, 0b01_00_11_10);
    let sum64 = _mm_add_epi32(sum128, shuf);
    let shuf2 = _mm_shuffle_epi32(sum64, 0b00_00_00_01);
    _mm_cvtsi128_si32(_mm_add_epi32(sum64, shuf2))
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[allow(clippy::too_many_arguments)]
unsafe fn q8_matmul_avx2(
    n_tokens: usize,
    rows: usize,
    cols: usize,
    x_scales: &[f32],
    x_q: &[i8],
    w_scales: &[f32],
    w_data: &[i8],
    out: *mut f32,
    out_stride: usize,
) {
    use std::arch::x86_64::*;
    let ones = _mm256_set1_epi16(1);
    // Process 4 tokens at once per weight row so each weight row is read from L2/L3 4x fewer times!
    let mut t = 0usize;
    while t + 4 <= n_tokens {
        let x0 = &x_q[t * cols..(t + 1) * cols];
        let x1 = &x_q[(t + 1) * cols..(t + 2) * cols];
        let x2 = &x_q[(t + 2) * cols..(t + 3) * cols];
        let x3 = &x_q[(t + 3) * cols..(t + 4) * cols];
        let s0 = x_scales[t];
        let s1 = x_scales[t + 1];
        let s2 = x_scales[t + 2];
        let s3 = x_scales[t + 3];
        for r in 0..rows {
            let wr = &w_data[r * cols..(r + 1) * cols];
            let mut a0 = _mm256_setzero_si256();
            let mut a1 = _mm256_setzero_si256();
            let mut a2 = _mm256_setzero_si256();
            let mut a3 = _mm256_setzero_si256();
            let mut k = 0usize;
            while k < cols {
                let vw = _mm256_loadu_si256(wr.as_ptr().add(k) as *const __m256i);
                let abs_w = _mm256_sign_epi8(vw, vw);

                let vx0 = _mm256_loadu_si256(x0.as_ptr().add(k) as *const __m256i);
                a0 = _mm256_add_epi32(a0, _mm256_madd_epi16(_mm256_maddubs_epi16(abs_w, _mm256_sign_epi8(vx0, vw)), ones));

                let vx1 = _mm256_loadu_si256(x1.as_ptr().add(k) as *const __m256i);
                a1 = _mm256_add_epi32(a1, _mm256_madd_epi16(_mm256_maddubs_epi16(abs_w, _mm256_sign_epi8(vx1, vw)), ones));

                let vx2 = _mm256_loadu_si256(x2.as_ptr().add(k) as *const __m256i);
                a2 = _mm256_add_epi32(a2, _mm256_madd_epi16(_mm256_maddubs_epi16(abs_w, _mm256_sign_epi8(vx2, vw)), ones));

                let vx3 = _mm256_loadu_si256(x3.as_ptr().add(k) as *const __m256i);
                a3 = _mm256_add_epi32(a3, _mm256_madd_epi16(_mm256_maddubs_epi16(abs_w, _mm256_sign_epi8(vx3, vw)), ones));

                k += 32;
            }
            let ws = w_scales[r];
            *out.add(t * out_stride + r) = (hsum_i32_avx2(a0) as f32) * (s0 * ws);
            *out.add((t + 1) * out_stride + r) = (hsum_i32_avx2(a1) as f32) * (s1 * ws);
            *out.add((t + 2) * out_stride + r) = (hsum_i32_avx2(a2) as f32) * (s2 * ws);
            *out.add((t + 3) * out_stride + r) = (hsum_i32_avx2(a3) as f32) * (s3 * ws);
        }
        t += 4;
    }
    while t < n_tokens {
        let xr = &x_q[t * cols..(t + 1) * cols];
        let xs = x_scales[t];
        for r in 0..rows {
            let wr = &w_data[r * cols..(r + 1) * cols];
            *out.add(t * out_stride + r) = (dot_i8_avx2(wr, xr) as f32) * (xs * w_scales[r]);
        }
        t += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn hsum_i32_avx2(v: std::arch::x86_64::__m256i) -> i32 {
    use std::arch::x86_64::*;
    let lo = _mm256_castsi256_si128(v);
    let hi = _mm256_extracti128_si256(v, 1);
    let sum128 = _mm_add_epi32(lo, hi);
    let shuf = _mm_shuffle_epi32(sum128, 0b01_00_11_10);
    let sum64 = _mm_add_epi32(sum128, shuf);
    let shuf2 = _mm_shuffle_epi32(sum64, 0b00_00_00_01);
    _mm_cvtsi128_si32(_mm_add_epi32(sum64, shuf2))
}

/// Symmetric group-32 int8 matmul (Q8_0): 1 f32 scale per 32 consecutive elements.
fn q8_group32_matmul(
    x: ArrayView2<f32>,
    rows: usize,
    cols: usize,
    w_scales: &[f32],
    w_bias: &[f32],
    w_data: &[i8],
    pool: Option<&MatmulPool>,
) -> Array2<f32> {
    let n_tokens = x.nrows();
    let groups = cols / 32;
    #[cfg(not(target_arch = "x86_64"))]
    let _ = w_bias;

    let use_pool = pool.filter(|_| {
        rows >= PARALLEL_MIN_ROWS
            && n_tokens.saturating_mul(rows).saturating_mul(cols) >= PARALLEL_MIN_MACS
    });

    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avxvnni")
        && std::is_x86_feature_detected!("avx2")
        && std::is_x86_feature_detected!("fma")
    {
        let mut x_u8 = vec![0_u8; n_tokens * cols];
        let mut x_scales = vec![0.0_f32; n_tokens * groups];
        for t in 0..n_tokens {
            let row = x.row(t);
            let sl = row.as_slice().unwrap();
            for g in 0..groups {
                let off = g * 32;
                let block = &sl[off..off + 32];
                let mut max_abs = 0.0_f32;
                for &v in block {
                    let av = v.abs();
                    if av > max_abs {
                        max_abs = av;
                    }
                }
                let scale = if max_abs > 0.0 { max_abs / 127.0 } else { 1.0 };
                let inv = 1.0 / scale;
                x_scales[t * groups + g] = scale;
                let dst = &mut x_u8[t * cols + off..t * cols + off + 32];
                for (d, &v) in dst.iter_mut().zip(block) {
                    let q = (v * inv).round().clamp(-127.0, 127.0) as i32;
                    *d = (q + 128) as u8;
                }
            }
        }
        let mut out = Array2::zeros((n_tokens, rows));
        let out_base = SendMutPtr(out.as_slice_mut().unwrap().as_mut_ptr());
        let run_vnni = |r0: usize, r1: usize| {
            let chunk_rows = r1 - r0;
            // SAFETY: AVX-VNNI + AVX2 + FMA verified; cols % 32 == 0; `[r0..r1)` disjoint.
            unsafe {
                q8_group32_matmul_avxvnni(
                    n_tokens,
                    chunk_rows,
                    cols,
                    groups,
                    &x_scales,
                    &x_u8,
                    &w_scales[r0 * groups..r1 * groups],
                    &w_bias[r0 * groups..r1 * groups],
                    &w_data[r0 * cols..r1 * cols],
                    out_base.ptr().add(r0),
                    rows,
                );
            }
        };
        if let Some(p) = use_pool {
            let ranges = shard_row_ranges(rows, p.num_threads());
            p.parallel_for(ranges.len(), |ci| {
                let (r0, r1) = ranges[ci];
                run_vnni(r0, r1);
            });
        } else {
            run_vnni(0, rows);
        }
        return out;
    }

    let mut x_q = vec![0_i8; n_tokens * cols];
    let mut x_scales = vec![0.0_f32; n_tokens * groups];
    for t in 0..n_tokens {
        let row = x.row(t);
        let sl = row.as_slice().unwrap();
        for g in 0..groups {
            let off = g * 32;
            let block = &sl[off..off + 32];
            let mut max_abs = 0.0_f32;
            for &v in block {
                let av = v.abs();
                if av > max_abs {
                    max_abs = av;
                }
            }
            let scale = if max_abs > 0.0 { max_abs / 127.0 } else { 1.0 };
            let inv = 1.0 / scale;
            x_scales[t * groups + g] = scale;
            let dst = &mut x_q[t * cols + off..t * cols + off + 32];
            for (d, &v) in dst.iter_mut().zip(block) {
                *d = (v * inv).round().clamp(-127.0, 127.0) as i8;
            }
        }
    }

    let mut out = Array2::zeros((n_tokens, rows));
    let out_base = SendMutPtr(out.as_slice_mut().unwrap().as_mut_ptr());
    let run_range = |r0: usize, r1: usize| {
        let chunk_rows = r1 - r0;
        let ws = &w_scales[r0 * groups..r1 * groups];
        let wd = &w_data[r0 * cols..r1 * cols];
        // SAFETY: `[r0..r1)` disjoint across chunks and within `0..rows`.
        let out_ptr = unsafe { out_base.ptr().add(r0) };

        #[cfg(target_arch = "x86_64")]
        if std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("fma") {
            // SAFETY: AVX2+FMA verified; cols % 32 == 0, all i8 in [-127, 127], disjoint columns.
            unsafe {
                q8_group32_matmul_avx2(
                    n_tokens, chunk_rows, cols, groups, &x_scales, &x_q, ws, wd, out_ptr, rows,
                );
            }
            return;
        }

        #[cfg(target_arch = "aarch64")]
        {
            if std::arch::is_aarch64_feature_detected!("dotprod") {
                // SAFETY: NEON + dotprod verified; cols == groups * 32, disjoint columns.
                unsafe {
                    q8_group32_matmul_neon_dotprod(
                        n_tokens, chunk_rows, cols, groups, &x_scales, &x_q, ws, wd, out_ptr, rows,
                    );
                }
                return;
            }
            // SAFETY: NEON is mandatory on aarch64; cols == groups * 32, disjoint columns.
            unsafe {
                q8_group32_matmul_neon(
                    n_tokens, chunk_rows, cols, groups, &x_scales, &x_q, ws, wd, out_ptr, rows,
                );
            }
            return;
        }

        #[cfg(not(target_arch = "aarch64"))]
        for t in 0..n_tokens {
            for r in 0..chunk_rows {
                let mut acc = 0.0_f32;
                for g in 0..groups {
                    let off = g * 32;
                    let xr = &x_q[t * cols + off..t * cols + off + 32];
                    let wr = &wd[r * cols + off..r * cols + off + 32];
                    let dot = dot_i8_scalar(xr, wr);
                    acc += (dot as f32) * (x_scales[t * groups + g] * ws[r * groups + g]);
                }
                // SAFETY: `t < n_tokens`, `r0 + r < rows`, disjoint across workers.
                unsafe {
                    *out_ptr.add(t * rows + r) = acc;
                }
            }
        }
    };

    if let Some(p) = use_pool {
        let ranges = shard_row_ranges(rows, p.num_threads());
        p.parallel_for(ranges.len(), |ci| {
            let (r0, r1) = ranges[ci];
            run_range(r0, r1);
        });
    } else {
        run_range(0, rows);
    }
    out
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma,avxvnni")]
#[allow(clippy::too_many_arguments)]
unsafe fn q8_group32_matmul_avxvnni(
    n_tokens: usize,
    rows: usize,
    cols: usize,
    groups: usize,
    x_scales: &[f32],
    x_u8: &[u8],
    w_scales: &[f32],
    w_bias: &[f32],
    w_data: &[i8],
    out: *mut f32,
    out_stride: usize,
) {
    use std::arch::x86_64::*;
    let zero_i = _mm256_setzero_si256();
    let mut t = 0usize;
    while t + 4 <= n_tokens {
        let x0 = x_u8.as_ptr().add(t * cols);
        let x1 = x_u8.as_ptr().add((t + 1) * cols);
        let x2 = x_u8.as_ptr().add((t + 2) * cols);
        let x3 = x_u8.as_ptr().add((t + 3) * cols);
        let xs0 = &x_scales[t * groups..(t + 1) * groups];
        let xs1 = &x_scales[(t + 1) * groups..(t + 2) * groups];
        let xs2 = &x_scales[(t + 2) * groups..(t + 3) * groups];
        let xs3 = &x_scales[(t + 3) * groups..(t + 4) * groups];

        let mut r = 0usize;
        while r + 3 <= rows {
            let wr0 = w_data.as_ptr().add(r * cols);
            let wr1 = w_data.as_ptr().add((r + 1) * cols);
            let wr2 = w_data.as_ptr().add((r + 2) * cols);
            let ws0 = &w_scales[r * groups..(r + 1) * groups];
            let ws1 = &w_scales[(r + 1) * groups..(r + 2) * groups];
            let ws2 = &w_scales[(r + 2) * groups..(r + 3) * groups];
            let wb0 = &w_bias[r * groups..(r + 1) * groups];
            let wb1 = &w_bias[(r + 1) * groups..(r + 2) * groups];
            let wb2 = &w_bias[(r + 2) * groups..(r + 3) * groups];

            let mut a00 = _mm256_setzero_ps();
            let mut a01 = _mm256_setzero_ps();
            let mut a02 = _mm256_setzero_ps();
            let mut a03 = _mm256_setzero_ps();
            let mut a10 = _mm256_setzero_ps();
            let mut a11 = _mm256_setzero_ps();
            let mut a12 = _mm256_setzero_ps();
            let mut a13 = _mm256_setzero_ps();
            let mut a20 = _mm256_setzero_ps();
            let mut a21 = _mm256_setzero_ps();
            let mut a22 = _mm256_setzero_ps();
            let mut a23 = _mm256_setzero_ps();
            let (mut b00, mut b01, mut b02, mut b03) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
            let (mut b10, mut b11, mut b12, mut b13) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
            let (mut b20, mut b21, mut b22, mut b23) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);

            for g in 0..groups {
                let k = g * 32;
                let vw0 = _mm256_loadu_si256(wr0.add(k) as *const __m256i);
                let vw1 = _mm256_loadu_si256(wr1.add(k) as *const __m256i);
                let vw2 = _mm256_loadu_si256(wr2.add(k) as *const __m256i);
                let (w0g, w1g, w2g) = (ws0[g], ws1[g], ws2[g]);
                let (c0g, c1g, c2g) = (wb0[g], wb1[g], wb2[g]);

                let vx0 = _mm256_loadu_si256(x0.add(k) as *const __m256i);
                let x0s = xs0[g];
                a00 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(_mm256_dpbusd_avx_epi32(zero_i, vx0, vw0)), _mm256_set1_ps(x0s * w0g), a00);
                a10 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(_mm256_dpbusd_avx_epi32(zero_i, vx0, vw1)), _mm256_set1_ps(x0s * w1g), a10);
                a20 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(_mm256_dpbusd_avx_epi32(zero_i, vx0, vw2)), _mm256_set1_ps(x0s * w2g), a20);
                b00 += x0s * c0g;
                b10 += x0s * c1g;
                b20 += x0s * c2g;

                let vx1 = _mm256_loadu_si256(x1.add(k) as *const __m256i);
                let x1s = xs1[g];
                a01 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(_mm256_dpbusd_avx_epi32(zero_i, vx1, vw0)), _mm256_set1_ps(x1s * w0g), a01);
                a11 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(_mm256_dpbusd_avx_epi32(zero_i, vx1, vw1)), _mm256_set1_ps(x1s * w1g), a11);
                a21 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(_mm256_dpbusd_avx_epi32(zero_i, vx1, vw2)), _mm256_set1_ps(x1s * w2g), a21);
                b01 += x1s * c0g;
                b11 += x1s * c1g;
                b21 += x1s * c2g;

                let vx2 = _mm256_loadu_si256(x2.add(k) as *const __m256i);
                let x2s = xs2[g];
                a02 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(_mm256_dpbusd_avx_epi32(zero_i, vx2, vw0)), _mm256_set1_ps(x2s * w0g), a02);
                a12 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(_mm256_dpbusd_avx_epi32(zero_i, vx2, vw1)), _mm256_set1_ps(x2s * w1g), a12);
                a22 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(_mm256_dpbusd_avx_epi32(zero_i, vx2, vw2)), _mm256_set1_ps(x2s * w2g), a22);
                b02 += x2s * c0g;
                b12 += x2s * c1g;
                b22 += x2s * c2g;

                let vx3 = _mm256_loadu_si256(x3.add(k) as *const __m256i);
                let x3s = xs3[g];
                a03 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(_mm256_dpbusd_avx_epi32(zero_i, vx3, vw0)), _mm256_set1_ps(x3s * w0g), a03);
                a13 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(_mm256_dpbusd_avx_epi32(zero_i, vx3, vw1)), _mm256_set1_ps(x3s * w1g), a13);
                a23 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(_mm256_dpbusd_avx_epi32(zero_i, vx3, vw2)), _mm256_set1_ps(x3s * w2g), a23);
                b03 += x3s * c0g;
                b13 += x3s * c1g;
                b23 += x3s * c2g;
            }
            *out.add(t * out_stride + r) = hsum_f32_avx2(a00) + b00;
            *out.add((t + 1) * out_stride + r) = hsum_f32_avx2(a01) + b01;
            *out.add((t + 2) * out_stride + r) = hsum_f32_avx2(a02) + b02;
            *out.add((t + 3) * out_stride + r) = hsum_f32_avx2(a03) + b03;
            *out.add(t * out_stride + r + 1) = hsum_f32_avx2(a10) + b10;
            *out.add((t + 1) * out_stride + r + 1) = hsum_f32_avx2(a11) + b11;
            *out.add((t + 2) * out_stride + r + 1) = hsum_f32_avx2(a12) + b12;
            *out.add((t + 3) * out_stride + r + 1) = hsum_f32_avx2(a13) + b13;
            *out.add(t * out_stride + r + 2) = hsum_f32_avx2(a20) + b20;
            *out.add((t + 1) * out_stride + r + 2) = hsum_f32_avx2(a21) + b21;
            *out.add((t + 2) * out_stride + r + 2) = hsum_f32_avx2(a22) + b22;
            *out.add((t + 3) * out_stride + r + 2) = hsum_f32_avx2(a23) + b23;
            r += 3;
        }
        while r < rows {
            let wr = w_data.as_ptr().add(r * cols);
            let ws = &w_scales[r * groups..(r + 1) * groups];
            let wb = &w_bias[r * groups..(r + 1) * groups];
            let mut a0 = _mm256_setzero_ps();
            let mut a1 = _mm256_setzero_ps();
            let mut a2 = _mm256_setzero_ps();
            let mut a3 = _mm256_setzero_ps();
            let (mut b0, mut b1, mut b2, mut b3) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
            for g in 0..groups {
                let k = g * 32;
                let vw = _mm256_loadu_si256(wr.add(k) as *const __m256i);
                let (wg, cg) = (ws[g], wb[g]);
                a0 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(_mm256_dpbusd_avx_epi32(zero_i, _mm256_loadu_si256(x0.add(k) as *const __m256i), vw)), _mm256_set1_ps(xs0[g] * wg), a0);
                a1 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(_mm256_dpbusd_avx_epi32(zero_i, _mm256_loadu_si256(x1.add(k) as *const __m256i), vw)), _mm256_set1_ps(xs1[g] * wg), a1);
                a2 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(_mm256_dpbusd_avx_epi32(zero_i, _mm256_loadu_si256(x2.add(k) as *const __m256i), vw)), _mm256_set1_ps(xs2[g] * wg), a2);
                a3 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(_mm256_dpbusd_avx_epi32(zero_i, _mm256_loadu_si256(x3.add(k) as *const __m256i), vw)), _mm256_set1_ps(xs3[g] * wg), a3);
                b0 += xs0[g] * cg;
                b1 += xs1[g] * cg;
                b2 += xs2[g] * cg;
                b3 += xs3[g] * cg;
            }
            *out.add(t * out_stride + r) = hsum_f32_avx2(a0) + b0;
            *out.add((t + 1) * out_stride + r) = hsum_f32_avx2(a1) + b1;
            *out.add((t + 2) * out_stride + r) = hsum_f32_avx2(a2) + b2;
            *out.add((t + 3) * out_stride + r) = hsum_f32_avx2(a3) + b3;
            r += 1;
        }
        t += 4;
    }
    while t < n_tokens {
        let xr = x_u8.as_ptr().add(t * cols);
        let xs = &x_scales[t * groups..(t + 1) * groups];
        let mut r = 0usize;
        while r + 4 <= rows {
            let wr0 = w_data.as_ptr().add(r * cols);
            let wr1 = w_data.as_ptr().add((r + 1) * cols);
            let wr2 = w_data.as_ptr().add((r + 2) * cols);
            let wr3 = w_data.as_ptr().add((r + 3) * cols);
            let ws0 = &w_scales[r * groups..(r + 1) * groups];
            let ws1 = &w_scales[(r + 1) * groups..(r + 2) * groups];
            let ws2 = &w_scales[(r + 2) * groups..(r + 3) * groups];
            let ws3 = &w_scales[(r + 3) * groups..(r + 4) * groups];
            let wb0 = &w_bias[r * groups..(r + 1) * groups];
            let wb1 = &w_bias[(r + 1) * groups..(r + 2) * groups];
            let wb2 = &w_bias[(r + 2) * groups..(r + 3) * groups];
            let wb3 = &w_bias[(r + 3) * groups..(r + 4) * groups];
            let mut a0 = _mm256_setzero_ps();
            let mut a1 = _mm256_setzero_ps();
            let mut a2 = _mm256_setzero_ps();
            let mut a3 = _mm256_setzero_ps();
            let (mut b0, mut b1, mut b2, mut b3) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
            for g in 0..groups {
                let k = g * 32;
                let xsg = xs[g];
                let vx = _mm256_loadu_si256(xr.add(k) as *const __m256i);
                a0 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(_mm256_dpbusd_avx_epi32(zero_i, vx, _mm256_loadu_si256(wr0.add(k) as *const __m256i))), _mm256_set1_ps(xsg * ws0[g]), a0);
                a1 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(_mm256_dpbusd_avx_epi32(zero_i, vx, _mm256_loadu_si256(wr1.add(k) as *const __m256i))), _mm256_set1_ps(xsg * ws1[g]), a1);
                a2 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(_mm256_dpbusd_avx_epi32(zero_i, vx, _mm256_loadu_si256(wr2.add(k) as *const __m256i))), _mm256_set1_ps(xsg * ws2[g]), a2);
                a3 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(_mm256_dpbusd_avx_epi32(zero_i, vx, _mm256_loadu_si256(wr3.add(k) as *const __m256i))), _mm256_set1_ps(xsg * ws3[g]), a3);
                b0 += xsg * wb0[g];
                b1 += xsg * wb1[g];
                b2 += xsg * wb2[g];
                b3 += xsg * wb3[g];
            }
            *out.add(t * out_stride + r) = hsum_f32_avx2(a0) + b0;
            *out.add(t * out_stride + r + 1) = hsum_f32_avx2(a1) + b1;
            *out.add(t * out_stride + r + 2) = hsum_f32_avx2(a2) + b2;
            *out.add(t * out_stride + r + 3) = hsum_f32_avx2(a3) + b3;
            r += 4;
        }
        while r < rows {
            let wr = w_data.as_ptr().add(r * cols);
            let ws = &w_scales[r * groups..(r + 1) * groups];
            let wb = &w_bias[r * groups..(r + 1) * groups];
            let mut acc = _mm256_setzero_ps();
            let mut b = 0.0_f32;
            for g in 0..groups {
                let k = g * 32;
                let vx = _mm256_loadu_si256(xr.add(k) as *const __m256i);
                let vw = _mm256_loadu_si256(wr.add(k) as *const __m256i);
                acc = _mm256_fmadd_ps(_mm256_cvtepi32_ps(_mm256_dpbusd_avx_epi32(zero_i, vx, vw)), _mm256_set1_ps(xs[g] * ws[g]), acc);
                b += xs[g] * wb[g];
            }
            *out.add(t * out_stride + r) = hsum_f32_avx2(acc) + b;
            r += 1;
        }
        t += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn hsum_f32_avx2(v: std::arch::x86_64::__m256) -> f32 {
    use std::arch::x86_64::*;
    let lo = _mm256_castps256_ps128(v);
    let hi = _mm256_extractf128_ps(v, 1);
    let s128 = _mm_add_ps(lo, hi);
    let shuf = _mm_movehdup_ps(s128);
    let s64 = _mm_add_ps(s128, shuf);
    let shuf2 = _mm_movehl_ps(shuf, s64);
    _mm_cvtss_f32(_mm_add_ss(s64, shuf2))
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
#[allow(clippy::too_many_arguments)]
unsafe fn q8_group32_matmul_avx2(
    n_tokens: usize,
    rows: usize,
    cols: usize,
    groups: usize,
    x_scales: &[f32],
    x_q: &[i8],
    w_scales: &[f32],
    w_data: &[i8],
    out: *mut f32,
    out_stride: usize,
) {
    use std::arch::x86_64::*;
    let ones = _mm256_set1_epi16(1);
    let mut t = 0usize;
    while t + 4 <= n_tokens {
        let x0 = x_q.as_ptr().add(t * cols);
        let x1 = x_q.as_ptr().add((t + 1) * cols);
        let x2 = x_q.as_ptr().add((t + 2) * cols);
        let x3 = x_q.as_ptr().add((t + 3) * cols);
        let xs0 = &x_scales[t * groups..(t + 1) * groups];
        let xs1 = &x_scales[(t + 1) * groups..(t + 2) * groups];
        let xs2 = &x_scales[(t + 2) * groups..(t + 3) * groups];
        let xs3 = &x_scales[(t + 3) * groups..(t + 4) * groups];

        let mut r = 0usize;
        while r + 2 <= rows {
            let wr0 = w_data.as_ptr().add(r * cols);
            let wr1 = w_data.as_ptr().add((r + 1) * cols);
            let ws0 = &w_scales[r * groups..(r + 1) * groups];
            let ws1 = &w_scales[(r + 1) * groups..(r + 2) * groups];
            let mut a00 = _mm256_setzero_ps();
            let mut a01 = _mm256_setzero_ps();
            let mut a02 = _mm256_setzero_ps();
            let mut a03 = _mm256_setzero_ps();
            let mut a10 = _mm256_setzero_ps();
            let mut a11 = _mm256_setzero_ps();
            let mut a12 = _mm256_setzero_ps();
            let mut a13 = _mm256_setzero_ps();

            for g in 0..groups {
                let k = g * 32;
                let vx0 = _mm256_loadu_si256(x0.add(k) as *const __m256i);
                let vx1 = _mm256_loadu_si256(x1.add(k) as *const __m256i);
                let vx2 = _mm256_loadu_si256(x2.add(k) as *const __m256i);
                let vx3 = _mm256_loadu_si256(x3.add(k) as *const __m256i);

                let vw0 = _mm256_loadu_si256(wr0.add(k) as *const __m256i);
                let aw0 = _mm256_sign_epi8(vw0, vw0);
                let w0g = ws0[g];
                let p00 = _mm256_madd_epi16(_mm256_maddubs_epi16(aw0, _mm256_sign_epi8(vx0, vw0)), ones);
                a00 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(p00), _mm256_set1_ps(xs0[g] * w0g), a00);
                let p01 = _mm256_madd_epi16(_mm256_maddubs_epi16(aw0, _mm256_sign_epi8(vx1, vw0)), ones);
                a01 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(p01), _mm256_set1_ps(xs1[g] * w0g), a01);
                let p02 = _mm256_madd_epi16(_mm256_maddubs_epi16(aw0, _mm256_sign_epi8(vx2, vw0)), ones);
                a02 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(p02), _mm256_set1_ps(xs2[g] * w0g), a02);
                let p03 = _mm256_madd_epi16(_mm256_maddubs_epi16(aw0, _mm256_sign_epi8(vx3, vw0)), ones);
                a03 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(p03), _mm256_set1_ps(xs3[g] * w0g), a03);

                let vw1 = _mm256_loadu_si256(wr1.add(k) as *const __m256i);
                let aw1 = _mm256_sign_epi8(vw1, vw1);
                let w1g = ws1[g];
                let p10 = _mm256_madd_epi16(_mm256_maddubs_epi16(aw1, _mm256_sign_epi8(vx0, vw1)), ones);
                a10 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(p10), _mm256_set1_ps(xs0[g] * w1g), a10);
                let p11 = _mm256_madd_epi16(_mm256_maddubs_epi16(aw1, _mm256_sign_epi8(vx1, vw1)), ones);
                a11 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(p11), _mm256_set1_ps(xs1[g] * w1g), a11);
                let p12 = _mm256_madd_epi16(_mm256_maddubs_epi16(aw1, _mm256_sign_epi8(vx2, vw1)), ones);
                a12 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(p12), _mm256_set1_ps(xs2[g] * w1g), a12);
                let p13 = _mm256_madd_epi16(_mm256_maddubs_epi16(aw1, _mm256_sign_epi8(vx3, vw1)), ones);
                a13 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(p13), _mm256_set1_ps(xs3[g] * w1g), a13);
            }
            *out.add(t * out_stride + r) = hsum_f32_avx2(a00);
            *out.add((t + 1) * out_stride + r) = hsum_f32_avx2(a01);
            *out.add((t + 2) * out_stride + r) = hsum_f32_avx2(a02);
            *out.add((t + 3) * out_stride + r) = hsum_f32_avx2(a03);
            *out.add(t * out_stride + r + 1) = hsum_f32_avx2(a10);
            *out.add((t + 1) * out_stride + r + 1) = hsum_f32_avx2(a11);
            *out.add((t + 2) * out_stride + r + 1) = hsum_f32_avx2(a12);
            *out.add((t + 3) * out_stride + r + 1) = hsum_f32_avx2(a13);
            r += 2;
        }
        while r < rows {
            let wr = w_data.as_ptr().add(r * cols);
            let ws = &w_scales[r * groups..(r + 1) * groups];
            let mut a0 = _mm256_setzero_ps();
            let mut a1 = _mm256_setzero_ps();
            let mut a2 = _mm256_setzero_ps();
            let mut a3 = _mm256_setzero_ps();
            for g in 0..groups {
                let k = g * 32;
                let wsg = ws[g];
                let vw = _mm256_loadu_si256(wr.add(k) as *const __m256i);
                let aw = _mm256_sign_epi8(vw, vw);
                let p0 = _mm256_madd_epi16(_mm256_maddubs_epi16(aw, _mm256_sign_epi8(_mm256_loadu_si256(x0.add(k) as *const __m256i), vw)), ones);
                a0 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(p0), _mm256_set1_ps(xs0[g] * wsg), a0);
                let p1 = _mm256_madd_epi16(_mm256_maddubs_epi16(aw, _mm256_sign_epi8(_mm256_loadu_si256(x1.add(k) as *const __m256i), vw)), ones);
                a1 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(p1), _mm256_set1_ps(xs1[g] * wsg), a1);
                let p2 = _mm256_madd_epi16(_mm256_maddubs_epi16(aw, _mm256_sign_epi8(_mm256_loadu_si256(x2.add(k) as *const __m256i), vw)), ones);
                a2 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(p2), _mm256_set1_ps(xs2[g] * wsg), a2);
                let p3 = _mm256_madd_epi16(_mm256_maddubs_epi16(aw, _mm256_sign_epi8(_mm256_loadu_si256(x3.add(k) as *const __m256i), vw)), ones);
                a3 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(p3), _mm256_set1_ps(xs3[g] * wsg), a3);
            }
            *out.add(t * out_stride + r) = hsum_f32_avx2(a0);
            *out.add((t + 1) * out_stride + r) = hsum_f32_avx2(a1);
            *out.add((t + 2) * out_stride + r) = hsum_f32_avx2(a2);
            *out.add((t + 3) * out_stride + r) = hsum_f32_avx2(a3);
            r += 1;
        }
        t += 4;
    }
    while t < n_tokens {
        let xr = x_q.as_ptr().add(t * cols);
        let xs = &x_scales[t * groups..(t + 1) * groups];
        let mut r = 0usize;
        while r + 4 <= rows {
            let wr0 = w_data.as_ptr().add(r * cols);
            let wr1 = w_data.as_ptr().add((r + 1) * cols);
            let wr2 = w_data.as_ptr().add((r + 2) * cols);
            let wr3 = w_data.as_ptr().add((r + 3) * cols);
            let ws0 = &w_scales[r * groups..(r + 1) * groups];
            let ws1 = &w_scales[(r + 1) * groups..(r + 2) * groups];
            let ws2 = &w_scales[(r + 2) * groups..(r + 3) * groups];
            let ws3 = &w_scales[(r + 3) * groups..(r + 4) * groups];
            let mut a0 = _mm256_setzero_ps();
            let mut a1 = _mm256_setzero_ps();
            let mut a2 = _mm256_setzero_ps();
            let mut a3 = _mm256_setzero_ps();
            for g in 0..groups {
                let k = g * 32;
                let xsg = xs[g];
                let vx = _mm256_loadu_si256(xr.add(k) as *const __m256i);
                let vw0 = _mm256_loadu_si256(wr0.add(k) as *const __m256i);
                let p0 = _mm256_madd_epi16(_mm256_maddubs_epi16(_mm256_sign_epi8(vw0, vw0), _mm256_sign_epi8(vx, vw0)), ones);
                a0 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(p0), _mm256_set1_ps(xsg * ws0[g]), a0);
                let vw1 = _mm256_loadu_si256(wr1.add(k) as *const __m256i);
                let p1 = _mm256_madd_epi16(_mm256_maddubs_epi16(_mm256_sign_epi8(vw1, vw1), _mm256_sign_epi8(vx, vw1)), ones);
                a1 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(p1), _mm256_set1_ps(xsg * ws1[g]), a1);
                let vw2 = _mm256_loadu_si256(wr2.add(k) as *const __m256i);
                let p2 = _mm256_madd_epi16(_mm256_maddubs_epi16(_mm256_sign_epi8(vw2, vw2), _mm256_sign_epi8(vx, vw2)), ones);
                a2 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(p2), _mm256_set1_ps(xsg * ws2[g]), a2);
                let vw3 = _mm256_loadu_si256(wr3.add(k) as *const __m256i);
                let p3 = _mm256_madd_epi16(_mm256_maddubs_epi16(_mm256_sign_epi8(vw3, vw3), _mm256_sign_epi8(vx, vw3)), ones);
                a3 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(p3), _mm256_set1_ps(xsg * ws3[g]), a3);
            }
            *out.add(t * out_stride + r) = hsum_f32_avx2(a0);
            *out.add(t * out_stride + r + 1) = hsum_f32_avx2(a1);
            *out.add(t * out_stride + r + 2) = hsum_f32_avx2(a2);
            *out.add(t * out_stride + r + 3) = hsum_f32_avx2(a3);
            r += 4;
        }
        while r < rows {
            let wr = w_data.as_ptr().add(r * cols);
            let ws = &w_scales[r * groups..(r + 1) * groups];
            let mut acc = _mm256_setzero_ps();
            for g in 0..groups {
                let k = g * 32;
                let vw = _mm256_loadu_si256(wr.add(k) as *const __m256i);
                let aw = _mm256_sign_epi8(vw, vw);
                let vx = _mm256_loadu_si256(xr.add(k) as *const __m256i);
                let p = _mm256_madd_epi16(_mm256_maddubs_epi16(aw, _mm256_sign_epi8(vx, vw)), ones);
                acc = _mm256_fmadd_ps(_mm256_cvtepi32_ps(p), _mm256_set1_ps(xs[g] * ws[g]), acc);
            }
            *out.add(t * out_stride + r) = hsum_f32_avx2(acc);
            r += 1;
        }
        t += 1;
    }
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
#[inline]
unsafe fn dot32_i8_neon(a: *const i8, b: *const i8) -> std::arch::aarch64::int32x4_t {
    use std::arch::aarch64::*;
    let a0 = vld1q_s8(a);
    let b0 = vld1q_s8(b);
    let a1 = vld1q_s8(a.add(16));
    let b1 = vld1q_s8(b.add(16));
    let p0 = vmull_s8(vget_low_s8(a0), vget_low_s8(b0));
    let p1 = vmull_high_s8(a0, b0);
    let p2 = vmull_s8(vget_low_s8(a1), vget_low_s8(b1));
    let p3 = vmull_high_s8(a1, b1);
    let s0 = vpadalq_s16(vpaddlq_s16(p0), p1);
    let s1 = vpadalq_s16(vpaddlq_s16(p2), p3);
    vaddq_s32(s0, s1)
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
#[allow(clippy::too_many_arguments)]
unsafe fn q8_matmul_neon(
    n_tokens: usize,
    rows: usize,
    cols: usize,
    x_scales: &[f32],
    x_q: &[i8],
    w_scales: &[f32],
    w_data: &[i8],
    out: *mut f32,
    out_stride: usize,
) {
    use std::arch::aarch64::*;
    let mut t = 0usize;
    while t + 4 <= n_tokens {
        let x0 = x_q.as_ptr().add(t * cols);
        let x1 = x_q.as_ptr().add((t + 1) * cols);
        let x2 = x_q.as_ptr().add((t + 2) * cols);
        let x3 = x_q.as_ptr().add((t + 3) * cols);
        let (s0, s1, s2, s3) = (x_scales[t], x_scales[t + 1], x_scales[t + 2], x_scales[t + 3]);
        for r in 0..rows {
            let wr = w_data.as_ptr().add(r * cols);
            let mut a0 = vdupq_n_s32(0);
            let mut a1 = vdupq_n_s32(0);
            let mut a2 = vdupq_n_s32(0);
            let mut a3 = vdupq_n_s32(0);
            let mut k = 0usize;
            while k < cols {
                a0 = vaddq_s32(a0, dot32_i8_neon(x0.add(k), wr.add(k)));
                a1 = vaddq_s32(a1, dot32_i8_neon(x1.add(k), wr.add(k)));
                a2 = vaddq_s32(a2, dot32_i8_neon(x2.add(k), wr.add(k)));
                a3 = vaddq_s32(a3, dot32_i8_neon(x3.add(k), wr.add(k)));
                k += 32;
            }
            let ws = w_scales[r];
            *out.add(t * out_stride + r) = (vaddvq_s32(a0) as f32) * (s0 * ws);
            *out.add((t + 1) * out_stride + r) = (vaddvq_s32(a1) as f32) * (s1 * ws);
            *out.add((t + 2) * out_stride + r) = (vaddvq_s32(a2) as f32) * (s2 * ws);
            *out.add((t + 3) * out_stride + r) = (vaddvq_s32(a3) as f32) * (s3 * ws);
        }
        t += 4;
    }
    while t < n_tokens {
        let xr = x_q.as_ptr().add(t * cols);
        let xs = x_scales[t];
        for r in 0..rows {
            let wr = w_data.as_ptr().add(r * cols);
            let mut acc = vdupq_n_s32(0);
            let mut k = 0usize;
            while k < cols {
                acc = vaddq_s32(acc, dot32_i8_neon(xr.add(k), wr.add(k)));
                k += 32;
            }
            *out.add(t * out_stride + r) = (vaddvq_s32(acc) as f32) * (xs * w_scales[r]);
        }
        t += 1;
    }
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon,dotprod")]
#[allow(clippy::too_many_arguments)]
unsafe fn q8_matmul_neon_dotprod(
    n_tokens: usize,
    rows: usize,
    cols: usize,
    x_scales: &[f32],
    x_q: &[i8],
    w_scales: &[f32],
    w_data: &[i8],
    out: *mut f32,
    out_stride: usize,
) {
    use std::arch::aarch64::*;
    let mut t = 0usize;
    while t + 4 <= n_tokens {
        let x0 = x_q.as_ptr().add(t * cols);
        let x1 = x_q.as_ptr().add((t + 1) * cols);
        let x2 = x_q.as_ptr().add((t + 2) * cols);
        let x3 = x_q.as_ptr().add((t + 3) * cols);
        let (s0, s1, s2, s3) = (x_scales[t], x_scales[t + 1], x_scales[t + 2], x_scales[t + 3]);
        for r in 0..rows {
            let wr = w_data.as_ptr().add(r * cols);
            let mut a0 = vdupq_n_s32(0);
            let mut a1 = vdupq_n_s32(0);
            let mut a2 = vdupq_n_s32(0);
            let mut a3 = vdupq_n_s32(0);
            let mut k = 0usize;
            while k < cols {
                let w0 = vld1q_s8(wr.add(k));
                let w1 = vld1q_s8(wr.add(k + 16));
                a0 = vdotq_s32(vdotq_s32(a0, vld1q_s8(x0.add(k)), w0), vld1q_s8(x0.add(k + 16)), w1);
                a1 = vdotq_s32(vdotq_s32(a1, vld1q_s8(x1.add(k)), w0), vld1q_s8(x1.add(k + 16)), w1);
                a2 = vdotq_s32(vdotq_s32(a2, vld1q_s8(x2.add(k)), w0), vld1q_s8(x2.add(k + 16)), w1);
                a3 = vdotq_s32(vdotq_s32(a3, vld1q_s8(x3.add(k)), w0), vld1q_s8(x3.add(k + 16)), w1);
                k += 32;
            }
            let ws = w_scales[r];
            *out.add(t * out_stride + r) = (vaddvq_s32(a0) as f32) * (s0 * ws);
            *out.add((t + 1) * out_stride + r) = (vaddvq_s32(a1) as f32) * (s1 * ws);
            *out.add((t + 2) * out_stride + r) = (vaddvq_s32(a2) as f32) * (s2 * ws);
            *out.add((t + 3) * out_stride + r) = (vaddvq_s32(a3) as f32) * (s3 * ws);
        }
        t += 4;
    }
    while t < n_tokens {
        let xr = x_q.as_ptr().add(t * cols);
        let xs = x_scales[t];
        for r in 0..rows {
            let wr = w_data.as_ptr().add(r * cols);
            let mut acc = vdupq_n_s32(0);
            let mut k = 0usize;
            while k < cols {
                acc = vdotq_s32(acc, vld1q_s8(xr.add(k)), vld1q_s8(wr.add(k)));
                acc = vdotq_s32(acc, vld1q_s8(xr.add(k + 16)), vld1q_s8(wr.add(k + 16)));
                k += 32;
            }
            *out.add(t * out_stride + r) = (vaddvq_s32(acc) as f32) * (xs * w_scales[r]);
        }
        t += 1;
    }
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
#[allow(clippy::too_many_arguments)]
unsafe fn q8_group32_matmul_neon(
    n_tokens: usize,
    rows: usize,
    cols: usize,
    groups: usize,
    x_scales: &[f32],
    x_q: &[i8],
    w_scales: &[f32],
    w_data: &[i8],
    out: *mut f32,
    out_stride: usize,
) {
    use std::arch::aarch64::*;
    let mut t = 0usize;
    while t + 4 <= n_tokens {
        let x0 = x_q.as_ptr().add(t * cols);
        let x1 = x_q.as_ptr().add((t + 1) * cols);
        let x2 = x_q.as_ptr().add((t + 2) * cols);
        let x3 = x_q.as_ptr().add((t + 3) * cols);
        let xs0 = &x_scales[t * groups..(t + 1) * groups];
        let xs1 = &x_scales[(t + 1) * groups..(t + 2) * groups];
        let xs2 = &x_scales[(t + 2) * groups..(t + 3) * groups];
        let xs3 = &x_scales[(t + 3) * groups..(t + 4) * groups];
        for r in 0..rows {
            let wr = w_data.as_ptr().add(r * cols);
            let ws = &w_scales[r * groups..(r + 1) * groups];
            let mut a0 = vdupq_n_f32(0.0);
            let mut a1 = vdupq_n_f32(0.0);
            let mut a2 = vdupq_n_f32(0.0);
            let mut a3 = vdupq_n_f32(0.0);
            for g in 0..groups {
                let k = g * 32;
                let wsg = ws[g];
                a0 = vfmaq_f32(a0, vcvtq_f32_s32(dot32_i8_neon(x0.add(k), wr.add(k))), vdupq_n_f32(xs0[g] * wsg));
                a1 = vfmaq_f32(a1, vcvtq_f32_s32(dot32_i8_neon(x1.add(k), wr.add(k))), vdupq_n_f32(xs1[g] * wsg));
                a2 = vfmaq_f32(a2, vcvtq_f32_s32(dot32_i8_neon(x2.add(k), wr.add(k))), vdupq_n_f32(xs2[g] * wsg));
                a3 = vfmaq_f32(a3, vcvtq_f32_s32(dot32_i8_neon(x3.add(k), wr.add(k))), vdupq_n_f32(xs3[g] * wsg));
            }
            *out.add(t * out_stride + r) = vaddvq_f32(a0);
            *out.add((t + 1) * out_stride + r) = vaddvq_f32(a1);
            *out.add((t + 2) * out_stride + r) = vaddvq_f32(a2);
            *out.add((t + 3) * out_stride + r) = vaddvq_f32(a3);
        }
        t += 4;
    }
    while t < n_tokens {
        let xr = x_q.as_ptr().add(t * cols);
        let xs = &x_scales[t * groups..(t + 1) * groups];
        for r in 0..rows {
            let wr = w_data.as_ptr().add(r * cols);
            let ws = &w_scales[r * groups..(r + 1) * groups];
            let mut acc = vdupq_n_f32(0.0);
            for g in 0..groups {
                let k = g * 32;
                acc = vfmaq_f32(acc, vcvtq_f32_s32(dot32_i8_neon(xr.add(k), wr.add(k))), vdupq_n_f32(xs[g] * ws[g]));
            }
            *out.add(t * out_stride + r) = vaddvq_f32(acc);
        }
        t += 1;
    }
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon,dotprod")]
#[allow(clippy::too_many_arguments)]
unsafe fn q8_group32_matmul_neon_dotprod(
    n_tokens: usize,
    rows: usize,
    cols: usize,
    groups: usize,
    x_scales: &[f32],
    x_q: &[i8],
    w_scales: &[f32],
    w_data: &[i8],
    out: *mut f32,
    out_stride: usize,
) {
    use std::arch::aarch64::*;
    let zero_i = vdupq_n_s32(0);
    let mut t = 0usize;
    while t + 4 <= n_tokens {
        let x0 = x_q.as_ptr().add(t * cols);
        let x1 = x_q.as_ptr().add((t + 1) * cols);
        let x2 = x_q.as_ptr().add((t + 2) * cols);
        let x3 = x_q.as_ptr().add((t + 3) * cols);
        let xs0 = &x_scales[t * groups..(t + 1) * groups];
        let xs1 = &x_scales[(t + 1) * groups..(t + 2) * groups];
        let xs2 = &x_scales[(t + 2) * groups..(t + 3) * groups];
        let xs3 = &x_scales[(t + 3) * groups..(t + 4) * groups];

        let mut r = 0usize;
        while r + 2 <= rows {
            let wr0 = w_data.as_ptr().add(r * cols);
            let wr1 = w_data.as_ptr().add((r + 1) * cols);
            let ws0 = &w_scales[r * groups..(r + 1) * groups];
            let ws1 = &w_scales[(r + 1) * groups..(r + 2) * groups];
            let mut a00 = vdupq_n_f32(0.0);
            let mut a01 = vdupq_n_f32(0.0);
            let mut a02 = vdupq_n_f32(0.0);
            let mut a03 = vdupq_n_f32(0.0);
            let mut a10 = vdupq_n_f32(0.0);
            let mut a11 = vdupq_n_f32(0.0);
            let mut a12 = vdupq_n_f32(0.0);
            let mut a13 = vdupq_n_f32(0.0);
            for g in 0..groups {
                let k = g * 32;
                let (vx0l, vx0h) = (vld1q_s8(x0.add(k)), vld1q_s8(x0.add(k + 16)));
                let (vx1l, vx1h) = (vld1q_s8(x1.add(k)), vld1q_s8(x1.add(k + 16)));
                let (vx2l, vx2h) = (vld1q_s8(x2.add(k)), vld1q_s8(x2.add(k + 16)));
                let (vx3l, vx3h) = (vld1q_s8(x3.add(k)), vld1q_s8(x3.add(k + 16)));

                let (vw0l, vw0h) = (vld1q_s8(wr0.add(k)), vld1q_s8(wr0.add(k + 16)));
                let w0g = ws0[g];
                a00 = vfmaq_f32(a00, vcvtq_f32_s32(vdotq_s32(vdotq_s32(zero_i, vx0l, vw0l), vx0h, vw0h)), vdupq_n_f32(xs0[g] * w0g));
                a01 = vfmaq_f32(a01, vcvtq_f32_s32(vdotq_s32(vdotq_s32(zero_i, vx1l, vw0l), vx1h, vw0h)), vdupq_n_f32(xs1[g] * w0g));
                a02 = vfmaq_f32(a02, vcvtq_f32_s32(vdotq_s32(vdotq_s32(zero_i, vx2l, vw0l), vx2h, vw0h)), vdupq_n_f32(xs2[g] * w0g));
                a03 = vfmaq_f32(a03, vcvtq_f32_s32(vdotq_s32(vdotq_s32(zero_i, vx3l, vw0l), vx3h, vw0h)), vdupq_n_f32(xs3[g] * w0g));

                let (vw1l, vw1h) = (vld1q_s8(wr1.add(k)), vld1q_s8(wr1.add(k + 16)));
                let w1g = ws1[g];
                a10 = vfmaq_f32(a10, vcvtq_f32_s32(vdotq_s32(vdotq_s32(zero_i, vx0l, vw1l), vx0h, vw1h)), vdupq_n_f32(xs0[g] * w1g));
                a11 = vfmaq_f32(a11, vcvtq_f32_s32(vdotq_s32(vdotq_s32(zero_i, vx1l, vw1l), vx1h, vw1h)), vdupq_n_f32(xs1[g] * w1g));
                a12 = vfmaq_f32(a12, vcvtq_f32_s32(vdotq_s32(vdotq_s32(zero_i, vx2l, vw1l), vx2h, vw1h)), vdupq_n_f32(xs2[g] * w1g));
                a13 = vfmaq_f32(a13, vcvtq_f32_s32(vdotq_s32(vdotq_s32(zero_i, vx3l, vw1l), vx3h, vw1h)), vdupq_n_f32(xs3[g] * w1g));
            }
            *out.add(t * out_stride + r) = vaddvq_f32(a00);
            *out.add((t + 1) * out_stride + r) = vaddvq_f32(a01);
            *out.add((t + 2) * out_stride + r) = vaddvq_f32(a02);
            *out.add((t + 3) * out_stride + r) = vaddvq_f32(a03);
            *out.add(t * out_stride + r + 1) = vaddvq_f32(a10);
            *out.add((t + 1) * out_stride + r + 1) = vaddvq_f32(a11);
            *out.add((t + 2) * out_stride + r + 1) = vaddvq_f32(a12);
            *out.add((t + 3) * out_stride + r + 1) = vaddvq_f32(a13);
            r += 2;
        }
        while r < rows {
            let wr = w_data.as_ptr().add(r * cols);
            let ws = &w_scales[r * groups..(r + 1) * groups];
            let mut a0 = vdupq_n_f32(0.0);
            let mut a1 = vdupq_n_f32(0.0);
            let mut a2 = vdupq_n_f32(0.0);
            let mut a3 = vdupq_n_f32(0.0);
            for g in 0..groups {
                let k = g * 32;
                let wsg = ws[g];
                let (vwl, vwh) = (vld1q_s8(wr.add(k)), vld1q_s8(wr.add(k + 16)));
                a0 = vfmaq_f32(a0, vcvtq_f32_s32(vdotq_s32(vdotq_s32(zero_i, vld1q_s8(x0.add(k)), vwl), vld1q_s8(x0.add(k + 16)), vwh)), vdupq_n_f32(xs0[g] * wsg));
                a1 = vfmaq_f32(a1, vcvtq_f32_s32(vdotq_s32(vdotq_s32(zero_i, vld1q_s8(x1.add(k)), vwl), vld1q_s8(x1.add(k + 16)), vwh)), vdupq_n_f32(xs1[g] * wsg));
                a2 = vfmaq_f32(a2, vcvtq_f32_s32(vdotq_s32(vdotq_s32(zero_i, vld1q_s8(x2.add(k)), vwl), vld1q_s8(x2.add(k + 16)), vwh)), vdupq_n_f32(xs2[g] * wsg));
                a3 = vfmaq_f32(a3, vcvtq_f32_s32(vdotq_s32(vdotq_s32(zero_i, vld1q_s8(x3.add(k)), vwl), vld1q_s8(x3.add(k + 16)), vwh)), vdupq_n_f32(xs3[g] * wsg));
            }
            *out.add(t * out_stride + r) = vaddvq_f32(a0);
            *out.add((t + 1) * out_stride + r) = vaddvq_f32(a1);
            *out.add((t + 2) * out_stride + r) = vaddvq_f32(a2);
            *out.add((t + 3) * out_stride + r) = vaddvq_f32(a3);
            r += 1;
        }
        t += 4;
    }
    while t < n_tokens {
        let xr = x_q.as_ptr().add(t * cols);
        let xs = &x_scales[t * groups..(t + 1) * groups];
        let mut r = 0usize;
        while r + 4 <= rows {
            let wr0 = w_data.as_ptr().add(r * cols);
            let wr1 = w_data.as_ptr().add((r + 1) * cols);
            let wr2 = w_data.as_ptr().add((r + 2) * cols);
            let wr3 = w_data.as_ptr().add((r + 3) * cols);
            let ws0 = &w_scales[r * groups..(r + 1) * groups];
            let ws1 = &w_scales[(r + 1) * groups..(r + 2) * groups];
            let ws2 = &w_scales[(r + 2) * groups..(r + 3) * groups];
            let ws3 = &w_scales[(r + 3) * groups..(r + 4) * groups];
            let mut a0 = vdupq_n_f32(0.0);
            let mut a1 = vdupq_n_f32(0.0);
            let mut a2 = vdupq_n_f32(0.0);
            let mut a3 = vdupq_n_f32(0.0);
            for g in 0..groups {
                let k = g * 32;
                let xsg = xs[g];
                let (vxl, vxh) = (vld1q_s8(xr.add(k)), vld1q_s8(xr.add(k + 16)));
                a0 = vfmaq_f32(a0, vcvtq_f32_s32(vdotq_s32(vdotq_s32(zero_i, vxl, vld1q_s8(wr0.add(k))), vxh, vld1q_s8(wr0.add(k + 16)))), vdupq_n_f32(xsg * ws0[g]));
                a1 = vfmaq_f32(a1, vcvtq_f32_s32(vdotq_s32(vdotq_s32(zero_i, vxl, vld1q_s8(wr1.add(k))), vxh, vld1q_s8(wr1.add(k + 16)))), vdupq_n_f32(xsg * ws1[g]));
                a2 = vfmaq_f32(a2, vcvtq_f32_s32(vdotq_s32(vdotq_s32(zero_i, vxl, vld1q_s8(wr2.add(k))), vxh, vld1q_s8(wr2.add(k + 16)))), vdupq_n_f32(xsg * ws2[g]));
                a3 = vfmaq_f32(a3, vcvtq_f32_s32(vdotq_s32(vdotq_s32(zero_i, vxl, vld1q_s8(wr3.add(k))), vxh, vld1q_s8(wr3.add(k + 16)))), vdupq_n_f32(xsg * ws3[g]));
            }
            *out.add(t * out_stride + r) = vaddvq_f32(a0);
            *out.add(t * out_stride + r + 1) = vaddvq_f32(a1);
            *out.add(t * out_stride + r + 2) = vaddvq_f32(a2);
            *out.add(t * out_stride + r + 3) = vaddvq_f32(a3);
            r += 4;
        }
        while r < rows {
            let wr = w_data.as_ptr().add(r * cols);
            let ws = &w_scales[r * groups..(r + 1) * groups];
            let mut acc = vdupq_n_f32(0.0);
            for g in 0..groups {
                let k = g * 32;
                let (vxl, vxh) = (vld1q_s8(xr.add(k)), vld1q_s8(xr.add(k + 16)));
                acc = vfmaq_f32(acc, vcvtq_f32_s32(vdotq_s32(vdotq_s32(zero_i, vxl, vld1q_s8(wr.add(k))), vxh, vld1q_s8(wr.add(k + 16)))), vdupq_n_f32(xs[g] * ws[g]));
            }
            *out.add(t * out_stride + r) = vaddvq_f32(acc);
            r += 1;
        }
        t += 1;
    }
}

/// Incremental KV-cache Prefix-Trie session for Pinch-Point Local-CharLM decoding.
pub struct CharLmSession<'a> {
    lm: &'a CharLm,
    ctx_end: usize,
    tokens: Vec<usize>,
    parents: Vec<usize>,
    depths: Vec<usize>,
    children: Vec<HashMap<usize, usize>>,
    k_cache: Vec<Vec<f32>>,
    v_cache: Vec<Vec<f32>>,
    hidden_out: Vec<f32>,
    log_probs: Vec<Option<Vec<f32>>>,
    evaluated: usize,
    lm_head_rows: usize,
}

impl<'a> CharLmSession<'a> {
    pub fn root_node(&self) -> usize {
        self.ctx_end
    }

    pub fn nodes_evaluated(&self) -> usize {
        self.evaluated
    }

    pub fn lm_head_rows(&self) -> usize {
        self.lm_head_rows
    }

    pub fn ensure_child(&mut self, parent: usize, tok: usize) -> usize {
        let clamped = if tok < self.lm.cfg.vocab_size { tok } else { UNK_ID };
        if let Some(&existing) = self.children[parent].get(&clamped) {
            return existing;
        }
        let id = self.tokens.len();
        self.children[parent].insert(clamped, id);
        self.tokens.push(clamped);
        self.parents.push(parent);
        self.depths.push(self.depths[parent] + 1);
        self.children.push(HashMap::new());
        self.log_probs.push(None);
        id
    }

    /// Evaluate all pending (newly added) Trie nodes in one batched forward pass, updating KV cache.
    pub fn flush(&mut self) {
        self.flush_gated(&InferenceGate::none())
            .expect("ungated flush cannot cancel");
    }

    pub fn flush_gated(&mut self, gate: &InferenceGate) -> Result<(), NeuralError> {
        gate.check()?;
        let start = self.evaluated;
        let end = self.tokens.len();
        if start >= end {
            return Ok(());
        }
        let m = end - start;
        let d_model = self.lm.cfg.d_model;
        let d_emb = self.lm.cfg.d_emb;
        let n_q = self.lm.cfg.n_q_heads;
        let n_kv = self.lm.cfg.n_kv_heads;
        let head_dim = self.lm.cfg.head_dim;
        let kv_stride = n_kv * head_dim;
        let groups = n_q / n_kv;
        let window = self.lm.cfg.window_size;
        let scale = 1.0 / (head_dim as f32).sqrt();

        // Precompute ancestor lists for the new nodes only.
        let mut ancestors: Vec<Vec<usize>> = Vec::with_capacity(m);
        for u in start..end {
            let mut list = Vec::with_capacity(self.depths[u].min(window) + 1);
            let mut v = u;
            let du = self.depths[u];
            while v != usize::MAX && (du - self.depths[v]) < window {
                list.push(v);
                v = self.parents[v];
            }
            ancestors.push(list);
        }

        let new_tokens = &self.tokens[start..end];
        let new_depths = &self.depths[start..end];
        let mut x = self.lm.emb.gather(new_tokens);
        if let Some(proj) = &self.lm.proj_in {
            x = proj.apply(x.view(), self.lm.pool.as_ref());
        }

        let mut norm_buf = Array2::zeros((m, d_model));
        let mut attn_out = Array2::zeros((m, d_model));
        let mut probs = Vec::with_capacity(window.min(end));

        for (layer_idx, block) in self.lm.blocks.iter().enumerate() {
            if let Err(err) = gate.check() {
                for prev in 0..layer_idx {
                    self.k_cache[prev].truncate(start * kv_stride);
                    self.v_cache[prev].truncate(start * kv_stride);
                }
                return Err(err);
            }
            rms_norm_into(x.view(), &block.attn_norm, &mut norm_buf);
            let mut q = block.wq.apply(norm_buf.view(), self.lm.pool.as_ref());
            let mut k = block.wk.apply(norm_buf.view(), self.lm.pool.as_ref());
            let v = block.wv.apply(norm_buf.view(), self.lm.pool.as_ref());

            self.lm.apply_rope_inplace(&mut q, new_depths, n_q);
            self.lm.apply_rope_inplace(&mut k, new_depths, n_kv);

            // Append new K, V rows into layer KV cache before attending so new ancestors are visible.
            self.k_cache[layer_idx].extend_from_slice(k.as_slice().unwrap());
            self.v_cache[layer_idx].extend_from_slice(v.as_slice().unwrap());

            let q_sl = q.as_slice().unwrap();
            let k_all = &self.k_cache[layer_idx];
            let v_all = &self.v_cache[layer_idx];
            let out_sl = attn_out.as_slice_mut().unwrap();
            out_sl.fill(0.0);

            for (local_u, anc) in ancestors.iter().enumerate() {
                for qh in 0..n_q {
                    let kh = qh / groups;
                    let q_vec =
                        &q_sl[local_u * d_model + qh * head_dim..local_u * d_model + (qh + 1) * head_dim];
                    probs.clear();
                    let mut peak = f32::NEG_INFINITY;
                    for &a in anc {
                        let k_vec = &k_all[a * kv_stride + kh * head_dim..a * kv_stride + (kh + 1) * head_dim];
                        let s = dot_f32(q_vec, k_vec) * scale;
                        if s > peak {
                            peak = s;
                        }
                        probs.push(s);
                    }
                    let mut sum = 0.0_f32;
                    for p in &mut probs {
                        *p = (*p - peak).exp();
                        sum += *p;
                    }
                    let inv_sum = 1.0 / sum;
                    let o_vec =
                        &mut out_sl[local_u * d_model + qh * head_dim..local_u * d_model + (qh + 1) * head_dim];
                    for (&a, &p) in anc.iter().zip(probs.iter()) {
                        let w = p * inv_sum;
                        let v_vec = &v_all[a * kv_stride + kh * head_dim..a * kv_stride + (kh + 1) * head_dim];
                        for (dst, &val) in o_vec.iter_mut().zip(v_vec) {
                            *dst += w * val;
                        }
                    }
                }
            }

            let proj_o = block.wo.apply(attn_out.view(), self.lm.pool.as_ref());
            x += &proj_o;
            if let Err(err) = gate.check() {
                for prev in 0..=layer_idx {
                    self.k_cache[prev].truncate(start * kv_stride);
                    self.v_cache[prev].truncate(start * kv_stride);
                }
                return Err(err);
            }

            rms_norm_into(x.view(), &block.ff_norm, &mut norm_buf);
            let mut gate_buf = block.w_gate.apply(norm_buf.view(), self.lm.pool.as_ref());
            let up = block.w_up.apply(norm_buf.view(), self.lm.pool.as_ref());
            for (g, &u) in gate_buf.iter_mut().zip(up.iter()) {
                let sig = 1.0 / (1.0 + (-*g).exp());
                *g = (*g * sig) * u;
            }
            let down = block.w_down.apply(gate_buf.view(), self.lm.pool.as_ref());
            x += &down;
        }

        rms_norm_into(x.view(), &self.lm.final_norm, &mut norm_buf);
        let mut h = if let Some(proj) = &self.lm.proj_out {
            proj.apply(norm_buf.view(), self.lm.pool.as_ref())
        } else {
            norm_buf
        };
        if let Some(norm) = &self.lm.out_norm {
            let mut out = Array2::zeros(h.raw_dim());
            rms_norm_into(h.view(), norm, &mut out);
            h = out;
        }
        debug_assert_eq!(h.ncols(), d_emb);
        self.hidden_out.extend_from_slice(h.as_slice().unwrap());
        self.evaluated = end;
        Ok(())
    }

    /// Ensure cached log-probabilities over vocab exist for all specified node IDs.
    pub fn ensure_log_probs(&mut self, nodes: &[usize]) {
        self.ensure_log_probs_gated(nodes, &InferenceGate::none())
            .expect("ungated ensure_log_probs cannot cancel");
    }

    pub fn ensure_log_probs_gated(
        &mut self,
        nodes: &[usize],
        gate: &InferenceGate,
    ) -> Result<(), NeuralError> {
        self.flush_gated(gate)?;
        gate.check()?;
        let mut missing = Vec::new();
        for &u in nodes {
            if self.log_probs[u].is_none() && !missing.contains(&u) {
                missing.push(u);
            }
        }
        if missing.is_empty() {
            return Ok(());
        }
        let d_emb = self.lm.cfg.d_emb;
        let vocab = self.lm.cfg.vocab_size;
        let mut h_sel = Array2::zeros((missing.len(), d_emb));
        for (r, &u) in missing.iter().enumerate() {
            let src = &self.hidden_out[u * d_emb..(u + 1) * d_emb];
            h_sel.row_mut(r).as_slice_mut().unwrap().copy_from_slice(src);
        }
        let logits = self.lm.apply_lm_head_gated(h_sel.view(), gate)?;
        self.lm_head_rows += missing.len();
        for (r, &u) in missing.iter().enumerate() {
            if r & 15 == 0 {
                gate.check()?;
            }
            let row = logits.row(r);
            let slice = row.as_slice().unwrap();
            let mut max_v = f32::NEG_INFINITY;
            for &v in slice {
                if v > max_v {
                    max_v = v;
                }
            }
            let cutoff = max_v - 20.0;
            let mut sum = 0.0_f64;
            for &v in slice {
                if v > cutoff {
                    sum += ((v - max_v) as f64).exp();
                }
            }
            let lse_f64 = (max_v as f64) + sum.ln();
            if !lse_f64.is_finite() {
                return Err(NeuralError::Model(
                    "CharLM produced a non-finite session logit".into(),
                ));
            }
            let lse = lse_f64 as f32;
            let mut lp = Vec::with_capacity(vocab);
            for &v in slice {
                lp.push(v - lse);
            }
            self.log_probs[u] = Some(lp);
        }
        Ok(())
    }

    #[inline]
    pub fn log_prob(&self, parent: usize, next_tok: usize) -> f64 {
        let clamped = if next_tok < self.lm.cfg.vocab_size {
            next_tok
        } else {
            UNK_ID
        };
        self.log_probs[parent]
            .as_ref()
            .expect("ensure_log_probs must be called before log_prob")[clamped] as f64
    }
}

fn to_hiragana(s: &str) -> String {
    s.chars()
        .map(|c| {
            if ('\u{30A1}'..='\u{30F6}').contains(&c) {
                char::from_u32(c as u32 - 0x60).unwrap_or(c)
            } else {
                c
            }
        })
        .collect()
}

#[inline]
fn is_hiragana(c: char) -> bool {
    ('\u{3041}'..='\u{3096}').contains(&c) || c == 'ー'
}

#[inline]
fn is_cjk_ideograph(c: char) -> bool {
    ('\u{4E00}'..='\u{9FFF}').contains(&c) || c == '々'
}

struct CorrTarget {
    start: usize,
    end: usize,
    surface: String,
    pos_cat: Option<usize>,
    is_exact_full: bool,
}

/// Match stateless user corrections `(reading, surface)` against the input reading and lattice:
/// 1) Exact reading span match (`reading[start..end] == corr_reading`),
/// 2) General Japanese okurigana stem transfer (e.g. `よむ->詠む` transfers to inflected `読んだ->詠んだ`).
fn collect_correction_matches(
    reading: &str,
    n_limit: usize,
    edges: &[Node],
    corrections: &[(String, String)],
    allow_exact_full: bool,
) -> Vec<CorrTarget> {
    if corrections.is_empty() || n_limit == 0 {
        return Vec::new();
    }
    let rd_hira: Vec<char> = to_hiragana(reading).chars().collect();
    let n = rd_hira.len().min(n_limit);
    let mut targets: Vec<CorrTarget> = Vec::new();
    let mut seen: HashMap<(usize, usize, String), usize> = HashMap::new();

    let mut push_target = |start: usize, end: usize, surface: String, pos_cat: Option<usize>| {
        if start >= end || end > n || surface.is_empty() {
            return;
        }
        let is_exact_full = allow_exact_full && start == 0 && end == n;
        let key = (start, end, surface.clone());
        if let Some(&idx) = seen.get(&key) {
            if is_exact_full {
                targets[idx].is_exact_full = true;
            }
            return;
        }
        seen.insert(key, targets.len());
        targets.push(CorrTarget {
            start,
            end,
            surface,
            pos_cat,
            is_exact_full,
        });
    };

    for (corr_r, corr_s) in corrections {
        let cr_hira: Vec<char> = to_hiragana(corr_r).chars().collect();
        if cr_hira.is_empty() || corr_s.is_empty() || cr_hira.len() > n {
            continue;
        }
        // 1. Exact reading span matches.
        for start in 0..=(n - cr_hira.len()) {
            if rd_hira[start..start + cr_hira.len()] == cr_hira[..] {
                push_target(start, start + cr_hira.len(), corr_s.clone(), None);
            }
        }
        // 2. General okurigana stem transfer (common trailing hiragana okurigana after a Kanji stem).
        let cs_chars: Vec<char> = corr_s.chars().collect();
        let mut suffix_len = 0usize;
        while suffix_len < cr_hira.len()
            && suffix_len < cs_chars.len()
            && is_hiragana(cr_hira[cr_hira.len() - 1 - suffix_len])
            && cr_hira[cr_hira.len() - 1 - suffix_len] == cs_chars[cs_chars.len() - 1 - suffix_len]
        {
            suffix_len += 1;
        }
        if suffix_len >= 1 && cr_hira.len() > suffix_len && cs_chars.len() > suffix_len {
            let stem_r = &cr_hira[..cr_hira.len() - suffix_len];
            let stem_s = &cs_chars[..cs_chars.len() - suffix_len];
            if stem_s.last().copied().is_some_and(is_cjk_ideograph) {
                let stem_str: String = stem_s.iter().collect();
                for e in edges {
                    if e.start >= n || e.end > n || e.end <= e.start {
                        continue;
                    }
                    let span_len = e.end - e.start;
                    if span_len <= stem_r.len() || rd_hira[e.start..e.start + stem_r.len()] != *stem_r {
                        continue;
                    }
                    let es: Vec<char> = e.surface.chars().collect();
                    let mut tail_len = 0usize;
                    while tail_len < es.len() && is_hiragana(es[es.len() - 1 - tail_len]) {
                        tail_len += 1;
                    }
                    if tail_len == 0 || tail_len == es.len() {
                        continue;
                    }
                    let prefix = &es[..es.len() - tail_len];
                    if prefix.iter().all(|&c| is_cjk_ideograph(c)) {
                        let tail: String = es[es.len() - tail_len..].iter().collect();
                        let mut cand = String::with_capacity(stem_str.len() + tail.len());
                        cand.push_str(&stem_str);
                        cand.push_str(&tail);
                        push_target(
                            e.start,
                            e.end,
                            cand,
                            Some((e.pos_cat as usize).min(9)),
                        );
                    }
                }
            }
        }
    }
    targets
}

/// Reading length thresholds selecting `PinchConfig` search presets.
const PINCH_SHORT_READING_MAX_CHARS: usize = 5;
const PINCH_MEDIUM_CLAUSE_MAX_CHARS: usize = 20;
/// Bilingual katakana->ASCII loanword edges (3+ kana, e.g. `れでぃす -> Redis`) carry higher
/// Explorer regret and lower Mode-1 char log-prob than katakana; protect them from early pruning.
const BILINGUAL_LOANWORD_MIN_KANA: usize = 3;
const BILINGUAL_LOANWORD_MAX_REGRET: f64 = 8.5;
const BILINGUAL_LOANWORD_MARGIN_SLOTS: usize = 2;
/// Upper bound on final-position candidate pool retained prior to Mode 2 / right-context rerank.
const PINCH_FINAL_POOL_MAX: usize = 24;

/// Configuration for Pinch-Point Local-CharLM decoding (adaptive beam that collapses to 1 on
/// certain spans and evaluates CharLM only on ambiguous pinch spans + immediate right context).
#[derive(Clone, Debug)]
pub struct PinchConfig {
    pub max_regret: f64,
    pub max_edges_per_pos: usize,
    pub max_beam: usize,
    pub beam_margin: f64,
    pub top_k: usize,
    pub w_path: f64,
    pub w_lm: f64,
    pub w_read: f64,
    pub w_right: f64,
    pub tau_dual: f64,
    pub right_context: String,
    /// Stateless per-request user corrections `(reading, surface)` (Phase 20a).
    pub corrections: Vec<(String, String)>,
    /// Per-pass log-prior boost (in nats) for a contextual subspan correction.
    pub corr_ctx_bonus: f64,
    /// Per-pass log-prior boost (in nats) for a full-reading repeat correction.
    pub corr_exact_bonus: f64,
    /// Whether a full-span correction match (`0..n`) may receive `corr_exact_bonus`
    /// (`false` when decoding a split sub-clause of a longer multi-clause sentence).
    pub allow_exact_full: bool,
}

impl Default for PinchConfig {
    fn default() -> Self {
        Self {
            max_regret: 5.5,
            max_edges_per_pos: 16,
            max_beam: 4,
            beam_margin: 4.0,
            top_k: 8,
            w_path: 0.35,
            w_lm: 1.0,
            w_read: 0.5,
            w_right: 1.5,
            tau_dual: 2.0,
            right_context: String::new(),
            corrections: Vec::new(),
            corr_ctx_bonus: 1.8,
            corr_exact_bonus: 8.0,
            allow_exact_full: true,
        }
    }
}

impl PinchConfig {
    /// Build a production `PinchConfig` tuned to the reading length and active disambiguation cues:
    /// - Short (`<= 5` chars) or right-context/correction requests: wide beam + unconditional Mode 2
    ///   for rich homophone/fullwidth dropdown diversity.
    /// - Medium clause (`6..=20` chars): balanced beam and margin for sub-100ms everyday sentences.
    /// - Long sentence (`> 20` chars): tight adaptive beam that collapses to 1 on certain spans.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn for_reading(
        reading_len: usize,
        top_k: usize,
        w_path: f64,
        w_lm: f64,
        w_read: f64,
        w_right: f64,
        right_context: &str,
        corrections: &[(String, String)],
        allow_exact_full: bool,
    ) -> Self {
        let rich_short = reading_len <= PINCH_SHORT_READING_MAX_CHARS
            || !right_context.is_empty()
            || !corrections.is_empty();
        let medium_clause = !rich_short && reading_len <= PINCH_MEDIUM_CLAUSE_MAX_CHARS;
        let (max_regret, max_edges_per_pos, max_beam, beam_margin, tau_dual) = if rich_short {
            (8.0, 24, 10, f64::INFINITY, f64::INFINITY)
        } else if medium_clause {
            (6.5, 18, 6, 6.5, 3.0)
        } else {
            (5.5, 16, 4, 4.0, 2.0)
        };
        Self {
            max_regret,
            max_edges_per_pos,
            max_beam,
            beam_margin,
            top_k,
            w_path,
            w_lm,
            w_read,
            w_right,
            tau_dual,
            right_context: right_context.to_owned(),
            corrections: corrections.to_vec(),
            allow_exact_full,
            ..Self::default()
        }
    }
}

/// Pinch-Point Local-CharLM decoder:
/// 1. Forward-backward Viterbi regret pruning (`O(|E|)`), with Phase 20a stateless Bayesian
///    correction calibration (`cfg.corrections`).
/// 2. Exact lattice pinch-point decomposition (`crossing[k] == 0`, automatically separating all
///    punctuation and unambiguous word boundaries without cutting across surviving edges).
/// 3. Single incremental `CharLmSession` walking spans left-to-right:
///    - Case 1: Certain single-edge spans when `states.len() == 1` queue tokens lazily with ZERO
///      `lm_head` calls.
///    - Case 2: Single-word spans (`a -> b` only, including right-context words when
///      `states.len() > 1`) evaluate surviving edges in one batched Trie pass, deferring each
///      candidate's final token (`pending_tok`) until after pruning and collapsing back to 1 when
///      margin > `beam_margin`.
///    - Case 3: Multi-word overlapping spans (`a..b` with internal edges) run a step-by-step
///      CharLM mini-beam across `pos = a..b` inside the same `CharLmSession` with `pending_tok`
///      deferral.
/// 4. Optional Mode 2 (`w_read`) on close contenders (`score[0] - score[1] < tau_dual`, or
///    whenever corrections/right context are active), plus optional right-context suffix scoring.
#[allow(clippy::too_many_arguments)]
pub(crate) fn decode_pinch_point(
    n: usize,
    edges: &[Node],
    scores: &[f32],
    transitions: Option<&Array2<f32>>,
    reading: &str,
    left_context: &str,
    lm: &CharLm,
    cfg: &PinchConfig,
    gate: &InferenceGate,
) -> Result<(Vec<NeuralCandidate>, usize, usize), NeuralError> {
    use std::collections::HashSet;

    gate.check()?;
    if edges.len() != scores.len() {
        return Err(NeuralError::InvalidInput(format!(
            "Lattice edge/score length mismatch: {} edges vs {} scores",
            edges.len(),
            scores.len()
        )));
    }
    if n == 0 || edges.is_empty() {
        return Ok((Vec::new(), 0, 0));
    }

    let tr = |prev_pos: usize, next_pos: usize| -> f64 {
        transitions.map_or_else(
            || {
                -(transition_cost(
                    if prev_pos == 10 { 255 } else { prev_pos as u8 },
                    next_pos as u8,
                ) as f64)
                    / 2000.0
            },
            |m| m[[prev_pos, next_pos]] as f64,
        )
    };

    let mut by_start: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (idx, e) in edges.iter().enumerate() {
        if e.start < n
            && e.end <= n
            && e.start < e.end
            && !e.surface.is_empty()
            && scores[idx].is_finite()
        {
            by_start[e.start].push(idx);
        }
    }

    // 1. Forward-backward Viterbi.
    let mut fwd = vec![[f64::NEG_INFINITY; 11]; n + 1];
    fwd[0][10] = 0.0;
    for pos in 0..n {
        for &eid in &by_start[pos] {
            let e = &edges[eid];
            let q = (e.pos_cat as usize).min(9);
            let w = scores[eid] as f64;
            let mut best_in = f64::NEG_INFINITY;
            for (p, &fp) in fwd[pos].iter().enumerate() {
                if fp.is_finite() {
                    let cand = fp + tr(p, q);
                    if cand > best_in {
                        best_in = cand;
                    }
                }
            }
            if best_in.is_finite() {
                let total = best_in + w;
                if total > fwd[e.end][q] {
                    fwd[e.end][q] = total;
                }
            }
        }
    }
    let best_total = fwd[n][..10]
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    if !best_total.is_finite() {
        return Ok((Vec::new(), 0, 0));
    }

    let mut bwd = vec![[f64::NEG_INFINITY; 11]; n + 1];
    bwd[n] = [0.0; 11];
    for pos in (0..n).rev() {
        for &eid in &by_start[pos] {
            let e = &edges[eid];
            let q = (e.pos_cat as usize).min(9);
            let tail = bwd[e.end][q];
            if !tail.is_finite() {
                continue;
            }
            let w = (scores[eid] as f64) + tail;
            for (p, slot) in bwd[pos].iter_mut().enumerate() {
                let cand = tr(p, q) + w;
                if cand > *slot {
                    *slot = cand;
                }
            }
        }
    }

    // Collect stateless user correction targets (Phase 20a) with dual-mode Bayesian calibration.
    let corr_targets =
        collect_correction_matches(reading, n, edges, &cfg.corrections, cfg.allow_exact_full);
    let mut corr_map: HashMap<(usize, usize, String), (f64, f64)> = HashMap::new();
    if !corr_targets.is_empty() {
        let rd_chars: Vec<char> = to_hiragana(reading).chars().collect();
        let mut uniq_surfaces: Vec<String> = Vec::new();
        let mut surf_idx: HashMap<String, usize> = HashMap::new();
        let mut intern = |s: String| -> usize {
            if let Some(&i) = surf_idx.get(&s) {
                i
            } else {
                let i = uniq_surfaces.len();
                surf_idx.insert(s.clone(), i);
                uniq_surfaces.push(s);
                i
            }
        };
        let mut base_surfaces: Vec<String> = Vec::with_capacity(corr_targets.len());
        let mut pair_indices: Vec<(usize, usize)> = Vec::with_capacity(corr_targets.len());
        for t in &corr_targets {
            let base_surface = by_start[t.start]
                .iter()
                .filter(|&&eid| edges[eid].end == t.end && edges[eid].surface != t.surface)
                .max_by(|&&a, &&b| scores[a].total_cmp(&scores[b]))
                .map(|&eid| edges[eid].surface.clone())
                .unwrap_or_else(|| rd_chars[t.start..t.end].iter().collect());
            let bi = intern(base_surface.clone());
            let ci = intern(t.surface.clone());
            base_surfaces.push(base_surface);
            pair_indices.push((bi, ci));
        }
        let uni_m1 = if uniq_surfaces.is_empty() {
            Vec::new()
        } else {
            let refs: Vec<&str> = uniq_surfaces.iter().map(String::as_str).collect();
            lm.score_candidates_gated("", &refs, false, gate)?
        };
        let use_m2 = cfg.w_read > 0.0;
        let mut m2_cache: HashMap<(String, String, String), f64> = HashMap::new();
        for ((t, base_s), (bi, ci)) in corr_targets.iter().zip(&base_surfaces).zip(pair_indices) {
            gate.check()?;
            let d1 = (uni_m1[bi] - uni_m1[ci]).clamp(0.0, 25.0);
            let d2 = if use_m2 {
                let span_r: String = rd_chars[t.start..t.end].iter().collect();
                let key = (span_r.clone(), base_s.clone(), t.surface.clone());
                if let Some(&cached) = m2_cache.get(&key) {
                    cached
                } else {
                    let sc = lm.score_candidates_with_reading_gated(
                        "",
                        &span_r,
                        &[base_s.as_str(), t.surface.as_str()],
                        false,
                        gate,
                    )?;
                    let val = (sc[0] - sc[1]).clamp(0.0, 25.0);
                    m2_cache.insert(key, val);
                    val
                }
            } else {
                d1
            };
            let (b1, b2) = if t.is_exact_full {
                (cfg.corr_exact_bonus + d1, cfg.corr_exact_bonus + d2)
            } else {
                const ALPHA: f64 = 0.85;
                (cfg.corr_ctx_bonus + ALPHA * d1, cfg.corr_ctx_bonus + ALPHA * d2)
            };
            corr_map
                .entry((t.start, t.end, t.surface.clone()))
                .and_modify(|cur| {
                    if b1 + b2 > cur.0 + cur.1 {
                        *cur = (b1, b2);
                    }
                })
                .or_insert((b1, b2));
        }
    }

    #[derive(Clone)]
    struct SurvEdge {
        start: usize,
        end: usize,
        pos_cat: usize,
        score: f64,
        wcost: i64,
        surface: String,
        regret: f64,
        corr_b1: f64,
        corr_b2: f64,
    }

    let mut surv_by_start: Vec<Vec<SurvEdge>> = vec![Vec::new(); n];
    for pos in 0..n {
        let mut list = Vec::new();
        let mut forced = Vec::new();
        for &eid in &by_start[pos] {
            let e = &edges[eid];
            let q = (e.pos_cat as usize).min(9);
            let tail = bwd[e.end][q];
            if !tail.is_finite() {
                continue;
            }
            let mut best_in = f64::NEG_INFINITY;
            for (p, &fp) in fwd[pos].iter().enumerate() {
                if fp.is_finite() {
                    let cand = fp + tr(p, q);
                    if cand > best_in {
                        best_in = cand;
                    }
                }
            }
            if !best_in.is_finite() {
                continue;
            }
            let regret = (best_total - (best_in + (scores[eid] as f64) + tail)).max(0.0);
            let (corr_b1, corr_b2) = corr_map
                .get(&(pos, e.end, e.surface.clone()))
                .copied()
                .unwrap_or((0.0, 0.0));
            let edge_max_regret = if (e.end - pos) >= BILINGUAL_LOANWORD_MIN_KANA
                && e.surface
                    .bytes()
                    .next()
                    .is_some_and(|b| b.is_ascii_alphabetic())
            {
                cfg.max_regret.max(BILINGUAL_LOANWORD_MAX_REGRET)
            } else {
                cfg.max_regret
            };
            if corr_b1 > 0.0 || corr_b2 > 0.0 {
                forced.push(SurvEdge {
                    start: pos,
                    end: e.end,
                    pos_cat: q,
                    score: scores[eid] as f64,
                    wcost: e.wcost,
                    surface: e.surface.clone(),
                    regret,
                    corr_b1,
                    corr_b2,
                });
            } else if regret <= edge_max_regret {
                list.push(SurvEdge {
                    start: pos,
                    end: e.end,
                    pos_cat: q,
                    score: scores[eid] as f64,
                    wcost: e.wcost,
                    surface: e.surface.clone(),
                    regret,
                    corr_b1: 0.0,
                    corr_b2: 0.0,
                });
            }
        }
        list.sort_by(|a, b| a.regret.total_cmp(&b.regret));
        list.truncate(cfg.max_edges_per_pos);
        list.extend(forced);
        surv_by_start[pos] = list;
    }

    // Inject OOV or pruned correction edges with neutral lattice score so CharLM judges semantics.
    for t in &corr_targets {
        if surv_by_start[t.start]
            .iter()
            .any(|e| e.end == t.end && e.surface == t.surface)
        {
            continue;
        }
        let mut best_q = t.pos_cat.unwrap_or(1).min(9);
        let mut best_surrounding = f64::NEG_INFINITY;
        let q_candidates: Vec<usize> = match t.pos_cat {
            Some(q) => vec![q.min(9), 1],
            None => vec![1, 0, 2, 3, 4, 5, 6, 7, 8, 9],
        };
        for &q in &q_candidates {
            let tail = bwd[t.end][q];
            if !tail.is_finite() {
                continue;
            }
            let mut best_in = f64::NEG_INFINITY;
            for (p, &fp) in fwd[t.start].iter().enumerate() {
                if fp.is_finite() {
                    let cand = fp + tr(p, q);
                    if cand > best_in {
                        best_in = cand;
                    }
                }
            }
            if best_in.is_finite() && (best_in + tail) > best_surrounding {
                best_surrounding = best_in + tail;
                best_q = q;
            }
        }
        if !best_surrounding.is_finite() {
            continue;
        }
        let neutral_score = best_total - best_surrounding;
        let (corr_b1, corr_b2) = corr_map
            .get(&(t.start, t.end, t.surface.clone()))
            .copied()
            .unwrap_or((0.0, 0.0));
        surv_by_start[t.start].push(SurvEdge {
            start: t.start,
            end: t.end,
            pos_cat: best_q,
            score: neutral_score,
            wcost: 4000,
            surface: t.surface.clone(),
            regret: 0.0,
            corr_b1,
            corr_b2,
        });
    }

    // 2. Compute exact pinch points where NO surviving edge strictly crosses boundary `k`.
    let mut diff = vec![0i32; n + 1];
    for list in &surv_by_start {
        for e in list {
            if e.end - e.start >= 2 {
                diff[e.start + 1] += 1;
                diff[e.end] -= 1;
            }
        }
    }
    let mut pinches = Vec::with_capacity(n + 1);
    let mut cross = 0i32;
    for (k, &d) in diff.iter().enumerate() {
        cross += d;
        if cross == 0 {
            pinches.push(k);
        }
    }
    if pinches.first().copied() != Some(0) {
        pinches.insert(0, 0);
    }
    if pinches.last().copied() != Some(n) {
        pinches.push(n);
    }

    // 3. Walk pinch spans left-to-right with adaptive beam, pending_tok deferral, and lazy certain spans.
    //    - Case 1: Certain single-edge span when beam is collapsed to 1 -> ZERO CharLM / lm_head work.
    //    - Case 2: Single-word span (`a -> b` only) -> one batched CharLM pass over surviving edges.
    //    - Case 3: Multi-word overlapping span (`a..b` with internal edges) -> step-by-step CharLM
    //      mini-beam across `pos = a..b` inside the same session so Explorer-only scores never drop
    //      semantically stronger multi-word paths before CharLM sees them.
    #[derive(Clone)]
    struct PState {
        node: usize,
        pending_tok: Option<usize>,
        pos_cat: usize,
        path_score: f64,
        lm_score: f64,
        corr_b1: f64,
        corr_b2: f64,
        word_cost: i64,
        text: String,
    }

    let rank_at = |st: &PState, pos: usize| -> f64 {
        let fut = if bwd[pos][st.pos_cat].is_finite() {
            bwd[pos][st.pos_cat]
        } else {
            0.0
        };
        cfg.w_path * (st.path_score + fut) + cfg.w_lm * (st.lm_score + st.corr_b1)
    };

    let final_cap = cfg
        .top_k
        .max(
            cfg.top_k
                .saturating_mul(2)
                .max(cfg.max_beam)
                .min(PINCH_FINAL_POOL_MAX),
        );

    let prune_states = |mut cands: Vec<PState>, pos: usize| -> Vec<PState> {
        let cap = if pos == n { final_cap } else { cfg.max_beam };
        cands.sort_by(|x, y| rank_at(y, pos).total_cmp(&rank_at(x, pos)));
        let best_sc = cands
            .first()
            .map(|st| rank_at(st, pos))
            .unwrap_or(f64::NEG_INFINITY);
        let mut seen = HashSet::new();
        let mut kept = Vec::with_capacity(cap.min(cands.len()));
        let mut ascii_extra = 0usize;
        for st in cands {
            if !seen.insert(st.text.clone()) {
                continue;
            }
            let sc = rank_at(&st, pos);
            if !kept.is_empty() && (best_sc - sc) > cfg.beam_margin {
                let has_ascii = st.text.bytes().any(|b| b.is_ascii_alphabetic());
                if has_ascii && ascii_extra < BILINGUAL_LOANWORD_MARGIN_SLOTS {
                    ascii_extra += 1;
                } else {
                    continue;
                }
            }
            kept.push(st);
            if kept.len() >= cap {
                break;
            }
        }
        kept
    };

    struct StepRecord {
        state_idx: usize,
        edge_idx: usize,
        pairs: Vec<(usize, usize)>,
        parent_node: usize,
        last_tok: Option<usize>,
    }

    // Shared batched CharLM edge expansion for Case 2 (single-word span) and Case 3 (multi-word step).
    let expand_pinch_edges = |sess: &mut CharLmSession<'_>,
                              beam: &mut [PState],
                              step_edges: &[&SurvEdge],
                              gate: &InferenceGate|
     -> Result<Vec<(usize, PState)>, NeuralError> {
        for st in beam.iter_mut() {
            if let Some(tok) = st.pending_tok.take() {
                st.node = sess.ensure_child(st.node, tok);
            }
        }
        let edge_toks: Vec<Vec<usize>> =
            step_edges.iter().map(|e| lm.encode(&e.surface)).collect();

        let mut need_lp: Vec<usize> = Vec::new();
        let mut step_records: Vec<StepRecord> =
            Vec::with_capacity(beam.len() * step_edges.len());
        for (si, st) in beam.iter().enumerate() {
            for (ei, toks) in edge_toks.iter().enumerate() {
                let mut cur = st.node;
                let mut pairs = Vec::with_capacity(toks.len());
                let last_idx = toks.len().saturating_sub(1);
                let mut last_tok = None;
                for (ti, &tok) in toks.iter().enumerate() {
                    pairs.push((cur, tok));
                    need_lp.push(cur);
                    if ti < last_idx {
                        cur = sess.ensure_child(cur, tok);
                    } else {
                        last_tok = Some(tok);
                    }
                }
                step_records.push(StepRecord {
                    state_idx: si,
                    edge_idx: ei,
                    pairs,
                    parent_node: cur,
                    last_tok,
                });
            }
        }
        sess.ensure_log_probs_gated(&need_lp, gate)?;

        let mut expanded = Vec::with_capacity(step_records.len());
        for rec in step_records {
            let st = &beam[rec.state_idx];
            let e = step_edges[rec.edge_idx];
            let mut lm_add = 0.0_f64;
            for (parent, tok) in rec.pairs {
                lm_add += sess.log_prob(parent, tok);
            }
            let mut text = String::with_capacity(st.text.len() + e.surface.len());
            text.push_str(&st.text);
            text.push_str(&e.surface);
            expanded.push((
                e.end,
                PState {
                    node: rec.parent_node,
                    pending_tok: rec.last_tok,
                    pos_cat: e.pos_cat,
                    path_score: st.path_score + tr(st.pos_cat, e.pos_cat) + e.score,
                    lm_score: st.lm_score + lm_add,
                    corr_b1: st.corr_b1 + e.corr_b1,
                    corr_b2: st.corr_b2 + e.corr_b2,
                    word_cost: st.word_cost + e.wcost,
                    text,
                },
            ));
        }
        Ok(expanded)
    };

    let mut session: Option<CharLmSession<'_>> = None;
    let mut deferred_prefix: Vec<usize> = Vec::new();
    let mut states = vec![PState {
        node: 0,
        pending_tok: None,
        pos_cat: 10,
        path_score: 0.0,
        lm_score: 0.0,
        corr_b1: 0.0,
        corr_b2: 0.0,
        word_cost: 0,
        text: String::new(),
    }];

    for win in pinches.windows(2) {
        gate.check()?;
        let (a, b) = (win[0], win[1]);
        if a >= b {
            continue;
        }
        let is_single_certain_edge =
            surv_by_start[a].len() == 1 && surv_by_start[a][0].end == b;

        // Case 1: Certain single-edge span AND beam is collapsed to 1 -> ZERO CharLM / lm_head work!
        if states.len() == 1 && is_single_certain_edge {
            let e = &surv_by_start[a][0];
            let toks = lm.encode(&e.surface);
            let st = &mut states[0];
            st.text.push_str(&e.surface);
            st.path_score += tr(st.pos_cat, e.pos_cat) + e.score;
            st.corr_b1 += e.corr_b1;
            st.corr_b2 += e.corr_b2;
            st.word_cost += e.wcost;
            st.pos_cat = e.pos_cat;
            if let Some(sess) = session.as_mut() {
                if let Some(prev_tok) = st.pending_tok.take() {
                    st.node = sess.ensure_child(st.node, prev_tok);
                }
                if let Some((&last, init)) = toks.split_last() {
                    for &tok in init {
                        st.node = sess.ensure_child(st.node, tok);
                    }
                    st.pending_tok = Some(last);
                }
            } else {
                deferred_prefix.extend_from_slice(&toks);
            }
            continue;
        }

        if session.is_none() {
            let mut sess = lm.new_session_gated(left_context, gate)?;
            let mut cur = sess.root_node();
            for &tok in &deferred_prefix {
                cur = sess.ensure_child(cur, tok);
            }
            deferred_prefix.clear();
            for st in &mut states {
                st.node = cur;
                st.pending_tok = None;
            }
            session = Some(sess);
        }
        let sess = session.as_mut().unwrap();

        let has_internal_edges = ((a + 1)..b).any(|p| !surv_by_start[p].is_empty());

        if !has_internal_edges {
            // Case 2: Single-word span (`a -> b` only): one batched CharLM evaluation.
            let span_edges: Vec<&SurvEdge> = surv_by_start[a]
                .iter()
                .filter(|e| e.end == b)
                .collect();
            let next_states: Vec<PState> = expand_pinch_edges(sess, &mut states, &span_edges, gate)?
                .into_iter()
                .map(|(_, st)| st)
                .collect();
            states = prune_states(next_states, b);
            if states.is_empty() {
                break;
            }
        } else {
            // Case 3: Multi-word overlapping span (`a..b`): step-by-step CharLM mini-beam.
            let span_len = b - a;
            let mut can_reach_b = vec![false; span_len + 1];
            can_reach_b[span_len] = true;
            for rel in (0..span_len).rev() {
                let pos = a + rel;
                if surv_by_start[pos]
                    .iter()
                    .any(|e| e.end <= b && can_reach_b[e.end - a])
                {
                    can_reach_b[rel] = true;
                }
            }

            let mut span_beams: Vec<Vec<PState>> = vec![Vec::new(); span_len + 1];
            span_beams[0] = std::mem::take(&mut states);

            for rel in 0..span_len {
                gate.check()?;
                let pos = a + rel;
                if span_beams[rel].is_empty() || surv_by_start[pos].is_empty() {
                    continue;
                }
                let mut cur_beam = if rel == 0 {
                    std::mem::take(&mut span_beams[rel])
                } else {
                    prune_states(std::mem::take(&mut span_beams[rel]), pos)
                };
                if cur_beam.is_empty() {
                    continue;
                }
                let pos_edges: Vec<&SurvEdge> = surv_by_start[pos]
                    .iter()
                    .filter(|e| e.end <= b && can_reach_b[e.end - a])
                    .collect();
                if pos_edges.is_empty() {
                    continue;
                }
                for (end_pos, next_st) in expand_pinch_edges(sess, &mut cur_beam, &pos_edges, gate)? {
                    span_beams[end_pos - a].push(next_st);
                }
            }

            states = prune_states(std::mem::take(&mut span_beams[span_len]), b);
            if states.is_empty() {
                break;
            }
        }
    }

    // 4. Finalize & optional Mode 2 rerank on close contenders, corrections, or right context.
    let final_score =
        |st: &PState| -> f64 { cfg.w_path * st.path_score + cfg.w_lm * (st.lm_score + st.corr_b1) };
    states.sort_by(|x, y| final_score(y).total_cmp(&final_score(x)));
    let mut out: Vec<NeuralCandidate> = Vec::with_capacity(states.len());
    let mut out_corr_b2: Vec<f64> = Vec::with_capacity(states.len());
    for st in states {
        out.push(NeuralCandidate {
            score: final_score(&st),
            word_cost: st.word_cost,
            text: st.text,
        });
        out_corr_b2.push(st.corr_b2);
    }

    let run_second_pass = out.len() > 1
        && ((out[0].score - out[1].score) < cfg.tau_dual
            || !corr_targets.is_empty()
            || !cfg.right_context.is_empty());
    let mut reranked = false;
    if run_second_pass && cfg.w_read > 0.0 {
        gate.check()?;
        let cand_strs: Vec<&str> = out.iter().map(|c| c.text.as_str()).collect();
        let r_scores =
            lm.score_candidates_with_reading_gated(left_context, reading, &cand_strs, true, gate)?;
        for ((c, r_sc), b2) in out
            .iter_mut()
            .zip(r_scores)
            .zip(out_corr_b2.iter().copied())
        {
            c.score += cfg.w_read * (r_sc + b2);
        }
        reranked = true;
    }
    if !cfg.right_context.is_empty() && cfg.w_right > 0.0 && out.len() > 1 {
        gate.check()?;
        let cand_strs: Vec<&str> = out.iter().map(|c| c.text.as_str()).collect();
        let rc_scores =
            lm.score_right_context_gated(left_context, &cfg.right_context, &cand_strs, gate)?;
        for (c, rc_sc) in out.iter_mut().zip(rc_scores) {
            c.score += cfg.w_right * rc_sc;
        }
        reranked = true;
    }
    if !out.iter().all(|c| c.score.is_finite()) {
        return Err(NeuralError::Model(
            "Pinch-Point CharLM decoder produced a non-finite candidate score".into(),
        ));
    }
    if reranked {
        out.sort_by(|a, b| b.score.total_cmp(&a.score));
    }
    out.truncate(cfg.top_k);
    let (nodes_eval, lm_rows) = session
        .as_ref()
        .map_or((0, 0), |s| (s.nodes_evaluated(), s.lm_head_rows()));
    Ok((out, nodes_eval, lm_rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn q8_avx2_matches_scalar_exact() {
        let cols = 256;
        let rows = 13;
        let n_tokens = 7;
        let mut x = Array2::zeros((n_tokens, cols));
        let mut w_data = vec![0_i8; rows * cols];
        let mut w_scales = vec![0.0_f32; rows];
        for t in 0..n_tokens {
            for k in 0..cols {
                x[[t, k]] = (((t * 37 + k * 17) % 255) as f32 - 127.0) * 0.03;
            }
        }
        for r in 0..rows {
            w_scales[r] = 0.01 * (r as f32 + 1.0);
            for k in 0..cols {
                w_data[r * cols + k] = (((r * 53 + k * 29) % 255) as i32 - 127) as i8;
            }
        }
        let fast = q8_matmul(x.view(), rows, cols, &w_scales, &w_data, None);

        // Reference scalar
        let mut x_q = vec![0_i8; n_tokens * cols];
        let mut x_scales = vec![0.0_f32; n_tokens];
        for t in 0..n_tokens {
            let max_abs = x.row(t).iter().map(|v| v.abs()).fold(0.0_f32, f32::max);
            let s = max_abs / 127.0;
            x_scales[t] = s;
            for k in 0..cols {
                x_q[t * cols + k] = (x[[t, k]] / s).round().clamp(-127.0, 127.0) as i8;
            }
        }
        for t in 0..n_tokens {
            for r in 0..rows {
                let acc = dot_i8_scalar(&x_q[t * cols..(t + 1) * cols], &w_data[r * cols..(r + 1) * cols]);
                let expected = (acc as f32) * (x_scales[t] * w_scales[r]);
                assert!(
                    (fast[[t, r]] - expected).abs() < 1e-6,
                    "mismatch at ({t},{r}): got {}, expected {expected}",
                    fast[[t, r]]
                );
            }
        }
    }

    fn tiny_charlm() -> CharLm {
        let cfg = CharLmConfig {
            d_emb: 8,
            d_model: 8,
            n_layers: 2,
            n_q_heads: 2,
            n_kv_heads: 1,
            head_dim: 4,
            d_ff: 16,
            vocab_size: 32,
            window_size: 6,
        };
        let fill_mat = |rows: usize, cols: usize, seed: usize| -> Array2<f32> {
            Array2::from_shape_fn((rows, cols), |(r, c)| {
                (((r * 19 + c * 31 + seed * 7) % 97) as f32 - 48.0) * 0.015
            })
        };
        let lookup = fill_mat(cfg.vocab_size, cfg.d_emb, 1);
        let emb = EmbeddingTable {
            vocab_size: cfg.vocab_size,
            d_emb: cfg.d_emb,
            lm_head: LinearWeight::F32(lookup.t().as_standard_layout().into_owned()),
            lookup: Some(lookup),
        };
        let mut blocks = Vec::new();
        for i in 0..cfg.n_layers {
            blocks.push(Block {
                attn_norm: vec![1.0; cfg.d_model],
                wq: LinearWeight::F32(fill_mat(cfg.d_model, cfg.d_model, 10 + i * 10)),
                wk: LinearWeight::F32(fill_mat(cfg.d_model, cfg.head_dim, 11 + i * 10)),
                wv: LinearWeight::F32(fill_mat(cfg.d_model, cfg.head_dim, 12 + i * 10)),
                wo: LinearWeight::F32(fill_mat(cfg.d_model, cfg.d_model, 13 + i * 10)),
                ff_norm: vec![1.0; cfg.d_model],
                w_gate: LinearWeight::F32(fill_mat(cfg.d_model, cfg.d_ff, 14 + i * 10)),
                w_up: LinearWeight::F32(fill_mat(cfg.d_model, cfg.d_ff, 15 + i * 10)),
                w_down: LinearWeight::F32(fill_mat(cfg.d_ff, cfg.d_model, 16 + i * 10)),
            });
        }
        let mut vocab = HashMap::new();
        for (idx, ch) in "あいうえおかきくけこ漢字橋箸風邪治直".chars().enumerate() {
            vocab.insert(ch, 4 + idx);
        }
        let half = cfg.head_dim / 2;
        let rope_max_pos = 64;
        let mut rope_cos = vec![0.0; rope_max_pos * half];
        let mut rope_sin = vec![0.0; rope_max_pos * half];
        for p in 0..rope_max_pos {
            for k in 0..half {
                let ang = (p as f32) / ROPE_THETA.powf(k as f32 / half as f32);
                rope_cos[p * half + k] = ang.cos();
                rope_sin[p * half + k] = ang.sin();
            }
        }
        CharLm {
            arm: "TINY".into(),
            quant: "f32".into(),
            cfg,
            lm_params: 0,
            vocab,
            emb,
            proj_in: None,
            blocks,
            final_norm: vec![1.0; 8],
            proj_out: None,
            out_norm: None,
            rope_cos,
            rope_sin,
            rope_max_pos,
            pool: None,
        }
    }

    #[test]
    fn q8_32_avx2_matches_scalar_exact() {
        for &(n_tokens, rows, cols) in &[(1, 1, 32), (2, 3, 64), (3, 5, 96), (4, 4, 256), (7, 9, 384)] {
            let groups = cols / 32;
            let x = Array2::from_shape_fn((n_tokens, cols), |(t, c)| {
                (((t * 37 + c * 17) % 101) as f32 - 50.0) * 0.04
            });
            let w_data: Vec<i8> = (0..rows * cols)
                .map(|i| (((i * 29 + 11) % 255) as i32 - 127) as i8)
                .collect();
            let w_scales: Vec<f32> = (0..rows * groups)
                .map(|i| 0.005 + ((i * 13) % 19) as f32 * 0.001)
                .collect();
            let w_bias = compute_q8_group32_bias(rows, cols, &w_scales, &w_data).unwrap();
            let fast = q8_group32_matmul(x.view(), rows, cols, &w_scales, &w_bias, &w_data, None);
            // Reference scalar calculation using identical x quantization.
            let mut x_q = vec![0_i8; n_tokens * cols];
            let mut x_scales = vec![0.0_f32; n_tokens * groups];
            for t in 0..n_tokens {
                for g in 0..groups {
                    let off = g * 32;
                    let mut m = 0.0_f32;
                    for k in 0..32 {
                        m = m.max(x[(t, off + k)].abs());
                    }
                    let s = if m > 0.0 { m / 127.0 } else { 1.0 };
                    x_scales[t * groups + g] = s;
                    for k in 0..32 {
                        x_q[t * cols + off + k] = (x[(t, off + k)] / s).round().clamp(-127.0, 127.0) as i8;
                    }
                }
            }
            for t in 0..n_tokens {
                for r in 0..rows {
                    let mut expected = 0.0_f32;
                    for g in 0..groups {
                        let off = g * 32;
                        let dot = dot_i8_scalar(
                            &x_q[t * cols + off..t * cols + off + 32],
                            &w_data[r * cols + off..r * cols + off + 32],
                        );
                        expected += (dot as f32) * (x_scales[t * groups + g] * w_scales[r * groups + g]);
                    }
                    let diff = (fast[(t, r)] - expected).abs();
                    assert!(
                        diff < 1e-3,
                        "q8_32 mismatch at ({n_tokens},{rows},{cols})[{t},{r}]: fast={} expected={} diff={diff}",
                        fast[(t, r)],
                        expected
                    );
                }
            }
        }
    }

    #[test]
    fn q8_parallel_matches_single_thread_bit_exact() {
        let pool = MatmulPool::new(4).expect("4T pool created");
        // Every shape strictly exceeds `PARALLEL_MIN_MACS` (1_000_000) so `MatmulPool` is
        // guaranteed to execute; includes `n_tokens % 4 != 0` tail loops and final row shards
        // not divisible by 16, 4, 3, or 2.
        for &(n_tokens, rows, cols) in &[(8, 512, 256), (5, 1029, 256), (7, 1031, 256)] {
            assert!(
                rows >= PARALLEL_MIN_ROWS && n_tokens * rows * cols >= PARALLEL_MIN_MACS,
                "test shape ({n_tokens},{rows},{cols}) must engage MatmulPool"
            );
            let groups = cols / 32;
            let x = Array2::from_shape_fn((n_tokens, cols), |(t, c)| {
                (((t * 41 + c * 19) % 113) as f32 - 56.0) * 0.03
            });
            let w_data: Vec<i8> = (0..rows * cols)
                .map(|i| (((i * 31 + 7) % 255) as i32 - 127) as i8)
                .collect();
            let w_scales_row: Vec<f32> = (0..rows)
                .map(|i| 0.004 + ((i * 11) % 23) as f32 * 0.001)
                .collect();
            let w_scales_g32: Vec<f32> = (0..rows * groups)
                .map(|i| 0.005 + ((i * 13) % 19) as f32 * 0.001)
                .collect();
            let w_bias = compute_q8_group32_bias(rows, cols, &w_scales_g32, &w_data).unwrap();

            let q8_1t = q8_matmul(x.view(), rows, cols, &w_scales_row, &w_data, None);
            let q8_4t = q8_matmul(x.view(), rows, cols, &w_scales_row, &w_data, Some(&pool));
            assert_eq!(
                q8_1t, q8_4t,
                "q8_matmul 4T must be bit-exact with 1T for ({n_tokens},{rows},{cols})"
            );

            let g32_1t = q8_group32_matmul(
                x.view(),
                rows,
                cols,
                &w_scales_g32,
                &w_bias,
                &w_data,
                None,
            );
            let g32_4t = q8_group32_matmul(
                x.view(),
                rows,
                cols,
                &w_scales_g32,
                &w_bias,
                &w_data,
                Some(&pool),
            );
            assert_eq!(
                g32_1t, g32_4t,
                "q8_group32_matmul 4T must be bit-exact with 1T for ({n_tokens},{rows},{cols})"
            );
        }

        // Also cover parallel scalar fallback (`cols % 32 != 0`) above `PARALLEL_MIN_MACS`.
        let (n_tokens, rows, cols) = (7, 601, 260);
        assert!(rows >= PARALLEL_MIN_ROWS && n_tokens * rows * cols >= PARALLEL_MIN_MACS);
        let x = Array2::from_shape_fn((n_tokens, cols), |(t, c)| {
            (((t * 37 + c * 23) % 109) as f32 - 54.0) * 0.025
        });
        let w_data: Vec<i8> = (0..rows * cols)
            .map(|i| (((i * 29 + 5) % 255) as i32 - 127) as i8)
            .collect();
        let w_scales: Vec<f32> = (0..rows)
            .map(|i| 0.003 + ((i * 7) % 17) as f32 * 0.001)
            .collect();
        let scalar_1t = q8_matmul(x.view(), rows, cols, &w_scales, &w_data, None);
        let scalar_4t = q8_matmul(x.view(), rows, cols, &w_scales, &w_data, Some(&pool));
        assert_eq!(
            scalar_1t, scalar_4t,
            "q8_matmul scalar 4T must be bit-exact with 1T"
        );
    }

    #[test]
    fn incremental_session_and_beam_match_batch_trie() {
        let lm = tiny_charlm();
        let ctx = "あいうえお";
        let cands = ["風邪治", "風直", "風邪直", "漢字橋箸"];
        let batch = lm.score_candidates(ctx, &cands, false);

        // Score incrementally via CharLmSession across multiple flushes (exceeding window_size=6!).
        let mut sess = lm.new_session(ctx);
        for (ci, &text) in cands.iter().enumerate() {
            let toks = lm.encode(text);
            let mut cur = sess.root_node();
            let mut acc = 0.0;
            for (t, &tok) in toks.iter().enumerate() {
                sess.ensure_log_probs(&[cur]);
                acc += sess.log_prob(cur, tok);
                if t + 1 < toks.len() {
                    cur = sess.ensure_child(cur, tok);
                }
            }
            assert!(
                (acc - batch[ci]).abs() < 1e-4,
                "session vs batch mismatch for {text}: got {acc}, expected {}",
                batch[ci]
            );
        }

        // Verify decode_pinch_point produces exact scores matching path + w_lm * batch_lm.
        let edges = vec![
            Node { start: 0, end: 2, surface: "風邪".into(), wcost: 0, pos_cat: 1 },
            Node { start: 0, end: 2, surface: "風".into(), wcost: 0, pos_cat: 1 },
            Node { start: 2, end: 3, surface: "治".into(), wcost: 0, pos_cat: 3 },
            Node { start: 2, end: 3, surface: "直".into(), wcost: 0, pos_cat: 3 },
        ];
        let scores = vec![1.0_f32, 1.5, 0.5, 0.8];
        let cfg = PinchConfig {
            max_beam: 8,
            beam_margin: 100.0,
            max_regret: 10.0,
            w_lm: 1.0,
            w_path: 1.0,
            w_read: 0.0,
            ..PinchConfig::default()
        };
        let (res, _, _) = decode_pinch_point(
            3,
            &edges,
            &scores,
            None,
            "かぜなお",
            ctx,
            &lm,
            &cfg,
            &InferenceGate::none(),
        )
        .unwrap();
        assert_eq!(res.len(), 4);
        assert_eq!(to_katakana("かぜなお10%"), "カゼナオ10%");
        let tr_bos_n = -(transition_cost(255, 1) as f64) / 2000.0;
        let tr_n_v = -(transition_cost(1, 3) as f64) / 2000.0;
        for c in &res {
            let p_score = match c.text.as_str() {
                "風邪治" => 1.0 + 0.5 + tr_bos_n + tr_n_v,
                "風直" => 1.5 + 0.8 + tr_bos_n + tr_n_v,
                "風邪直" => 1.0 + 0.8 + tr_bos_n + tr_n_v,
                "風治" => 1.5 + 0.5 + tr_bos_n + tr_n_v,
                other => panic!("unexpected candidate {other}"),
            };
            let lm_score = lm.score_candidates(ctx, &[c.text.as_str()], false)[0];
            assert!(
                (c.score - (p_score + lm_score)).abs() < 1e-4,
                "pinch score mismatch for {}: got {}, expected {}",
                c.text,
                c.score,
                p_score + lm_score
            );
        }

        // Verify right-context suffix scoring matches exact log P(cand+right|ctx) - log P(cand|ctx).
        let right = "漢字";
        let rc_batch = lm.score_right_context_given_candidates(ctx, right, &cands);
        for (ci, &cand) in cands.iter().enumerate() {
            let joined = format!("{cand}{right}");
            let full = lm.score_candidates(ctx, &[joined.as_str()], false)[0];
            let base = lm.score_candidates(ctx, &[cand], false)[0];
            assert!(
                (rc_batch[ci] - (full - base)).abs() < 1e-4,
                "right-context score mismatch for {cand}: got {}, expected {}",
                rc_batch[ci],
                full - base
            );
        }

        // Verify certain-only lattice skips CharLM completely (0 nodes evaluated, 0 lm_head rows).
        let cfg_skip = PinchConfig {
            max_regret: 0.1,
            ..PinchConfig::default()
        };
        let (skip_res, skip_nodes, skip_rows) = decode_pinch_point(
            3,
            &edges,
            &scores,
            None,
            "かぜなお",
            ctx,
            &lm,
            &cfg_skip,
            &InferenceGate::none(),
        )
        .unwrap();
        assert_eq!(skip_nodes, 0);
        assert_eq!(skip_rows, 0);
        assert_eq!(skip_res[0].text, "風直");

        // Cooperative cancellation aborts immediately before evaluating LM layers.
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let cancelled = decode_pinch_point(
            3,
            &edges,
            &scores,
            None,
            "かぜなお",
            ctx,
            &lm,
            &PinchConfig::default(),
            &InferenceGate::from_cancel(cancel),
        );
        assert_eq!(cancelled.unwrap_err(), NeuralError::Cancelled);
        assert_eq!(
            lm.score_candidates_gated(
                ctx,
                &["風邪治"],
                false,
                &InferenceGate::with_deadline(
                    std::time::Instant::now() - std::time::Duration::from_millis(1)
                ),
            )
            .unwrap_err(),
            NeuralError::DeadlineExceeded
        );
    }

    #[test]
    fn correction_matches_exact_and_okurigana_stem() {
        let edges = vec![
            Node { start: 0, end: 2, surface: "歌".into(), wcost: 0, pos_cat: 1 },
            Node { start: 2, end: 3, surface: "を".into(), wcost: 0, pos_cat: 2 },
            Node { start: 3, end: 6, surface: "読んだ".into(), wcost: 0, pos_cat: 3 },
        ];
        // Exact full repeat + katakana normalization.
        let m_exact =
            collect_correction_matches("カナエ", 3, &[], &[("カナエ".into(), "佳苗".into())], true);
        assert_eq!(m_exact.len(), 1);
        assert_eq!((m_exact[0].start, m_exact[0].end, m_exact[0].surface.as_str(), m_exact[0].is_exact_full), (0, 3, "佳苗", true));

        // Contextual subspan match.
        let m_sub = collect_correction_matches(
            "かなえさん",
            5,
            &[],
            &[("カナエ".into(), "佳苗".into())],
            true,
        );
        assert_eq!(m_sub.len(), 1);
        assert_eq!((m_sub[0].start, m_sub[0].end, m_sub[0].surface.as_str(), m_sub[0].is_exact_full), (0, 3, "佳苗", false));

        // Leading whitespace with smaller lattice n_limit must never emit out-of-bounds spans.
        let m_clamped =
            collect_correction_matches(" かなえ", 3, &[], &[("かなえ".into(), "佳苗".into())], true);
        assert!(m_clamped.iter().all(|t| t.end <= 3));

        // Sub-clause mode (`allow_exact_full = false`) must never promote a clause-equal match to exact-full.
        let m_sub =
            collect_correction_matches("かなえ", 3, &[], &[("かなえ".into(), "佳苗".into())], false);
        assert_eq!(m_sub.len(), 1);
        assert!(!m_sub[0].is_exact_full);

        // General okurigana stem transfer: ヨム->詠む transfers to existing inflected edge 読んだ -> 詠んだ.
        let m_stem =
            collect_correction_matches("うたをよんだ", 6, &edges, &[("ヨム".into(), "詠む".into())], true);
        assert!(
            m_stem.iter().any(|t| t.start == 3 && t.end == 6 && t.surface == "詠んだ" && !t.is_exact_full),
            "expected stem transfer 詠んだ in {:?}",
            m_stem.iter().map(|t| (&t.surface, t.start, t.end)).collect::<Vec<_>>()
        );
    }

    #[test]
    fn charlm_read_rejects_malicious_headers_truncated_bodies_and_i8_min() {
        let make_prefix = |header_json: &str| {
            let mut buf = b"KRCLM001".to_vec();
            buf.push(0); // quant flag
            for id in 4u32..8192 {
                buf.extend_from_slice(&(0xE000 + id).to_le_bytes());
            }
            buf.extend_from_slice(&(header_json.len() as u32).to_le_bytes());
            buf.extend_from_slice(header_json.as_bytes());
            buf
        };

        // Bad magic
        assert!(CharLm::read(&b"BADMAGIC"[..], 1).is_err());

        // Oversized n_layers must fail cleanly without capacity overflow / OOM.
        let huge_layers = make_prefix(
            r#"{"arm":"t","cfg":{"d_emb":32,"d_model":32,"n_layers":1000000000000,"n_q_heads":2,"n_kv_heads":1,"head_dim":16,"d_ff":64,"vocab_size":8192,"window_size":32},"lm_params":1,"quant":"f32","tensors":[]}"#,
        );
        assert!(CharLm::read(&huge_layers[..], 1).is_err());

        // Oversized window_size must fail cleanly at load time even when tensor count >= 9 * n_layers.
        let huge_win = make_prefix(
            r#"{"arm":"t","cfg":{"d_emb":32,"d_model":32,"n_layers":1,"n_q_heads":2,"n_kv_heads":1,"head_dim":16,"d_ff":64,"vocab_size":8192,"window_size":1000000000000},"lm_params":1,"quant":"f32","tensors":[["a",[1],"f32"],["b",[1],"f32"],["c",[1],"f32"],["d",[1],"f32"],["e",[1],"f32"],["f",[1],"f32"],["g",[1],"f32"],["h",[1],"f32"],["i",[1],"f32"]]}"#,
        );
        assert!(CharLm::read(&huge_win[..], 1).is_err());

        // Truncated huge tensor must fail cleanly without pre-allocating 256 MiB.
        let trunc_huge = make_prefix(
            r#"{"arm":"t","cfg":{"d_emb":32,"d_model":32,"n_layers":1,"n_q_heads":2,"n_kv_heads":1,"head_dim":16,"d_ff":64,"vocab_size":8192,"window_size":32},"lm_params":1,"quant":"f32","tensors":[["emb.weight",[8192,32],"f32"],["a",[1],"f32"],["b",[1],"f32"],["c",[1],"f32"],["d",[1],"f32"],["e",[1],"f32"],["f",[1],"f32"],["g",[1],"f32"],["h",[1],"f32"],["i",[1],"f32"]]}"#,
        );
        assert!(CharLm::read(&trunc_huge[..], 1).is_err());

        // Symmetric q8 tensor containing -128 (0x80) must be rejected.
        let mut bad_q8 = make_prefix(
            r#"{"arm":"t","cfg":{"d_emb":32,"d_model":32,"n_layers":1,"n_q_heads":2,"n_kv_heads":1,"head_dim":16,"d_ff":64,"vocab_size":8192,"window_size":32},"lm_params":1,"quant":"q8","tensors":[["x",[1,32],"q8"],["a",[1],"f32"],["b",[1],"f32"],["c",[1],"f32"],["d",[1],"f32"],["e",[1],"f32"],["f",[1],"f32"],["g",[1],"f32"],["h",[1],"f32"]]}"#,
        );
        bad_q8.extend_from_slice(&1.0_f32.to_le_bytes()); // 1 row scale
        bad_q8.extend_from_slice(&[0x80u8; 32]); // -128_i8
        let err = CharLm::read(&bad_q8[..], 1).err().expect("must reject -128 q8 weight");
        assert!(err.contains("-128"), "unexpected error: {err}");
    }

    #[test]
    fn cancelled_session_flush_preserves_kv_cache_consistency() {
        let lm = tiny_charlm();
        let mut sess = lm.new_session("あ");
        let eval_before = sess.nodes_evaluated();
        let kv_lens_before: Vec<usize> = sess.k_cache.iter().map(Vec::len).collect();
        let tok_id = lm.id('い');
        let _child = sess.ensure_child(sess.root_node(), tok_id);

        let cancelled = InferenceGate::from_cancel(std::sync::Arc::new(
            std::sync::atomic::AtomicBool::new(true),
        ));
        assert_eq!(sess.flush_gated(&cancelled), Err(NeuralError::Cancelled));
        assert_eq!(sess.nodes_evaluated(), eval_before);
        let kv_lens_after: Vec<usize> = sess.k_cache.iter().map(Vec::len).collect();
        assert_eq!(kv_lens_after, kv_lens_before);

        // Subsequent ungated flush succeeds cleanly without corrupting KV indexing.
        sess.flush_gated(&InferenceGate::none()).unwrap();
        assert_eq!(sess.nodes_evaluated(), eval_before + 1);
    }

    #[test]
    fn decode_pinch_point_handles_top_k_above_24_without_panicking() {
        let lm = tiny_charlm();
        let edges = vec![
            Node {
                start: 0,
                end: 1,
                surface: "あ".into(),
                wcost: 0,
                pos_cat: 1,
            },
            Node {
                start: 0,
                end: 1,
                surface: "い".into(),
                wcost: 100,
                pos_cat: 1,
            },
        ];
        let cfg = PinchConfig {
            top_k: 30,
            w_read: 0.5,
            ..PinchConfig::default()
        };
        let (cands, _, _) = decode_pinch_point(
            1,
            &edges,
            &[1.0, 0.9],
            None,
            "あ",
            "",
            &lm,
            &cfg,
            &InferenceGate::none(),
        )
        .unwrap();
        assert_eq!(cands.len(), 2);

        // Disconnected surviving lattice (`max_edges_per_pos == 0`) must return empty, not a bogus `""`.
        let empty_cfg = PinchConfig {
            max_edges_per_pos: 0,
            ..PinchConfig::default()
        };
        let (empty_cands, _, _) = decode_pinch_point(
            1,
            &edges,
            &[1.0, 0.9],
            None,
            "あ",
            "",
            &lm,
            &empty_cfg,
            &InferenceGate::none(),
        )
        .unwrap();
        assert!(empty_cands.is_empty());

        // Non-finite edge scores (`NaN` / `-inf`) are skipped cleanly while finite edges still decode.
        let (nan_cands, _, _) = decode_pinch_point(
            1,
            &edges,
            &[f32::NAN, 0.9],
            None,
            "あ",
            "",
            &lm,
            &PinchConfig::default(),
            &InferenceGate::none(),
        )
        .unwrap();
        assert_eq!(nan_cands.len(), 1);
        assert_eq!(nan_cands[0].text, "い");
    }

    #[test]
    fn score_candidates_mean_continuation_gated_handles_empty_bos_skip_context_and_cancel() {
        let lm = tiny_charlm();
        let none = InferenceGate::none();

        // Empty candidate slice returns empty vec
        assert!(lm
            .score_candidates_mean_continuation_gated("", &[], &none)
            .unwrap()
            .is_empty());

        // Empty string returns NEG_INFINITY; 1-char & multi-char return finite log-probs <= 0
        let scores = lm
            .score_candidates_mean_continuation_gated("", &["", "あ", "あい"], &none)
            .unwrap();
        assert_eq!(scores.len(), 3);
        assert_eq!(scores[0], f32::NEG_INFINITY);
        assert!(scores[1].is_finite() && scores[1] <= 0.0);
        assert!(scores[2].is_finite() && scores[2] <= 0.0);

        // Verify BOS-first-char skip on empty left_context: for "あい" (2 chars),
        // mean continuation equals exact log P(い | あ), NOT (log P(あ|BOS) + log P(い|あ)) / 2.
        let full = lm.score_candidates_gated("", &["あ", "あい"], false, &none).unwrap();
        let expected_cond = (full[1] - full[0]) as f32;
        assert!(
            (scores[2] - expected_cond).abs() < 1e-4,
            "empty-context continuation should skip BOS char 0: got {}, expected {expected_cond}",
            scores[2]
        );

        // With non-empty left_context, all candidate chars (including char 0) are averaged.
        let ctx_scores = lm
            .score_candidates_mean_continuation_gated("あ", &["あい"], &none)
            .unwrap();
        let ctx_full = lm.score_candidates_gated("あ", &["あい"], false, &none).unwrap();
        let expected_ctx_mean = (ctx_full[0] / 2.0) as f32;
        assert!(
            (ctx_scores[0] - expected_ctx_mean).abs() < 1e-4,
            "non-empty context should average all chars: got {}, expected {expected_ctx_mean}",
            ctx_scores[0]
        );

        // Cancelled gate aborts cleanly
        let cancelled = InferenceGate::from_cancel(std::sync::Arc::new(
            std::sync::atomic::AtomicBool::new(true),
        ));
        assert_eq!(
            lm.score_candidates_mean_continuation_gated("", &["あい"], &cancelled),
            Err(NeuralError::Cancelled)
        );
    }

    #[test]
    fn q8_and_q8_group32_embedding_gather_matches_fp32_and_read_q8_rejects_bad_input() {
        let vocab_size = 8usize;
        let d_emb = 64usize; // 2 groups of 32

        // 1. Symmetric Q8 per-row embedding gather vs explicit FP32 reference
        let q8_scales: Vec<f32> = (0..vocab_size).map(|r| 0.01 * (r as f32 + 1.0)).collect();
        let q8_data: Vec<i8> = (0..vocab_size * d_emb)
            .map(|i| ((i % 253) as i32 - 126) as i8)
            .collect();
        let q8_table = EmbeddingTable::from_raw(
            RawTensor::Q8 {
                shape: vec![vocab_size, d_emb],
                scales: q8_scales.clone(),
                data: q8_data.clone(),
            },
            vocab_size,
            d_emb,
        )
        .unwrap();
        assert!(q8_table.lookup.is_none(), "Q8 embedding must not allocate FP32 lookup");
        let ids = [0, 3, 7, 999]; // 999 must clamp to UNK_ID (1)
        let got_q8 = q8_table.gather(&ids);
        for (row_i, &raw_id) in ids.iter().enumerate() {
            let clamped = if raw_id < vocab_size { raw_id } else { UNK_ID };
            let s = q8_scales[clamped];
            for c in 0..d_emb {
                let expected = (q8_data[clamped * d_emb + c] as f32) * s;
                assert_eq!(got_q8[[row_i, c]], expected, "Q8 gather mismatch at ({row_i}, {c})");
            }
        }

        // 2. Q8Group32 per-32-element-group embedding gather vs explicit FP32 reference
        let groups = d_emb / 32;
        let g32_scales: Vec<f32> = (0..vocab_size * groups)
            .map(|idx| 0.005 * (idx as f32 + 1.0))
            .collect();
        let g32_table = EmbeddingTable::from_raw(
            RawTensor::Q8Group32 {
                shape: vec![vocab_size, d_emb],
                scales: g32_scales.clone(),
                data: q8_data.clone(),
            },
            vocab_size,
            d_emb,
        )
        .unwrap();
        assert!(
            g32_table.lookup.is_none(),
            "Q8Group32 embedding must not allocate FP32 lookup"
        );
        let got_g32 = g32_table.gather(&ids);
        for (row_i, &raw_id) in ids.iter().enumerate() {
            let clamped = if raw_id < vocab_size { raw_id } else { UNK_ID };
            for g in 0..groups {
                let s = g32_scales[clamped * groups + g];
                for k in 0..32 {
                    let c = g * 32 + k;
                    let expected = (q8_data[clamped * d_emb + c] as f32) * s;
                    assert_eq!(
                        got_g32[[row_i, c]],
                        expected,
                        "Q8Group32 gather mismatch at ({row_i}, {c})"
                    );
                }
            }
        }

        // 3. read_exact_chunked_q8 rejects truncated streams and i8::MIN (-128 / 0x80)
        let truncated: &[u8] = &[1, 2, 3];
        assert!(read_exact_chunked_q8(&mut &truncated[..], 10, 64, "trunc").is_err());
        let bad_min: &[u8] = &[1, 0x80, 2];
        assert!(read_exact_chunked_q8(&mut &bad_min[..], 3, 64, "min").is_err());
        let valid: &[u8] = &[0x01, 0xFF, 0x7F, 0x81];
        let parsed = read_exact_chunked_q8(&mut &valid[..], 4, 64, "valid").unwrap();
        assert_eq!(parsed, vec![1i8, -1i8, 127i8, -127i8]);
    }
}
