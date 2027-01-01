//! `KRUPH3SL` slim binary weight loader for the Pure Rust v2 Explorer (`explorer.k3`).
use ndarray::{Array1, Array2, ArrayView2};
use std::{collections::HashMap, io::Read};

pub(super) const EXPLORER_MAGIC: &[u8; 8] = b"KRUPH3SL";
const MAX_TENSOR_ELEMENTS: usize = 64 * 1024 * 1024;

pub(super) type Matrix = Array2<f32>;
pub(super) type Vocab = HashMap<char, usize>;

pub(super) enum ExplorerEmbedding {
    F32(Matrix),
    Q8 {
        rows: usize,
        cols: usize,
        scales: Vec<f32>,
        data: Vec<i8>,
    },
}

impl ExplorerEmbedding {
    #[inline]
    pub fn ncols(&self) -> usize {
        match self {
            Self::F32(m) => m.ncols(),
            Self::Q8 { cols, .. } => *cols,
        }
    }

    pub fn gather(&self, ids: &[usize]) -> Matrix {
        let cols = self.ncols();
        let mut out = Matrix::zeros((ids.len(), cols));
        match self {
            Self::F32(m) => {
                for (i, &id) in ids.iter().enumerate() {
                    out.row_mut(i).assign(&m.row(id));
                }
            }
            Self::Q8 {
                rows,
                cols,
                scales,
                data,
            } => {
                let dst = out.as_slice_mut().unwrap();
                for (i, &id) in ids.iter().enumerate() {
                    let r = id.min(rows - 1);
                    let sc = scales[r];
                    let src = &data[r * cols..(r + 1) * cols];
                    let row = &mut dst[i * cols..(i + 1) * cols];
                    for (d, &q) in row.iter_mut().zip(src) {
                        *d = (q as f32) * sc;
                    }
                }
            }
        }
        out
    }

    #[inline]
    pub fn add_row_into(&self, id: usize, dst: &mut [f32]) {
        match self {
            Self::F32(m) => {
                let row = m.row(id);
                for (d, &v) in dst.iter_mut().zip(row.iter()) {
                    *d += v;
                }
            }
            Self::Q8 {
                rows,
                cols,
                scales,
                data,
            } => {
                let r = id.min(rows - 1);
                let sc = scales[r];
                let src = &data[r * cols..(r + 1) * cols];
                for (d, &q) in dst.iter_mut().zip(src) {
                    *d += (q as f32) * sc;
                }
            }
        }
    }

    #[inline]
    pub fn write_row(&self, id: usize, dst: &mut [f32]) {
        match self {
            Self::F32(m) => {
                let row = m.row(id);
                for (d, &v) in dst.iter_mut().zip(row.iter()) {
                    *d = v;
                }
            }
            Self::Q8 {
                rows,
                cols,
                scales,
                data,
            } => {
                let r = id.min(rows - 1);
                let sc = scales[r];
                let src = &data[r * cols..(r + 1) * cols];
                for (d, &q) in dst.iter_mut().zip(src) {
                    *d = (q as f32) * sc;
                }
            }
        }
    }

    #[inline]
    pub fn dot_row(&self, id: usize, v: &[f32]) -> f32 {
        match self {
            Self::F32(m) => m
                .row(id)
                .iter()
                .zip(v.iter())
                .map(|(&a, &b)| a * b)
                .sum(),
            Self::Q8 {
                rows,
                cols,
                scales,
                data,
            } => {
                let r = id.min(rows - 1);
                let sc = scales[r];
                let src = &data[r * cols..(r + 1) * cols];
                let mut acc = 0.0_f32;
                for (&q, &x) in src.iter().zip(v.iter()) {
                    acc += (q as f32) * x;
                }
                acc * sc
            }
        }
    }
}

enum RawWeight {
    F32(Vec<f32>),
    Q8 { scales: Vec<f32>, data: Vec<i8> },
}

pub(super) struct Weights {
    tensors: HashMap<String, (Vec<usize>, RawWeight)>,
    pub gru_width: usize,
    pub d_emb: usize,
    pub d_blk: usize,
    pub d_bi: usize,
}

#[derive(serde::Deserialize)]
struct SlimHeader {
    d_emb: usize,
    gru_width: usize,
    d_blk: usize,
    d_bi: usize,
    tensors: Vec<(String, Vec<usize>, String)>,
}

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
            return Err(format!("Truncated {label}: expected {total} bytes, got {}", out.len()));
        }
        out.extend_from_slice(&buf[..n]);
        remaining -= n;
    }
    Ok(out)
}

fn read_u32(r: &mut impl Read) -> Result<u32, String> {
    let mut bytes = [0; 4];
    r.read_exact(&mut bytes)
        .map_err(|e| format!("Truncated explorer header: {e}"))?;
    Ok(u32::from_le_bytes(bytes))
}

impl Weights {
    pub fn read(mut r: impl Read) -> Result<(Vocab, Self), String> {
        let mut magic = [0; 8];
        r.read_exact(&mut magic)
            .map_err(|e| format!("Missing explorer signature: {e}"))?;
        if &magic != EXPLORER_MAGIC {
            return Err("Expected KRUPH3SL magic in explorer.k3.".into());
        }
        let mut vocab = Vocab::new();
        for id in 4..8192 {
            let ch = char::from_u32(read_u32(&mut r)?)
                .ok_or_else(|| format!("Invalid Unicode at character ID {id}"))?;
            if vocab.insert(ch, id).is_some() {
                return Err(format!("Repeated character at ID {id}"));
            }
        }
        let size = read_u32(&mut r)? as usize;
        if size > 32768 {
            return Err(format!(
                "Explorer tensor header has {size} bytes, maximum 32768"
            ));
        }
        let mut header = vec![0; size];
        r.read_exact(&mut header)
            .map_err(|e| format!("Truncated explorer tensor header: {e}"))?;
        let meta: SlimHeader = serde_json::from_slice(&header)
            .map_err(|e| format!("Invalid explorer tensor header: {e}"))?;
        if !matches!(meta.gru_width, 96 | 128 | 288 | 784) {
            return Err(format!(
                "Unsupported explorer gru_width {}, expected one of 96, 128, 288, 784",
                meta.gru_width
            ));
        }
        if meta.d_emb == 0 || meta.d_bi == 0 {
            return Err(format!(
                "Unsupported explorer dimensions d_emb={} d_bi={}, expected positive values",
                meta.d_emb, meta.d_bi
            ));
        }
        if meta.d_blk == 0 || !meta.d_blk.is_multiple_of(32) {
            return Err(format!(
                "Unsupported explorer d_blk {}, expected positive multiple of 32",
                meta.d_blk
            ));
        }
        let mut tensors = HashMap::new();
        for (name, shape, dtype) in meta.tensors {
            let n = shape
                .iter()
                .try_fold(1usize, |v, &x| v.checked_mul(x))
                .filter(|&v| v > 0 && v <= MAX_TENSOR_ELEMENTS)
                .ok_or_else(|| format!("Invalid explorer tensor shape for {name}: {shape:?}"))?;
            let values = match dtype.as_str() {
                "f32" => {
                    let bytes = n
                        .checked_mul(4)
                        .ok_or_else(|| format!("Byte size overflow for {name}"))?;
                    let buf = read_exact_chunked(&mut r, bytes, &format!("f32 tensor {name}"))?;
                    let vec: Vec<f32> = buf
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|&c| f32::from_le_bytes(c))
                        .collect();
                    if !vec.iter().all(|x| x.is_finite()) {
                        return Err(format!("Non-finite explorer tensor {name}"));
                    }
                    RawWeight::F32(vec)
                }
                "q8" => {
                    if shape.len() != 2 {
                        return Err(format!("q8 tensor {name} must be 2D, got {shape:?}"));
                    }
                    let (rows, cols) = (shape[0], shape[1]);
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
                    if !scales.iter().all(|&s| (128.0_f32 * s).is_finite()) {
                        return Err(format!("Non-finite q8 scales in explorer tensor {name}"));
                    }
                    let qbuf = read_exact_chunked(&mut r, rows * cols, &format!("q8 data {name}"))?;
                    if name == "base.base.emb.weight" {
                        let data: Vec<i8> = qbuf.into_iter().map(|b| b as i8).collect();
                        RawWeight::Q8 { scales, data }
                    } else {
                        let mut out = Vec::with_capacity(rows * cols);
                        for (ri, &sc) in scales.iter().enumerate() {
                            let row = &qbuf[ri * cols..(ri + 1) * cols];
                            for &b in row {
                                out.push((b as i8 as f32) * sc);
                            }
                        }
                        RawWeight::F32(out)
                    }
                }
                other => return Err(format!("Unknown explorer dtype {other:?} for {name}")),
            };
            if tensors.contains_key(&name) {
                return Err(format!("Duplicate explorer tensor {name}"));
            }
            tensors.insert(name, (shape, values));
        }
        if r.read(&mut [0]).map_err(|e| e.to_string())? != 0 {
            return Err("Trailing bytes in explorer.k3".into());
        }
        Ok((
            vocab,
            Self {
                tensors,
                gru_width: meta.gru_width,
                d_emb: meta.d_emb,
                d_blk: meta.d_blk,
                d_bi: meta.d_bi,
            },
        ))
    }

    pub fn has(&self, name: &str) -> bool {
        self.tensors.contains_key(name)
    }

    fn take(&mut self, name: &str, expected: &[usize]) -> Result<Vec<f32>, String> {
        let (shape, raw) = self
            .tensors
            .remove(name)
            .ok_or_else(|| format!("Missing explorer tensor {name}"))?;
        if shape != expected {
            return Err(format!("{name} has shape {shape:?}, expected {expected:?}"));
        }
        match raw {
            RawWeight::F32(data) => Ok(data),
            RawWeight::Q8 { scales, data } => {
                let rows = expected[0];
                let cols = expected[1];
                let mut out = Vec::with_capacity(rows * cols);
                for (ri, &sc) in scales.iter().enumerate() {
                    let row = &data[ri * cols..(ri + 1) * cols];
                    for &q in row {
                        out.push((q as f32) * sc);
                    }
                }
                Ok(out)
            }
        }
    }

    pub fn embedding(&mut self, name: &str, rows: usize, cols: usize) -> Result<ExplorerEmbedding, String> {
        let (shape, raw) = self
            .tensors
            .remove(name)
            .ok_or_else(|| format!("Missing explorer tensor {name}"))?;
        if shape != [rows, cols] {
            return Err(format!("{name} has shape {shape:?}, expected [{rows}, {cols}]"));
        }
        match raw {
            RawWeight::F32(data) => Ok(ExplorerEmbedding::F32(
                Matrix::from_shape_vec((rows, cols), data).map_err(|e| e.to_string())?,
            )),
            RawWeight::Q8 { scales, data } => Ok(ExplorerEmbedding::Q8 {
                rows,
                cols,
                scales,
                data,
            }),
        }
    }

    pub fn scalar(&mut self, name: &str) -> Result<f32, String> {
        Ok(self.take(name, &[])?[0])
    }
    pub fn vector(&mut self, name: &str, n: usize) -> Result<Array1<f32>, String> {
        Ok(Array1::from(self.take(name, &[n])?))
    }
    pub fn matrix(&mut self, name: &str, m: usize, n: usize) -> Result<Matrix, String> {
        Matrix::from_shape_vec((m, n), self.take(name, &[m, n])?).map_err(|e| e.to_string())
    }
    pub fn linear(&mut self, name: &str, input: usize, output: usize) -> Result<Linear, String> {
        Ok(Linear {
            weight: self.matrix(&format!("{name}.weight"), output, input)?,
            bias: self.vector(&format!("{name}.bias"), output)?,
        })
    }
    pub fn norm(&mut self, name: &str, width: usize) -> Result<Norm, String> {
        Ok(Norm(
            self.vector(&format!("{name}.weight"), width)?,
            self.vector(&format!("{name}.bias"), width)?,
        ))
    }
}

pub(super) struct Linear {
    pub weight: Matrix,
    pub bias: Array1<f32>,
}

impl Linear {
    pub fn apply(&self, x: ArrayView2<f32>) -> Matrix {
        let mut out = x.dot(&self.weight.t());
        out += &self.bias;
        out
    }
}

pub(super) struct Norm(Array1<f32>, Array1<f32>);

impl Norm {
    pub fn apply(&self, mut x: Matrix) -> Matrix {
        for mut row in x.rows_mut() {
            let mean = row.sum() / row.len() as f32;
            row -= mean;
            let inv = (row.dot(&row) / row.len() as f32 + 1e-5).sqrt().recip();
            row *= inv;
            row *= &self.0;
            row += &self.1;
        }
        x
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_magic_and_truncated_explorer_weights() {
        assert!(Weights::read(&b"wrongfmt"[..]).is_err());
        assert!(Weights::read(&b"KRUPH3SL"[..]).is_err());
        let mut data = EXPLORER_MAGIC.to_vec();
        data.extend((4u32..8192).flat_map(u32::to_le_bytes));
        let header = br#"{"d_emb":64,"gru_width":999,"d_blk":64,"d_bi":32,"tensors":[]}"#;
        data.extend((header.len() as u32).to_le_bytes());
        data.extend(header);
        assert!(Weights::read(&data[..]).is_err());

        // Oversized tensor shape must fail cleanly instead of attempting OOM allocation.
        let mut huge = EXPLORER_MAGIC.to_vec();
        huge.extend((4u32..8192).flat_map(u32::to_le_bytes));
        let h_huge = br#"{"d_emb":64,"gru_width":96,"d_blk":64,"d_bi":32,"tensors":[["x",[100000000,100],"f32"]]}"#;
        huge.extend((h_huge.len() as u32).to_le_bytes());
        huge.extend(h_huge);
        assert!(Weights::read(&huge[..]).is_err());
    }

    #[test]
    fn explorer_embedding_q8_and_on_demand_projections_match_fp32_precomputed() {
        let rows = 16usize;
        let cols = 96usize;
        let d_bi = 32usize;
        let scales: Vec<f32> = (0..rows).map(|r| 0.015 * (r as f32 + 1.0)).collect();
        let data: Vec<i8> = (0..rows * cols)
            .map(|i| ((i % 251) as i32 - 125) as i8)
            .collect();
        let fp32_flat: Vec<f32> = (0..rows)
            .flat_map(|r| {
                let s = scales[r];
                data[r * cols..(r + 1) * cols]
                    .iter()
                    .map(move |&q| (q as f32) * s)
            })
            .collect();
        let emb_mat = Matrix::from_shape_vec((rows, cols), fp32_flat).unwrap();
        let emb_f32 = ExplorerEmbedding::F32(emb_mat.clone());
        let emb_q8 = ExplorerEmbedding::Q8 {
            rows,
            cols,
            scales,
            data,
        };

        // 1. gather / add_row_into / write_row / dot_row parity
        let ids = [0, 5, 15, 2];
        assert_eq!(emb_q8.gather(&ids), emb_f32.gather(&ids));

        let mut acc_q8 = vec![0.0_f32; cols];
        let mut acc_f32 = vec![0.0_f32; cols];
        for &id in &ids {
            emb_q8.add_row_into(id, &mut acc_q8);
            emb_f32.add_row_into(id, &mut acc_f32);
        }
        assert_eq!(acc_q8, acc_f32);

        let mut row_q8 = vec![0.0_f32; cols];
        let mut row_f32 = vec![0.0_f32; cols];
        emb_q8.write_row(7, &mut row_q8);
        emb_f32.write_row(7, &mut row_f32);
        assert_eq!(row_q8, row_f32);

        // 2. On-demand spelling_proj (`(q @ W_s) · E[id]`) vs precomputed `(E @ W_s^T)[id] · q`
        let w_spell = Matrix::from_shape_fn((32, cols), |(r, c)| ((r * 13 + c * 7) % 19) as f32 * 0.05 - 0.45);
        let q = Array1::from_shape_fn(32, |k| (k as f32 - 16.0) * 0.1);
        let precomputed_spell = emb_mat.dot(&w_spell.t());
        let q_emb = q.dot(&w_spell);
        for id in [1, 4, 12] {
            let expected = q.dot(&precomputed_spell.row(id));
            let got = emb_q8.dot_row(id, q_emb.as_slice().unwrap());
            assert!(
                (got - expected).abs() < 1e-4,
                "spelling projection mismatch for id={id}: got={got}, expected={expected}"
            );
        }

        // 3. On-demand bigram_proj (`(W_L E[prev]) · (W_R E[next])`) vs precomputed `left_b[prev] · right_b[next]`
        let w_left = Matrix::from_shape_fn((d_bi, cols), |(r, c)| ((r * 11 + c * 3) % 17) as f32 * 0.04 - 0.3);
        let w_right = Matrix::from_shape_fn((d_bi, cols), |(r, c)| ((r * 5 + c * 9) % 23) as f32 * 0.03 - 0.3);
        let pre_l = emb_mat.dot(&w_left.t());
        let pre_r = emb_mat.dot(&w_right.t());
        let (prev, next) = (3, 11);
        let expected_bi = pre_l.row(prev).dot(&pre_r.row(next));
        let mut ep = vec![0.0_f32; cols];
        let mut en = vec![0.0_f32; cols];
        emb_q8.write_row(prev, &mut ep);
        emb_q8.write_row(next, &mut en);
        let wl_sl = w_left.as_slice().unwrap();
        let wr_sl = w_right.as_slice().unwrap();
        let mut got_bi = 0.0_f32;
        for k in 0..d_bi {
            let lr = &wl_sl[k * cols..(k + 1) * cols];
            let rr = &wr_sl[k * cols..(k + 1) * cols];
            let la: f32 = lr.iter().zip(&ep).map(|(&a, &b)| a * b).sum();
            let ra: f32 = rr.iter().zip(&en).map(|(&a, &b)| a * b).sum();
            got_bi += la * ra;
        }
        assert!(
            (got_bi - expected_bi).abs() <= 1e-5 * expected_bi.abs().max(1.0),
            "bigram projection mismatch: got={got_bi}, expected={expected_bi}"
        );
    }
}
