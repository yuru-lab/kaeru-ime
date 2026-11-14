#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
ai=false
sample=false
dict=""
xml=false
attach_desktop=false
while (($#)); do
  case "$1" in
    --ai) ai=true; shift ;;
    --sample) sample=true; shift ;;
    --dictionary) [[ $# -ge 2 ]] || { echo '--dictionary requires a path' >&2; exit 2; }; dict=$2; shift 2 ;;
    --xml) xml=true; shift ;;
    --attach-desktop) attach_desktop=true; shift ;;
    --help)
      echo 'Usage: ./try-ibus.sh [--ai | --sample] [--dictionary PATH] [--xml] [--attach-desktop]'
      echo 'Runs the local Rust IBus component (org.freedesktop.IBus.KaeruIme / engine: kaeru-ime).'
      echo 'By default requires IBUS_ADDRESS to be set to an isolated ibus-daemon socket.'
      echo 'Pass --attach-desktop only if you intentionally want to register on the current desktop IBus bus.'
      exit 0
      ;;
    *) echo 'Unknown option. Use --help.' >&2; exit 2 ;;
  esac
done
if $xml; then
  exec ./run.sh ibus-xml --exec "$(pwd)/try-ibus.sh --ai --attach-desktop"
fi
if ! $attach_desktop && [[ -z "${IBUS_ADDRESS:-}" ]]; then
  echo 'Refusing to attach to the desktop IBus session without explicit IBUS_ADDRESS or --attach-desktop.' >&2
  echo 'For isolated verification, run: /usr/bin/python3 tests/ibus_e2e.py' >&2
  exit 2
fi
args=(ibus)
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
  args+=(--resident-worker .experiments/resident_zenz/resident-zenz --model models/zenz-v3.2-xsmall-Q5_K_M.gguf --zenz-tokenizer-compat --budget-ms 500)
fi
exec ./run.sh "${args[@]}"
