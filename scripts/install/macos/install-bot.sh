#!/bin/sh
# Install devicemesh-bot as the LaunchDaemon devicemesh.bot on the controller host (ADR 0007, ADR 0016).
#   sudo sh install-bot.sh [BINARY] [--bot USERNAME --mail ADDRESS]
#   sudo sh install-bot.sh --uninstall
# If the bot has no identity yet, the script asks for the bot token and the mailbox app password, runs init,
# starts the daemon and shows the one-time owner link. --bot and --mail are needed only for that first run.
# --uninstall keeps the data directory (controller key, registry, journal) and the _devicemeshbot user.
# The script also installs the update helper (ADR 0024, bot self-update): the LaunchDaemon
# devicemesh.bot.update as root, its folder, and one sudoers line that lets _devicemeshbot start it.
# An install from before 2026-12-15 needs one more run of this script.
# Without BINARY the installed binary stays: run it so after rebind-owner or set-mail-password as root.
# Safe to run again: each step converges to the same end state.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
user=_devicemeshbot
label=devicemesh.bot
# The program runs as root for the update helper and holds the controller key: it lives in a folder that
# only root may change (security audit O2). /usr/local/bin can belong to the user (Homebrew for Intel
# Macs); it keeps a link for the command. Before 2026-12-19 the program was /usr/local/bin/devicemesh-bot.
bindir="/Library/Application Support/DeviceMesh/bin"
bin=$bindir/devicemesh-bot
old_bin=/usr/local/bin/devicemesh-bot
data="/Library/Application Support/DeviceMesh/bot"
logs=/Library/Logs/DeviceMeshBot
plist=/Library/LaunchDaemons/$label.plist
update_label=devicemesh.bot.update
update_plist=/Library/LaunchDaemons/$update_label.plist
update_dir="/Library/Application Support/DeviceMesh/bot-update"
sudoers=/etc/sudoers.d/devicemesh-bot

fail() { echo "$*" >&2; exit 1; }

# A real folder of root that group and others cannot write.
root_only() {
    [ -d "$1" ] && [ ! -L "$1" ] && [ "$(stat -f %u "$1")" = 0 ] &&
        [ $((0$(stat -f %Lp "$1") & 022)) -eq 0 ]
}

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

if [ "${1:-}" = "--uninstall" ]; then
    launchctl bootout system/$label 2>/dev/null || true
    launchctl bootout system/$update_label 2>/dev/null || true
    rm -f "$plist" "$update_plist" "$sudoers" "$bin" "$bin.next"
    [ ! -L "$old_bin" ] || rm -f "$old_bin"
    rmdir "$bindir" 2>/dev/null || true
    rm -rf "$update_dir"
    echo "devicemesh-bot removed. The controller key, registry and journal stay in $data."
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
elif [ ! -x "$bin" ]; then
    # An install from before 2026-12-19: take its program, if no other account can have put it there.
    if [ -f "$old_bin" ] && [ ! -L "$old_bin" ] && [ "$(stat -f %u:%l "$old_bin")" = 0:1 ] &&
        [ $((0$(stat -f %Lp "$old_bin") & 022)) -eq 0 ]; then
        binary=$old_bin
    else
        fail "Give BINARY, the path to devicemesh-bot."
    fi
fi
for dir in /Library "/Library/Application Support"; do
    root_only "$dir" || fail "$dir must be root's and writable by root only. Check it, then run again."
done
for dir in "/Library/Application Support/DeviceMesh" "$bindir"; do
    [ ! -L "$dir" ] || fail "$dir is a link. Remove it, then run again."
    install -d -o root -g wheel -m 0755 "$dir"
    chown root:wheel "$dir"
    chmod 0755 "$dir"
    root_only "$dir" || fail "$dir is not root's."
done
initialized=no
[ -e "$data/secret" ] && initialized=yes
if [ $initialized = no ] && { [ -z "$bot" ] || [ -z "$mail" ]; }; then
    fail "The bot has no identity yet: give --bot and --mail."
fi

# A hidden system user and group with the same free ID below 500, no shell and no password.
# Same steps as the agent user in setup.sh.
if ! dscl . -read /Users/$user >/dev/null 2>&1; then
    used=$( (dscl . -list /Users UniqueID; dscl . -list /Groups PrimaryGroupID) | awk '{print $2}')
    id=""
    for i in $(seq 300 399); do
        echo "$used" | grep -qx "$i" || { id=$i; break; }
    done
    [ -n "$id" ] || fail "No free user ID between 300 and 399."
    dscl . -create /Groups/$user PrimaryGroupID "$id"
    dscl . -create /Groups/$user RealName "DeviceMesh bot"
    dscl . -create /Users/$user UniqueID "$id"
    dscl . -create /Users/$user PrimaryGroupID "$id"
    dscl . -create /Users/$user UserShell /usr/bin/false
    dscl . -create /Users/$user NFSHomeDirectory /var/empty
    dscl . -create /Users/$user RealName "DeviceMesh bot"
    dscl . -create /Users/$user Password "*"
    dscl . -create /Users/$user IsHidden 1
fi

launchctl bootout system/$label 2>/dev/null || true
if [ -n "$binary" ]; then
    install -m 0755 -o root -g wheel "$binary" "$bin.new"
    mv -f "$bin.new" "$bin"
fi
install -d -m 0755 /usr/local/bin
rm -f "$old_bin"
ln -s "$bin" "$old_bin"
install -d -o $user -g $user -m 0700 "$data"
install -d -o $user -g $user -m 0750 "$logs"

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

# Update helper: runs as root only when the bot starts it. Its folder is root's and readable by the bot
# for the result file; its log stays there too, because the bot owns its own log folder.
install -d -o root -g wheel -m 0755 "$update_dir"
install -m 0644 -o root -g wheel "$here/devicemesh.bot.update.plist" "$update_plist"
load_daemon $update_label "$update_plist" || fail "launchd did not load $update_plist."
# The only privileged path of the bot. visudo checks the file before it goes live.
tmp=$(mktemp)
echo "$user ALL=(root) NOPASSWD: /bin/launchctl kickstart system/$update_label" >"$tmp"
visudo -cf "$tmp" >/dev/null || { rm -f "$tmp"; fail "sudoers check failed."; }
install -m 0440 -o root -g wheel "$tmp" "$sudoers"
rm -f "$tmp"

install -m 0644 -o root -g wheel "$here/devicemesh.bot.plist" "$plist"
load_daemon $label "$plist" || fail "launchd did not load $plist."
echo "devicemesh-bot started."
if [ -n "$link" ]; then
    echo "Open this link in Telegram within 10 minutes. It works once:"
    echo "$link"
fi
