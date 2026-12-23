#!/usr/bin/env bash
# Kaeru IME Linux IBus daemon launcher (100% Mozc-free Pure Rust FSM core).
# Supports Debian/Ubuntu `.deb` FHS layout (/usr/lib/kaeru-ime), user Release tarball, and repo dev layout.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# A retiring system daemon re-enters here in its original desktop session.
if [[ "$HERE" == /usr/lib/kaeru-ime && -e /var/lib/kaeru-ime/pending ]]; then
  until [[ ! -e /var/lib/kaeru-ime/pending ]]; do
    if (( SECONDS >= 300 )); then
      echo "Kaeru IME: deb update still pending. Check package recovery before relaunching." >&2
      exit 1
    fi
    sleep 0.2
  done
  exec "$HERE/kaeru-ibus.sh" "$@"
fi
DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}/kaeru-ime"
CFG_PATH="${KAERU_IME_CONFIG:-${XDG_CONFIG_HOME:-$HOME/.config}/kaeru-ime/config.json}"

ACTIVE_MODEL="kaeru_large"
GPU_OFFLOAD="0"
V2_THREADS="4"
if [[ -f "$CFG_PATH" ]] && command -v python3 >/dev/null 2>&1; then
  ACTIVE_MODEL="$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print(d.get("active_model","kaeru_large"))' "$CFG_PATH" 2>/dev/null || echo "kaeru_large")"
  GPU_OFFLOAD="$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print("1" if d.get("gpu_offload",False) else "0")' "$CFG_PATH" 2>/dev/null || echo "0")"
  V2_THREADS="$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); t=int(d.get("v2_threads",4)); print(max(1,min(8,t)))' "$CFG_PATH" 2>/dev/null || echo "4")"
fi

# Resolve preferred GGUF filenames for the selected Kaeru tier (Large / Medium / Small)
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

if [[ -x "$HERE/kaeru-ime" && -d "/usr/share/kaeru-ime" ]]; then
  # System .deb package FHS layout (/usr/lib/kaeru-ime + /usr/share/kaeru-ime)
  WORK_DIR="/usr/share/kaeru-ime"
  BIN="$HERE/kaeru-ime"
  LLAMA_DIR="$HERE/lib"
  LEX_DIR="/usr/share/kaeru-ime/lexicon"
  V2_MODEL="${KAERU_MODEL:-$(find_first_model "/usr/share/kaeru-ime/models" "$DATA_HOME/models" || true)}"
  if [[ -z "$V2_MODEL" && -x "$HERE/download-model.sh" ]]; then
    "$HERE/download-model.sh" large "$DATA_HOME/models/kaeru-large-Q5_K_M.gguf" || true
    V2_MODEL="$(find_first_model "$DATA_HOME/models" "/usr/share/kaeru-ime/models" || echo "$DATA_HOME/models/kaeru-large-Q5_K_M.gguf")"
  fi
elif [[ -x "$HERE/bin/kaeru-ime" ]]; then
  # Standalone Release tarball / ~/.local/share/kaeru-ime layout
  WORK_DIR="$HERE"
  BIN="$HERE/bin/kaeru-ime"
  LLAMA_DIR="$HERE/lib"
  LEX_DIR="$HERE/lexicon"
  [[ -f "$LEX_DIR/vocab_trie.klex" ]] || LEX_DIR="$DATA_HOME/lexicon"
  V2_MODEL="${KAERU_MODEL:-$(find_first_model "$HERE/models" "$DATA_HOME/models" || true)}"
  if [[ -z "$V2_MODEL" && -x "$HERE/download-model.sh" ]]; then
    "$HERE/download-model.sh" large "$DATA_HOME/models/kaeru-large-Q5_K_M.gguf" || true
    V2_MODEL="$(find_first_model "$HERE/models" "$DATA_HOME/models" || echo "$DATA_HOME/models/kaeru-large-Q5_K_M.gguf")"
  fi
  [[ -n "$V2_MODEL" ]] || V2_MODEL="$HERE/models/kaeru-large-Q5_K_M.gguf"
else
  # Source repository layout
  ROOT="$(cd "$HERE/../.." && pwd)"
  WORK_DIR="$ROOT"
  BIN="$ROOT/target/release/kaeru-ime"
  LLAMA_DIR="$ROOT/.experiments/llama-build-v2/bin"
  [[ -f "$LLAMA_DIR/libllama.so" ]] || LLAMA_DIR="$ROOT/.experiments/llama-build/bin"
  LEX_DIR="$ROOT/.experiments/v2-assets/lexicon"
  [[ -f "$LEX_DIR/vocab_trie.klex" ]] || LEX_DIR="$DATA_HOME/lexicon"
  V2_MODEL="${KAERU_MODEL:-$(find_first_model "$ROOT/models" "$DATA_HOME/models" "$ROOT/.experiments/v2-assets/models/zenz-v3.2-small-gguf" || echo "$ROOT/models/kaeru-large-Q5_K_M.gguf")}"
fi

cd "$WORK_DIR"

GPU_LAYERS="0"
if [[ "$GPU_OFFLOAD" == "1" ]]; then
  if [[ -n "${ROOT:-}" && -f "$ROOT/.experiments/llama-build-v2-gpu/bin/libllama.so" ]]; then
    GPU_LAYERS="99"
    LLAMA_DIR="$ROOT/.experiments/llama-build-v2-gpu/bin"
  else
    GPU_LAYERS="99"
  fi
fi

export LD_LIBRARY_PATH="$LLAMA_DIR${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
exec "$BIN" ibus \
  --llama-dylib "$LLAMA_DIR/libllama.so" \
  --model "$V2_MODEL" \
  --lexicon-dir "$LEX_DIR" \
  --beam-width 1 \
  --threads "$V2_THREADS" \
  --gpu-layers "$GPU_LAYERS"
