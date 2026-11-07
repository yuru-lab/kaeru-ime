#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
SOURCE="${LLAMA_SOURCE:-.experiments/llama.cpp-0.9.0}"
LIB="${LLAMA_LIB:-.experiments/llama-build/bin}"
mkdir -p .experiments/resident_zenz
c++ -std=c++17 -O2 -Wall -Wextra -Werror -pthread -I"$SOURCE/include" -I"$SOURCE/ggml/include" native/resident_zenz/worker.cpp -L"$LIB" -Wl,-rpath,"$(realpath "$LIB")" -lllama -lggml -lggml-base -o .experiments/resident_zenz/resident-zenz
