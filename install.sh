#!/usr/bin/env bash
# One-line installer for Kaeru IME (macOS & Linux).
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/yuru-lab/kaeru-ime/main/install.sh | bash
#
# Environment overrides:
#   KAERU_REPO    GitHub repository (default: yuru-lab/kaeru-ime)
#   KAERU_VERSION Release tag to install (default: latest)
#   KAERU_METHOD  Linux install method: auto (default: deb on Debian/Ubuntu, else tarball), deb, or tarball
set -euo pipefail

REPO="${KAERU_REPO:-yuru-lab/kaeru-ime}"
VERSION="${KAERU_VERSION:-latest}"
METHOD="${KAERU_METHOD:-auto}"

OS="$(uname -s)"
ARCH="$(uname -m)"

need_cmd() {
  if ! command -v "$1" >/dev/null 2>&1; then
    echo "Error: required command not found: $1" >&2
    exit 1
  fi
}

need_cmd curl
need_cmd tar

if [[ "$VERSION" == "latest" ]]; then
  BASE_URL="https://github.com/${REPO}/releases/latest/download"
else
  BASE_URL="https://github.com/${REPO}/releases/download/${VERSION}"
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

verify_sha256() {
  local file="$1"
  local sha_url="$2"
  local sha_file="${file}.sha256"
  if curl -fsSL "$sha_url" -o "$sha_file" 2>/dev/null; then
    local expected actual
    expected="$(awk '{print $1}' "$sha_file" | tr -d '\r\n')"
    if command -v shasum >/dev/null 2>&1; then
      actual="$(shasum -a 256 "$file" | awk '{print $1}')"
    elif command -v sha256sum >/dev/null 2>&1; then
      actual="$(sha256sum "$file" | awk '{print $1}')"
    else
      return 0
    fi
    if [[ -n "$expected" && "$expected" != "$actual" ]]; then
      echo "Error: SHA256 checksum mismatch for $(basename "$file")" >&2
      echo "  expected: $expected" >&2
      echo "  actual:   $actual" >&2
      exit 1
    fi
    echo "[OK] Verified SHA256: $(basename "$file")"
  fi
}

case "$OS" in
  Darwin)
    case "$ARCH" in
      arm64|aarch64) ASSET="kaeru-ime-macos-arm64.tar.gz"; SHA_ASSET="kaeru-ime-macos-arm64.sha256" ;;
      x86_64)        ASSET="kaeru-ime-macos-x86_64.tar.gz"; SHA_ASSET="kaeru-ime-macos-x86_64.sha256" ;;
      *) echo "Error: unsupported macOS architecture: $ARCH" >&2; exit 1 ;;
    esac
    echo "[Kaeru IME] Downloading ${ASSET} (${VERSION})..."
    curl -fL --retry 3 --progress-bar "${BASE_URL}/${ASSET}" -o "${TMP_DIR}/${ASSET}"
    verify_sha256 "${TMP_DIR}/${ASSET}" "${BASE_URL}/${SHA_ASSET}"

    tar -xzf "${TMP_DIR}/${ASSET}" -C "$TMP_DIR"
    PACK_DIR="$(find "$TMP_DIR" -maxdepth 1 -type d -name 'kaeru-ime-macos-*' | head -n 1)"
    if [[ -z "$PACK_DIR" || ! -x "$PACK_DIR/install.sh" ]]; then
      echo "Error: extracted archive missing install.sh" >&2
      exit 1
    fi
    "$PACK_DIR/install.sh" "$@"
    ;;

  Linux)
    case "$ARCH" in
      x86_64|amd64) ;;
      *) echo "Error: unsupported Linux architecture: $ARCH (currently x86_64 only)" >&2; exit 1 ;;
    esac

    if [[ "$METHOD" == "auto" ]]; then
      if command -v apt-get >/dev/null 2>&1 && command -v dpkg >/dev/null 2>&1; then
        METHOD="deb"
      else
        METHOD="tarball"
      fi
    fi

    if [[ "$METHOD" == "deb" ]]; then
      # Resolve exact tag version for `.deb` filename when VERSION=latest
      DEB_VER=""
      if [[ "$VERSION" == "latest" ]]; then
        TAG="$(curl -fsSL "https://api.github.com/repos/${REPO}/releases/latest" \
          | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1 || true)"
        DEB_VER="${TAG#v}"
      else
        DEB_VER="${VERSION#v}"
      fi
      if [[ -z "$DEB_VER" ]]; then
        echo "Cannot determine the deb version from '$VERSION'. Check GitHub connectivity or specify a published KAERU_VERSION." >&2
        exit 1
      fi
      ASSET="kaeru-ime_${DEB_VER}_amd64.deb"
      SHA_ASSET="${ASSET}.sha256"
      echo "[Kaeru IME] Downloading ${ASSET}..."
      curl -fL --retry 3 --progress-bar "${BASE_URL}/${ASSET}" -o "${TMP_DIR}/${ASSET}"
      verify_sha256 "${TMP_DIR}/${ASSET}" "${BASE_URL}/${SHA_ASSET}"
      echo "[Kaeru IME] Installing ${ASSET} via apt (requires sudo)..."
      sudo apt-get update -qq || true
      sudo apt-get install -y "${TMP_DIR}/${ASSET}"
    else
      ASSET="kaeru-ime-linux-x64.tar.gz"
      SHA_ASSET="kaeru-ime-linux-x64.sha256"
      echo "[Kaeru IME] Downloading ${ASSET} (${VERSION})..."
      curl -fL --retry 3 --progress-bar "${BASE_URL}/${ASSET}" -o "${TMP_DIR}/${ASSET}"
      verify_sha256 "${TMP_DIR}/${ASSET}" "${BASE_URL}/${SHA_ASSET}"
      tar -xzf "${TMP_DIR}/${ASSET}" -C "$TMP_DIR"
      "$TMP_DIR/kaeru-ime-linux-x64/install.sh" "$@"
    fi
    ;;

  *)
    echo "Error: unsupported OS: $OS (on Windows, use KaeruIME-Setup-x64.exe from GitHub Releases)" >&2
    exit 1
    ;;
esac
