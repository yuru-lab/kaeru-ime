#!/usr/bin/env bash
# Download a local neural conversion model GGUF for Kaeru IME from Hugging Face.
#
# Official Kaeru 3-tier frog lineup (CC-BY-SA 4.0):
#   tonosama  (トノサマガエル ★★★ / 89M / Q5_K_M ~61 MB) — Flagship accuracy (default)
#   amagaeru  (アマガエル     ★★☆ / 48M / Q4_K_M ~28 MB) — Balanced & 2.2x faster
#   otama     (オタマジャクシ ★☆☆ / 29M / Q5_K_M ~21 MB) — Ultra-light & ~20ms latency
#   zenz      (zenz-v3.2-small       / 90M / Q5_K_M ~70 MB) — Upstream CC-BY-SA fallback
#
# Usage:
#   ./scripts/release/download-model.sh [tonosama|amagaeru|otama|zenz] [DEST_PATH]
set -euo pipefail

TIER="${1:-tonosama}"
DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}/kaeru-ime"
HF_REPO="${KAERU_HF_REPO:-Yurup/kaeru-models}"

case "$TIER" in
  tonosama|kaeru-tonosama)
    FILE="kaeru-tonosama-Q5_K_M.gguf"
    MODEL_URL="https://huggingface.co/${HF_REPO}/resolve/main/${FILE}"
    LABEL="トノサマガエル (kaeru-tonosama Q5_K_M, ~61 MB)"
    LICENSE="CC-BY-SA 4.0 (Kaeru IME)"
    ;;
  amagaeru|kaeru-amagaeru)
    FILE="kaeru-amagaeru-Q4_K_M.gguf"
    MODEL_URL="https://huggingface.co/${HF_REPO}/resolve/main/${FILE}"
    LABEL="アマガエル (kaeru-amagaeru Q4_K_M, ~28 MB)"
    LICENSE="CC-BY-SA 4.0 (Kaeru IME)"
    ;;
  otama|otamajakushi|kaeru-otama)
    FILE="kaeru-otama-Q5_K_M.gguf"
    MODEL_URL="https://huggingface.co/${HF_REPO}/resolve/main/${FILE}"
    LABEL="オタマジャクシ (kaeru-otama Q5_K_M, ~21 MB)"
    LICENSE="CC-BY-SA 4.0 (Kaeru IME)"
    ;;
  zenz)
    FILE="ggml-model-Q5_K_M.gguf"
    MODEL_URL="https://huggingface.co/Miwa-Keita/zenz-v3.2-small-gguf/resolve/main/ggml-model-Q5_K_M.gguf"
    LABEL="zenz-v3.2-small Q5_K_M (~70.5 MB)"
    LICENSE="CC-BY-SA 4.0 (Keita Miwa)"
    ;;
  *)
    echo "Usage: $0 [tonosama|amagaeru|otama|zenz] [DEST_PATH]" >&2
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
