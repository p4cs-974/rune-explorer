#!/usr/bin/env bash
# disk-image.sh APP OUT.dmg
# Puts APP in a compressed disk image laid out by packaging/disk-image/settings.py. Needs uv.
set -euo pipefail

if [ "$#" -ne 2 ]; then
  echo "usage: $0 APP OUT.dmg" >&2
  exit 2
fi
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")/../packaging/disk-image" && pwd)"
rm -f "$2"
uvx --quiet dmgbuild@1.6.7 -s "$HERE/settings.py" -D here="$HERE" -D app="$1" "Rune Explorer" "$2"
