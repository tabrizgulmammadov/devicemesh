#!/bin/sh
# Install devicemesh-agent as the LaunchDaemon devicemesh.agent (ADR 0007, ADR 0016).
#   sudo sh install-agent.sh BINARY [--alias NAME --mail ADDRESS --smtp HOST:PORT]
#   sudo sh install-agent.sh --uninstall
# If the device is not paired yet, the script asks for the /pair code and the mailbox app password;
# --alias, --mail and --smtp are needed only for that first pairing.
# --uninstall keeps the data directory (the device identity) and the _devicemesh user.
# Safe to run again: each step converges to the same end state.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
# setup.sh makes this folder, which only root may change (security audit O2).
bin="/Library/Application Support/DeviceMesh/bin/devicemesh-agent"
data="/Library/Application Support/DeviceMesh/agent"

fail() { echo "$*" >&2; exit 1; }

[ "$(id -u)" -eq 0 ] || fail "Run as root (sudo)."

if [ "${1:-}" = "--uninstall" ]; then
    exec sh "$here/uninstall.sh"
fi

[ $# -ge 1 ] || fail "usage: sudo sh install-agent.sh BINARY [--alias NAME --mail ADDRESS --smtp HOST:PORT]"
binary=$1
shift
[ -f "$binary" ] || fail "No file at $binary."
paired=no
[ -e "$data/secret" ] && paired=yes
if [ $paired = no ] && [ $# -lt 6 ]; then
    fail "The device is not paired yet: give --alias, --mail and --smtp."
fi

# The steps below are shared with the .pkg (ADR 0017).
sh "$here/setup.sh"
launchctl bootout system/devicemesh.agent 2>/dev/null || true
install -m 0755 -o root -g wheel "$binary" "$bin"
# The command, for root only through sudo: a link that the user may own, to the root-only file.
install -d -m 0755 /usr/local/bin
ln -sfh "$bin" /usr/local/bin/devicemesh-agent
[ $paired = no ] || set --
DEVICEMESH_PLIST="$here/devicemesh.agent.plist" sh "$here/devicemesh-pair.sh" "$@"
