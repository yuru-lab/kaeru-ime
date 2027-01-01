#!/usr/bin/env bash
# Download the official Kaeru v2 Pure Rust neural model pack from Hugging Face.
#
# Official Kaeru v2 model pack (Apache-2.0 / CC-BY-SA-4.0 / BSD-3-Clause; see THIRD_PARTY_NOTICES.md):
#   kaeru-v2-20m (explorer.k3 1.47 MiB + charlm.kclm 18.39 MiB + neural lexicons, ~98.1 MiB compressed)
#
# Usage:
#   ./scripts/release/download-model.sh [DEST_DIR]
set -euo pipefail

case "${1:-}" in
  v2|kaeru-v2-20m|default)
    shift
    ;;
  small|medium|large)
    echo "ERROR: legacy v0.3 model tier '${1}' was removed in v0.4.0. Run without a tier name (or with 'kaeru-v2-20m') to download the Pure Rust v2 pack." >&2
    exit 2
    ;;
esac

if [[ "$(uname -s)" == "Darwin" ]]; then
  DATA_HOME="$HOME/Library/Application Support/kaeru-ime"
else
  DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}/kaeru-ime"
fi

HF_REPO="${KAERU_HF_REPO:-Yurup/kaeru-models-v2}"
HF_REV="${KAERU_HF_REV:-8807fcceccfba83110e106421c2127c7d380d7a9}"
PACK_URL="${KAERU_MODEL_URL:-https://huggingface.co/${HF_REPO}/resolve/${HF_REV}/kaeru-v2-20m/kaeru-v2-20m-pack.tar.gz}"
EXPECTED_SHA256="aab5f981995f04399ad4e8b7a26ef225d6c5517ceac747ca8cce3293f243d1ce"
DEST_DIR="${1:-$DATA_HOME/models/kaeru-v2-20m}"

mkdir -p "$(dirname "$DEST_DIR")"
STAGE="$(mktemp -d "$(dirname "$DEST_DIR")/.kaeru-v2-download.XXXXXX")"
trap 'rm -rf "$STAGE"' EXIT

ARCHIVE="$STAGE/kaeru-v2-20m-pack.tar.gz"
EXTRACT="$STAGE/extract"
mkdir -p "$EXTRACT"

echo "Downloading Kaeru v2 (kaeru-v2-20m, Pure Rust neural pack, ~98.1 MiB compressed / ~288 MiB unpacked)..."
echo "  License: Apache-2.0 / CC-BY-SA-4.0 / BSD-3-Clause (see THIRD_PARTY_NOTICES.md)"
echo "  URL:     $PACK_URL"
echo "  Dest:    $DEST_DIR"
echo ""

curl -fL --retry 3 --progress-bar "$PACK_URL" -o "$ARCHIVE"

if command -v sha256sum >/dev/null 2>&1; then
  ACTUAL_SHA256="$(sha256sum "$ARCHIVE" | awk '{print $1}')"
elif command -v shasum >/dev/null 2>&1; then
  ACTUAL_SHA256="$(shasum -a 256 "$ARCHIVE" | awk '{print $1}')"
else
  echo "ERROR: neither sha256sum nor shasum found to verify download integrity." >&2
  exit 1
fi

if [[ -z "${KAERU_MODEL_URL:-}" && "$ACTUAL_SHA256" != "$EXPECTED_SHA256" ]]; then
  echo "ERROR: SHA-256 mismatch for kaeru-v2-20m-pack.tar.gz" >&2
  echo "  expected: $EXPECTED_SHA256" >&2
  echo "  actual:   $ACTUAL_SHA256" >&2
  exit 1
fi

tar -xzf "$ARCHIVE" -C "$EXTRACT"
for f in explorer.k3 charlm.kclm words.klex bilingual_spare.klex reserve.klex; do
  if [[ ! -f "$EXTRACT/$f" ]]; then
    echo "ERROR: downloaded archive is missing required file: $f" >&2
    exit 1
  fi
done

mkdir -p "$DEST_DIR"
for f in explorer.k3 charlm.kclm words.klex bilingual_spare.klex reserve.klex; do
  mv -f "$EXTRACT/$f" "$DEST_DIR/$f"
done

echo "[OK] Kaeru v2 model pack saved to $DEST_DIR"
