#!/usr/bin/env bash
# Package Linux x64 release archive (`dist/kaeru-ime-linux-x64.tar.gz`).
# Bundles ONLY permissive-licensed binaries, data/*.tsv, libllama.so (MIT), and scripts.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
LLAMA_DIR="${1:-$ROOT/.experiments/llama-build-v2/bin}"
[[ -f "$LLAMA_DIR/libllama.so" ]] || LLAMA_DIR="$ROOT/.experiments/llama-build/bin"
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
cp -f "$ROOT/data/symbols.tsv" "$ROOT/data/itaiji_variants.tsv" "$ROOT/data/modern_extra_dict.tsv" "$PACK_DIR/data/"

cp -f "$ROOT/platforms/linux/kaeru-ibus.sh" "$PACK_DIR/kaeru-ibus.sh"
cp -f "$ROOT/platforms/linux/install-ibus.sh" "$PACK_DIR/install.sh"
cp -f "$ROOT/platforms/linux/uninstall-ibus.sh" "$PACK_DIR/uninstall.sh"
cp -f "$ROOT/scripts/release/download-model.sh" "$PACK_DIR/download-model.sh"
if [[ -f "$ROOT/apps/kaeru-settings/src-tauri/icons/icon.png" ]]; then
  cp -f "$ROOT/apps/kaeru-settings/src-tauri/icons/icon.png" "$PACK_DIR/kaeru-settings.png"
fi
chmod +x "$PACK_DIR/kaeru-ibus.sh" "$PACK_DIR/install.sh" "$PACK_DIR/uninstall.sh" "$PACK_DIR/download-model.sh"

cp -f "$ROOT/LICENSE" "$ROOT/THIRD_PARTY_NOTICES.md" "$PACK_DIR/"
cp -f "$ROOT/licenses/llama.cpp-LICENSE.txt" "$PACK_DIR/licenses/"

tar -C "$STAGE" -czf "$OUT_DIR/kaeru-ime-linux-x64.tar.gz" kaeru-ime-linux-x64
(cd "$OUT_DIR" && sha256sum kaeru-ime-linux-x64.tar.gz > kaeru-ime-linux-x64.sha256)
ls -lh "$OUT_DIR"/kaeru-ime-linux-x64.*
