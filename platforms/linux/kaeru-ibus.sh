#!/usr/bin/env bash
# Kaeru IME Linux IBus daemon launcher (100% Mozc-free Pure Rust FSM core).
# Supports Debian/Ubuntu `.deb` FHS layout (/usr/lib/kaeru-ime), user Release tarball, and repo dev layout.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}/kaeru-ime"
CFG_PATH="${KAERU_IME_CONFIG:-${XDG_CONFIG_HOME:-$HOME/.config}/kaeru-ime/config.json}"

if [[ -x "$HERE/kaeru-ime" && -d "/usr/share/kaeru-ime" ]]; then
  # System .deb package FHS layout (/usr/lib/kaeru-ime + /usr/share/kaeru-ime)
  WORK_DIR="/usr/share/kaeru-ime"
  BIN="$HERE/kaeru-ime"
  LLAMA_DIR="$HERE/lib"
  LEX_DIR="/usr/share/kaeru-ime/lexicon"
  V2_MODEL="/usr/share/kaeru-ime/models/ggml-model-Q5_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$DATA_HOME/models/ggml-model-Q5_K_M.gguf"
  if [[ ! -f "$V2_MODEL" && -x "$HERE/download-model.sh" ]]; then
    "$HERE/download-model.sh" "$DATA_HOME/models/ggml-model-Q5_K_M.gguf" || true
    V2_MODEL="$DATA_HOME/models/ggml-model-Q5_K_M.gguf"
  fi
elif [[ -x "$HERE/bin/kaeru-ime" ]]; then
  # Standalone Release tarball / ~/.local/share/kaeru-ime layout
  WORK_DIR="$HERE"
  BIN="$HERE/bin/kaeru-ime"
  LLAMA_DIR="$HERE/lib"
  LEX_DIR="$HERE/lexicon"
  [[ -f "$LEX_DIR/vocab_trie.klex" ]] || LEX_DIR="$DATA_HOME/lexicon"
  V2_MODEL="${KAERU_MODEL:-$HERE/models/kaeru-tonosama-v2.2-Q5_K_M.gguf}"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$DATA_HOME/models/kaeru-tonosama-v2.2-Q5_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$HERE/models/kaeru-tonosama-v2.2-Q4_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$DATA_HOME/models/kaeru-tonosama-v2.2-Q4_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$HERE/models/kaeru-tonosama-v2.1-Q5_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$DATA_HOME/models/kaeru-tonosama-v2.1-Q5_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$HERE/models/kaeru-tonosama-v2.1-Q4_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$DATA_HOME/models/kaeru-tonosama-v2.1-Q4_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$HERE/models/kaeru-v2.1-6l-Q5_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$HERE/models/kaeru-v2.1-6l-Q4_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$HERE/models/kaeru-otama-v2-Q5_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$HERE/models/kaeru-otama-v2-Q4_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$HERE/models/kaeru-tonosama-v2-Q5_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$DATA_HOME/models/kaeru-tonosama-v2-Q5_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$HERE/models/kaeru-tonosama-v2-Q4_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$DATA_HOME/models/kaeru-tonosama-v2-Q4_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$HERE/models/kaeru-v2-6l-Q5_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$HERE/models/kaeru-v2-6l-Q4_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$HERE/models/ggml-model-Q5_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$DATA_HOME/models/ggml-model-Q5_K_M.gguf"
else
  # Source repository layout
  ROOT="$(cd "$HERE/../.." && pwd)"
  WORK_DIR="$ROOT"
  BIN="$ROOT/target/release/kaeru-ime"
  LLAMA_DIR="$ROOT/.experiments/llama-build-v2/bin"
  [[ -f "$LLAMA_DIR/libllama.so" ]] || LLAMA_DIR="$ROOT/.experiments/llama-build/bin"
  LEX_DIR="$ROOT/.experiments/v2-assets/lexicon"
  [[ -f "$LEX_DIR/vocab_trie.klex" ]] || LEX_DIR="$DATA_HOME/lexicon"
  V2_MODEL="${KAERU_MODEL:-$ROOT/models/kaeru-tonosama-v2.2-Q5_K_M.gguf}"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$ROOT/models/kaeru-tonosama-v2.2-Q4_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$ROOT/models/kaeru-tonosama-v2.1-Q5_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$ROOT/models/kaeru-tonosama-v2.1-Q4_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$ROOT/models/kaeru-v2.1-6l-Q5_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$ROOT/models/kaeru-v2.1-6l-Q4_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$ROOT/models/kaeru-otama-v2-Q5_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$ROOT/models/kaeru-otama-v2-Q4_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$ROOT/models/kaeru-tonosama-v2-Q5_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$ROOT/models/kaeru-tonosama-v2-Q4_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$ROOT/models/kaeru-v2-6l-Q5_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$ROOT/models/kaeru-v2-6l-Q4_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$ROOT/.experiments/v2-assets/models/zenz-v3.2-small-gguf/ggml-model-Q5_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$ROOT/models/zenz-v3.2-small-Q5_K_M.gguf"
  [[ -f "$V2_MODEL" ]] || V2_MODEL="$DATA_HOME/models/ggml-model-Q5_K_M.gguf"
fi

cd "$WORK_DIR"

GPU_OFFLOAD="0"
V2_THREADS="4"
if [[ -f "$CFG_PATH" ]] && command -v python3 >/dev/null 2>&1; then
  GPU_OFFLOAD="$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print("1" if d.get("gpu_offload",False) else "0")' "$CFG_PATH" 2>/dev/null || echo "0")"
  V2_THREADS="$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); t=int(d.get("v2_threads",4)); print(max(1,min(8,t)))' "$CFG_PATH" 2>/dev/null || echo "4")"
fi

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
  --v2-llama-dylib "$LLAMA_DIR/libllama.so" \
  --v2-model "$V2_MODEL" \
  --v2-lexicon-dir "$LEX_DIR" \
  --v2-beam-width 1 \
  --v2-threads "$V2_THREADS" \
  --v2-gpu-layers "$GPU_LAYERS"
