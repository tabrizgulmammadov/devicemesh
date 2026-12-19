#!/bin/sh
# Signs the desktop helper with a key made on this Mac (ADR 0037), run as root by the .pkg postinstall.
# macOS ties the Screen Recording and Accessibility permissions to the program's signature. The release
# signs ad hoc, so each update is a new program to macOS and the permissions stop working. A signature
# with the same certificate on every install keeps them. The key never leaves this Mac.
# Usage: sign-helper.sh FILE [DIR]. DIR (default below) holds the key; only root may read it.
set -eu
file=$1
dir=${2:-"/Library/Application Support/DeviceMesh/signing"}
name="DeviceMesh local signing"
id=io.github.tabrizgulmammadov.devicemesh.desktop
kc="$dir/signing.keychain-db"
pwfile="$dir/keychain-password"

umask 077
mkdir -p "$dir"
chmod 0700 "$dir"

# codesign finds no identity in a keychain that is not on the search list, and create-keychain adds one there.
# Root's list goes back to what it was when this script ends.
list=$(security list-keychains -d user | sed 's/^ *"//; s/"$//')
restore() {
    # shellcheck disable=SC2086 # split at line ends only: one keychain path a line
    (IFS='
'; security list-keychains -d user -s $list)
}
trap 'restore; rm -rf "${tmp:-}"' EXIT

# Make the key once, in a keychain of its own: the System keychain would ask for a password in a window.
if [ ! -f "$kc" ] || [ ! -s "$pwfile" ]; then
    rm -f "$kc" "$pwfile"
    tmp=$(mktemp -d)
    openssl rand -hex 32 >"$pwfile"
    cat >"$tmp/cert.cnf" <<CNF
[req]
distinguished_name = dn
prompt = no
x509_extensions = ext
[dn]
CN = $name
[ext]
basicConstraints = critical, CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
CNF
    openssl req -x509 -newkey rsa:3072 -sha256 -days 36500 -nodes -config "$tmp/cert.cnf" \
        -keyout "$tmp/key.pem" -out "$tmp/cert.pem" 2>/dev/null
    openssl pkcs12 -export -inkey "$tmp/key.pem" -in "$tmp/cert.pem" -out "$tmp/id.p12" \
        -passout "file:$pwfile"
    security create-keychain -p "$(cat "$pwfile")" "$kc"
    security set-keychain-settings "$kc"
    security unlock-keychain -p "$(cat "$pwfile")" "$kc"
    security import "$tmp/id.p12" -k "$kc" -P "$(cat "$pwfile")" -T /usr/bin/codesign >/dev/null
    security set-key-partition-list -S apple-tool:,apple: -s -k "$(cat "$pwfile")" "$kc" >/dev/null
fi

# shellcheck disable=SC2086 # as in restore
(IFS='
'; security list-keychains -d user -s "$kc" $list)
security unlock-keychain -p "$(cat "$pwfile")" "$kc"
hash=$(security find-certificate -c "$name" -Z "$kc" | awk '/SHA-1 hash:/ {print $NF; exit}')
[ -n "$hash" ] || { echo "sign-helper: no certificate in $kc" >&2; exit 1; }
codesign --force --sign "$hash" --keychain "$kc" --identifier "$id" "$file"
security lock-keychain "$kc"
codesign --verify --strict "$file"
