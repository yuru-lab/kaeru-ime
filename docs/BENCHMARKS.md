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
| *`sweet-zenz-v1.2-small` Q8_0* | *(Reference)* | ~90M | 94.4 MiB | 88.5% | 1.62% | 94.0 / 88.7% | 57.5ms | 80% / 1 | 95.0% | 89.0% | 74.4% | 80.0% |
| *`sweet-zenz-v1.2-small` Q5_K_M* | *(Reference)* | ~90M | 66.1 MiB | 87.0% | 1.94% | 94.0 / 89.0% | 57.6ms | 80% / 1 | 95.0% | 88.0% | 74.4% | 79.6% |
| *`zenz-v3.2-small` Q5_K_M* | *(Reference)* | ~90M | 70.4 MiB | 85.5% | 1.79% | 93.7 / 88.7% | 65.1ms | 80% / 0 | 100.0% | 86.0% | 74.4% | 78.8% |
| *`sweet-zenz-v1.2-xsmall` Q5_K_M* | *(Reference)* | ~25M | 17.6 MiB | 73.0% | 4.44% | 90.7 / 83.7% | 20.0ms | 80% / 1 | 80.0% | 85.0% | 74.4% | 78.5% |
| *`zenz-v3.2-xsmall` Q5_K_M* | *(Reference)* | ~25M | 20.0 MiB | 72.0% | 5.29% | 91.0 / 84.0% | 20.6ms | 80% / 0 | 90.0% | 82.0% | 74.4% | 77.3% |

---

## 2. Key Takeaways

- **Flagship (`kaeru-tonosama` / トノサマガエル)**: At **60.8 MiB (`Q5_K_M`)**, beats 94.4 MiB `sweet-zenz-v1.2-small Q8_0` on **Unseen JP (`90.0%` vs `89.0%`)**, **Unseen 260 Total (`80.4%` vs `80.0%`)**, **AJIMEE MinCER (`1.45%` vs `1.62%`)**, **`sweet_plus` Exact (`90.0%` vs `88.7%`)**, and **Hallucination Violations (`0` vs `1`)**.
- **Balanced (`kaeru-amagaeru` / アマガエル)**: At **28.3 MiB (`Q4_K_M`)** and **26.0 ms p50** (2.2× faster), ties 94.4 MiB `sweet-zenz-v1.2-small Q8_0` on the **260-case unseen holdout (`80.0%`)** and outperforms 70.4 MiB `zenz-v3.2-small` on Unseen JP (`87.0%` vs `86.0%`).
- **Ultra-Light (`kaeru-otama` / オタマジャクシ)**: At **17.9–20.5 MiB**, outperforms `sweet-zenz-v1.2-xsmall` and `zenz-v3.2-xsmall` by **+6.0 to +8.0 pt on AJIMEE** (`79.0–80.0%` vs `72.0–73.0%`), **-1.6 to -2.5 pt on MinCER**, and **+25 to +30 pt on Rank20 (`85.0%`)**, with **`raw-greedy` p50 down to 13.7 ms**.
- **Hybrid English (`<BOTAG>en` × `EnglishAssist`)**: Achieves **100.0%** on `cases_v7_bilingual` `en_spell`, **92.0%** across unseen 1-word, 2-word, and 3–4-word real human misspellings, and **100.0%** on the 25-case clean-English non-overcorrection guard.

---

## 3. Reproducing Benchmarks

```bash
cargo build --release -p kaeru-engine --bin kaeru-engine-bench
LD_LIBRARY_PATH=.experiments/llama-build-v2/bin \
  ./target/release/kaeru-engine-bench \
  --llama-dylib .experiments/llama-build-v2/bin/libllama.so \
  --model models/kaeru-tonosama-Q5_K_M.gguf \
  --mode cursor-beam --prompt-format zenz --threads 4
```
