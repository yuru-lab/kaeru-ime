#!/usr/bin/env bash
# Uninstall Kaeru IME from macOS (keeps user config & learning history unless --purge is passed).
set -euo pipefail
if [[ -n "${KAERU_BREW_TRANSACTION:-}" ]]; then
  cd "$(dirname "${BASH_SOURCE[0]}")"
  action=uninstall
  source ./brew-update.sh
fi

IM_DIR="$HOME/Library/Input Methods"
RECEIPT="$IM_DIR/.kaeru-receipt"
fail() {
  echo "uninstall-macos: $*. Check your installation and use its matching uninstaller." >&2
  exit 1
}

for dir in "$HOME" "$HOME/Library" "$IM_DIR" "$HOME/Applications"; do
  [[ ! -L "$dir" && ( ! -e "$dir" || -O "$dir" ) ]] || fail "Refusing linked or unowned $dir"
done
mkdir -p "$IM_DIR"
mkdir -m 700 "$IM_DIR/.kaeru-install" ||
  fail "Installation active or interrupted. Inspect $IM_DIR/.kaeru-install first"
trap 'rmdir "$IM_DIR/.kaeru-install"' EXIT

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if [[ "${1:-}" == --homebrew ]]; then
  [[ -f "$RECEIPT" && "$HERE" == */Caskroom/kaeru-ime/"${2:-}"/kaeru-ime-macos-arm64 ]] ||
    fail "Missing Homebrew receipt or mismatched staging path"
elif [[ "$HERE" == */Caskroom/kaeru-ime/* || -d /opt/homebrew/Caskroom/kaeru-ime ||
        -d /usr/local/Caskroom/kaeru-ime || ( -n "${HOMEBREW_PREFIX:-}" && -d "$HOMEBREW_PREFIX/Caskroom/kaeru-ime" ) ]]; then
  fail "Found a Homebrew installation. Use brew uninstall --cask yuru-lab/tap/kaeru-ime"
fi
if [[ -e "$RECEIPT" || -L "$RECEIPT" ]]; then
  [[ -f "$RECEIPT" && ! -L "$RECEIPT" && -O "$RECEIPT" ]] || fail "Expected an owned, regular receipt"
  read -r channel version checksum index_hash < "$RECEIPT" || fail "Incomplete receipt"
  [[ "$version" =~ ^[0-9]+[.][0-9]+[.][0-9]+$ ]] || fail "Malformed receipt version"
  if [[ "${1:-}" == --homebrew ]]; then
    [[ "${3:-}" =~ ^[0-9a-f]{64}$ ]] || fail "Invalid Homebrew checksum"
    expected="homebrew $2 $3"
    if [[ -n "$index_hash" ]]; then
      [[ "$index_hash" =~ ^[a-f0-9]{64}$ ]] || fail "Invalid signed receipt"
      expected="$expected $index_hash"
    fi
  else
    [[ -z "$index_hash" && ( "$channel" == archive || "$channel" == source ) ]] || fail "Expected an archive or source receipt"
    expected="$channel $version"
    if [[ "$channel" == archive && "$checksum" =~ ^[a-f0-9]{64}$ ]]; then
      expected="$expected $checksum"
    fi
  fi
  printf '%s\n' "$expected" | cmp -s - "$RECEIPT" || fail "Malformed or mismatched receipt"
fi
PURGE=0
if [[ "${1:-}" == "--purge" ]]; then
  PURGE=1
fi

pkill -x KaeruIME >/dev/null 2>&1 || true
pkill -x kaeru-settings >/dev/null 2>&1 || true
sleep 0.3
pkill -9 -x KaeruIME >/dev/null 2>&1 || true
pkill -f "KaeruIME.app/Contents/MacOS/kaeru-ime" >/dev/null 2>&1 || true
rm -rf "$HOME/Library/Input Methods/KaeruIME.app"
rm -rf "$HOME/Applications/Kaeru Settings.app"
rm -f "$RECEIPT"
echo "[OK] Removed $HOME/Library/Input Methods/KaeruIME.app and $HOME/Applications/Kaeru Settings.app"

if [[ "$PURGE" == "1" ]]; then
  rm -rf "$HOME/Library/Application Support/kaeru-ime"
  echo "[OK] Purged $HOME/Library/Application Support/kaeru-ime"
fi

killall -HUP TextInputMenuAgent >/dev/null 2>&1 || true
