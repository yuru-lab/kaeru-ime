#!/usr/bin/env bash
# Zero-to-Ready Installer for Kaeru IME on macOS (InputMethodKit).
# Supports both standalone Release tarball (`kaeru-ime-macos-*.tar.gz`) and source repo layout.
set -euo pipefail

LEXICON_ARCHIVE=""
SKIP_MODEL_DOWNLOAD=0
while [[ $# -gt 0 ]]; do
  case "$1" in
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
MODEL_DST="$APP_SUPPORT/models/kaeru-large-Q5_K_M.gguf"

if [[ -d "$HERE/KaeruIME.app" ]]; then
  IS_RELEASE=1
  APP_SRC="$HERE/KaeruIME.app"
  DL_SCRIPT="$HERE/download-model.sh"
  REPO_LEX_SRC=""
  REPO_MODEL_SRC=""
else
  IS_RELEASE=0
  ROOT="$(cd "$HERE/../.." && pwd)"
  APP_SRC="$ROOT/dist/KaeruIME.app"
  if [[ ! -d "$APP_SRC" ]]; then
    "$ROOT/platforms/macos/build-macos.sh" "$ROOT/dist"
  fi
  DL_SCRIPT="$ROOT/scripts/release/download-model.sh"
  REPO_LEX_SRC="$ROOT/.experiments/v2-assets/lexicon"
  REPO_MODEL_SRC="$ROOT/models/kaeru-large-Q5_K_M.gguf"
fi

echo "[1/4] Stopping any running KaeruIME input method server..."
pkill -x KaeruIME >/dev/null 2>&1 || true
for _ in 1 2 3 4 5; do
  pgrep -x KaeruIME >/dev/null 2>&1 || break
  sleep 0.2
done
pkill -9 -x KaeruIME >/dev/null 2>&1 || true
pkill -f "KaeruIME.app/Contents/MacOS/kaeru-ime" >/dev/null 2>&1 || true
sleep 0.2

echo "[2/4] Installing KaeruIME.app into $IM_DIR..."
mkdir -p "$IM_DIR" "$LEX_DST" "$(dirname "$MODEL_DST")" "$HOME/Applications"
rm -rf "$APP_DST"
cp -R "$APP_SRC" "$APP_DST"
xattr -dr com.apple.quarantine "$APP_DST" >/dev/null 2>&1 || true
if [[ -d "$APP_SRC/Contents/Resources/Kaeru Settings.app" ]]; then
  rm -rf "$HOME/Applications/Kaeru Settings.app"
  cp -R "$APP_SRC/Contents/Resources/Kaeru Settings.app" "$HOME/Applications/Kaeru Settings.app"
elif [[ -d "$(dirname "$APP_SRC")/Kaeru Settings.app" ]]; then
  rm -rf "$HOME/Applications/Kaeru Settings.app"
  cp -R "$(dirname "$APP_SRC")/Kaeru Settings.app" "$HOME/Applications/Kaeru Settings.app"
fi
if [[ -d "$HOME/Applications/Kaeru Settings.app" ]]; then
  xattr -dr com.apple.quarantine "$HOME/Applications/Kaeru Settings.app" >/dev/null 2>&1 || true
  if command -v codesign >/dev/null 2>&1; then
    codesign --force --deep --sign - "$HOME/Applications/Kaeru Settings.app" >/dev/null 2>&1 || true
  fi
fi
[[ -f "$DL_SCRIPT" ]] && cp -f "$DL_SCRIPT" "$APP_SUPPORT/download-model.sh" && chmod +x "$APP_SUPPORT/download-model.sh"

echo "[3/4] Setting up lexicon & Micro-GraphRAG assets in $LEX_DST..."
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

echo "[4/4] Checking neural model (kaeru-large, CC-BY-SA 4.0)..."
if [[ ! -f "$MODEL_DST" ]]; then
  if [[ -n "$REPO_MODEL_SRC" && -f "$REPO_MODEL_SRC" ]]; then
    cp -f "$REPO_MODEL_SRC" "$MODEL_DST"
  elif [[ "$SKIP_MODEL_DOWNLOAD" == "0" && -x "$APP_SUPPORT/download-model.sh" ]]; then
    "$APP_SUPPORT/download-model.sh" large "$MODEL_DST"
  fi
fi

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
LSREG="/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"
[[ -x "$LSREG" ]] && "$LSREG" -f "$APP_DST" >/dev/null 2>&1 || true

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
