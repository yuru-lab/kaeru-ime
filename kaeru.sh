#!/usr/bin/env bash
# Unified Kaeru IME entrypoint for Linux & macOS (build / install / package / model / test).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT"
OS="$(uname -s)"

usage() {
  if [[ "$OS" == "Darwin" ]]; then
    cat <<'EOF'
Kaeru IME (macOS) — Unified Entrypoint

Usage:
  ./kaeru.sh <command> [options]

Commands:
  build [--ime-only | --with-settings]
                          Build release kaeru-ime & dist/KaeruIME.app
  install [args...]       Build (if needed) and install KaeruIME.app into ~/Library/Input Methods/
  uninstall [--purge]     Remove KaeruIME.app from ~/Library/Input Methods/
  package                 Build release dist/kaeru-ime-macos-<arch>.tar.gz
  model [dest_dir]        Download Kaeru v2 Pure Rust neural model pack (kaeru-v2-20m)
  test [--quality|--all]  Run workspace tests
  help                    Show this help message

Key Locations:
  Input Method Bundle     : ~/Library/Input Methods/KaeruIME.app
  Config / Lexicon / AI   : ~/Library/Application Support/kaeru-ime/
EOF
  else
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
  model [dest_dir]        Download Kaeru v2 Pure Rust neural model pack (kaeru-v2-20m)
  test [--quality|--all]  Run workspace tests (--quality adds real-model quality suite; --all runs full E2E)
  help                    Show this help message

Key Locations:
  Output Installer (.deb) : dist/kaeru-ime_0.4.2_amd64.deb
  Output Tarball          : dist/kaeru-ime-linux-x64.tar.gz
  Install Scripts         : platforms/linux/install-ibus.sh
  Installed Runtime       : ~/.local/share/kaeru-ime/  (or /usr/share/kaeru-ime/ for .deb)
EOF
  fi
}

ensure_settings_frontend() {
  local force="${1:-0}"
  if [[ "$force" == "1" || ! -f "$ROOT/apps/kaeru-settings/dist/index.html" ]]; then
    if [[ -f "$ROOT/apps/kaeru-settings/package.json" ]] && command -v npm >/dev/null 2>&1; then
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
    if [[ "$OS" == "Darwin" ]]; then
      "$ROOT/platforms/macos/build-macos.sh" "$ROOT/dist"
    fi
    ;;
  install)
    if [[ "$OS" == "Darwin" ]]; then
      if [[ ! -d "$ROOT/dist/KaeruIME.app" ]]; then
        "$0" build
      fi
      exec "$ROOT/platforms/macos/install-macos.sh" "$@"
    else
      if [[ ! -x "$ROOT/target/release/kaeru-ime" || ! -x "$ROOT/target/release/kaeru-settings" ]]; then
        "$0" build
      fi
      exec "$ROOT/platforms/linux/install-ibus.sh" "$@"
    fi
    ;;
  uninstall)
    if [[ "$OS" == "Darwin" ]]; then
      exec "$ROOT/platforms/macos/uninstall-macos.sh" "$@"
    else
      exec "$ROOT/platforms/linux/uninstall-ibus.sh" "$@"
    fi
    ;;
  package)
    if [[ "$OS" == "Darwin" ]]; then
      if [[ ! -x "$ROOT/target/release/kaeru-ime" || ! -x "$ROOT/target/release/kaeru-settings" ]]; then
        "$0" build
      fi
      "$ROOT/scripts/release/package-macos.sh"
    else
      if [[ ! -x "$ROOT/target/release/kaeru-ime" || ! -x "$ROOT/target/release/kaeru-settings" ]]; then
        "$0" build
      fi
      "$ROOT/scripts/release/package-linux.sh"
      "$ROOT/scripts/release/build-linux-deb.sh"
      echo ""
      echo "[kaeru.sh] Packages created in dist/:"
      ls -lh "$ROOT/dist/kaeru-ime_0.4.2_amd64.deb" "$ROOT/dist/kaeru-ime-linux-x64.tar.gz"
    fi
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
