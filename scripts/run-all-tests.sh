#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

echo "[1/4] Building Kaeru Settings frontend (TypeScript + Vite)..."
(cd apps/kaeru-settings && npm run build)

echo "[2/4] Running Rust workspace tests + Clippy + macOS minimum-version checker tests..."
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
python3 -m unittest tests/test_check_macos_min.py

echo "[3/4] Running release build check..."
cargo build --release --workspace

if { [[ -f "$ROOT/models/kaeru-large-Q5_K_M.gguf" ]] \
    || [[ -f "$ROOT/.experiments/v2-assets/models/zenz-v3.2-small-gguf/ggml-model-Q5_K_M.gguf" ]]; } \
  && [[ -f "$ROOT/.experiments/v2-assets/lexicon/kanji_readings.klex" ]] \
  && { [[ -f "$ROOT/.experiments/llama-build-v2/bin/libllama.so" ]] || [[ -f "$ROOT/.experiments/llama-build/bin/libllama.so" ]]; }; then
  echo "[4/4] Running 19-scenario Mozc-free E2E suite (IBus + kaeru-engine + libllama.so)..."
  /usr/bin/python3 tests/test_ibus_e2e.py
else
  echo "[4/4] Skipping live IBus E2E suite (local model, lexicon, or libllama.so not found)."
fi
