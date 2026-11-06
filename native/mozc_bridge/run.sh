#!/usr/bin/env bash
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
WORK="$ROOT/.experiments/mozc"
mkdir -p "$WORK/profile"
exec "$WORK/bin/mozc_candidate_bridge" "$WORK/bin/mozc.data" "$WORK/profile" "$@"
