#!/usr/bin/env bash
# Kaeru IME Linux IBus daemon launcher (100% Pure Rust v2 engine + FSM core).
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

if [[ -x "$HERE/kaeru-ime" && -d "/usr/share/kaeru-ime" ]]; then
  # System .deb package FHS layout (/usr/lib/kaeru-ime + /usr/share/kaeru-ime)
  WORK_DIR="/usr/share/kaeru-ime"
  BIN="$HERE/kaeru-ime"
  LEX_DIR="/usr/share/kaeru-ime/lexicon"
  V2_MODEL_DIR="${KAERU_MODEL_DIR:-$(find_v2_model_dir "/usr/share/kaeru-ime/models/kaeru-v2-20m" "$DATA_HOME/models/kaeru-v2-20m" || true)}"
elif [[ -x "$HERE/bin/kaeru-ime" ]]; then
  # Standalone Release tarball / ~/.local/share/kaeru-ime layout
  WORK_DIR="$HERE"
  BIN="$HERE/bin/kaeru-ime"
  LEX_DIR="$HERE/lexicon"
  [[ -f "$LEX_DIR/vocab_trie.klex" ]] || LEX_DIR="$DATA_HOME/lexicon"
  V2_MODEL_DIR="${KAERU_MODEL_DIR:-$(find_v2_model_dir "$HERE/models/kaeru-v2-20m" "$DATA_HOME/models/kaeru-v2-20m" || true)}"
else
  # Source repository layout
  ROOT="$(cd "$HERE/../.." && pwd)"
  WORK_DIR="$ROOT"
  BIN="$ROOT/target/release/kaeru-ime"
  LEX_DIR="${KAERU_LEXICON_DIR:-$ROOT/.experiments/v2-assets/lexicon}"
  [[ -f "$LEX_DIR/vocab_trie.klex" ]] || LEX_DIR="$DATA_HOME/lexicon"
  V2_MODEL_DIR="${KAERU_MODEL_DIR:-$(find_v2_model_dir "$ROOT/models/kaeru-v2-20m" "$DATA_HOME/models/kaeru-v2-20m" || true)}"
fi

cd "$WORK_DIR"

# Always pass --model-dir when the pack exists on disk; kaeru-ime honours active_model="none"
# lazily inside ResidentEngine::Disabled so toggling AI back on in Settings works live without restart.
ARGS=(ibus --lexicon-dir "$LEX_DIR")
if [[ -n "$V2_MODEL_DIR" && -f "$V2_MODEL_DIR/explorer.k3" && -f "$V2_MODEL_DIR/charlm.kclm" ]]; then
  ARGS+=(--model-dir "$V2_MODEL_DIR")
fi

exec "$BIN" "${ARGS[@]}"
