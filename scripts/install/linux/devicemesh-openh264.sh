#!/bin/sh
# H.264 video for the Mini App screen on Linux (ADR 0035): Cisco's OpenH264 binary, downloaded from
# Cisco to this computer, never shipped in our packages.
#   sudo devicemesh-openh264 on        download Cisco's binary, check it and install it
#   sudo devicemesh-openh264 off       remove it; the screen goes back to pictures (tiles)
#   devicemesh-openh264 status         say whether it is installed
#   sudo devicemesh-openh264 refresh   after an update: install the pinned version if an older one is there
#   devicemesh-openh264 fetch DIR      download and check into DIR, without root (tests and CI)
# The desktop helper loads only $lib, and only when root owns it; a running helper picks it up at its
# next start (sign out and in again).
set -eu

# Pinned: Cisco's release 2.6.0. The SHA-256 values are of the unpacked .so files, the same values that
# the helper's `openh264` crate (0.9.10, src/blobs/hashes-2.6.0.txt) checks before it loads the library.
version=2.6.0
base=https://ciscobinary.openh264.org
sha_x86_64=2f0cde7c6a6abcf5cae76942894ea42897fa677bce4ed6c91a24dd1b041d5f04
sha_aarch64=12e7b33623667cdab0e575170c147b1b36eadb77d0d2aa7ceb5afd3e58902140
dir=/usr/lib/devicemesh
lib=$dir/libopenh264.so.8
notice="OpenH264 Video Codec provided by Cisco Systems, Inc."
license=/usr/share/doc/devicemesh-agent/OPENH264_BINARY_LICENSE.txt

fail() { echo "$*" >&2; exit 1; }

# The Cisco file name and its SHA-256 for this machine (uname -m), as "NAME SHA".
cisco_file() {
    case $1 in
        x86_64 | amd64) echo "libopenh264-$version-linux64.8.so $sha_x86_64" ;;
        aarch64 | arm64) echo "libopenh264-$version-linux-arm64.8.so $sha_aarch64" ;;
        *) return 1 ;;
    esac
}

# check_and_place PACKED SHA DEST: unpack the .bz2 file PACKED, compare the SHA-256 of the result with
# SHA and only then put it at DEST (mode 0644, root's when run as root) in one rename. A wrong file
# leaves DEST as it was.
check_and_place() {
    packed=$1 want=$2 dest=$3
    unpacked=$(mktemp "$dest.XXXXXX")
    if ! bzip2 -dc "$packed" >"$unpacked"; then
        rm -f "$unpacked"
        echo "The download is not a bzip2 file." >&2
        return 1
    fi
    got=$(sha256sum "$unpacked" | cut -d' ' -f1)
    if [ "$got" != "$want" ]; then
        rm -f "$unpacked"
        echo "The file from Cisco does not have the expected SHA-256 ($got, expected $want); nothing installed." >&2
        return 1
    fi
    chmod 0644 "$unpacked"
    if [ "$(id -u)" -eq 0 ]; then chown root:root "$unpacked"; fi
    mv -f "$unpacked" "$dest"
}

# fetch DIR: download this machine's binary from Cisco over HTTPS into DIR/libopenh264.so.8. Returns
# non-zero, with the reason on standard error, when it cannot.
fetch() {
    target=$1
    pair=$(cisco_file "$(uname -m)") || { echo "Cisco has no OpenH264 binary for $(uname -m)." >&2; return 1; }
    # shellcheck disable=SC2086 # two words: the file name and its SHA-256
    set -- $pair
    name=$1 want=$2
    command -v curl >/dev/null || { echo "curl is needed to download OpenH264." >&2; return 1; }
    command -v bzip2 >/dev/null || { echo "bzip2 is needed to unpack OpenH264." >&2; return 1; }
    mkdir -p "$target" || return 1
    tmp=$(mktemp -d) || return 1
    echo "Downloading $base/$name.bz2"
    if ! curl --proto '=https' --tlsv1.2 -fsSL --retry 3 -o "$tmp/$name.bz2" "$base/$name.bz2"; then
        rm -rf "$tmp"
        echo "The download from Cisco failed." >&2
        return 1
    fi
    if ! check_and_place "$tmp/$name.bz2" "$want" "$target/libopenh264.so.8"; then
        rm -rf "$tmp"
        return 1
    fi
    rm -rf "$tmp"
    echo "$notice"
    echo "Installed $target/libopenh264.so.8 (OpenH264 $version, SHA-256 checked)."
}

# The file at $lib is the pinned binary for this machine.
installed_ok() {
    [ -f "$lib" ] || return 1
    pair=$(cisco_file "$(uname -m)") || return 1
    [ "$(sha256sum "$lib" | cut -d' ' -f1)" = "${pair#* }" ]
}

need_root() { [ "$(id -u)" -eq 0 ] || fail "Run as root (sudo)."; }

# The tests read the functions above without running a command.
[ -z "${DEVICEMESH_OPENH264_FUNCTIONS_ONLY:-}" ] || return 0

case ${1:-} in
    on)
        need_root
        echo "H.264 video for the Mini App screen: downloads the $notice"
        echo "(OpenH264 $version, about 1 MB) from ciscobinary.openh264.org. Cisco pays the H.264 patent"
        echo "licence only for its own binary downloaded to this computer."
        if [ -f "$license" ]; then echo "Licence: $license"; else echo "Licence: https://www.openh264.org/BINARY_LICENSE.txt"; fi
        install -d -o root -g root -m 0755 "$dir"
        fetch "$dir" || fail "OpenH264 was not installed; the Mini App screen uses pictures (tiles)."
        echo "Turn it off at any time: sudo devicemesh-openh264 off. Sign out and in again to use it now."
        ;;
    off)
        need_root
        rm -f "$lib"
        rmdir "$dir" 2>/dev/null || true
        echo "OpenH264 removed. The Mini App screen uses pictures (tiles) from the next sign-in."
        ;;
    refresh)
        need_root
        # Only where the person turned it on: an older or changed file is replaced by the pinned one.
        if [ -e "$lib" ] && ! installed_ok; then
            fetch "$dir" || echo "OpenH264 was not updated; run sudo devicemesh-openh264 on later." >&2
        fi
        ;;
    status)
        if installed_ok; then
            echo "on: $lib, OpenH264 $version. $notice"
        elif [ -e "$lib" ]; then
            echo "on, but $lib is not OpenH264 $version: run sudo devicemesh-openh264 on"
        else
            echo "off: the Mini App screen uses pictures (tiles). Turn on: sudo devicemesh-openh264 on"
        fi
        ;;
    fetch)
        [ $# -eq 2 ] || fail "usage: devicemesh-openh264 fetch DIR"
        fetch "$2" || exit 1
        ;;
    *) fail "usage: devicemesh-openh264 on|off|status|refresh|fetch DIR" ;;
esac
