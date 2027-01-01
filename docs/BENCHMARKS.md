# Kaeru IME Benchmarks

## Current: v0.4.0 Pure Rust v2 (`kaeru-v2-20m`)

Starting with **v0.4.0**, Kaeru IME uses the 100% Pure Rust v2 engine (`explorer.k3` 1.47 MiB + `charlm.kclm` 18.39 MiB + read-only `.klex` lexicons, zero `llama.cpp`/GGUF dependencies). Measured on Linux x86_64 (Intel Core i5-12600, single-threaded SIMD):

- **Release Quality Gate (100 cases, `scripts/release_quality.py`)**: Total **86.2** (+9.0 pt vs v0.3.6 `77.2`) — `daily=100.0`, `business=100.0`, `homophone=100.0`, `long=87.0`, `typo=41.0`, `tech=100.0`, `mixed=68.0`, `prediction=66.0`; `key_p95_ms=0.05 ms`, `short_p95_ms=180.8 ms`.
- **AJIMEE v1 (200 cases, `neural_engine_tests --ignored --release`)**: Pinch-Point Beam **172/200 (86.00%, p50=60.6 ms)**, Fast **167/200 (83.50%, p50=40.0 ms)**, mid-flight cancel **0.12 ms**, cold open **49.6 ms**, reload **23.0 ms**.
- **Startup & Memory (`kaeru-ime` release)**: cold startup **66.3 ms**, hot `RssAnon` **58.0 MiB**.

---

## Historical: v0.3 GGUF / `llama.cpp` Archive (`kaeru-large` / `kaeru-medium` / `kaeru-small`)

> **Historical archive (v0.1–v0.3.6)**: The GGUF / `llama.cpp` sections below document the retired v0.3 Qwen3 backend kept for longitudinal comparison.

Kaeru v0.3 used the Qwen3 architecture with a 14,336-token Japanese and English ByteLevel BPE vocabulary (including all 6,355 JIS Level 1 and 2 kanji as individual tokens), no initial BOS token, and `U+EE00`–`U+EE0F` control tokens. [GGUF releases](https://huggingface.co/Yurup/kaeru-models) provided `F16` (unquantized), `Q8_0`, `Q5_K_M`, and `Q4_K_M`.

Each model is evaluated independently without an external reranker. Section 1 evaluates unquantized BF16 models on GPU without lexicon assistance. Section 2 evaluates GGUF models on an Intel Core i5-12600 (6 cores / 12 threads), except where publisher results are cited.

---

## 1. Kaeru-Bench v1.0 (1,073 Dev Cases, BF16 / GPU)

5-axis diagnostic benchmark comparing Kaeru against open Japanese IME models ([`zenz-v3.2`](https://huggingface.co/Miwa-Keita/zenz-v3.2-small-gguf) and [`sweet-zenz-v1.2`](https://huggingface.co/haruuuuu-1256/sweet-zenz-v1.2-small-gguf)). Axis A uses beam width 10; all other axes below use greedy decoding. See [LEADERBOARD.md](../benchmarks/kaeru_bench/LEADERBOARD.md) for Beam-1 and Top-3 scores.

- **JP-Core** = `0.25·A(R@10) + 0.15·B1 + 0.15·B2 + 0.25·C + 0.20·E(With-R)` (Japanese-only composite across 5 Japanese metrics).
- **Bilingual-All** = `0.85·JP-Core + 0.15·D(Overall)`. Axis D (38 cases) also includes Japanese-side tasks (English words in Japanese, JP typo recovery), so Japanese-only models still earn partial credit on D overall even with `0.0%` on English subtasks.
- **Metrics**: `R@10 / FullSet` = top-10 homophone recall / all-homophone hit rate; `CER↓` = character error rate (lower is better); `EnSp / Guard` = English spell correction (8) / clean English no-overcorrection guard (15); `With-R (Gain)` = Top-1 with right context (`U+EE07`) and gain over no right context.

| Model (BF16) | **JP-Core** | **Bilingual-All** | A: Homophones<br>R@10 / FullSet | B1: Compounds<br>Top-1 | B2: Predicates<br>Top-1 | C: 10 Domains<br>Top-1 (CER↓) | D: Bilingual<br>EnSp / Guard | E: Right Context<br>With-R (Gain) |
| :--- | ---: | ---: | :---: | :---: | :---: | :---: | :---: | :---: |
| `kaeru-large` *(97.7M)* | 87.0 | 84.2 | 87.3% / 66.6% | 91.3% | 94.3% | 84.4% (1.99%) | 87.5% / 80.0% | 80.9% (+36.0pt) |
| `kaeru-medium` *(55.9M)* | 82.1 | 80.5 | 86.2% / 62.0% | 87.4% | 91.1% | 76.8% (3.24%) | 87.5% / 86.7% | 73.0% (+30.3pt) |
| `kaeru-small` *(33.6M)* | 78.2 | 76.8 | 85.3% / 61.1% | 84.2% | 85.4% | 69.2% (4.26%) | 100.0% / 73.3% | 70.8% (+25.8pt) |
| *`zenz-v3.2-small`* *(~90M)* | 82.5 | 72.5 | 76.6% / 48.5% | 90.9% | 91.1% | 84.0% (1.74%) | 0.0% / 0.0% | 75.3% (+33.7pt) |
| *`sweet-zenz-v1.2-small`* *(~90M)* | 81.0 | 72.4 | 89.9% / 72.6% | 91.3% | 93.5% | 82.7% (1.92%) | 0.0% / 0.0% | 50.6% (+7.9pt) |
| *`sweet-zenz-v1.2-xsmall`* *(~23M)* | 74.2 | 65.1 | 86.4% / 62.6% | 78.7% | 83.7% | 66.2% (4.68%) | 0.0% / 0.0% | 58.4% (+21.4pt) |
| *`zenz-v3.2-xsmall`* *(~23M)* | 65.8 | 58.3 | 42.0% / 14.2% | 80.3% | 82.1% | 67.9% (4.58%) | 0.0% / 0.0% | 69.7% (+39.3pt) |

### Axis C: 10-Domain Breakdown (Greedy Top-1, 237 cases)

| Model (BF16) | IT・AI<br>(24) | ビジネス<br>(22) | 法律・政治<br>(28) | 医療・生物<br>(19) | 理工・数学<br>(26) | 歴史・文化<br>(28) | 日常・料理<br>(26) | 口語・ネット<br>(24) | 現代固有名詞<br>(19) | 現代長文<br>(21) | Overall<br>(237) |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `kaeru-large` | 83.3% | 90.9% | 92.9% | 89.5% | 73.1% | 89.3% | 69.2% | 87.5% | 94.7% | 76.2% | 84.4% |
| `kaeru-medium` | 83.3% | 86.4% | 89.3% | 84.2% | 69.2% | 71.4% | 42.3% | 87.5% | 94.7% | 66.7% | 76.8% |
| `kaeru-small` | 62.5% | 72.7% | 85.7% | 73.7% | 53.8% | 64.3% | 50.0% | 79.2% | 94.7% | 61.9% | 69.2% |
| *`zenz-v3.2-small`* | 79.2% | 90.9% | 96.4% | 73.7% | 80.8% | 85.7% | 65.4% | 91.7% | 100.0% | 76.2% | 84.0% |
| *`sweet-zenz-v1.2-small`* | 75.0% | 86.4% | 92.9% | 94.7% | 80.8% | 85.7% | 61.5% | 87.5% | 94.7% | 71.4% | 82.7% |
| *`sweet-zenz-v1.2-xsmall`* | 58.3% | 77.3% | 75.0% | 63.2% | 53.8% | 64.3% | 34.6% | 87.5% | 89.5% | 66.7% | 66.2% |
| *`zenz-v3.2-xsmall`* | 62.5% | 77.3% | 78.6% | 73.7% | 46.2% | 64.3% | 38.5% | 83.3% | 89.5% | 76.2% | 67.9% |

---

## 2. GGUF Evaluation (CPU 4 Threads, Core i5-12600, `--budget-ms 5000`)

Measured on public [AJIMEE-Bench](https://github.com/azooKey/AJIMEE-Bench) (200 cases) plus internal suites (not bundled in the public repo). All four quantization levels (`F16` pre-quantization baseline, `Q8_0`, `Q5_K_M`, and `Q4_K_M`) are reported for every Kaeru model.

- **Decoding modes**:
  - **`raw-greedy`**: unconstrained greedy decoding (no reading constraints or beam search).
  - **`beam` (Kaeru IME default)**: reading-constrained beam search (`cursor-beam`, beam width 4) with single-model self-rescoring (`α = 0.35`).
- **Columns**:
  - **AJIMEE Top-1 (Top-3) / MinCER↓**: exact match and [minimum CER](https://github.com/azooKey/AJIMEE-Bench/blob/main/utils.py) on 200 public cases. **Long (`>25`)** is Top-1 on the 85 readings over 25 chars.
  - **Sweet9 (`Exact / Relax`)** *(internal, 300 cases)*: 9 practical Japanese categories; `Relax` normalizes width, case, whitespace, and punctuation.
  - **EnJP / EnSp** *(internal, 20 / 20 cases)*: English words in Japanese and English spell repair (distinct from Kaeru-Bench Axis D).
  - **Unseen Holdout (`JP / EN`)** *(internal, 260 cases)*: 100 JP + 160 EN cases held out against overfitting.
  - **Blind Holdout (`JP [JIS2] / EN`)** *(internal, 200 cases)*: 100 JP + 100 EN cases frozen before pretraining; `[JIS2]` is the 30-case JIS Level 2 kanji subset of JP.
  - **p50 / p95 (4T)**: median and 95th-percentile latency across all 200 AJIMEE cases.

### Greedy Decoding (`raw-greedy`)

| Model / Quant | Size | AJIMEE Top-1 | MinCER↓ | Long (`>25`) | Sweet9 (Exact / Relax) | EnJP / EnSp | Unseen Holdout (JP / EN) | Blind Holdout (JP [JIS2] / EN) | p50 / p95 (4T) |
| :--- | ---: | ---: | ---: | ---: | :---: | :---: | :---: | :---: | ---: |
| `kaeru-large` F16 *(pre-quant)* | 186.9 MiB | 87.5% | 1.20% | 80.0% | 93.0% / 95.7% | 95% / 75% | 88.0% / 63.1% | 86.0% [100.0%] / 69.0% | 88.0 / 283.6ms |
| `kaeru-large` Q8_0 | 99.6 MiB | 87.5% | 1.20% | 80.0% | 93.3% / 96.0% | 95% / 80% | 88.0% / 64.4% | 85.0% [96.7%] / 69.0% | 60.5 / 186.7ms |
| `kaeru-large` Q5_K_M | 67.3 MiB | 85.5% | 1.47% | 77.7% | 93.0% / 96.0% | 95% / 75% | 87.0% / 64.4% | 86.0% [100.0%] / 69.0% | 50.9 / 150.6ms |
| `kaeru-large` Q4_K_M | 58.2 MiB | 85.5% | 1.56% | 77.7% | 92.7% / 95.3% | 95% / 65% | 88.0% / 62.5% | 86.0% [100.0%] / 71.0% | 44.8 / 136.3ms |
| `kaeru-medium` F16 *(pre-quant)* | 107.0 MiB | 80.5% | 2.54% | 70.6% | 92.7% / 95.3% | 95% / 85% | 84.0% / 65.6% | 85.0% [100.0%] / 66.0% | 48.9 / 152.5ms |
| `kaeru-medium` Q8_0 | 57.1 MiB | 80.5% | 2.59% | 70.6% | 92.7% / 95.3% | 95% / 85% | 84.0% / 66.2% | 84.0% [96.7%] / 67.0% | 49.0 / 146.3ms |
| `kaeru-medium` Q5_K_M | 39.3 MiB | 80.5% | 2.57% | 71.8% | 92.3% / 95.3% | 95% / 85% | 84.0% / 66.2% | 85.0% [96.7%] / 68.0% | 41.9 / 122.4ms |
| `kaeru-medium` Q4_K_M | 34.7 MiB | 78.0% | 2.83% | 68.2% | 91.3% / 94.3% | 95% / 80% | 85.0% / 66.2% | 84.0% [93.3%] / 65.0% | 27.3 / 83.5ms |
| `kaeru-small` F16 *(pre-quant)* | 64.5 MiB | 73.0% | 3.88% | 65.9% | 91.7% / 95.0% | 95% / 70% | 83.0% / 61.9% | 78.0% [93.3%] / 69.0% | 30.2 / 92.4ms |
| `kaeru-small` Q8_0 | 34.5 MiB | 71.5% | 4.17% | 63.5% | 91.7% / 95.0% | 95% / 70% | 83.0% / 63.1% | 78.0% [93.3%] / 70.0% | 19.1 / 61.3ms |
| `kaeru-small` Q5_K_M | 23.9 MiB | 73.5% | 3.95% | 67.1% | 91.0% / 94.3% | 95% / 70% | 83.0% / 61.9% | 79.0% [93.3%] / 72.0% | 17.9 / 53.3ms |
| `kaeru-small` Q4_K_M | 21.2 MiB | 71.0% | 4.27% | 65.9% | 91.7% / 95.0% | 95% / 70% | 84.0% / 63.8% | 79.0% [93.3%] / 69.0% | 15.2 / 45.4ms |
| [sweet-zenz-v1.2-small](https://huggingface.co/haruuuuu-1256/sweet-zenz-v1.2-small-gguf) BF16 *(Pub)* | — | 89.0% | 1.59% | — | — | — | — | — | — |
| [sweet-zenz-v1.2-small](https://huggingface.co/haruuuuu-1256/sweet-zenz-v1.2-small-gguf) Q8_0 *(Pub)* | 94.4 MiB | 88.5% | 1.60% | — | 88.3% / 93.0%\*\* | *(JP only)* | — | — | — |
| [sweet-zenz-v1.2-small](https://huggingface.co/haruuuuu-1256/sweet-zenz-v1.2-small-gguf) Q5_K_M *(Pub)* | 66.1 MiB | 86.0% | 1.89% | — | — | — | — | — | — |
| *`zenz-v3.2-small` Q5_K_M* *(Ref)* | 70.4 MiB | 85.5% | 2.57%\* | 76.5% | 87.3% / 92.7% | *(JP only)* | — | — | 45.4ms / — |
| `zenz-v3.1-small` BF16 *(Pub, sweet-zenz card)* | — | 87.0% | 1.58% | — | — | — | — | — | — |
| [sweet-zenz-v1.2-xsmall](https://huggingface.co/haruuuuu-1256/sweet-zenz-v1.2-xsmall-gguf) BF16 *(Pub)* | — | 72.5% | 4.05% | — | — | — | — | — | — |
| [sweet-zenz-v1.2-xsmall](https://huggingface.co/haruuuuu-1256/sweet-zenz-v1.2-xsmall-gguf) Q8_0 *(Pub)* | 24.6 MiB | 72.0% | 4.05% | — | — | — | — | — | — |
| [sweet-zenz-v1.2-xsmall](https://huggingface.co/haruuuuu-1256/sweet-zenz-v1.2-xsmall-gguf) Q5_K_M *(Pub)* | 17.6 MiB | 71.5% | 4.30% | — | 83.7% / 90.7%\*\* | *(JP only)* | — | — | — |
| *`zenz-v3.2-xsmall` Q5_K_M* *(Ref)* | 20.0 MiB | 69.0% | 8.37%\* | 61.2% | 79.3% / 86.0% | *(JP only)* | — | — | 12.5ms / — |
| `zenz-v3.1-xsmall` Q5_K_M *(Pub, sweet-zenz card)* | — | 68.5% | — | — | — | — | — | — | — |

*(Pub) rows cite publisher-reported greedy AJIMEE scores from the sweet-zenz model cards; runtime settings may differ. \*Publisher greedy scores are not available for `zenz-v3.2`, so those rows are our local `raw-greedy` measurements; on a small number of cases the model does not emit EOS and keeps generating, which inflates MinCER without affecting Top-1. \*\*Sweet9 scores on `sweet-zenz` rows are our local `raw-greedy` measurements.*

### Reading-Constrained Beam Search (`beam`)

| Model / Quant | Size | AJIMEE Top-1 (Top-3) | MinCER↓ | Long (`>25`) | Sweet9 (Exact / Relax) | EnJP / EnSp | Unseen Holdout (JP / EN) | Blind Holdout (JP [JIS2] / EN) | p50 / p95 (4T) |
| :--- | ---: | ---: | ---: | ---: | :---: | :---: | :---: | :---: | ---: |
| `kaeru-large` F16 *(pre-quant)* | 186.9 MiB | 90.5% (94.0%) | 0.99% | 84.7% | 93.7% / 96.7% | 100% / 90% | 87.0% / 69.4% | 84.0% [100.0%] / 70.0% | 138.8 / 465.7ms |
| `kaeru-large` Q8_0 | 99.6 MiB | 89.5% (94.5%) | 1.03% | 82.3% | 93.7% / 96.7% | 100% / 95% | 85.0% / 70.6% | 84.0% [100.0%] / 70.0% | 99.0 / 325.5ms |
| `kaeru-large` Q5_K_M | 67.3 MiB | 89.0% (93.5%) | 1.03% | 82.3% | 94.0% / 96.7% | 100% / 90% | 88.0% / 69.4% | 85.0% [100.0%] / 69.0% | 96.4 / 310.6ms |
| `kaeru-large` Q4_K_M | 58.2 MiB | 90.0% (94.5%) | 1.49% | 84.7% | 94.0% / 96.7% | 100% / 85% | 88.0% / 68.8% | 85.0% [100.0%] / 71.0% | 78.7 / 266.8ms |
| `kaeru-medium` F16 *(pre-quant)* | 107.0 MiB | 80.0% (91.0%) | 2.43% | 70.6% | 91.3% / 94.3% | 95% / 95% | 88.0% / 69.4% | 80.0% [96.7%] / 70.0% | 80.8 / 261.8ms |
| `kaeru-medium` Q8_0 | 57.1 MiB | 79.5% (90.5%) | 2.43% | 71.8% | 91.3% / 94.3% | 95% / 95% | 87.0% / 70.6% | 79.0% [96.7%] / 70.0% | 77.6 / 270.3ms |
| `kaeru-medium` Q5_K_M | 39.3 MiB | 81.5% (91.0%) | 2.08% | 70.6% | 91.0% / 94.7% | 95% / 95% | 87.0% / 70.6% | 81.0% [96.7%] / 70.0% | 87.1 / 287.1ms |
| `kaeru-medium` Q4_K_M | 34.7 MiB | 79.0% (90.5%) | 2.71% | 69.4% | 90.7% / 93.3% | 95% / 95% | 85.0% / 70.6% | 80.0% [96.7%] / 68.0% | 54.1 / 191.9ms |
| `kaeru-small` F16 *(pre-quant)* | 64.5 MiB | 72.5% (85.0%) | 3.73% | 67.1% | 90.3% / 92.3% | 95% / 85% | 86.0% / 70.0% | 75.0% [90.0%] / 76.0% | 51.1 / 182.0ms |
| `kaeru-small` Q8_0 | 34.5 MiB | 72.5% (85.0%) | 3.75% | 67.1% | 90.7% / 92.7% | 95% / 85% | 86.0% / 72.5% | 75.0% [90.0%] / 76.0% | 75.6 / 323.9ms |
| `kaeru-small` Q5_K_M | 23.9 MiB | 73.0% (84.5%) | 3.78% | 69.4% | 90.3% / 93.0% | 95% / 85% | 87.0% / 68.8% | 74.0% [90.0%] / 78.0% | 39.7 / 149.8ms |
| `kaeru-small` Q4_K_M | 21.2 MiB | 74.5% (85.0%) | 3.32% | 69.4% | 90.7% / 92.7% | 95% / 90% | 85.0% / 70.6% | 76.0% [90.0%] / 74.0% | 36.0 / 127.3ms |
| *`sweet-zenz-v1.2-small` Q8_0* *(Ref)* | 94.4 MiB | 88.5% (—) | 1.62% | — | 88.7% / 94.0% | *(JP only)* | 89.0% / — | — | 57.5 / 198.7ms |
| *`zenz-v3.2-small` Q5_K_M* *(Ref)* | 70.4 MiB | 85.5% (—) | 1.79% | — | 88.7% / 93.7% | *(JP only)* | 86.0% / — | — | 65.1 / 217.0ms |
| *`sweet-zenz-v1.2-xsmall` Q8_0* *(Ref)* | 24.6 MiB | 73.5% (—) | 3.92% | — | 84.0% / 90.3% | *(JP only)* | 85.0% / — | — | 18.3 / 70.0ms |
| *`zenz-v3.2-xsmall` Q5_K_M* *(Ref)* | 20.0 MiB | 72.0% (—) | 5.29% | — | 84.0% / 91.0% | *(JP only)* | 82.0% / — | — | 20.6 / 78.1ms |

*Reference rows are our measurements using `cursor-beam` without self-rescoring (`α = 0.0`). `—` indicates unmeasured or JP-only.*

<details>
<summary>CPU Thread Scaling (1T / 2T / 4T / 6T) &amp; Memory Footprint (separate run on i5-12600)</summary>

This separate run measures within-row thread scaling using the **first 40 AJIMEE cases for Large** and **all 200 for Medium and Small** (use Section 2 for cross-model timing comparisons). `RSS (Anon / Total)` reports resident heap/KV-cache memory vs. total RSS including mmap'd model and lexicon files (range across modes).

| Model / Quant | Size | `raw-greedy` p50 (1T / 2T / 4T / 6T) | `beam` p50 (1T / 2T / 4T / 6T) | RSS (Anon / Total, 4T) |
| :--- | ---: | :---: | :---: | ---: |
| `kaeru-large` Q5_K_M | 67.3 MiB | 152.7 / 87.3 / 54.3 / 54.3ms | 310.7 / 177.1 / 120.7 / 103.5ms | 48–66 / 144–187 MiB |
| `kaeru-large` Q4_K_M | 58.2 MiB | 121.1 / 72.4 / 48.6 / 48.2ms | 235.1 / 144.3 / 93.7 / 86.7ms | 89–107 / 175–218 MiB |
| `kaeru-medium` Q5_K_M | 39.3 MiB | 93.5 / 56.2 / 40.7 / 34.9ms | 174.6 / 118.5 / 83.7 / 75.7ms | 47–66 / 129–170 MiB |
| `kaeru-medium` Q4_K_M | 34.7 MiB | 79.3 / 46.1 / 34.1 / 29.4ms | 146.8 / 89.5 / 60.6 / 58.3ms | 68–86 / 145–186 MiB |
| `kaeru-small` Q5_K_M | 23.9 MiB | 44.4 / 30.3 / 24.4 / 20.1ms | 98.6 / 73.4 / 42.3 / 37.0ms | 46–70 / 112–159 MiB |
| `kaeru-small` Q4_K_M | 21.2 MiB | 35.6 / 22.7 / 15.0 / 13.7ms | 81.7 / 50.5 / 35.0 / 31.9ms | 58–82 / 121–168 MiB |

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

## Japanese preedit

The [preedit FSM](models/japanese-preedit.md) was measured against `d0c1c3b` on Linux with a release build of `kaeru-ime`, Kaeru Large Q5_K_M, llama.cpp v1.2.0, the same local lexicon and four CPU threads. The new revision was `43d9f73`. The model and case file checksums matched across both runs. Times are in milliseconds from a synthetic JSONL request to the response, including client overhead. Native IMK, IBus and TSF rendering, GPU cancellation and physical key-to-screen latency remain unverified.

### Typing and resuming

Each mode used six phrases, one warm-up pass and three measured passes. Each key was sent after reading the preceding reply. The left context was `明日の会議について、`. The resume test sent a new key 5 ms after requesting a prediction at the end of the configured 500 ms pause, before reading the poll response.

| Scenario | Samples per build | Median before → after | p95 before → after | Maximum before → after | Above 16.67 ms before → after |
|---|---:|---:|---:|---:|---:|
| Normal, empty | 237 | 0.047 → 0.043 | 0.218 → 0.223 | 0.357 → 3.189 | 0 → 0 |
| Normal, left context | 237 | 19.673 → 0.071 | 30.750 → 2.644 | 48.702 → 3.133 | 144 → 0 |
| Live, empty | 237 | 0.042 → 0.031 | 11.008 → 0.056 | 26.618 → 0.191 | 5 → 0 |
| Live, left context | 237 | 0.043 → 0.028 | 13.477 → 0.061 | 24.820 → 1.008 | 8 → 0 |
| Normal, resume during prediction | 18 | 90.297 → 0.199 | 154.787 → 1.146 | 154.787 → 1.146 | 18 → 0 |

In a separate 80 ms cadence run, the client serviced polls due before the next key and paced each next send from the preceding send time. With left context, normal key p95 fell from 86.448 to 2.790 ms and live key p95 from 24.551 to 0.185 ms. The counts over 16.67 ms fell from 171 and 32 to zero in both modes (237 keys each). This timing includes the effects of CPU idle intervals.

With left context, the median interval from the last key reply to the settled candidate list rose from 572.077 to 601.646 ms in normal mode. It includes the pause, context scoring and result polling. In live mode the median interval to the settled preedit fell from 131.774 to 40.548 ms. Both measurements cover 18 phrases per build.

Space remains synchronous. In a separate run with alternating build order, Space after settlement rose from 27.311 to 31.402 ms median and 67.097 to 81.010 ms p95 across 88 conversions. The test used a 60 ms pause setting for both builds and a fresh process per input. The release suite's separate short Space p95 was 129.534 → 141.624 ms. These are single paired runs and include host scheduling noise.

### Candidate quality

| Check | Cases | Top-1 before → after | Top-3 before → after | Top-10 before → after |
|---|---:|---:|---:|---:|
| Release quality | 100 | 71 → 71 | 81 → 81 | 85 → 86 |
| Of which, homophones | 15 | 15 → 15 | 15 → 15 | 15 → 15 |
| Of which, predictions | 10 | 0 → 0 | 5 → 5 | 8 → 9 |
| Early Tab, development compounds | 24 | 10 → 12 | 12 → 14 | 14 → 16 |
| Early Tab, remaining compounds | 361 | 139 → 175 | 217 → 220 | 236 → 241 |

The existing release score went from 79.2 to 79.5. Both builds passed the regression thresholds. The separate targets of 85 overall and 70 per category remain unmet. The new scores for typos, mixed language and prediction were 21, 54 and 47. The only rank change was `keitaidenn` → `携帯電話` at rank 7, previously outside the first ten. The suite recorded 100 full and ten preview conversions. The early Tab test takes the compound alone as the target, uses the left context from `COMPOUND_CONTRAST_GROUPS` and accepts listed alternatives. The first six groups informed the ranking rule. The remaining 119 groups were evaluated separately. These counts do not measure full-sentence Kaeru-Bench B1 accuracy. Individual results can still regress. On the 24 development cases, settled normal predictions still led with the expected word in 19 cases, as did live previews. Space got 20 right.

For 22 readings with and without left context in each mode, the settled leader, Space leader, Space followed by Enter, and direct Enter matched their respective baselines in all 44 cases per mode. Normal Enter commits the raw reading unless a candidate was selected. Live Enter can commit a full preview. The live preview matched Space in 38 of 44 cases on both builds. At 80 ms per key, `ashitanokaigi` retained `明日のかいぎ` while typing instead of displaying `明日の日いぎ`. With no left context the preview still settled on `あしたの会議` while Space produced `明日の会議`. Down, BackTab, Tab and direct Enter preserved the suffix of `明日な` during waiting, running and timer failure, 12 of 12 checks.

Repeated fresh-process conversion of `redhisuwodounyuusuru` sometimes dropped the suffix in the baseline (3 of 10 trials). The reading cursor now uses pending text to resolve equal penalties at the same position before retaining 24 paths. All 30 trials with this change yielded `Redisを導入する`. This is a regression check on one input.

### Normal candidates and Space

The follow-up compares `d384bd0` with `1e002e7` on the same Linux CPU and assets. Both runs used the updated typing probe below. It times Space after each settled reading and resets without committing. The six phrases, context, warm-up and three passes are as above. Latency is in milliseconds.

| Mode | Left context | Operation | Samples | Median before → after | p95 before → after |
|---|---|---|---:|---:|---:|
| Normal | No | Key | 237 | 0.042 → 0.057 | 0.195 → 0.241 |
| Normal | No | Candidate list | 18 | 571.359 → 500.457 | 602.651 → 500.556 |
| Normal | No | Space after settlement | 18 | 50.451 → 46.637 | 106.172 → 93.396 |
| Normal | Yes | Key | 237 | 0.070 → 0.080 | 2.658 → 2.822 |
| Normal | Yes | Candidate list | 18 | 601.752 → 500.509 | 617.230 → 500.682 |
| Normal | Yes | Space after settlement | 18 | 77.373 → 56.870 | 105.214 → 82.030 |
| Live | No | Key | 237 | 0.032 → 0.033 | 0.065 → 0.058 |
| Live | No | Preview | 18 | 40.664 → 40.704 | 135.735 → 135.763 |
| Live | No | Space after settlement | 18 | 46.048 → 47.023 | 91.272 → 86.327 |
| Live | Yes | Key | 237 | 0.032 → 0.032 | 0.062 → 0.057 |
| Live | Yes | Preview | 18 | 55.829 → 55.825 | 152.252 → 151.221 |
| Live | Yes | Space after settlement | 18 | 61.185 → 59.069 | 93.819 → 86.323 |
| Normal | Yes | Resumed typing | 18 | 0.185 → 0.209 | 0.283 → 0.573 |

Previously normal mode began context scoring at the end of the pause. A separate instrumented run over 168 normal requests (28 inputs, two contexts and three passes) measured 77.4 ms median and 117.3 ms p95 from the start of prediction work to the final merge. The worker now starts up to 120 ms before display. The default first poll is at 380 ms. The earliest automatic display remains 500 ms. A pause of 110 ms or less has no advance start. A user who resumes between 380 and 500 ms can trigger extra work that gets cancelled.

In that profile, 4.08 of the 4.37 seconds in the full Japanese decode stage went to model calls. Neural completion and continuation used to replace the conversion prompt in the KV cache. Keeping them on another sequence lets Space reuse matching prompt tokens while still running full search, typo repair and rescoring. Both this cache reuse problem and the macOS host reads predated the FSM. The earlier Space slowdown cannot be attributed solely to the FSM. macOS now skips those synchronous host reads and the IPC round trip while composing. The core accepts surrounding text only while idle.

A separate test used the 22 readings above, with and without context, a 60 ms pause and a fresh process per input, alternating build order. Space after normal predictions fell from 33.402 to 23.889 ms median and 84.109 to 66.148 ms p95 (44 pairs). After live previews it rose from 26.047 to 28.068 ms median and 70.953 to 73.534 ms p95 (44 pairs). Both modes together went from 30.400 to 26.582 ms median and 78.633 to 73.534 ms p95. All 88 pairs matched on preedit, displayed candidates in order, Space list and subsequent Enter commit. In a separate normal-mode run with left context, Space at 5, 45, 83 and 110 ms after dispatch matched immediate Space on all six phrases at each offset. All 24 obsolete polls were ignored.

Space immediately after typing cannot reuse a preview that has yet to run. We ran four alternating passes over 37 release conversions of up to 24 keys with learning disabled (148 samples per build per mode). Normal input took 51.330 → 53.413 ms median and 132.613 → 127.819 ms p95. The candidate lists matched across all pairs. Private input took 56.996 → 53.866 ms median and 146.570 → 155.614 ms p95. The release suite's own single pass had a short Space p95 of 141.624 → 147.689 ms. These measurements do not establish a reliable immediate Space speedup.

The release suite matched every top-ten list and rank on all 100 cases. Top-1/3/10 remained 71/81/86 and the score remained 79.5. Each build recorded 100 full and ten preview conversions with 2,723 decode calls and no reported inference failures. Mac input-to-screen timing, the Swift build and GPU cancellation remain unverified.

### Shared conversion

We compared `35dc10f` with `c408b4f` using the Linux JSONL probe below, Kaeru Large Q5_K_M, the same lexicon, four CPU threads and no GPU. Each group uses six phrases, one warm-up and three measured passes. Times are in milliseconds. The settled interval starts at the last character reply. The Space interval starts when the client sends Space. It excludes all prior waiting.

| Mode and operation with left context | Samples | Median before → after | p95 before → after |
|---|---:|---:|---:|
| Normal character | 237 | 0.080 → 0.063 | 2.822 → 2.671 |
| Normal candidate list | 18 | 500.509 → 500.439 | 500.682 → 500.632 |
| Normal Space after settlement | 18 | 56.870 → 0.281 | 82.030 → 0.377 |
| Resuming normal input during inference | 18 | 0.209 → 0.182 | 0.573 → 0.275 |
| Live character | 237 | 0.032 → 0.029 | 0.057 → 0.053 |
| Live preview | 18 | 55.825 → 86.261 | 151.221 → 165.814 |
| Live Space after settlement | 18 | 59.069 → 0.238 | 86.323 → 0.408 |

Normal mode starts the search at 110 ms by default and still displays its list after 500 ms. Live mode now pays for the full search before displaying its result. Without left context, live preview rose from 40.704 to 78.632 ms median. Space after settlement fell from 46.637 to 0.276 ms in normal mode and from 47.023 to 0.253 ms in live mode. Earlier dispatch and the wider search can increase work on abandoned edits. Energy use and native macOS input-to-screen latency remain unverified.

A separate check pressed Space before the normal popup. It used the six phrases with left context and a fresh process per phrase and offset. All 24 candidate lists matched and all superseded polls were ignored. At approximately 115, 155, 230 and 310 ms after typing, median Space times went from 74.513 to 59.667, 75.659 to 22.554, 65.031 to 0.477 and 70.765 to 0.321 ms, respectively. These small samples show how much of the conversion can finish before the key arrives. The typing probe also checks search counts for `hashi` at immediate, running and settled Space. Both modes used one search per input and returned identical lists.

For immediate normal Space, four alternating passes over 37 inputs of up to 24 keys gave 59.798 → 60.017 ms median and 154.115 → 144.987 ms p95. All 148 pairs matched and both runs made 2,576 decode calls. This comparison used `8098daf`, before the final popup ordering adjustment. An immediate Space still has to run the full search.

We also alternated build order with one process per input for 22 readings, with and without left context, in both modes. The normal pause was 60 ms. Space after settlement fell from 26.710 to 0.282 ms median and 74.605 to 0.547 ms p95 overall. Normal median fell from 27.474 to 0.286 ms, live from 25.469 to 0.276 ms. All 88 Space lists and subsequent Enter commits matched the previous build. All 88 new settled leaders matched the first Space candidate, including all 44 live previews. Six live previews changed.

The 100-case release score rose from 79.5 to 80.2. Top-1/3/10 went from 71/81/86 to 71/82/87. The top ten lists matched in order for all 90 explicit conversion cases. Five prediction ranks improved, five were unchanged. The prediction category rose from 47 to 54. The 85 overall and 70 per-category targets remain unmet. Model and case file hashes matched. The 100 explicit and ten automatic searches recorded 2,819 successful decode calls, up from 2,723, with no inference failures. The early Tab results stayed at 12/14/16 for 24 development cases and 175/220/241 for 361 remaining cases.

On the 24 development contexts, normal settled Top-1/3/10 went from 19/19/22 to 20/20/23, live Top-1 from 19 to 20 and Space remained at 20/23/23. The normal popup retained 更生 and 対照 and gained 緩衝. These examples informed the ordering rule. The ten settled completions with left context improved from 0/5/9 to 0/6/10. All four dictionary targets remained in the first three.

The idle probe on `8098daf` used the same GGUF as both primary model and rescorer. After reset and 62 seconds without input, both mappings disappeared from Linux `/proc/PID/maps`. RSS fell from 223 to 64 MiB and returned to 224 MiB after the next conversion. The earlier run reached 44 MiB idle. Both runs preserved the live text and the entire Space list for `ashitanokaigi`. Typing through live settlement and Space took 118 ms before and 118 ms after idle in one run, 315 and 406 ms in the other. Two observations cannot establish a reliable cold-start cost.

### Inference while typing

The Linux release probe compared `f0596d2` with the prefill implementation in `d2d0a9b`. It used the same CPU, weights and options as the shared conversion tests. In each mode we warmed up once and typed the six phrases above plus `hashi taishou koushou kanji kaeru shiyou` with left context. Each key started 60 ms after the preceding key, with timer processing between keys. Normal Space followed the last key reply immediately, without a final poll. Live measurement stopped at the final preview, then checked Space. Four passes alternated build order. The repeated run preceded a final clamp to the existing job and stage deadlines. The final build also ran the single pass included in the script below.

| Operation | Samples per build | Median ms before → after | p95 ms before → after |
|---|---:|---:|---:|
| Normal key | 456 | 0.285 → 0.282 | 3.263 → 3.248 |
| Immediate normal Space | 48 | 53.369 → 48.608 | 102.183 → 83.772 |
| Live key | 456 | 0.160 → 0.163 | 0.227 → 0.234 |
| Live display after the last key | 48 | 93.911 → 82.055 | 181.031 → 141.051 |
| Space after live display | 48 | 0.298 → 0.315 | 0.774 → 0.747 |

All 96 Space candidate lists matched in order. Every live leader matched Space. In each normal pass 197 of 223 tokens in the first prompts for Space were already in KV. The model still needs to evaluate changed tokens, generate output, correct typos and rescore. The script reports prompt reuse separately from decode work within each search.

The optimization trades CPU time for shorter waits. Total child user and system time over four passes, including process startup and warm-up, increased from 14.28 to 23.66 CPU seconds in normal mode and 34.48 to 47.58 in live mode. An initial trial generating full normal candidates on every completed kana took 15.95 CPU seconds in one cold pass versus 3.21 before. Median immediate Space increased from 53.60 to 60.82 ms in that trial. Allowing up to 80 ms from dispatch before continuing past prefill avoids generating candidates for many intermediate readings. Space ends this wait immediately. An 85 ms display hold on short non-boundary readings suppresses transient output such as 足た while typing あした at 80 ms per key.

In a separate burst test, the client sent 37 normal inputs up to 24 keys long without servicing timers between characters. It pressed Space immediately, alternating build order over four passes. All 148 candidate lists matched, with 2,576 decode calls on each build. Median Space was 56.238 → 58.395 ms, p95 was 148.133 → 148.506 ms. There was no demonstrated speedup without an opportunity to prefill. The original six-phrase burst probe with left context measured 86.261 → 82.610 ms median for live display and 500.439 → 500.331 ms for the normal popup.

The case file and model hashes matched. All 100 release top-ten lists and ranks were identical, with 80.2 points, Top-1/3/10 of 71/82/87 and 2,819 decode calls in each run. The macOS Rust target passed a cross-check. InputMethodKit rendering, Metal timing, power draw and the best delays for Mac hardware remain unverified.

### Reproducing the typing and early Tab checks

Set `LLAMA_LIB`, `MODEL` and `LEXICON` to the local shared library, GGUF file and lexicon directory. Use a release build. The probe isolates settings and history in temporary directories.

```bash
python3 scripts/typing_bench.py -- target/release/kaeru-ime ibus-stdio --user-config \
  --llama-dylib "$LLAMA_LIB" --model "$MODEL" --lexicon-dir "$LEXICON" \
  --beam-width 1 --threads 4 --gpu-layers 0
python3 scripts/release_quality.py --report target/quality.json -- \
  target/release/kaeru-ime ibus-stdio --user-config \
  --llama-dylib "$LLAMA_LIB" --model "$MODEL" --lexicon-dir "$LEXICON"
```

## Contextual candidate ranking

Linux x86-64, Core i5-12600, CPU inference, release builds. The comparison runs from `9637e43` (the same code as `a7ac52d`) to `d747548` and uses the same local `kaeru-large-Q5_K_M`, shared library and lexicon. The [release questions](../scripts/release/quality-cases.md) and model hashes matched. These are local JSONL engine results. They do not measure OS rendering or Mac Metal inference.

| Release set | Old Top-1 / 3 / 10 | New Top-1 / 3 / 10 |
|---|---:|---:|
| Explicit Space, 90 | 71 / 76 / 77 | 71 / 76 / 77 |
| Settled predictions, 10 | 0 / 6 / 10 | 4 / 10 / 10 |
| Combined, 100 | 71 / 82 / 87 | 75 / 86 / 87 |

The weighted score rose from 80.2 to 83.0. All 90 Space winners and all accepted ranks matched, including 15/15 homophones at rank one. Eight predictions moved up and two stayed put. For example, 携帯電話 moved from fifth to second. ありがとう stayed second. Typo repair (21 points) and mixed input (54) remain weak. Neither the 85-point goal nor the 70-point goal for every category is met.

Early Tab stayed at 12/14/16 on 24 development inputs and 175/220/241 on 361 regression inputs (Top-1/3/10). A separate paced replay reused 197 of 223 prompt tokens across twelve immediate conversions. Space reused a single search per input in both modes. The Rust settings and protocol tests passed locally with the workspace, as did Clippy and the macOS ARM64 Rust cross-check. Native macOS and Windows behavior and energy use remain unverified.

### Dictionary-driven conversion and prediction

Compared Linux debug builds against `b67bab0` on CPU with Kaeru Large Q5_K_M, four threads, beam width 1, the pinned llama.cpp library and the v0.3.2 lexicon. The [conversion design](architecture/overview.md#where-vocabulary-belongs) separates vocabulary, grammatical constraints and ranking. These fixed development checks informed the changes. They do not estimate accuracy on unseen text.

| Check | Before | After |
|---|---:|---:|
| [Repair](../scripts/repair_bench.py), clean top 1 / 3 / 10 of 140 | 133 / 136 / 138 | 133 / 136 / 138 |
| Repair, typo top 1 / 3 / 10 of 60 | 25 / 39 / 39 | 25 / 40 / 40 |
| Space median / p95 over those 200 inputs | 62.2 / 145.0 ms | 62.5 / 146.4 ms |
| Total decode calls for those 200 inputs | 2,453 | 2,461 |
| [Completion ranking](../scripts/ranking_bench.py), top 1 / 3 / 10 of 90 | 2 / 35 / 43 | 2 / 36 / 43 |
| Completion mean reciprocal rank | 0.2175 | 0.2247 |
| Complete control inputs, popup / Space top 1 of 90 | 84 / 84 | 84 / 84 |
| Completions displacing correct controls | 0 | 0 |
| [Release score](../scripts/release_quality.py), 100 inputs | 89.7 | 90.0 |

- For the [candidate pool](../crates/kaeru-engine/src/candidate_pool.rs) extraction alone, both paired runs of `repair_controls.tsv` and `repair_blind.tsv` kept every first choice and expected rank. The initial difference in decode calls (2,459 vs 2,454) did not recur. The repeat matched on every input at 2,453 total calls each, with median / p95 of 62.8 / 140.0 ms before and 61.4 / 142.4 ms after. This provides no evidence of a speedup.
- With all Japanese changes, the only repair rank change was あしたはやすみでし. The dictionary now supports a final auxiliary correction to 明日は休みです at rank 2, previously outside the top ten. The eight extra decode calls were on this input. The ordinary first choice stayed first in all 200 cases.
- On `ranking_blind.tsv`, ごちそう with empty context moved from rank 7 to 2 for completion. For かた two complete-input ranks fell by one and one improved by one. Both runs recorded 240 prepared and 90 full searches, 1,373 decode calls. The [feedback checks](../scripts/check-input-feedback.py) passed 26 readings each on Large and Medium Q5_K_M and Small Q4_K_M, including 資料かな and 先生方.
- The release prediction category stayed at 82. Mixed input rose from 64 to 67. The expected conversion for `yamurukaratomurunikaeru` entered the top ten at rank 8. A second run on a rebuilt lexicon (`small_core_lex.csv`, `notcore_lex.csv` and the supplemental dictionary) scored 90.0 too. The separate Tab exercise registers both boundaries of a phrase. Scored inputs and thresholds are unchanged.
- A temporary dictionary-only addition, すいせいらぼ → SuiseiLab, passed [bidirectional lookup](../crates/kaeru-engine/src/lexicon.rs) with empty binary tables. A separate ten-input English spelling probe recorded ten tagged prompts in each build. Nine outputs matched. The [technical name check](../crates/kaeru-engine/tests/llama_and_personal_tests.rs) preserved Kubernetes where the original produced K◎W.

### Short expressions and particles

On Linux, [check-input-feedback.py](../scripts/check-input-feedback.py) passed 17 readings per model with the standard lexicon, llama.cpp 1.2.0, Large and Medium Q5_K_M, and Small Q4_K_M. The checks cover immediate and settled live conversion, Space, appending の or ？ after a preview, and explicit user registrations. For example, ゆめの yields 夢の, while a user registration for ゆめの → 夢 takes priority. The probe uses `ibus-stdio` with isolated settings and history.

On the separate [150-case ranking fixture](../scripts/ranking_bench.py), all graded ranks matched the baseline on Large. Completed inputs and Space each scored 87/90 first choices. Completion mean reciprocal rank (MRR) was 0.193624 in both runs. The comparison failed its strict improvement check because MRR tied.

### Left context and completion

[ranking_bench.py](../scripts/ranking_bench.py) uses isolated settings, empty history, learning off and private mode off. A 60 ms popup delay shortens correctness runs. Archived baselines A and B used 500 ms and graded the same settled state. Both runs on the third file used 60 ms. Each file has 30 groups of five inputs. Each group pairs two completion requests and two complete inputs with different surrounding text. A fifth input has no context and counts under both intents. Mean reciprocal rank (MRR) gives zero for a missing answer. Higher is better. “Up / down / same” counts all 90 completion ranks, including missing answers.

| Fixture | MRR old → new | Top-3 old → new | Top-10 old → new | Up / down / same | Complete Top-1 in popup and Space, both builds |
|---|---:|---:|---:|---:|---:|
| [Regression A](../scripts/ranking_holdout.tsv) | .1665 → .1931 | 30 → 34 | 33 → 39 | 11 / 10 / 69 | 87/90 |
| [Regression B](../scripts/ranking_confirmation.tsv) | .1934 → .2424 | 34 → 41 | 37 → 45 | 13 / 8 / 69 | 85/90 |
| [Fresh evaluation](../scripts/ranking_blind.tsv) | .1315 → .2175 | 20 → 35 | 32 → 43 | 23 / 2 / 65 | 84/90 |

The first two sets informed tuning. The third was frozen separately. The first run on that set preceded the final stabilization of lower-ranked alternatives. Completion results and all correct first choices were unchanged by that fix. Its completion MRR rose from .1785 to .2642 with left context and from .0375 to .1242 without it. The two regressions were `soudesu-empty` (4 → 6) and `jikann-extend1` (2 → 4). Even after the change, only 2/90 completions led this list and 47/90 were absent from the visible candidates. No previously correct first choice was lost on the complete-input controls.

All 270 complete inputs had the same final Space list for immediate, in-flight and settled conversion. Every live leader matched Space. Each fixture recorded 240 prepared and 90 direct full searches on the normal path. There were no duplicate conversions, timeouts or inference failures in these final runs. The baseline reported 6, 14 and 5 cancelled auxiliary calls respectively and changed the first choice for `soba-stop1` on immediate Space. Across all three suites, 256/270 complete inputs were correct at rank one in both builds. Of the remaining 14, accepted Space ranks improved for three inputs and fell for three (`tori-empty` from third to fourth, `kata-stop1` and `kata-stop2` from second to third).

To compare two release binaries, set the model variables as above and use fresh result files for each fixture. The baseline can exit 1 on a timing mismatch or cancelled auxiliary work. Inspect the reported errors even when it writes a usable JSON file.

```bash
args=(ibus-stdio --user-config --llama-dylib "$LLAMA_LIB" --model "$MODEL" --lexicon-dir "$LEXICON")
python3 scripts/ranking_bench.py --fixture scripts/ranking_blind.tsv -- "$OLD" "${args[@]}" > target/old.json
python3 scripts/ranking_bench.py --fixture scripts/ranking_blind.tsv --baseline target/old.json -- "$NEW" "${args[@]}" > target/new.json
```

### What contributed

In a separate instrumented build before the final dictionary tie fix, on the third fixture, zeroing the explicit context term gave .2174 MRR and 36 in the top three. Zeroing the confidence bonus gave .2175 and 35. Both retained 84/90 correct complete inputs and had zero takeovers. These ablations kept generation, its context, and the model's existing rescoring active. They isolate the additional ranking terms only. Neither establishes a material gain from the new term in isolation. Synthetic tests cover situations where either term changes the winner.

All 100 release cases together recorded 2,819 decode calls inside conversion and 32 reused prompt tokens in each build. A separate counter on the ten prediction inputs recorded another 141 calls outside conversion and 144 inside, 285 total in each build. These diagnostic counters and term switches were kept outside production code. When compilation and concurrent model runs saturated the host, an intermediate release run failed a conversion deadline. The completed comparisons below run each binary separately with unmodified inference deadlines.

### Paired latency

Each pair alternates which binary runs first. CPU affinity was 2,4,6,8 with four threads and beam width 1. Each process warmed up on `kaigi`, used the same left context as [typing_bench.py](../scripts/typing_bench.py), then typed `hashi`, `henkan`, `ashitanokaigi` at 60 ms per key and `nihongo`, `keitaidenn`, `ariga` in bursts. Normal mode pressed Space immediately except for `ariga`, where it waited for the default 500 ms popup. Live mode waited for the preview before Space. CPU is child user plus system time per six-input process. Each row compares milliseconds.

The tolerance for each statistic is the 95th percentile of absolute within-pair differences across ten baseline vs baseline pairs. The upper bound is the 97.5th percentile of 3,000 paired bootstrap deltas (new minus old, resampling whole pairs). A smaller observed p95 alone does not establish non-regression.

The first ten pairs on the final build left three tail estimates uncertain. We retained all measurements and added twenty pairs. The table uses only those 30 final pairs (120 processes). Earlier development builds were timed separately and excluded.

| Operation | Old median | New median | Old p95 | New p95 | Upper bound for p95 change | Tolerance |
|---|---:|---:|---:|---:|---:|---:|
| Normal key | 0.293 | 0.291 | 2.992 | 3.007 | +0.147 | 0.504 |
| Space immediately after paced typing | 50.421 | 49.971 | 72.429 | 81.889 | +14.860 | 64.199 |
| Space immediately after a burst | 45.053 | 45.157 | 61.921 | 78.331 | +37.327 | 24.588 |
| Normal popup | 500.384 | 500.357 | 500.445 | 501.072 | +2.485 | 0.602 |
| Space after popup | 0.354 | 0.333 | 0.466 | 0.428 | +0.068 | 0.358 |
| Live key | 0.157 | 0.153 | 3.158 | 3.214 | +0.190 | 1.933 |
| Live preview | 85.203 | 85.237 | 159.655 | 160.037 | +46.237 | 165.908 |
| Space after preview | 0.307 | 0.315 | 1.004 | 1.051 | +0.997 | 0.696 |

All medians were within the premeasured error bounds. Median CPU time was 2,004.3 → 2,004.0 ms in normal mode and 2,802.1 → 2,797.7 ms in live mode. There is no clear speedup. **The mixed workload did not meet the full non-regression criterion.** Its p95 bounds exceeded tolerance for burst Space, popup and Space after preview. The paced Space p95 also rose by 9.46 ms, within a particularly wide tolerance. The burst outliers were on `keitaidenn`, where the median was 51.62 → 51.12 ms but the longest three new runs took 86–102 ms.

To check reproducibility we isolated the three operations, retaining the same commands, warm-up, alternating order and thresholds. These are different workloads and cannot replace the mixed run.

| Focused check | Pairs | Median old → new (ms) | p95 old → new (ms) | Upper bound for p95 change (ms) |
|---|---:|---:|---:|---:|
| Normal popup, `ariga` | 80 | 500.396 → 500.382 | 500.946 → 500.726 | +0.135 |
| Normal Space after bursts, `nihongo` and `keitaidenn` | 60 | 42.940 → 30.513 | 51.874 → 52.933 | +6.049 |
| Live Space after the same two previews | 60 | 0.206 → 0.208 | 0.985 → 0.316 | +0.251 |

All three focused checks passed their bounds. The original tail differences did not reproduce at the same magnitude. Overall latency non-regression remains unverified for the mixed workload. Keep the change off the release branch until the mixed p95 uncertainty is resolved and the Mac measurements are available.

## Inference audit

Compared `57f2be9` and `06a92e8` on Linux, i5-12600, CPU only, four threads, Kaeru Large Q5_K_M, llama120 and the same v2 lexicon. Requested beam width 1 still expands to 3 for up to eight characters. No retraining. Each [release input](../scripts/release/quality-cases.jsonl) used an isolated IBus JSONL context with learning disabled. Conversion used the private hint, Space and Enter. The ten prefix predictions are separate. No native macOS application was measured.

### Where the answer went

[Per-input results](inference-audit.tsv) list greedy strings, actual correction tag outputs, naturalness differences and accepted ranks. A dash means absent, an empty tag means no completed tag output. A separate probe captured synthetic inputs only. There is no input logging switch in the distributed binary.

| Step on the same 90 inputs | Top 1 | Top 3 | Top 10 | Generated anywhere | Typo first / 10 | Lost clean first / 71 | Median / p95 ms |
|---|---:|---:|---:|---:|---:|---:|---:|
| Ordinary greedy | 70 | 70 | 70 | 70 (77.8%) | 1 | 3 | 66.7 / 294.8 |
| Forced EE09 greedy | 70 | 70 | 70 | 70 (77.8%) | 4 | 6 | 71.7 / 277.7 |
| Reading-constrained search | 72 | 74 | 74 | 74 (82.2%) | 0 | 0 | 114.7 / 501.3 |
| Pool including dictionary and repairs | 72 | 78 | 79 | 79 (87.8%) | 0 | 0 | 233.6 / 681.2 |
| Ranked and capped | 76 | 78 | 79 | 79 (87.8%) | 4 | 0 | 234.1 / 681.9 |
| Space through JSONL | 76 | 78 | 79 | 79 (87.8%) | 4 | 0 | 236.5 / 683.5 |
| Previous Space | 71 | 76 | 77 | 77 (85.6%) | 0 | 0 | 257.1 / 811.0 |

Greedy returns one string. It used separate passes on the same inputs, without the production route or reading checks. Forcing EE09 on every input lost four of 69 correct ordinary greedy clean outputs, including Redis and Flutter. “Lost clean first” instead counts regressions among 71 previously correct IME leaders. Five mixed-script requests go through segment composition and ten long requests through chunking. The search row includes those routes' results. Before ranking there is no display order. For the pool we deduplicated by first occurrence in generation buckets. The last four pipeline times are cumulative, with Space including IPC and segment setup. Diagnostic timing includes probes and varies with CPU load.

- EE09 fired for two of ten typos before and five after. For れんらくくだささい the copied output scored about −0.06 per input character, above the old −0.22 trigger. No spelling variant triggered a search. For もだいがある, a dictionary-guided variant produced the right answer in second place. For ふいんきがいい and かいぎをはじまめす, the tag already found the right answer but an unconditional rank restriction kept it second. All four now lead. Their naturalness advantages over the rescored leaders were 2.34, 4.67, 1.68 and 2.04 respectively, in the same order.
- In Flutterで開発する, unfinished Latin fragments filled the 24 alignment states and evicted the boundary before で. Preferring resolved matches on a penalty tie preserves the continuation. The cursor beam had also dropped 会議を始めます because the typed reading was transposed. The second prompt now recovers it.
- No correct constrained leader was lost during merge, ranking or the IME handoff. 今駅に着きました surfaced only in the forced EE09 pass. The exact search and production route chose 今役につきました. Six typos remained wrong even with forced EE09. Exact scoring also penalizes variants such as 1点 versus 一点.

### Prompt and runtime checks

The local training formatter and [benchmark formatter](../benchmarks/kaeru_bench/prompting.py) matched for all 1,668 dev and blind prompts. The local tokenizer and GGUF produced identical IDs for these prompts, including 145 right contexts, 8 typo and 32 English spelling prompts. Twelve additional prediction prompts matched. EE00 through EE0F round-tripped individually as 614 through 629. Automatic BOS 1 was off, EOS 2 ended generation. Training provenance is unverified. A secondary corpus extraction path in the local training checkout grouped EE09 and EE0A with English and could omit right-only Japanese examples. Its use for these weights is unknown.

All 75 unsplit Japanese requests started with the expected EE00, katakana and EE01 sequence. The remaining 15 use route-specific inputs. Runtime normalizes fullwidth digits, trims surrounding context to the current line and may add a profile. No benchmark prompt exercised those differences. A separate JSONL capture preserved both sides of a cursor after a joined family emoji in conversion and EE0A prefix prediction. Causal rescoring now uses just the left side. The Mac frontend sends Unicode scalar offsets. Direct English uses dictionary completion and optional EE0A. EE0B spelling is available through the engine API and benchmark, absent from that typing path. Plain continuations and empty-prefix suggestions have separate prompts.

Per-token lossy UTF-8 decoding remains a risk for rare split characters such as 𠮷 and 龘. None of the 2,869 benchmark reference strings or the release answers needed those split pieces. The literal context separator ` ||| ` is ambiguous inside editor text. Neither issue explains these 90 results.

### Regression and timing checks

The full 100-case release score rose from 83.0 to 85.9. Top 1/3/10 went from 75/86/87 to 80/88/89. All ten prediction scores were included. Both binaries passed the release checks. The typo and mixed category scores remain below 70. The 70 clean [additional controls](../scripts/repair_controls.tsv) retained 67/68/69 and the 30 additional typos moved from 2/6/6 to 3/10/10. No tagged correction led for any of the 150 clean inputs, and no previously correct clean leader was lost (0/138). The separate controls were authored before tuning and the rule was exercised on them during development. They are a small regression set.

The additional typos expose a substantial remaining gap. Ordinary greedy got 3/30 and forced EE09 got 16/30. Of those 16 answers, three led in the IME, six were available below first and seven were absent. **All seven missing answers lacked a tag call.** The IME attempted EE09 on 11 of the 30 typos. For example, けんさくけかをひょうじする produced 検索ケカを表示する, while EE09 produced 検索結果を表示する. The current edit verifier does not infer a missing small っ. For くうこうにとうちゃくしした the right answer reached second place but its 1.10 naturalness advantage fell short of 1.5. Lowering thresholds on these same controls would need fresh validation.

| Additional set | Greedy first | Forced EE09 first | Constrained 1/3/10 | Merged 1/3/10 | Ranked and Space 1/3/10 |
|---|---:|---:|---:|---:|---:|
| Correct inputs, 70 | 64 | 66 | 65/68/68 | 67/68/69 | 67/68/69 |
| Typos, 30 | 3 | 16 | 2/2/2 | 2/10/10 | 3/10/10 |

Two resident processes alternated who went first for each input. The final paired release run recorded the following elapsed Space times. The additional set uses a separate process pair and alternates first runner within each input type. Decode counts come from the instrumented runs.

| Set | Median ms before → after | p95 ms before → after | Decode calls before → after |
|---|---:|---:|---:|
| Release Space, 90 | 220.7 → 212.9 | 620.5 → 518.5 | 2,485 → 2,500 |
| Release clean, 80 | 228.5 → 219.6 | 588.2 → 518.5 | 2,291 → 2,297 |
| Release typos, 10 | 205.0 → 200.5 | 620.5 → 457.0 | 194 → 203 |
| Additional clean, 70 | 147.4 → 152.8 | 329.3 → 333.4 | 1,087 → 1,104 |
| Additional typos, 30 | 203.0 → 194.1 | 407.8 → 400.6 | 589 → 651 |

Additional clean inputs regressed by 5.4 ms at the median. Two clean inputs triggered an extra tag pass. Three earlier trials alternated globally, which put the previous build first on 50 of 70 clean cases. Their pooled clean median rose from 128.3 to 146.7 ms. The table reports the balanced trial. Extra tag calls have a cost. Host load varied, and a general speedup or latency non-regression is unverified. The release check measured key p95 0.264 → 0.253 ms and short-input Space p95 334.0 → 270.0 ms.

On the ten release typos the immediate, running and settled Space lists agreed. Live leaders matched Space. The successful new run counted 10 direct and 20 prepared searches in normal mode. After 60 ms between keys on 12 inputs, median immediate Space was 93.1 → 77.0 ms and live preview 124.1 → 103.9 ms. Reuse was 179 → 197 of 223 prompt tokens. A changed first control token cannot reuse that prompt's prefix. On an earlier saturated run, auxiliary prediction exceeded deadlines and a paced live preview disagreed with Space on `yoroshikuonegaisimasu`. Concurrent measurements overlapped that paced run. The baseline also reported auxiliary timeouts on the typo replay. The live mismatch did not reproduce on the isolated runs. Isolated reruns passed the new release and live checks with deadlines unchanged. There is no guarantee of a preview under saturation.

To reproduce the final IME comparisons, set OLD and NEW to the two release binaries and use the same model, lexicon and shared library on each run. The diagnostic stages used a separate instrumented copy of the source. The table above and the TSV preserve the stage results.

```bash
args=(ibus-stdio --user-config --model "$MODEL" --lexicon-dir "$LEXICON" --llama-dylib "$LLAMA" --beam-width 1 --threads 4 --gpu-layers 0)
python3 scripts/release_quality.py --report target/before.json -- "$OLD" "${args[@]}"
python3 scripts/release_quality.py --report target/after.json -- "$NEW" "${args[@]}"
python3 scripts/repair_bench.py "$OLD" "$NEW" "${args[@]}" > target/repairs.json
```

## Draft verification

This follow-up compares `34418e3` with `82b9106` using the same Linux CPU, Kaeru Large Q5_K_M, four threads, beam setting, lexicon and JSONL protocol as the [inference audit](#inference-audit). There was no retraining. Each pair ran on two resident release builds, reversing which one went first on successive inputs of each kind. The 90 release conversions alternate by input index and exclude predictions. Each row counts accepted spellings within the first 1, 3 and 10 displayed choices. The timer runs from Space until the candidate list returns. Enter must commit the displayed leader.

| Input set | Count | Previous Top 1 / 3 / 10 | New Top 1 / 3 / 10 | Median ms, previous → new | p95 ms, previous → new |
|---|---:|---:|---:|---:|---:|
| Release, clean | 80 | 72 / 74 / 75 | 72 / 75 / 76 | 142.9 → 110.7 | 298.9 → 276.4 |
| Release, typo | 10 | 4 / 4 / 4 | 4 / 4 / 4 | 117.7 → 99.6 | 218.8 → 310.6 |
| Existing controls, clean | 70 | 67 / 68 / 69 | 67 / 68 / 69 | 73.7 → 67.1 | 199.6 → 154.2 |
| Existing controls, typo | 30 | 3 / 10 / 10 | 7 / 17 / 17 | 95.7 → 86.1 | 185.8 → 227.3 |
| Additional controls, clean | 70 | 66 / 68 / 69 | 66 / 68 / 69 | 64.4 → 79.7 | 167.1 → 173.1 |
| Additional controls, typo | 30 | 1 / 7 / 7 | 3 / 13 / 13 | 132.2 → 118.8 | 320.4 → 270.1 |
| All clean | 220 | 205 / 210 / 213 | 205 / 211 / 214 | 77.0 → 83.3 | 274.7 → 245.2 |
| All typos | 70 | 8 / 21 / 21 | 14 / 34 / 34 | 109.5 → 109.0 | 263.7 → 270.1 |
| All conversions | 290 | 213 / 231 / 234 | 219 / 245 / 248 | 83.1 → 86.3 | 274.3 → 254.1 |

All 220 clean leaders were identical, including the 15 outside the accepted answers. No repair took first on clean inputs. No accepted Top 10 answer disappeared. The release input 今駅に着きました improved from missing to second. Its leader remains 今役につきました.

On the 30 existing typos, the prior forced EE09 run found 16 accepted answers. The IME previously retained 9 of these in the top ten. It now retains all 16. Of the seven recovered answers, 変更お願いします, 助かりました, 領収書をください and 配達時間を指定する now lead. 調査中です, お先に失礼します and 検索結果を表示する are second. The first implementation also changed にゅうりょくをやりまおす to 入力をやります. Restricting the vowel edit stopped that automatic rewrite. The intended 入力をやり直す remains missing.

The [additional controls](../scripts/repair_blind.tsv) were written separately and frozen before the first run. That run gave 3 / 12 / 12 on typos and exposed a lost ending variant. Preserving independent grammar variants recovered 外で待ってます. Both fixtures are now regression tests. They cannot provide an independent estimate of generalization. The first [fixture](../scripts/repair_controls.tsv) also exposed a lost alternative for きぷをなくした. The tag suggested キープを失くした. Dictionary expansion now retains 切符をなくした as a manual option.

Mean Space latency changed from 113.8 to 107.5 ms. Decoder calls fell from 5,895 to 4,488. The median increased by 3.2 ms across all inputs. For the same input, 131 pairs were faster and 159 slower, with a median paired increase of 8.3 ms. The lower average comes from larger savings on some expensive inputs. A draft still costs a prefill whenever the old trigger would have skipped the model. Timing depends on the input mix and CPU load.

The release check including prediction scored 86.6 against 85.9 previously. Top 1 / 3 / 10 changed from 80 / 88 / 89 to 80 / 89 / 90. The key p95 was 0.146 ms and the short Space p95 was 156.7 ms. On the separate ranking fixture, the completed-input popup and Space each scored 84/90 first choices, with zero takeovers. On the ten release typos, immediate, running and settled Space agreed and live matched the leader. The normal replay used ten direct and twenty prepared searches. At 60 ms between keys on twelve inputs, median immediate Space was 40.156 ms and live preview 85.235 ms. Immediate Space reused 197 of 223 prompt tokens.

A separate high-load run of the same decoder before the final commit bookkeeping fix had a Space median of 203.8 → 191.9 ms and p95 of 763.4 → 567.8 ms across 290 paired inputs. Both 70-input clean subsets had slower medians in that run. Auxiliary predictions exceeded their budgets, the release check failed and a paced live preview disagreed with Space on `hashi`. Some contextual checks overlapped other work. Isolated checks were repeated with the original deadlines. This leaves a risk of missing a live update under saturation. Native macOS performance is unverified.

Use the same `args` as above. The comparison fails if a previously correct clean leader loses credit or an accepted answer leaves the top ten.

```bash
python3 scripts/repair_bench.py "$OLD" "$NEW" "${args[@]}" > target/controls.json
python3 scripts/repair_bench.py --fixture scripts/repair_blind.tsv "$OLD" "$NEW" "${args[@]}" > target/extra.json
```

## Repair promotion

We compared `d86bc2b` and `2cd8092` with the [same model and paired Space protocol](#draft-verification). Both builds used Kaeru Large Q5_K_M on Linux CPU with four threads. No model weights changed. The [shared FSM](models/japanese-preedit.md) now establishes the ordinary winner before verifying a correction. It checks the first differing token as well as the whole proposal. The thresholds in the [ranking design](architecture/overview.md#candidate-ranking) are empirical. A weak proposal leaves competing dictionary repairs available.

| Input set | Count | Previous Top 1 / 3 / 10 | New Top 1 / 3 / 10 | Median ms, previous → new | p95 ms, previous → new |
|---|---:|---:|---:|---:|---:|
| Release, clean | 80 | 72 / 75 / 76 | 72 / 75 / 76 | 104.1 → 100.1 | 293.4 → 295.1 |
| Release, typo | 10 | 4 / 4 / 4 | 4 / 4 / 4 | 112.2 → 139.9 | 378.9 → 346.0 |
| Original, clean | 70 | 67 / 68 / 69 | 67 / 68 / 69 | 99.4 → 96.3 | 187.0 → 159.9 |
| Original, typo | 30 | 7 / 17 / 17 | 15 / 17 / 17 | 132.5 → 142.1 | 285.4 → 394.9 |
| Additional, clean | 70 | 66 / 68 / 69 | 66 / 68 / 69 | 117.7 → 115.4 | 256.6 → 244.5 |
| Additional, typo | 30 | 3 / 13 / 13 | 9 / 13 / 13 | 151.2 → 167.6 | 368.9 → 267.0 |
| New, clean | 70 | 66 / 67 / 67 | 66 / 67 / 67 | 105.8 → 101.6 | 203.8 → 231.1 |
| New, typo | 30 | 7 / 13 / 13 | 10 / 14 / 14 | 129.9 → 137.1 | 273.0 → 327.2 |
| All clean | 290 | 271 / 278 / 281 | 271 / 278 / 281 | 105.6 → 102.9 | 254.6 → 241.6 |
| All typos | 100 | 21 / 47 / 47 | 38 / 48 / 48 | 133.4 → 144.1 | 319.1 → 327.2 |
| All conversions | 390 | 292 / 325 / 328 | 309 / 326 / 329 | 111.9 → 111.6 | 273.0 → 274.0 |

All 17 changed leaders moved a correct second choice to first. None of the 290 clean leaders changed. The 35 top-ranked repairs all matched an accepted answer. This measures automatic correction on the fixture. The other 19 clean errors remain. No accepted answer left the top ten. Of the 62 remaining typo misses at first place, 10 are available in the top three and 52 are missing from the top ten.

The 30 original typos include 16 accepted answers from the [forced EE09 audit](inference-audit.tsv). The IME now shows 15 of these first, up from seven. For example, the aligner can verify the missing っ in 検索結果を表示する even though the dictionary also allows the mistyped reading. On かぎをわすれれました the naturalness gain was insufficient and the answer remains second.

The first 290 cases informed development. The [new fixture](../scripts/promotion_holdout.tsv) was written separately and frozen before running either build on it. Its 30 synthetic typos cover repeats, missed consonants, neighboring keys, transpositions and omitted っ or う. It added three first choices including 授業が始まる, and 今日の日記を書く became available in second place. Review fixes for edit position and dictionary scores left those results unchanged. The small sample cannot establish the error rate in real typing.

The median paired difference across all inputs was −0.5 ms. Mean Space latency was 132.6 → 134.0 ms. Decode calls were 5,921 → 5,928. Among typos, eight inputs needed fewer calls (median paired change −91.7 ms), ten needed more (+64.3 ms) and 82 had the same count (−0.6 ms). Checking token confidence reuses existing logits. Establishing an ordinary winner permits a comparison that was previously skipped, and keeping lexical alternatives for manual proposals can add decoding work. One clean input, そろそろいこっか, needed 13 extra calls. Load varied on the shared CPU. These results show a higher median for typos and do not establish a general speedup.

The 100-case release check with predictions passed with the previous score of 86.6 and Top 1 / 3 / 10 of 80 / 89 / 90. Key p95 was 0.294 ms and short Space p95 was 246.4 ms.

On the ten release typos the immediate, running and settled Space lists agreed and live matched the first choice. Normal mode recorded ten direct and twenty prepared searches. With 60 ms between keys on twelve inputs, median immediate Space was 74.8 ms and median live preview was 132.6 ms. Immediate Space reused 157 of 223 prompt tokens. These Linux protocol timings do not measure native macOS display latency.

The separate contextual ranking check **failed its inference gate** under load on both builds. The original emitted ten auxiliary failure or deadline records, and the new build emitted six on each of two runs. These counts are events, not distinct inputs. All runs recorded 240 prepared and 90 direct searches. All 90 Space lists and graded ranks agreed, with 84/90 correct leaders each for the completed popup and Space, and zero takeovers. Four popup lists differed between the original and the first new run, and three differed between runs of the new build. The short prediction deadlines were unchanged. Lower candidate stability under load remains an open issue.

Use the [previous commands](#draft-verification) with the two builds above and run the new fixture with the same arguments.

```bash
python3 scripts/repair_bench.py --fixture scripts/promotion_holdout.tsv "$OLD" "$NEW" "${args[@]}" > target/promotion.json
python3 scripts/ranking_bench.py --fixture scripts/ranking_blind.tsv -- "$NEW" "${args[@]}" > target/ranking.json
```

### Inferred ん at a particle boundary

Compared local Linux debug builds of `ba36803` and the [particle boundary check](models/japanese-preedit.md) via isolated `ibus-stdio` Space and Enter, CPU only, four threads, beam width 1, v0.3.2 lexicon. On Large Q5_K_M, [repair_bench.py](../scripts/repair_bench.py) reported identical first choices and accepted ranks on both 100-case fixtures. Correct first choices stayed at 133/140 for clean inputs and 25/60 for typos.

A separate diagnostic paired 資料・図書・美術・映画・歴史・科学・ホテル・会議・予約・仕事・明日・電車 with かな・かも・かね・かよ・だよ・だね・よね. Six controls covered `siryoukana` and explicit ん in 資料館・資料館な・映画館にも・美術館で・資料館も. The 90 intended spellings include ambiguous phrases and two ways of typing 資料かな. This is a regression probe, not an estimate of general accuracy.

| Model | Repair in first place | Intended spelling first |
|---|---:|---:|
| Large Q5_K_M | 4 → 0 | 52 → 55 |
| Medium Q5_K_M | 2 → 0 | 54 → 54 |
| Small Q4_K_M | 0 → 0 | 54 → 54 |

Large retained 資料館な as a manual alternative to 資料かな. Suppressing a repair does not resolve ordinary homophones. Large still chose 図書化も for 図書かも, Medium chose 美術家な for 美術かな and Small chose 資料金 for 資料かな.

### Ordinary conversion at the same boundary

The next comparison keeps the inferred-ん check in both builds. For a verified noun followed by a possible sequence of particles or auxiliaries, the engine checks the longest dictionary match, compares suffix costs and scores both spellings as complete clauses in the left context. Only the comparison supplies a final stop when punctuation is absent.

| Model | Intended first on the same 90 inputs | First choices changed on 49 separate controls |
|---|---:|---:|
| Large Q5_K_M | 55 → 77 | 0 |
| Medium Q5_K_M | 54 → 71 | 0 |
| Small Q4_K_M | 54 → 72 | 0 |

These are development cases. The initial split alone displaced 先生方, 先生方も, 教え方 and 仕事の中. The controls informed the final checks. The [input feedback probe](../scripts/check-input-feedback.py) now exercises these boundaries, punctuation and user registrations. All three models passed its 26 inputs. Ambiguous compounds still compete, for example 映画化も remains first for えいがかも even when the intended phrase is 映画かも.

The compound check considers all exact homophones. With 市内も as left context, limiting it to the first eight entries for けんか changed 県下も to 県かも on Large. The regression test covers 県下, ranked thirteenth in the v0.3.2 lexicon.

On Large, first choices and accepted ranks matched on all 200 repair controls. The 90 Space inputs from the release suite also had identical first choices. A single alternating run on Linux CPU with debug builds measured median Space time of 75.7 → 76.4 ms on those release inputs and 49.9 → 55.4 ms on the 90 ending probes. The 24 probes that changed first choice took 59.0 → 73.7 ms at the median. This measures JSONL conversion on this host only.

## Candidate generation

We traced the [52 missing answers](generation-audit.tsv) from [repair promotion](#repair-promotion) in a separately instrumented copy of `38c6e01`. Its 390 requests reproduced the original 309 / 326 / 329 hits and 5,928 decode calls. For all 52, EE09 ran and its greedy output missed the accepted answer. It repeated the ordinary surface 26 times. The ordinary reading-constrained beam also missed all 52. Two alternative-reading searches produced the answer, but neither answer entered the pool. No loss among these 52 occurred during final ranking or display.

| First observed failure | Missing | Recovered in Top 3 |
|---|---:|---:|
| No alternative reading generated (`no_variant`) | 26 | 8 |
| All proposed readings filtered before search (`filtered`) | 8 | 1 |
| Up to two alternative readings searched without a matching completion (`no_hit`) | 16 | 3 |
| First completion selected before comparing scores (`first_finish`) | 1 | 1 |
| Naturalness check rejected a supported ending (`naturalness`) | 1 | 1 |

A proposed reading need not be the intended one. For がこうにいく, 学校に行 finished first with score −7.37, then 学校に行く scored −0.073. For かいものにいってきまし, 買い物に行ってきます scored −0.163. Both now appear second. The [shared FSM](models/japanese-preedit.md) also uses competing tokens from the existing EE09 evaluation. A local edit must explain the full reading. Its suffix has not been decoded on that branch, so the alternative can only be selected manually.

Paired Space measurements compare uninstrumented `38c6e01` and `bc2fc43` on a shared Linux i5-12600 CPU with Kaeru Large Q5_K_M, four threads, no GPU layers and beam setting 1. Both resident builds received the same keys, alternating order with learning disabled, as in [draft verification](#draft-verification). Timings include the round trip through ibus-stdio. No weights or deadlines changed.

| Input set | Count | Previous Top 1 / 3 / 10 | New Top 1 / 3 / 10 | Median ms, previous → new | p95 ms, previous → new |
|---|---:|---:|---:|---:|---:|
| Release, clean | 80 | 72 / 75 / 76 | 73 / 75 / 76 | 145.1 → 143.2 | 475.4 → 374.4 |
| Release, typo | 10 | 4 / 4 / 4 | 4 / 8 / 8 | 183.3 → 182.0 | 387.1 → 286.5 |
| Original, clean | 70 | 67 / 68 / 69 | 67 / 68 / 69 | 91.6 → 88.9 | 190.1 → 152.1 |
| Original, typo | 30 | 15 / 17 / 17 | 16 / 22 / 22 | 127.2 → 143.3 | 292.1 → 282.7 |
| Additional, clean | 70 | 66 / 68 / 69 | 66 / 68 / 69 | 95.6 → 103.8 | 200.8 → 214.8 |
| Additional, typo | 30 | 9 / 13 / 13 | 9 / 17 / 17 | 161.2 → 160.9 | 322.1 → 290.6 |
| Previous holdout, clean | 70 | 66 / 67 / 67 | 66 / 67 / 67 | 97.8 → 105.8 | 213.5 → 227.0 |
| Previous holdout, typo | 30 | 10 / 14 / 14 | 11 / 15 / 15 | 143.6 → 156.2 | 291.4 → 239.6 |
| All clean | 290 | 271 / 278 / 281 | 272 / 278 / 281 | 105.1 → 109.7 | 325.4 → 319.3 |
| All typos | 100 | 38 / 48 / 48 | 40 / 62 / 62 | 146.6 → 157.2 | 302.0 → 286.5 |
| All conversions | 390 | 309 / 326 / 329 | 312 / 340 / 343 | 117.2 → 122.1 | 317.9 → 294.3 |

All 14 recovered answers ranked second (11) or third (3). Of the original 100 typos, 22 now require selection and 38 still have no accepted answer in the top ten. Two existing second choices moved to first, 鍵を忘れました and 必ず戻ります. Among the 290 clean cases, 今駅に着きました replaced 今役につきました.

The [additional 100 cases](../scripts/generation_holdout.tsv) were written separately before testing. On the first run the 30 typos gained 写真を撮りたい but lost 学校に遅れる, leaving nine Top 10 hits. Weak agreement between both passes now permits lexical search. That change makes this sample a regression check. One gain on the 70 clean cases is a spelling preference, 知らないふりはできない over 知らないフリはできない. Both clean gains across the 490 cases came from the correction path, so those selections bypass learning.

| Inputs including the additional sample | Count | Previous Top 1 / 3 / 10 | New Top 1 / 3 / 10 | Median ms, previous → new | p95 ms, previous → new |
|---|---:|---:|---:|---:|---:|
| Additional sample, clean | 70 | 64 / 67 / 67 | 65 / 67 / 67 | 101.9 → 99.1 | 298.1 → 213.0 |
| Additional sample, typo | 30 | 7 / 9 / 9 | 7 / 10 / 10 | 126.5 → 126.7 | 342.5 → 296.3 |
| All clean | 360 | 335 / 345 / 348 | 337 / 345 / 348 | 104.4 → 109.3 | 317.9 → 294.3 |
| All typos | 130 | 45 / 57 / 57 | 47 / 72 / 72 | 144.2 → 148.7 | 306.1 → 287.6 |
| All conversions | 490 | 380 / 402 / 405 | 384 / 417 / 420 | 115.9 → 120.1 | 317.9 → 290.3 |

No accepted leader or Top 10 answer was lost across 490 inputs. All 45 top-ranked repairs matched an accepted answer. Lower choices can still be noisy, including ビールの入り口 for びるのいりぐち.

All 980 paired conversions succeeded. Decode calls fell from 7,431 to 7,318 (clean 5,060 → 5,013). Seven inputs used fewer calls and one needed more, 今更引くに引けない (11 → 36). The median of paired differences was +0.2 ms overall and −0.1 ms on clean inputs. The table compares the two distributions separately. The higher medians and variable load preclude a general speedup claim. Mean Space latency rose from 141.5 to 148.8 ms including one 4,940 ms result for ぎたーをひく (previously 52 ms, eight calls on each build).

On the ten release typos, Space immediately, during inference and after settling gave identical lists, and live agreed on first choice. There were 20 prepared and 10 direct searches plus two auxiliary failure or deadline records. On twelve inputs paced at 60 ms per key, immediate Space took 91.3 ms at the median and reused 156 of 223 prompt tokens. Live preview took 115.2 ms at the median. Native macOS UI latency remains unverified.

The contextual ranking test **failed the inference gate on both builds**. The baseline produced 14 auxiliary failure or deadline events and the new build produced six. The 90 Space lists agreed across builds, and each build scored 84/90 first choices on completed popups and Space with zero takeovers. Six popup lists differed. During an overlapping run, the English prediction probe with a 120 ms budget returned no result for “I am not huma”. The cause is unverified. All 172 workspace tests passed when run separately with the same deadlines.

The release suite including predictions scored 89.7 with Top 1 / 3 / 10 of 81 / 93 / 94, key p95 of 0.298 ms and short Space p95 of 230.2 ms. **It failed the release gate** with four auxiliary failure or deadline events. Counts of events can include two records from the same request.

A separate alternating replay of ぎたーをひく and いつもありがとうございます ten times each per build did not reproduce the multi-second stalls. For ぎたーをひく, the median was 248.9 → 248.7 ms, with a maximum of 510.6 → 575.8 ms. For いつもありがとうございます, which had taken 10.3 s on an intermediate build, the median was 528.0 → 406.2 ms and the maximum was 941.4 → 1,068.4 ms. Leaders and decode counts agreed across the builds. The cause of the outliers remains unverified.

A follow-up release check with both builds restricted to logical CPUs 2, 4, 6 and 8 under heavy contention failed before completion on each build. A full conversion exceeded its 926 ms budget with zero recorded decode calls in both runs. These runs provide no comparable quality scores. The paired measurements above used the default scheduler.

Use the [inference audit arguments](#inference-audit) with the two release binaries and the same lexicon. The diagnostic traces were taken outside the timed builds.

```bash
for fixture in repair_controls repair_blind promotion_holdout generation_holdout; do
  python3 scripts/repair_bench.py --fixture "scripts/$fixture.tsv" "$OLD" "$NEW" "${args[@]}" >"target/$fixture.json"
done
python3 scripts/release_quality.py --report target/generation-release.json -- "$NEW" "${args[@]}"
python3 scripts/ranking_bench.py --fixture scripts/ranking_blind.tsv -- "$NEW" "${args[@]}" >target/generation-ranking.json
```

## CPU contention

Linux CPU, Kaeru Large Q5_K_M, llama.cpp v1.2.0 linked with GNU OpenMP, four threads, Beam 1 and GPU layers 0. The reference is `fe538a1` and the updated build is `65c3642`. The IME and two CPU-bound processes shared logical CPUs 2, 4, 6 and 8 on separate physical cores. Each run used isolated settings. The short Space and key columns are p95 times in milliseconds. The first Space column covers the smoke conversion after engine readiness.

| Build | Competing processes | First Space (ms) | Short Space | Key | Release score | Top 1 / 3 / 10 |
|---|---:|---:|---:|---:|---:|---|
| Reference | 0 | 42.1 | 89.2 | 0.211 | 89.7 | 81 / 93 / 94 |
| Reference | 2 | 1,879.8 | — | — | stopped at smoke | — |
| Updated | 0 | 51.4 | 93.0 | 0.152 | 89.7 | 81 / 93 / 94 |
| Updated | 2 | 90.6 | 172.8 | 0.153 | 89.7 | 81 / 93 / 94 |

The reference exceeded the 926 ms budget after one successful decode. It committed 今日配意天気 for きょうはいいてんき. The updated build completed ten calls in that request, spent 87.4 ms in the backend (longest call 38.3 ms), dropped to two threads and committed 今日はいい天気. The first-request times are individual observations. No comparable loaded distribution exists for the reference. All 100 reported lists agreed with the unloaded reference on both updated runs.

With the original engine under the same contention, reducing the fixed thread count from four to two let an 18-input probe finish with median Space of 102.9 ms. Four threads completed only four requests. Separately, limiting GNU OpenMP spinning to 256 iterations with four threads fixed allowed 14 requests to complete at a median of 208.8 ms. This implicates synchronization under oversubscription. The cause of the earlier isolated multi-second delays under the default scheduler remains unverified.

The blind ranking check passed under both loads. All 150 rows matched the unloaded reference, including 84/90 correct first choices in both the normal popup and Space, zero takeovers and 2/35/43 completion hits. Each run counted 240 prepared and 90 direct conversions. The client compared immediate, in-flight and settled Space with live conversion. There were no reported auxiliary failures.

For a smaller stress probe, take every 17th entry modulo the 90 release conversions starting at index zero, then the first 20 settled blind ranking inputs. With two competitors, median / p95 Space was 111.0 / 249.5 ms. With three it was 189.0 / 426.1 ms. Neither run reported an inference failure or missed deadline. All candidate lists agreed between runs. An earlier build with an 8 ms detection threshold and 256 spin iterations recorded two auxiliary errors with three competitors. These small samples cannot exclude intermittent timeouts.

In a separate 30-input test a single worker alternated 3 ms busy and 17 ms sleeping. Median / p95 Space rose from 72.2 / 172.2 ms to 77.5 / 182.2 ms. With the 16 ms threshold and 1,024 spin iterations, 11 of 30 requests used fewer than four threads, down from 19 with the initial settings (86.4 ms median). This comparison cannot isolate each effect.

Under the default scheduler with no synthetic competitors we alternated the binaries over the same [490 conversions](#candidate-generation). Every first choice and accepted rank agreed, including all 45 correct first-place repairs. Both builds made 7,318 successful conversion decode calls.

| Inputs | Top 1 / 3 / 10 on both | Median Space (ms) | p95 Space (ms) |
|---|---|---:|---:|
| 360 clean | 337 / 345 / 348 | 46.0 → 50.0 | 101.3 → 109.1 |
| 130 typo | 47 / 72 / 72 | 64.0 → 66.7 | 129.6 → 135.6 |
| 490 combined | 384 / 417 / 420 | 51.3 → 54.6 | 121.4 → 129.4 |

The median paired difference was +2.7 ms. Bounded spinning trades some throughput under light load for responsiveness under heavy contention. The clock measures all CPU activity in the process and can miss contention if unrelated work runs concurrently. Hardware, runtime and explicit OpenMP settings affect the result. Native macOS and Windows latency remains unverified.

At 60 ms per keystroke on twelve inputs, immediate Space took 43.0 ms at the median without competing workers and 86.2 ms with two workers. Live preview took 87.4 and 85.3 ms respectively. Both runs reused 197 of 223 prompt tokens for immediate Space. On the ten release typos, immediate, running and settled Space agreed on their lists and live agreed on first choice. Each run used 20 prepared and 10 direct searches.

To reproduce the release and ranking comparisons, use the [inference audit arguments](#inference-audit). Select four separate physical cores with `taskset -c 2,4,6,8` on this host. Run the two commands from [candidate generation](#candidate-generation) separately on each binary with the same affinity, first alone and then alongside two processes on that mask. Each competitor spins on `time.monotonic()` for at most 130 seconds. Stop both when the client exits and cap each client at 120 seconds. Leave `GOMP_SPINCOUNT` and `OMP_WAIT_POLICY` unset. For the paired check, alternate the first binary on successive inputs with learning disabled, using the four fixtures above plus the 90 non-prediction rows from the release suite.

## Verified kana tails

Compared `804d1dd` with `d7261ee` through Linux `ibus-stdio` on Kaeru Large Q5_K_M, CPU only, four threads, configured beam width one. Use the [CPU contention procedure](#cpu-contention) and [inference audit arguments](#inference-audit) with a writable temporary directory on tmpfs. Leave the scheduler unconstrained for the paired 490 inputs. Capture the full list returned by Space for each binary before grading. The four repair fixtures alternate the first binary within each input class. The 90 release conversions alternate it by row. Learning was off.

The original 90 conversions spent 1,377 of 1,679 backend calls in the exact reading beam. A single surviving beam can evaluate a short kana suffix in the same batch as the chosen token. Only rows matching the usual search survive. Broader drafts with a single CPU worker added about 8 ms of median paired main-thread CPU time in two exploratory comparisons on 40 inputs. The implementation disables drafting with one worker, during CPU throttling and for GPU contexts. No change to search width, scoring, thread recovery or deadlines.

| Inputs | Top 1 / 3 / 10 on both | Decode calls | Median Space (ms) | p95 Space (ms) |
|---|---|---|---:|---:|
| 360 clean | 337 / 345 / 348 | 5,013 → 4,551 | 55.46 → 54.92 | 125.40 → 124.35 |
| 130 typo | 47 / 72 / 72 | 2,305 → 2,111 | 75.47 → 76.48 | 175.29 → 171.68 |
| 490 combined | 384 / 417 / 420 | 7,318 → 6,662 | 62.04 → 61.67 | 149.60 → 147.49 |

All ordered lists matched, including 45 correct repair leaders. Neither build reported a conversion failure or exceeded its budget. Mean Space was 70.71 → 70.63 ms. The median of paired differences was +0.17 ms. A descriptive 95% bootstrap interval resampling input pairs (2,000 draws, Python seed 1217) was −0.76 to +0.71 ms. This does not establish a general latency improvement. The 182 inputs saving at least two calls had a median paired difference of −1.64 ms, the 109 saving one +0.39 ms, and the 199 saving none +1.89 ms. These groups are defined after decoding. Unused rows still cost work.

For the release gate, bind both the engine and the client to the four physical cores above. Each row below compares one run per binary. All four scored 89.7, agreed on the reported lists across all 100 cases, and passed the original timing and inference checks.

| Competing workers | Median / p95 Space over 90 conversions (ms) | Short-input p95 (ms) | Key p95 (ms) | Decode calls across 110 measured requests |
|---|---|---|---|---:|
| 0 | 64.65 / 180.74 → 69.17 / 162.18 | 96.08 → 119.29 | 0.125 → 0.128 | 1,881 → 1,753 |
| 2 | 120.00 / 290.09 → 123.05 / 293.81 | 182.66 → 190.53 | 0.170 → 0.172 | 1,881 → 1,881 |

With two competitors, every measured request dropped to one or two workers on both builds. The single-run latency differences include scheduler variation. In particular the short-input measurements regressed. The reduced call count alone does not measure typing latency.

To check the short-input result, repeat just the 90 release conversions four times with the same affinity and no synthetic competitors. Alternate binary order per input and reverse the starting binary each pass. All 360 pairs matched with zero budget overruns. Median / p95 Space was 78.05 / 197.80 → 74.32 / 182.20 ms. The median paired difference was −1.94 ms. Across the 148 measurements with at most 24 keystrokes the corresponding times were 60.20 / 124.46 → 53.91 / 119.18 ms. These are repeated measures of the same inputs. The reference throttled on 85 conversions and the updated build on 21. For the 260 pairs where both stayed at four threads, median / p95 was 74.30 / 181.16 → 73.57 / 180.66 ms. The larger difference includes uneven CPU availability.

A separate pass used the twelve words in `scripts/typing_bench.py` at 60 ms per key with timers serviced, once per binary. Median immediate Space was 40.25 → 35.36 ms and median final live preview 85.24 → 75.22 ms. Both reused 197 of 223 prompt tokens. The ten release typos agreed between immediate, running and settled Space, with live matching the first choice. Both used 20 prepared and 10 direct searches. The sample is small and the two passes ran at different times.

An earlier paired pass during severe host I/O pressure returned the same 490 ordered lists. Median Space was 86.66 → 84.66 ms and p95 480.65 → 522.68 ms, with one over-budget reference request. A reference Space took 32.9 s while the engine recorded 321 ms. The origin of the gap is unverified. A temporary storage quota error invalidated the first release reports. The first ranking runs also recorded auxiliary deadlines (10 without competitors during workspace checks, 4 with two competitors on the updated build). The tables above use complete reruns after removing the partial asset copy and isolating temporary configuration and logs.

The blind ranking gate passed without synthetic competition. The updated build used 1,422 conversion calls versus 1,476. All 150 rows matched. With two competitors, a reference-first pass failed the strict auxiliary checks on both builds. The reference recorded one auxiliary deadline and the updated build three, each paired with a backend failure. Three updated popup lists differed below first place. Reversing run order, both passed with all 150 rows identical to the unloaded reference. Every pass retained 84/90 correct leaders for both normal display and Space, zero takeovers, and 2/35/43 completion hits. Auxiliary prediction runs separately after the prepared conversion is handed off. Intermittent completion timeouts remain unresolved. Native macOS, Windows and GPU performance is unverified.

## CPU team recovery

Compared `1d9d794` and `acbca53` on an Intel Core i5-12600 under Linux, Kaeru Large Q5_K_M and llama.cpp v1.2.0 (AVX2, GNU OpenMP), four requested CPU threads, GPU layers zero and configured beam width one. The [CPU contention procedure](#cpu-contention) defines affinity, load, deadlines and commands. Use a tmpfs temporary directory for the isolated client configurations. Host I/O pressure and other processes varied during the runs.

### Choosing a worker count

We tried spin limits from 128 through 4,096. On 18 release conversions without added competition, 128 and 512 gave median Space times of 107.6 and 101.0 ms. The prior 1,024 gave 80.2 ms. In a second sweep 3,072 gave 75.2 ms and 4,096 gave 101.5 ms. These short sweeps were insufficient to pick a new default. Rebuilding just the CPU libraries from the pinned source with `GGML_NATIVE=ON` yielded 85.4 vs 75.3 ms on 26 inputs without competitors and 127.5 vs 117.2 ms with two. We kept the portable runtime. This compared two builds of llama.cpp. Other inference engines were not evaluated.

In an intermediate build starting immediately with four workers and 3,072 spins, the first conversion with three competitors took 392 ms, with one backend call lasting 218 ms. The previous build took 233 ms with a longest call of 93 ms. The final implementation starts with at most two CPU workers, then probes higher parallelism on a successful primary prefill. In a subsequent pilot with `d3b4f09` the first conversion took 241 → 194 ms, with a longest call of 118 → 89 ms. With two competitors that first conversion took 97 → 136 ms. Individual startup samples are noisy.

The `bcb81fc` pilot used 3,072 spins. It cut median Space from 58.31 to 56.24 ms for the 490 paired conversions but clean-input p95 rose from 111.04 to 124.31 ms. In two further tests we varied only the spin limit on this same binary. With two competitors, measured OpenMP barrier time per conversion summed across participating threads grew from 38.37 to 79.43 ms and from 36.00 to 61.36 ms in reverse order. Without added competition it went from 63.89 to 130.92 ms and from 54.03 to 40.81 ms. We kept the original 1,024 limit. Explicit wait settings still take precedence. The remaining tables use the final build.

### Contextual completion

Each resident process ran the same 150 inputs from `scripts/ranking_blind.tsv` using `ranking_bench.probe(client, case, "settled")`. Alternate which binary runs first by row, disable learning and set the popup delay to 60 ms. Times cover reset, typing, polling until settled and Space for the 90 complete-input controls. They are protocol timings, not native display latency. Count only auxiliary deadline events. An aborted call can also emit a failure record for the same event.

| Competing processes | Median (ms) | Mean (ms) | p95 (ms) | Auxiliary deadline events | Affected inputs / 150 |
|---|---:|---:|---:|---:|---:|
| 0 | 109.19 → 99.21 | 107.43 → 102.42 | 172.44 → 144.47 | 0 → 0 | 0 → 0 |
| 2 | 161.71 → 161.03 | 165.23 → 161.61 | 255.90 → 236.45 | 0 → 0 | 0 → 0 |
| 3 | 269.59 → 260.46 | 265.98 → 256.24 | 398.80 → 380.42 | 19 → 7 | 14 → 6 |

All six runs retained 84/90 correct leaders for both the normal popup and Space, zero takeovers and identical Space lists within each pair. No prepared conversion failed. Both builds matched all 150 unloaded reference rows with zero and two competitors, with 2/35/43 completion hits at Top 1/3/10 out of 90. With three competitors the reference differed from its unloaded run on 13 popup lists and the updated build on six, all below first place. Completion hits improved from 2/33/41 to 2/34/42. One correct suggestion on `irasshai-extend2` was still missing compared with the unloaded run.

Within the 88 rows with left context and at least three kana, median times were 119.04 → 112.37, 177.29 → 176.77 and 303.71 → 290.72 ms. At three competitors these rows accounted for 15 → 3 deadline events. The two-kana cases had 3 → 4 events and do not run continuation. These counters cover all auxiliary work, including rescoring. They cannot distinguish which prediction timed out. The mean backend time for the prepared conversion alone was 27.63 → 26.90, 48.20 → 46.04 and 80.42 → 75.59 ms.

The median of paired changes was −0.40, −1.12 and −2.53 ms. Descriptive 95% bootstrap intervals were [−1.22, 0.02], [−3.48, 0.16] and [−14.62, −0.44] ms (2,000 resamples, seed 1217). Marginal percentiles and paired changes answer different questions. These samples do not show a consistent per-input speedup without competition.

The two searches formerly needed up to twelve calls. Separate prompts and shared generation need at most eight when eligible. The reading and continuation use their original seed limits, filters and order. They share their combined 210 ms allowance, bounded by the job deadline. A failed shared batch can lose an already finished group. Separate generation still uses 90 and 120 ms. A pair rejected for capacity after tokenization incurs extra encoding work.

A discarded prototype batched the prompt rows too. Seven unprompted popup lists changed below first place even without timeouts. A real-model test with left context also caught a different second continuation after combining prompts. Keeping the prefills separate restored both texts and mean log probabilities within 0.0001 in that test. In an earlier scheduler-only stress run with two competitors and unrelated machine-wide CPU pressure, 117 auxiliary deadlines changed 75 popup lists and two leaders against the unloaded reference. That run failed the strict ranking checks. The paired tests do not establish a bound under arbitrary system load.

### Conversion accuracy and latency

The [490-input procedure](#verified-kana-tails) returned identical ordered Space lists on every input. All 45 first-place repairs matched the accepted answers. No conversion failed or exceeded its budget in this comparison.

| Inputs | Top 1 / 3 / 10 on both | Median Space (ms) | Mean Space (ms) | p95 Space (ms) |
|---|---|---:|---:|---:|
| 360 clean | 337 / 345 / 348 | 60.32 → 58.21 | 69.62 → 68.98 | 147.95 → 149.49 |
| 130 typo | 47 / 72 / 72 | 90.44 → 90.76 | 100.59 → 99.40 | 194.95 → 187.72 |
| 490 combined | 384 / 417 / 420 | 64.94 → 63.86 | 77.84 → 77.05 | 168.08 → 159.91 |

The median paired change was −0.48 ms (descriptive 95% bootstrap interval −0.65 to −0.24 ms, 2,000 resamples, seed 1217). Of 490 pairs, 287 were faster. Clean-input p95 and typo median rose slightly. Backend calls totaled 6,674 → 6,684, unchanged for 470 pairs. Mean time inside llama.cpp was 73.57 → 72.87 ms per conversion, median 61.52 → 60.18 ms and p95 161.72 → 152.49 ms. With both builds at four workers throughout, 442 pairs had identical call counts and a median paired Space change of −0.51 ms. An earlier run at `08c1d9b` retained all ordered lists but a 65-call request took 1,063 ms against a 1,024 ms budget.

### Release and typing checks

Both Linux runs of `scripts/release_quality.py` passed with score 89.7. All 100 reported top tens matched the reference. Each Space distribution covers 90 non-prediction cases. The release gates ran in separate processes at different times. On the updated run without synthetic competition, 20/110 requests used a single worker at some point. With two competitors no request did. Changes in host load can dominate these measurements.

| Competing processes | Median Space (ms) | p95 Space (ms) | Short-input p95 (ms) | Key p95 (ms) |
|---|---:|---:|---:|---:|
| 0 | 82.11 → 79.98 | 206.31 → 222.06 | 115.38 → 309.59 | 0.148 → 0.174 |
| 2 | 127.75 → 102.41 | 313.16 → 249.91 | 221.80 → 153.40 | 0.185 → 0.151 |

On the same 37 short inputs (at most 24 keys) within the interleaved 490-case run, median Space was 50.89 → 56.66 ms and p95 was 109.37 → 104.31 ms. The large short-input p95 regression did not recur in that run. The independent full blind ranking checks passed with both zero and two competitors. All 150 rows matched the unloaded reference. This includes checks for immediate, in-flight and settled Space, plus live display. No auxiliary failures occurred in either full check.

A separate unpaired `typing_bench.paced_latency` run reused 197/223 prompt tokens in both builds but showed worse median immediate Space (36.59 → 61.21 ms) and live preview (78.81 → 85.52 ms). To reduce order effects, keep both clients resident, warm each with the same conversion and alternate the first client per word. Repeat the 12 words with order reversed. Service timers between keystrokes at 60 ms intervals. Across the resulting 24 pairs per mode, median / p95 immediate Space was 63.82 / 102.73 → 56.84 / 93.47 ms. Live preview was 85.62 / 156.51 → 93.09 / 142.30 ms. Candidate lists matched throughout. Live median regressed in this sample.

Automatic work can abort when the next key supersedes it. A further 12-word paired pass checked the intent of unsuccessful metrics. Both builds recorded 48 incomplete prepared requests in normal mode and 24 in live mode. None exceeded the deadline. Every explicit conversion succeeded and all candidate lists matched. The metrics do not individually identify the cause of each abort. On this repeat, Space medians were 60.17 → 65.82 ms and live medians were 85.42 → 85.48 ms. These small samples do not support a reliable typing speedup.

### Scheduling measurements

For each load, keep both engines resident on CPUs 2, 4, 6 and 8. Use the first 60 indices `(17 * i) % 90` into the non-prediction release cases. Alternate the first binary by input. Use a fresh private context with learning disabled. Immediately before and after each `client.convert`, sum CPU time and runnable wait from `/proc/<pid>/task/*/schedstat` and voluntary switches from the corresponding `status` files. Those counters include typing and Enter. Space timing covers only that key. Backend time sums the request's timed llama.cpp calls. Runnable wait excludes time asleep.

| Competitors | Median Space (ms) | p95 Space (ms) | Mean backend (ms) | Mean CPU (ms) | Mean runnable wait (ms) | Mean voluntary switches |
|---|---:|---:|---:|---:|---:|---:|
| 0 | 65.79 → 66.39 | 153.74 → 150.66 | 66.88 → 67.60 | 266.84 → 260.50 | 1.59 → 0.62 | 219.57 → 158.70 |
| 2 | 105.94 → 102.52 | 255.45 → 246.85 | 114.01 → 112.10 | 226.65 → 225.02 | 5.61 → 3.29 | 208.93 → 164.92 |
| 3 | 179.84 → 179.43 | 436.89 → 424.72 | 197.08 → 197.74 | 200.84 → 202.88 | 10.42 → 8.91 | 247.77 → 227.42 |

All 180 pairs agreed and stayed within budget. In these runs the minimum team size under two competitors was always two, and under three it was one. Tail latency, runnable wait and voluntary switches fell. Mean backend time increased slightly under zero and three competitors. An earlier trial with 3,072 spins during compilation also lost a long first choice after exceeding its time budget.

### OpenMP synchronization

For a separate diagnostic, instrument the Linux test process only. Wrap `GOMP_barrier` with `CLOCK_MONOTONIC` timestamps before and after the real function. Accumulate elapsed nanoseconds and call counts in separate cache-line-aligned slots per thread. The runtime is loaded before main for this probe, so explicitly set `GOMP_SPINCOUNT=1024` for both binaries before launching them. Use the first 36 inputs from the scheduling procedure, then repeat with fresh processes and reversed binary order. Sum over all participants and divide by 72 conversions per binary. This includes spinning, sleeping, preemption and the overhead of timing. Simultaneous waits overlap. Summed thread time cannot be subtracted from Space latency. No instrumentation ships in the IME.

| Competitors | First pass (thread ms) | Reverse order (thread ms) | Overall (thread ms) | Mean barrier entries across threads |
|---|---:|---:|---:|---:|
| 0 | 22.16 → 23.16 | 24.02 → 22.28 | 23.09 → 22.72 | 31,262 → 31,238 |
| 2 | 28.00 → 17.64 | 25.41 → 18.38 | 26.71 → 18.01 | 16,942 → 16,856 |
| 3 | 24.41 → 11.04 | 25.60 → 11.05 | 25.00 → 11.05 | 343 → 233 |

Under competition both orders showed less aggregate barrier time. Without competition the direction varied. With three competitors the team spent most of its time at one worker, where ggml bypasses the barrier. This limits the impact of any synchronization improvement on overall conversion time. Native macOS and Windows timing, GPU paths and other inference engines remain unverified.

## Short live readings

Compared `951439f` with the [three-character minimum](models/japanese-preedit.md#ライブ変換の対象) on Linux with Kaeru Large Q5_K_M, the packaged lexicon, libllama 1.2.0, beam width 1 and four CPU threads pinned to 2/4/6/8. With live conversion enabled, reset the empty context before each input. For latency, run the builds in A/B/B/A order with one warm-up and eight measured pairs per run. Each median covers 16 samples per build through `ibus-stdio`.

| Operation | Before | After |
|---|---:|---:|
| Automatic searches while typing and settling `nee`, `neek`, `neko`, `sou`, `ime` once each | 6 | 0 |
| Space reply after typing はし and pausing 180 ms | 0.30 ms | 22.41 ms |
| From the final key of あした to the settled 明日 preview | 18.53 ms | 15.49 ms |

Both immediate Enter and settled Enter kept ねえ. Space now pays the search cost for short readings. The preview sample measures one reading on this machine and does not establish a general speedup.

## Commit and dictionary isolation

Compared the shared commit path with `0092ad5` using Kaeru Large Q5_K_M, Linux CPU, four threads, beam setting 1 and the [paired Space procedure](#verified-kana-tails). Both processes used the same lexicon and libllama. Each case started in a new private context with learning off. This isolates candidate generation from personalization. Dictionary changes, learning and commit behavior require separate tests.

| Inputs | Top 1 / 3 / 10 on both | Median Space (ms) | Mean Space (ms) | p95 Space (ms) |
|---|---|---:|---:|---:|
| 360 clean | 337 / 345 / 348 | 48.50 → 48.19 | 57.37 → 57.14 | 106.30 → 105.95 |
| 130 typo | 47 / 72 / 72 | 66.42 → 68.22 | 74.74 → 74.69 | 134.69 → 135.83 |
| 490 combined | 384 / 417 / 420 | 52.96 → 53.49 | 61.98 → 61.80 | 130.21 → 132.03 |

All 490 ordered lists matched, with 6,653 decode calls per build and no inference failures or budget overruns. The median paired change was +0.12 ms. The typo median and combined p95 rose slightly. The results do not establish a general speedup.

The 100-case release check scored 89.7 for both builds in both conditions. With processes pinned to logical CPUs 2, 4, 6 and 8, short-input p95 was 94.85 → 94.55 ms alone and 155.54 → 152.95 ms with two competing CPU workers. Key p95 stayed under 0.16 ms. These are single runs. Normal and live Space also matched immediate conversion with one search per input. In the paced check, Space reused 197 of 223 prompt tokens.

An isolated Linux IBus run exercised 19 scenarios with the real model, including dictionary registration, history reload, live Enter and a guarded replacement after two commits. In a separate context-free probe, the model's first choice for `だい３しゃ` remained `第3社`. Looking up the spoken number and verifying the resulting spelling restored `第3者` and `第３者` at positions two and three. This input is outside the paired 490. Native macOS and Windows behavior remains unverified.

## Personal learning

### Protected field reuse and normal Space

Baseline `7977209`, Linux CPU, four threads on CPUs 2/4/6/8, Kaeru Large Q5_K_M, beam setting 1, synthetic profiles. On a private IBus daemon the new test 24 failed on the baseline and passed after the change. The test keeps the stale public event in case 21 blocked, then commits 日本 once on the matching return with no learning write. Renewed password, PIN and hidden-text requests block the next key. Focus changes without a key and replacing the engine for the same field each failed before their respective review corrections and passed afterwards.

**Typing.** Three runs of the 12 normal inputs and left context from [the paced probe](../scripts/typing_bench.py). Poll between keys at 60 ms intervals and vary the last interval from the last key dispatch to Space. Zero means immediately on reply. Alternate the binaries for each input. The candidate popup retains its 500 ms setting. The first run preceded the final Linux-only engine handoff fix. This protocol uses stdio and bypasses the IBus frontend.

| Last interval | Pairs | Space median ms | Space p95 ms | Key p95 ms |
|---|---|---|---|---|
| Immediate | 36 | 50.52 → 48.50 | 129.94 → 153.95 | 3.67 → 3.53 |
| 80 ms | 36 | 49.45 → 36.89 | 84.11 → 119.75 | 4.97 → 5.27 |
| 110 ms | 36 | 23.19 → 1.90 | 62.20 → 73.25 | 3.34 → 3.44 |
| All | 108 | 42.08 → 33.55 | 99.05 → 121.82 | 3.73 → 3.70 |

Ordered Space lists matched in all 108 pairs. Earlier generation helped the median, particularly after a pause, while p95 worsened. Mean Space latency fell from 44.30 to 39.57 ms. CPU time in the two instrumented passes was 8.86 → 9.70 and 8.92 → 8.90 seconds. The last pass reported 143 → 162 unsuccessful speculative requests and 2 → 8 unsuccessful auxiliary requests during edits. Metrics include cancellations and cannot separate them from other errors. All explicit full requests succeeded and no deadline exceeded in that pass. The [typing checks](../scripts/typing_bench.py) also confirm that a vowel invalidates the trailing n job and that Space can take over one matching search in both modes.

**Release cases.** The 90 Private Space cases cannot use automatic prefill. Their ordered top ten matched across builds. Including the ten prediction cases, the new build scored 89.7 with 81 / 93 / 94 hits and no reported timeouts on all three runs. The reference matched except on the second loaded run, where auxiliary prediction exceeded its deadline and Top-3 fell to 92. Two competing CPU loops ran in each loaded trial. Short Space p95 in ms was 102.59 → 100.75 unloaded, 177.60 → 255.64 with the update first under load and 304.14 → 189.79 with the reference first. Other build activity overlapped part of the first loaded run. These timings do not establish a consistent change in inference speed.

A separate experiment extended lookahead after kanji. It saved 25 of 3,352 decode calls on 280 ordinary inputs, with identical candidate lists but no reliable speedup. That change was discarded.

### Linux refocus and confirmed learning

Compare against `a9bc393` with Kaeru Large Q5_K_M, CPU, four threads, beam setting 1, isolated synthetic profiles and a temporary Secret Service. The old Linux engine lost the first key on refocus. The new one passed all 23 IBus scenarios and the separate unclassified-client check. These include unchanged attributes, default free-form Japanese conversion without learning and protected fields before the first key.

**Immediate blur.** Repeat the restart protocol below with focus loss immediately after a confirmed selection and 60 ms **after** blur before the next field. Of 160 attempts, 158 selections were common to both builds. The original wrote no learning file. The new build wrote 16,603 encrypted bytes. This size does not measure the number of words retained. With a stalled writer the unit tests check that a confirmed update survives ordinary blur once and a subsequent protection request for the same field revokes it. A separate run with no pause between fields stopped when the reference rejected a click and is excluded.

| Restart replay | Top 1 / 3 / 10 | Space p50 / p95 ms | Key p95 ms | Inference errors |
|---|---|---|---|---|
| Original, 488 | 368 / 411 / 425 | 61.162 / 172.795 | 0.067 | 0 |
| Updated, 488 | 368 / 413 / 425 | 59.847 / 177.445 | 0.066 | 0 |

**Correction work.** On 120 Private repair inputs the bounded retry reduced decode calls from 2,004 to 1,944. Candidate lists matched throughout, with 43 / 64 / 64 hits. Mean latency fell from 79.63 to 78.48 ms, but the paired bootstrap interval for the mean change included zero (−4.36 to +1.22 ms).

**Release protocol.** Each run uses 90 Private Space and 10 prediction cases. Linux used CPUs 2/4/6/8 and two competing CPU loops in loaded trials. All eight Linux runs scored 89.7 with 81 / 93 / 94 hits and zero timeouts. Short Space p95 in ms was 97.35 → 101.01 unloaded and 166.81 → 193.94, 318.14 → 174.94 and 198.03 → 245.41 under load. These results do not establish a consistent speedup. The last Linux field-binding change only affects IBus and was rechecked with the native IBus suite.

| Native host, unloaded | Top 1 / 3 / 10 of 100 | Key p95 ms | Short Space p95 ms |
|---|---|---|---|
| Linux | 81 / 93 / 94 | 0.044 | 101.01 |
| macOS | 82 / 93 / 94 | 0.048 | 57.83 |
| Windows | 81 / 92 / 93 | 0.224 | 113.14 |

Model and lexicon hashes matched. Timings measure protocol responses on different machines. Native integration checks used the Swift bridge and an isolated TSF server pipe. These checks do not measure popup rendering or input in third-party applications.

### Encrypted implementation

Linux CPU, Kaeru Large Q5_K_M, four threads pinned to CPUs 2/4/6/8, beam setting 1, GPU layers 0. Compare the pre-change binary from `93e6d8b` (same engine and controller as `c17f873`) with the implementation at `a9bc393`. Use isolated synthetic profiles and a temporary Secret Service. No user records were used.

**Restart and replay.** Use the paired protocol below with a temporary adaptation of `engine_probe.py` that preserves each synthetic profile across restart. Disable automatic predictions. Of 160 selection attempts, 158 were common to both builds. Add 330 other inputs. Allow 60 ms between selection and focus loss. Each round has 488 Space requests per build. The second includes the queued-write fixes. Neither exercises the later popup timing change.

| Round | Top 1 / 3 / 10 before | Top 1 / 3 / 10 after | Space p50 ms | Space p95 ms | Key p95 ms | Click p95 ms | Inference errors |
|---|---|---|---|---|---|---|---|
| 1 | 367 / 413 / 425 | 368 / 413 / 425 | 52.657 → 54.215 | 137.885 → 135.535 | 0.050 → 0.054 | 0.456 → 0.423 | 0 → 0 |
| 2 | 367 / 413 / 425 | 368 / 412 / 425 | 53.910 → 55.714 | 142.683 → 132.771 | 0.050 → 0.052 | 0.448 → 0.402 | 0 → 0 |

Both rounds kept 61/89 selected words, 67/69 selected phrases and 43/120 typo controls at rank one. Other clean inputs improved from 196 to 197 of 210. The learning file alone fell from 49,436 to 16,603 bytes (66.4%). Both profiles recalled 43/43 previously selected next words with an 80 ms pause. Immediate focus loss revoked pending updates in a separate run and the new profile retained no learning file. The replay with pauses therefore cannot establish recall under rapid focus changes. These development sets cannot establish generalization or exclude a Top-3 or latency regression.

**Release check.** Run `scripts/release_quality.py` with 90 explicit Private conversions, ten ordinary predictions and the separate repeated Space check. The loaded trials add two busy processes pinned to the same CPUs. Before redistributing the combined 210 ms popup budget, unloaded key / short Space p95 (ms) changed from 0.047 / 103.31 to 0.044 / 113.87. Under load, short Space p95 changed from 164.85, 168.31, 165.97 to 178.24, 169.30, 175.84 respectively. Two of three updated runs failed on auxiliary inference with a deadline and a failed decode in each. The reference passed all three. Both builds scored 89.7 with Top 1 / 3 / 10 of 81 / 93 / 94. No limits or scoring checks were relaxed.

**Final popup scheduling.** Sequential generation now shares the paired path's total time limit. The reading receives up to 7/12 of the allowance and continuation receives the actual remainder. Standalone reading retains 90 ms. The split reflects the maximum number of backend calls. See [preedit scheduling](models/japanese-preedit.md). All eight runs passed the existing release checks with 89.7 points, Top 1 / 3 / 10 of 81 / 93 / 94 and no reported inference failures or deadlines.

| Competing workers | First build | Key p95 ms before → after | Short Space p95 ms before → after |
|---|---|---|---|
| 0 | Reference | 0.0526 → 0.0448 | 107.27 → 129.40 |
| 2 | Updated | 0.0718 → 0.0736 | 177.19 → 223.30 |
| 2 | Reference | 0.0752 → 0.0678 | 177.64 → 169.98 |
| 2 | Updated | 0.0720 → 0.0729 | 180.57 → 163.00 |

The schedule affects auxiliary prediction only. Private Space clears the KV context at its boundaries. The slower unloaded Space result and the first loaded trial warrant investigation. Three clean loaded runs do not establish that timeouts are eliminated. These timings are headless protocol measurements, not OS display latency. The separate Linux IBus suite passed its 20 scenarios and the unclassified-field check with a dedicated engine and explicit public attributes. At that revision reused engines remained blocked. See [remaining release work](plans/security-hardening.md#実装結果).

### Prototype

**Design experiment only.** Keep word counts and the smallest useful link, a count for two consecutive, individually confirmed words. The link restored the next-word suggestion after restart. Space did not show a Top-1 gain in the error-free runs. A Top-3 regression and slower median Space remain open. See the [storage contract](models/personal-vault.md#学習の保存単位) and [release gates](plans/security-hardening.md#6-各段階の合格条件と出荷判定).

### Next-word recall

With inline ghost and zero-query prediction enabled, pair consecutive rows from the 90 short inputs below. Both words could be selected on the first page in 43 of 45 pairs. Commit the two words consecutively in one context per pair. Restart, select the first word and compare the immediate suggestion to the second. Evaluate the prototype twice from one saved profile, removing only the links for the control.

| Profile | Word entries | Links | Exact next word |
|---|---:|---:|---:|
| Current | 87 | 43 | 43/43 |
| Prototype, links removed | 87 | 0 | 0/43 |
| Prototype, links retained | 87 | 43 | 43/43 |

This measures recall of synthetic pairs already seen once. It does not measure suggestions for new contexts, competing continuations, unwanted suggestions, or how often an OS can confirm adjacency. Both linked profiles occupied 17,537 bytes in the existing format. A size reduction is workload dependent.

### Paired Space replay

Compared release binaries from `93e6d8b` and an isolated prototype using Linux i5-12600, logical CPUs 2/4/6/8, four threads, beam setting 1, Kaeru Large Q5_K_M, the same v2 lexicon and libllama, GPU layers 0. Used `ibus-stdio --user-config` with disposable Normal profiles, learning on, hints 0, live conversion, prediction, inline, zero-query and compound suggestions off.

1. Use `complete_2` from `scripts/ranking_{holdout,blind,confirmation}.tsv` and the clean rows from `repair_controls.tsv`. Select the first accepted spelling on the first page of both engines by click and verify the commit. Skip unavailable targets in both arms. Start a new context for each item, so there are no adjacent independent commits.
2. Restart with each learned profile. Replay the same selected items and 330 additional cases (210 clean, 120 typo) from the remaining controls, `repair_blind.tsv`, `generation_holdout.tsv` and `promotion_holdout.tsv`. Alternate engine order per input and round. Time Space to reply, score the first ten with `release_quality.grade`, cancel and leave the field. Check each inference using `engine_probe.inference_errors`.
3. Count exact reading and spelling pairs in the saved data. With 89 short and 70 phrase commits, entries fell from 274 to 199, stored whole phrase targets from 70 to 0 and within-commit links from 70 to 0. Serialized size fell from 49,580 to 24,859 bytes (49.9%). These sizes use the old JSON format for comparison. The final encrypted format, on-disk overhead and migration are unmeasured.

| Round | Cases | Top 1 / 3 / 10 current | Top 1 / 3 / 10 prototype | Space p50 ms | Space p95 ms | Key p95 ms | Click p95 ms | Inference errors |
|---|---:|---|---|---|---|---|---|---|
| 1 | 489 | 367 / 413 / 426 | 367 / 413 / 426 | 52.38 → 53.29 | 134.72 → 142.75 | 0.050 → 0.050 | 0.421 → 0.407 | 0 → 0 |
| 2 | 489 | 367 / 413 / 426 | 367 / 412 / 426 | 53.78 → 54.93 | 160.15 → 157.18 | 0.053 → 0.050 | 0.399 → 0.406 | 0 → 0 |
| 3, memory pressure | 488 | 366 / 410 / 422 | 368 / 411 / 424 | 73.25 → 75.41 | 488.22 → 530.97 | 0.058 → 0.058 | 0.491 → 0.535 | 11 → 11 |
| 4, repeat | 489 | 367 / 413 / 426 | 367 / 413 / 426 | 56.42 → 56.55 | 147.75 → 141.36 | 0.053 → 0.053 | 0.430 → 0.404 | 0 → 0 |

Rounds 1, 2 and 4 had identical first candidates across builds on every case, with 61/89 short, 67/70 repeated phrase, 196/210 other clean and 43/120 typo Top-1 hits. The ordered top ten changed on 157 inputs per error-free round. Median Space increased by 0.14–1.15 ms in these runs. In round 2, `汽車がホームに入る` moved from third to fourth. The prototype learned both `汽車` and `記者` for the same reading and retained no phrase. The cause of the rank variation is unverified. Round 3 coincided with host memory pressure and full swap. One additional training target was unavailable. Nine deadline flags per arm contributed to the failed checks. Keep this round separate and do not infer a quality gain from its two additional Top-1 hits.

**Scope of the prototype.** Test a word filter before persisting a commit, reuse the existing bigram reader and rebuild the derived index after an accepted update. Accept short dictionary matches and bounded stem or affix combinations for isolated selections. For longer spans, match both reading and spelling across dictionary edges and extract only selected content words from fully aligned spans. Allow a link only between two standalone word commits. The prototype uses the old surface-based link and lacks the proposed host position check. No per-case overrides. Earlier filters on these same fixtures gave 367/412/426 with strict segmentation and 367/411/425 with broader extraction. The selected filter is exploratory. These are development data, including the files named blind.

Before shipping, repeat with unseen inputs and the actual encrypted store, versioned index updates, position checks, large profiles, live input, negative next-word cases and controlled load. Check rank losses per input and repeated latency increases. Do not restore sentence storage to fix an isolated rank change.
