#!/bin/sh
# Package preremove (ADR 0017). Stop the service only on removal, not on upgrade:
# deb passes "remove", rpm passes the count of versions left (0 on removal).
set -eu
case "${1:-}" in
    remove | 0)
        if [ -d /run/systemd/system ]; then
            systemctl disable --now devicemesh-agent.service || true
        fi
        ;;
esac
