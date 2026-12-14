#!/usr/bin/env bash
# Download a local neural conversion model GGUF for Kaeru IME from Hugging Face.
#
# Official Kaeru 3-tier model lineup (CC-BY-SA 4.0):
#   large   (Kaeru Large  ★★★ / 97.7M / Q5_K_M ~67.3 MiB) — Flagship accuracy (default)
#   medium  (Kaeru Medium ★★☆ / 55.9M / Q5_K_M ~40.0 MiB) — Balanced speed & accuracy
#   small   (Kaeru Small  ★☆☆ / 33.6M / Q4_K_M ~22.0 MiB) — Ultra-light & fastest
#   zenz    (zenz-v3.2-small  / ~90M  / Q5_K_M ~70.5 MiB) — Upstream CC-BY-SA fallback
#
# Usage:
#   ./scripts/release/download-model.sh [large|medium|small|zenz] [DEST_PATH]
set -euo pipefail

TIER="${1:-large}"
if [[ "$(uname -s)" == "Darwin" ]]; then
  DATA_HOME="$HOME/Library/Application Support/kaeru-ime"
else
  DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}/kaeru-ime"
fi
HF_REPO="${KAERU_HF_REPO:-Yurup/kaeru-models}"

case "$TIER" in
  large|kaeru-large|tonosama|kaeru-tonosama)
    FILE="kaeru-large-Q5_K_M.gguf"
    MODEL_URL="https://huggingface.co/${HF_REPO}/resolve/main/${FILE}"
    LABEL="Kaeru Large (kaeru-large Q5_K_M, ~67.3 MiB)"
    LICENSE="CC-BY-SA 4.0 (Kaeru IME)"
    ;;
  medium|kaeru-medium|amagaeru|kaeru-amagaeru)
    FILE="kaeru-medium-Q5_K_M.gguf"
    MODEL_URL="https://huggingface.co/${HF_REPO}/resolve/main/${FILE}"
    LABEL="Kaeru Medium (kaeru-medium Q5_K_M, ~40.0 MiB)"
    LICENSE="CC-BY-SA 4.0 (Kaeru IME)"
    ;;
  small|kaeru-small|otama|otamajakushi|kaeru-otama)
    FILE="kaeru-small-Q4_K_M.gguf"
    MODEL_URL="https://huggingface.co/${HF_REPO}/resolve/main/${FILE}"
    LABEL="Kaeru Small (kaeru-small Q4_K_M, ~22.0 MiB)"
    LICENSE="CC-BY-SA 4.0 (Kaeru IME)"
    ;;
  zenz)
    FILE="ggml-model-Q5_K_M.gguf"
    MODEL_URL="https://huggingface.co/Miwa-Keita/zenz-v3.2-small-gguf/resolve/main/ggml-model-Q5_K_M.gguf"
    LABEL="zenz-v3.2-small Q5_K_M (~70.5 MiB)"
    LICENSE="CC-BY-SA 4.0 (Keita Miwa)"
    ;;
  *)
    echo "Usage: $0 [large|medium|small|zenz] [DEST_PATH]" >&2
    exit 1
    ;;
esac

DEST="${2:-$DATA_HOME/models/$FILE}"
mkdir -p "$(dirname "$DEST")"

echo "Downloading ${LABEL}..."
echo "  URL:     $MODEL_URL"
echo "  License: $LICENSE"
echo "  Dest:    $DEST"
echo ""

curl -fL --retry 3 --progress-bar "$MODEL_URL" -o "${DEST}.part"
mv -f "${DEST}.part" "$DEST"
echo "[OK] Model saved to $DEST"
