#!/usr/bin/env bash
set -euo pipefail

NO_SYSTEM_IBUS=0
for arg in "$@"; do
  [[ "$arg" == "--no-system-ibus" ]] && NO_SYSTEM_IBUS=1
done

DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
INSTALL_DIR="$DATA_HOME/kaeru-ime"
DESKTOP_FILE="$DATA_HOME/applications/kaeru-settings.desktop"
ICON_FILE="$DATA_HOME/icons/hicolor/256x256/apps/kaeru-settings.png"
COMP_XML="/usr/share/ibus/component/kaeru-ime.xml"

if [[ "$NO_SYSTEM_IBUS" == "0" ]]; then
  echo "[1/3] Removing ('ibus', 'kaeru-ime') from GNOME Input Sources..."
  if command -v gsettings >/dev/null 2>&1; then
    CURRENT="$(gsettings get org.gnome.desktop.input-sources sources)"
    if [[ "$CURRENT" == *"'kaeru-ime'"* ]]; then
      NEW_SOURCES="$(python3 - "$CURRENT" <<'PY'
import ast, sys
sources = [s for s in ast.literal_eval(sys.argv[1]) if s != ("ibus", "kaeru-ime")]
if not sources:
    sources = [("xkb", "jp")]
print(repr(sources))
PY
)"
      gsettings set org.gnome.desktop.input-sources sources "$NEW_SOURCES"
    fi
  fi

  echo "[2/3] Removing $COMP_XML & stopping kaeru-ime ibus..."
  [[ -f "$COMP_XML" ]] && sudo rm -f "$COMP_XML"
  pkill -f "kaeru-ime ibus" || true
  ibus write-cache || true
  command -v ibus >/dev/null 2>&1 && ibus restart || true
fi

echo "[3/3] Removing installed files in $INSTALL_DIR and desktop launcher..."
rm -rf "$INSTALL_DIR"
rm -f "$DESKTOP_FILE" "$ICON_FILE"
echo "[OK] Uninstalled Kaeru IME cleanly."
