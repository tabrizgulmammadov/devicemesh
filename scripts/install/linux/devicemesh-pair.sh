#!/bin/sh
# Pair this device with the owner's bot, then start the agent service (ADR 0016, ADR 0017).
#   sudo devicemesh-pair --alias NAME --mail ADDRESS --smtp HOST:PORT [--remote-desktop allow|ask|off]
# Asks for the /pair code and the mailbox app password, so neither is in the shell history.
# Asks how remote desktop should work (or takes --remote-desktop), also when run again on a paired device.
# If the device is already paired, it only starts the service; the arguments are not needed.
set -eu

bin=${DEVICEMESH_AGENT:-/usr/bin/devicemesh-agent}
user=_devicemesh
data=/var/lib/devicemesh

fail() { echo "$*" >&2; exit 1; }

# Remote desktop is chosen here, at setup, so no command is needed later (ADR 0031): on with no question
# at the screen, on with a question, or off. Without a terminal and without --remote-desktop, nothing changes.
rd_cmd=${DEVICEMESH_REMOTE_DESKTOP:-/usr/bin/devicemesh-remote-desktop}
choose_remote_desktop() {
    [ -x "$rd_cmd" ] || return 0
    current=$(runuser -u $user -- cat "$data/config.toml" 2>/dev/null || true)
    now=off
    if echo "$current" | grep -Eq '^[[:space:]]*remote_desktop[[:space:]]*=[[:space:]]*true'; then
        now=ask
        if echo "$current" | grep -Eq '^[[:space:]]*remote_desktop_consent[[:space:]]*=[[:space:]]*"allow"'; then
            now=allow
        fi
    fi
    want=$remote_desktop
    if [ -z "$want" ]; then
        [ -t 0 ] || return 0
        case $now in allow) def=1 ;; ask) def=2 ;; *) def=3 ;; esac
        echo "Remote desktop: view and control this screen from the Telegram bot."
        echo "  1) On, with no question at the screen (a notice with Stop shows during a session)"
        echo "  2) On, the person at the screen allows each session"
        echo "  3) Off"
        printf "Choose 1, 2 or 3 [%s]: " "$def"
        read -r pick
        [ -n "$pick" ] || pick=$def
        case $pick in
            1) want=allow ;;
            2) want=ask ;;
            3) want=off ;;
            *) echo "      Remote desktop kept as it is." && return 0 ;;
        esac
    fi
    if [ "$want" = "$now" ]; then return 0; fi
    if [ "$want" = off ]; then
        "$rd_cmd" off || fail "Turning off remote desktop failed."
    else
        "$rd_cmd" on --consent "$want" || fail "Turning on remote desktop failed."
    fi
}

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
alias="" mail="" smtp="" remote_desktop=""
while [ $# -gt 0 ]; do
    [ $# -ge 2 ] || fail "missing value for $1"
    case $1 in
        --alias) alias=$2 ;;
        --mail) mail=$2 ;;
        --smtp) smtp=$2 ;;
        --remote-desktop) remote_desktop=$2 ;;
        *) fail "unknown argument $1" ;;
    esac
    shift 2
done
case $remote_desktop in "" | allow | ask | off) ;; *) fail "--remote-desktop takes allow, ask or off" ;; esac
[ -x "$bin" ] || fail "No agent at $bin."
id -u $user >/dev/null 2>&1 || fail "The user $user does not exist. Install the agent package first."

if [ ! -e "$data/secret" ]; then
    if [ -z "$alias" ] || [ -z "$mail" ] || [ -z "$smtp" ]; then
        fail "usage: sudo devicemesh-pair --alias NAME --mail ADDRESS --smtp HOST:PORT [--remote-desktop allow|ask|off]"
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
# Files written by root (pair) go to the service user on every run. Only root-owned folders and
# single-link files: a hard link that the agent account made to a system file stays as it is
# (T27; macOS has no protected_hardlinks). -h changes a symbolic link itself, never its target.
find "$data" -user root \( -type d -o -type f -links 1 \) -exec chown -h $user:$user {} +
choose_remote_desktop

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
