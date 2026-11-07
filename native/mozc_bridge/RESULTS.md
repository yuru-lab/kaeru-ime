# Actual Mozc bridge validation

Validated 2026-11-06 UTC in the project executor. Source revision c4ed4683fb400b240e81d0a3895d024e3e21325e; Bazel 9.0.2; release C++20 build.

## Persistent stdio update (2026-11-06)

The current bridge removes the old argv-reading API. It keeps one engine resident and uses the version-1 private-pipe protocol documented in README.md. `verify_stdio.py` passes 18 check groups: full-u64 request IDs, unchanged conversion schema, sequential isolation, reused initialization timing, pipelined ordering, recovery after a bounded maximum-size malformed frame, invalid version/reserved/kind/limit/scope/UTF-8/character count, empty frames, private scope, 128-character boundary, mixed Japanese/Latin/katakana/punctuation, strict UTF-8 and C0/C1 control rejection, shutdown, unchanged profile hashes, truncated prefix/body, oversized frame and clean EOF. `verify.py` also passes all six existing snapshots through stdio.

The executable was rebuilt from official cached dependency outputs with glue-only compiler/link actions; no dictionary generator was rerun. Runtime stderr was empty for tests. The two isolated profile database files created during engine initialization retained their initial hashes through conversion and shutdown. Requests are serialized; no native cancellation or hard deadline is claimed. Response payload size is capped before emission, not during JSON stream construction.

Current executable SHA-256: `171ac403c788259714517a383155aba67a0c2bc3f37c1a2f3bfbd888bc9a7a90`. Dictionary unchanged: `7a47a2b3958baeb0796345aec2c3f380b1d783d6fa399c8a0c358a197bee6046`.

The remaining sections record the earlier one-shot baseline; argv tests and executable hashes below are historical, not the current invocation contract.

## Earlier baseline: passed

- Official dictionary-backed bridge and OSS dictionary built successfully: 1702 initial actions, 794.445 seconds. Final source incremental build: 4 actions, 14.623 seconds.
- Six actual conversions passed JSON parsing, segment reading reconstruction, contiguous original indices, candidate count bounds and integer-cost checks. Repeated successfully.
- Six argument tests passed: limit64 accepted; limit65, limit0, nonnumeric/mixed limit and empty reading rejected with exit2.
- Runtime stderr empty for the six conversions. No mozc_server or OS IME was started.
- Isolated profile initially empty. Engine initialization created boundary.db and segment.db; their hashes remained identical after repeated six-case conversion probes. This demonstrates no observed content changes in those files during the probes, not a general proof about all Mozc learning behavior.
- An actual upstream noun-prefix dictionary generator ran with isolated HOME/XDG_CONFIG_HOME and exited0 without denied-profile warnings.

## Real examples

- はし: 47 total candidates. First16 indices/surfaces: 0橋, 1箸, 2はし, 3端, 4ハシ, 5はし, 6🌉, 7🍜, 8🥡, 9🥢, 10橋, 11土師, 12はし, 13端, 14波子, 15葉し. Duplicate surfaces remain distinct.
- はしをわたる: [はしを → 橋を] [わたる → わたる]
- きょうはいいてんきです: [きょうは → 今日は] [いいてんきです → いい天気です]
- わたしはすしをたべます: [わたしは → 私は] [すしを → 寿司を] [たべます → 食べます]
- かみ: top candidate 上. Do not assume context-aware disambiguation from the baseline alone.
- きしゃのきしゃがきしゃできしゃした: [きしゃの → 記者の] [きしゃが → 記者が] [きしゃで → 記者で] [きしゃした → 帰社した]

Full candidate snapshots including every emitted cost/content field: `artifacts/mozc_bridge_probes/00.json` through `05.json` (copied from the build workspace).

## Artifact hashes

- mozc_candidate_bridge (5,124,400 bytes): 154d12920dced98843ad18642e25bd50dc17963509fa22af1f043cded042afef
- mozc.data (19,001,738 bytes): 7a47a2b3958baeb0796345aec2c3f380b1d783d6fa399c8a0c358a197bee6046
- profile/segment.db: 8b3945c69a9660eb84d7393bbe02fdcd3f9742125a2f62c37d53914d0ec0a9fc
- profile/boundary.db: c8f63af7a5bd1f3b2fc5bdc9aa65ab1be8873ca0f796eba519ef2dddbac7a8a1

## Build issues retained in evidence

- Bundled Bazel JDK did not trust the executor proxy certificate. Using the host's existing Java trust store resolved this; TLS verification stayed enabled and no trust settings changed.
- Initial upstream data generators ran without HOME in Bazel's action environment and attempted /home/agent/.mozc creation, which was denied read-only. No retries of that protected destination were made. Final build.sh instead supplies project-local HOME/XDG_CONFIG_HOME. This script alteration was syntax-checked and the generator behavior directly tested; a full rebuild with the changed action environment was not repeated because it invalidates the compiler cache.
- Initial copy step retained read-only Bazel artifact modes and could not overwrite the bridge during the incremental build. Build succeeded; artifact installation then used install with explicit local modes. build.sh now uses install for repeatability.
- A generator's unsupported --help invocation aborted due to missing input flags; subsequent proper noun-prefix generator invocation succeeded. This did not alter the production artifacts.
- Full first-build warnings retained in `.experiments/mozc/build-first-success.log`; final compilation log in `.experiments/mozc/build.log`. Profile hashes and argument-test evidence are alongside them.

This is a process-per-request experimental converter, not OS IME integration. Readings in argv are visible to process inspection; use only synthetic/public text until a stdin protocol is implemented. Candidate indices are per-snapshot converter positions, not live session IDs. Included upstream notices are preserved, but distribution of a larger combined application still requires its complete dependency notices.
