#!/bin/sh
# Package postremove (ADR 0017). The device identity and the service user stay, as in install-agent.sh --uninstall.
set -eu
if [ -d /run/systemd/system ]; then
    systemctl daemon-reload
fi
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
case "${1:-}" in
    remove | purge | 0)
        # Cisco's OpenH264 (ADR 0036), downloaded by devicemesh-openh264: not a file of the package.
        rm -f /usr/lib/devicemesh/libopenh264.so.8
        rmdir /usr/lib/devicemesh 2>/dev/null || true
        echo "The device identity stays in /var/lib/devicemesh; delete the device in Telegram (/delete) before you remove it."
        ;;
esac
