#!/usr/bin/env bash
# Generate a Homebrew Cask (`kaeru-ime.rb`) from built macOS release archive(s).
# Publish the generated file to `yuru-lab/homebrew-tap` at `Casks/kaeru-ime.rb` so macOS users can run:
#   brew install --cask yuru-lab/tap/kaeru-ime
set -euo pipefail

VERSION="${1:-0.3.3}"
REPO="${2:-yuru-lab/kaeru-ime}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
OUT_FILE="${3:-$ROOT/release/kaeru-ime.rb}"

ARM_SHA="REPLACE_WITH_ARM64_SHA256"
if [[ $# -ge 4 ]]; then
  ARM_SHA="$4"
  if [[ ! "$ARM_SHA" =~ ^[0-9a-f]{64}$ ]]; then
    echo "Expected 64 lowercase hex digits for the macOS archive SHA-256. Verify the release assets." >&2
    exit 1
  fi
elif [[ -f "$ROOT/release/kaeru-ime-macos-arm64.sha256" ]]; then
  ARM_SHA="$(awk '{print $1}' "$ROOT/release/kaeru-ime-macos-arm64.sha256" | tr -d '\r\n')"
elif [[ -f "$ROOT/dist/kaeru-ime-macos-arm64.sha256" ]]; then
  ARM_SHA="$(awk '{print $1}' "$ROOT/dist/kaeru-ime-macos-arm64.sha256" | tr -d '\r\n')"
fi

mkdir -p "$(dirname "$OUT_FILE")"
[[ "$VERSION" =~ ^[0-9]+[.][0-9]+[.][0-9]+$ && "$REPO" =~ ^[a-zA-Z0-9_.-]+/[a-zA-Z0-9_.-]+$ &&
   ( "$ARM_SHA" =~ ^[a-f0-9]{64}$ || "$ARM_SHA" == REPLACE_WITH_ARM64_SHA256 ) ]] || {
  echo "Invalid Cask version, repository or checksum. Verify the release inputs." >&2
  exit 1
}
sed -e "s|@VERSION@|$VERSION|g" -e "s|@REPO@|$REPO|g" -e "s|@ARM_SHA@|$ARM_SHA|g" \
  "$ROOT/scripts/release/kaeru-ime.rb.in" > "$OUT_FILE"

echo "[OK] Generated Homebrew Cask: $OUT_FILE (version=${VERSION}, arm64 sha256=${ARM_SHA})"
