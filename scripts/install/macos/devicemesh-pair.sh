#!/bin/sh
# Pair this device with the owner's bot, then start the LaunchDaemon devicemesh.agent (ADR 0016, ADR 0017).
#   sudo devicemesh-pair [--reset] [--bot URL] [--alias NAME] [--remote-desktop allow|ask|off]
#   sudo devicemesh-pair --code [--reset] [--alias NAME] [--mail ADDRESS] [--smtp HOST:PORT] [--remote-desktop allow|ask|off]
# QR pairing (the default): shows a QR code; scan it with the phone camera, then type the 6-digit code that
# Telegram shows. --bot names a self-hosted bot (the address that its /pair message shows). The alias is the
# host name unless --alias names another.
# --code pairs with a /pair code instead (agents and bots before QR pairing): asks for the code and the mailbox
# app password, so neither is in the shell history, and for a missing mailbox; --smtp only for a non-Gmail
# mailbox. --mail or --smtp also choose --code.
# Asks how remote desktop should work (or takes --remote-desktop), also when run again on a paired device.
# If the device is already paired, it asks whether to pair it again (Enter keeps the pairing, and the run only
# (re)starts the daemon); --reset pairs again without asking.
# A device deleted in the bot while it was online forgot its pairing then, and pairs again without --reset.
# --reset pairs a paired device again, for example with another bot: the old identity moves to <data>.old-<time>.
set -eu

# A folder that only root may change (security audit O2): the .pkg and install-agent.sh put them there.
bindir="/Library/Application Support/DeviceMesh/bin"
bin=$bindir/devicemesh-agent
template=${DEVICEMESH_PLIST:-$bindir/devicemesh.agent.plist}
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

# Remote desktop is chosen here, at setup, so no command is needed later (ADR 0031): on with no question
# at the screen, on with a question, or off. Without a terminal and without --remote-desktop, nothing changes.
rd_cmd=${DEVICEMESH_REMOTE_DESKTOP:-$bindir/devicemesh-remote-desktop}
choose_remote_desktop() {
    [ -x "$rd_cmd" ] || return 0
    current=$(sudo -u $user cat "$data/config.toml" 2>/dev/null || true)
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
        printf .
        # The agent writes each log line with a millisecond time in front (ADR 0016).
        result=$("$@" 2>/dev/null | sed -E 's/^[0-9]+ //' | grep -m1 -E '^Mail (not )?sent' || true)
        i=$((i + 1))
    done
    echo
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
alias="" mail="" smtp="" remote_desktop="" reset=no bot="" with_code=no
while [ $# -gt 0 ]; do
    if [ "$1" = --reset ]; then reset=yes && shift && continue; fi
    if [ "$1" = --code ]; then with_code=yes && shift && continue; fi
    [ $# -ge 2 ] || fail "missing value for $1"
    case $1 in
        --alias) alias=$2 ;;
        --bot) bot=$2 ;;
        --mail) mail=$2 ;;
        --smtp) smtp=$2 ;;
        --remote-desktop) remote_desktop=$2 ;;
        *) fail "unknown argument $1" ;;
    esac
    shift 2
done
case $remote_desktop in "" | allow | ask | off) ;; *) fail "--remote-desktop takes allow, ask or off" ;; esac
# A mailbox is part of code pairing only.
if [ -n "$mail" ] || [ -n "$smtp" ]; then with_code=yes; fi
[ -x "$bin" ] || fail "No agent at $bin."
[ -f "$template" ] || fail "No daemon file at $template. Install the agent package first."
dscl . -read /Users/$user >/dev/null 2>&1 || fail "The user $user does not exist. Install the agent package first."

was_paired=no
if [ -e "$data/secret" ] && [ $reset = no ] && [ -t 0 ]; then
    # A second run usually means "pair again" (the device was deleted in the bot): ask, so no flag
    # is needed. Enter keeps the pairing.
    printf "This Mac is already paired. Pair it again with a new QR code? It replaces the old pairing. [y/N]: "
    read -r again
    case $again in y | Y | yes | YES) reset=yes ;; esac
fi
if [ $reset = yes ] && [ -e "$data/secret" ]; then
    # Moved, not deleted: the old bot still knows this device until it is deleted there.
    old="$data.old-$(date +%Y%m%d%H%M%S)"
    launchctl bootout "system/$label" 2>/dev/null || true
    mv "$data" "$old"
    install -d -o $user -g $user -m 0700 "$data"
    echo "The old identity is in $old. Delete this device in the old bot (/delete), then remove that folder."
fi
joined=no
if [ -e "$data/secret" ]; then
    was_paired=yes
    # Said before anything else asks a question: a run without --reset changes no pairing.
    echo "This Mac is already paired, so no QR code is shown and no pairing changes."
    echo "To pair it again (for example after you deleted it in the bot), run: sudo devicemesh-pair --reset"
fi
if [ ! -e "$data/secret" ] && [ $with_code = no ]; then
    # QR pairing: the agent shows the QR code and asks for the code in this terminal, and sends no mail.
    if [ -z "$alias" ]; then
        host=$(uname -n)
        alias=${host%%.*}
    fi
    set -- --alias "$alias"
    [ -z "$bot" ] || set -- "$@" --bot "$bot"
    umask 077
    echo "[1/2] Pairing this device with a QR code..."
    rc=0
    "$bin" --config "$data" join "$@" || rc=$?
    case $rc in
        0) joined=yes ;;
        # 3: this agent knows no bot address; pair with a /pair code below.
        3) echo "No bot address for QR pairing: pairing with a /pair code instead (--bot URL pairs with a QR code)." ;;
        *) fail "Pairing did not finish. Run devicemesh-pair again, or pair with a /pair code: devicemesh-pair --code" ;;
    esac
fi
if [ ! -e "$data/secret" ]; then
    echo "Pair this device. In Telegram, send /pair to your bot and copy the dm1-... or dm2-... code."
    echo "Mailbox: the address that the /pair message names, with its app password."
    if [ -z "$alias" ]; then
        host=$(uname -n)
        host=${host%%.*}
        printf "Device name (Enter for %s): " "$host"
        read -r alias
        [ -n "$alias" ] || alias=$host
    fi
    if [ -z "$mail" ]; then
        printf "Bot mailbox address: "
        read -r mail
    fi
    [ -n "$mail" ] || fail "A mailbox address is required."
    # The agent knows the Gmail server; only another provider needs it here.
    case $(printf %s "$mail" | tr 'A-Z' 'a-z') in
        *@gmail.com | *@googlemail.com) ;;
        *) if [ -z "$smtp" ]; then printf "SMTP server (HOST:PORT): "; read -r smtp; fi ;;
    esac
    set -- --alias "$alias" --mail "$mail"
    [ -z "$smtp" ] || set -- "$@" --smtp "$smtp"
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
    echo "[1/3] Checking the mail sign-in (up to 30 seconds) and saving the device identity..."
    DEVICEMESH_MAIL_PASSWORD=$password DEVICEMESH_PAIR_CODE=$code "$bin" --config "$data" pair "$@" \
        || fail "Pairing failed. Run devicemesh-pair again with a new code."
    password=""
fi
# Files written by root (pair) go to the service user on every run. Only root-owned folders and
# single-link files: a hard link that the agent account made to a system file stays as it is
# (T27; macOS has no protected_hardlinks). -h changes a symbolic link itself, never its target.
find "$data" -user root \( -type d -o -type f -links 1 \) -exec chown -h $user:$user {} +
choose_remote_desktop

# A plist in /Library/LaunchDaemons starts at every boot, so it goes there only after pairing.
install -m 0644 -o root -g wheel "$template" "$plist"
log=/Library/Logs/DeviceMesh/agent.log
seen=$(wc -l < "$log" 2>/dev/null || echo 0)
if [ $joined = yes ] || [ $was_paired = yes ]; then step="[2/2]"; else step="[2/3]"; fi
echo "$step Starting devicemesh-agent..."
load_daemon $label "$plist" || fail "launchd did not load $plist."
sleep 5
launchctl print system/$label >/dev/null 2>&1 || fail "devicemesh-agent did not start. See $log"
echo "      devicemesh-agent is running."
# QR pairing sends no mail: the bot paired the device already.
if [ $joined = no ] && [ $was_paired = no ]; then
    # The service sends the queued mail at start: for a new device, the signed pairing request.
    printf "[3/3] Sending the device mail (up to 90 seconds)"
    wait_mail tail -n +$((seen + 1)) "$log"
fi

# Remote desktop is on after pairing (ADR 0031). macOS lets only the person at the Mac allow screen
# capture and input, so open the page where they do it.
if sudo -u $user cat "$data/config.toml" 2>/dev/null | grep -Eq '^[[:space:]]*remote_desktop[[:space:]]*=[[:space:]]*true'; then
    echo "Remote desktop: in System Settings > Privacy & Security, turn on devicemesh-desktop under"
    echo "Screen Recording and under Accessibility (add /Library/Application Support/DeviceMesh/bin/devicemesh-desktop with + if it is missing)."
    if [ -n "${SUDO_USER:-}" ]; then
        sudo -u "$SUDO_USER" open "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture" 2>/dev/null || true
    fi
fi
