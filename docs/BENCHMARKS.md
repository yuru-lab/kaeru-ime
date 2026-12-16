# Kaeru IME Benchmarks (`kaeru-large` / `kaeru-medium` / `kaeru-small`)

Kaeru uses the Qwen3 architecture with a 14,336-token Japanese and English ByteLevel BPE vocabulary (including all 6,355 JIS Level 1 and 2 kanji as individual tokens), no initial BOS token, and `U+EE00`–`U+EE0F` control tokens. [GGUF releases](https://huggingface.co/Yurup/kaeru-models) provide `Q8_0`, `Q5_K_M`, and `Q4_K_M`.

Each model is evaluated independently without an external reranker. Section 1 evaluates unquantized BF16 models on GPU without lexicon assistance. Section 2 evaluates quantized GGUF models on an Intel Core i5-12600 (6 cores / 12 threads), except where publisher results are cited.

---

## 1. Kaeru-Bench v1.0 (1,073 Dev Cases, BF16 / GPU)

5-axis diagnostic benchmark comparing Kaeru against open Japanese IME models ([`zenz-v3.2`](https://huggingface.co/Miwa-Keita/zenz-v3.2-small-gguf) and [`sweet-zenz-v1.2`](https://huggingface.co/haruuuuu-1256/sweet-zenz-v1.2-small-gguf)). Axis A uses beam width 10; all other axes below use greedy decoding. See [LEADERBOARD.md](../benchmarks/kaeru_bench/LEADERBOARD.md) for Beam-1, Top-3, and the 10-domain breakdown.

- **JP-Core** = `0.25·A(R@10) + 0.15·B1 + 0.15·B2 + 0.25·C + 0.20·E(With-R)` (Japanese-only composite across 5 Japanese metrics).
- **Bilingual-All** = `0.85·JP-Core + 0.15·D(Overall)`. Axis D (38 cases) also includes Japanese-side tasks (English words in Japanese, JP typo recovery), so Japanese-only models still earn partial credit on D overall even with `0.0%` on English subtasks.
- **Metrics**: `R@10 / FullSet` = top-10 homophone recall / all-homophone hit rate; `CER↓` = character error rate (lower is better); `EnSp / Guard` = English spell correction (8) / clean English no-overcorrection guard (15); `With-R (Gain)` = Top-1 with right context (`U+EE07`) and gain over no right context.

| Model (BF16) | **JP-Core** | **Bilingual-All** | A: Homophones<br>R@10 / FullSet | B1: Compounds<br>Top-1 | B2: Predicates<br>Top-1 | C: 10 Domains<br>Top-1 (CER↓) | D: Bilingual<br>EnSp / Guard | E: Right Context<br>With-R (Gain) |
| :--- | ---: | ---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **`kaeru-large`** *(97.7M)* | **87.0** | **84.2** | 87.3% / 66.6% | **91.3%** | **94.3%** | **84.4%** (1.99%) | 87.5% / 80.0% | **80.9%** (+36.0pt) |
| **`kaeru-medium`** *(55.9M)* | 82.1 | 80.5 | 86.2% / 62.0% | 87.4% | 91.1% | 76.8% (3.24%) | 87.5% / **86.7%** | 73.0% (+30.3pt) |
| **`kaeru-small`** *(33.6M)* | 78.2 | 76.8 | 85.3% / 61.1% | 84.2% | 85.4% | 69.2% (4.26%) | **100.0%** / 73.3% | 70.8% (+25.8pt) |
| *`zenz-v3.2-small`* *(~90M)* | 82.5 | 72.5 | 76.6% / 48.5% | 90.9% | 91.1% | 84.0% (**1.74%**) | 0.0% / 0.0% | 75.3% (+33.7pt) |
| *`sweet-zenz-v1.2-small`* *(~90M)* | 81.0 | 72.4 | **89.9% / 72.6%** | **91.3%** | 93.5% | 82.7% (1.92%) | 0.0% / 0.0% | 50.6% (+7.9pt) |
| *`sweet-zenz-v1.2-xsmall`* *(~23M)* | 74.2 | 65.1 | 86.4% / 62.6% | 78.7% | 83.7% | 66.2% (4.68%) | 0.0% / 0.0% | 58.4% (+21.4pt) |
| *`zenz-v3.2-xsmall`* *(~23M)* | 65.8 | 58.3 | 42.0% / 14.2% | 80.3% | 82.1% | 67.9% (4.58%) | 0.0% / 0.0% | 69.7% (+39.3pt) |

---

## 2. GGUF Evaluation (CPU 4 Threads, Core i5-12600, `--budget-ms 5000`)

Measured on public [AJIMEE-Bench](https://github.com/azooKey/AJIMEE-Bench) (200 cases) plus internal suites (not bundled in the public repo). `★` marks the three recommended release files. Only benchmarked quantizations are listed.

- **Decoding modes**:
  - **`beam` (Kaeru IME default)**: reading-constrained beam search (`cursor-beam`) with single-model self-rescoring (`α = 0.35`).
  - **`raw-greedy`**: unconstrained greedy decoding.
- **Columns**:
  - **AJIMEE Top-1 (Top-3) / MinCER↓**: exact match and [minimum CER](https://github.com/azooKey/AJIMEE-Bench/blob/main/utils.py) on 200 public cases. **Long (`>25`)** is Top-1 on the 85 readings over 25 chars.
  - **Sweet9 (`Exact / Relax`)** *(internal, 300 cases)*: 9 practical Japanese categories; `Relax` normalizes width, case, whitespace, and punctuation.
  - **EnJP / EnSp** *(internal, 20 / 20 cases)*: English words in Japanese and English spell repair (distinct from Kaeru-Bench Axis D).
  - **Unseen Holdout (`JP / EN`)** *(internal, 260 cases)*: 100 JP + 160 EN cases held out against overfitting.
  - **Blind Holdout (`JP [JIS2] / EN`)** *(internal, 200 cases)*: 100 JP + 100 EN cases frozen before pretraining; `[JIS2]` is the 30-case JIS Level 2 kanji subset of JP.
  - **p50 / p95 (4T)**: median and 95th-percentile latency across all 200 AJIMEE cases.

### Reading-Constrained Beam Search (`beam`)

| Model / Quant | Size | AJIMEE Top-1 (Top-3) | MinCER↓ | Long (`>25`) | Sweet9 (Exact / Relax) | EnJP / EnSp | Unseen Holdout (JP / EN) | Blind Holdout (JP [JIS2] / EN) | p50 / p95 (4T) |
| :--- | ---: | ---: | ---: | ---: | :---: | :---: | :---: | :---: | ---: |
| **`kaeru-large` Q8_0** | 99.6 MiB | 89.5% (**94.5%**) | **1.03%** | 82.3% | 93.7% / **96.7%** | **100%** / **95%** | 85.0% / **70.6%** | 84.0% [**100.0%**] / 70.0% | 99.0 / 325.5ms |
| **`kaeru-large` Q5_K_M** ★ | 67.3 MiB | 89.0% (93.5%) | **1.03%** | 82.3% | **94.0% / 96.7%** | **100%** / 90% | 88.0% / 69.4% | **85.0% [100.0%]** / 69.0% | 96.4 / 310.6ms |
| **`kaeru-large` Q4_K_M** | 58.2 MiB | **90.0% (94.5%)** | 1.49% | **84.7%** | **94.0% / 96.7%** | **100%** / 85% | 88.0% / 68.8% | **85.0% [100.0%]** / 71.0% | 78.7 / 266.8ms |
| **`kaeru-medium` Q5_K_M** ★ | 39.3 MiB | 81.5% (91.0%) | 2.08% | 70.6% | 91.0% / 94.7% | 95% / **95%** | 87.0% / **70.6%** | 81.0% [96.7%] / 70.0% | 87.1 / 287.1ms |
| **`kaeru-medium` Q4_K_M** | 34.7 MiB | 79.0% (90.5%) | 2.71% | 69.4% | 90.7% / 93.3% | 95% / **95%** | 85.0% / **70.6%** | 80.0% [96.7%] / 68.0% | 54.1 / 191.9ms |
| **`kaeru-small` Q5_K_M** | 23.9 MiB | 73.0% (84.5%) | 3.78% | 69.4% | 90.3% / 93.0% | 95% / 85% | 87.0% / 68.8% | 74.0% [90.0%] / **78.0%** | 39.7 / 149.8ms |
| **`kaeru-small` Q4_K_M** ★ | 21.2 MiB | 74.5% (85.0%) | 3.32% | 69.4% | 90.7% / 92.7% | 95% / 90% | 85.0% / **70.6%** | 76.0% [90.0%] / 74.0% | 36.0 / 127.3ms |
| *`sweet-zenz-v1.2-small` Q8_0* *(Ref)* | 94.4 MiB | 88.5% (—) | 1.62% | — | 88.7% / 94.0% | *(JP only)* | **89.0%** / — | — | 57.5 / 198.7ms |
| *`zenz-v3.2-small` Q5_K_M* *(Ref)* | 70.4 MiB | 85.5% (—) | 1.79% | — | 88.7% / 93.7% | *(JP only)* | 86.0% / — | — | 65.1 / 217.0ms |
| *`sweet-zenz-v1.2-xsmall` Q8_0* *(Ref)* | 24.6 MiB | 73.5% (—) | 3.92% | — | 84.0% / 90.3% | *(JP only)* | 85.0% / — | — | **18.3 / 70.0ms** |
| *`zenz-v3.2-xsmall` Q5_K_M* *(Ref)* | 20.0 MiB | 72.0% (—) | 5.29% | — | 84.0% / 91.0% | *(JP only)* | 82.0% / — | — | 20.6 / 78.1ms |

*Reference rows are our measurements using `cursor-beam` without self-rescoring (`α = 0.0`). `—` indicates unmeasured or JP-only.*

### Greedy Decoding (`raw-greedy`)

| Model / Quant | Size | AJIMEE Top-1 | MinCER↓ | Long (`>25`) | Sweet9 (Exact / Relax) | EnJP / EnSp | Unseen Holdout (JP / EN) | Blind Holdout (JP [JIS2] / EN) | p50 / p95 (4T) |
| :--- | ---: | ---: | ---: | ---: | :---: | :---: | :---: | :---: | ---: |
| **`kaeru-large` Q8_0** | 99.6 MiB | 87.5% | **1.20%** | **80.0%** | **93.3% / 96.0%** | **95%** / 80% | **88.0%** / 64.4% | 85.0% [96.7%] / 69.0% | 60.5 / 186.7ms |
| **`kaeru-large` Q5_K_M** ★ | 67.3 MiB | 85.5% | 1.47% | 77.7% | 93.0% / **96.0%** | **95%** / 75% | 87.0% / 64.4% | **86.0% [100.0%]** / 69.0% | 50.9 / 150.6ms |
| **`kaeru-medium` Q5_K_M** ★ | 39.3 MiB | 80.5% | 2.57% | 71.8% | 92.3% / 95.3% | **95% / 85%** | 84.0% / **66.2%** | 85.0% [96.7%] / 68.0% | 41.9 / 122.4ms |
| **`kaeru-medium` Q4_K_M** | 34.7 MiB | 78.0% | 2.83% | 68.2% | 91.3% / 94.3% | **95%** / 80% | 85.0% / **66.2%** | 84.0% [93.3%] / 65.0% | 27.3 / 83.5ms |
| **`kaeru-small` Q5_K_M** | 23.9 MiB | 73.5% | 3.95% | 67.1% | 91.0% / 94.3% | **95%** / 70% | 83.0% / 61.9% | 79.0% [93.3%] / **72.0%** | 17.9 / 53.3ms |
| **`kaeru-small` Q4_K_M** ★ | 21.2 MiB | 71.0% | 4.27% | 65.9% | 91.7% / 95.0% | **95%** / 70% | 84.0% / 63.8% | 79.0% [93.3%] / 69.0% | **15.2 / 45.4ms** |
| [sweet-zenz-v1.2-small](https://huggingface.co/haruuuuu-1256/sweet-zenz-v1.2-small-gguf) Q8_0 *(Pub)* | 94.4 MiB | **88.5%** | 1.60% | — | — | — | — | — | — |
| [sweet-zenz-v1.2-small](https://huggingface.co/haruuuuu-1256/sweet-zenz-v1.2-small-gguf) Q5_K_M *(Pub)* | 66.1 MiB | 86.0% | 1.89% | — | — | — | — | — | — |
| [sweet-zenz-v1.2-xsmall](https://huggingface.co/haruuuuu-1256/sweet-zenz-v1.2-xsmall-gguf) Q8_0 *(Pub)* | 24.6 MiB | 72.0% | 4.05% | — | — | — | — | — | — |
| [sweet-zenz-v1.2-xsmall](https://huggingface.co/haruuuuu-1256/sweet-zenz-v1.2-xsmall-gguf) Q5_K_M *(Pub)* | 17.6 MiB | 71.5% | 4.30% | — | — | — | — | — | — |

*(Pub) rows are publisher-reported AJIMEE scores from the sweet-zenz model cards; runtime settings may differ. Equivalent publisher greedy scores were not available for `zenz-v3.2`.*

<details>
<summary>CPU Thread Scaling (1T / 2T / 4T / 6T) &amp; Memory Footprint (separate run on i5-12600)</summary>

This separate run measures within-row thread scaling using the **first 40 AJIMEE cases for Large** and **all 200 for Medium and Small** (use Section 2 for cross-model timing comparisons). `RSS (Anon / Total)` reports resident heap/KV-cache memory vs. total RSS including mmap'd model and lexicon files (range across modes).

| Model / Quant | Size | `raw-greedy` p50 (1T / 2T / 4T / 6T) | `beam` p50 (1T / 2T / 4T / 6T) | RSS (Anon / Total, 4T) |
| :--- | ---: | :---: | :---: | ---: |
| **`kaeru-large` Q5_K_M** ★ | 67.3 MiB | 152.7 / 87.3 / 54.3 / 54.3ms | 310.7 / 177.1 / 120.7 / 103.5ms | 48–66 / 144–187 MiB |
| **`kaeru-large` Q4_K_M** | 58.2 MiB | 121.1 / 72.4 / 48.6 / 48.2ms | 235.1 / 144.3 / 93.7 / 86.7ms | 89–107 / 175–218 MiB |
| **`kaeru-medium` Q5_K_M** ★ | 39.3 MiB | 93.5 / 56.2 / 40.7 / 34.9ms | 174.6 / 118.5 / 83.7 / 75.7ms | 47–66 / 129–170 MiB |
| **`kaeru-medium` Q4_K_M** | 34.7 MiB | 79.3 / 46.1 / 34.1 / 29.4ms | 146.8 / 89.5 / 60.6 / 58.3ms | 68–86 / 145–186 MiB |
| **`kaeru-small` Q5_K_M** | 23.9 MiB | 44.4 / 30.3 / 24.4 / 20.1ms | 98.6 / 73.4 / 42.3 / 37.0ms | 46–70 / 112–159 MiB |
| **`kaeru-small` Q4_K_M** ★ | 21.2 MiB | 35.6 / 22.7 / 15.0 / 13.7ms | 81.7 / 50.5 / 35.0 / 31.9ms | 58–82 / 121–168 MiB |

</details>

---

## 3. Reproducing Benchmarks

### Kaeru-Bench v1.0

```bash
./scripts/kaeru-bench info
./scripts/kaeru-bench compare --domains
```

See [benchmarks/kaeru_bench/README.md](../benchmarks/kaeru_bench/README.md) to evaluate a checkpoint.

### AJIMEE on Linux (200 cases)

Save the [AJIMEE evaluation file](https://github.com/azooKey/AJIMEE-Bench/blob/main/JWTD_v2/v1/evaluation_items.json) (CC BY-SA 3.0) as `benchmarks/ajimee_bench_v1.json` and place [Large Q5_K_M](https://huggingface.co/Yurup/kaeru-models/blob/main/kaeru-large-Q5_K_M.gguf) in `models/`. Run from the repository root (confirm the output reports `ajimee.n = 200`):

```bash
cargo build --release -p kaeru-engine --bin kaeru-engine-bench
LLAMA_LIB_DIR="${KAERU_LLAMA_DIR:-/usr/lib/kaeru-ime/lib}"
LD_LIBRARY_PATH="$LLAMA_LIB_DIR" \
  ./target/release/kaeru-engine-bench \
  --llama-dylib "$LLAMA_LIB_DIR/libllama.so" \
  --lexicon-dir "${KAERU_LEXICON_DIR:-/usr/share/kaeru-ime/lexicon}" \
  --model models/kaeru-large-Q5_K_M.gguf \
  --mode cursor-beam --self-rescore-alpha 0.35 --prompt-format zenz --threads 4 --budget-ms 5000
```

For greedy decoding, replace `--mode cursor-beam --self-rescore-alpha 0.35` with `--mode raw-greedy`.
