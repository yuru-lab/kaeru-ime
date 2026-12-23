#!/usr/bin/env bash
# Package Linux x64 release archive (`dist/kaeru-ime-linux-x64.tar.gz`).
# Bundles ONLY permissive-licensed binaries, data/*.tsv, libllama.so (MIT), and scripts.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
LLAMA_DIR="${1:-${KAERU_LLAMA_DIR:-$ROOT/.experiments/llama-build-v2/bin}}"
[[ -f "$LLAMA_DIR/libllama.so" ]] || LLAMA_DIR="$ROOT/.experiments/llama-build/bin"
LEX_DIR="${2:-${KAERU_LEXICON_DIR:-$ROOT/.experiments/v2-assets/lexicon}}"
OUT_DIR="$ROOT/dist"
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

PACK_DIR="$STAGE/kaeru-ime-linux-x64"
mkdir -p "$PACK_DIR/bin" "$PACK_DIR/lib" "$PACK_DIR/data" "$PACK_DIR/licenses" "$OUT_DIR"

cp -f "$ROOT/target/release/kaeru-ime" "$PACK_DIR/bin/kaeru-ime"
if [[ -x "$ROOT/target/release/kaeru-settings" ]]; then
  cp -f "$ROOT/target/release/kaeru-settings" "$PACK_DIR/bin/kaeru-settings"
fi
cp -a "$LLAMA_DIR"/libllama.so* "$LLAMA_DIR"/libggml*.so* "$PACK_DIR/lib/"
cp -f "$ROOT/data/symbols.tsv" "$ROOT/data/itaiji_variants.tsv" "$ROOT/data/extra_dict.tsv" "$PACK_DIR/data/"

if [[ -f "$LEX_DIR/vocab_trie.klex" ]]; then
  mkdir -p "$PACK_DIR/lexicon"
  for f in vocab_trie.klex kanji_readings.klex knowledge.kgraph english_freq.tsv english_bigram.tsv english_extra_freq.tsv english_extra_bigram.tsv english_typos.tsv; do
    [[ -f "$LEX_DIR/$f" ]] && cp -f "$LEX_DIR/$f" "$PACK_DIR/lexicon/"
  done
fi

cp -f "$ROOT/platforms/linux/kaeru-ibus.sh" "$PACK_DIR/kaeru-ibus.sh"
cp -f "$ROOT/platforms/linux/install-ibus.sh" "$PACK_DIR/install.sh"
cp -f "$ROOT/platforms/linux/uninstall-ibus.sh" "$PACK_DIR/uninstall.sh"
cp -f "$ROOT/scripts/release/download-model.sh" "$PACK_DIR/download-model.sh"
if [[ -f "$ROOT/apps/kaeru-settings/src-tauri/icons/icon.png" ]]; then
  cp -f "$ROOT/apps/kaeru-settings/src-tauri/icons/icon.png" "$PACK_DIR/kaeru-settings.png"
fi
chmod +x "$PACK_DIR/kaeru-ibus.sh" "$PACK_DIR/install.sh" "$PACK_DIR/uninstall.sh" "$PACK_DIR/download-model.sh"

cp -f "$ROOT/LICENSE" "$ROOT/THIRD_PARTY_NOTICES.md" "$PACK_DIR/"
cp -f "$ROOT/licenses/"* "$PACK_DIR/licenses/"

# A build without the owner's pinned public key keeps the existing manual installation.
if [[ -x "$PACK_DIR/bin/kaeru-settings" ]] && version="$("$PACK_DIR/bin/kaeru-settings" --kaeru-archive-version 2>/dev/null)"; then
  printf '%s\n' "$version" > "$PACK_DIR/archive-version"
fi
tar -C "$STAGE" -czf "$OUT_DIR/kaeru-ime-linux-x64.tar.gz" kaeru-ime-linux-x64
(cd "$OUT_DIR" && sha256sum kaeru-ime-linux-x64.tar.gz > kaeru-ime-linux-x64.sha256)
ls -lh "$OUT_DIR"/kaeru-ime-linux-x64.*
