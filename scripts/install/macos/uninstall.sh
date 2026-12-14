#!/bin/sh
# Remove the macOS agent (ADR 0016, ADR 0017): daemon, sudoers file, programs and package receipt.
# Installed by the .pkg as devicemesh-uninstall. Keeps the device identity and the _devicemesh user.
set -eu
label=devicemesh.agent
data="/Library/Application Support/DeviceMesh/agent"

[ "$(id -u)" -eq 0 ] || { echo "Run as root (sudo)." >&2; exit 1; }
launchctl bootout system/$label 2>/dev/null || true
launchctl bootout system/devicemesh.update 2>/dev/null || true
rm -rf "/Library/Application Support/DeviceMesh/update"
rm -f /Library/LaunchDaemons/$label.plist /Library/LaunchDaemons/devicemesh.update.plist /etc/sudoers.d/devicemesh \
    /usr/local/bin/devicemesh-agent /usr/local/bin/devicemesh-pair /usr/local/bin/devicemesh-uninstall
rm -rf /usr/local/share/devicemesh /usr/local/share/doc/devicemesh-agent
pkgutil --forget io.github.tabrizgulmammadov.devicemesh.agent >/dev/null 2>&1 || true
echo "devicemesh-agent removed. The device identity stays in $data; revoke the device in Telegram before you delete it."
