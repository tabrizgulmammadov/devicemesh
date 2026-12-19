#!/bin/sh
# Install devicemesh-bot as the systemd service devicemesh-bot on the controller host (ADR 0007, ADR 0016).
#   sudo sh install-bot.sh [BINARY] [--bot USERNAME --mail ADDRESS]
#   sudo sh install-bot.sh --uninstall
# If the bot has no identity yet, the script asks for the bot token and the mailbox app password, runs init,
# starts the service and shows the one-time owner link. --bot and --mail are needed only for that first run.
# --uninstall keeps /var/lib/devicemesh-bot (controller key, registry, journal), the backups in
# /var/lib/devicemesh-bot-backup and /etc/devicemesh-bot (the backup passphrase).
# The script also installs the update helper (ADR 0024, bot self-update): the oneshot unit
# devicemesh-bot-update.service, its folder /var/lib/devicemesh-bot-update and a polkit rule that lets
# the bot user start that one unit. An install from before 2026-12-15 needs one more run of this script.
# It also installs two timers (2026-12-19): devicemesh-bot-backup.timer, a daily encrypted backup into
# /var/lib/devicemesh-bot-backup once /etc/devicemesh-bot/backup-passphrase exists, and
# devicemesh-bot-health.timer, a check of the bot, the relay and the backups every 5 minutes.
# Without BINARY the installed binary stays: run it so after rebind-owner or set-mail-password as root.
# Safe to run again: each step converges to the same end state.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
user=devicemesh-bot
bin=/usr/local/bin/devicemesh-bot
data=/var/lib/devicemesh-bot
unit=/etc/systemd/system/devicemesh-bot.service
update_unit=/etc/systemd/system/devicemesh-bot-update.service
update_dir=/var/lib/devicemesh-bot-update
rule=/etc/polkit-1/rules.d/50-devicemesh-bot.rules
libexec=/usr/local/libexec/devicemesh-bot
etc=/etc/devicemesh-bot
timers="devicemesh-bot-backup.timer devicemesh-bot-health.timer"
ops_units="devicemesh-bot-backup.service devicemesh-bot-backup.timer devicemesh-bot-health.service devicemesh-bot-health.timer"

fail() { echo "$*" >&2; exit 1; }

# Read one line without echo, so the secret is not on screen or in the shell history.
read_secret() {
    printf "%s: " "$1"
    if [ -t 0 ]; then
        trap 'stty echo' EXIT
        stty -echo
    fi
    read -r secret
    if [ -t 0 ]; then stty echo; fi
    echo
}

[ "$(id -u)" -eq 0 ] || fail "Run as root (sudo)."
command -v systemctl >/dev/null || fail "systemd is required (ADR 0007)."

if [ "${1:-}" = "--uninstall" ]; then
    # shellcheck disable=SC2086 # unit names have no spaces
    systemctl disable --now $timers 2>/dev/null || true
    systemctl disable --now devicemesh-bot.service 2>/dev/null || true
    systemctl stop devicemesh-bot-update.service 2>/dev/null || true
    for u in $ops_units; do rm -f "/etc/systemd/system/$u"; done
    rm -f "$unit" "$update_unit" "$rule" "$bin" "$bin.next"
    rm -rf "$update_dir" "$libexec"
    systemctl daemon-reload
    echo "devicemesh-bot removed. The controller key, registry and journal stay in $data;"
    echo "the backups in /var/lib/devicemesh-bot-backup and the passphrase in $etc stay too."
    exit 0
fi

binary=""
case ${1:-} in --* | "") ;; *) binary=$1; shift ;; esac
bot="" mail=""
while [ $# -gt 0 ]; do
    [ $# -ge 2 ] || fail "missing value for $1"
    case $1 in
        --bot) bot=$2 ;;
        --mail) mail=$2 ;;
        *) fail "unknown argument $1" ;;
    esac
    shift 2
done
if [ -n "$binary" ]; then
    [ -f "$binary" ] || fail "No file at $binary."
else
    [ -x "$bin" ] || fail "Give BINARY, the path to devicemesh-bot."
fi
initialized=no
[ -e "$data/secret" ] && initialized=yes
if [ $initialized = no ] && { [ -z "$bot" ] || [ -z "$mail" ]; }; then
    fail "The bot has no identity yet: give --bot and --mail."
fi

id -u $user >/dev/null 2>&1 ||
    useradd --system --user-group --no-create-home --home-dir "$data" --shell /usr/sbin/nologin $user
systemctl stop devicemesh-bot.service 2>/dev/null || true
[ -z "$binary" ] || install -m 0755 "$binary" "$bin"
install -d -o $user -g $user -m 0700 "$data"
install -m 0644 "$here/devicemesh-bot.service" "$unit"
# Update helper: runs as root only when the bot starts it. Its folder is root's and readable by the
# bot for the result file; the helper refuses a folder that anyone else can write.
install -m 0644 "$here/devicemesh-bot-update.service" "$update_unit"
install -d -o root -g root -m 0755 "$update_dir"
install -d -m 0755 /etc/polkit-1/rules.d
install -m 0644 "$here/50-devicemesh-bot.rules" "$rule"
command -v pkcheck >/dev/null ||
    echo "polkit is not installed: the bot cannot start its update helper, so it cannot update itself." >&2
# Backups and the host check (2026-12-19). The passphrase file is the owner's: this script never
# writes it, only the folder it goes into.
install -d -m 0755 "$libexec"
install -m 0755 "$here/devicemesh-bot-backup.sh" "$libexec/backup"
install -m 0755 "$here/devicemesh-bot-health.sh" "$libexec/health"
for u in $ops_units; do install -m 0644 "$here/$u" "/etc/systemd/system/$u"; done
install -d -o root -g root -m 0700 "$etc"
systemctl daemon-reload

link=""
if [ $initialized = no ]; then
    echo "Create the bot identity. Get the bot token from @BotFather."
    read_secret "Bot token"
    token=$secret
    read_secret "Mailbox app password"
    umask 077
    out=$(DEVICEMESH_BOT_TOKEN=$token DEVICEMESH_MAIL_PASSWORD=$secret "$bin" --config "$data" init --bot "$bot" --mail "$mail") ||
        fail "init failed. Run the script again."
    token="" secret=""
    echo "$out" | grep -E '^(Owner ID|Controller fingerprint):' || true
    link=$(echo "$out" | grep -m1 '^https://t\.me/' || true)
fi
# Files written by root (init, rebind-owner, set-mail-password) go to the service user on every run.
# Only root-owned folders and single-link files: a hard link that the service user made to a system file
# stays as it is (T27). -h changes a symbolic link itself, never its target.
find "$data" -user root \( -type d -o -type f -links 1 \) -exec chown -h $user:$user {} +

systemctl enable --now devicemesh-bot.service
# shellcheck disable=SC2086 # unit names have no spaces
systemctl enable --now $timers
echo "devicemesh-bot started."
if [ ! -e "$etc/backup-passphrase" ]; then
    echo "Daily backups are off until you make the passphrase file $etc/backup-passphrase (root, mode"
    echo "0600, one line of 12 characters or more); see docs/TELEGRAM_INTEGRATION.md, Backups on Linux."
fi
if [ -n "$link" ]; then
    echo "Open this link in Telegram within 10 minutes. It works once:"
    echo "$link"
fi
