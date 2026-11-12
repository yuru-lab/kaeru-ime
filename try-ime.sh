#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
ai=false
sample=false
port=8876
dict=""
while (($#)); do
  case "$1" in
    --ai) ai=true; shift ;;
    --sample) sample=true; shift ;;
    --port) [[ $# -ge 2 ]] || { echo '--port requires a value' >&2; exit 2; }; port=$2; shift 2 ;;
    --dictionary) [[ $# -ge 2 ]] || { echo '--dictionary requires a path' >&2; exit 2; }; dict=$2; shift 2 ;;
    --help) echo 'Usage: ./try-ime.sh [--ai | --sample] [--port 8876] [--dictionary PATH]'; echo 'Default: actual Mozc. --ai: explicit experimental zenz tokenizer compatibility, 500 ms budget. --sample: sample dictionary without AI. --dictionary: optional TSV user dictionary.'; exit 0 ;;
    *) echo 'Unknown option. Use --help.' >&2; exit 2 ;;
  esac
done
[[ "$port" =~ ^[0-9]+$ ]] && ((port >= 1 && port <= 65535)) || { echo 'Port must be 1..65535' >&2; exit 2; }
args=(serve --port "$port")
if [[ -n "$dict" ]]; then
  args+=(--dictionary "$dict")
fi
if $sample; then
  ! $ai || { echo '--sample and --ai cannot be combined' >&2; exit 2; }
else
  [[ -x .experiments/mozc/bin/mozc_candidate_bridge && -f .experiments/mozc/bin/mozc.data ]] || {
    echo 'Mozc has not been built. Follow docs/RESIDENT_REPRODUCE.md, or explicitly choose --sample.' >&2; exit 1;
  }
  args+=(--mozc-worker .experiments/mozc/bin/mozc_candidate_bridge --mozc-data .experiments/mozc/bin/mozc.data --mozc-budget-ms 500)
fi
if $ai; then
  [[ -x .experiments/resident_zenz/resident-zenz && -f models/zenz-v3.2-xsmall-Q5_K_M.gguf ]] || {
    echo 'Local zenz assets missing. Follow docs/RESIDENT_REPRODUCE.md; nothing is downloaded automatically.' >&2; exit 1;
  }
  echo 'Explicit experiment: zenz tokenizer compatibility override. The 500 ms budget is for trying interaction, not a performance guarantee.' >&2
  args+=(--resident-worker .experiments/resident_zenz/resident-zenz --model models/zenz-v3.2-xsmall-Q5_K_M.gguf --zenz-tokenizer-compat --budget-ms 500)
fi
exec ./run.sh "${args[@]}"
