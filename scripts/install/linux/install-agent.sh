#!/bin/sh
# Install devicemesh-agent as the systemd service devicemesh-agent (ADR 0007, ADR 0016).
#   sudo sh install-agent.sh BINARY [--alias NAME --mail ADDRESS --smtp HOST:PORT]
#   sudo sh install-agent.sh --uninstall
# If the device is not paired yet, the script asks for the /pair code and the mailbox app password;
# --alias, --mail and --smtp are needed only for that first pairing.
# --uninstall keeps /var/lib/devicemesh (the device identity).
# Safe to run again: each step converges to the same end state.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
user=_devicemesh
bin=/usr/local/bin/devicemesh-agent
data=/var/lib/devicemesh
unit=/etc/systemd/system/devicemesh-agent.service
rule=/etc/polkit-1/rules.d/50-devicemesh-agent.rules

fail() { echo "$*" >&2; exit 1; }

[ "$(id -u)" -eq 0 ] || fail "Run as root (sudo)."
command -v systemctl >/dev/null || fail "systemd is required (ADR 0007)."

if [ "${1:-}" = "--uninstall" ]; then
    systemctl disable --now devicemesh-agent.service 2>/dev/null || true
    rm -f "$unit" "$rule" "$bin"
    systemctl daemon-reload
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

id -u $user >/dev/null 2>&1 ||
    useradd --system --user-group --no-create-home --home-dir "$data" --shell /usr/sbin/nologin $user
systemctl stop devicemesh-agent.service 2>/dev/null || true
install -m 0755 "$binary" "$bin"
install -d -o $user -g $user -m 0700 "$data"
install -m 0644 "$here/devicemesh-agent.service" "$unit"
install -d -m 0755 /etc/polkit-1/rules.d
install -m 0644 "$here/50-devicemesh-agent.rules" "$rule"
systemctl daemon-reload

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
fi
chown -R $user:$user "$data"

systemctl enable --now devicemesh-agent.service
echo "devicemesh-agent installed and started. Approve the device in Telegram if it is new."
