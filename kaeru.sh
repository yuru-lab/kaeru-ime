#!/usr/bin/env bash
# Unified Kaeru IME entrypoint for Linux (build / install / package / test).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT"

usage() {
  cat <<'EOF'
Kaeru IME (Linux) — Unified Entrypoint

Usage:
  ./kaeru.sh <command> [options]

Commands:
  build [--ime-only | --with-settings]
                          Build release binaries (target/release/kaeru-ime & kaeru-settings)
  install [args...]       Build (if needed) and install IBus + Settings (~/.local/share/kaeru-ime)
  uninstall               Remove local Kaeru IME IBus installation
  package                 Build release .deb and .tar.gz packages in dist/
  model [args...]         Download default neural model (zenz-v3.2-small)
  test [--quality|--all]  Run workspace tests (--quality adds GGUF bench; --all runs full E2E)
  help                    Show this help message

Key Locations:
  Output Installer (.deb) : dist/kaeru-ime_0.1.0_amd64.deb
  Output Tarball          : dist/kaeru-ime-linux-x64.tar.gz
  Install Scripts         : platforms/linux/install-ibus.sh
  Installed Runtime       : ~/.local/share/kaeru-ime/  (or /usr/share/kaeru-ime/ for .deb)
EOF
}

ensure_settings_frontend() {
  local force="${1:-0}"
  if [[ "$force" == "1" || ! -f "$ROOT/apps/kaeru-settings/dist/index.html" ]]; then
    if [[ -f "$ROOT/apps/kaeru-settings/package.json" ]]; then
      echo "[kaeru.sh] Building Kaeru Settings frontend (apps/kaeru-settings)..."
      (cd "$ROOT/apps/kaeru-settings" && npm install && npm run build)
    fi
  fi
}

cmd="${1:-help}"
if [[ $# -gt 0 ]]; then
  shift
fi

case "$cmd" in
  help|-h|--help)
    usage
    ;;
  build)
    ime_only=0
    with_settings=0
    while [[ $# -gt 0 ]]; do
      case "$1" in
        --ime-only) ime_only=1; shift ;;
        --with-settings) with_settings=1; shift ;;
        *) echo "Unknown build option: $1" >&2; exit 2 ;;
      esac
    done
    if [[ "$ime_only" == "1" ]]; then
      cargo build --release --bin kaeru-ime
    else
      ensure_settings_frontend "$with_settings"
      cargo build --release --workspace
    fi
    ;;
  install)
    if [[ ! -x "$ROOT/target/release/kaeru-ime" ]]; then
      "$0" build --ime-only
    fi
    exec "$ROOT/platforms/linux/install-ibus.sh" "$@"
    ;;
  uninstall)
    exec "$ROOT/platforms/linux/uninstall-ibus.sh" "$@"
    ;;
  package)
    if [[ ! -x "$ROOT/target/release/kaeru-ime" ]]; then
      "$0" build --ime-only
    fi
    "$ROOT/scripts/release/package-linux.sh"
    "$ROOT/scripts/release/build-linux-deb.sh"
    echo ""
    echo "[kaeru.sh] Packages created in dist/:"
    ls -lh "$ROOT/dist/kaeru-ime_0.1.0_amd64.deb" "$ROOT/dist/kaeru-ime-linux-x64.tar.gz"
    ;;
  model)
    exec "$ROOT/scripts/release/download-model.sh" "$@"
    ;;
  test)
    mode="unit"
    while [[ $# -gt 0 ]]; do
      case "$1" in
        --quality) mode="quality"; shift ;;
        --all) mode="all"; shift ;;
        *) echo "Unknown test option: $1" >&2; exit 2 ;;
      esac
    done
    case "$mode" in
      all)
        exec "$ROOT/scripts/run-all-tests.sh"
        ;;
      quality)
        cargo test --workspace
        cargo test -p kaeru-engine --test candidate_quality_tests --release
        ;;
      *)
        cargo test --workspace
        ;;
    esac
    ;;
  *)
    echo "Unknown command: $cmd" >&2
    usage
    exit 2
    ;;
esac
