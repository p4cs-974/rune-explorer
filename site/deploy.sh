#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")"
out=public/explorer
brand=../brand/dist
cp "$brand"/web/{icon-512.png,icon-192.png,favicon.ico,favicon-32.png,apple-touch-icon.png} "$brand/social-preview.png" "$out/"
mono=https://raw.githubusercontent.com/anomalyco/openmono/6a91729ee0fcdd22894bac658db77145cf128401
curl -fsSL --retry 3 "$mono/fonts/OpenMono/woff2/OpenMono-Regular.woff2" -o "$out/OpenMono-Regular.woff2"
curl -fsSL --retry 3 "$mono/OFL.txt" -o "$out/OFL.txt"
if [[ ${1:-} != --build-only ]]; then
  npx wrangler deploy
fi
