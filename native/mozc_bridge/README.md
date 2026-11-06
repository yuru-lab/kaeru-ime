# Mozc candidate bridge

This small C++ process embeds the official Mozc engine and emits JSON for the Rust host. It uses the real OSS dictionary and converter, not a handwritten candidate table. It does not start mozc_server, register an OS input method, or change IME settings.

## Build

Run `native/mozc_bridge/build.sh` from any directory. It downloads official pinned Mozc and Bazel sources/binaries, verifies recorded SHA-256 hashes, and builds only the bridge and OSS dictionary. First build downloads Bazel dependencies from the included resolved module lock graph. Build actions use a project-local HOME and XDG_CONFIG_HOME. GCC with C++20 and Python are needed. Outputs and logs are under `.experiments/mozc/`; no system installation is performed. The Linux x86_64 Bazel binary is pinned to 9.0.2, as required by this Mozc revision.

## Run

`native/mozc_bridge/run.sh 'はしをわたる' 16`

Output is one JSON object with `format_version`, `backend`, `mozc_revision`, `reading`, and `segments`. Each segment preserves converter order, its reading and total candidate count; each candidate preserves its original zero-based converter index, surface text, cost, content reading and content text. Duplicate surfaces are not merged. Indices refer only to this conversion snapshot and are **not** Mozc session candidate IDs. Meta/transliteration candidates with negative indices are not included. Limit is 1–64, default 16.

The profile directory is isolated under `.experiments/mozc/profile`. Incognito mode is enabled, and this process never commits/finishes a conversion or requests learning. The reading is passed in process arguments and can be visible to process inspection; only use public/synthetic readings in this prototype. A stdin protocol is needed before production/private-text use. A new process is created per invocation; startup latency is not suitable as a final interactive architecture. The prototype can later retain a worker process without needing OS IME registration.

## Provenance

- Mozc: https://github.com/google/mozc/tree/c4ed4683fb400b240e81d0a3895d024e3e21325e
- Mozc source archive SHA-256: `6f61eb2d022cbd2d9146bcc2838e77b2c6e68dae2e91c75ffe71c316441c5e0d`
- Bazel: https://github.com/bazelbuild/bazel/releases/tag/9.0.2
- Bazel Linux x86_64 SHA-256: `422e7a1690b76d7e615c29091d3aca28d0bd3a93fe3c93cbefb8f72d774926d5`

Mozc and its dictionary include third-party licensing obligations. Keep upstream LICENSE/CREDITS and dependency notices when distributing a binary or dictionary. This folder's glue does not bundle upstream files.

Timing fields `timings.initialization_us` cover isolated profile setup, dictionary mapping and engine construction. `timings.conversion_us` covers StartConversion only. These are per-process first conversions, not warm P95 measurements.

Validation evidence and observed limitations are in RESULTS.md.
