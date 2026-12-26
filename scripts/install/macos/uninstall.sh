#!/bin/sh
# Remove the macOS agent (ADR 0016, ADR 0017): daemon, desktop helper agent, sudoers file, programs, the viewer app
# and package receipt.
# Installed by the .pkg as devicemesh-uninstall. Keeps the device identity and the _devicemesh user.
set -eu
label=devicemesh.agent
data="/Library/Application Support/DeviceMesh/agent"

[ "$(id -u)" -eq 0 ] || { echo "Run as root (sudo)." >&2; exit 1; }
launchctl bootout system/$label 2>/dev/null || true
launchctl bootout system/devicemesh.update 2>/dev/null || true
launchctl bootout system/devicemesh.rundir 2>/dev/null || true
# Desktop helpers (ADR 0027): without the socket launchd does not start them again (KeepAlive PathState).
rm -rf /var/run/devicemesh
console=$(stat -f %u /dev/console 2>/dev/null || echo 0)
[ "$console" = 0 ] || launchctl bootout "gui/$console/devicemesh.desktop" 2>/dev/null || true
# -f: the process name is cut to 16 characters, so match the program path.
pkill -f '^(/usr/local/bin|/Library/Application Support/DeviceMesh/bin)/devicemesh-desktop( |$)' 2>/dev/null || true
rm -rf "/Library/Application Support/DeviceMesh/update"
rm -f /Library/LaunchDaemons/$label.plist /Library/LaunchDaemons/devicemesh.update.plist \
    /Library/LaunchDaemons/devicemesh.rundir.plist /etc/sudoers.d/devicemesh \
    /Library/LaunchAgents/devicemesh.desktop.plist /usr/local/bin/devicemesh-agent /usr/local/bin/devicemesh-pair \
    /usr/local/bin/devicemesh-uninstall /usr/local/bin/devicemesh-desktop /usr/local/bin/devicemesh-view \
    /usr/local/bin/devicemesh-remote-desktop
rm -rf "/Library/Services/Send with DeviceMesh.workflow"
rm -rf /usr/local/share/devicemesh /usr/local/share/doc/devicemesh-agent "/Applications/DeviceMesh Viewer.app"
# The root-only folder (security audit O2): the agent's files; the bot's program stays if it is there.
bindir="/Library/Application Support/DeviceMesh/bin"
rm -f "$bindir/devicemesh-agent" "$bindir/devicemesh-desktop" "$bindir/devicemesh-pair" "$bindir/devicemesh-remote-desktop" \
    "$bindir/devicemesh-uninstall" "$bindir/devicemesh.agent.plist"
rmdir "$bindir" 2>/dev/null || true
# The key that signs the desktop helper on this Mac (ADR 0037).
rm -rf "/Library/Application Support/DeviceMesh/signing"
pkgutil --forget io.github.tabrizgulmammadov.devicemesh.agent >/dev/null 2>&1 || true
echo "devicemesh-agent removed. The device identity stays in $data; delete the device in Telegram (/delete) before you remove it."
