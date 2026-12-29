#!/bin/sh
# Pair this device with the owner's bot, then start the agent service (ADR 0016, ADR 0017).
#   sudo devicemesh-pair [--reset] [--bot URL] [--alias NAME] [--remote-desktop allow|ask|off] [--openh264 on|off]
# QR pairing (the default): shows a QR code; scan it with the phone camera, then type the 6-digit code that
# Telegram shows. --bot names a self-hosted bot (the address that its /pair message shows). The alias is the
# host name unless --alias names another.
# Asks how remote desktop should work (or takes --remote-desktop), also when run again on a paired device.
# With remote desktop on, asks whether to download Cisco's OpenH264 for H.264 video (or takes --openh264;
# ADR 0036).
# If the device is already paired, it asks whether to pair it again (Enter keeps the pairing, and the run only
# starts the service); --reset pairs again without asking.
# A device deleted in the bot while it was online forgot its pairing then, and pairs again without --reset.
# --reset pairs a paired device again, for example with another bot: the old identity moves to <data>.old-<time>.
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

# H.264 video for the Mini App screen (ADR 0036): Cisco's OpenH264, downloaded from Cisco only when the
# person says yes here or passes --openh264 on. Asked only while remote desktop is on; without a terminal
# and without --openh264, nothing changes. A failed download does not stop the pairing.
oh_cmd=${DEVICEMESH_OPENH264:-/usr/bin/devicemesh-openh264}
choose_openh264() {
    [ -x "$oh_cmd" ] || return 0
    now=off
    case $("$oh_cmd" status) in on:*) now=on ;; esac
    want=$openh264
    if [ -z "$want" ]; then
        [ -t 0 ] || return 0
        runuser -u $user -- cat "$data/config.toml" 2>/dev/null |
            grep -Eq '^[[:space:]]*remote_desktop[[:space:]]*=[[:space:]]*true' || return 0
        echo "H.264 video makes the Mini App screen faster. It downloads the"
        echo "OpenH264 Video Codec provided by Cisco Systems, Inc. (about 1 MB) from Cisco; without it the"
        echo "screen uses pictures. Change it later: sudo devicemesh-openh264 on|off"
        printf "Download and use OpenH264? [Y/n]: "
        read -r pick
        [ -n "$pick" ] || pick=y
        case $pick in
            y | Y | yes | Yes) want=on ;;
            n | N | no | No) want=off ;;
            *) echo "      OpenH264 kept as it is." && return 0 ;;
        esac
    fi
    if [ "$want" = on ] && [ $now = off ]; then
        "$oh_cmd" on || echo "      OpenH264 was not installed; the screen uses pictures. Try again: sudo devicemesh-openh264 on"
    elif [ "$want" = off ] && [ -e /usr/lib/devicemesh/libopenh264.so.8 ]; then
        "$oh_cmd" off
    fi
}

[ "$(id -u)" -eq 0 ] || fail "Run as root (sudo)."
alias="" remote_desktop="" reset=no openh264="" bot=""
while [ $# -gt 0 ]; do
    if [ "$1" = --reset ]; then reset=yes && shift && continue; fi
    # Pairing by code and mail ended in 1.5.0.
    case $1 in --code | --mail | --smtp) fail "$1 is gone: pairing is by QR code only. Run: sudo devicemesh-pair" ;; esac
    [ $# -ge 2 ] || fail "missing value for $1"
    case $1 in
        --alias) alias=$2 ;;
        --bot) bot=$2 ;;
        --remote-desktop) remote_desktop=$2 ;;
        --openh264) openh264=$2 ;;
        *) fail "unknown argument $1" ;;
    esac
    shift 2
done
case $remote_desktop in "" | allow | ask | off) ;; *) fail "--remote-desktop takes allow, ask or off" ;; esac
case $openh264 in "" | on | off) ;; *) fail "--openh264 takes on or off" ;; esac
[ -x "$bin" ] || fail "No agent at $bin."
id -u $user >/dev/null 2>&1 || fail "The user $user does not exist. Install the agent package first."

if [ -e "$data/secret" ] && [ $reset = no ] && [ -t 0 ]; then
    # A second run usually means "pair again" (the device was deleted in the bot): ask, so no flag
    # is needed. Enter keeps the pairing.
    printf "This computer is already paired. Pair it again with a new QR code? It replaces the old pairing. [y/N]: "
    read -r again
    case $again in y | Y | yes | YES) reset=yes ;; esac
fi
if [ $reset = yes ] && [ -e "$data/secret" ]; then
    # Moved, not deleted: the old bot still knows this device until it is deleted there.
    old="$data.old-$(date +%Y%m%d%H%M%S)"
    systemctl stop devicemesh-agent.service
    mv "$data" "$old"
    install -d -o $user -g $user -m 0700 "$data"
    echo "The old identity is in $old. Delete this device in the old bot (/delete), then remove that folder."
fi
if [ -e "$data/secret" ]; then
    # Said before anything else asks a question: a run without --reset changes no pairing.
    echo "This computer is already paired, so no QR code is shown and no pairing changes."
    echo "To pair it again (for example after you deleted it in the bot), run: sudo devicemesh-pair --reset"
fi
if [ ! -e "$data/secret" ]; then
    # QR pairing: the agent shows the QR code and asks for the code in this terminal.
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
        0) ;;
        # 3: this agent knows no bot address.
        3) fail "No bot address for QR pairing. Run again with the address that the bot's /pair message shows: sudo devicemesh-pair --bot URL" ;;
        *) fail "Pairing did not finish. Run devicemesh-pair again." ;;
    esac
fi
# Files written by root (pair) go to the service user on every run. Only root-owned folders and
# single-link files: a hard link that the agent account made to a system file stays as it is
# (T27; macOS has no protected_hardlinks). -h changes a symbolic link itself, never its target.
find "$data" -user root \( -type d -o -type f -links 1 \) -exec chown -h $user:$user {} +
choose_remote_desktop
choose_openh264

# The bot paired the device already. A restart makes sure the service reads the identity.
echo "[2/2] Starting devicemesh-agent..."
systemctl enable devicemesh-agent.service
systemctl restart devicemesh-agent.service
sleep 5
systemctl is-active --quiet devicemesh-agent.service ||
    fail "devicemesh-agent stopped right after it started. See: journalctl -u devicemesh-agent"
echo "      devicemesh-agent is running."
