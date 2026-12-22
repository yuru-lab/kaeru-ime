#!/usr/bin/env bash
# Submit a Developer ID signed app to Apple's notary service and staple the ticket.
# Usage: notarize-macos.sh <path to .app>
# Needs APPLE_API_KEY_PATH (.p8 file), APPLE_API_KEY_ID and APPLE_API_ISSUER_ID (App Store Connect team key).
set -euo pipefail

APP="${1:?Usage: notarize-macos.sh <path to .app>}"
for name in APPLE_API_KEY_PATH APPLE_API_KEY_ID APPLE_API_ISSUER_ID; do
  if [[ -z "${!name:-}" ]]; then
    echo "[notarize] $name is empty. A Developer ID package must be notarized before release. Set it from the App Store Connect team key and retry." >&2
    exit 1
  fi
done
AUTH=(--key "$APPLE_API_KEY_PATH" --key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_API_ISSUER_ID")

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
ditto -c -k --keepParent "$APP" "$WORK/app.zip"

echo "[notarize] Submitting $(basename "$APP") to Apple (up to 20 minutes)..."
RC=0
xcrun notarytool submit "$WORK/app.zip" "${AUTH[@]}" --wait --timeout 20m --output-format json > "$WORK/result.json" || RC=$?
field() {
  python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get(sys.argv[2],""))' "$WORK/result.json" "$1" 2>/dev/null || true
}
ID="$(field id)"
STATUS="$(field status)"
if [[ "$RC" -ne 0 || "$STATUS" != "Accepted" ]]; then
  echo "[notarize] Not accepted: status '${STATUS:-none}' (expected Accepted), notarytool exit $RC, submission '${ID:-none}'." >&2
  cat "$WORK/result.json" >&2
  if [[ -n "$ID" ]]; then
    xcrun notarytool log "$ID" "${AUTH[@]}" >&2 || true
    echo "[notarize] Fix the issues listed above and rebuild. If Apple had not finished, run the release again." >&2
  else
    echo "[notarize] No submission ID was returned. See the notarytool message above. For an authentication error, check the three APPLE_API_* values and that the key is a team key with Developer access. For a timeout or network error, run the release again." >&2
  fi
  exit 1
fi
xcrun stapler staple "$APP"
echo "[notarize] Accepted and stapled (submission $ID)."
