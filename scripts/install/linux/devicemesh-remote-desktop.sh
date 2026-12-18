#!/bin/sh
# Turn remote desktop on or off on this device (ADR 0026, ADR 0027), then restart a running agent.
#   sudo devicemesh-remote-desktop on [--consent ask|allow]
#   sudo devicemesh-remote-desktop off
# It sets remote_desktop (and remote_desktop_consent with --consent) in the agent's config.toml and keeps
# every other line and the file's mode. Before pairing it writes only these lines; pairing keeps them.
# "ask" (the default) asks the person at the screen before each session; "allow" does not.
set -eu
# The agent account cannot read the caller's folder; start there and the shell prints getcwd errors.
cd /

user=_devicemesh
data=/var/lib/devicemesh
config=$data/config.toml

fail() { echo "$*" >&2; exit 1; }
usage="usage: sudo devicemesh-remote-desktop on|off [--consent ask|allow]"
# The data folder belongs to the agent's account. Root reads and writes in it only as that account, so a
# link that the agent put there cannot point root at a system file.
as_agent() { runuser -u $user -- "$@"; }

[ "$(id -u)" -eq 0 ] || fail "Run as root (sudo)."
[ $# -ge 1 ] || fail "$usage"
state=$1
case $state in
    on) value=true ;;
    off) value=false ;;
    *) fail "$usage" ;;
esac
shift
consent=""
while [ $# -gt 0 ]; do
    [ $# -ge 2 ] || fail "missing value for $1"
    case $1 in
        --consent) consent=$2 ;;
        *) fail "unknown argument $1" ;;
    esac
    shift 2
done
case $consent in "" | ask | allow) ;; *) fail "$usage" ;; esac
id -u $user >/dev/null 2>&1 || fail "The user $user does not exist. Install the agent package first."
[ -d "$data" ] || fail "No folder $data. Install the agent package first."

# Replace the key's line, or add it before the first [table] (TOML keys after a header belong to it).
# Comments and every other line stay as they are.
set_key() { # KEY VALUE, stdin to stdout
    awk -v key="$1" -v line="$1 = $2" '
        BEGIN { re = "^[ \t]*" key "[ \t]*=" }
        $0 ~ re { if (!done) print line; done = 1; next }
        !done && /^[ \t]*\[/ { print line; done = 1 }
        { print }
        END { if (!done) print line }'
}

old=$(mktemp)
new=$(mktemp)
trap 'rm -f "$old" "$new"' EXIT
exists=no
if as_agent test -e "$config"; then
    exists=yes
    as_agent cat "$config" >"$old"
fi
set_key remote_desktop "$value" <"$old" |
    if [ -n "$consent" ]; then set_key remote_desktop_consent "\"$consent\""; else cat; fi >"$new"
if [ $exists = yes ] && [ "$(cat "$old")" = "$(cat "$new")" ]; then
    echo "Remote desktop is already $state${consent:+ (consent $consent)}; nothing changed."
    exit 0
fi
# Replaced in one step, with the old file's mode; a new file gets the mode that pairing gives it.
# shellcheck disable=SC2016 # $1 expands in the agent's shell.
as_agent sh -c 'set -eu
    tmp=$(mktemp "$1.XXXXXX")
    cat >"$tmp"
    if [ -e "$1" ]; then chmod --reference="$1" "$tmp"; else chmod 0600 "$tmp"; fi
    mv "$tmp" "$1"' sh "$config" <"$new"
echo "Remote desktop $state${consent:+, consent $consent} in $config."

# A running agent reads config.toml only at start. A stopped one uses it at its next start.
if [ -d /run/systemd/system ] && systemctl is-active --quiet devicemesh-agent.service; then
    systemctl restart devicemesh-agent.service
    echo "devicemesh-agent restarted."
fi
if [ "$state" = on ]; then
    echo "A session that is open now gets the desktop helper at its next sign-in: sign out and in again."
fi
