#!/usr/bin/env bash
# Zero-to-Ready Installer for Kaeru IME on Linux (IBus + Settings App)
# Supports both standalone Release tarball (`kaeru-ime-linux-x64.tar.gz`) and source repo layout.
# Pass `--no-system-ibus` for isolated sandbox testing without sudo / host IBus restart.
set -euo pipefail

NO_SYSTEM_IBUS=0
LEXICON_ARCHIVE=""
SKIP_MODEL_DOWNLOAD=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --no-system-ibus) NO_SYSTEM_IBUS=1; shift ;;
    --lexicon) LEXICON_ARCHIVE="$2"; shift 2 ;;
    --skip-model-download) SKIP_MODEL_DOWNLOAD=1; shift ;;
    *) echo "Unknown argument: $1" >&2; exit 2 ;;
  esac
done

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
INSTALL_DIR="$DATA_HOME/kaeru-ime"
LEX_DST="$INSTALL_DIR/lexicon"
MODEL_DST_DIR="$INSTALL_DIR/models/kaeru-v2-20m"

if [[ -x "$HERE/bin/kaeru-ime" ]]; then
  IS_RELEASE=1
  BIN_IME="$HERE/bin/kaeru-ime"
  BIN_SETTINGS="$HERE/bin/kaeru-settings"
  DATA_SRC="$HERE/data"
  LIC_SRC="$HERE/licenses"
  ICON_SRC="$HERE/kaeru-settings.png"
  DL_SCRIPT="$HERE/download-model.sh"
  REPO_LEX_SRC=""
  REPO_MODEL_SRC=""
else
  IS_RELEASE=0
  ROOT="$(cd "$HERE/../.." && pwd)"
  BIN_IME="$ROOT/target/release/kaeru-ime"
  BIN_SETTINGS="$ROOT/target/release/kaeru-settings"
  DATA_SRC="$ROOT/data"
  LIC_SRC="$ROOT/licenses"
  ICON_SRC="$ROOT/apps/kaeru-settings/src-tauri/icons/icon.png"
  DL_SCRIPT="$ROOT/scripts/release/download-model.sh"
  REPO_LEX_SRC="$ROOT/.experiments/v2-assets/lexicon"
  REPO_MODEL_SRC="$ROOT/models/kaeru-v2-20m"
fi

if [[ ! -x "$BIN_IME" ]]; then
  echo "kaeru-ime release binary not found: $BIN_IME" >&2
  exit 1
fi

echo "[1/5] Installing runtime files to $INSTALL_DIR..."
UPDATE_DIR="$INSTALL_DIR/.update"
if [[ -e "$UPDATE_DIR" || -L "$UPDATE_DIR" ]]; then
  echo "Kaeru already has a managed installation. Use Settings to update it. For repair, close Kaeru and move the entire kaeru-ime data directory aside before reinstalling. Keep its models, lexicon and personal files. Never uninstall to repair." >&2
  exit 1
fi
MANAGED=0
if [[ "$IS_RELEASE" == 1 && -f "$HERE/archive-version" && ! -e "$INSTALL_DIR/bin" ]]; then
  [[ "$EUID" != 0 && ! -L "$INSTALL_DIR" && "$INSTALL_DIR" == /* ]] || {
    echo "Expected a private absolute XDG directory. Run the archive installer as your desktop user." >&2
    exit 1
  }
  VERSION="$("$BIN_SETTINGS" --kaeru-archive-version)"
  [[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ && "$VERSION" == "$(cat "$HERE/archive-version")" && "$VERSION" == "$("$BIN_IME" --kaeru-version)" ]] || {
    echo "The release and executable versions differ. Download the complete official archive." >&2
    exit 1
  }
  MANAGED=1
  mkdir -p "$LEX_DST" "$(dirname "$MODEL_DST_DIR")"
  chmod 700 "$INSTALL_DIR"
  (
    umask 077
    ID="$(tr -d '-' < /proc/sys/kernel/random/uuid)"
    TREE="$UPDATE_DIR/releases/$ID/tree"
    mkdir -p "$TREE"
    cp -a "$HERE/." "$TREE/"
    chmod -R go-w "$TREE"
    install -m 700 "$BIN_SETTINGS" "$UPDATE_DIR/runner"
    for guard in lock leases; do
      touch "$UPDATE_DIR/$guard"
      stat -c %i "$UPDATE_DIR/$guard" > "$UPDATE_DIR/$guard.inode"
    done
    printf '{"id":"%s","version":"%s","generation":"%s","receipt":null}\n' "$ID" "$VERSION" "$ID" > "$UPDATE_DIR/state"
    ln -s ".update/releases/$ID/tree" "$INSTALL_DIR/current"
    for entry in bin data licenses uninstall.sh download-model.sh; do
      ln -s "current/$entry" "$INSTALL_DIR/$entry"
    done
    cat > "$INSTALL_DIR/kaeru-ibus.sh" <<'LAUNCH'
#!/bin/bash
set -eu
root="$(cd "$(dirname "$0")" && pwd)"
if [[ -e "$root/.update/pending" ]]; then
  "$root/.update/runner" --kaeru-recover
fi
exec "$root/current/kaeru-ibus.sh" "$@"
LAUNCH
    chmod 700 "$INSTALL_DIR/kaeru-ibus.sh"
    sha256sum < "$UPDATE_DIR/runner" | cut -d' ' -f1 > "$UPDATE_DIR/runner.sha256"
    sha256sum < "$INSTALL_DIR/kaeru-ibus.sh" | cut -d' ' -f1 > "$UPDATE_DIR/launcher.sha256"
  )
else
  mkdir -p "$INSTALL_DIR/bin" "$INSTALL_DIR/data" "$INSTALL_DIR/licenses" "$LEX_DST" "$(dirname "$MODEL_DST_DIR")"
  cp -f "$BIN_IME" "$INSTALL_DIR/bin/kaeru-ime"
  chmod +x "$INSTALL_DIR/bin/kaeru-ime"
  if [[ -x "$BIN_SETTINGS" ]]; then
    cp -f "$BIN_SETTINGS" "$INSTALL_DIR/bin/kaeru-settings"
    chmod +x "$INSTALL_DIR/bin/kaeru-settings"
  fi
  for f in symbols.tsv itaiji_variants.tsv extra_dict.tsv; do
    [[ -f "$DATA_SRC/$f" ]] && cp -f "$DATA_SRC/$f" "$INSTALL_DIR/data/"
  done
  [[ -d "$LIC_SRC" ]] && cp -f "$LIC_SRC"/* "$INSTALL_DIR/licenses/" 2>/dev/null || true
  cp -f "$HERE/kaeru-ibus.sh" "$INSTALL_DIR/kaeru-ibus.sh"
  [[ -f "$HERE/uninstall.sh" ]] && cp -f "$HERE/uninstall.sh" "$INSTALL_DIR/uninstall.sh"
  [[ -f "$HERE/uninstall-ibus.sh" ]] && cp -f "$HERE/uninstall-ibus.sh" "$INSTALL_DIR/uninstall.sh"
  [[ -f "$DL_SCRIPT" ]] && cp -f "$DL_SCRIPT" "$INSTALL_DIR/download-model.sh"
  chmod +x "$INSTALL_DIR/kaeru-ibus.sh"
  [[ -f "$INSTALL_DIR/uninstall.sh" ]] && chmod +x "$INSTALL_DIR/uninstall.sh"
  [[ -f "$INSTALL_DIR/download-model.sh" ]] && chmod +x "$INSTALL_DIR/download-model.sh"
fi

echo "[2/5] Setting up lexicon assets in $LEX_DST..."
if [[ ! -f "$LEX_DST/vocab_trie.klex" ]]; then
  FOUND_LEX=""
  for cand in "$LEXICON_ARCHIVE" "$HERE/kaeru-lexicon.tar.gz" "$(dirname "$HERE")/kaeru-lexicon.tar.gz" "$HERE/kaeru-lexicon-v2.tar.gz" "$(dirname "$HERE")/kaeru-lexicon-v2.tar.gz"; do
    if [[ -n "$cand" && -f "$cand" ]]; then
      FOUND_LEX="$cand"
      break
    fi
  done
  if [[ -f "$HERE/lexicon/vocab_trie.klex" ]]; then
    cp -f "$HERE/lexicon"/* "$LEX_DST/"
  elif [[ -n "$FOUND_LEX" ]]; then
    echo "  Extracting $FOUND_LEX..."
    TMP_LEX="$(mktemp -d)"
    tar -xzf "$FOUND_LEX" -C "$TMP_LEX"
    if [[ -d "$TMP_LEX/kaeru-lexicon" ]]; then
      cp -rf "$TMP_LEX/kaeru-lexicon"/* "$LEX_DST/"
    elif [[ -d "$TMP_LEX/kaeru-lexicon-v2" ]]; then
      cp -rf "$TMP_LEX/kaeru-lexicon-v2"/* "$LEX_DST/"
    else
      cp -rf "$TMP_LEX"/* "$LEX_DST/"
    fi
    rm -rf "$TMP_LEX"
  elif [[ -n "$REPO_LEX_SRC" && -f "$REPO_LEX_SRC/vocab_trie.klex" ]]; then
    cp -f "$REPO_LEX_SRC"/* "$LEX_DST/"
  else
    echo "WARNING: kaeru-lexicon.tar.gz not found; extract it into $LEX_DST." >&2
  fi
fi

echo "[3/5] Checking Pure Rust v2 neural model pack (kaeru-v2-20m)..."
if [[ ! -f "$MODEL_DST_DIR/explorer.k3" || ! -f "$MODEL_DST_DIR/charlm.kclm" ]]; then
  if [[ -n "$REPO_MODEL_SRC" && -f "$REPO_MODEL_SRC/explorer.k3" && -f "$REPO_MODEL_SRC/charlm.kclm" ]]; then
    mkdir -p "$MODEL_DST_DIR"
    cp -f "$REPO_MODEL_SRC"/* "$MODEL_DST_DIR/"
  elif [[ "$SKIP_MODEL_DOWNLOAD" == "0" && -x "$INSTALL_DIR/download-model.sh" ]]; then
    "$INSTALL_DIR/download-model.sh" "$MODEL_DST_DIR" || \
      echo "WARNING: Model download failed or offline; Kaeru IME will start in lexical mode and you can download kaeru-v2-20m later from Kaeru Settings or by running $INSTALL_DIR/download-model.sh." >&2
  fi
fi

echo "[4/5] Installing Kaeru Settings desktop launcher..."
if [[ -x "$INSTALL_DIR/bin/kaeru-settings" ]]; then
  DESKTOP_DIR="$DATA_HOME/applications"
  ICON_DIR="$DATA_HOME/icons/hicolor/256x256/apps"
  mkdir -p "$DESKTOP_DIR" "$ICON_DIR"
  [[ -f "$ICON_SRC" ]] && cp -f "$ICON_SRC" "$ICON_DIR/kaeru-settings.png"
  cat > "$DESKTOP_DIR/kaeru-settings.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Kaeru IME 設定
Comment=Kaeru Japanese/Bilingual AI IME Settings, Dictionary & Proofreading
Exec=$INSTALL_DIR/bin/kaeru-settings
Icon=kaeru-settings
StartupWMClass=kaeru-settings
Terminal=false
Categories=Settings;
Keywords=IME;Japanese;Kaeru;
EOF
  command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -f -t "$DATA_HOME/icons/hicolor" 2>/dev/null || true
  command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$DESKTOP_DIR" 2>/dev/null || true
fi

if [[ "$NO_SYSTEM_IBUS" == "1" ]]; then
  echo "[5/5] Skipping system IBus registration (--no-system-ibus)."
  "$INSTALL_DIR/bin/kaeru-ime" ibus-xml --exec "$INSTALL_DIR/kaeru-ibus.sh --ibus" > "$INSTALL_DIR/kaeru-ime.xml"
  echo "[OK] Isolated Linux install ready at $INSTALL_DIR"
  exit 0
fi

echo "[5/5] Registering IBus component & GNOME Input Sources (requires sudo)..."
COMP_XML="/usr/share/ibus/component/kaeru-ime.xml"
TMP_XML="$(mktemp)"
trap 'rm -f "$TMP_XML"' EXIT
"$INSTALL_DIR/bin/kaeru-ime" ibus-xml --exec "$INSTALL_DIR/kaeru-ibus.sh --ibus" > "$TMP_XML"
sudo install -m 0644 "$TMP_XML" "$COMP_XML"
if [[ "$MANAGED" == 1 ]]; then
  install -m 600 "$TMP_XML" "$UPDATE_DIR/registration"
fi
ibus write-cache || true
command -v ibus >/dev/null 2>&1 && ibus restart || true

if command -v gsettings >/dev/null 2>&1; then
  CURRENT="$(gsettings get org.gnome.desktop.input-sources sources)"
  if [[ "$CURRENT" != *"'kaeru-ime'"* ]]; then
    NEW_SOURCES="$(python3 - "$CURRENT" <<'PY'
import ast, sys
sources = ast.literal_eval(sys.argv[1])
sources.append(("ibus", "kaeru-ime"))
print(repr(sources))
PY
)"
    gsettings set org.gnome.desktop.input-sources sources "$NEW_SOURCES"
  fi
fi

echo ""
echo "[OK] Kaeru IME installed cleanly to $INSTALL_DIR!"
echo "     Select 'Kaeru IME' with Super + Space, or launch 'Kaeru IME 設定' from your app launcher."
