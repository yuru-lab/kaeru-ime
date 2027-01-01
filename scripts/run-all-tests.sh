#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

echo "[1/4] Building Kaeru Settings frontend (TypeScript + Vite)..."
(cd apps/kaeru-settings && npm run build)

echo "[2/4] Running Rust workspace tests + Clippy + Python tool/checker tests..."
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
python3 -m unittest tests/test_check_macos_min.py tests/test_build_mobile_pack.py

echo "[3/4] Running release build check..."
cargo build --release --workspace

MODEL_DIR="${KAERU_MODEL_DIR:-$ROOT/models/kaeru-v2-20m}"
LEX_DIR="${KAERU_LEXICON_DIR:-$ROOT/.experiments/v2-assets/lexicon}"
if [[ -f "$MODEL_DIR/explorer.k3" && -f "$MODEL_DIR/charlm.kclm" ]] \
  && [[ -f "$LEX_DIR/kanji_readings.klex" ]]; then
  echo "[4/4] Running 19-scenario Mozc-free E2E suite (IBus + Pure Rust v2 kaeru-engine)..."
  KAERU_MODEL_DIR="$MODEL_DIR" KAERU_LEXICON_DIR="$LEX_DIR" /usr/bin/python3 tests/test_ibus_e2e.py
else
  echo "[4/4] Skipping live IBus E2E suite (local Pure Rust v2 model or lexicon not found)."
fi
