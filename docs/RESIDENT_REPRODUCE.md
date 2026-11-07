# Reproduce the resident experiment

Use Linux x86_64 with a C++20 compiler, Rust/Cargo, Python 3, curl, tar, and CMake. No system installation or input-method registration is needed. Network access is needed only to retrieve official sources, build dependencies, and the public model. Inference itself is local. Check upstream/dependency/model notices before distributing any binary or model.

## 1. Build real Mozc

From the repository root:

```sh
native/mozc_bridge/build.sh
python3 native/mozc_bridge/verify_stdio.py
python3 native/mozc_bridge/verify.py
```

This pins Mozc, Bazel, and the resolved dependency graph; see the bridge README for exact provenance, build limitations, and profile isolation. The target is the standalone converter plus OSS dictionary, not the full Linux IME package.

## 2. Prepare the public model and official runtime

The following acquisition and build recipe matches the recorded upstream version. Run only with tools from trusted distribution/package sources. If CMake is already available, set `CMAKE=cmake`; this workspace used the official PyPI package's project-local CMake binary. There is no requirement to use a public HTTP inference server.

```sh
mkdir -p .experiments models
curl --fail --location \
  https://github.com/ggml-org/llama.cpp/archive/refs/tags/v0.9.0.tar.gz \
  -o .experiments/llama.cpp.tar.gz
printf '%s  %s\n' \
  5d0f1aaf55fd8629c29a55e81b7cb63b80239f83c33a580963071204896836a8 \
  .experiments/llama.cpp.tar.gz | sha256sum --check -
tar xzf .experiments/llama.cpp.tar.gz -C .experiments
curl --fail --location \
  https://huggingface.co/Miwa-Keita/zenz-v3.2-xsmall-gguf/resolve/4f5423f0fad41a73b1242eb96fe5c12ae4fdca83/ggml-model-Q5_K_M.gguf \
  -o models/zenz-v3.2-xsmall-Q5_K_M.gguf
printf '%s  %s\n' \
  00c64b3d318045a708d0cad5434faccab10f5481a49e6362864551fd0995fa58 \
  models/zenz-v3.2-xsmall-Q5_K_M.gguf | sha256sum --check -

CMAKE=cmake
"$CMAKE" -S .experiments/llama.cpp-0.9.0 -B .experiments/llama-build \
  -DCMAKE_BUILD_TYPE=Release -DGGML_NATIVE=OFF -DGGML_AVX2=ON \
  -DLLAMA_CURL=OFF -DLLAMA_BUILD_TESTS=OFF -DLLAMA_BUILD_EXAMPLES=ON
"$CMAKE" --build .experiments/llama-build -j 6 --target llama
native/resident_zenz/build.sh
python3 native/resident_zenz/smoke_test.py
```

The existing runtime build was reused for stage 3; a second clean full source/dependency rebuild was not repeated. The original configuration may fetch official optional server UI assets during configuration; it is not a hermetic offline dependency build. The resident worker links only the local llama/ggml libraries and creates no server. Its absolute library search path is local-build-specific; do not distribute this executable as a portable binary. A future packaging build should disable unnecessary targets and audit the dependency graph.

The model's repository metadata declares Apache-2.0, but the model card is empty. Complete model/distribution compliance review and complete tokenizer-equivalence validation remain open. Do not treat the following explicit compatibility option as a production default.

## 3. Build and test the Rust host

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
timeout 120 cargo test --all-targets
cargo build --release
timeout 120 cargo test --test resident_real -- --ignored --test-threads=1
python3 -m unittest discover -s tests -p 'test_*evaluation.py'
```

The native tests are intentionally ignored by the normal test command because the repository does not bundle model, dictionary, or compiled upstream binaries. The external `timeout` bounds whole-suite hangs, including shutdown regressions.

## 4. Run fixed synthetic evaluation

```sh
python3 eval/run_resident_smoke.py
```

The evaluator uses the fixed fixture file, private pipes, isolated profiles, and only synthetic input. It records the runtime configuration, starts before each suite, checks original native identities and stale/deadline behavior, and saves full observations plus summaries. It is not suitable for recording private typing. Do not edit the cases to match generated results. Avoid concurrent compilation/inference when gathering timing, retain previous runs rather than silently dropping outliers, and repeat on the target laptop/desktop before interpreting performance.

See `RESIDENT_IPC.md` for the host/worker contracts and `RESIDENT_STAGE_RESULTS.md` for measurements and unresolved product work.
