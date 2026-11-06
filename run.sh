#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
if [ -x .toolchain/cargo/bin/cargo ]; then
  export CARGO_HOME="$PWD/.toolchain/cargo" RUSTUP_HOME="$PWD/.toolchain/rustup"
  export PATH="$CARGO_HOME/bin:$PATH"
fi
exec cargo run --release -- "$@"
