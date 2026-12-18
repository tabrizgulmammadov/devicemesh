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

# launchctl bootout returns before launchd has removed the job, and a bootstrap right after it
# fails with "Bootstrap failed: 5: Input/output error". Wait until the job is gone, then retry.
load_daemon() {
    launchctl bootout "system/$1" 2>/dev/null || true
    n=0
    while launchctl print "system/$1" >/dev/null 2>&1 && [ $n -lt 20 ]; do
        sleep 0.5
        n=$((n + 1))
    done
    n=0
    until launchctl bootstrap system "$2"; do
        n=$((n + 1))
        [ $n -lt 5 ] || return 1
        sleep 1
    done
}
plist=/Library/LaunchDaemons/$label.plist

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
[ -f "$template" ] || fail "No daemon file at $template. Install the agent package first."
dscl . -read /Users/$user >/dev/null 2>&1 || fail "The user $user does not exist. Install the agent package first."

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

# A plist in /Library/LaunchDaemons starts at every boot, so it goes there only after pairing.
install -m 0644 -o root -g wheel "$template" "$plist"
log=/Library/Logs/DeviceMesh/agent.log
seen=$(wc -l < "$log" 2>/dev/null || echo 0)
echo "[2/3] Starting devicemesh-agent..."
load_daemon $label "$plist" || fail "launchd did not load $plist."
sleep 5
launchctl print system/$label >/dev/null 2>&1 || fail "devicemesh-agent did not start. See $log"
echo "      devicemesh-agent is running."
# The service sends the queued mail at start: for a new device, the signed pairing request.
echo "[3/3] Sending the device mail..."
wait_mail tail -n +$((seen + 1)) "$log"

# Remote desktop is on after pairing (ADR 0031). macOS lets only the person at the Mac allow screen
# capture and input, so open the page where they do it.
if sudo -u $user cat "$data/config.toml" 2>/dev/null | grep -Eq '^[[:space:]]*remote_desktop[[:space:]]*=[[:space:]]*true'; then
    echo "Remote desktop: in System Settings > Privacy & Security, turn on devicemesh-desktop under"
    echo "Screen Recording and under Accessibility (add /usr/local/bin/devicemesh-desktop with + if it is missing)."
    if [ -n "${SUDO_USER:-}" ]; then
        sudo -u "$SUDO_USER" open "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture" 2>/dev/null || true
    fi
fi
