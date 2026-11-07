# Zenz v3.2 xsmall CPU compatibility experiment

Historical stage-1 experiment record. Its original synthetic argv examples are retained as evidence, not the current recommended interface. Use `docs/RESIDENT_REPRODUCE.md` and stdin-only workflows for current reproduction.

## Result and scope

Real pretrained inference succeeded, but **stock llama.cpp cannot load this model without an explicit tokenizer-metadata override**. This is a compatibility experiment, not a production-validated IME integration or a benchmark proving any latency/quality target.

Unmodified load error: `unknown pre-tokenizer type: 'gpt2-small-japanese-char'` (saved in `.experiments/unmodified.stderr`). The GGUF file was not edited. The experimental command overrides `tokenizer.ggml.pre` to `gpt-2` at runtime.

Source justification: the official azooKey fork's `src/llama-vocab.cpp` maps its custom Japanese-char enum into the same regex branch as GPT-2 (downloaded read-only to `.experiments/azookey-llama-vocab.cpp`, occurrences at lines 342 and 1618). No fork code was executed. This supports testing the override but does not establish complete tokenization equivalence across versions, all symbols, or all code paths.

## Reproduce

Run from the project root (Bash, Python 3, g++, make):

```bash
mkdir -p .experiments models
curl -fL https://github.com/ggml-org/llama.cpp/archive/refs/tags/v0.9.0.tar.gz -o .experiments/llama.cpp.tar.gz
tar xzf .experiments/llama.cpp.tar.gz -C .experiments
python -m pip install --target .experiments/build-tools cmake==4.4.4 ninja==1.13.2
.experiments/build-tools/cmake/data/bin/cmake \
  -S .experiments/llama.cpp-0.9.0 -B .experiments/llama-build \
  -DCMAKE_BUILD_TYPE=Release -DGGML_NATIVE=OFF -DGGML_AVX2=ON \
  -DLLAMA_CURL=OFF -DLLAMA_BUILD_TESTS=OFF -DLLAMA_BUILD_EXAMPLES=ON
.experiments/build-tools/cmake/data/bin/cmake --build .experiments/llama-build \
  -j 6 --target llama-completion llama-server
curl -fL https://huggingface.co/Miwa-Keita/zenz-v3.2-xsmall-gguf/resolve/4f5423f0fad41a73b1242eb96fe5c12ae4fdca83/ggml-model-Q5_K_M.gguf \
  -o models/zenz-v3.2-xsmall-Q5_K_M.gguf
.experiments/llama-build/bin/llama-completion \
  -m models/zenz-v3.2-xsmall-Q5_K_M.gguf \
  -p $'\uEE00キョウハイイテンキデス\uEE01' \
  -n 64 -c 256 -t 2 -ngl 0 --temp 0 \
  --no-warmup --no-display-prompt --simple-io -no-cnv \
  --override-kv tokenizer.ggml.pre=str:gpt-2
python benchmarks/measure_zenz.py
python benchmarks/measure_zenz_server.py
```

Observed stdout: `今日はいい天気です [end of text]\n\n\n`. Server `/completion` content has no CLI trailer. In this release `llama-cli` rejects `-no-cnv`; the raw legacy interface is `llama-completion`. `--no-warmup` works.

The initial build also automatically downloaded official ggml-org Web UI assets for the server dependency; no UI was opened. Do not assume this archive alone is a hermetic build. Local shared libraries beside the binary are required; copying only the executable is insufficient.

## Model and runtime provenance

- Model: https://huggingface.co/Miwa-Keita/zenz-v3.2-xsmall-gguf , revision `4f5423f0fad41a73b1242eb96fe5c12ae4fdca83`.
- GGUF: 20,970,304 bytes, SHA256 `00c64b3d318045a708d0cad5434faccab10f5481a49e6362864551fd0995fa58`.
- Model repository metadata declares Apache-2.0; its model card has no substantive content. Distribution/compliance review was not performed.
- Runtime: official https://github.com/ggml-org/llama.cpp tag `v0.9.0`, MIT. Source tar SHA256 `5d0f1aaf55fd8629c29a55e81b7cb63b80239f83c33a580963071204896836a8`.
- Prompt reference: https://github.com/azooKey/AzooKeyKanaKanjiConverter/blob/main/Docs/zenzai.md . V3 uses optional U+EE02 left context, optionally U+EE07 right context for V3.2, then U+EE00 katakana reading and U+EE01 output prefix. It is not an instruction-following JSON candidate-rank model.

## Measurements and limitations

Latest recorded run: container Intel Xeon Platinum 8573C, CPU AVX2, 2 threads, context 256, greedy, maximum 64 output tokens, no warmup. Five synthetic examples only, repeated twice through separate CLI processes and three times in one resident server. These are smoke-test measurements, not a quality benchmark.

- Process-cold, with OS file cache not flushed: 10 runs, median 98.77 ms, range 49.90–480.13 ms. Child-process cumulative high-water RSS: 44,300 KiB. Includes process startup/model load; no assumption of isolated hardware.
- Resident model: 15 local HTTP requests with `cache_prompt:false`, median 18.02 ms, range 13.64–70.68 ms. Startup to healthy server: 57.74 ms. Server RSS and high-water RSS after requests: 51,720 KiB.
- An earlier resident run had a 146.45 ms outlier; see `zenz-server-first-run.json`. Environment variability is substantial. Do not cherry-pick the latest range as a guaranteed bound.
- The first CLI run series overlapped compilation and is kept separately in `zenz-cli-build-contended.json`.
- `キョウハイイテンキデス` → `今日はいい天気です`; `スシヲタベル` → `寿司を食べる`; left context `仕事の資料を` + `セイリスル` → `整理する`.
- Left context `川を渡るために` + `ハシ` → `橋`, but `ご飯を食べるために` + `ハシ` → `はし`, not the desired `箸`.
- Token probes: ハシ → [623,330]; 箸、橋。 → [2993,241,1332,248]. Private markers are three UTF-8 byte tokens each. U+EE00 → [172,120,202], U+EE01 → [172,120,203], U+EE02 → [172,120,204], U+EE07 → [172,120,209]. These are observations, not a cross-runtime equivalence proof.
- The ASCII probe `abc 123!?` drops its space in returned pieces. Mixed-script fidelity and precise reconstruction are not validated.
- GGUF EOS metadata names `<s>` (token 2), while upstream explanatory prompt uses `</s>`. Actual generation terminates in these probes without a stop override; do not manually replace EOS metadata without further validation.
- Inference used public synthetic inputs only, on local CPU. Servers bound 127.0.0.1 and were terminated after each measurement. No private user data was sent anywhere.

Full inputs, argv, outputs, timings, tokenizer probes and memory are in the neighboring JSON artifacts. No application source or default runtime behavior was modified by this experiment.
