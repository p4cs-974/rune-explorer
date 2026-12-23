#!/usr/bin/env bash
# release.sh
# Builds the download at p4cs.com.br/explorer: bundle.sh's signed app, with symbols stripped and
# this machine's paths left out of the binary, in the disk image disk-image.sh lays out.
# Replaces the previous one in site/public/explorer/download/. The site's download links carry the
# version, so update them in the same commit. Not notarized: that needs a paid Apple account.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

VERSION="$(sed -n 's/^[[:space:]]*version:[[:space:]]*"\([^"]*\)"/\1/p' app/package.blood | head -n 1)"
OUT="site/public/explorer/download"
DMG="$OUT/Rune-Explorer-$VERSION.dmg"
LIMIT=$((25 * 1024 * 1024)) # Cloudflare's largest static asset.

export CARGO_TARGET_DIR="$ROOT/target/dist"
export RUNE_RELEASE_STRIP=1
scripts/bundle.sh

APP="$CARGO_TARGET_DIR/Rune Explorer.app"

mkdir -p "$OUT"
rm -f "$OUT"/*.dmg
scripts/disk-image.sh "$APP" "$DMG"

SIZE="$(stat -f %z "$DMG")"
if [ "$SIZE" -gt "$LIMIT" ]; then
  echo "release.sh: $DMG is $SIZE bytes; Cloudflare serves at most $LIMIT" >&2
  exit 1
fi
echo "$DMG $SIZE bytes, sha256 $(shasum -a 256 "$DMG" | cut -d ' ' -f 1)"
