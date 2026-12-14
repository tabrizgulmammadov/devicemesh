#!/bin/sh
# Pair this device with the owner's bot, then start the LaunchDaemon devicemesh.agent (ADR 0016, ADR 0017).
#   sudo devicemesh-pair --alias NAME --mail ADDRESS --smtp HOST:PORT
# Asks for the /pair code and the mailbox app password, so neither is in the shell history.
# If the device is already paired, it only (re)starts the daemon; the arguments are not needed.
set -eu

bin=/usr/local/bin/devicemesh-agent
template=${DEVICEMESH_PLIST:-/usr/local/share/devicemesh/devicemesh.agent.plist}
user=_devicemesh
label=devicemesh.agent
data="/Library/Application Support/DeviceMesh/agent"
plist=/Library/LaunchDaemons/$label.plist

fail() { echo "$*" >&2; exit 1; }

[ "$(id -u)" -eq 0 ] || fail "Run as root (sudo)."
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
[ -x "$bin" ] || fail "No agent at $bin."
[ -f "$template" ] || fail "No daemon file at $template. Install the agent package first."
dscl . -read /Users/$user >/dev/null 2>&1 || fail "The user $user does not exist. Install the agent package first."

if [ ! -e "$data/secret" ]; then
    if [ -z "$alias" ] || [ -z "$mail" ] || [ -z "$smtp" ]; then
        fail "usage: sudo devicemesh-pair --alias NAME --mail ADDRESS --smtp HOST:PORT"
    fi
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
    DEVICEMESH_MAIL_PASSWORD=$password DEVICEMESH_PAIR_CODE=$code "$bin" --config "$data" pair \
        --alias "$alias" --mail "$mail" --smtp "$smtp" || fail "Pairing failed. Run devicemesh-pair again with a new code."
    password=""
fi
chown -R $user:$user "$data"

# A plist in /Library/LaunchDaemons starts at every boot, so it goes there only after pairing.
launchctl bootout system/$label 2>/dev/null || true
install -m 0644 -o root -g wheel "$template" "$plist"
launchctl bootstrap system "$plist"
echo "devicemesh-agent started. Approve the device in Telegram if it is new."
