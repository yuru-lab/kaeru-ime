#!/usr/bin/env bash
# Uninstall Kaeru IME from macOS (keeps user config & learning history unless --purge is passed).
set -euo pipefail

PURGE=0
if [[ "${1:-}" == "--purge" ]]; then
  PURGE=1
fi

pkill -x KaeruIME >/dev/null 2>&1 || true
sleep 0.3
pkill -9 -x KaeruIME >/dev/null 2>&1 || true
pkill -f "KaeruIME.app/Contents/MacOS/kaeru-ime" >/dev/null 2>&1 || true
rm -rf "$HOME/Library/Input Methods/KaeruIME.app"
echo "[OK] Removed $HOME/Library/Input Methods/KaeruIME.app"

if [[ "$PURGE" == "1" ]]; then
  rm -rf "$HOME/Library/Application Support/kaeru-ime"
  echo "[OK] Purged $HOME/Library/Application Support/kaeru-ime"
fi
