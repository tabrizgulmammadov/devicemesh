DeviceMesh Agent for Windows
============================

This folder holds the DeviceMesh agent and its helpers. Your Telegram bot
manages this computer through them. The bot sends no commands until you
approve the computer in the bot's Mini App.

Files in this folder
--------------------
devicemesh-agent.exe            The agent. It runs as the DeviceMeshAgent service.
devicemesh-desktop.exe          The screen helper for remote desktop. The agent starts it.
devicemesh-view.exe             DeviceMesh Viewer (Start menu). Not needed for the Mini App screen.
devicemesh-pair.ps1             Pairs this computer with your bot.
devicemesh-remote-desktop.ps1   Turns remote desktop on or off.
install-agent.ps1               Sets up the service. The setup runs it for you.

Run the commands below in PowerShell as administrator.

Pair this computer
------------------
The setup pairs it on its last page: keep "Pair this device now" ticked
and click Finish. A window shows a QR code: scan it with your phone camera,
Telegram opens your bot and shows a 6-digit code, and you type that code
in the window. To pair later, run:
   powershell -ExecutionPolicy Bypass -File "C:\Program Files\DeviceMesh\devicemesh-pair.ps1"
For a self-hosted bot, add -Bot and the address that the bot's /pair
message shows. -Alias NAME names the computer (default: its computer name).

A bot from before QR pairing gives a pairing code instead:
1. In the Mini App, tap "Get a pairing code". The code comes in the chat.
2. Run the command above with -Code.
3. Give a name (Enter keeps the computer name), the Gmail address of your
   DeviceMesh, the code and the app password. For a mailbox that is not
   Gmail, it also asks for its SMTP server as HOST:PORT.
4. In the Mini App, compare the fingerprint and tap Approve.

A computer deleted in the bot while it was online forgot its pairing then:
run the command above again, without -Reset.
To pair an already paired computer again, for example with another bot,
add -Reset to the command above. The old identity moves to
C:\ProgramData\DeviceMesh\agent.old-<time>. Delete the device in the old
bot (/delete), then remove that folder: it holds the old key and mailbox password.

Remote desktop
--------------
Pairing turns remote desktop on, and nobody is asked at the screen.
On, no question:
   powershell -ExecutionPolicy Bypass -File "C:\Program Files\DeviceMesh\devicemesh-remote-desktop.ps1" on -Consent allow
On, the person at the screen is asked each time:
   powershell -ExecutionPolicy Bypass -File "C:\Program Files\DeviceMesh\devicemesh-remote-desktop.ps1" on -Consent ask
Off:
   powershell -ExecutionPolicy Bypass -File "C:\Program Files\DeviceMesh\devicemesh-remote-desktop.ps1" off

The setup asks with two options: "Allow remote desktop" and "No question at the screen".
A silent setup takes /REMOTEDESKTOP=1 (on) or /REMOTEDESKTOP=0 (off),
and /CONSENT=ask (each session allowed at the screen) or /CONSENT=allow (no question).
Without it, an update keeps the setting of a paired computer.

Updates and removal
-------------------
The bot offers "Update to X.Y.Z" in the Mini App when a new release is out.
To remove the agent: Settings > Apps > DeviceMesh Agent > Uninstall.

More: https://github.com/tabrizgulmammadov/devicemesh
