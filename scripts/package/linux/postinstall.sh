#!/bin/sh
# Package postinstall (ADR 0017): service user and data folder. The service starts only after devicemesh-pair.
set -eu
user=_devicemesh
data=/var/lib/devicemesh

id -u $user >/dev/null 2>&1 ||
    useradd --system --user-group --no-create-home --home-dir $data --shell /usr/sbin/nologin $user
install -d -o $user -g $user -m 0700 $data

if [ -d /run/systemd/system ]; then
    systemctl daemon-reload
    # On upgrade, a running agent restarts with the new binary; a stopped one stays stopped.
    systemctl try-restart devicemesh-agent.service
fi
# The viewer's devicemesh-view:// links (ADR 0026 step 7) and its icon. Both tools are optional.
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t /usr/share/icons/hicolor || true
fi
# H.264 on Linux (ADR 0035): only where the person turned OpenH264 on, an older file is replaced by the
# version this package pins. A failed download leaves the old one and does not fail the install.
if [ -e /usr/lib/devicemesh/libopenh264.so.8 ]; then
    /usr/bin/devicemesh-openh264 refresh || true
fi
[ -e $data/secret ] || echo "Next step: sudo devicemesh-pair --alias NAME --mail ADDRESS --smtp HOST:PORT"
