DeviceMesh Agent for macOS
==========================

The package installs the DeviceMesh agent and its helpers. Your Telegram bot
manages this Mac through them. The bot sends no commands until you approve
the Mac in the bot's Mini App.

Files
-----
/usr/local/bin/devicemesh-agent            The agent. It runs as the LaunchDaemon devicemesh.agent.
/usr/local/bin/devicemesh-desktop          The screen helper for remote desktop (LaunchAgent devicemesh.desktop).
/usr/local/bin/devicemesh-view             DeviceMesh Viewer. Not needed for the Mini App screen.
/usr/local/bin/devicemesh-pair             Pairs this Mac with your bot.
/usr/local/bin/devicemesh-remote-desktop   Turns remote desktop on or off.
/usr/local/bin/devicemesh-uninstall        Removes the agent.

The agent, the screen helper and the three commands that run as root are in
/Library/Application Support/DeviceMesh/bin, a folder that only root may
change; /usr/local/bin has links to them. On a Mac with Homebrew for Intel,
/usr/local/bin belongs to your user, so a program of yours could change a
file there that root runs.

Run the commands below in Terminal.

Pair this Mac
-------------
1. In the bot's Mini App, tap "Pair a device", pick macOS, then tap
   "Get a pairing code". The code comes in the chat.
2. Run:
   sudo devicemesh-pair
   It asks for a name for this Mac (Enter keeps the computer name) and the bot's
   mailbox address. For a Gmail address it uses smtp.gmail.com:465; for another
   provider it also asks for the SMTP server as HOST:PORT.
   It also asks how remote desktop should work: on with no question at the screen,
   on with the person at the screen allowing each session, or off. Run it again to change it.
3. Paste the code and the mailbox app password when it asks.
4. In the Mini App, compare the fingerprint and tap Approve.

A Mac deleted in the bot while it was online forgot its pairing then: run
sudo devicemesh-pair again, without --reset.
To pair an already paired Mac again, for example with another bot, run
sudo devicemesh-pair --reset. The old identity moves to
"/Library/Application Support/DeviceMesh/agent.old-<time>". Delete the device
in the old bot (/delete), then remove that folder: it holds the old key and mailbox password.

Screen access (once)
--------------------
In System Settings > Privacy & Security, turn on devicemesh-desktop under
Screen Recording and under Accessibility. If it is missing, add
/Library/Application Support/DeviceMesh/bin/devicemesh-desktop with +
(Command-Shift-G opens a path). Without this, the screen stays black and input
does nothing. The installer signs the helper with a key made on this Mac, the
same each time, so updates keep these permissions (ADR 0037).

Remote desktop
--------------
Pairing turns remote desktop on, and nobody is asked at the screen.
On, no question:       sudo devicemesh-remote-desktop on --consent allow
On, ask each time:     sudo devicemesh-remote-desktop on --consent ask
Off:                   sudo devicemesh-remote-desktop off

Updates and removal
-------------------
The bot offers "Update to X.Y.Z" in the Mini App when a new release is out.
To remove the agent: sudo devicemesh-uninstall

More: https://github.com/tabrizgulmammadov/devicemesh
