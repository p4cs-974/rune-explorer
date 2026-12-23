#!/usr/bin/env bash
# bundle.sh [--install]
# Builds the release binary and assembles "Rune Explorer.app" under the cargo target dir
# (target/ by default), signed with the persistent "Rune Explorer Local Signing" identity from
# scripts/signing-identity.sh. --install copies it to ~/Applications, makes it the only copy
# registered with LaunchServices and turns on its Finder Extension; without it, the bundle in the
# target dir is left unregistered.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

INSTALL=0
if [ "$#" -gt 1 ]; then
  echo "usage: $0 [--install]" >&2
  exit 2
fi
case "${1:-}" in
  "")
    ;;
  --install)
    INSTALL=1
    ;;
  *)
    echo "usage: $0 [--install]" >&2
    exit 2
    ;;
esac

APP_NAME="Rune Explorer"
BUNDLE_ID="br.com.p4cs.RuneExplorer"
KEYCHAIN="$HOME/Library/Keychains/rune-explorer-signing.keychain-db"
PASSWORD_FILE="$HOME/Library/Application Support/Rune Explorer/signing/keychain-password"

TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
case "$TARGET_DIR" in
  /*) ;;
  *) TARGET_DIR="$ROOT/$TARGET_DIR" ;;
esac
APP="$TARGET_DIR/$APP_NAME.app"
BIN="$TARGET_DIR/release/rune-explorer"

SAVED_SEARCH=()
SEARCH_CHANGED=0

restore_search_list() {
  if [ "$SEARCH_CHANGED" = 1 ] && [ "${#SAVED_SEARCH[@]}" -gt 0 ]; then
    security list-keychains -d user -s "${SAVED_SEARCH[@]}" >/dev/null || true
  fi
  SEARCH_CHANGED=0
}
trap restore_search_list EXIT

ADHOC=0
if [ "${RUNE_ADHOC_SIGN:-0}" = 1 ] || [ ! -f "$PASSWORD_FILE" ]; then
  ADHOC=1
fi

SHA1=""
if [ "$ADHOC" = 0 ]; then
  SHA1="$(scripts/signing-identity.sh --print-sha1 2>/dev/null || true)"
  if [ -z "$SHA1" ]; then
    ADHOC=1
  fi
fi

VERSION="$(sed -n 's/^[[:space:]]*version:[[:space:]]*"\([^"]*\)"/\1/p' app/package.blood | head -n 1)"
if [ -z "$VERSION" ]; then
  echo "bundle.sh: could not read the package version from app/package.blood" >&2
  exit 1
fi

swiftc_path="$(command -v swiftc || true)"
if [ -z "$swiftc_path" ]; then
  echo "bundle.sh: swiftc not found; install Xcode Command Line Tools" >&2
  exit 1
fi

export PATH="$HOME/.blood/bin:$PATH"
mkdir -p "$(dirname "$BIN")"
blood build app -o "$BIN"
if [ "${RUNE_RELEASE_STRIP:-0}" = 1 ]; then
  strip -x "$BIN" || true
fi

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/rune-explorer"
chmod 755 "$APP/Contents/MacOS/rune-explorer"
sed "s/@VERSION@/$VERSION/g" packaging/Info.plist > "$APP/Contents/Info.plist"
printf 'APPL????' > "$APP/Contents/PkgInfo"
cp brand/dist/macos/AppIcon-Split.icns "$APP/Contents/Resources/AppIcon.icns"
plutil -lint "$APP/Contents/Info.plist" >/dev/null
scripts/third-party-notices.py > "$APP/Contents/Resources/THIRD_PARTY_NOTICES.txt"

# Embedded Finder Sync extension; intermediates/caches stay under the target dir.
APPEX="$APP/Contents/PlugIns/FinderExtension.appex"
SWIFT_WORK="$TARGET_DIR/finder-extension"
mkdir -p "$APPEX/Contents/MacOS" "$SWIFT_WORK/module-cache"
swiftc packaging/finder-extension/FinderExtension.swift \
  -o "$APPEX/Contents/MacOS/FinderExtension" \
  -module-name FinderExtension \
  -parse-as-library -emit-executable -application-extension -O \
  -module-cache-path "$SWIFT_WORK/module-cache" \
  -target "$(uname -m)-apple-macosx13.0" \
  -framework AppKit -framework FinderSync \
  -Xlinker -e -Xlinker _NSExtensionMain
chmod 755 "$APPEX/Contents/MacOS/FinderExtension"
sed "s/@VERSION@/$VERSION/g" packaging/finder-extension/Info.plist > "$APPEX/Contents/Info.plist"
plutil -lint "$APPEX/Contents/Info.plist" >/dev/null

APPEX_BUNDLE_ID="$BUNDLE_ID.FinderExtension"
if [ "$ADHOC" = 1 ]; then
  codesign --force --sign - --identifier "$APPEX_BUNDLE_ID" \
    --entitlements packaging/finder-extension/FinderExtension.entitlements "$APPEX"
  codesign --force --sign - --identifier "$BUNDLE_ID" "$APP"
  codesign --verify --strict --deep "$APP"
else
  PW="$(tr -d '\r\n' < "$PASSWORD_FILE")"
  security unlock-keychain -p "$PW" "$KEYCHAIN"

  REQUIREMENT="=designated => identifier \"$BUNDLE_ID\" and certificate leaf = H\"$SHA1\""
  APPEX_REQUIREMENT="=designated => identifier \"$APPEX_BUNDLE_ID\" and certificate leaf = H\"$SHA1\""

  # Signs by the certificate's SHA-1, so no other certificate with the same name can be picked.
  sign_bundle() {
    local path="$1" identifier="$2" requirement="$3" entitlements="${4:-}"
    local args=(--force --sign "$SHA1" --keychain "$KEYCHAIN"
                --identifier "$identifier" --requirements "$requirement" --timestamp=none)
    if [ -n "$entitlements" ]; then
      args+=(--entitlements "$entitlements")
    fi

    local err
    err="$(codesign "${args[@]}" "$path" 2>&1)" && return 0

    local line
    SAVED_SEARCH=()
    while IFS= read -r line; do
      line="${line#"${line%%[![:space:]]*}"}"
      line="${line#\"}"
      line="${line%\"}"
      if [ -n "$line" ]; then
        SAVED_SEARCH+=("$line")
      fi
    done < <(security list-keychains -d user)
    SEARCH_CHANGED=1
    if [ "${#SAVED_SEARCH[@]}" -gt 0 ]; then
      security list-keychains -d user -s "${SAVED_SEARCH[@]}" "$KEYCHAIN" >/dev/null
    else
      security list-keychains -d user -s "$KEYCHAIN" >/dev/null
    fi
    if ! codesign "${args[@]}" "$path"; then
      printf '%s\n' "$err" >&2
      return 1
    fi
    restore_search_list
    return 0
  }

  # The nested extension is signed first, then the app (no --deep for signing).
  sign_bundle "$APPEX" "$APPEX_BUNDLE_ID" "$APPEX_REQUIREMENT" \
    packaging/finder-extension/FinderExtension.entitlements
  sign_bundle "$APP" "$BUNDLE_ID" "$REQUIREMENT"

  codesign --verify --strict --deep "$APP"
  codesign -d --entitlements - "$APPEX" 2>&1
  codesign -d -r- "$APP" 2>&1
fi

LSREGISTER=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister

# Every copy of the app LaunchServices knows, one path per line. Launching by bundle id may pick
# any of them, so a stale build in some target/ folder can start instead of the installed app.
registered_copies() {
  "$LSREGISTER" -dump Bundle 2>/dev/null | awk -v id="$BUNDLE_ID" '
    /^path: / { path = $0; sub(/^path: +/, "", path); sub(/ \(0x[0-9a-f]+\)$/, "", path) }
    /^identifier: / && $2 == id { print path }'
}

if [ "$INSTALL" = 1 ]; then
  DEST_DIR="$HOME/Applications"
  DEST="$DEST_DIR/$APP_NAME.app"
  mkdir -p "$DEST_DIR"
  rm -rf "$DEST"
  /usr/bin/ditto "$APP" "$DEST"
  "$LSREGISTER" -f "$DEST"
  registered_copies | while IFS= read -r copy; do
    if [ "$copy" != "$DEST" ]; then
      "$LSREGISTER" -u "$copy" || true
      echo "Unregistered $copy"
    fi
  done
  # Registers the Finder Extension and turns it on, so its menu items need no visit to System
  # Settings.
  pluginkit -a "$DEST/Contents/PlugIns/FinderExtension.appex"
  pluginkit -e use -i "$APPEX_BUNDLE_ID"
  echo "Installed $DEST"
else
  # A development bundle must not answer for the installed app (an error here only means it
  # wasn't registered).
  "$LSREGISTER" -u "$APP" >/dev/null 2>&1 || true
fi
