#!/bin/sh
# Starts the desktop helper at sign-in (ADR 0026 point 1, ADR 0027 Decision 2), run by the XDG autostart
# entry /etc/xdg/autostart/devicemesh-desktop.desktop in each graphical session.
# The helper runs only when remote desktop is on: the agent makes its helper socket only with
# remote_desktop = true in config.toml (the user cannot read that file, but can see the socket).
# - /run/devicemesh exists while the agent runs (systemd RuntimeDirectory). Socket there: start the helper.
#   No socket 30 s after the agent started: remote desktop is off, exit.
# - No /run/devicemesh: the agent is not running yet (it waits for the network), so wait up to 5 minutes.
# Wayland sessions are skipped: the Linux helper captures through X11 only (ADR 0026 point 9).
# Turned on while you are signed in: sign out and in again, or run devicemesh-desktop yourself.
set -u
dir=/run/devicemesh
socket=$dir/desktop.sock

[ "${XDG_SESSION_TYPE:-x11}" = wayland ] && exit 0
tries=0 without_socket=0
while [ $tries -lt 60 ]; do
    [ -S $socket ] && exec /usr/bin/devicemesh-desktop
    if [ -d $dir ]; then
        without_socket=$((without_socket + 1))
        [ $without_socket -ge 6 ] && exit 0
    fi
    sleep 5
    tries=$((tries + 1))
done
exit 0
