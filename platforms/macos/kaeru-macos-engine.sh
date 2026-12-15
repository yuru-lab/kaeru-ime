#!/usr/bin/env bash
# Kaeru IME macOS resident engine launcher (`kaeru-ime ibus-stdio`).
# Supports KaeruIME.app bundle, ~/Library/Application Support/kaeru-ime, and source repo layouts.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APP_SUPPORT="$HOME/Library/Application Support/kaeru-ime"
CFG_PATH="${KAERU_IME_CONFIG:-$APP_SUPPORT/config.json}"
[[ -f "$CFG_PATH" ]] || CFG_PATH="${XDG_CONFIG_HOME:-$HOME/.config}/kaeru-ime/config.json"

ACTIVE_MODEL="kaeru_large"
GPU_OFFLOAD="0"
V2_THREADS="4"
if [[ -f "$CFG_PATH" ]] && command -v python3 >/dev/null 2>&1; then
  ACTIVE_MODEL="$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print(d.get("active_model","kaeru_large"))' "$CFG_PATH" 2>/dev/null || echo "kaeru_large")"
  GPU_OFFLOAD="$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print("1" if d.get("gpu_offload",False) else "0")' "$CFG_PATH" 2>/dev/null || echo "0")"
  V2_THREADS="$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); t=int(d.get("v2_threads",4)); print(max(1,min(8,t)))' "$CFG_PATH" 2>/dev/null || echo "4")"
fi

case "$ACTIVE_MODEL" in
  kaeru_medium|medium|kaeru_amagaeru|amagaeru)
    TIER_FILES=(
      "kaeru-medium-Q5_K_M.gguf" "kaeru-medium-Q4_K_M.gguf" "kaeru-medium-Q8_0.gguf"
      "kaeru-large-Q5_K_M.gguf"  "kaeru-large-Q4_K_M.gguf"  "kaeru-large-Q8_0.gguf"
      "kaeru-small-Q4_K_M.gguf"  "kaeru-small-Q5_K_M.gguf"  "kaeru-small-Q8_0.gguf"
    )
    ;;
  kaeru_small|small|kaeru_otama|otama|otamajakushi)
    TIER_FILES=(
      "kaeru-small-Q4_K_M.gguf"  "kaeru-small-Q5_K_M.gguf"  "kaeru-small-Q8_0.gguf"
      "kaeru-medium-Q5_K_M.gguf" "kaeru-medium-Q4_K_M.gguf" "kaeru-medium-Q8_0.gguf"
      "kaeru-large-Q5_K_M.gguf"  "kaeru-large-Q4_K_M.gguf"  "kaeru-large-Q8_0.gguf"
    )
    ;;
  *)
    TIER_FILES=(
      "kaeru-large-Q5_K_M.gguf"  "kaeru-large-Q4_K_M.gguf"  "kaeru-large-Q8_0.gguf"
      "kaeru-medium-Q5_K_M.gguf" "kaeru-medium-Q4_K_M.gguf" "kaeru-medium-Q8_0.gguf"
      "kaeru-small-Q4_K_M.gguf"  "kaeru-small-Q5_K_M.gguf"  "kaeru-small-Q8_0.gguf"
    )
    ;;
esac
TIER_FILES+=("ggml-model-Q5_K_M.gguf" "zenz-v3.2-small-Q5_K_M.gguf")

find_first_model() {
  local d f
  for f in "${TIER_FILES[@]}"; do
    for d in "$@"; do
      if [[ -n "$d" && -f "$d/$f" ]]; then
        echo "$d/$f"
        return 0
      fi
    done
  done
  return 1
}

find_first_dir_with() {
  local filename="$1"
  shift
  local d
  for d in "$@"; do
    if [[ -n "$d" && -f "$d/$filename" ]]; then
      echo "$d"
      return 0
    fi
  done
  return 1
}

if [[ -x "$HERE/kaeru-ime" && -d "$HERE/../Resources" ]]; then
  # Installed KaeruIME.app/Contents/MacOS layout
  CONTENTS="$(cd "$HERE/.." && pwd)"
  WORK_DIR="$CONTENTS/Resources"
  BIN="$HERE/kaeru-ime"
  LLAMA_DIR="$(find_first_dir_with libllama.dylib "$CONTENTS/Frameworks" "$APP_SUPPORT/lib" || echo "$CONTENTS/Frameworks")"
  LEX_DIR="$(find_first_dir_with vocab_trie.klex "$APP_SUPPORT/lexicon" "$CONTENTS/Resources/lexicon" || echo "$APP_SUPPORT/lexicon")"
  V2_MODEL="${KAERU_MODEL:-$(find_first_model "$APP_SUPPORT/models" "$CONTENTS/Resources/models" "$HOME/.local/share/kaeru-ime/models" || true)}"
  if [[ -z "$V2_MODEL" && -x "$APP_SUPPORT/download-model.sh" ]]; then
    "$APP_SUPPORT/download-model.sh" large "$APP_SUPPORT/models/kaeru-large-Q5_K_M.gguf" || true
    V2_MODEL="$(find_first_model "$APP_SUPPORT/models" "$CONTENTS/Resources/models" "$HOME/.local/share/kaeru-ime/models" || echo "$APP_SUPPORT/models/kaeru-large-Q5_K_M.gguf")"
  fi
  [[ -n "$V2_MODEL" ]] || V2_MODEL="$APP_SUPPORT/models/kaeru-large-Q5_K_M.gguf"
else
  # Source repository layout
  ROOT="$(cd "$HERE/../.." && pwd)"
  WORK_DIR="$ROOT"
  BIN="$ROOT/target/release/kaeru-ime"
  LLAMA_DIR="$(find_first_dir_with libllama.dylib "$ROOT/.experiments/llama-build-v2/bin" "$ROOT/.experiments/llama-build/bin" "$APP_SUPPORT/lib" || echo "$ROOT/.experiments/llama-build-v2/bin")"
  LEX_DIR="$(find_first_dir_with vocab_trie.klex "$ROOT/.experiments/v2-assets/lexicon" "$APP_SUPPORT/lexicon" || echo "$ROOT/.experiments/v2-assets/lexicon")"
  V2_MODEL="${KAERU_MODEL:-$(find_first_model "$ROOT/models" "$APP_SUPPORT/models" "$HOME/.local/share/kaeru-ime/models" || echo "$ROOT/models/kaeru-large-Q5_K_M.gguf")}"
fi

cd "$WORK_DIR"

GPU_LAYERS="0"
if [[ "$GPU_OFFLOAD" == "1" ]]; then
  GPU_LAYERS="99"
fi

export DYLD_LIBRARY_PATH="$LLAMA_DIR${DYLD_LIBRARY_PATH:+:$DYLD_LIBRARY_PATH}"
exec "$BIN" ibus-stdio \
  --user-config \
  --llama-dylib "$LLAMA_DIR/libllama.dylib" \
  --model "$V2_MODEL" \
  --lexicon-dir "$LEX_DIR" \
  --beam-width 1 \
  --threads "$V2_THREADS" \
  --gpu-layers "$GPU_LAYERS"
