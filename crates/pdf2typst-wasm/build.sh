#!/bin/sh
# Builds the browser demo's WebAssembly module into pdf2typst/pkg.
#
#   ./build.sh                 tract only
#   ./build.sh burn            + Burn on the CPU (Flex)
#   ./build.sh burn-gpu        + Burn on the CPU and on WebGPU
#
# then serve pdf2typst/, e.g.  python3 -m http.server -d pdf2typst 8080
set -e
cd "$(dirname "$0")"
features="$1"
RUSTFLAGS='-C target-feature=+simd128' \
  wasm-pack build --target web --out-dir pdf2typst/pkg --release --no-typescript --no-pack \
  ${features:+-- --features "$features"}
