#!/usr/bin/env bash
# Build standard Ubuntu/Debian `.deb` package (`dist/kaeru-ime_0.3.1_amd64.deb`).
# Installable via double-click (Ubuntu App Center) or `sudo apt install ./kaeru-ime_0.3.1_amd64.deb`.
# Bundles ONLY permissive-licensed binaries, lexicon, graph, and full upstream copyright/licenses.
set -euo pipefail

VERSION="${1:-0.3.1}"
ARCH="amd64"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
LLAMA_DIR="${2:-${KAERU_LLAMA_DIR:-$ROOT/.experiments/llama-build-v2/bin}}"
[[ -f "$LLAMA_DIR/libllama.so" ]] || LLAMA_DIR="$ROOT/.experiments/llama-build/bin"
LEX_DIR="${3:-${KAERU_LEXICON_DIR:-$ROOT/.experiments/v2-assets/lexicon}}"

umask 022
OUT_DIR="$ROOT/dist"
PKG_NAME="kaeru-ime_${VERSION}_${ARCH}"
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
PKG="$STAGE/$PKG_NAME"

mkdir -p \
  "$PKG/DEBIAN" \
  "$PKG/usr/bin" \
  "$PKG/usr/lib/kaeru-ime/lib" \
  "$PKG/usr/share/kaeru-ime/data" \
  "$PKG/usr/share/kaeru-ime/lexicon" \
  "$PKG/usr/share/kaeru-ime/models" \
  "$PKG/usr/share/ibus/component" \
  "$PKG/usr/share/applications" \
  "$PKG/usr/share/icons/hicolor/256x256/apps" \
  "$PKG/usr/share/doc/kaeru-ime/licenses" \
  "$OUT_DIR"

# 1. Binaries & shared libraries
install -m 0755 "$ROOT/target/release/kaeru-ime" "$PKG/usr/lib/kaeru-ime/kaeru-ime"
if [[ -x "$ROOT/target/release/kaeru-settings" ]]; then
  install -m 0755 "$ROOT/target/release/kaeru-settings" "$PKG/usr/lib/kaeru-ime/kaeru-settings"
  # The package owns both paths. pkexec invokes only the fixed helper path.
  install -m 0755 "$ROOT/target/release/kaeru-settings" "$PKG/usr/lib/kaeru-ime/kaeru-deb-update"
  ln -sf "../lib/kaeru-ime/kaeru-settings" "$PKG/usr/bin/kaeru-settings"
fi
ln -sf "../lib/kaeru-ime/kaeru-ime" "$PKG/usr/bin/kaeru-ime"
cp -a "$LLAMA_DIR"/libllama.so* "$LLAMA_DIR"/libggml*.so* "$PKG/usr/lib/kaeru-ime/lib/"
chmod -R go-w "$PKG/usr/lib/kaeru-ime/lib"

install -m 0755 "$ROOT/platforms/linux/kaeru-ibus.sh" "$PKG/usr/lib/kaeru-ime/kaeru-ibus.sh"
install -m 0755 "$ROOT/scripts/release/download-model.sh" "$PKG/usr/lib/kaeru-ime/download-model.sh"

# 2. Data tables & permissive lexicon/graph
for f in symbols.tsv itaiji_variants.tsv extra_dict.tsv; do
  install -m 0644 "$ROOT/data/$f" "$PKG/usr/share/kaeru-ime/data/$f"
done
for f in vocab_trie.klex kanji_readings.klex knowledge.kgraph english_freq.tsv english_bigram.tsv; do
  if [[ ! -f "$LEX_DIR/$f" ]]; then
    echo "Missing required lexicon asset: $LEX_DIR/$f" >&2
    exit 1
  fi
  install -m 0644 "$LEX_DIR/$f" "$PKG/usr/share/kaeru-ime/lexicon/$f"
done
for f in english_extra_freq.tsv english_extra_bigram.tsv english_typos.tsv; do
  if [[ -f "$LEX_DIR/$f" ]]; then
    install -m 0644 "$LEX_DIR/$f" "$PKG/usr/share/kaeru-ime/lexicon/$f"
  fi
done

# 3. IBus component XML + GNOME Desktop entry + icon
"$ROOT/target/release/kaeru-ime" ibus-xml --exec "/usr/lib/kaeru-ime/kaeru-ibus.sh --ibus" \
  | sed 's|<layout>[^<]*</layout>|<layout>default</layout>|' > "$PKG/usr/share/ibus/component/kaeru-ime.xml"
chmod 0644 "$PKG/usr/share/ibus/component/kaeru-ime.xml"

install -m 0644 "$ROOT/apps/kaeru-settings/src-tauri/icons/icon.png" \
  "$PKG/usr/share/icons/hicolor/256x256/apps/kaeru-settings.png"

cat > "$PKG/usr/share/applications/kaeru-settings.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Kaeru IME 設定
Comment=Local-first Japanese/Bilingual AI IME Settings, Dictionary & Proofreading
Exec=/usr/bin/kaeru-settings
Icon=kaeru-settings
StartupWMClass=kaeru-settings
Terminal=false
Categories=Settings;
Keywords=IME;Japanese;Kaeru;
EOF
chmod 0644 "$PKG/usr/share/applications/kaeru-settings.desktop"

# 4. Copyright & upstream license texts
cat "$ROOT/LICENSE" > "$PKG/usr/share/doc/kaeru-ime/copyright"
printf '\n\n' >> "$PKG/usr/share/doc/kaeru-ime/copyright"
cat "$ROOT/THIRD_PARTY_NOTICES.md" >> "$PKG/usr/share/doc/kaeru-ime/copyright"
chmod 0644 "$PKG/usr/share/doc/kaeru-ime/copyright"
install -m 0644 "$ROOT/licenses/"* "$PKG/usr/share/doc/kaeru-ime/licenses/"

# 5. DEBIAN control & lifecycle scripts
INSTALLED_KB="$(du -sk "$PKG" | awk '{print $1}')"
cat > "$PKG/DEBIAN/control" <<EOF
Package: kaeru-ime
Version: ${VERSION}
Section: utils
Priority: optional
Architecture: ${ARCH}
Installed-Size: ${INSTALLED_KB}
Depends: libc6, ibus, curl, libgomp1, python3, pkexec | policykit-1, libgtk-3-0, libwebkit2gtk-4.1-0 | libwebkit2gtk-4.0-37
Maintainer: Kaeru IME Contributors <noreply@github.com>
Homepage: https://github.com/yuru-lab/kaeru-ime
Description: Local-first Japanese/Bilingual AI IME (Pure Rust FSM + IBus)
 Mozc-free Japanese and bilingual IME powered by Pure Rust FSMs,
 zero-copy SudachiDict lexicons, Micro-GraphRAG context disambiguation,
 and local neural conversion via llama.cpp.
EOF

cat > "$PKG/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if [ "$1" = "configure" ]; then
  # Select the target keymap without starting the IME during replacement.
  layout=default
  if grep -Eq "^[[:space:]]*XKBLAYOUT=[[:space:]]*['\"]?([^,]*,)*[[:space:]]*jp[[:space:]]*([,'\"]|$)" /etc/default/keyboard 2>/dev/null; then
    layout=jp
  fi
  sed -i "s|<layout>[^<]*</layout>|<layout>$layout</layout>|" /usr/share/ibus/component/kaeru-ime.xml

  state=/var/lib/kaeru-ime
  if [ -L "$state" ]; then
    echo "Kaeru IME: unexpected link at $state. Repair the package state directory before configuring." >&2
    exit 1
  elif [ -d "$state" ]; then
    # Only explicit removal unregisters the input source.
    [ -d "$state/removed" ] || exit 0
    rmdir "$state/removed"
  else
    umask 022
    staging="$(mktemp -d /var/lib/.kaeru-ime.XXXXXXXX)"
    cat /proc/sys/kernel/random/uuid > "$staging/install-id"
    : > "$staging/leases"
    stat -c %i "$staging/leases" > "$staging/leases.inode"
    chmod 0755 "$staging"
    mv -T "$staging" "$state"
    # An upgrade from an unmanaged version still has a previous version.
    [ -z "${2:-}" ] || exit 0
  fi

  MODEL="/usr/share/kaeru-ime/models/kaeru-large-Q5_K_M.gguf"
  if [ ! -f "$MODEL" ] && [ -x /usr/lib/kaeru-ime/download-model.sh ]; then
    echo "Downloading default local AI model (kaeru-large, CC-BY-SA 4.0) from Hugging Face..."
    /usr/lib/kaeru-ime/download-model.sh large "$MODEL" || \
      echo "Note: Offline install detected; model will download on first use."
  fi
  command -v ibus >/dev/null 2>&1 && ibus write-cache || true
  command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database /usr/share/applications || true
  command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -f -t /usr/share/icons/hicolor >/dev/null 2>&1 || true

  # Best-effort GNOME Input Sources registration & user ibus restart for desktop sudo installs
  if [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != "root" ]; then
    TARGET_UID="$(id -u "$SUDO_USER" 2>/dev/null || true)"
    BUS_SOCK="/run/user/${TARGET_UID}/bus"
    if [ -n "$TARGET_UID" ] && [ -S "$BUS_SOCK" ]; then
      if command -v gsettings >/dev/null 2>&1 && command -v python3 >/dev/null 2>&1; then
        su - "$SUDO_USER" -s /bin/sh -c "
          export DBUS_SESSION_BUS_ADDRESS='unix:path=${BUS_SOCK}'
          export XDG_RUNTIME_DIR='/run/user/${TARGET_UID}'
          CUR=\$(gsettings get org.gnome.desktop.input-sources sources 2>/dev/null || true)
          case \"\$CUR\" in
            *\"'kaeru-ime'\"*) ;;
            \"[\"*)
              NEW=\$(python3 -c 'import ast,sys; s=ast.literal_eval(sys.argv[1]); s.append((\"ibus\",\"kaeru-ime\")); print(repr(s))' \"\$CUR\" 2>/dev/null || true)
              [ -n \"\$NEW\" ] && gsettings set org.gnome.desktop.input-sources sources \"\$NEW\" || true
              ;;
          esac
          command -v ibus >/dev/null 2>&1 && ibus restart >/dev/null 2>&1 || true
        " >/dev/null 2>&1 || true
      fi
    fi
  fi
fi
exit 0
EOF

cat > "$PKG/DEBIAN/prerm" <<'EOF'
#!/bin/sh
set -e
if [ "$1" = "remove" ] || [ "$1" = "purge" ]; then
  pkill -f "[k]aeru-ime ibus" >/dev/null 2>&1 || true
fi
exit 0
EOF

cat > "$PKG/DEBIAN/postrm" <<'EOF'
#!/bin/sh
set -e
state=/var/lib/kaeru-ime
if [ "$1" = "remove" ] && [ -d "$state" ] && [ ! -L "$state" ]; then
  mkdir -p "$state/removed"
fi
if [ "$1" = "purge" ]; then
  rm -rf /usr/share/kaeru-ime/models
  if [ -d "$state" ] && [ ! -L "$state" ]; then
    if [ -d "$state/removed" ]; then rmdir "$state/removed"; fi
    # Keep the complete identity if recovery material survives a purge.
    extra="$(find "$state" -mindepth 1 -maxdepth 1 ! -name install-id ! -name leases ! -name leases.inode -print -quit)"
    if [ -z "$extra" ]; then
      rm -f "$state/install-id" "$state/leases" "$state/leases.inode"
      rmdir "$state"
    fi
  fi
fi
if [ "$1" = "remove" ] || [ "$1" = "purge" ]; then
  if [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != "root" ]; then
    TARGET_UID="$(id -u "$SUDO_USER" 2>/dev/null || true)"
    BUS_SOCK="/run/user/${TARGET_UID}/bus"
    if [ -n "$TARGET_UID" ] && [ -S "$BUS_SOCK" ] && command -v gsettings >/dev/null 2>&1 && command -v python3 >/dev/null 2>&1; then
      su - "$SUDO_USER" -s /bin/sh -c "
        export DBUS_SESSION_BUS_ADDRESS='unix:path=${BUS_SOCK}'
        export XDG_RUNTIME_DIR='/run/user/${TARGET_UID}'
        CUR=\$(gsettings get org.gnome.desktop.input-sources sources 2>/dev/null || true)
        case \"\$CUR\" in
          *\"'kaeru-ime'\"*)
            NEW=\$(python3 -c 'import ast,sys; s=[x for x in ast.literal_eval(sys.argv[1]) if x!=(\"ibus\",\"kaeru-ime\")]; s=s or [(\"xkb\",\"jp\")]; print(repr(s))' \"\$CUR\" 2>/dev/null || true)
            [ -n \"\$NEW\" ] && gsettings set org.gnome.desktop.input-sources sources \"\$NEW\" || true
            ;;
        esac
        command -v ibus >/dev/null 2>&1 && ibus restart >/dev/null 2>&1 || true
      " >/dev/null 2>&1 || true
    fi
  fi
  command -v ibus >/dev/null 2>&1 && ibus write-cache || true
  command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database /usr/share/applications || true
fi
exit 0
EOF

chmod 0755 "$PKG/DEBIAN/postinst" "$PKG/DEBIAN/prerm" "$PKG/DEBIAN/postrm"

dpkg-deb --build --root-owner-group "$PKG" "$OUT_DIR/${PKG_NAME}.deb"
(cd "$OUT_DIR" && sha256sum "${PKG_NAME}.deb" > "${PKG_NAME}.deb.sha256")
ls -lh "$OUT_DIR/${PKG_NAME}.deb"*
