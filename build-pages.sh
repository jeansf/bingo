#!/usr/bin/env bash
set -euo pipefail

wasm-pack build --target web --release

rm -rf docs
mkdir -p docs/pkg docs/vendor
cp index.html styles.css docs/
cp vendor/peerjs.min.js docs/vendor/
cp pkg/bingo_wasm.js pkg/bingo_wasm_bg.wasm pkg/bingo_wasm.d.ts docs/pkg/
touch docs/.nojekyll

echo "Build concluído em ./docs"
