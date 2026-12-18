#!/usr/bin/env bash
# bundle.sh [--install]
# Builds the release binary and assembles "Rune Explorer.app" under the cargo target dir
# (target/ by default), signed with the persistent "Rune Explorer Local Signing" identity from
# scripts/signing-identity.sh. --install copies it to ~/Applications and registers it with
# LaunchServices.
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
IDENTITY_NAME="Rune Explorer Local Signing"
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

ERR_LOG=""
SAVED_SEARCH=()
SEARCH_CHANGED=0

restore_search_list() {
  if [ "$SEARCH_CHANGED" = 1 ] && [ "${#SAVED_SEARCH[@]}" -gt 0 ]; then
    security list-keychains -d user -s "${SAVED_SEARCH[@]}" >/dev/null || true
  fi
  SEARCH_CHANGED=0
}

cleanup() {
  restore_search_list
  if [ -n "$ERR_LOG" ]; then
    rm -f "$ERR_LOG"
  fi
}
trap cleanup EXIT

SHA1="$(scripts/signing-identity.sh --print-sha1 2>/dev/null || true)"
if [ -z "$SHA1" ]; then
  echo "bundle.sh: no signing identity; run scripts/signing-identity.sh first" >&2
  exit 1
fi
if [ ! -f "$PASSWORD_FILE" ]; then
  echo "bundle.sh: missing $PASSWORD_FILE; run scripts/signing-identity.sh first" >&2
  exit 1
fi

VERSION="$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n 1)"
if [ -z "$VERSION" ]; then
  echo "bundle.sh: could not read the package version from Cargo.toml" >&2
  exit 1
fi

cargo build --release

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/rune-explorer"
chmod 755 "$APP/Contents/MacOS/rune-explorer"
sed "s/@VERSION@/$VERSION/g" packaging/Info.plist > "$APP/Contents/Info.plist"
printf 'APPL????' > "$APP/Contents/PkgInfo"
cp brand/dist/macos/AppIcon-Split.icns "$APP/Contents/Resources/AppIcon.icns"
plutil -lint "$APP/Contents/Info.plist" >/dev/null

PW="$(tr -d '\r\n' < "$PASSWORD_FILE")"
security unlock-keychain -p "$PW" "$KEYCHAIN"

REQUIREMENT="=designated => identifier \"$BUNDLE_ID\" and certificate leaf = H\"$SHA1\""
ERR_LOG="$(mktemp "${TMPDIR:-/tmp}/rune-explorer-codesign.XXXXXX")"

sign_app() {
  if codesign --force --sign "$IDENTITY_NAME" --keychain "$KEYCHAIN" \
      --identifier "$BUNDLE_ID" --requirements "$REQUIREMENT" --timestamp=none "$APP" \
      2>"$ERR_LOG"; then
    return 0
  fi

  # Some hosts cannot find the identity with --keychain alone: add the dedicated keychain to
  # the user search list just for this codesign call, then restore the previous list.
  local line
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
  if ! codesign --force --sign "$IDENTITY_NAME" \
      --identifier "$BUNDLE_ID" --requirements "$REQUIREMENT" --timestamp=none "$APP"; then
    cat "$ERR_LOG" >&2
    return 1
  fi
  restore_search_list
  return 0
}

sign_app

codesign --verify --strict "$APP"
codesign -d -r- "$APP" 2>&1

if [ "$INSTALL" = 1 ]; then
  DEST_DIR="$HOME/Applications"
  DEST="$DEST_DIR/$APP_NAME.app"
  mkdir -p "$DEST_DIR"
  rm -rf "$DEST"
  /usr/bin/ditto "$APP" "$DEST"
  /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$DEST"
  echo "Installed $DEST"
fi
