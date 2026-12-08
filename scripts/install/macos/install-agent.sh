#!/bin/sh
# Install devicemesh-agent as the LaunchDaemon devicemesh.agent (ADR 0007, ADR 0016).
#   sudo sh install-agent.sh BINARY [--alias NAME --mail ADDRESS --smtp HOST:PORT]
#   sudo sh install-agent.sh --uninstall
# If the device is not paired yet, the script asks for the /pair code and the mailbox app password;
# --alias, --mail and --smtp are needed only for that first pairing.
# --uninstall keeps the data directory (the device identity) and the _devicemesh user.
# Safe to run again: each step converges to the same end state.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
user=_devicemesh
label=devicemesh.agent
bin=/usr/local/bin/devicemesh-agent
data="/Library/Application Support/DeviceMesh/agent"
logs=/Library/Logs/DeviceMesh
plist=/Library/LaunchDaemons/$label.plist
sudoers=/etc/sudoers.d/devicemesh

fail() { echo "$*" >&2; exit 1; }

[ "$(id -u)" -eq 0 ] || fail "Run as root (sudo)."

if [ "${1:-}" = "--uninstall" ]; then
    launchctl bootout system/$label 2>/dev/null || true
    rm -f "$plist" "$sudoers" "$bin"
    echo "devicemesh-agent removed. The device identity stays in $data; revoke the device in Telegram before you delete it."
    exit 0
fi

[ $# -ge 1 ] || fail "usage: sudo sh install-agent.sh BINARY [--alias NAME --mail ADDRESS --smtp HOST:PORT]"
binary=$1
shift
alias="" mail="" smtp=""
while [ $# -gt 0 ]; do
    [ $# -ge 2 ] || fail "missing value for $1"
    case $1 in
        --alias) alias=$2 ;;
        --mail) mail=$2 ;;
        --smtp) smtp=$2 ;;
        *) fail "unknown argument $1" ;;
    esac
    shift 2
done
[ -f "$binary" ] || fail "No file at $binary."
paired=no
[ -e "$data/secret" ] && paired=yes
if [ $paired = no ] && { [ -z "$alias" ] || [ -z "$mail" ] || [ -z "$smtp" ]; }; then
    fail "The device is not paired yet: give --alias, --mail and --smtp."
fi

# A hidden system user and group with the same free ID below 500, no shell and no password.
if ! dscl . -read /Users/$user >/dev/null 2>&1; then
    used=$( (dscl . -list /Users UniqueID; dscl . -list /Groups PrimaryGroupID) | awk '{print $2}')
    id=""
    for i in $(seq 300 399); do
        echo "$used" | grep -qx "$i" || { id=$i; break; }
    done
    [ -n "$id" ] || fail "No free user ID between 300 and 399."
    dscl . -create /Groups/$user PrimaryGroupID "$id"
    dscl . -create /Groups/$user RealName "DeviceMesh agent"
    dscl . -create /Users/$user UniqueID "$id"
    dscl . -create /Users/$user PrimaryGroupID "$id"
    dscl . -create /Users/$user UserShell /usr/bin/false
    dscl . -create /Users/$user NFSHomeDirectory /var/empty
    dscl . -create /Users/$user RealName "DeviceMesh agent"
    dscl . -create /Users/$user Password "*"
    dscl . -create /Users/$user IsHidden 1
fi

launchctl bootout system/$label 2>/dev/null || true
install -d -m 0755 /usr/local/bin
install -m 0755 "$binary" "$bin"
install -d -o $user -g $user -m 0700 "$data"
install -d -o $user -g $user -m 0750 "$logs"

# The only privileged path: two fixed command lines (ADR 0007). visudo checks the file before it goes live.
tmp=$(mktemp)
echo "$user ALL=(root) NOPASSWD: /sbin/shutdown -r now, /sbin/shutdown -h now" >"$tmp"
visudo -cf "$tmp" >/dev/null || { rm -f "$tmp"; fail "sudoers check failed."; }
install -m 0440 -o root -g wheel "$tmp" "$sudoers"
rm -f "$tmp"

if [ $paired = no ]; then
    echo "Pair this device. In Telegram, send /pair to your bot and copy the dm1-... code."
    printf "Pairing code: "
    read -r code
    printf "Mailbox app password: "
    if [ -t 0 ]; then
        trap 'stty echo' EXIT
        stty -echo
    fi
    read -r password
    if [ -t 0 ]; then stty echo; fi
    echo
    umask 077
    DEVICEMESH_MAIL_PASSWORD=$password "$bin" --config "$data" pair "$code" \
        --alias "$alias" --mail "$mail" --smtp "$smtp" || fail "Pairing failed. Run this script again with a new code."
    password=""
    chown -R $user:$user "$data"
fi

install -m 0644 -o root -g wheel "$here/$label.plist" "$plist"
launchctl bootstrap system "$plist"
echo "devicemesh-agent installed and started. Approve the device in Telegram if it is new."
