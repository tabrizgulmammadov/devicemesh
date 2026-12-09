#!/bin/sh
# Root setup steps of the macOS agent (ADR 0007, ADR 0016), shared by install-agent.sh and the .pkg (ADR 0017):
# the _devicemesh user, the data and log folders, and the sudoers file. It does not start the agent.
set -eu
user=_devicemesh
data="/Library/Application Support/DeviceMesh/agent"
logs=/Library/Logs/DeviceMesh
sudoers=/etc/sudoers.d/devicemesh

fail() { echo "$*" >&2; exit 1; }
[ "$(id -u)" -eq 0 ] || fail "Run as root (sudo)."

# A hidden system user and group with the same free ID below 500, no shell and no password.
if ! dscl . -read /Users/$user >/dev/null 2>&1; then
    used=$( (dscl . -list /Users UniqueID; dscl . -list /Groups PrimaryGroupID) | awk '{print $2}')
    id=""
    for i in $(seq 300 399); do
        echo "$used" | grep -qx "$i" || { id=$i; break; }
    done
    [ -n "$id" ] || fail "No free user ID between 300 and 399."
    dscl . -create /Groups/$user PrimaryGroupID "$id"
    dscl . -create /Groups/$user RealName "DeviceMesh agent"
    dscl . -create /Users/$user UniqueID "$id"
    dscl . -create /Users/$user PrimaryGroupID "$id"
    dscl . -create /Users/$user UserShell /usr/bin/false
    dscl . -create /Users/$user NFSHomeDirectory /var/empty
    dscl . -create /Users/$user RealName "DeviceMesh agent"
    dscl . -create /Users/$user Password "*"
    dscl . -create /Users/$user IsHidden 1
fi

install -d -o $user -g $user -m 0700 "$data"
install -d -o $user -g $user -m 0750 "$logs"

# The only privileged path: two fixed command lines (ADR 0007). visudo checks the file before it goes live.
tmp=$(mktemp)
echo "$user ALL=(root) NOPASSWD: /sbin/shutdown -r now, /sbin/shutdown -h now" >"$tmp"
visudo -cf "$tmp" >/dev/null || { rm -f "$tmp"; fail "sudoers check failed."; }
install -m 0440 -o root -g wheel "$tmp" "$sudoers"
rm -f "$tmp"
