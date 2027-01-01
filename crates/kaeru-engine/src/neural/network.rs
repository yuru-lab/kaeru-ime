//! BiGRU reading encoder and attention refinement block for the Pure Rust v2 Explorer.
use super::{
    weights::{ExplorerEmbedding, Linear, Matrix, Norm, Weights},
    InferenceGate, NeuralError,
};
use ndarray::{s, Array1, ArrayView2};

struct Gru {
    input: Linear,
    recurrent: Matrix,
    recurrent_bias: Array1<f32>,
}

impl Gru {
    fn load(w: &mut Weights, layer: usize, reverse: bool) -> Result<Self, String> {
        let width = w.gru_width;
        let d_emb = w.d_emb;
        let suffix = if reverse { "_reverse" } else { "" };
        let mut load = |kind: &str, cols| {
            let key = |name: &str| format!("base.base.encoder.{name}_{kind}_l{layer}{suffix}");
            Ok::<_, String>(Linear {
                weight: w.matrix(&key("weight"), 3 * width, cols)?,
                bias: w.vector(&key("bias"), 3 * width)?,
            })
        };
        let input = load("ih", if layer == 0 { d_emb } else { 2 * width })?;
        let recurrent = load("hh", width)?;
        // Store all gates for each input together so the inner loop can vectorize.
        Ok(Self {
            input,
            recurrent: recurrent.weight.t().as_standard_layout().into_owned(),
            recurrent_bias: recurrent.bias,
        })
    }

    fn run(&self, x: ArrayView2<f32>, reverse: bool, out: &mut Matrix) {
        match self.recurrent.nrows() {
            96 => self.run_width::<96, 288>(x, reverse, out),
            128 => self.run_width::<128, 384>(x, reverse, out),
            288 => self.run_width::<288, 864>(x, reverse, out),
            784 => self.run_width::<784, 2352>(x, reverse, out),
            _ => unreachable!("GRU dimensions validated at load"),
        }
    }

    fn run_width<const H: usize, const G: usize>(
        &self,
        x: ArrayView2<f32>,
        reverse: bool,
        out: &mut Matrix,
    ) {
        debug_assert_eq!(G, 3 * H);
        let gates = self.input.apply(x.view());
        let mut h = Array1::zeros(H);
        let offset = if reverse { H } else { 0 };
        let weights = self.recurrent.as_slice().unwrap().as_chunks::<G>().0;
        let groups = weights.as_chunks::<4>().0;
        for t in 0..x.nrows() {
            let i = if reverse { x.nrows() - 1 - t } else { t };
            let a = gates.row(i);
            let mut b = [0_f32; G];
            for ([p, q, r, s], &[w, x, y, z]) in
                groups.iter().zip(h.as_slice().unwrap().as_chunks::<4>().0)
            {
                for j in 0..G {
                    b[j] += (p[j] * w + q[j] * x) + (r[j] * y + s[j] * z);
                }
            }
            for (v, bias) in b.iter_mut().zip(&self.recurrent_bias) {
                *v += bias;
            }
            for j in 0..H {
                let reset = sigmoid(a[j] + b[j]);
                let update = sigmoid(a[j + H] + b[j + H]);
                let next = (a[j + 2 * H] + reset * b[j + 2 * H]).tanh();
                h[j] = next + update * (h[j] - next);
            }
            out.slice_mut(s![i, offset..offset + H]).assign(&h);
        }
    }
}

fn sigmoid(x: f32) -> f32 {
    1. / (1. + (-x).exp())
}

// Approximate the normal CDF in GELU (Abramowitz and Stegun 26.2.17).
fn gelu(x: f32) -> f32 {
    let t = 1. / (1. + 0.2316419 * x.abs());
    let p =
        t * (0.31938154 + t * (-0.35656378 + t * (1.7814779 + t * (-1.8212559 + t * 1.3302745))));
    let tail = p * 0.3989423 * (-0.5 * x * x).exp();
    x * if x < 0. { tail } else { 1. - tail }
}

pub(super) struct Encoder {
    layers: [[Gru; 2]; 2],
    gru_width: usize,
}

impl Encoder {
    pub fn load(w: &mut Weights) -> Result<Self, String> {
        let width = w.gru_width;
        let mut layer = |i| Ok::<_, String>([Gru::load(w, i, false)?, Gru::load(w, i, true)?]);
        Ok(Self {
            layers: [layer(0)?, layer(1)?],
            gru_width: width,
        })
    }

    pub fn encode(
        &self,
        embedding: &ExplorerEmbedding,
        ids: &[usize],
        gate: &InferenceGate,
    ) -> Result<Matrix, NeuralError> {
        gate.check()?;
        let width = self.gru_width;
        let len = ids.len();
        let x = embedding.gather(ids);
        let mut lower = Matrix::zeros((len, 2 * width));
        self.layers[0][0].run(x.view(), false, &mut lower);
        gate.check()?;
        self.layers[0][1].run(x.view(), true, &mut lower);
        gate.check()?;
        let mut upper = Matrix::zeros((len, 2 * width));
        self.layers[1][0].run(lower.view(), false, &mut upper);
        gate.check()?;
        self.layers[1][1].run(lower.view(), true, &mut upper);
        gate.check()?;
        Ok(upper)
    }
}

pub(super) struct Block {
    norm: Norm,
    query: Linear,
    kv: Linear,
    out: Linear,
    ff_norm: Norm,
    up: Linear,
    down: Linear,
    final_norm: Norm,
    readout: Linear,
}

impl Block {
    pub fn load(w: &mut Weights) -> Result<Self, String> {
        let d = w.d_blk;
        let d_emb = w.d_emb;
        Ok(Self {
            norm: w.norm("add.blocks.0.norm", d)?,
            query: w.linear("add.blocks.0.query", d, d)?,
            kv: w.linear("add.blocks.0.kv", d, 2 * d)?,
            out: w.linear("add.blocks.0.out", d, d)?,
            ff_norm: w.norm("add.blocks.0.ff.0", d)?,
            up: w.linear("add.blocks.0.ff.1", d, 2 * d)?,
            down: w.linear("add.blocks.0.ff.3", 2 * d, d)?,
            final_norm: w.norm("add.readout.0", d)?,
            readout: w.linear("add.readout.1", d, d_emb)?,
        })
    }

    pub fn step(&self, state: &mut Matrix, memory: &mut Option<Matrix>) -> Matrix {
        let z = self.norm.apply(state.clone());
        let kv = memory.get_or_insert_with(|| self.kv.apply(z.view()));
        let query = self.query.apply(z.view());
        let attn = attention(query.view(), kv.view());
        *state += &self.out.apply(attn.view());
        let mut f = self.up.apply(self.ff_norm.apply(state.clone()).view());
        f.mapv_inplace(gelu);
        *state += &self.down.apply(f.view());
        self.readout
            .apply(self.final_norm.apply(state.clone()).view())
    }
}

fn attention(q: ArrayView2<f32>, kv: ArrayView2<f32>) -> Matrix {
    let d = q.ncols();
    let mut y = Matrix::zeros(q.dim());
    for start in (0..d).step_by(32) {
        let key = kv.slice(s![.., start..start + 32]);
        let values = kv.slice(s![.., d + start..d + start + 32]);
        let mut p = q.slice(s![.., start..start + 32]).dot(&key.t());
        for mut row in p.rows_mut() {
            let peak = row.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            row.mapv_inplace(|x| ((x - peak) / 32f32.sqrt()).exp());
            let sum = row.sum();
            row /= sum;
        }
        y.slice_mut(s![.., start..start + 32])
            .assign(&p.dot(&values));
    }
    y
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heads_do_not_share_values() {
        let q = Matrix::zeros((2, 128));
        let kv = Matrix::from_shape_fn((2, 256), |(r, c)| (r * 2 + c) as f32);
        let a = attention(q.view(), kv.view());
        for j in 0..128 {
            assert_eq!(a[[1, j]], (129 + j) as f32);
        }
        assert!((gelu(-1.) + 0.15865525).abs() < 1e-6);
    }
}
