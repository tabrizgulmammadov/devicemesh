#!/bin/sh
# Pair this device with the owner's bot, then start the agent service (ADR 0016, ADR 0017).
#   sudo devicemesh-pair --alias NAME --mail ADDRESS --smtp HOST:PORT
# Asks for the /pair code and the mailbox app password, so neither is in the shell history.
# If the device is already paired, it only starts the service; the arguments are not needed.
set -eu

bin=${DEVICEMESH_AGENT:-/usr/bin/devicemesh-agent}
user=_devicemesh
data=/var/lib/devicemesh

fail() { echo "$*" >&2; exit 1; }

# Waits up to 90 seconds for the agent's first mail result in the lines that "$@" prints.
wait_mail() {
    result="" i=0
    while [ $i -lt 45 ] && [ -z "$result" ]; do
        sleep 2
        result=$("$@" 2>/dev/null | grep -m1 -E '^Mail (not )?sent' || true)
        i=$((i + 1))
    done
    case $result in
        "") echo "      No mail result after 90 seconds. Check the agent log." ;;
        "Mail not sent"*) fail "The mail was not sent: ${result#Mail not sent: }" ;;
        *)
            echo "      Mail sent."
            echo "Next, in Telegram: the bot checks the mailbox about every 2 minutes, then asks you to approve."
            echo "Compare the fingerprint above with the one the bot shows before you approve."
            ;;
    esac
}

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
id -u $user >/dev/null 2>&1 || fail "The user $user does not exist. Install the agent package first."

if [ ! -e "$data/secret" ]; then
    if [ -z "$alias" ] || [ -z "$mail" ] || [ -z "$smtp" ]; then
        fail "usage: sudo devicemesh-pair --alias NAME --mail ADDRESS --smtp HOST:PORT"
    fi
    echo "Pair this device. In Telegram, send /pair to your bot and copy the dm1-... or dm2-... code."
    echo "Mailbox: the address that the bot reads (mail_address in its config.toml), with its app password."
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
    echo "[1/3] Checking the mail sign-in and saving the device identity..."
    DEVICEMESH_MAIL_PASSWORD=$password DEVICEMESH_PAIR_CODE=$code "$bin" --config "$data" pair \
        --alias "$alias" --mail "$mail" --smtp "$smtp" || fail "Pairing failed. Run devicemesh-pair again with a new code."
    password=""
fi
chown -R $user:$user "$data"

echo "[2/3] Starting devicemesh-agent..."
since=$(date +%s)
was_active=no
if systemctl is-active --quiet devicemesh-agent.service; then was_active=yes; fi
systemctl enable --now devicemesh-agent.service
sleep 5
systemctl is-active --quiet devicemesh-agent.service ||
    fail "devicemesh-agent stopped right after it started. See: journalctl -u devicemesh-agent"
echo "      devicemesh-agent is running."
if [ $was_active = yes ]; then
    echo "[3/3] devicemesh-agent was already running; no new mail. Approve the device in Telegram if it is new."
else
    # The service sends the queued mail at start: for a new device, the signed pairing request.
    echo "[3/3] Sending the device mail..."
    wait_mail journalctl -u devicemesh-agent.service --since "@$since" -o cat
fi
