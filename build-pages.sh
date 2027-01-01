#!/usr/bin/env bash
set -euo pipefail

wasm-pack build --target web --release

rm -rf docs
mkdir -p docs/pkg docs/vendor
cp index.html styles.css docs/
cp vendor/peerjs.min.js docs/vendor/
cp pkg/bingo_wasm.js pkg/bingo_wasm_bg.wasm pkg/bingo_wasm.d.ts docs/pkg/
BUILD_VER=$(cat index.html styles.css pkg/bingo_wasm.js pkg/bingo_wasm_bg.wasm | sha256sum | cut -c1-12)
sed -i "s/__BUILD_VER__/$BUILD_VER/g" docs/index.html
touch docs/.nojekyll

echo "Build concluído em ./docs (v=$BUILD_VER)"
