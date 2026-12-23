#!/usr/bin/env bash
# Build native macOS InputMethodKit bundle (`dist/KaeruIME.app`) and `dist/Kaeru Settings.app`.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
OUT_DIR="${1:-$ROOT/dist}"
APP_DIR="$OUT_DIR/KaeruIME.app"
SETTINGS_APP="$OUT_DIR/Kaeru Settings.app"
LLAMA_DIR="${KAERU_LLAMA_DIR:-$ROOT/.experiments/llama-build-v2/bin}"
[[ -f "$LLAMA_DIR/libllama.dylib" ]] || LLAMA_DIR="$ROOT/.experiments/llama-build/bin"
[[ -f "$LLAMA_DIR/libllama.dylib" ]] || LLAMA_DIR="$HOME/Library/Application Support/kaeru-ime/lib"
[[ -f "$LLAMA_DIR/libllama.dylib" ]] || LLAMA_DIR="$HOME/Library/Input Methods/KaeruIME.app/Contents/Frameworks"
LEX_DIR="${KAERU_LEXICON_DIR:-$ROOT/.experiments/v2-assets/lexicon}"
[[ -f "$LEX_DIR/vocab_trie.klex" ]] || LEX_DIR="$HOME/Library/Application Support/kaeru-ime/lexicon"
# Oldest macOS every shipped binary must launch on. Must match the cask's
# `depends_on macos: :sonoma` in scripts/release/generate-homebrew-cask.sh
# (rule: docs/rules/macos-minimum-version.md).
MACOS_MIN="14.0"
# Example: "Developer ID Application: Name (TEAMID1234)". "-" is an ad-hoc signature.
SIGN_IDENTITY="${KAERU_SIGN_IDENTITY:--}"
SIGN_TEAM=""
if [[ "$SIGN_IDENTITY" =~ ^Developer\ ID\ Application:\ .*\(([A-Z0-9]{10})\)$ ]]; then
  SIGN_TEAM="${BASH_REMATCH[1]}"
elif [[ "$SIGN_IDENTITY" != "-" ]]; then
  echo "KAERU_SIGN_IDENTITY is '$SIGN_IDENTITY'; expected 'Developer ID Application: Name (TEAMID1234)'. Copy the name from: security find-identity -v -p codesigning" >&2
  exit 1
fi

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "build-macos.sh must run on macOS (Darwin)." >&2
  exit 1
fi

# cargo, rustc and the cc crate read this; without it native code targets the build Mac's own macOS.
export MACOSX_DEPLOYMENT_TARGET="$MACOS_MIN"

if command -v cargo >/dev/null 2>&1; then
  echo "[macos] Building target/release/kaeru-ime..."
  (cd "$ROOT" && cargo build --release --bin kaeru-ime)
elif [[ ! -x "$ROOT/target/release/kaeru-ime" ]]; then
  echo "cargo not found and $ROOT/target/release/kaeru-ime is missing." >&2
  exit 1
fi

echo "[macos] Building KaeruIME.app bundle at $APP_DIR..."
rm -rf "$APP_DIR"
mkdir -p \
  "$APP_DIR/Contents/MacOS" \
  "$APP_DIR/Contents/Frameworks" \
  "$APP_DIR/Contents/Resources/data" \
  "$APP_DIR/Contents/Resources/licenses" \
  "$APP_DIR/Contents/Resources/ja.lproj" \
  "$APP_DIR/Contents/Resources/en.lproj"

# 1. Compile native Swift InputMethodKit host executable (native frosted-glass candidate panel & ghost overlay)
swiftc -O \
  -target "$(uname -m)-apple-macos${MACOS_MIN}" \
  -framework Carbon \
  -framework Cocoa \
  -framework InputMethodKit \
  "$ROOT/platforms/macos/KaeruIME/KaeruBridge.swift" \
  "$ROOT/platforms/macos/KaeruIME/KaeruCandidateWindow.swift" \
  "$ROOT/platforms/macos/KaeruIME/KaeruGhostOverlay.swift" \
  "$ROOT/platforms/macos/KaeruIME/KaeruInputController.swift" \
  "$ROOT/platforms/macos/KaeruIME/main.swift" \
  -o "$APP_DIR/Contents/MacOS/KaeruIME"

# 2. Bundle Rust core binary, launcher, Info.plist, data tables, and licenses
cp -f "$ROOT/target/release/kaeru-ime" "$APP_DIR/Contents/MacOS/kaeru-ime"
cp -f "$ROOT/platforms/macos/kaeru-macos-engine.sh" "$APP_DIR/Contents/MacOS/kaeru-macos-engine.sh"
chmod +x "$APP_DIR/Contents/MacOS/KaeruIME" "$APP_DIR/Contents/MacOS/kaeru-ime" "$APP_DIR/Contents/MacOS/kaeru-macos-engine.sh"

cp -f "$ROOT/platforms/macos/KaeruIME/Info.plist" "$APP_DIR/Contents/Info.plist"

if [[ -f "$LLAMA_DIR/libllama.dylib" ]]; then
  cp -a "$LLAMA_DIR"/libllama*.dylib "$LLAMA_DIR"/libggml*.dylib "$APP_DIR/Contents/Frameworks/" 2>/dev/null || true
  # Make bundled dylibs 100% self-contained via @loader_path so KaeruIME.app works on any Mac without build paths
  if command -v install_name_tool >/dev/null 2>&1; then
    for dylib in "$APP_DIR/Contents/Frameworks/"*.dylib; do
      [[ -L "$dylib" ]] && continue
      install_name_tool -add_rpath "@loader_path" "$dylib" >/dev/null 2>&1 || true
    done
  fi
fi

for f in symbols.tsv itaiji_variants.tsv extra_dict.tsv; do
  [[ -f "$ROOT/data/$f" ]] && cp -f "$ROOT/data/$f" "$APP_DIR/Contents/Resources/data/"
done
if [[ -f "$LEX_DIR/vocab_trie.klex" ]]; then
  mkdir -p "$APP_DIR/Contents/Resources/lexicon"
  for f in vocab_trie.klex kanji_readings.klex knowledge.kgraph english_freq.tsv english_bigram.tsv english_extra_freq.tsv english_extra_bigram.tsv english_typos.tsv; do
    [[ -f "$LEX_DIR/$f" ]] && cp -f "$LEX_DIR/$f" "$APP_DIR/Contents/Resources/lexicon/"
  done
fi

# 3. Generate Apple-standard 18x16pt monochrome alpha-cutout template icons (`kaeru-menu.tiff` for か,
#    `kaeru-menu-en.tiff` for A; @1x + @2x). Uses true CGContext `.destinationOut` glyph punchout so macOS
#    Menu Bar & Input Source Switcher Balloon render crisp `か` / `A` glyphs instead of a solid white square!
TMP_ICON_DIR="$(mktemp -d)"
swift - "$TMP_ICON_DIR" <<'SWIFT'
import Cocoa
import CoreGraphics

let outDir = CommandLine.arguments[1]

func renderTemplate(glyph: String, fontSize: CGFloat, yOffset: CGFloat, scale: Int, outPath: String) {
    let ptW: CGFloat = 18
    let ptH: CGFloat = 16
    let pxW = Int(ptW) * scale
    let pxH = Int(ptH) * scale

    guard let rep = NSBitmapImageRep(
        bitmapDataPlanes: nil,
        pixelsWide: pxW,
        pixelsHigh: pxH,
        bitsPerSample: 8,
        samplesPerPixel: 4,
        hasAlpha: true,
        isPlanar: false,
        colorSpaceName: .calibratedRGB,
        bytesPerRow: 0,
        bitsPerPixel: 0
    ), let glyphRep = NSBitmapImageRep(
        bitmapDataPlanes: nil,
        pixelsWide: pxW,
        pixelsHigh: pxH,
        bitsPerSample: 8,
        samplesPerPixel: 4,
        hasAlpha: true,
        isPlanar: false,
        colorSpaceName: .calibratedRGB,
        bytesPerRow: 0,
        bitsPerPixel: 0
    ) else { exit(1) }
    rep.size = NSSize(width: ptW, height: ptH)
    glyphRep.size = NSSize(width: ptW, height: ptH)

    // Render glyph onto offscreen alpha bitmap
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: glyphRep)
    let font = NSFont(name: "HiraginoSans-W6", size: fontSize) ?? NSFont.boldSystemFont(ofSize: fontSize)
    let str = NSAttributedString(string: glyph, attributes: [
        .font: font,
        .foregroundColor: NSColor.black,
    ])
    let sz = str.size()
    let drawPoint = NSPoint(x: (ptW - sz.width) / 2.0, y: (ptH - sz.height) / 2.0 + yOffset)
    str.draw(at: drawPoint)
    NSGraphicsContext.restoreGraphicsState()

    // Draw solid black rounded badge and punch out glyph alpha using `.destinationOut`
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
    let ctx = NSGraphicsContext.current!.cgContext
    let badgeRect = CGRect(x: 0.5, y: 0.5, width: ptW - 1.0, height: ptH - 1.0)
    let path = CGPath(roundedRect: badgeRect, cornerWidth: 3.5, cornerHeight: 3.5, transform: nil)
    ctx.setFillColor(NSColor.black.cgColor)
    ctx.addPath(path)
    ctx.fillPath()
    ctx.setBlendMode(.destinationOut)
    if let cgGlyph = glyphRep.cgImage {
        ctx.draw(cgGlyph, in: CGRect(x: 0, y: 0, width: ptW, height: ptH))
    }
    NSGraphicsContext.restoreGraphicsState()

    guard let png = rep.representation(using: .png, properties: [:]) else { exit(1) }
    try! png.write(to: URL(fileURLWithPath: outPath))
}

renderTemplate(glyph: "か", fontSize: 11.5, yOffset: -0.5, scale: 1, outPath: outDir + "/ja_1x.png")
renderTemplate(glyph: "か", fontSize: 11.5, yOffset: -0.5, scale: 2, outPath: outDir + "/ja_2x.png")
renderTemplate(glyph: "A",  fontSize: 12.0, yOffset: -0.5, scale: 1, outPath: outDir + "/en_1x.png")
renderTemplate(glyph: "A",  fontSize: 12.0, yOffset: -0.5, scale: 2, outPath: outDir + "/en_2x.png")
SWIFT
if command -v tiffutil >/dev/null 2>&1; then
  tiffutil -cathidpicheck "$TMP_ICON_DIR/ja_1x.png" "$TMP_ICON_DIR/ja_2x.png" \
    -out "$APP_DIR/Contents/Resources/kaeru-menu.tiff" >/dev/null 2>&1
  tiffutil -cathidpicheck "$TMP_ICON_DIR/en_1x.png" "$TMP_ICON_DIR/en_2x.png" \
    -out "$APP_DIR/Contents/Resources/kaeru-menu-en.tiff" >/dev/null 2>&1
else
  cp -f "$TMP_ICON_DIR/ja_1x.png" "$APP_DIR/Contents/Resources/kaeru-menu.tiff"
  cp -f "$TMP_ICON_DIR/en_1x.png" "$APP_DIR/Contents/Resources/kaeru-menu-en.tiff"
fi
rm -rf "$TMP_ICON_DIR"

# 4. Localized names: both modes are `Kaeru` and the か / A icons tell them apart.
#    Both are listed under Japanese in Add Input Source.
cat > "$APP_DIR/Contents/Resources/ja.lproj/InfoPlist.strings" <<'EOF'
CFBundleName = "Kaeru";
CFBundleDisplayName = "Kaeru";
"com.apple.inputmethod.Japanese" = "Kaeru";
"com.apple.inputmethod.Roman" = "Kaeru";
"dev.kaeru.inputmethod.KaeruIME.Hiragana" = "Kaeru";
"dev.kaeru.inputmethod.KaeruIME.Roman" = "Kaeru";
EOF
cat > "$APP_DIR/Contents/Resources/en.lproj/InfoPlist.strings" <<'EOF'
CFBundleName = "Kaeru";
CFBundleDisplayName = "Kaeru";
"com.apple.inputmethod.Japanese" = "Kaeru";
"com.apple.inputmethod.Roman" = "Kaeru";
"dev.kaeru.inputmethod.KaeruIME.Hiragana" = "Kaeru";
"dev.kaeru.inputmethod.KaeruIME.Roman" = "Kaeru";
EOF

cp -f "$ROOT/LICENSE" "$ROOT/THIRD_PARTY_NOTICES.md" "$APP_DIR/Contents/Resources/"
cp -f "$ROOT/licenses/"* "$APP_DIR/Contents/Resources/licenses/" 2>/dev/null || true

CHECK_PATHS=("$APP_DIR")

# 5. Build standalone `Kaeru Settings.app` bundle (and embed inside KaeruIME.app/Contents/Resources/) if kaeru-settings exists
if [[ -x "$ROOT/target/release/kaeru-settings" ]]; then
  echo "[macos] Packaging Kaeru Settings.app..."
  CHECK_PATHS+=("$SETTINGS_APP")
  rm -rf "$SETTINGS_APP"
  mkdir -p "$SETTINGS_APP/Contents/MacOS" "$SETTINGS_APP/Contents/Resources"
  cp -f "$ROOT/target/release/kaeru-settings" "$SETTINGS_APP/Contents/MacOS/kaeru-settings"
  chmod +x "$SETTINGS_APP/Contents/MacOS/kaeru-settings"
  if [[ -f "$ROOT/apps/kaeru-settings/src-tauri/icons/icon.icns" ]]; then
    cp -f "$ROOT/apps/kaeru-settings/src-tauri/icons/icon.icns" "$SETTINGS_APP/Contents/Resources/icon.icns"
  elif [[ -f "$ROOT/apps/kaeru-settings/src-tauri/icons/icon.png" ]]; then
    cp -f "$ROOT/apps/kaeru-settings/src-tauri/icons/icon.png" "$SETTINGS_APP/Contents/Resources/icon.png"
  fi
  cat > "$SETTINGS_APP/Contents/Info.plist" <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>ja</string>
    <key>CFBundleExecutable</key>
    <string>kaeru-settings</string>
    <key>CFBundleIdentifier</key>
    <string>dev.kaeru.ime.settings</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>Kaeru Settings</string>
    <key>CFBundleDisplayName</key>
    <string>Kaeru IME 設定</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>0.3.1</string>
    <key>CFBundleVersion</key>
    <string>12</string>
    <key>CFBundleIconFile</key>
    <string>icon.icns</string>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
EOF
  cp -R "$SETTINGS_APP" "$APP_DIR/Contents/Resources/Kaeru Settings.app"
  cp -f "$ROOT/target/release/kaeru-settings" "$APP_DIR/Contents/MacOS/kaeru-settings"
  chmod +x "$APP_DIR/Contents/MacOS/kaeru-settings"
fi

# 6. Refuse to ship a binary that dyld would not launch on the declared minimum macOS (issue #4)
echo "[macos] Checking that every Mach-O targets macOS $MACOS_MIN or older..."
CHECK_RC=0
python3 "$ROOT/platforms/macos/check-macos-min.py" "$MACOS_MIN" "${CHECK_PATHS[@]}" || CHECK_RC=$?
if [[ "$CHECK_RC" -ne 0 && "$CHECK_RC" -ne 1 ]]; then
  echo "[macos] Stopped before signing KaeruIME.app: check-macos-min.py could not run (exit $CHECK_RC; expected 0 or 1). See its message above; exit 127 means python3 is missing (install the Xcode Command Line Tools)." >&2
  exit 1
fi
if [[ "$CHECK_RC" -eq 1 ]]; then
  cat >&2 <<EOF
[macos] Stopped before signing KaeruIME.app: this bundle would install but never start on macOS $MACOS_MIN.
  - libllama*/libggml* listed (copied from $LLAMA_DIR): rebuild llama.cpp with
      cmake ... -DCMAKE_OSX_DEPLOYMENT_TARGET=$MACOS_MIN
    and rerun with KAERU_LLAMA_DIR=<that build>/bin.
  - kaeru-ime / kaeru-settings listed: the build in target/release is stale; run
      cargo clean --release -p kaeru-ime -p kaeru-settings
      MACOSX_DEPLOYMENT_TARGET=$MACOS_MIN cargo build --release --workspace
    and rerun this script.
  - KaeruIME listed: it was compiled above with -target $(uname -m)-apple-macos$MACOS_MIN, so the
    swiftc in use did not honour -target (check: xcrun swiftc --version).
EOF
  exit 1
fi

# 7. Sign from the inside out. The Keychain identifies an app by its designated requirement, so the
#    engine and Settings share one: either can use the vault key the other created, also after an
#    upgrade (docs/models/personal-vault.md). An ad-hoc signature cannot express that.
SIGN_OPTS=(--force --sign "$SIGN_IDENTITY")
VAULT_OPTS=()
if [[ "$SIGN_IDENTITY" == "-" ]]; then
  echo "[macos] WARNING: ad-hoc signature. The engine cannot read settings saved by Kaeru Settings. Set KAERU_SIGN_IDENTITY to a Developer ID Application certificate to fix this." >&2
else
  SIGN_OPTS+=(--options runtime --timestamp)
  # The two fields are Apple's markers for Developer ID, so a development certificate does not match.
  VAULT_OPTS=("-r=designated => anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"$SIGN_TEAM\" and (identifier \"dev.kaeru.ime.engine\" or identifier \"dev.kaeru.ime.settings\")")
fi
# `kaeru.sh install` installs whatever dist/ holds, so never leave a partly signed bundle there.
discard() {
  rm -rf "$APP_DIR" "$SETTINGS_APP"
  exit 1
}
sign() {
  codesign "${SIGN_OPTS[@]}" "$@" || {
    echo "[macos] codesign failed for ${*: -1} with identity '$SIGN_IDENTITY'. See its message above. errSecInternalComponent means the login keychain is locked or denied access: run this in Terminal on the Mac's desktop, not over SSH." >&2
    discard
  }
}
echo "[macos] Signing with identity '$SIGN_IDENTITY'..."
for f in "$APP_DIR/Contents/Frameworks/"*.dylib; do
  [[ -f "$f" && ! -L "$f" ]] && sign "$f"
done
sign "$APP_DIR/Contents/MacOS/kaeru-macos-engine.sh"
sign -i dev.kaeru.ime.engine ${VAULT_OPTS[@]+"${VAULT_OPTS[@]}"} "$APP_DIR/Contents/MacOS/kaeru-ime"
if [[ -d "$APP_DIR/Contents/Resources/Kaeru Settings.app" ]]; then
  for f in "$APP_DIR/Contents/MacOS/kaeru-settings" "$APP_DIR/Contents/Resources/Kaeru Settings.app" "$SETTINGS_APP"; do
    sign -i dev.kaeru.ime.settings ${VAULT_OPTS[@]+"${VAULT_OPTS[@]}"} "$f"
  done
fi
sign "$APP_DIR"
codesign --verify --deep --strict "$APP_DIR" || {
  echo "[macos] The signed bundle did not verify (expected a valid signature on every nested file). See the message above, then rebuild." >&2
  discard
}

echo "[OK] Built $APP_DIR"
