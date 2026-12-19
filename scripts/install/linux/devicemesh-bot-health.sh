#!/bin/sh
# Bot host check, run by devicemesh-bot-health.service every 5 minutes (devicemesh-bot-health.timer).
# Read it with `journalctl -u devicemesh-bot-health`; problems are logged at priority err.
# - devicemesh-bot: a failed unit (systemd gave up restarting it) is started again. A unit that was
#   stopped by hand stays stopped, with a warning: the owner may stop the bot on purpose (bot move,
#   docs/OWNER_STEPS.md 7.8 and 10).
# - iroh-relay.service, when it exists (docs/OWNER_STEPS.md 10.1): started again when it failed or is
#   enabled but not running, and its /healthz is read on this host. Two failed reads in a row restart
#   the relay. The URL is https://HOSTNAME/healthz through 127.0.0.1 when /etc/iroh-relay.toml names
#   a hostname (Let's Encrypt), else http://127.0.0.1/healthz; RELAY_HEALTH_URL overrides it.
# - Backups (devicemesh-bot-backup.timer), when the passphrase file exists: a warning when the newest
#   local copy is older than 2 days.
# - Disk: an error when the file system of /var/lib is 90 % full or more.
# When everything passed and HEARTBEAT_URL is set (in /etc/devicemesh-bot/health.env), the check
# fetches that URL, for an outside monitor that alerts when the pings stop (docs: Health checks).
# Exit status 1 when a problem was found, so the unit shows as failed until the next good check.
set -u

state=${STATE_DIRECTORY:-/var/lib/devicemesh-bot-health}
problems=0
err() { echo "<3>$*"; problems=$((problems + 1)); }
warn() { echo "<4>$*"; }
info() { echo "<6>$*"; }

# active, activating (also the wait before an automatic restart), failed, inactive, ...
state_of() { systemctl is-active "$1" 2>/dev/null; }
enabled() { [ "$(systemctl is-enabled "$1" 2>/dev/null)" = enabled ]; }
restart() {
    systemctl reset-failed "$1" 2>/dev/null
    systemctl restart "$1" || err "$1 did not start again."
}

# The bot.
case $(state_of devicemesh-bot.service) in
    active | activating | reloading) ;;
    failed)
        err "devicemesh-bot had failed (systemd stopped restarting it); starting it again."
        restart devicemesh-bot.service ;;
    *)
        if enabled devicemesh-bot.service; then
            warn "devicemesh-bot is enabled but stopped; left stopped (stopped by hand?). Start it with: systemctl start devicemesh-bot"
        fi ;;
esac

# The relay, when this host runs one.
if [ -n "$(systemctl list-unit-files --no-legend iroh-relay.service 2>/dev/null)" ]; then
    relay_state=$(state_of iroh-relay.service)
    case $relay_state in
        active | activating | reloading) ;;
        failed)
            err "iroh-relay had failed; starting it again."
            restart iroh-relay.service ;;
        *)
            if enabled iroh-relay.service; then
                err "iroh-relay is enabled but $relay_state; starting it."
                restart iroh-relay.service
            fi ;;
    esac
    if [ "$relay_state" = active ]; then
        url=${RELAY_HEALTH_URL:-}
        resolve=""
        if [ -z "$url" ]; then
            host=$(sed -n 's/^[[:space:]]*hostname[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' \
                /etc/iroh-relay.toml 2>/dev/null | head -n 1)
            if [ -n "$host" ]; then
                url=https://$host/healthz resolve="--resolve $host:443:127.0.0.1"
            else
                url=http://127.0.0.1/healthz
            fi
        fi
        failures=$(cat "$state/relay-failures" 2>/dev/null || echo 0)
        case $failures in '' | *[!0-9]*) failures=0 ;; esac
        # shellcheck disable=SC2086 # $resolve is empty or two words
        if body=$(curl -fsS --max-time 10 $resolve "$url" 2>&1) && echo "$body" | grep -q '"status":"ok"'; then
            echo 0 > "$state/relay-failures"
        else
            failures=$((failures + 1))
            echo "$failures" > "$state/relay-failures"
            if [ "$failures" -ge 2 ]; then
                err "iroh-relay: $url failed $failures times in a row ($body); restarting the relay."
                restart iroh-relay.service
                echo 0 > "$state/relay-failures"
            else
                warn "iroh-relay: $url failed ($body); restarting after a second failure."
            fi
        fi
    fi
fi

# Backups, when they are on.
if [ -e /etc/devicemesh-bot/backup-passphrase ] && enabled devicemesh-bot-backup.timer; then
    if [ -z "$(find /var/lib/devicemesh-bot-backup -maxdepth 1 -type f -name 'bot-*.dmbk' -mmin -2880 2>/dev/null)" ]; then
        warn "No bot backup in the last 2 days in /var/lib/devicemesh-bot-backup. See: journalctl -u devicemesh-bot-backup"
    fi
fi

# Disk.
used=$(df -P /var/lib | awk 'NR == 2 { sub("%", "", $5); print $5 }')
if [ -n "$used" ] && [ "$used" -ge 90 ]; then
    err "The file system of /var/lib is $used % full."
fi

if [ "$problems" -gt 0 ]; then
    exit 1
fi
info "All checks passed."
if [ -n "${HEARTBEAT_URL:-}" ]; then
    curl -fsS --max-time 10 -o /dev/null "$HEARTBEAT_URL" || warn "The heartbeat URL did not answer."
fi
