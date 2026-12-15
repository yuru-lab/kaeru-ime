# Kaeru IME Benchmarks (`kaeru-large` / `kaeru-medium` / `kaeru-small`)

Kaeru uses the Qwen3 architecture with a 14,336-token Japanese and English ByteLevel BPE vocabulary, no initial BOS token, and control tokens in `U+EE00`–`U+EE0F`. The vocabulary includes all 6,355 JIS Level 1 and 2 kanji as individual tokens. The [GGUF releases](https://huggingface.co/Yurup/kaeru-models) include `Q4_K_M`, `Q5_K_M`, and `Q8_0`.

We evaluated each model independently, without an external reranker. Section 1 covers BF16 models on GPU. Sections 2 and 3 cover GGUF models on an Intel Core i5-12600 (6 cores, 12 threads), except where we cite publisher results.

---

## 1. Kaeru-Bench v1.0 (1,073-Case 5-Axis Open Diagnostic, Pure BF16)

The [leaderboard](../benchmarks/kaeru_bench/LEADERBOARD.md) uses the 1,073 development cases without lexicon assistance. The repository also includes 595 blind cases. Both composite scores use beam width 10 for Axis A. For the other axes, G means greedy decoding and B1 means the top result from a width-4 beam.

> **Comparison caveat** — The saved zenz and sweet-zenz results lack Beam-1 scores for D and E. The [scoring code](../benchmarks/kaeru_bench/cli.py) substitutes greedy scores for E in both beam composites and for D in Bilingual-All. The greedy composites are unaffected.

- **JP-Core** = `0.25·A(R@10) + 0.15·B1 + 0.15·B2 + 0.25·C + 0.20·E(With-R)` (fair Japanese-only comparison)
- **Bilingual-All** = `0.85·JP-Core + 0.15·D(Overall)` (unified JP + EN capability)

| Model (Pure BF16) | **JP-Core** (G / B1) | **Bilingual-All** (G / B1) | **A: 同音網羅**<br>R@10 / FullSet | **B1: 熟語**<br>G / Top3 | **B2: 述語**<br>G / Top3 | **C: 10分野**<br>G (CER↓) | **C10: 長文**<br>G (CER↓) | **D: 日英**<br>EnSp / Guard | **E: 左右文脈 BOR**<br>With-R (Gain / Top3) |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **`kaeru-large`** *(97.7M)* | **87.0 / 86.3** | **84.2 / 83.6** | 87.3 / 66.6% | **91.3** / 98.0% | **94.3** / 98.4% | **84.4%** (1.99%) | **76.2% (0.75%)** | **87.5** / 80.0% | **80.9%** (+36.0pt / **97.8%**) |
| **`kaeru-medium`** *(55.9M)* | **82.1 / 82.5** | **80.5 / 80.4** | 86.2 / 62.0% | 87.4 / 97.2% | 91.1 / **99.2%** | 76.8% (3.24%) | 66.7% (1.13%) | **87.5 / 86.7%** | 73.0% (+30.3pt / **97.8%**) |
| **`kaeru-small`** *(33.6M)* | **78.2 / 78.1** | **76.8 / 76.2** | 85.3 / 61.1% | 84.2 / 94.9% | 85.4 / 95.1% | 69.2% (4.26%) | 61.9% (1.04%) | **100.0** / 73.3% | 70.8% (+25.8pt / 94.4%) |
| *`zenz-v3.2-small`* *(~90M)* | 82.5 / 82.7 | 72.5 / 72.6 | 76.6 / 48.5% | 90.9 / 98.0% | 91.1 / 98.4% | 84.0% (**1.74%**) | **76.2%** (0.85%) | 0.0 / 0.0% | 75.3% (+33.7pt / 96.6%) |
| *`sweet-zenz-v1.2-small`* *(~90M)* | 81.0 / 80.8 | 72.4 / 72.3 | **89.9 / 72.6%** | **91.3 / 99.6%** | 93.5 / **99.2%** | 82.7% (1.92%) | 71.4% (0.94%) | 0.0 / 0.0% | 50.6% (+7.9pt / 66.3%) |
| *`sweet-zenz-v1.2-xsmall`* *(~23M)* | 74.2 / 74.6 | 65.1 / 65.3 | 86.4 / 62.6% | 78.7 / 94.5% | 83.7 / 95.1% | 66.2% (4.68%) | 66.7% (1.60%) | 0.0 / 0.0% | 58.4% (+21.4pt / 87.6%) |
| *`zenz-v3.2-xsmall`* *(~23M)* | 65.8 / 65.9 | 58.3 / 58.4 | 42.0 / 14.2% | 80.3 / 95.7% | 82.1 / 95.1% | 67.9% (4.58%) | **76.2%** (1.13%) | 0.0 / 0.0% | 69.7% (+39.3pt / 94.4%) |

### Axis C: 10-Domain Breakdown (`Greedy / Beam-1`)

| Model | IT・AI | ビジネス・金融 | 法律・政治 | 医療・生物 | 理工・数学 | 歴史・文化 | 日常・料理 | 口語・ネット | 現代固有名詞 | 現代長文(30–60字) | **Overall (G / B1 / T3)** |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **`kaeru-large`** | **83/75** | **91/91** | 93/93 | 89/89 | 73/73 | **89/89** | **69/65** | 88/88 | 95/95 | **76/76** | **`84.4 / 83.1 / 92.4%`** |
| **`kaeru-medium`** | **83/79** | 86/86 | 89/93 | 84/84 | 69/73 | 71/71 | 42/42 | 88/88 | 95/95 | 67/67 | **`76.8 / 77.2 / 88.6%`** |
| **`kaeru-small`** | 62/67 | 73/73 | 86/86 | 74/79 | 54/54 | 64/64 | 50/50 | 79/79 | **95/100** | 62/52 | **`69.2 / 69.6 / 84.4%`** |
| *`zenz-v3.2-small`* | 79/79 | **91/91** | **96/96** | 74/79 | **81/81** | 86/86 | 65/69 | **92/92** | **100/95** | **76/76** | `84.0 / 84.4 / 95.8%` |
| *`sweet-zenz-v1.2-small`* | 75/71 | 86/86 | 93/89 | **95/95** | **81/81** | 86/89 | 62/58 | 88/88 | 95/95 | 71/71 | `82.7 / 81.9 / 92.8%` |

---

## 2. GGUF evaluation

### Project measurements (4 CPU threads, `--budget-ms 5000`)

We evaluated Kaeru on **1,200 cases** across seven suites. [AJIMEE-Bench](https://github.com/azooKey/AJIMEE-Bench) provides 200 public cases. The other 1,000 cases belong to six internal suites and are unavailable in a public checkout. The reference rows show our measurements on selected suites. Parameter counts here include all tensors stored in each GGUF file, including separate output weights where present.

AJIMEE Top-1 counts exact matches against any accepted answer. MinCER averages the [minimum character error rate](https://github.com/azooKey/AJIMEE-Bench/blob/main/utils.py) per case. Long covers 85 readings over 25 characters. Latency percentiles cover all 200 AJIMEE cases. `beam_a35` uses `cursor-beam` with self-rescoring (`α = 0.35`).

| Model / Quant | Mode | Params / Size | AJIMEE Top-1 (Top-3) | CER / MinCER ↓ | Long (`>25`) | Sweet9 (Exact / Relax) | EnJP / EnSp | **Unseen Holdout** (JP / EN) | **Blind Holdout** (JP [JIS2] / EN) | p50 / p95 (4T) |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | :---: | :---: | :---: | ---: |
| **`kaeru-large` Q8_0** | `beam_a35` | 97.7M / 99.6 MiB | **89.5%** (**94.5%**) | **0.90 / 1.03%** | 82.3% | 93.7 / **96.7%** | **100 / 95%** | 85.0 / **70.6%** | 84.0% [**100.0**] / 70.0% | 99.0 / 325.5ms |
| **`kaeru-large` Q5_K_M** ★Default | `beam_a35` | 97.7M / **67.3 MiB** | **89.0%** (93.5%) | **0.97 / 1.03%** | 82.3% | **94.0 / 96.7%** | **100** / 90% | **88.0** / 69.4% | **85.0%** [**100.0**] / 69.0% | 96.4 / 310.6ms |
| **`kaeru-large` Q4_K_M** ★Fast | `beam_a35` | 97.7M / **58.2 MiB** | **90.0%** (**94.5%**) | 1.11 / 1.49% | **84.7%** | **94.0 / 96.7%** | **100** / 85% | **88.0** / 68.8% | **85.0%** [**100.0**] / **71.0%** | **78.7** / 266.8ms |
| **`kaeru-large` Q8_0** | `raw-greedy` | 97.7M / 99.6 MiB | 87.5% (87.5%) | 1.28 / 1.20% | 80.0% | 93.3 / 96.0% | 95 / 80% | **88.0** / 64.4% | **85.0%** [96.7] / 69.0% | 60.5 / 186.7ms |
| **`kaeru-large` Q5_K_M** | `raw-greedy` | 97.7M / 67.3 MiB | 85.5% (85.5%) | 1.44 / 1.47% | 77.7% | 93.0 / 96.0% | 95 / 75% | 87.0 / 64.4% | **86.0%** [**100.0**] / 69.0% | 50.9 / 150.6ms |
| **`kaeru-medium` Q5_K_M** ★Balanced | `beam_a35` | 55.9M / **39.3 MiB** | **81.5%** (**91.0%**) | **1.92 / 2.08%** | 70.6% | 91.0 / 94.7% | 95 / **95%** | **87.0 / 70.6%** | 81.0% [96.7] / 70.0% | 87.1 / 287.1ms |
| **`kaeru-medium` Q4_K_M** ★Fast Mid | `beam_a35` | 55.9M / **34.7 MiB** | 79.0% (90.5%) | 2.39 / 2.71% | 69.4% | 90.7 / 93.3% | 95 / **95%** | 85.0 / **70.6%** | 80.0% [96.7] / 68.0% | **54.1** / 191.9ms |
| **`kaeru-medium` Q5_K_M** | `raw-greedy` | 55.9M / 39.3 MiB | 80.5% (81.0%) | 2.48 / 2.57% | **71.8%** | **92.3 / 95.3%** | 95 / 85% | 84.0 / 66.2% | **85.0%** [96.7] / 68.0% | 41.9 / 122.4ms |
| **`kaeru-medium` Q4_K_M** | `raw-greedy` | 55.9M / 34.7 MiB | 78.0% (78.5%) | 2.51 / 2.83% | 68.2% | 91.3 / 94.3% | 95 / 80% | 85.0 / 66.2% | 84.0% [93.3] / 65.0% | **27.3** / 83.5ms |
| **`kaeru-small` Q4_K_M** ★Ultra-Light | `beam_a35` | 33.6M / **21.2 MiB** | **74.5%** (85.0%) | **2.51 / 3.32%** | **69.4%** | 90.7 / 92.7% | 95 / 90% | 85.0 / **70.6%** | 76.0% [90.0] / 74.0% | **36.0** / 127.3ms |
| **`kaeru-small` Q5_K_M** | `beam_a35` | 33.6M / **23.9 MiB** | 73.0% (84.5%) | 2.84 / 3.78% | **69.4%** | 90.3 / 93.0% | 95 / 85% | **87.0** / 68.8% | 74.0% [90.0] / **78.0%** | 39.7 / 149.8ms |
| **`kaeru-small` Q5_K_M** | `raw-greedy` | 33.6M / 23.9 MiB | 73.5% (75.5%) | 3.38 / 3.95% | 67.1% | 91.0 / 94.3% | 95 / 70% | 83.0 / 61.9% | **79.0%** [93.3] / 72.0% | 17.9 / 53.3ms |
| **`kaeru-small` Q4_K_M** ★Fastest | `raw-greedy` | 33.6M / **21.2 MiB** | 71.0% (73.5%) | 3.66 / 4.27% | 65.9% | **91.7 / 95.0%** | 95 / 70% | 84.0 / 63.8% | **79.0%** [93.3] / 69.0% | **15.2** / 45.4ms |
| *`sweet-zenz-v1.2-small` Q8_0* *(Ref)* | `cursor-beam` | 90.5M / 94.4 MiB | 88.5% (—) | — / 1.62% | — | 88.7 / 94.0% | *(JP only)* | 89.0 / — | — | 57.5 / 198.7ms |
| *`zenz-v3.2-small` Q5_K_M* *(Ref)* | `cursor-beam` | 95.1M / 70.4 MiB | 85.5% (—) | — / 1.79% | — | 88.7 / 93.7% | *(JP only)* | 86.0 / — | — | 65.1 / 217.0ms |
| *`sweet-zenz-v1.2-xsmall` Q8_0* *(Ref)* | `cursor-beam` | 22.5M / 24.6 MiB | 73.5% (—) | — / 3.92% | — | 84.0 / 90.3% | *(JP only)* | 85.0 / — | — | 18.3 / 70.0ms |
| *`zenz-v3.2-xsmall` Q5_K_M* *(Ref)* | `cursor-beam` | 25.6M / 20.0 MiB | 72.0% (—) | — / 5.29% | — | 84.0 / 91.0% | *(JP only)* | 82.0 / — | — | 20.6 / 78.1ms |

### Publisher results for GGUF greedy decoding

The sweet-zenz model cards report these results on AJIMEE-Bench (200 cases). Runtime settings may differ from our `raw-greedy` runs. We could not verify equivalent publisher results for zenz-v3.2.

| Model and source | Quantization | Size | AJIMEE Top-1 | MinCER ↓ |
| :--- | :--- | ---: | ---: | ---: |
| [sweet-zenz-v1.2-small](https://huggingface.co/haruuuuu-1256/sweet-zenz-v1.2-small-gguf) | Q8_0 | 94.4 MiB | 88.5% | 1.60% |
| [sweet-zenz-v1.2-small](https://huggingface.co/haruuuuu-1256/sweet-zenz-v1.2-small-gguf) | Q5_K_M | 66.1 MiB | 86.0% | 1.89% |
| [sweet-zenz-v1.2-xsmall](https://huggingface.co/haruuuuu-1256/sweet-zenz-v1.2-xsmall-gguf) | Q8_0 | 24.6 MiB | 72.0% | 4.05% |
| [sweet-zenz-v1.2-xsmall](https://huggingface.co/haruuuuu-1256/sweet-zenz-v1.2-xsmall-gguf) | Q5_K_M | 17.6 MiB | 71.5% | 4.30% |

---

## 3. CPU Thread-Scaling (`1T / 2T / 4T / 6T`) & Memory Footprint (`i5-12600`)

This separate run used the **first 40 AJIMEE cases for Large** and **all 200 for Medium and Small**. Compare thread counts within each row. For comparisons across models, use the 200-case timings in Section 2.

| Model / Quant | Size | `raw-greedy` p50 (1T / 2T / 4T / 6T) | `cursor-beam` (`a35`) p50 (1T / 2T / 4T / 6T) | RSS (Anon / Total, 4T) |
| :--- | ---: | :---: | :---: | ---: |
| **`kaeru-large` Q5_K_M** | 67.3 MiB | 152.7 / 87.3 / **54.3** / 54.3ms | 310.7 / 177.1 / 120.7 / 103.5ms | 48–66 / 144–187 MiB |
| **`kaeru-large` Q4_K_M** | 58.2 MiB | 121.1 / 72.4 / **48.6** / 48.2ms | 235.1 / 144.3 / **93.7** / 86.7ms | 89–107 / 175–218 MiB |
| **`kaeru-medium` Q5_K_M** | 39.3 MiB | 93.5 / 56.2 / **40.7** / 34.9ms | 174.6 / 118.5 / 83.7 / 75.7ms | 47–66 / 129–170 MiB |
| **`kaeru-medium` Q4_K_M** | 34.7 MiB | 79.3 / 46.1 / **34.1** / 29.4ms | 146.8 / 89.5 / **60.6** / 58.3ms | 68–86 / 145–186 MiB |
| **`kaeru-small` Q5_K_M** | 23.9 MiB | 44.4 / 30.3 / **24.4** / 20.1ms | 98.6 / 73.4 / 42.3 / 37.0ms | **46–70 / 112–159 MiB** |
| **`kaeru-small` Q4_K_M** | **21.2 MiB** | 35.6 / 22.7 / **15.0** / **13.7ms** | 81.7 / 50.5 / **35.0** / **31.9ms** | 58–82 / 121–168 MiB |

---

## 4. Key Takeaways

- **Large** leads the seven models on the Kaeru-Bench development split (greedy JP-Core 87.0, Bilingual-All 84.2). With beam search, Q5_K_M scored 89.0% Top-1 and 1.03% MinCER on AJIMEE and solved all 30 JIS Level 2 cases in the blind holdout. Q4_K_M scored 90.0% Top-1 and 1.49% MinCER.
- **Medium** scored 82.1 on greedy JP-Core. Its Q4_K_M model took 27.3 ms (greedy) and 54.1 ms (beam) at the median on AJIMEE.
- **Small** solved all 8 English spelling cases on Kaeru-Bench Axis D with greedy decoding. Its 21.2 MiB Q4_K_M model took 15.2 ms (greedy) and 36.0 ms (beam) at the median on AJIMEE.

---

## 5. Reproducing Benchmarks

### Kaeru-Bench

These commands inspect the bundled datasets and rebuild the leaderboard from saved scores. See the [evaluation guide](../benchmarks/kaeru_bench/README.md) to run inference on a checkpoint.

```bash
./scripts/kaeru-bench info
./scripts/kaeru-bench compare --domains
```

### AJIMEE on Linux (200 cases)

Save the [AJIMEE evaluation file](https://github.com/azooKey/AJIMEE-Bench/blob/main/JWTD_v2/v1/evaluation_items.json) (CC BY-SA 3.0) as `benchmarks/ajimee_bench_v1.json`. Place [Large Q5_K_M](https://huggingface.co/Yurup/kaeru-models/blob/main/kaeru-large-Q5_K_M.gguf) in `models/`. The example uses the Kaeru IME installation's `libllama.so` and lexicon.

Run from the repository root. The runner skips missing suites, so check that the output reports `ajimee.n = 200`.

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
