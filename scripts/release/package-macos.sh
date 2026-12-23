#!/usr/bin/env bash
# Package macOS release archive (`dist/kaeru-ime-macos-<arch>.tar.gz`).
# Bundles ONLY permissive-licensed KaeruIME.app, install/uninstall/download scripts, and licenses.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
ARCH="$(uname -m)"
OUT_DIR="$ROOT/dist"
PKG_NAME="kaeru-ime-macos-${ARCH}"
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

# Always rebuild: build-macos.sh is where the macOS minimum-version check runs, so a stale
# dist/KaeruIME.app is never packaged unchecked (docs/rules/macos-minimum-version.md).
"$ROOT/platforms/macos/build-macos.sh" "$OUT_DIR"

# Apple notarizes only Developer ID builds. An ad-hoc package is for local testing.
if [[ "${KAERU_SIGN_IDENTITY:--}" != "-" ]]; then
  "$ROOT/scripts/release/notarize-macos.sh" "$OUT_DIR/KaeruIME.app"
fi

PACK_DIR="$STAGE/$PKG_NAME"
mkdir -p "$PACK_DIR/licenses" "$OUT_DIR"

cp -R "$OUT_DIR/KaeruIME.app" "$PACK_DIR/KaeruIME.app"
cp -f "$ROOT/platforms/macos/install-macos.sh" "$PACK_DIR/install.sh"
cp -f "$ROOT/platforms/macos/brew-update.sh" "$PACK_DIR/brew-update.sh"
chmod 644 "$PACK_DIR/brew-update.sh"
cp -f "$ROOT/platforms/macos/uninstall-macos.sh" "$PACK_DIR/uninstall.sh"
cp -f "$ROOT/scripts/release/download-model.sh" "$PACK_DIR/download-model.sh"
chmod 755 "$PACK_DIR/install.sh" "$PACK_DIR/uninstall.sh" "$PACK_DIR/download-model.sh"

cp -f "$ROOT/LICENSE" "$ROOT/THIRD_PARTY_NOTICES.md" "$PACK_DIR/"
cp -f "$ROOT/licenses/"* "$PACK_DIR/licenses/" 2>/dev/null || true

tar -C "$STAGE" -czf "$OUT_DIR/${PKG_NAME}.tar.gz" "$PKG_NAME"
if command -v shasum >/dev/null 2>&1; then
  (cd "$OUT_DIR" && shasum -a 256 "${PKG_NAME}.tar.gz" > "${PKG_NAME}.sha256")
else
  (cd "$OUT_DIR" && sha256sum "${PKG_NAME}.tar.gz" > "${PKG_NAME}.sha256")
fi
ls -lh "$OUT_DIR/${PKG_NAME}".*
