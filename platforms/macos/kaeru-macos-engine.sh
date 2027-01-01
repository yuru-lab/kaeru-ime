#!/usr/bin/env bash
# Kaeru IME macOS resident engine launcher (`kaeru-ime ibus-stdio`, 100% Pure Rust v2).
# Supports KaeruIME.app bundle, ~/Library/Application Support/kaeru-ime, and source repo layouts.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APP_SUPPORT="$HOME/Library/Application Support/kaeru-ime"

find_v2_model_dir() {
  local d
  for d in "$@"; do
    if [[ -n "$d" && -f "$d/explorer.k3" && -f "$d/charlm.kclm" ]]; then
      echo "$d"
      return 0
    fi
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
  LEX_DIR="$(find_first_dir_with vocab_trie.klex "$CONTENTS/Resources/lexicon" "$APP_SUPPORT/lexicon" || echo "$APP_SUPPORT/lexicon")"
  V2_MODEL_DIR="${KAERU_MODEL_DIR:-$(find_v2_model_dir "$APP_SUPPORT/models/kaeru-v2-20m" "$CONTENTS/Resources/models/kaeru-v2-20m" "$HOME/.local/share/kaeru-ime/models/kaeru-v2-20m" || true)}"
else
  # Source repository layout
  ROOT="$(cd "$HERE/../.." && pwd)"
  WORK_DIR="$ROOT"
  BIN="$ROOT/target/release/kaeru-ime"
  LEX_DIR="$(find_first_dir_with vocab_trie.klex "${KAERU_LEXICON_DIR:-}" "$ROOT/.experiments/v2-assets/lexicon" "$APP_SUPPORT/lexicon" || echo "$ROOT/.experiments/v2-assets/lexicon")"
  V2_MODEL_DIR="${KAERU_MODEL_DIR:-$(find_v2_model_dir "$ROOT/models/kaeru-v2-20m" "$APP_SUPPORT/models/kaeru-v2-20m" "$HOME/.local/share/kaeru-ime/models/kaeru-v2-20m" || true)}"
fi

cd "$WORK_DIR"

# Always pass --model-dir when the pack exists on disk; kaeru-ime honours active_model="none"
# lazily inside ResidentEngine::Disabled so toggling AI back on in Settings works live without restart.
ARGS=(ibus-stdio --user-config --lexicon-dir "$LEX_DIR")
if [[ -n "$V2_MODEL_DIR" && -f "$V2_MODEL_DIR/explorer.k3" && -f "$V2_MODEL_DIR/charlm.kclm" ]]; then
  ARGS+=(--model-dir "$V2_MODEL_DIR")
fi

exec "$BIN" "${ARGS[@]}"
