#!/usr/bin/env bash
# Zero-to-Ready Installer for Kaeru IME on macOS (InputMethodKit).
# Supports both standalone Release tarball (`kaeru-ime-macos-*.tar.gz`) and source repo layout.
set -euo pipefail
if [[ -n "${KAERU_BREW_TRANSACTION:-}" ]]; then
  cd "$(dirname "${BASH_SOURCE[0]}")"
  action=install
  source ./brew-update.sh
fi

CHANNEL=archive
CASK_VERSION=""
CASK_SHA=""
LEXICON_ARCHIVE=""
SKIP_MODEL_DOWNLOAD=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --homebrew) CHANNEL=homebrew; CASK_VERSION="$2"; CASK_SHA="$3"; shift 3 ;;
    --lexicon) LEXICON_ARCHIVE="$2"; shift 2 ;;
    --skip-model-download) SKIP_MODEL_DOWNLOAD=1; shift ;;
    *) echo "Unknown argument: $1" >&2; exit 2 ;;
  esac
done

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
IM_DIR="$HOME/Library/Input Methods"
APP_DST="$IM_DIR/KaeruIME.app"
APP_SUPPORT="$HOME/Library/Application Support/kaeru-ime"
LEX_DST="$APP_SUPPORT/lexicon"
MODEL_DST_DIR="$APP_SUPPORT/models/kaeru-v2-20m"

if [[ -d "$HERE/KaeruIME.app" ]]; then
  IS_RELEASE=1
  APP_SRC="$HERE/KaeruIME.app"
  DL_SCRIPT="$HERE/download-model.sh"
  REPO_LEX_SRC=""
  REPO_MODEL_SRC=""
else
  IS_RELEASE=0
  CHANNEL=source
  ROOT="$(cd "$HERE/../.." && pwd)"
  APP_SRC="$ROOT/dist/KaeruIME.app"
  if [[ ! -d "$APP_SRC" ]]; then
    "$ROOT/platforms/macos/build-macos.sh" "$ROOT/dist"
  fi
  DL_SCRIPT="$ROOT/scripts/release/download-model.sh"
  REPO_LEX_SRC="$ROOT/.experiments/v2-assets/lexicon"
  REPO_MODEL_SRC="$ROOT/models/kaeru-v2-20m"
fi

fail() {
  echo "install-macos: $*. Check the package and the original installation method before retrying." >&2
  exit 1
}

SETTINGS_DST="$HOME/Applications/Kaeru Settings.app"
RECEIPT="$IM_DIR/.kaeru-receipt"
IME_STAGE="$IM_DIR/.kaeru-install"
SETTINGS_STAGE="$HOME/Applications/.kaeru-install"
for dir in "$HOME" "$HOME/Library" "$IM_DIR" "$HOME/Applications"; do
  [[ ! -L "$dir" ]] || fail "Refusing linked destination $dir"
  mkdir -p "$dir"
  [[ -O "$dir" ]] || fail "Expected an owned directory at $dir"
done
mkdir -m 700 "$IME_STAGE" || fail "Installation active or interrupted. Inspect $IME_STAGE before repair"
if ! mkdir -m 700 "$SETTINGS_STAGE"; then
  rmdir "$IME_STAGE"
  fail "Unexpected staging directory. Inspect $SETTINGS_STAGE before repair"
fi

applying=0
restore() {
  local stage="$1" dest="$2"
  if [[ ! -e "$stage/new.app" && -e "$dest" ]]; then
    mv "$dest" "$stage/new.app" || return 1
  fi
  if [[ -e "$stage/previous.app" ]]; then
    mv "$stage/previous.app" "$dest" || return 1
  fi
}
finish() {
  local status=$?
  trap - EXIT
  trap '' INT TERM HUP
  # Publishing the receipt is the last rename, and the commit point.
  if [[ "$applying" == 1 && -f "$IME_STAGE/receipt" ]]; then
    if ! restore "$SETTINGS_STAGE" "$SETTINGS_DST" || ! restore "$IME_STAGE" "$APP_DST"; then
      fail "Rollback incomplete. Keep $IME_STAGE and $SETTINGS_STAGE for repair"
    fi
    echo "install-macos: replacement failed. Prior files restored. Check the error above before retrying." >&2
  fi
  rm -rf "$SETTINGS_STAGE" "$IME_STAGE"
  exit "$status"
}
trap finish EXIT
trap 'exit 1' INT TERM HUP

for path in "$APP_DST" "$SETTINGS_DST" "$RECEIPT"; do
  [[ ! -L "$path" && ( ! -e "$path" || -O "$path" ) ]] || fail "Linked or unowned $path"
done
if [[ "$CHANNEL" == homebrew ]]; then
  [[ "$HERE" == */Caskroom/kaeru-ime/"$CASK_VERSION"/kaeru-ime-macos-arm64 &&
     "$CASK_SHA" =~ ^[a-f0-9]{64}$ ]] || fail "Expected a versioned Homebrew staging path and archive checksum"
  prefix="${HERE%/Caskroom/*}"
  recipe="${HOMEBREW_REPOSITORY:-$prefix}/Library/Taps/yuru-lab/homebrew-tap/Casks/kaeru-ime.rb"
  [[ -f "$recipe" && ! -L "$recipe" ]] &&
    grep -Fxq "  version \"$CASK_VERSION\"" "$recipe" &&
    grep -Fxq "  sha256 arm: \"$CASK_SHA\"" "$recipe" &&
    grep -Fxq '  url "https://github.com/yuru-lab/kaeru-ime/releases/download/v#{version}/kaeru-ime-macos-#{arch}.tar.gz"' "$recipe" ||
    fail "Expected yuru-lab/tap recipe for $CASK_VERSION and the matching archive. Refresh the tap"
elif [[ "$HERE" == */Caskroom/kaeru-ime/* || -d /opt/homebrew/Caskroom/kaeru-ime ||
        -d /usr/local/Caskroom/kaeru-ime || ( -n "${HOMEBREW_PREFIX:-}" && -d "$HOMEBREW_PREFIX/Caskroom/kaeru-ime" ) ]]; then
  fail "Found a Homebrew installation. Use brew upgrade --cask yuru-lab/tap/kaeru-ime"
fi

check_app() {
  local app="$1" identifier="$2" plist="$1/Contents/Info.plist"
  [[ -d "$app" && ! -L "$app" ]] || fail "Missing or linked bundle $app"
  codesign --verify --deep --strict "$app" || fail "Signature verification failed for $app"
  [[ "$(plutil -extract CFBundleIdentifier raw "$plist")" == "$identifier" ]] || fail "Expected $identifier at $app"
  VERSION="$(plutil -extract CFBundleShortVersionString raw "$plist")"
  [[ "$VERSION" =~ ^[0-9]+[.][0-9]+[.][0-9]+$ ]] || fail "Unexpected bundle version $VERSION"
}
check_pair() {
  check_app "$1" dev.kaeru.inputmethod.KaeruIME
  [[ -x "$1/Contents/MacOS/kaeru-ime" ]] || fail "Missing executable engine in $1"
  local ime_version="$VERSION"
  if [[ "$IS_RELEASE" == 1 || -e "$2" ]]; then
    check_app "$2" dev.kaeru.ime.settings
    [[ "$VERSION" == "$ime_version" ]] || fail "Settings $VERSION differs from IME $ime_version"
  fi
}
requirement() {
  codesign -d -r- "$1" 2>&1 | grep '^designated => ' || fail "Cannot read signing requirement for $1"
}

echo "[1/4] Staging and verifying Kaeru IME and Settings..."
cp -R "$APP_SRC" "$IME_STAGE/new.app"
embedded="$IME_STAGE/new.app/Contents/Resources/Kaeru Settings.app"
if [[ -d "$embedded" ]]; then
  cp -R "$embedded" "$SETTINGS_STAGE/new.app"
elif [[ -e "$SETTINGS_DST" ]]; then
  fail "Missing embedded Settings. Rebuild with ./kaeru.sh build --with-settings"
fi
check_pair "$IME_STAGE/new.app" "$SETTINGS_STAGE/new.app"
target="$VERSION"
if [[ "$CHANNEL" == homebrew ]]; then
  [[ "$target" == "$CASK_VERSION" ]] || fail "Homebrew expects $CASK_VERSION, got $target"
  printf '%s %s %s\n' "$CHANNEL" "$target" "$CASK_SHA" > "$IME_STAGE/receipt"
else
  printf '%s %s\n' "$CHANNEL" "$target" > "$IME_STAGE/receipt"
fi

chmod 600 "$IME_STAGE/receipt"
upgrade=0
if [[ -e "$APP_DST" || -e "$SETTINGS_DST" || -e "$RECEIPT" ]]; then
  upgrade=1
  check_pair "$APP_DST" "$SETTINGS_DST"
  if [[ -e "$RECEIPT" ]]; then
    [[ -f "$RECEIPT" ]] || fail "Expected a regular receipt at $RECEIPT"
    read -r method installed checksum index_hash < "$RECEIPT"
    [[ "$method" == "$CHANNEL" && "$installed" == "$VERSION" ]] ||
      fail "Recorded $method $installed, expected $CHANNEL $VERSION"
    expected="$method $installed"
    if [[ "$CHANNEL" == homebrew || ( "$CHANNEL" == archive && -n "$checksum" ) ]]; then
      [[ "$checksum" =~ ^[a-f0-9]{64}$ ]] || fail "Invalid $method receipt checksum"
      expected="$expected $checksum"
    fi
    if [[ -n "$index_hash" ]]; then
      [[ "$CHANNEL" == homebrew && "$index_hash" =~ ^[a-f0-9]{64}$ ]] || fail "Invalid signed receipt"
      expected="$expected $index_hash"
    fi
    printf '%s\n' "$expected" | cmp -s - "$RECEIPT" || fail "Malformed installation receipt"
  elif [[ "$CHANNEL" == homebrew ]]; then
    fail "Cannot establish Homebrew ownership of existing bundles"
  fi
  compare_requirement() {
    local previous next
    previous="$(requirement "$1")"
    next="$(requirement "$2")"
    [[ "$previous" == "$next" ]] || fail "Changed signing requirement for $1"
  }
  compare_requirement "$APP_DST/Contents/MacOS/kaeru-ime" "$IME_STAGE/new.app/Contents/MacOS/kaeru-ime"
  if [[ -e "$SETTINGS_DST" ]]; then
    compare_requirement "$SETTINGS_DST" "$SETTINGS_STAGE/new.app"
  fi
fi

echo "[2/4] Installing Kaeru IME and Settings..."
if [[ "$CHANNEL" == archive || "$CHANNEL" == homebrew ]]; then
  clients="$IM_DIR/.kaeru-clients"
  if [[ ! -e "$clients" && ! -e "$clients.id" ]]; then
    (umask 077; set -C; : > "$clients"; stat -f '%d:%i' "$clients" > "$clients.id")
  fi
  [[ -f "$clients" && ! -L "$clients" && -O "$clients" && -f "$clients.id" && ! -L "$clients.id" && -O "$clients.id" ]] &&
    stat -f '%d:%i' "$clients" | cmp -s - "$clients.id" || fail "Client lock changed. Check the original installation before repair"
fi
applying=1
if [[ -d "$APP_DST" ]]; then mv "$APP_DST" "$IME_STAGE/previous.app"; fi
mv "$IME_STAGE/new.app" "$APP_DST"
if [[ -d "$SETTINGS_DST" ]]; then mv "$SETTINGS_DST" "$SETTINGS_STAGE/previous.app"; fi
if [[ -d "$SETTINGS_STAGE/new.app" ]]; then mv "$SETTINGS_STAGE/new.app" "$SETTINGS_DST"; fi
check_pair "$APP_DST" "$SETTINGS_DST"
[[ "$VERSION" == "$target" ]] || fail "Installed $VERSION, expected $target"
if [[ "$upgrade" == 1 ]]; then
  if [[ -f "$DL_SCRIPT" ]]; then
    mkdir -p "$APP_SUPPORT"
    cp -f "$DL_SCRIPT" "$APP_SUPPORT/download-model.sh"
    chmod +x "$APP_SUPPORT/download-model.sh"
  fi
  mv "$IME_STAGE/receipt" "$RECEIPT"
  echo "[OK] Installed $target. Log out and back in to load the new version with your existing input sources."
  exit 0
fi

mkdir -p "$LEX_DST" "$(dirname "$MODEL_DST_DIR")"
if [[ -f "$DL_SCRIPT" ]]; then
  cp -f "$DL_SCRIPT" "$APP_SUPPORT/download-model.sh"
  chmod +x "$APP_SUPPORT/download-model.sh"
fi

echo "[3/4] Setting up lexicon assets in $LEX_DST..."
if [[ ! -f "$LEX_DST/vocab_trie.klex" ]]; then
  FOUND_LEX=""
  for cand in "$LEXICON_ARCHIVE" "$HERE/kaeru-lexicon.tar.gz" "$(dirname "$HERE")/kaeru-lexicon.tar.gz" "$HERE/kaeru-lexicon-v2.tar.gz" "$(dirname "$HERE")/kaeru-lexicon-v2.tar.gz"; do
    if [[ -n "$cand" && -f "$cand" ]]; then
      FOUND_LEX="$cand"
      break
    fi
  done
  if [[ -f "$APP_DST/Contents/Resources/lexicon/vocab_trie.klex" ]]; then
    cp -f "$APP_DST/Contents/Resources/lexicon"/* "$LEX_DST/"
  elif [[ -f "$HERE/lexicon/vocab_trie.klex" ]]; then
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

echo "[4/4] Checking Pure Rust v2 neural model pack (kaeru-v2-20m)..."
if [[ ! -f "$MODEL_DST_DIR/explorer.k3" || ! -f "$MODEL_DST_DIR/charlm.kclm" ]]; then
  if [[ -n "$REPO_MODEL_SRC" && -f "$REPO_MODEL_SRC/explorer.k3" && -f "$REPO_MODEL_SRC/charlm.kclm" ]]; then
    mkdir -p "$MODEL_DST_DIR"
    cp -f "$REPO_MODEL_SRC"/* "$MODEL_DST_DIR/"
  elif [[ "$SKIP_MODEL_DOWNLOAD" == "0" && -x "$APP_SUPPORT/download-model.sh" ]]; then
    "$APP_SUPPORT/download-model.sh" "$MODEL_DST_DIR"
  fi
fi

mv "$IME_STAGE/receipt" "$RECEIPT"

# Clean any stale KaeruIME mode entries from com.apple.inputsources (prevents IPInputSource nil-entry
# crashes if legacy mode IDs remain from older installs) before re-registering and enabling both modes.
python3 - <<'PY' >/dev/null 2>&1 || true
import os, plistlib, subprocess, time
p = os.path.expanduser("~/Library/Preferences/com.apple.inputsources.plist")
valid_modes = {"com.apple.inputmethod.Japanese", "com.apple.inputmethod.Roman"}
if os.path.exists(p):
    with open(p, "rb") as f:
        data = plistlib.load(f)
    arr = data.get("AppleEnabledThirdPartyInputSources")
    if isinstance(arr, list):
        has_stale = any(
            isinstance(item, dict)
            and item.get("Bundle ID") == "dev.kaeru.inputmethod.KaeruIME"
            and item.get("InputSourceKind") == "Input Mode"
            and item.get("Input Mode") not in valid_modes
            for item in arr
        )
        if has_stale:
            data["AppleEnabledThirdPartyInputSources"] = [
                item for item in arr
                if not (isinstance(item, dict) and item.get("Bundle ID") == "dev.kaeru.inputmethod.KaeruIME")
            ]
            with open(p, "wb") as f:
                plistlib.dump(data, f, fmt=plistlib.FMT_BINARY)
            subprocess.run(["defaults", "import", "com.apple.inputsources", p], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            time.sleep(0.5)
PY

# Refresh LaunchServices & Text Input Services and enable both Japanese & English modes immediately
LS_SUPPORT="/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support"
PATH="$PATH:$LS_SUPPORT" lsregister -f "$APP_DST" >/dev/null 2>&1 || true

if command -v swift >/dev/null 2>&1; then
  swift - <<'SWIFT' >/dev/null 2>&1 || true
import Carbon
import Foundation

let u = URL(fileURLWithPath: NSHomeDirectory() + "/Library/Input Methods/KaeruIME.app") as CFURL
_ = TISRegisterInputSource(u)

// On modern macOS, `TISEnableInputSource` silently ignores secondary modes of a third-party IM
// (`rc=0`, `enabled` remains `false`). `IPInputSource.setEnabled(true)` writes every mode to
// `com.apple.inputsources.plist` (`AppleEnabledThirdPartyInputSources`) just like System Settings.
// Retry briefly after `TISRegisterInputSource` so newly installed bundles are indexed first.
var enabledCount = 0
if let bundle = Bundle(path: "/System/Library/PrivateFrameworks/IntlPreferences.framework"),
   bundle.load(),
   let ipClass: AnyObject = NSClassFromString("IPInputSource")
{
    let targets: Set<String> = [
        "dev.kaeru.inputmethod.KaeruIME.Hiragana",
        "dev.kaeru.inputmethod.KaeruIME.Roman",
    ]
    for attempt in 0..<8 {
        if attempt > 0 {
            Thread.sleep(forTimeInterval: 0.4)
            _ = TISRegisterInputSource(u)
        }
        if let sorted = ipClass.perform(Selector(("sortedInputSources")))?.takeUnretainedValue() as? [NSObject] {
            var found = 0
            for src in sorted {
                let id = src.value(forKey: "inputSourceID") as? String ?? ""
                if targets.contains(id) {
                    src.setValue(true, forKey: "enabled")
                    found += 1
                }
            }
            if found > enabledCount {
                enabledCount = found
            }
            if found >= targets.count {
                break
            }
        }
    }
    CFPreferencesAppSynchronize("com.apple.inputsources" as CFString)
}

if enabledCount < 2,
   let list = TISCreateInputSourceList(nil, true)?.takeRetainedValue() as? [TISInputSource]
{
    for src in list {
        guard let ptr = TISGetInputSourceProperty(src, kTISPropertyInputSourceID) else { continue }
        let id = Unmanaged<CFString>.fromOpaque(ptr).takeUnretainedValue() as String
        if id.hasPrefix("dev.kaeru.inputmethod.KaeruIME.") {
            _ = TISEnableInputSource(src)
        }
    }
}
SWIFT
fi
killall -HUP TextInputMenuAgent >/dev/null 2>&1 || true
# Pre-launch KaeruIME silently in the background so it registers its XPC endpoint with
# imklaunchagent and pre-warms the local neural engine immediately after installation.
open -g "$APP_DST" >/dev/null 2>&1 || true

echo ""
echo "[OK] Kaeru IME installed to $APP_DST"
echo "     1. Open System Settings -> Keyboard -> Text Input -> Input Sources -> Edit... -> '+' -> Japanese -> Kaeru IME."
echo "     2. If the menu icon looks cached, run: killall -HUP TextInputMenuAgent"
