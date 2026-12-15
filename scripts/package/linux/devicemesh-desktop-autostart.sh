#!/bin/sh
# Starts the desktop helper at sign-in (ADR 0026 point 1, ADR 0027 Decision 2), run by the XDG autostart
# entry /etc/xdg/autostart/devicemesh-desktop.desktop in each graphical session.
# The helper runs only when remote desktop is on: the agent makes its helper socket only with
# remote_desktop = true in config.toml (the user cannot read that file, but can see the socket).
# - /run/devicemesh exists while the agent runs (systemd RuntimeDirectory). Socket there: start the helper.
#   No socket 30 s after the agent started: remote desktop is off, exit.
# - No /run/devicemesh: the agent is not running yet (it waits for the network), so wait up to 5 minutes.
# Wayland sessions (XDG_SESSION_TYPE=wayland) run the portal program devicemesh-desktop-wayland instead
# (ADR 0028 Decision 1), with the same socket wait and upgrade loop; without that program they are skipped.
# Turned on while you are signed in: sign out and in again, or run devicemesh-desktop yourself.
# After an upgrade (ADR 0027 Progress 2026-12-14) the running helper sees its program file replaced
# and, once no remote session runs, exits with 75; this script then starts the new program.
# The paths can be changed through the environment for tests (apps/desktop-helper/tests/autostart.rs);
# the script runs as the signed-in user, who can start any program anyway.
set -u
dir=${DEVICEMESH_RUN_DIR:-/run/devicemesh}
socket=$dir/desktop.sock
helper=${DEVICEMESH_DESKTOP_HELPER:-/usr/bin/devicemesh-desktop}
wayland_helper=${DEVICEMESH_DESKTOP_WAYLAND_HELPER:-/usr/bin/devicemesh-desktop-wayland}
replaced=75

# Runs the helper until it exits with another status (that status is the script's) or the script is
# stopped (the helper is stopped with it). A replaced helper is started again; five replaced exits in a
# row, each within a minute of its start, end the script, with a growing wait, so a loop cannot spin.
serve() {
    quick=0 child=
    trap '[ -n "$child" ] && kill "$child" 2>/dev/null; exit 143' HUP INT TERM
    while :; do
        started=$(date +%s)
        "$helper" &
        child=$!
        status=0
        wait "$child" || status=$?
        child=
        [ "$status" -eq $replaced ] || exit "$status"
        if [ $(($(date +%s) - started)) -lt 60 ]; then
            quick=$((quick + 1))
        else
            quick=0
        fi
        if [ $quick -ge 5 ]; then
            echo "devicemesh-desktop-autostart: the helper exited with $replaced $quick times in a row; not started again" >&2
            exit "$status"
        fi
        sleep $((quick * 3))
    done
}

if [ "${XDG_SESSION_TYPE:-x11}" = wayland ]; then
    if [ ! -f "$wayland_helper" ] || [ ! -x "$wayland_helper" ]; then
        exit 0
    fi
    helper=$wayland_helper
fi
tries=0 without_socket=0
while [ $tries -lt 60 ]; do
    [ -S "$socket" ] && serve
    if [ -d "$dir" ]; then
        without_socket=$((without_socket + 1))
        [ $without_socket -ge 6 ] && exit 0
    fi
    sleep 5
    tries=$((tries + 1))
done
exit 0
