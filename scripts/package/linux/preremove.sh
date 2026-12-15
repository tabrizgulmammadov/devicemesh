#!/bin/sh
# Package preremove (ADR 0017). Stop the service only on removal, not on upgrade:
# deb passes "remove", rpm passes the count of versions left (0 on removal).
set -eu
case "${1:-}" in
    remove | 0)
        if [ -d /run/systemd/system ]; then
            systemctl disable --now devicemesh-agent.service || true
        fi
        # Desktop helpers in signed-in sessions (ADR 0027), X11 and Wayland (ADR 0028): their agent is gone
        # with the package.
        if command -v pkill >/dev/null 2>&1; then
            # -f: the process name is cut to 15 characters, so match the program path.
            pkill -f '^/usr/bin/devicemesh-desktop(-wayland)?( |$)' || true
        fi
        ;;
esac
