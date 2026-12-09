#!/bin/sh
# Package postremove (ADR 0017). The device identity and the service user stay, as in install-agent.sh --uninstall.
set -eu
if [ -d /run/systemd/system ]; then
    systemctl daemon-reload
fi
case "${1:-}" in
    remove | purge | 0)
        echo "The device identity stays in /var/lib/devicemesh; revoke the device in Telegram before you delete it."
        ;;
esac
