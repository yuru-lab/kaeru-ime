#!/usr/bin/env bash
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
WORK="$ROOT/.experiments/mozc"
if (( $# )); then
  echo 'usage: run.sh < framed-requests > framed-responses (no readings in arguments)' >&2
  exit 2
fi
PROFILE=$(mktemp -d "$WORK/stdio-profile.XXXXXXXX")
trap 'rm -rf -- "$PROFILE"' EXIT
"$WORK/bin/mozc_candidate_bridge" --stdio "$WORK/bin/mozc.data" "$PROFILE"
