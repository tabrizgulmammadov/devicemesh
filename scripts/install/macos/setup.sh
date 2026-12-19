#!/bin/sh
# Root setup steps of the macOS agent (ADR 0007, ADR 0016), shared by install-agent.sh and the .pkg (ADR 0017):
# the _devicemesh user, the data, log and socket folders (and the LaunchDaemon that makes the socket folder
# again at each boot), and the sudoers file. It does not start the agent.
set -eu
user=_devicemesh
data="/Library/Application Support/DeviceMesh/agent"
logs=/Library/Logs/DeviceMesh
sudoers=/etc/sudoers.d/devicemesh

fail() { echo "$*" >&2; exit 1; }
[ "$(id -u)" -eq 0 ] || fail "Run as root (sudo)."

# Programs that root runs (the update helper; devicemesh-pair, -remote-desktop and -uninstall through
# sudo) and the agent that holds the device key live in a folder that only root may change (security
# audit O2): Homebrew for Intel Macs gives /usr/local/bin to the user, and any program of that user
# could replace a file there. /usr/local/bin keeps links to them, for the commands only.
bindir="/Library/Application Support/DeviceMesh/bin"
# A real folder of root that group and others cannot write.
root_only() {
    [ -d "$1" ] && [ ! -L "$1" ] && [ "$(stat -f %u "$1")" = 0 ] &&
        [ $((0$(stat -f %Lp "$1") & 022)) -eq 0 ]
}
for dir in /Library "/Library/Application Support"; do
    root_only "$dir" || fail "$dir must be root's and writable by root only. Check it, then run again."
done
for dir in "/Library/Application Support/DeviceMesh" "$bindir"; do
    [ ! -L "$dir" ] || fail "$dir is a link. Remove it, then run again."
    install -d -o root -g wheel -m 0755 "$dir"
    chown root:wheel "$dir"
    chmod 0755 "$dir"
    root_only "$dir" || fail "$dir is not root's."
done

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
# The desktop helper socket folder (ADR 0027): /var/run is root's, and the agent runs as $user.
# macOS empties /var/run at every boot, so the LaunchDaemon devicemesh.rundir makes it again at
# each boot (it runs once, as root); this line makes it now. An agent that starts first waits up to 60 s.
install -d -o $user -g $user -m 0755 /var/run/devicemesh
rundir_plist=/Library/LaunchDaemons/devicemesh.rundir.plist
tmp=$(mktemp)
cat >"$tmp" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>devicemesh.rundir</string>
    <key>ProgramArguments</key>
    <array>
        <string>/usr/bin/install</string>
        <string>-d</string>
        <string>-o</string>
        <string>_devicemesh</string>
        <string>-g</string>
        <string>_devicemesh</string>
        <string>-m</string>
        <string>0755</string>
        <string>/var/run/devicemesh</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>
PLIST
install -m 0644 -o root -g wheel "$tmp" "$rundir_plist"
rm -f "$tmp"
# launchd reads the file again at each boot, so a loaded job need not be loaded again.
launchctl print system/devicemesh.rundir >/dev/null 2>&1 || launchctl bootstrap system "$rundir_plist"

# The only privileged paths: two fixed shutdown lines (ADR 0007) and the start of the update helper
# (ADR 0024). visudo checks the file before it goes live.
tmp=$(mktemp)
echo "$user ALL=(root) NOPASSWD: /sbin/shutdown -r now, /sbin/shutdown -h now, /bin/launchctl kickstart system/devicemesh.update" >"$tmp"
visudo -cf "$tmp" >/dev/null || { rm -f "$tmp"; fail "sudoers check failed."; }
install -m 0440 -o root -g wheel "$tmp" "$sudoers"
rm -f "$tmp"

# Update helper (ADR 0024): runs as root only when the agent starts it; it installs a checked .pkg.
# Its folder is root's and readable by the agent for the result file. Its log stays there too: the
# agent owns /Library/Logs/DeviceMesh and could point a log file there at a system file.
update_plist=/Library/LaunchDaemons/devicemesh.update.plist
install -d -o root -g wheel -m 0755 "/Library/Application Support/DeviceMesh/update"
tmp=$(mktemp)
cat >"$tmp" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>devicemesh.update</string>
    <key>ProgramArguments</key>
    <array>
        <string>/Library/Application Support/DeviceMesh/bin/devicemesh-agent</string>
        <string>--config</string>
        <string>/Library/Application Support/DeviceMesh/agent</string>
        <string>update-helper</string>
        <string>/Library/Application Support/DeviceMesh/update</string>
    </array>
    <key>RunAtLoad</key>
    <false/>
    <key>Umask</key>
    <integer>18</integer>
    <key>StandardOutPath</key>
    <string>/Library/Application Support/DeviceMesh/update/helper.log</string>
    <key>StandardErrorPath</key>
    <string>/Library/Application Support/DeviceMesh/update/helper.log</string>
</dict>
</plist>
PLIST
install -m 0644 -o root -g wheel "$tmp" "$update_plist"
rm -f "$tmp"
# The helper runs this script through the .pkg postinstall: never unload it while it runs, or it stops
# itself. Otherwise load the file again, so a job from before audit O2 runs the program in $bindir now;
# a running helper's job takes the new file at the next start of the Mac.
if ! launchctl print system/devicemesh.update >/dev/null 2>&1; then
    launchctl bootstrap system "$update_plist"
elif ! launchctl print system/devicemesh.update | grep -q 'state = running'; then
    launchctl bootout system/devicemesh.update 2>/dev/null || true
    n=0
    while launchctl print system/devicemesh.update >/dev/null 2>&1 && [ $n -lt 20 ]; do
        sleep 0.5
        n=$((n + 1))
    done
    launchctl bootstrap system "$update_plist"
fi
