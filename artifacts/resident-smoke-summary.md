# Resident native-candidate smoke evaluation

Final run: 2026-11-06 23:48:59–23:49:03 UTC. Release executable SHA-256: `b5153eba0521a446d602b95f6415d9391ad250fad44f6d5945dd94fdce65f33d`; executable modification time 23:46:55 UTC, before the run. No competing build/test jobs were intentionally run during this measurement.

## Fixed quality smoke, 500 ms model and native budgets

- Fixed fixture SHA-256 remains `e96921d3e131b68af521590d1a45320b6a1c4b285db9141ccb3db8588355e782`.
- All 20 cases passed native candidate identity/permutation, response/request identity, initial native baseline, terminal-result, and full-text preservation checks. The three sentence/mixed-script cases have 2, 3, and 2 segments respectively. Only segment 0 is reranked; other segments retain their original selected native text.
- All 17 predefined homophone preferences were observed: native baseline **6/17**, assisted **14/17**, eight improvements and no regressions. Every predefined preferred surface was in the eight allowed distinct surfaces.
- 16 reranked results, four unchanged native model-error fallbacks, no deadline fallbacks. All 20 native model inferences completed; four generated results were safely rejected by the candidate matcher. Fallback cases: candy, steam_train, performance, long_sentence.
- End-to-end baseline p50/p95/p99: **1.96 / 4.51 / 64.01 ms**. Terminal p50/p95/p99: **14.94 / 109.18 / 130.92 ms**. The baseline outlier corresponds to a 62.10 ms native conversion. Model budget is not a hard end-to-end deadline.

## Repeated resident requests, 30 ms model / 500 ms native budget

This series is not the both-budgets-30-ms default configuration. 100 serial requests cycle the same 20 fixed cases five times. Both workers are already loaded at `ready`; first-use inference/cache effects are included, with no discarded warmup samples.

- Native structure verified: **100/100**.
- Baseline end-to-end p50/p95/p99: **1.30 / 3.74 / 4.91 ms**, max **5.30 ms**.
- Terminal end-to-end p50/p95/p99: **16.02 / 33.13 / 33.66 ms**, max **35.67 ms**.
- 80 reranked results; **20 fallbacks**: nine `deadline_fallback`, eleven `model_error_fallback`.
- Worker counters: 100 model requests, 90 completed inferences, **10 model timeouts**, zero cancellations and zero restarts. Worker timeout count and host deadline-fallback count are different layers and need not match.
- Native conversion internal p50/p95/p99: **0.389 / 1.861 / 2.244 ms**. Engine terminal internal p50/p95/p99: **14.241 / 30.324 / 30.666 ms**.
- The 30 ms end-to-end p95 target is **not met** in this run. This is a local JSONL harness, not OS keystroke-to-display latency.

## Startup, memory and process lifetime

- Quality session startup: **53.48 ms** wall; internal Mozc startup **13.51 ms**, model startup **35.35 ms**.
- Warm session startup: **53.52 ms** wall; internal Mozc startup **15.80 ms**, model startup **35.41 ms**.
- Peak aggregate sampled RSS: quality **82,500 KiB / 80.57 MiB**; warm **82,420 KiB / 80.49 MiB**. This sums VmRSS of only the newly created host and its two verified child PIDs, at 10 ms intervals after readiness. Shared pages may be counted more than once; Python evaluator memory is excluded. This is a sampled peak, not an allocator high-water guarantee.
- Every suite retained stable native/model PIDs, with zero worker restarts. Every suite shut down with exit 0 and all three owned PIDs gone.

## Privacy, stale results, cancellation and recovery

- `password`, `pin`, and `sensitive` requests produced only a suppressed response: no input echo in stdout/stderr, no candidate snapshot, and no change to either worker's counters/state.
- Private conversion incremented only the native request counter, returned unchanged native candidates, and did not change any model counter/state.
- Synthetic input canaries were absent from argv of only the three processes created by this evaluator. No unrelated process command lines were read.
- Two queued conversions never emitted an older result after the newer baseline.
- Cancellation after the model accepted an in-flight request produced a matching cancel acknowledgment, no later conversion, a real cooperative cancellation counter increment, no worker restart, and a valid subsequent conversion.
- With one inference pending in the **500 ms model-budget** privacy suite, **1,156 stats commands plus 1,156 rejected duplicate-ID commands** did not starve terminal polling. This demonstrates progress under traffic, not a 30 ms deadline bound. A terminal response arrived in **80.95 ms**, with no extra native/model requests caused by rejected IDs.
- A separate **1 ms** model-budget session produced three safe unchanged-native fallbacks, three actual model timeouts, and subsequent framed requests on the same model PID. A later private native conversion succeeded. The pipeline budget is fixed per process, so successful model inference after raising the budget is **not established by this JSONL test**; the dedicated Rust real integration test covers that stronger recovery scenario.

## Limits and reproduction

This is a small fixed synthetic smoke set, not representative Japanese conversion accuracy. Native Mozc receives only the reading and has no preceding session context/history; zenz additionally receives synthetic left context. The comparison is therefore not a full, context-equivalent ordinary-Mozc session benchmark. This reranks one segment's native candidates, not full-sentence N-best hypotheses.

Resident configuration is four CPU threads, context/batch 2048, microbatch 128, no GPU offload, greedy decoding, and an explicit experimental GPT-2 tokenizer override. The previous per-process CLI used two CPU threads and context 512. Changes cannot be attributed solely to residency or treated as a controlled quality/latency ablation.

Run from the project directory after building the release executable and native workers:

```sh
python3 -m unittest discover -s tests -p 'test_*evaluation.py' -v
python3 eval/run_resident_smoke.py
```

The evaluator has 29 focused verification/reader/output-preservation tests; combined with the cold evaluator tests, **41 tests pass**. Complete observations, native snapshots, model orders, timings, counters, memory and cleanup metadata are in `artifacts/resident-smoke-evaluation.json`. All inputs are the fixed public synthetic fixture or synthetic privacy/race canaries; readings/context are transmitted only through inherited stdin pipes, never argv.


## Additional independent runs

These do not replace the main quality/500-ms-native run or its long-tail observations.

- **Both budgets 30 ms:** `resident-both-30ms.json` contains 100 more serial requests with model and native budgets both 30 ms. All 100 candidate structures passed. Baseline p50/p95/p99: **1.34 / 3.37 / 4.73 ms**, max **7.98 ms**. Terminal: **16.75 / 32.68 / 33.23 ms**, max **34.12 ms**. There were 78 reranked results, 22 fallbacks (nine host deadline and thirteen model-error), eleven actual model timeouts, no native errors and no worker restarts. Startup was **53.86 ms**; peak sampled aggregate RSS **81,412 KiB / 79.50 MiB**. This also does not meet an end-to-end p95 of 30 ms.
- **30 ms model traffic test:** `resident-privacy-30ms.json` repeats privacy/race checks with model budget 30 ms and native budget 500 ms. All pass. A real deadline fallback arrived in **32.92 ms** (engine timing **30.753 ms**) while **184 stats plus 184 duplicate-ID commands** were processed. There is no claim of an exact 30 ms wall bound, and stdout/client buffering is included in wall timing.
- **Actual native timeout/restart:** `resident-native-timeout.json` deliberately sends SIGSTOP only to the evaluator-owned Mozc child. With native budget 30 ms, request 1 returns `native_conversion_unavailable` in **31.14 ms**, with no native snapshot, candidate order, or invented fallback text. The stopped child is killed/reaped. The next request restarts Mozc once, reconstructs a valid real native snapshot and completes assistance; the model PID remains unchanged. Cleanup verifies both original and restarted workers are gone. This is fault injection, not ordinary workload latency.
- **Separate RSS/PSS snapshots:** `resident-memory-check.json` measures only the owned host plus two workers using Linux `smaps_rollup`. After readiness, aggregate **RSS 73,540 KiB / 71.82 MiB**, **PSS 69,604 KiB / 67.97 MiB**. After 20 conversions, **RSS 82,608 KiB / 80.67 MiB**, **PSS 78,632 KiB / 76.79 MiB**. PSS apportions shared pages. These snapshots are from a separate session, not added overhead in the latency runs and not a peak guarantee.

## Initial run retention and repeatability

The first possibly build-contended run is retained as exact observed aggregate values in `resident-smoke-initial-summary.json`: warm terminal p50/p95/p99 **22.63 / 34.13 / 38.38 ms**, max **133.39 ms**; 41 fallbacks and 35 actual model timeouts. Quality remained 6/17 to 14/17, with terminal p95 **228.18 ms** and max **276.10 ms**. The original full per-request first-run JSON was overwritten during the final rerun and could not be restored; no raw observations were invented. The final uncontended 500-ms-native quality run still contains its **64.01 ms native baseline** and **130.92 ms terminal** maxima. Single-run tails vary materially and are not hidden.

Future evaluator runs preserve any existing JSON output under a unique timestamp/UUID filename before replacement, and the new report records `previous_run_path`. This preservation behavior is tested. Use distinct `--output` paths for configurations, for example:

```sh
python3 eval/run_resident_smoke.py --only warm --warm-budget-ms 30 --mozc-budget-ms 30 --output artifacts/resident-both-30ms.json
python3 eval/run_resident_smoke.py --only privacy --privacy-budget-ms 30 --output artifacts/resident-privacy-30ms.json
python3 eval/run_resident_smoke.py --only native-timeout --output artifacts/resident-native-timeout.json
python3 eval/run_resident_smoke.py --only memory --output artifacts/resident-memory-check.json
```
