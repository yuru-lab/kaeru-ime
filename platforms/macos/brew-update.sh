#!/bin/bash
# Sourced by the signed Cask hooks while Settings holds the exclusive lease.
set -euo pipefail
fail() {
  echo "brew-update: $*. Keep both bundles and recovery files for repair." >&2
  exit 1
}
methods="$HOME/Library/Input Methods"
apps="$HOME/Applications"
lock="$methods/.kaeru-install"
separate="$apps/.kaeru-install"
transaction="${KAERU_BREW_TRANSACTION:-}"
[[ "$transaction" =~ ^[0-9a-f]{32}$ && "$#" == 3 && "$1" == "--homebrew" &&
   "$PWD" == */Caskroom/kaeru-ime/"$2"/kaeru-ime-macos-arm64 &&
   -d "$lock" && ! -L "$lock" && -O "$lock" && -f "$lock/pending" &&
   -f "$lock/brew" && ! -L "$lock/brew" && -O "$lock/brew" ]] || fail "Missing active transaction"
read -r expected prior old target new < "$lock/brew"
[[ "$expected" == "$transaction" ]] || fail "Stale Homebrew transaction"
if [[ "$prior" == "$2" && "$old" == "$3" ]]; then
  # Neither removing the previous Cask nor restoring its metadata may touch the pair.
  exit 0
fi
[[ "$target" == "$2" && "$new" == "$3" ]] || fail "Unexpected Homebrew package"
if [[ "$action" == uninstall ]]; then exit 0; fi
[[ "$action" == install && -d "$separate" && ! -L "$separate" && -O "$separate" &&
   ! -e "$lock/previous.app" && ! -e "$separate/previous.app" ]] || fail "Unexpected staging state"
for dir in "$lock" "$separate"; do
  [[ -d "$dir/new.app" && ! -L "$dir/new.app" && -O "$dir/new.app" ]] || fail "Missing staged bundle"
done
/bin/mv "$methods/KaeruIME.app" "$lock/previous.app"
/bin/mv "$lock/new.app" "$methods/KaeruIME.app"
/bin/mv "$apps/Kaeru Settings.app" "$separate/previous.app"
/bin/mv "$separate/new.app" "$apps/Kaeru Settings.app"
(umask 077; set -C; : > "$lock/probe")
for ((i=0; i<360; i++)); do
  if [[ -f "$lock/verdict" ]]; then
    [[ "$(cat "$lock/verdict")" == "$transaction ok" ]] || fail "Worker rejected the installed pair"
    exit 0
  fi
  sleep 1
done
fail "Timed out waiting for Settings to verify startup"
