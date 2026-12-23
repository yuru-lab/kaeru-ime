#!/usr/bin/env bash
# Generate a Homebrew Cask (`kaeru-ime.rb`) from built macOS release archive(s).
# Publish the generated file to `yuru-lab/homebrew-tap` at `Casks/kaeru-ime.rb` so macOS users can run:
#   brew install --cask yuru-lab/tap/kaeru-ime
set -euo pipefail

VERSION="${1:-0.3.0}"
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
cat > "$OUT_FILE" <<EOF
cask "kaeru-ime" do
  arch arm: "arm64"

  version "${VERSION}"
  sha256 arm: "${ARM_SHA}"

  url "https://github.com/${REPO}/releases/download/v#{version}/kaeru-ime-macos-#{arch}.tar.gz"
  name "Kaeru IME"
  desc "Local-first Japanese/Bilingual AI IME written in Pure Rust"
  homepage "https://github.com/${REPO}"

  depends_on macos: :sonoma

  installer script: {
    executable: "#{staged_path}/kaeru-ime-macos-#{arch}/install.sh",
    args:       ["--homebrew", "#{version}", "${ARM_SHA}"],
    sudo:       false,
  }

  uninstall script: {
    executable: "#{staged_path}/kaeru-ime-macos-#{arch}/uninstall.sh",
    args:       ["--homebrew", "#{version}", "${ARM_SHA}"],
    sudo:       false,
  }

  zap trash: [
    "~/Library/Application Support/kaeru-ime",
  ]

  caveats <<~EOS
    Kaeru IME has been installed to ~/Library/Input Methods/KaeruIME.app
    and Kaeru Settings to ~/Applications/Kaeru Settings.app.

    If Kaeru does not appear immediately in your Menu Bar input sources:
      System Settings -> Keyboard -> Text Input -> Input Sources -> Edit... -> '+' -> Japanese -> Kaeru IME
  EOS
end
EOF

echo "[OK] Generated Homebrew Cask: $OUT_FILE (version=${VERSION}, arm64 sha256=${ARM_SHA})"
