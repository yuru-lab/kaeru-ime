# Kaeru IME Benchmarks (1,000-Case Unified Evaluation)

All measurements below were run on **local CPU (4 threads)** with `kaeru-engine-bench` (`cursor-beam` v2 + Hybrid Neural `<BOTAG>en` × `EnglishAssist`) across **6 frozen suites (1,000 cases total)**:

| Suite | Cases | What it Measures |
| :--- | ---: | :--- |
| `ajimee_bench_v1.json` | 200 | Standard Japanese conversion (no-context & with-context; short / mid / long `>25` chars) |
| `cases_v2_extended.json` | 140 | Colloquial, tech/business, proper modern nouns, typo recovery (Rank #2+), negative guard, hallucination probe |
| `cases_v7_bilingual.json` | 50 | Mixed EN-in-JP (`en_in_jp`), English spell correction (`en_spell`), contextual English prefix prediction (`en_predict`) |
| `candidate_ranking_cases.json` | 20 | Homophone contextual ranking (`箸`/`橋`/`端`, `飴`/`雨`, etc.) |
| `cases_v8_sweet_plus.json` | 330 | 9 practical categories (`short_reading_prior`, `daily_homophones`, `local_llm_ai`, `tech_docs_dev`, `net_slang_chat`, `vr_gaming_subculture`, `alphanumeric_units`, `proper_nouns_modern`, `user_log_realistic`) + 30 `+α` stress cases |
| `cases_v9_unseen_holdout.json` | 260 | **Strictly unseen generalization holdout** (100 unseen Japanese + 160 unseen English incl. 25 clean-English guard cases; 0% overlap with training & other suites) |

---

## 1. Official 3-Tier Kaeru Lineup vs Existing Models (CPU 4-Thread `cursor-beam`)

| Model / Quant | Tier (Japanese Name) | Params | File Size | AJIMEE Top-1 | MinCER ↓ | `sweet_plus` 9cat (Relax/Exact) | p50 | Guard / HallV | En-in-JP | **Unseen JP (100)** | **Unseen EN (160)** | **Unseen 260 Total** |
| :--- | :--- |---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **`kaeru-tonosama` Q8_0** | トノサマガエル ★★★ | 88.9M | 90.3 MiB | **88.5%** | **1.29%** | **94.7 / 90.3%** | **56.3ms** | 80% / **0** | 95.0% | 89.0% | 74.4% | 80.0% |
| **`kaeru-tonosama` Q5_K_M** ★Default | トノサマガエル ★★★ | 88.9M | **60.8 MiB** | **88.0%** | **1.45%** | **94.3 / 90.0%** | 57.1ms | 80% / **0** | 95.0% | **90.0%** | 74.4% | **80.4%** |
| **`kaeru-tonosama` Q4_K_M** | トノサマガエル ★★★ | 88.9M | 52.4 MiB | 86.5% | 1.65% | **94.3 / 90.7%** | **44.6ms** | 80% / **0** | 95.0% | 89.0% | 75.0% | **80.4%** |
| **`kaeru-amagaeru` Q5_K_M** | アマガエル ★★☆ | 47.6M | 32.7 MiB | **84.0%** | 2.04% | 92.0 / 87.0% | 31.0ms | **90%** / 1 | 90.0% | 87.0% | **75.6%** | **80.0%** |
| **`kaeru-amagaeru` Q4_K_M** ★Fast Mid | アマガエル ★★☆ | 47.6M | **28.3 MiB** | **83.5%** | **2.02%** | **92.3 / 87.0%** | **26.0ms** | **90%** / 1 | 95.0% | 87.0% | **75.6%** | **80.0%** |
| **`kaeru-otama` Q5_K_M** ★Ultra-Light | オタマジャクシ ★☆☆ | 29.4M | **20.5 MiB** | **80.0%** | **2.83%** | 89.7 / 85.0% | 26.2ms | **90% / 0** | 90.0% | 84.0% | 74.4% | 78.1% |
| **`kaeru-otama` Q4_K_M** ★Smallest | オタマジャクシ ★☆☆ | 29.4M | **17.9 MiB** | **79.0%** | 3.67% | **90.7 / 85.0%** | **20.6ms** | **90% / 0** | 90.0% | **85.0%** | 75.0% | **78.8%** |
| *`sweet-zenz-v1.2-small` Q8_0* ★Rec | *(Reference)* | ~90M | 94.4 MiB | 88.5% | 1.62% | 94.0 / 88.7% | 57.5ms | 80% / 1 | 95.0% | 89.0% | 74.4% | 80.0% |
| *`sweet-zenz-v1.2-small` Q5_K_M* | *(Reference)* | ~90M | 66.1 MiB | 87.0% | 1.94% | 94.0 / 89.0% | 57.6ms | 80% / 1 | 95.0% | 88.0% | 74.4% | 79.6% |
| *`zenz-v3.2-small` Q5_K_M* | *(Reference)* | ~90M | 70.4 MiB | 85.5% | 1.79% | 93.7 / 88.7% | 65.1ms | 80% / 0 | 100.0% | 86.0% | 74.4% | 78.8% |
| *`sweet-zenz-v1.2-xsmall` Q8_0* ★Rec | *(Reference)* | ~22.5M | 24.6 MiB | 73.5% | 3.92% | 90.3 / 84.0% | 18.3ms | 80% / 1 | 80.0% | 85.0% | 74.4% | 78.5% |
| *`sweet-zenz-v1.2-xsmall` Q5_K_M* | *(Reference)* | ~22.5M | 17.6 MiB | 73.0% | 4.44% | 90.7 / 83.7% | 20.0ms | 80% / 1 | 80.0% | 85.0% | 74.4% | 78.5% |
| *`zenz-v3.2-xsmall` Q5_K_M* | *(Reference)* | ~22.5M | 20.0 MiB | 72.0% | 5.29% | 91.0 / 84.0% | 20.6ms | 80% / 0 | 90.0% | 82.0% | 74.4% | 77.3% |

---

## 2. Pure-Model Greedy (`raw-greedy`) vs `cursor-beam` (Speed & Accuracy Tradeoff + Official Values)

To enable direct apples-to-apples comparison against upstream model cards (which report unconstrained greedy decoding on `AJIMEE-Bench` without an IME decoder) **and** show the latency vs. accuracy tradeoff of Kaeru's reading-cursor beam decoder (`beam=4`), the table below compares **`raw-greedy`** against **`cursor-beam`** side by side.
Both our dataset (`benchmarks/ajimee_bench_v1.json`) and our `MinCER` macro-average formula match upstream `azooKey/AJIMEE-Bench` (`JWTD_v2/v1/evaluation_items.json` and `utils.py`) identically.

| Model / Quant | Size | `raw-greedy`<br>AJIMEE / MinCER | `raw-greedy`<br>p50 | `cursor-beam` (Engine)<br>AJIMEE / MinCER | `cursor-beam`<br>p50 (vs Greedy) | Official Published (Greedy)<br>AJIMEE / MinCER |
| :--- |---:| :---: |---:| :---: |---:| :---: |
| **`kaeru-tonosama` Q8_0** | 90.3 MiB | 86.5% / 2.06% | 46.9ms | **88.5% / 1.29%** | 56.3ms *(1.20×)* | — |
| **`kaeru-tonosama` Q5_K_M** ★Default | **60.8 MiB** | **87.5% / 1.76%** | 41.1ms | **88.0% / 1.45%** | 57.1ms *(1.39×)* | — |
| **`kaeru-tonosama` Q4_K_M** | 52.4 MiB | 85.5% / 2.37% | 34.6ms | 86.5% / 1.65% | **44.6ms** *(1.29×)* | — |
| **`kaeru-amagaeru` Q5_K_M** | 32.7 MiB | 82.5% / 2.50% | 19.9ms | 84.0% / 2.04% | 31.0ms *(1.56×)* | — |
| **`kaeru-amagaeru` Q4_K_M** ★Fast Mid | **28.3 MiB** | **82.5% / 2.37%** | **16.8ms** | **83.5% / 2.02%** | **26.0ms** *(1.55×)* | — |
| **`kaeru-otama` Q5_K_M** ★Ultra-Light | **20.5 MiB** | **79.0% / 3.06%** | 15.5ms | **80.0% / 2.83%** | 26.2ms *(1.69×)* | — |
| **`kaeru-otama` Q4_K_M** ★Smallest | **17.9 MiB** | **77.0% / 3.15%** | **12.7ms** | 79.0% / 3.67% | **20.6ms** *(1.62×)* | — |
| *`sweet-zenz-v1.2-small` Q8_0* ★Rec | 94.4 MiB | 88.5% / 2.33% *(note)* | 51.4ms | 88.5% / 1.62% | 57.5ms *(1.12×)* | **88.5% / 1.60%** |
| *`sweet-zenz-v1.2-small` Q5_K_M* | 66.1 MiB | 86.5% / 2.24% *(note)* | 45.2ms | 87.0% / 1.94% | 57.6ms *(1.27×)* | 86.0% / 1.89% |
| *`zenz-v3.2-small` Q5_K_M* | 70.4 MiB | 85.5% / 2.57% *(note)* | 45.4ms | 85.5% / 1.79% | 65.1ms *(1.43×)* | *(N/A on HF)* |
| *`sweet-zenz-v1.2-xsmall` Q8_0* ★Rec | 24.6 MiB | 72.5% / 5.39% *(note)* | 12.7ms | 73.5% / 3.92% | 18.3ms *(1.44×)* | **72.0% / 4.05%** |
| *`sweet-zenz-v1.2-xsmall` Q5_K_M* | 17.6 MiB | 70.5% / 4.37% | 12.2ms | 73.0% / 4.44% | 20.0ms *(1.64×)* | 71.5% / 4.30% |
| *`zenz-v3.2-xsmall` Q5_K_M* | 20.0 MiB | 69.0% / 8.37% *(note)* | 12.5ms | 72.0% / 5.29% | 20.6ms *(1.65×)* | *(N/A on HF)* |

> **Why `cursor-beam` (`beam=4`) is only ~1.2×–1.7× slower than `raw-greedy` (not 4×)**: Kaeru batches all active beam tokens into a single `llama_decode` call (`decode_step_multi`, amortizing CPU memory-bandwidth weight loads) and prunes low-probability beams (`beam_prune_margin=3.0`), trading +8–16 ms for **+0.5–2.0 pt EM**, **-0.3–0.8 pt MinCER**, and strict reading consistency (0 hallucinated readings).
> **Note on `Q8_0` vs `Q5_K_M` in `raw-greedy`**: On `kaeru-tonosama`, `Q8_0` and `Q5_K_M` agree on 198/200 AJIMEE cases in `raw-greedy`; `Q5_K_M` happens to flip 2 borderline cases (`ペテルブルグ軍/郡`, `フリー/freee`) by tiny rounding variance, whereas `cursor-beam` restores the expected monotonic order (`Q8_0` 88.5% / 1.29% > `Q5_K_M` 88.0% / 1.45% > `Q4_K_M` 86.5% / 1.65%). Unquantized BF16 greedy: `kaeru-tonosama` (v2.2) = **88.0% / MinCER 1.36%** (`sweet-zenz-v1.2-small` official BF16 = **89.0% / MinCER 1.59%**).
> **Note on `raw-greedy` MinCER for GPT-2 `zenz` / `sweet-zenz` models**: On the single ultra-long AJIMEE case `idx=1405` (67-char left context + 90-char reading, for which upstream `AJIMEE-Bench` provides `splitted_input_for_limited_input_length`), unconstrained unchunked `raw-greedy` exceeds GPT-2's positional context limit and loops until `max_steps`, inflating MinCER by ~0.7–1.3 pt on that item alone. Under `cursor-beam` (which chunks long readings cleanly), `sweet-zenz-v1.2-small` (`1.62%` / `1.94%`) and `sweet-zenz-v1.2-xsmall` (`3.92%` / `4.44%`) closely match upstream official MinCER (`1.60%` / `1.89%` / `4.05%` / `4.30%`), while all Kaeru Qwen3 (RoPE) models handle long inputs without looping even in unconstrained `raw-greedy`.

---

## 3. Key Takeaways

- **Flagship (`kaeru-tonosama` / トノサマガエル)**: At **60.8 MiB (`Q5_K_M`)**, beats 94.4 MiB `sweet-zenz-v1.2-small Q8_0` on **Unseen JP (`90.0%` vs `89.0%`)**, **Unseen 260 Total (`80.4%` vs `80.0%`)**, **AJIMEE MinCER (`1.45%` vs `1.62%`)**, **`sweet_plus` Exact (`90.0%` vs `88.7%`)**, and **Hallucination Violations (`0` vs `1`)** — and beats `sweet-zenz-v1.2-small Q5_K_M` even in pure `raw-greedy` (`87.5% / 1.76%` vs `86.0% / 1.89%` official).
- **Balanced (`kaeru-amagaeru` / アマガエル)**: At **28.3 MiB (`Q4_K_M`)** and **26.0 ms p50** (2.2× faster, `16.8 ms` `raw-greedy`), ties 94.4 MiB `sweet-zenz-v1.2-small Q8_0` on the **260-case unseen holdout (`80.0%`)** and outperforms 70.4 MiB `zenz-v3.2-small` on Unseen JP (`87.0%` vs `86.0%`).
- **Ultra-Light (`kaeru-otama` / オタマジャクシ)**: At **17.9–20.5 MiB** (smaller than 24.6 MiB `sweet-zenz-v1.2-xsmall Q8_0`), outperforms `sweet-zenz-v1.2-xsmall` (both `Q8_0` and `Q5_K_M`) and `zenz-v3.2-xsmall` by **+6.5 to +8.0 pt on AJIMEE** (`79.0–80.0%` vs `72.0–73.5%`, and `+7.0 pt` in pure `raw-greedy`), **-1.09 to -2.46 pt on MinCER**, and **+30 pt on Rank20 (`85.0%` vs `55.0%`)**, with **`raw-greedy` p50 down to 12.7 ms**.
- **Hybrid English (`<BOTAG>en` × `EnglishAssist`)**: Achieves **100.0%** on `cases_v7_bilingual` `en_spell`, **92.0%** across unseen 1-word, 2-word, and 3–4-word real human misspellings, and **100.0%** on the 25-case clean-English non-overcorrection guard.

---

## 4. Reproducing Benchmarks

```bash
cargo build --release -p kaeru-engine --bin kaeru-engine-bench
LD_LIBRARY_PATH=.experiments/llama-build-v2/bin \
  ./target/release/kaeru-engine-bench \
  --llama-dylib .experiments/llama-build-v2/bin/libllama.so \
  --model models/kaeru-tonosama-Q5_K_M.gguf \
  --mode cursor-beam --prompt-format zenz --threads 4
```
