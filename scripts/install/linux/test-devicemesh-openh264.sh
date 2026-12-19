#!/bin/sh
# Tests of devicemesh-openh264.sh without the network (ADR 0035): the SHA-256 check refuses a wrong
# file and leaves nothing behind, a right file is installed with mode 0644, and only the machines that
# Cisco builds for have a file name. Run: sh scripts/install/linux/test-devicemesh-openh264.sh
set -eu

here=$(cd "$(dirname "$0")" && pwd)
DEVICEMESH_OPENH264_FUNCTIONS_ONLY=1
# shellcheck source=scripts/install/linux/devicemesh-openh264.sh
. "$here/devicemesh-openh264.sh"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
fails=0
check() { # NAME, then the command
    name=$1
    shift
    if "$@"; then echo "ok   $name"; else echo "FAIL $name"; fails=$((fails + 1)); fi
}
not() { if "$@"; then return 1; else return 0; fi; }

printf 'pretend library\n' >"$work/lib"
bzip2 -c "$work/lib" >"$work/lib.bz2"
right=$(sha256sum "$work/lib" | cut -d' ' -f1)
wrong=0000000000000000000000000000000000000000000000000000000000000000
dest=$work/out/libopenh264.so.8
mkdir -p "$work/out"

check "a wrong SHA-256 is refused" not check_and_place "$work/lib.bz2" "$wrong" "$dest" 2>/dev/null
check "and nothing is left behind" test -z "$(ls -A "$work/out")"
printf 'old\n' >"$dest"
check "a wrong file keeps the installed one" not check_and_place "$work/lib.bz2" "$wrong" "$dest" 2>/dev/null
check "  unchanged" test "$(cat "$dest")" = old
check "a file that is not bzip2 is refused" not check_and_place "$work/lib" "$right" "$dest" 2>/dev/null
check "  unchanged" test "$(cat "$dest")" = old
check "the right file is installed" check_and_place "$work/lib.bz2" "$right" "$dest"
check "  with its content" cmp -s "$work/lib" "$dest"
check "  mode 0644" test "$(stat -c %a "$dest")" = 644
check "  and no temporary file" test "$(ls -A "$work/out")" = libopenh264.so.8
check "x86_64 has Cisco's linux64 file" test "$(cisco_file x86_64)" = "libopenh264-$version-linux64.8.so $sha_x86_64"
check "aarch64 has Cisco's linux-arm64 file" test "$(cisco_file aarch64)" = "libopenh264-$version-linux-arm64.8.so $sha_aarch64"
check "other machines have none" not cisco_file riscv64
check "the pinned hashes are SHA-256" test "${#sha_x86_64}${#sha_aarch64}" = 6464
check "the helper's path" test "$lib" = /usr/lib/devicemesh/libopenh264.so.8

[ $fails -eq 0 ] || { echo "$fails failed" >&2; exit 1; }
echo "all passed"
