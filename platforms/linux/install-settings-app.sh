#!/usr/bin/env bash
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
BIN="$ROOT/target/release/kaeru-settings"
[[ -x "$BIN" ]] || BIN="$HERE/bin/kaeru-settings"
ICON_SRC="$ROOT/apps/kaeru-settings/src-tauri/icons/icon.png"
DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
DESKTOP_DIR="$DATA_HOME/applications"
ICON_DIR="$DATA_HOME/icons/hicolor/256x256/apps"
DESKTOP_FILE="$DESKTOP_DIR/kaeru-settings.desktop"

if [[ ! -x "$BIN" ]]; then
  echo "kaeru-settings release binary not found: $BIN" >&2
  echo "Build it first with: (cd $ROOT/apps/kaeru-settings && npm ci && npm run build) && cargo build --release -p kaeru-settings" >&2
  exit 1
fi

mkdir -p "$DESKTOP_DIR" "$ICON_DIR"
if [[ -f "$ICON_SRC" ]]; then
  cp -f "$ICON_SRC" "$ICON_DIR/kaeru-settings.png"
fi

cat > "$DESKTOP_FILE" <<EOF
[Desktop Entry]
Type=Application
Name=Kaeru IME 設定
Comment=Kaeru Japanese/Bilingual AI IME Settings, Dictionary & Proofreading
Exec=$BIN
Icon=kaeru-settings
StartupWMClass=kaeru-settings
Terminal=false
Categories=Settings;
Keywords=IME;Japanese;Kaeru;
EOF

if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -f -t "$DATA_HOME/icons/hicolor" 2>/dev/null || true
fi
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$DESKTOP_DIR" 2>/dev/null || true
fi

echo "Installed GNOME launcher & hicolor icon: $DESKTOP_FILE"
