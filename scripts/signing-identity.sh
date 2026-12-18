#!/usr/bin/env bash
# signing-identity.sh [--print-sha1]
# Idempotently creates one persistent self-signed code-signing identity, "Rune Explorer Local
# Signing", in its own keychain at ~/Library/Keychains/rune-explorer-signing.keychain-db (never
# the login keychain). The keychain password is generated once and kept 0600 under
# ~/Library/Application Support/Rune Explorer/signing/keychain-password. Prints the certificate
# SHA-1 (40 uppercase hex digits); --print-sha1 prints only that.
set -euo pipefail

IDENTITY_NAME="Rune Explorer Local Signing"
KEYCHAIN="$HOME/Library/Keychains/rune-explorer-signing.keychain-db"
PASSWORD_FILE="$HOME/Library/Application Support/Rune Explorer/signing/keychain-password"
WORK=""
SEARCH_LIST=()
SEARCH_DIRTY=0

die() {
  echo "signing-identity.sh: $*" >&2
  exit 1
}

cert_sha1() {
  local out
  out="$(security find-certificate -c "$IDENTITY_NAME" -Z "$KEYCHAIN" 2>/dev/null)" || return 1
  printf '%s\n' "$out" | awk '/SHA-1 hash:/ { print toupper($3); exit }'
}

restore_search_list() {
  if [ "$SEARCH_DIRTY" = 1 ]; then
    if [ "${#SEARCH_LIST[@]}" -gt 0 ]; then
      security list-keychains -d user -s "${SEARCH_LIST[@]}" >/dev/null || true
    fi
    SEARCH_DIRTY=0
  fi
}

cleanup() {
  restore_search_list
  if [ -n "$WORK" ]; then
    rm -rf "$WORK"
  fi
}
trap cleanup EXIT

case "${1:-}" in
  --print-sha1)
    sha="$(cert_sha1 || true)"
    if [ -z "$sha" ]; then
      die "no signing identity in $KEYCHAIN; run scripts/signing-identity.sh first"
    fi
    printf '%s\n' "$sha"
    exit 0
    ;;
  "")
    ;;
  *)
    die "usage: $0 [--print-sha1]"
    ;;
esac

sha="$(cert_sha1 || true)"
if [ -n "$sha" ]; then
  printf '%s\n' "$sha"
  exit 0
fi

umask 077

OPENSSL=""
if [ -x /usr/bin/openssl ]; then
  OPENSSL="/usr/bin/openssl"
elif command -v openssl >/dev/null 2>&1; then
  OPENSSL="$(command -v openssl)"
else
  die "openssl not found"
fi
ALT_OPENSSL=""
candidate="$(command -v openssl 2>/dev/null || true)"
if [ -n "$candidate" ] && [ "$candidate" != "$OPENSSL" ]; then
  ALT_OPENSSL="$candidate"
fi

TMP_ROOT="${TMPDIR:-/tmp}"
TMP_ROOT="${TMP_ROOT%/}"
WORK="$(mktemp -d "$TMP_ROOT/rune-explorer-signing.XXXXXX")"

mkdir -p "$(dirname "$PASSWORD_FILE")"
chmod 700 "$(dirname "$PASSWORD_FILE")"
if [ ! -s "$PASSWORD_FILE" ]; then
  "$OPENSSL" rand -hex 24 > "$PASSWORD_FILE"
fi
chmod 600 "$PASSWORD_FILE"
PW="$(tr -d '\r\n' < "$PASSWORD_FILE")"
[ -n "$PW" ] || die "password file is empty: $PASSWORD_FILE"

if [ -f "$KEYCHAIN" ]; then
  security set-keychain-settings "$KEYCHAIN"
  security unlock-keychain -p "$PW" "$KEYCHAIN" ||
    die "could not unlock $KEYCHAIN with $PASSWORD_FILE"
else
  while IFS= read -r line; do
    line="${line#"${line%%[![:space:]]*}"}"
    line="${line#\"}"
    line="${line%\"}"
    if [ -n "$line" ]; then
      SEARCH_LIST+=("$line")
    fi
  done < <(security list-keychains -d user)
  SEARCH_DIRTY=1
  # create-keychain adds the new keychain to the user search list; put the list back.
  security create-keychain -p "$PW" "$KEYCHAIN"
  restore_search_list
  security set-keychain-settings "$KEYCHAIN"
  security unlock-keychain -p "$PW" "$KEYCHAIN"
fi

cat > "$WORK/req.cnf" <<'EOF'
[req]
distinguished_name = dn
x509_extensions = codesign
prompt = no

[dn]
CN = Rune Explorer Local Signing

[codesign]
basicConstraints = critical, CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = codeSigning
EOF

if ! "$OPENSSL" req -x509 -newkey rsa:2048 -nodes -sha256 -days 3650 \
    -keyout "$WORK/key.pem" -out "$WORK/cert.pem" -config "$WORK/req.cnf" \
    > "$WORK/req.log" 2>&1; then
  cat "$WORK/req.log" >&2
  die "openssl req failed"
fi

p12_export() {
  local bin="$1" out="$2" help
  help="$("$bin" pkcs12 -help 2>&1 || true)"
  if [[ "$help" == *"-legacy"* ]]; then
    "$bin" pkcs12 -legacy -export -in "$WORK/cert.pem" -inkey "$WORK/key.pem" \
      -out "$out" -name "$IDENTITY_NAME" -passout "pass:$PW" >/dev/null 2>"$WORK/p12.log"
  else
    "$bin" pkcs12 -export -in "$WORK/cert.pem" -inkey "$WORK/key.pem" \
      -out "$out" -name "$IDENTITY_NAME" -passout "pass:$PW" >/dev/null 2>"$WORK/p12.log"
  fi
}

P12="$WORK/id.p12"
if ! p12_export "$OPENSSL" "$P12" ||
    ! security import "$P12" -k "$KEYCHAIN" -P "$PW" -T /usr/bin/codesign \
      >/dev/null 2>"$WORK/import.log"; then
  if [ -n "$ALT_OPENSSL" ]; then
    p12_export "$ALT_OPENSSL" "$P12" || {
      cat "$WORK/p12.log" >&2
      die "openssl pkcs12 failed"
    }
    security import "$P12" -k "$KEYCHAIN" -P "$PW" -T /usr/bin/codesign \
      >/dev/null 2>"$WORK/import.log" || {
      cat "$WORK/import.log" >&2
      die "security import failed"
    }
  else
    cat "$WORK/p12.log" >&2 2>/dev/null || true
    cat "$WORK/import.log" >&2 2>/dev/null || true
    die "could not import the signing identity"
  fi
fi

security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$PW" "$KEYCHAIN" >/dev/null

sha="$(cert_sha1 || true)"
[ -n "$sha" ] || die "imported the identity but could not read its certificate"
printf '%s\n' "$sha"
