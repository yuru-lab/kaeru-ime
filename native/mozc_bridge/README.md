# Mozc candidate bridge

This small C++ process embeds the official Mozc engine and emits JSON for the Rust host. It uses the real OSS dictionary and converter, not a handwritten candidate table. It does not start mozc_server, register an OS input method, or change IME settings.

## Build

Run `native/mozc_bridge/build.sh` from any directory. It downloads official pinned Mozc and Bazel sources/binaries, verifies recorded SHA-256 hashes, and builds only the bridge and OSS dictionary. First build downloads Bazel dependencies from the included resolved module lock graph. Build actions use a project-local HOME and XDG_CONFIG_HOME. GCC with C++20 and Python are needed. Outputs and logs are under `.experiments/mozc/`; no system installation is performed. The Linux x86_64 Bazel binary is pinned to 9.0.2, as required by this Mozc revision.

## Persistent private-pipe worker

Launch `mozc_candidate_bridge --stdio DATA PROFILE_DIR` with private inherited stdin/stdout pipes and a fresh private temporary profile directory. `run.sh` wraps this and cleans its temporary profile after exit; it accepts no reading arguments. Readings are never placed in argv. The parent must clean its own profile after reaping the worker. HOME and XDG_CONFIG_HOME are set to that profile before engine creation. Do not point the worker at a real user profile.

All integer fields are little-endian. Each frame begins with a u32 byte length excluding that prefix. Requests are capped at 4096 bytes; responses at 512 KiB. The 12-byte common header is u8 version (1), u8 kind, u16 reserved (0), u64 request ID. Response kind is 0x80, followed by u32 status, u64 elapsed microseconds, then UTF-8 body. Status 0 means success, 1 invalid/unsupported request, 5 converter/internal failure. Errors contain fixed codes, never submitted text. IDs are echoed exactly, including full u64 values. Readiness is response ID 0/status 0/body `ready` after engine initialization.

- Kind 1: u32 candidate limit (1–64), u32 input scope (0 normal or 1 private; others rejected), then UTF-8 reading. Maximum 512 bytes and 128 Unicode scalar values. The defensive native reading check accepts valid Unicode scalar values including mixed Japanese/Latin text, katakana and punctuation, and rejects C0/C1 control characters. The Rust host must enforce its own input scope before submitting anything.
- Kind 3: no payload, acknowledge with body `shutdown`, then exit cleanly.
- Kind 2 cancellation and unknown kinds: unsupported, status 1. Conversion is synchronous. There is no native hard deadline or mid-conversion cancellation. A host timeout can stop/reap the entire worker, not cancel a Mozc call in place.

A successful conversion body is the unchanged NativeConversion JSON object with `format_version`, `backend`, `mozc_revision`, `reading`, `timings`, and `segments`. Converter order, segment readings, candidate indices/costs/content and duplicate surfaces are preserved. Indices are snapshot-local, not Mozc session candidate IDs. Negative meta/transliteration candidates are not included.

One DataManager/Engine is resident until EOF/shutdown. Each request gets fresh Composer/Request/Segments and incognito configuration. No commit, finish-conversion, learning request, socket listener, or OS IME registration is performed. Engine initialization creates `segment.db` and `boundary.db` inside the isolated profile; synthetic tests verify their hashes are unchanged after conversions and shutdown. The loop processes one request at a time; there is no application-level unbounded queue. Pipes provide backpressure. The engine may own internal threads/caches; this is not secure memory erasure, a guarantee against memory inspection, or a production privacy certification. The parent owns bounded admission, read/write deadlines, stderr draining, shutdown/kill/reap and profile cleanup. Native stdout contains framed responses only.

Clean EOF exits 0. Truncated prefix/body and oversized frames send status 1 with ID 0 and exit 5 without attempting resynchronization or allocating the advertised length. Complete bounded malformed frames return status 1 and permit subsequent requests. Full response size is checked before emission (serialization itself is bounded by input and candidate caps, not a streaming allocation limiter).

Run `python native/mozc_bridge/verify_stdio.py` for synthetic protocol/isolation checks and `python native/mozc_bridge/verify.py` for converter snapshots. `rebuild_cached.py` is an optional local-only glue rebuild using read-only official Bazel aquery compiler/link actions against cached dependencies; it executes no generators and writes new glue objects outside read-only dependency outputs. Fresh builds use `build.sh`.

## Provenance

- Mozc: https://github.com/google/mozc/tree/c4ed4683fb400b240e81d0a3895d024e3e21325e
- Mozc source archive SHA-256: `6f61eb2d022cbd2d9146bcc2838e77b2c6e68dae2e91c75ffe71c316441c5e0d`
- Bazel: https://github.com/bazelbuild/bazel/releases/tag/9.0.2
- Bazel Linux x86_64 SHA-256: `422e7a1690b76d7e615c29091d3aca28d0bd3a93fe3c93cbefb8f72d774926d5`

Mozc and its dictionary include third-party licensing obligations. Keep upstream LICENSE/CREDITS and dependency notices when distributing a binary or dictionary. This folder's glue does not bundle upstream files.

Timing fields `timings.initialization_us` cover isolated profile setup, dictionary mapping and engine construction. `timings.conversion_us` covers StartConversion only. Initialization is measured once per process and repeated in each response; conversion timing measures each request. These are not end-to-end latency measurements.

Validation evidence and observed limitations are in RESULTS.md.
