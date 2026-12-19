#!/usr/bin/env bash
# release.sh
# Builds the download at p4cs.com.br/explorer: bundle.sh's signed app, with symbols stripped and
# this machine's paths left out of the binary, in a disk image with a link to /Applications.
# Replaces the previous one in site/public/explorer/download/. The site's download links carry the
# version, so update them in the same commit. Not notarized: that needs a paid Apple account.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

VERSION="$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n 1)"
OUT="site/public/explorer/download"
DMG="$OUT/Rune-Explorer-$VERSION.dmg"
LIMIT=$((25 * 1024 * 1024)) # Cloudflare's largest static asset.

export CARGO_TARGET_DIR="$ROOT/target/dist"
export CARGO_PROFILE_RELEASE_STRIP=symbols
export RUSTFLAGS="--remap-path-prefix=$ROOT=/rune-explorer --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo --remap-path-prefix=$HOME=/home"
scripts/bundle.sh

APP="$CARGO_TARGET_DIR/Rune Explorer.app"
if grep -rqaF "$HOME" "$APP"; then
  echo "release.sh: the bundle mentions $HOME:" >&2
  grep -rlaF "$HOME" "$APP" >&2
  exit 1
fi

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
/usr/bin/ditto "$APP" "$STAGE/Rune Explorer.app"
ln -s /Applications "$STAGE/Applications"
mkdir -p "$OUT"
rm -f "$OUT"/*.dmg
hdiutil create -quiet -fs HFS+ -format ULMO -volname "Rune Explorer" -srcfolder "$STAGE" "$DMG"

SIZE="$(stat -f %z "$DMG")"
if [ "$SIZE" -gt "$LIMIT" ]; then
  echo "release.sh: $DMG is $SIZE bytes; Cloudflare serves at most $LIMIT" >&2
  exit 1
fi
echo "$DMG $SIZE bytes, sha256 $(shasum -a 256 "$DMG" | cut -d ' ' -f 1)"
