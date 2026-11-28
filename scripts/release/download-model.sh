#!/usr/bin/env bash
# Download the default local neural conversion model (zenz-v3.2-small Q5_K_M GGUF)
# directly from Hugging Face.
#
# Model License: CC-BY-SA 4.0 (Keita Miwa / Miwa-Keita/zenz-v3.2-small-gguf)
# Derived from ku-nlp/gpt2-small-japanese-char (CC-BY-SA 4.0) and Miwa-Keita/zenz-v2.5-dataset.
# Downloaded separately so Kaeru IME binaries & lexicon packs remain 100% permissive-licensed.
set -euo pipefail

MODEL_URL="https://huggingface.co/Miwa-Keita/zenz-v3.2-small-gguf/resolve/main/ggml-model-Q5_K_M.gguf"
DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}/kaeru-ime"
DEST="${1:-$DATA_HOME/models/ggml-model-Q5_K_M.gguf}"

mkdir -p "$(dirname "$DEST")"

echo "Downloading zenz-v3.2-small Q5_K_M (~70.5 MB) from Hugging Face..."
echo "  URL:     $MODEL_URL"
echo "  License: CC-BY-SA 4.0 (Keita Miwa, https://huggingface.co/Miwa-Keita/zenz-v3.2-small-gguf)"
echo "  Dest:    $DEST"
echo ""

curl -fL --retry 3 --progress-bar "$MODEL_URL" -o "${DEST}.part"
mv -f "${DEST}.part" "$DEST"
echo "[OK] Model saved to $DEST"
