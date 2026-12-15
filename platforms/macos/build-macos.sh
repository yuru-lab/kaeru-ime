#!/usr/bin/env bash
# Build native macOS InputMethodKit bundle (`dist/KaeruIME.app`).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
OUT_DIR="${1:-$ROOT/dist}"
APP_DIR="$OUT_DIR/KaeruIME.app"
LLAMA_DIR="${KAERU_LLAMA_DIR:-$ROOT/.experiments/llama-build-v2/bin}"
[[ -f "$LLAMA_DIR/libllama.dylib" ]] || LLAMA_DIR="$ROOT/.experiments/llama-build/bin"

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "build-macos.sh must run on macOS (Darwin)." >&2
  exit 1
fi

if [[ ! -x "$ROOT/target/release/kaeru-ime" ]]; then
  echo "[macos] Building target/release/kaeru-ime..."
  (cd "$ROOT" && cargo build --release --bin kaeru-ime)
fi

echo "[macos] Building KaeruIME.app bundle at $APP_DIR..."
rm -rf "$APP_DIR"
mkdir -p \
  "$APP_DIR/Contents/MacOS" \
  "$APP_DIR/Contents/Frameworks" \
  "$APP_DIR/Contents/Resources/data" \
  "$APP_DIR/Contents/Resources/licenses"

# 1. Compile native Swift InputMethodKit host executable
swiftc -O \
  -framework Cocoa \
  -framework InputMethodKit \
  "$ROOT/platforms/macos/KaeruIME/KaeruBridge.swift" \
  "$ROOT/platforms/macos/KaeruIME/CandidatePanel.swift" \
  "$ROOT/platforms/macos/KaeruIME/KaeruInputController.swift" \
  "$ROOT/platforms/macos/KaeruIME/main.swift" \
  -o "$APP_DIR/Contents/MacOS/KaeruIME"

# 2. Bundle Rust core binary, launcher, Info.plist, data tables, and icon
cp -f "$ROOT/target/release/kaeru-ime" "$APP_DIR/Contents/MacOS/kaeru-ime"
cp -f "$ROOT/platforms/macos/kaeru-macos-engine.sh" "$APP_DIR/Contents/MacOS/kaeru-macos-engine.sh"
chmod +x "$APP_DIR/Contents/MacOS/KaeruIME" "$APP_DIR/Contents/MacOS/kaeru-ime" "$APP_DIR/Contents/MacOS/kaeru-macos-engine.sh"

if [[ -x "$ROOT/target/release/kaeru-settings" ]]; then
  cp -f "$ROOT/target/release/kaeru-settings" "$APP_DIR/Contents/MacOS/kaeru-settings"
  chmod +x "$APP_DIR/Contents/MacOS/kaeru-settings"
fi

cp -f "$ROOT/platforms/macos/KaeruIME/Info.plist" "$APP_DIR/Contents/Info.plist"

if [[ -f "$LLAMA_DIR/libllama.dylib" ]]; then
  cp -a "$LLAMA_DIR"/libllama*.dylib "$LLAMA_DIR"/libggml*.dylib "$APP_DIR/Contents/Frameworks/" 2>/dev/null || true
fi

for f in symbols.tsv itaiji_variants.tsv extra_dict.tsv; do
  [[ -f "$ROOT/data/$f" ]] && cp -f "$ROOT/data/$f" "$APP_DIR/Contents/Resources/data/"
done
if [[ -f "$ROOT/apps/kaeru-settings/src-tauri/icons/icon.png" ]]; then
  # macOS Input Menu renders menu icons at their native point size; create a crisp 16x16pt (@1x 16px + @2x 32px) TIFF!
  TMP_ICON_DIR="$(mktemp -d)"
  sips -z 16 16 "$ROOT/apps/kaeru-settings/src-tauri/icons/icon.png" --out "$TMP_ICON_DIR/icon_16.png" >/dev/null 2>&1
  sips -z 32 32 "$ROOT/apps/kaeru-settings/src-tauri/icons/icon.png" --out "$TMP_ICON_DIR/icon_32.png" >/dev/null 2>&1
  sips -s dpiWidth 72 -s dpiHeight 72 "$TMP_ICON_DIR/icon_16.png" >/dev/null 2>&1
  sips -s dpiWidth 144 -s dpiHeight 144 "$TMP_ICON_DIR/icon_32.png" >/dev/null 2>&1
  if command -v tiffutil >/dev/null 2>&1; then
    tiffutil -cathidpicheck "$TMP_ICON_DIR/icon_16.png" "$TMP_ICON_DIR/icon_32.png" \
      -out "$APP_DIR/Contents/Resources/kaeru-menu.tiff" >/dev/null 2>&1
  else
    cp -f "$TMP_ICON_DIR/icon_16.png" "$APP_DIR/Contents/Resources/kaeru-menu.tiff"
  fi
  rm -rf "$TMP_ICON_DIR"
fi

# Localized input-mode display names so macOS Input Menu shows "Kaeru IME (ひらがな)" instead of raw bundle IDs
mkdir -p "$APP_DIR/Contents/Resources/ja.lproj" "$APP_DIR/Contents/Resources/en.lproj"
cat > "$APP_DIR/Contents/Resources/ja.lproj/InfoPlist.strings" <<'EOF'
CFBundleName = "Kaeru IME";
CFBundleDisplayName = "Kaeru IME";
"dev.kaeru.inputmethod.KaeruIME.Hiragana" = "Kaeru IME (ひらがな)";
EOF
cat > "$APP_DIR/Contents/Resources/en.lproj/InfoPlist.strings" <<'EOF'
CFBundleName = "Kaeru IME";
CFBundleDisplayName = "Kaeru IME";
"dev.kaeru.inputmethod.KaeruIME.Hiragana" = "Kaeru IME (Hiragana)";
EOF
cp -f "$ROOT/LICENSE" "$ROOT/THIRD_PARTY_NOTICES.md" "$APP_DIR/Contents/Resources/"
cp -f "$ROOT/licenses/"* "$APP_DIR/Contents/Resources/licenses/" 2>/dev/null || true

# Ad-hoc sign so macOS InputMethodKit accepts the bundle locally without Gatekeeper errors
if command -v codesign >/dev/null 2>&1; then
  codesign --force --deep --sign - "$APP_DIR" >/dev/null 2>&1 || true
fi

echo "[OK] Built $APP_DIR"
