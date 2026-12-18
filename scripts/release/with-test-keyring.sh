#!/usr/bin/env bash
set -euo pipefail

# Give installed-engine tests a fresh Secret Service without touching the login keyring.
root="$(mktemp -d)"
trap 'rm -rf -- "$root"' EXIT
export HOME="$root" XDG_RUNTIME_DIR="$root/runtime" XDG_DATA_HOME="$root/data"
export XDG_CONFIG_HOME="$root/config" XDG_CACHE_HOME="$root/cache" XDG_STATE_HOME="$root/state"
# Avoid a GVfs FUSE mount racing session cleanup.
export GIO_USE_VFS=local
mkdir -m 700 "$XDG_RUNTIME_DIR" "$XDG_DATA_HOME" "$XDG_CONFIG_HOME"
unset GNOME_KEYRING_CONTROL DBUS_SESSION_BUS_ADDRESS
dbus-run-session -- bash -euo pipefail -c '
  head -c 32 /dev/urandom | base64 | gnome-keyring-daemon --unlock --components=secrets >/dev/null
  exec "$@"
' -- "$@"
