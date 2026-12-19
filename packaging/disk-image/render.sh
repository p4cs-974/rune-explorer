#!/usr/bin/env bash
# render.sh
# Regenerates background.tiff (1x and 2x) from background.svg. Needs librsvg and libtiff.
set -euo pipefail
cd "$(dirname "$0")"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
for scale in 1 2; do
  dpi=$((72 * scale))
  rsvg-convert --zoom "$scale" background.svg -o "$tmp/$scale.png"
  sips -s format tiff -s dpiWidth "$dpi" -s dpiHeight "$dpi" "$tmp/$scale.png" --out "$tmp/$scale.tiff" >/dev/null
done
tiffutil -cathidpicheck "$tmp/1.tiff" "$tmp/2.tiff" -out background.tiff
# tiffutil can copy the first image's resolution to both directories.
tiffset -d 1 -s XResolution 144 background.tiff
tiffset -d 1 -s YResolution 144 background.tiff
