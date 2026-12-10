# Kaeru IME v1 Benchmarks (1,000-Case Unified Evaluation)

All CPU GGUF measurements below were run on **local CPU (4 threads)** with `kaeru-engine-bench` across **6 frozen suites (1,000 cases total)**. Unquantized **BF16 (`safetensors`)** baselines were evaluated in PyTorch (`training/eval_multi_bench.py`, unconstrained greedy decoding) on the exact same frozen suites.

| Suite | Cases | What it Measures |
| :--- | ---: | :--- |
| `ajimee_bench_v1.json` | 200 | Standard Japanese conversion (no-context & with-context; short / mid / long `>25` chars) |
| `cases_v2_extended.json` | 140 | Colloquial, tech/business, proper modern nouns, typo recovery (Rank #2+), negative guard, hallucination probe |
| `cases_v7_bilingual.json` | 50 | Mixed EN-in-JP (`en_in_jp`), English spell correction (`en_spell`), contextual English prefix prediction (`en_predict`) |
| `candidate_ranking_cases.json` | 20 | Homophone contextual ranking (`箸`/`橋`/`端`, `飴`/`雨`, etc.) |
| `cases_v8_sweet_plus.json` | 330 | 9 practical categories (`short_reading_prior`, `daily_homophones`, `local_llm_ai`, `tech_docs_dev`, `net_slang_chat`, `vr_gaming_subculture`, `alphanumeric_units`, `proper_nouns_modern`, `user_log_realistic`) + 30 `+α` stress cases |
| `cases_v9_unseen_holdout.json` | 260 | **Strictly unseen generalization holdout** (100 unseen Japanese + 160 unseen English incl. 25 clean-English guard cases; 0% overlap with training & other suites) |

---

## 1. Unquantized BF16 Baselines (Pre-Quantization, Pure Greedy)

Pure PyTorch `BF16` (`safetensors`) scores before GGUF quantization, without any IME decoder/beam/lexicon assistance.

| Model (Unquantized BF16) | Tier | Arch / Params | Training Method | AJIMEE Top-1 | MinCER ↓ | `sweet_plus` 9cat (Relax/Exact) | Neural-Only `EnJP / EnSp / EnPr` | TypoTag | Rank20 | HallV ↓ |
| :--- | :--- | :--- | :--- |---:|---:|---:| :---: |---:|---:|---:|
| **`kaeru-tonosama` v1** | トノサマガエル ★★★ | Qwen3 12L×768 (`88.9M`, `V=8k`) | 2B PT → SFT → Diff-DPO → EN+JP SFT + WiSE-FT (`α=0.25`) | **88.0%** | **1.36%** | **94.0 / 90.3%** | **95 / 80 / 70%** | 50.0% | 75.0% | **0** |
| **`kaeru-amagaeru` v1** | アマガエル ★★☆ | Qwen3 6L×768 (`47.6M`, `V=8k`) | Online Dense Logit KD (`tonosama` teacher) + WiSE-FT (`α=0.55`) | **83.0%** | **2.32%** | 92.3 / 87.7% | 90 / 75 / 40% | **65.0%** | 80.0% | 1 |
| **`kaeru-otama` v1** | オタマジャクシ ★☆☆ | Qwen3 8L×512 (`29.4M`, `V=8k`) | 2B PT → 2-Stage Online KD + WiSE-FT (`α=0.70`) | **79.5%** | **3.45%** | 90.0 / 85.3% | 85 / 45 / 10% | 60.0% | **85.0%** | **0** |
| *`sweet-zenz-v1.2-small`* *(Official)* | *(Reference)* | GPT-2 (`~90M`, `V=32k`) | Upstream official README (BF16 greedy) | **89.0%** | 1.59% | — | *(JP only)* | — | — | — |
| *`sweet-zenz-v1.2-xsmall`* *(Official)* | *(Reference)* | GPT-2 (`~22.5M`, `V=32k`) | Upstream official README (BF16 greedy) | 72.5% | 4.05% | — | *(JP only)* | — | — | — |

---

## 2. Production `cursor-beam` Comparison (CPU 4-Thread, All 1,000 Cases)

Real IME evaluation using `kaeru-engine-bench` (`cursor-beam` v2, `beam=4` reading-constrained beam decoding + Hybrid Neural `<BOTAG>en` × `EnglishAssist`).

| Model / Quant | Quant Method | Params | File Size | AJIMEE Top-1 | MinCER ↓ | `sweet_plus` 9cat (Relax/Exact) | p50 / p95 | Guard / HallV | En-in-JP | **Unseen JP (100)** | **Unseen EN (160)** | **Unseen 260 Total** |
| :--- | :--- |---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **`kaeru-tonosama` Q8_0** | `Q8_0` (std) | 88.9M | 90.3 MiB | **88.5%** | **1.29%** | **94.7 / 90.3%** | **56.3** / 196.2ms | 80% / **0** | 95.0% | 89.0% | 74.4% | 80.0% |
| **`kaeru-tonosama` Q5_K_M** ★Default | `Q5_K_M` (std) | 88.9M | **60.8 MiB** | **88.0%** | **1.45%** | **94.3 / 90.0%** | 57.1 / 187.5ms | 80% / **0** | 95.0% | **90.0%** | 74.4% | **80.4%** |
| **`kaeru-tonosama` Q4_K_M** | `Q4_K_M` (`imatrix`) | 88.9M | 52.4 MiB | 86.5% | 1.65% | **94.3 / 90.7%** | **44.6** / **148.3ms** | 80% / **0** | 95.0% | 89.0% | 75.0% | **80.4%** |
| **`kaeru-amagaeru` Q5_K_M** | `Q5_K_M` (std) | 47.6M | 32.7 MiB | **84.0%** | 2.04% | 92.0 / 87.0% | 31.0 / 106.7ms | **90%** / 1 | 90.0% | 87.0% | **75.6%** | **80.0%** |
| **`kaeru-amagaeru` Q4_K_M** ★Fast Mid | `Q4_K_M` (`imatrix`) | 47.6M | **28.3 MiB** | **83.5%** | **2.02%** | **92.3 / 87.0%** | **26.0** / **88.7ms** | **90%** / 1 | 95.0% | 87.0% | **75.6%** | **80.0%** |
| **`kaeru-otama` Q5_K_M** ★Ultra-Light | `Q5_K_M` (`imatrix`) | 29.4M | **20.5 MiB** | **80.0%** | **2.83%** | 89.7 / 85.0% | 26.2 / 95.7ms | **90% / 0** | 90.0% | 84.0% | 74.4% | 78.1% |
| **`kaeru-otama` Q4_K_M** ★Smallest | `Q4_K_M` (std) | 29.4M | **17.9 MiB** | **79.0%** | 3.67% | **90.7 / 85.0%** | **20.6** / **73.4ms** | **90% / 0** | 90.0% | **85.0%** | 75.0% | **78.8%** |
| *`sweet-zenz-v1.2-small` Q8_0* ★Rec | `Q8_0` | ~90M | 94.4 MiB | 88.5% | 1.62% | 94.0 / 88.7% | 57.5 / 198.7ms | 80% / 1 | 95.0% | 89.0% | 74.4% | 80.0% |
| *`sweet-zenz-v1.2-small` Q5_K_M* | `Q5_K_M` | ~90M | 66.1 MiB | 87.0% | 1.94% | 94.0 / 89.0% | 57.6 / 211.5ms | 80% / 1 | 95.0% | 88.0% | 74.4% | 79.6% |
| *`zenz-v3.2-small` Q5_K_M* | `Q5_K_M` | ~90M | 70.4 MiB | 85.5% | 1.79% | 93.7 / 88.7% | 65.1 / 217.0ms | 80% / 0 | 100.0% | 86.0% | 74.4% | 78.8% |
| *`sweet-zenz-v1.2-xsmall` Q8_0* ★Rec | `Q8_0` | ~22.5M | 24.6 MiB | 73.5% | 3.92% | 90.3 / 84.0% | 18.3 / 70.0ms | 80% / 1 | 80.0% | 85.0% | 74.4% | 78.5% |
| *`sweet-zenz-v1.2-xsmall` Q5_K_M* | `Q5_K_M` | ~22.5M | 17.6 MiB | 73.0% | 4.44% | 90.7 / 83.7% | 20.0 / 77.1ms | 80% / 1 | 80.0% | 85.0% | 74.4% | 78.5% |
| *`zenz-v3.2-xsmall` Q5_K_M* | `Q5_K_M` | ~22.5M | 20.0 MiB | 72.0% | 5.29% | 91.0 / 84.0% | 20.6 / 78.1ms | 80% / 0 | 90.0% | 82.0% | 74.4% | 77.3% |

---

## 3. Decoding Method Comparison: Pure `raw-greedy` vs `cursor-beam` (Speed & Accuracy + Official Values)

Model cards commonly report unconstrained **`raw-greedy`** (pure model capacity without an IME decoder), whereas production AI IMEs (including Zenzai/azooKey and Kaeru IME) use **reading-constrained search / beam decoding** to guarantee reading consistency and generate multi-candidate menus (`Space`). Both are reported side by side below (CPU 4 threads).
Both our dataset (`benchmarks/ajimee_bench_v1.json`) and our `MinCER` macro-average formula match upstream `azooKey/AJIMEE-Bench` (`JWTD_v2/v1/evaluation_items.json` and `utils.py`) identically.

| Model / Quant | Size | `raw-greedy`<br>AJIMEE / MinCER | `raw-greedy`<br>p50 / p95 | `cursor-beam` (`beam=4`)<br>AJIMEE / MinCER | `cursor-beam`<br>p50 / p95 *(vs Greedy)* | Official Published (Greedy)<br>AJIMEE / MinCER |
| :--- |---:| :---: |---:| :---: |---:| :---: |
| **`kaeru-tonosama` BF16** *(pre-quant)* | ~170 MiB | **88.0% / 1.36%** | *(GPU)* | — | — | — |
| **`kaeru-tonosama` Q8_0** | 90.3 MiB | 86.5% / 2.06% | 46.9 / 145.2ms | **88.5% / 1.29%** | 56.3 / 196.2ms *(1.20×)* | — |
| **`kaeru-tonosama` Q5_K_M** ★Default | **60.8 MiB** | **87.5% / 1.76%** | 41.1 / 118.0ms | **88.0% / 1.45%** | 57.1 / 187.5ms *(1.39×)* | — |
| **`kaeru-tonosama` Q4_K_M** (`imatrix`) | 52.4 MiB | 85.5% / 2.37% | 34.6 / 105.5ms | 86.5% / 1.65% | **44.6** / 148.3ms *(1.29×)* | — |
| **`kaeru-amagaeru` BF16** *(pre-quant)* | ~91 MiB | **83.0% / 2.32%** | *(GPU)* | — | — | — |
| **`kaeru-amagaeru` Q5_K_M** | 32.7 MiB | 82.5% / 2.50% | 19.9 / 56.1ms | 84.0% / 2.04% | 31.0 / 106.7ms *(1.56×)* | — |
| **`kaeru-amagaeru` Q4_K_M** (`imatrix`) ★ | **28.3 MiB** | **82.5% / 2.37%** | **16.8** / 50.2ms | **83.5% / 2.02%** | **26.0** / 88.7ms *(1.55×)* | — |
| **`kaeru-otama` BF16** *(pre-quant)* | ~56 MiB | **79.5% / 3.45%** | *(GPU)* | — | — | — |
| **`kaeru-otama` Q5_K_M** (`imatrix`) ★ | **20.5 MiB** | **79.0% / 3.06%** | 15.5 / 44.7ms | **80.0% / 2.83%** | 26.2 / 95.7ms *(1.69×)* | — |
| **`kaeru-otama` Q4_K_M** ★Smallest | **17.9 MiB** | **77.0% / 3.15%** | **12.7** / 37.9ms | 79.0% / 3.67% | **20.6** / 73.4ms *(1.62×)* | — |
| *`sweet-zenz-v1.2-small` BF16* *(Official)* | ~180 MiB | — | — | — | — | **89.0% / 1.59%** |
| *`sweet-zenz-v1.2-small` Q8_0* ★Rec | 94.4 MiB | 88.5% / 2.33% *(note)* | 51.4 / 169.7ms | 88.5% / 1.62% | 57.5 / 198.7ms *(1.12×)* | **88.5% / 1.60%** |
| *`sweet-zenz-v1.2-small` Q5_K_M* | 66.1 MiB | 86.5% / 2.24% *(note)* | 45.2 / 132.1ms | 87.0% / 1.94% | 57.6 / 211.5ms *(1.27×)* | 86.0% / 1.89% |
| *`zenz-v3.2-small` Q5_K_M* | 70.4 MiB | 85.5% / 2.57% *(note)* | 45.4 / 135.3ms | 85.5% / 1.79% | 65.1 / 217.0ms *(1.43×)* | *(N/A on HF)* |
| *`sweet-zenz-v1.2-xsmall` BF16* *(Official)* | ~45 MiB | — | — | — | — | **72.5% / 4.05%** |
| *`sweet-zenz-v1.2-xsmall` Q8_0* ★Rec | 24.6 MiB | 72.5% / 5.39% *(note)* | 12.7 / 37.6ms | 73.5% / 3.92% | 18.3 / 70.0ms *(1.44×)* | **72.0% / 4.05%** |
| *`sweet-zenz-v1.2-xsmall` Q5_K_M* | 17.6 MiB | 70.5% / 4.37% | 12.2 / 35.0ms | 73.0% / 4.44% | 20.0 / 77.1ms *(1.64×)* | 71.5% / 4.30% |
| *`zenz-v3.2-xsmall` Q5_K_M* | 20.0 MiB | 69.0% / 8.37% *(note)* | 12.5 / 35.5ms | 72.0% / 5.29% | 20.6 / 78.1ms *(1.65×)* | *(N/A on HF)* |

> **Why `cursor-beam` (`beam=4`) is only ~1.2×–1.7× slower than `raw-greedy` (not 4×)**: Kaeru batches all active beam tokens into a single `llama_decode` call (`decode_step_multi`, amortizing CPU memory-bandwidth weight loads) and prunes low-probability beams (`beam_prune_margin=3.0`), trading +8–16 ms for **+0.5–2.0 pt EM**, **-0.3–0.8 pt MinCER**, multi-candidate generation, and strict reading consistency (0 hallucinated readings).
> **Note on `Q8_0` vs `Q5_K_M` in `raw-greedy`**: On `kaeru-tonosama`, `Q8_0` and `Q5_K_M` agree on 198/200 AJIMEE cases in `raw-greedy`; `Q5_K_M` happens to flip 2 borderline cases (`ペテルブルグ軍/郡`, `フリー/freee`) by tiny rounding variance, whereas `cursor-beam` restores the expected monotonic order (`Q8_0` 88.5% / 1.29% > `Q5_K_M` 88.0% / 1.45% > `Q4_K_M` 86.5% / 1.65%).
> **Note on `raw-greedy` MinCER for GPT-2 `zenz` / `sweet-zenz` models**: On the single ultra-long AJIMEE case `idx=1405` (67-char left context + 90-char reading, for which upstream `AJIMEE-Bench` provides `splitted_input_for_limited_input_length`), unconstrained unchunked `raw-greedy` exceeds GPT-2's positional context limit and loops until `max_steps`, inflating MinCER by ~0.7–1.3 pt on that item alone. Under `cursor-beam` (which chunks long readings cleanly), `sweet-zenz-v1.2-small` (`1.62%` / `1.94%`) and `sweet-zenz-v1.2-xsmall` (`3.92%` / `4.44%`) closely match upstream official MinCER (`1.60%` / `1.89%` / `4.05%` / `4.30%`), while all Kaeru Qwen3 (RoPE) models handle long inputs without looping even in unconstrained `raw-greedy`.

---

## 4. Key Takeaways

- **Flagship (`kaeru-tonosama` / トノサマガエル)**: At **60.8 MiB (`Q5_K_M`)**, beats 94.4 MiB `sweet-zenz-v1.2-small Q8_0` on **Unseen JP (`90.0%` vs `89.0%`)**, **Unseen 260 Total (`80.4%` vs `80.0%`)**, **AJIMEE MinCER (`1.45%` vs `1.62%`)**, **`sweet_plus` Exact (`90.0%` vs `88.7%`)**, and **Hallucination Violations (`0` vs `1`)** — and beats `sweet-zenz-v1.2-small Q5_K_M` even in pure `raw-greedy` (`87.5% / 1.76%` vs `86.0% / 1.89%` official).
- **Balanced (`kaeru-amagaeru` / アマガエル)**: At **28.3 MiB (`Q4_K_M`)** and **26.0 ms p50** (2.2× faster, `16.8 ms` `raw-greedy`), ties 94.4 MiB `sweet-zenz-v1.2-small Q8_0` on the **260-case unseen holdout (`80.0%`)** and outperforms 70.4 MiB `zenz-v3.2-small` on Unseen JP (`87.0%` vs `86.0%`).
- **Ultra-Light (`kaeru-otama` / オタマジャクシ)**: At **17.9–20.5 MiB** (smaller than 24.6 MiB `sweet-zenz-v1.2-xsmall Q8_0`), outperforms `sweet-zenz-v1.2-xsmall` (both `Q8_0` and `Q5_K_M`) and `zenz-v3.2-xsmall` by **+6.5 to +8.0 pt on AJIMEE** (`79.0–80.0%` vs `72.0–73.5%`, and `+7.0 pt` in pure `raw-greedy`), **-1.09 to -2.46 pt on MinCER**, and **+30 pt on Rank20 (`85.0%` vs `55.0%`)**, with **`raw-greedy` p50 down to 12.7 ms**.
- **Hybrid English (`<BOTAG>en` × `EnglishAssist`)**: Achieves **100.0%** on `cases_v7_bilingual` `en_spell`, **92.0%** across unseen 1-word, 2-word, and 3–4-word real human misspellings, and **100.0%** on the 25-case clean-English non-overcorrection guard.

---

## 5. Reproducing Benchmarks

```bash
cargo build --release -p kaeru-engine --bin kaeru-engine-bench
LD_LIBRARY_PATH=.experiments/llama-build-v2/bin \
  ./target/release/kaeru-engine-bench \
  --llama-dylib .experiments/llama-build-v2/bin/libllama.so \
  --model models/kaeru-tonosama-Q5_K_M.gguf \
  --mode cursor-beam --prompt-format zenz --threads 4
```
