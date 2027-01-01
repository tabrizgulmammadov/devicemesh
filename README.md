<p align="center">
  <img src="assets/brand/bot-avatar.jpg" width="112" height="112" alt="DeviceMesh bot profile picture">
</p>

<h1 align="center">DeviceMesh</h1>

<p align="center"><b>Connect. Control. Anywhere.</b></p>

<p align="center">
  <a href="https://github.com/tabrizgulmammadov/devicemesh/actions/workflows/ci.yml"><img src="https://github.com/tabrizgulmammadov/devicemesh/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/tabrizgulmammadov/devicemesh-releases/releases/latest"><img src="https://img.shields.io/github/v/release/tabrizgulmammadov/devicemesh-releases?label=release" alt="Latest release"></a>
  <img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue" alt="License: MIT OR Apache-2.0">
  <img src="https://img.shields.io/badge/platforms-Windows%20%7C%20Linux%20%7C%20macOS-0d9488" alt="Platforms: Windows, Linux, macOS">
</p>

DeviceMesh lets you manage your own Windows, Linux and macOS devices from a Telegram chat: status, network checks, restart, shutdown, updates and the device's screen. There is no central server. You run every part yourself.

The picture above is the bot's profile picture in Telegram. The bot sets it itself at start, from `assets/brand/bot-avatar.jpg`.

Signed releases are in [devicemesh-releases](https://github.com/tabrizgulmammadov/devicemesh-releases/releases/latest). 1.0.0 is the first stable release.

## How it works

```mermaid
flowchart LR
    YOU((You)) --> TG[Telegram chat<br/>and Mini App]
    TG <--> BOT[devicemesh-bot<br/>on a host you keep on]
    BOT == signed commands, QUIC ==> AG[devicemesh-agent<br/>on each device]
    AG -- signed events, through your relay --> BOT
```

| Program | Runs on | Does |
|---------|---------|------|
| `devicemesh-agent` | Each device, as a service | Keeps the device key, sends signed boot and IP events to the bot, runs signed commands |
| `devicemesh-desktop`, `devicemesh-desktop-wayland` | Each device, in the signed-in session | Captures the screen (H.264 or JPEG) and applies the mouse and keys |
| `devicemesh-bot` | One host you keep on | Your private Telegram bot, the only program that can send commands |
| `devicemesh-view` | Your computer (optional) | Desktop viewer for the remote screen |
| Mini App | Telegram | The page with the devices, the actions and the screen |

- The bot signs each command with its controller key. A device refuses anything else.
- Commands go to the device over QUIC (iroh). When there is no direct path, they go through an iroh relay that you run on the bot host.
- Devices send their events (boot, recovery, IP change) to the bot through that relay. The relay is a device's only way to reach the bot, so pairing needs it. Since 1.5.0 there is no mail.
- Offline alerts: `/watch NAME on`, or **Tell me when it goes offline** in the device's Checks tab, has the bot ask that device every 10 minutes and tell you once when it misses two checks in a row, and once when it answers again. Off by default, so a laptop that sleeps sends no notes.
- Health alerts: while a device is watched, the 10-minute check reads the memory and main disk lines of its status (agents 1.8.0 and newer), and its CPU and battery lines and one line per fixed disk (agents 1.10.0 and newer; the battery line only on a device with a battery). The bot tells you once when less than 10% of a disk is free (the alert names the disk, for example `C:` or `/home`), more than 90% of memory is in use, more than 90% of the CPU is in use at two checks in a row, or the battery is below 15% while the device runs on it, and once when it is back to normal. `/alert NAME` shows the limits, `/alert NAME disk 15`, `/alert NAME memory 85`, `/alert NAME cpu 85` and `/alert NAME battery 20` change them, `/alert NAME off` stops these notes and keeps the offline alert. The Checks tab shows the limits. An older agent sends no CPU or battery line, so it gets no such alert: `/alert NAME` says when the device needs `/update` for them. The status (`/status NAME`) shows the same lines, for example `CPU: 35% in use`, `Battery: 80% (charging)` and, for each fixed disk, `Disk C: 39.7 GB free of 270.0 GB` (Windows: the drive letter; macOS and Linux: the mount point, with pseudo file systems, system volumes and snaps left out; at most 8 disks). Such an agent also writes the main disk's line without a name first, so that a bot before 1.10.0 keeps its disk alert; a 1.10.0 bot leaves that line out.
- Scheduled commands: `/schedule NAME 03:00 restart` sends a command once, at the next 03:00; `/schedule NAME daily 03:00 restart` sends it every day. `/schedule group LABEL 03:00 restart` and `/schedule group LABEL daily 03:00 restart` do the same for a group (`/group`): at each run the bot sends the command to every approved device that has the label then, so a device put in the group later gets it too; a group schedule counts as one of the 20, and a run with no approved device in the group gives you one note. The commands are `restart`, `shutdown`, `update` (to the newest release the bot knows at that time; a device that already runs it gets nothing), `status` and `uptime`. Restart, shutdown and update ask once, when you add the schedule. At the time the bot sends the same signed command as if you typed it, so the reply comes to the chat after a short "Scheduled" note; devices need no update. The bot checks every 2 minutes, so the command goes out within 2 minutes after the set time. A run that the bot misses by more than 10 minutes, because it was not running, is not sent late: you get a note, a one-time schedule is removed and a daily one waits for the next day. `/schedule` lists the schedules with their numbers, `/schedule cancel ID` removes one; up to 20. Times are in your time zone: `/timezone +04:00` sets it as a fixed offset from UTC (UTC by default). Summer time is not followed: when the clocks change, set the new offset yourself. The Power tab of the Mini App lists a device's schedules, its group's among them; the chat adds and removes them.
- Names and groups: `/rename NAME NEW NAME` shows a device under your own name (up to 32 characters) in the chat and the Mini App; `/rename NAME` goes back to the name the device reported, and that name keeps working in commands. `/group NAME LABEL` puts a device in a group such as Home (up to 16 characters); lists show the devices under their group, and `/update group LABEL X.Y.Z` updates every device in it after one confirm. The Mini App has **Rename** and **Group** under **More** in the Power tab. Only the bot keeps names and groups; devices need no update.
- Ready actions: programs that the device's own `config.toml` names, such as restarting a service. `/action NAME` lists them as buttons and runs one after a confirm; the bot sends only the name. See [Ready actions](#ready-actions).
- Wake-on-LAN: `/wake NAME` turns a device on after `/shutdown` or sleep. Another of your devices in the same network sends the Wake-on-LAN signal for it. See [Wake-on-LAN](#wake-on-lan).
- The chat and the Mini App speak English, Azerbaijani and Russian. They start in the language of your Telegram app; `/lang` in the chat or the AZ/RU/EN choice in the Mini App changes both.

## Chat commands

Everything is in the Mini App. The same actions also work as text commands in the bot chat; `/help` lists them there, in your language. `NAME` is a device name from `/devices`.

| Command | Does |
|---------|------|
| `/menu` | Buttons for every device and action, in the chat |
| `/devices` | Lists your devices |
| `/status NAME`, `/uptime NAME`, `/netdiag NAME`, `/publicip NAME` | Asks the device directly |
| `/connect NAME` | Opens a connection and shows its path and round-trip time |
| `/restart NAME`, `/shutdown NAME` | Restarts or shuts down the device after you confirm |
| `/wake NAME` | Turns the device on with Wake-on-LAN, see [Wake-on-LAN](#wake-on-lan) |
| `/rotatekey NAME` | Gives the device a new key after you confirm |
| `/update NAME X.Y.Z`, `/update group LABEL X.Y.Z` | Installs a signed release on a device or a group after you confirm |
| `/updatebot` | Updates the bot to the newest release now |
| `/pair` | How to pair a new device, or what the bot still needs for it |
| `/approve DEVICE-ID` | Approves a paired device after you compare its fingerprint |
| `/rename NAME NEW NAME`, `/group NAME LABEL` | Your own name for a device, and its group |
| `/delete NAME` | Deletes the device from the bot (`/revoke` is the older name), see [Delete a device](#delete-a-device) |
| `/desktop NAME [view\|control\|stop]` | The screen in DeviceMesh Viewer, see [Remote desktop](#remote-desktop) |
| `/viewer`, `/viewer add CODE`, `/viewer revoke FINGERPRINT` | Your DeviceMesh Viewer programs |
| `/screenshot NAME [N\|all]` | One picture of the screen, in the chat |
| `/files NAME [FOLDER] [PAGE]` | Files on the device, see [Send a file](#send-a-file) |
| `/action NAME` | The device's ready actions, see [Ready actions](#ready-actions) |
| `/action NAME ACTION key=value` | Run a ready action with values for its parameters (agent 1.11.0) |
| `/action NAME ACTION --output RUN_ID` | The whole output of that run as a file |
| `/action NAME --history` | The last runs of the device's ready actions |
| `/watch NAME on`, `/alert NAME` | Offline and health alerts |
| `/schedule`, `/timezone +04:00` | Commands at a set time |
| `/lang` | Changes the language of the chat and the Mini App |
| `/leave` | For another account on your bot: deletes its own setup and keys after it confirms |

## Other people on your bot

In live mode, anyone who opens your bot can set up their own DeviceMesh on it. The bot answers them with a **Set up** button. In the Mini App, one tap on **Set up** gives them their own setup:

- their own controller key and device list, in `tenants/<Telegram user ID>/` in the bot's data folder;
- their devices trust only their key, so they never take a command from your setup or another person's.

They pair devices by QR code, the same way you do, through your relay. `/leave` deletes their setup and its keys. Your host keeps the keys, so the people who use your bot must trust you. There is no limit on how many accounts; each other setup takes at most 20 devices and 5 viewers, one account makes at most 3 setups a day and all accounts 30 an hour. `guests = false` in `config.toml` turns setups for others off. Backups carry their setups too.

## Limits

- The bot host must be on for you to send commands.
- A device behind carrier-grade NAT or on a network that blocks UDP needs your relay, a VPN you already use, or IPv6 with an open port.
- Telegram sees that messages pass. It cannot forge commands.

## Install a device

1. Download the package for your system from [devicemesh-releases](https://github.com/tabrizgulmammadov/devicemesh-releases/releases/latest): `.exe` (Windows), `.deb` or `.rpm` (Linux), `.pkg` (macOS, one per CPU).
2. Check it with minisign 2 and the release key under [Release](#release).
   - **macOS:** the `.pkg` is not notarized by Apple, so the first open shows "Not Opened". Press **Done**, then in **System Settings > Privacy & Security** press **Open Anyway**, enter your password and press **Open Anyway** again.
3. Install it and start pairing:
   - **Windows:** run the setup. On its last page keep **Pair this device now** ticked and click **Finish**.
   - **Linux:** `sudo apt install ./devicemesh-agent_*.deb` or `sudo dnf install ./devicemesh-agent-*.rpm`, then `sudo devicemesh-pair`.
   - **macOS:** open the `.pkg`, then run `sudo devicemesh-pair` in Terminal.
4. The device shows a QR code. Scan it with your phone camera: Telegram opens the DeviceMesh Mini App of the bot ([@devicemesh_dev_bot](https://t.me/devicemesh_dev_bot) unless you pass `--bot`) and shows a 6-digit code. No setup there yet? The page asks you to tap **Set up** first, then shows the code.
5. Type the code on the device. The page shows "Paired" within 2 seconds, and the device starts.

One network shows at most 5 unscanned QR codes at a time. A sixth device there says the bot is busy and tries again for up to 5 minutes; scan the other QR codes meanwhile.

Agents before 1.1.11, and bots whose Main Mini App is not their own page, open the bot chat instead: the code and "Paired" show there. If Telegram opens no page, the device also prints that chat link.

A device that is paired already shows no QR code: the pair command says so and names the `--reset` command (Windows `-Reset`).

In the Mini App, **Pair a device** shows these steps and the exact command for your bot.

- **Your own bot:** without `--bot` the device pairs with the public bot. Pass your bot's `api_url`: `sudo devicemesh-pair --bot https://NAME.TAILNET.ts.net`. On Windows, after the setup, run as administrator: `powershell -ExecutionPolicy Bypass -File "C:\Program Files\DeviceMesh\devicemesh-pair.ps1" -Bot https://NAME.TAILNET.ts.net`.
- **Needs:** agent 1.4.0 or newer, and a bot with `relay_url` and `api_url` (see [Run your own bot](#run-your-own-bot)). `/pair` in the chat says what your bot lacks. Pairing by code and mail ended in 1.5.0.

From source, the install scripts are in `scripts/install/<os>/`.

### Delete a device

**Delete** on the device in the Mini App or in `/menu`, or `/delete DEVICE-ID` in the chat (`/revoke` is the older name), asks first. The bot then tells the computer to forget this pairing, and waits up to 30 seconds for its answer. In every outcome it then removes the device from the bot: its record, keys and queued work go, it gets no commands, and its events are refused as from an unknown key. **Reject** on a device that waits for approval removes it at once, without asking the computer.

A computer that answered deleted its own pairing too: its identity, its config with the owner, controller key and relay, its state, outbox and command journal. Its agent stops serving and waits, without failing, until the computer pairs again. To use it again, here or with another Telegram account, run the plain pair command on it, which the bot's answer shows: `sudo devicemesh-pair` (add `--bot URL` for your own bot), or on Windows as administrator `powershell -ExecutionPolicy Bypass -File "C:\Program Files\DeviceMesh\devicemesh-pair.ps1"`. Pairing asks again how remote desktop should work.

A computer that was offline, or runs an older agent, still holds its pairing, and the bot's answer says so. Pair it again with a new identity: `sudo devicemesh-pair --reset`, or on Windows `devicemesh-pair.ps1 -Reset`. Either way the pairing needs a new QR code, as the first time.

Devices that an older bot revoked are deleted when the bot updates.

### Remote desktop

Setup asks how remote desktop works: on with no question at the screen (the default), on with the person at the screen allowing each session, or off. To change it later, as an administrator:

| OS | Command (`off` turns it off; `--consent ask` asks the person at the screen) |
|----|------------------------------|
| Windows | `powershell -ExecutionPolicy Bypass -File "C:\Program Files\DeviceMesh\devicemesh-remote-desktop.ps1" on -Consent allow` |
| Linux | `sudo devicemesh-remote-desktop on --consent allow` |
| macOS | `sudo devicemesh-remote-desktop on --consent allow` |

- **macOS:** once, in System Settings > Privacy & Security, turn on `devicemesh-desktop` under Screen Recording and under Accessibility. If it is missing, add `/Library/Application Support/DeviceMesh/bin/devicemesh-desktop` with **+**. The helper is signed with a key made on the Mac, so updates keep these permissions.
- **Picture quality:** the picker under the screen in the Mini App: **Fast** (1280 pixels across, video at most 4 Mbit/s), **Balanced** (1600 pixels, 8 Mbit/s, the default) or **Sharp** (the device's own pixels up to 2560, 16 Mbit/s). The phone keeps the choice. The bit rate needs agent 1.6.0 or newer; an older agent gets only the width.
- **Linux H.264:** `devicemesh-pair` offers to download Cisco's OpenH264 binary and checks its pinned SHA-256. Change it later with `sudo devicemesh-openh264 on` or `off`. Without it, the screen uses JPEG pictures.
- **Wayland:** the Wayland helper shares the screen through the desktop portal: view and control on GNOME and KDE Plasma, view only on wlroots desktops. It was tested in CI only, not by hand.
- **Screenshot:** `/screenshot NAME`, **Screenshot** on the device's page in the chat, or **Screenshot** in the device's Checks tab in the Mini App sends one picture of the screen to the chat as a photo, without opening the live screen. It is taken like a view session: remote desktop must be on, someone must be signed in at the screen, and with `--consent ask` the person at the screen gets Allow or Deny first. It shows the primary monitor of the console session. When the device has more than one screen (agent 1.10.0 or newer), the bot asks which one first, with buttons such as **Screen 1 (2560x1440, primary)**, **Screen 2 (1920x1080)** and **All screens**; `/screenshot NAME 2` or `/screenshot NAME all` picks directly, and the Mini App has a small screen selector next to **Screenshot**. **All screens** takes each monitor in turn on one stream, so the person at the device is asked once, and sends one picture of them as they are arranged (at most 8192 pixels on each side). An agent 1.9.0 takes only the primary screen, and the bot says that the device needs `/update` to pick one. The photo is at most 1920 pixels across and 5 MB; the device has 75 seconds to take it. It needs agent 1.9.0 or newer: for an older one the bot says to update the device first.
- **Paste text and Copy from device:** in control mode, the keys row of the Mini App screen has **Paste text** and **Copy from device**. Nothing happens until you press one. **Paste text** opens a field for up to 4000 characters; **Send** types them on the device where its cursor is, as characters, so letters like ə, ş, ğ, ı and Cyrillic come out right on any keyboard layout. Line ends become Enter and tabs Tab. **Copy from device** reads the text on the device's clipboard once, at most 4000 characters, and shows it with a **Copy** button for your phone. It never changes the device's clipboard. Both use the open session and its consent, like clicks and keys. They need agent 1.9.0 or newer; for an older agent the buttons do not show. On Windows the helper types with `SendInput` Unicode events and reads the clipboard with the Windows clipboard API; on macOS it types with Unicode keyboard events and reads with `pbpaste`; on X11 it types each character through a key of the layout, or a free key code that gets the character for a moment, and reads the CLIPBOARD selection. On Wayland it types through the portal's keysyms (not with `DEVICEMESH_WAYLAND_INPUT=eis`), and **Copy from device** says it is not supported there.

### Ready actions

Tasks such as restarting a service or clearing a cache need no remote screen: the device's owner names them as ready actions in the agent's own `config.toml`. Only programs listed there can run. The bot sends only an action's name, never a program, a path or an argument, and the agent refuses a name that its file does not have. Nobody can add or change an action from Telegram: that takes someone who may edit the file on the device.

Add one table per action at the end of `config.toml` (Linux `/var/lib/devicemesh/config.toml`, macOS `/Library/Application Support/DeviceMesh/agent/config.toml`, Windows `C:\ProgramData\DeviceMesh\agent\config.toml`), as root or an administrator:

```toml
# Linux: systemctl asks systemd over D-Bus, and the polkit rule below allows only this restart
[actions.restart-web]
program = "/usr/bin/systemctl"
args = ["--no-ask-password", "restart", "nginx.service"]
timeout_secs = 120

# macOS: the account _devicemesh must be allowed to write in the folder
[actions.clear-cache]
program = "/usr/bin/find"
args = ["/Users/Shared/app-cache", "-mindepth", "1", "-delete"]

# Windows: single quotes keep the backslashes
[actions.restart-spooler]
program = 'C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe'
args = ["-NoProfile", "-NonInteractive", "-Command", "Restart-Service -Name Spooler"]
timeout_secs = 300
```

**Linux and root rights:** the agent's service runs with `NoNewPrivileges=yes`, so `sudo`, `pkexec` and other set-user-ID programs cannot get root rights from it, and a sudoers line does not help. `sudo` then ends with `The "no new privileges" flag is set` (before sudo 1.9.9: `effective uid is not 0`), and the bot's answer says why. To restart or start a service, run `/usr/bin/systemctl` directly and allow that one unit and verb for `_devicemesh` with a polkit rule. Save it as root in `/etc/polkit-1/rules.d/50-devicemesh.rules`, next to the agent's own `50-devicemesh-agent.rules`, which updates replace. polkit reads the file at once:

```js
// The DeviceMesh agent's account may restart nginx.service, nothing else.
polkit.addRule(function (action, subject) {
    if (subject.user == "_devicemesh" &&
        action.id == "org.freedesktop.systemd1.manage-units" &&
        action.lookup("unit") == "nginx.service" &&
        action.lookup("verb") == "restart") {
        return polkit.Result.YES;
    }
    return polkit.Result.NOT_HANDLED;
});
```

`verb` is `start`, `stop`, `restart`, `reload` or `try-restart`, and the unit name needs its `.service` ending, as in `args`. Allow one verb for one unit per condition, not all units. This needs polkit 0.106 or newer, which reads JavaScript `.rules` files (the agent packages need 121 or newer). The old polkit 0.105 `.pkla` files cannot check the unit's name, so they would allow every unit: do not use them for this.

- **Names:** 1 to 32 characters, `a`-`z`, `0`-`9` and `-`; at most 20 actions. An entry that is not valid is left out, and the list in the chat says why.
- **Program:** a full path. It starts directly with the fixed `args`, without a shell, and with nothing from the bot. The working folder and the environment are the agent's.
- **Time:** `timeout_secs`, 60 when left out, at most 600. The agent stops the program after it, together with the programs it started: on Linux and macOS it sends SIGTERM to the program's own process group, then SIGKILL 2 seconds later; on Windows it ends the program's job object. What an action leaves running after it ended in time keeps running. When the agent stops (an update or a restart of the service), an action that still runs on Linux or macOS stops with it, the same way.
- **Account:** the program runs as the agent's account: `_devicemesh` on Linux and macOS, and on Windows LocalSystem when remote desktop is on, else `NT SERVICE\DeviceMeshAgent`. Give that account only the rights the action needs.
- **In the chat:** `/action NAME` lists the device's actions, with a button for each and a last button for the history. A button sends `/action NAME ACTION`, and the bot asks once, as for `/restart`; the confirm button runs it. The result gives the exit code and the last 3500 characters of stdout and stderr. One run of each action at a time.
- **Values in the chat (agent 1.11.0):** send `/action NAME ACTION key=value key2="a value with spaces"`; inside the quotes write `\"` for a quote and `\\` for a backslash. An action that needs a value without a default answers with its parameters and the line to send; with one parameter of up to 8 choices it has a button per choice. The question before the run shows the values that will be used, defaults included, and its confirm line holds them: another value is a new request. An action with `confirm = false` runs at once, and an action whose values all have defaults runs from a plain tap. The bot checks choices and whole numbers against the device's list before it asks; the device checks every value again, text patterns included. For values the bot first reads the device's list of actions if it has none from the last 10 minutes, so a change to `config.toml` (such as `confirm`) shows after the next list.
- **Full output:** when the output was longer than the result shows, the result says so and has a button `/action NAME ACTION --output RUN_ID`. The bot then sends the whole output as a file `ACTION-YYYYMMDD-HHMMSS.txt` (the run's start, in the `/timezone`). The device keeps up to 1 MiB of it (the first 64 KiB and the end) for the last run of each action, for 30 minutes, in memory only; after that, or after a restart of the agent, run the action again.
- **History:** `/action NAME --history` lists the last 20 runs on the device that the bot saw: the action, when it was sent, how long it took, the outcome, and the choices and numbers given (a text value shows only as `key=(text)`). No output is kept there. It goes with the device when you delete it.
- **In the Mini App:** the device's Power tab has **Show ready actions**; after the list came, each action is a button that asks first, as Restart does, unless the action has `confirm = false`. With the live page an action with parameters opens a short form (a list for a choice, a number field with its range, a text field with its hint), with the defaults filled in, and **Recent runs** lists the last runs. Opened from the keyboard button (no live page), an action that needs a value is shown greyed out: run it with `/action` in the chat. The page shows no output; that stays in the chat. The **i** next to it explains ready actions in short and links here; a device with no actions shows that help in place of an empty list.
- The agent reads the table at each list and run, so a change needs no restart. It needs agent 1.9.0 or newer: for an older one the bot says to update the device first.

**Values for an action (agent 1.11.0):** an entry may declare up to 5 parameters under `params`. The bot then asks for a value for each one, and the agent puts the values into `args` where `{key}` stands. The agent alone checks each value against the rules in its own file, and refuses a run with a value that does not pass. The program still starts directly, without a shell; a value is always one whole argument or a part of one, never a new argument. `description` is a short line that the chat and the Mini App show, and `confirm = false` runs the action at once, without the "are you sure" step:

```toml
# Linux: one of two services (the polkit rule above must allow each unit)
[actions.restart-service]
program = "/usr/bin/systemctl"
args = ["--no-ask-password", "restart", "{unit}"]
description = "Restart one of the web services"
[actions.restart-service.params.unit]
kind = "choice"
values = ["nginx.service", "php-fpm.service"]
label = "Service"

# Linux and macOS: the last lines of a log; a tap runs it with 100 lines
[actions.tail-log]
program = "/usr/bin/tail"
args = ["-n", "{lines}", "/var/log/app.log"]
confirm = false
[actions.tail-log.params.lines]
kind = "int"
min = 1
max = 2000
default = 100

# Linux and macOS: ping a host name that the owner types
[actions.ping]
program = "/bin/ping"
args = ["-c", "4", "{host}"]
confirm = false
[actions.ping.params.host]
kind = "text"
pattern = "[a-z0-9.-]{1,200}"
max_len = 200
hint = "example.com"

# Linux and macOS: free disk space, no values
[actions.disk-space]
program = "/bin/df"
args = ["-h"]
confirm = false
description = "Free space on each disk"

# Windows: free disk space, no values
[actions.disk-space-win]
program = 'C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe'
args = ["-NoProfile", "-NonInteractive", "-Command", "Get-PSDrive -PSProvider FileSystem"]
confirm = false

# Windows: ping a host name
[actions.ping-win]
program = 'C:\Windows\System32\PING.EXE'
args = ["-n", "4", "{host}"]
[actions.ping-win.params.host]
kind = "text"
pattern = "[a-z0-9.-]{1,200}"
max_len = 200
```

- **Kinds:** `choice` takes one of `values` (1 to 20 strings of at most 100 bytes). `int` takes a whole number from `min` to `max`, written as digits with an optional `-` (`007` becomes `7`; `+5` and ` 5` are refused). `text` takes text that matches `pattern` as a whole, at most `max_len` bytes (1 to 200, 100 when left out). A text value is always refused when it is empty, holds a control character (a new line too) or starts with `-`, whatever the pattern says, so that it cannot turn into an option of the program. The pattern uses the syntax of the Rust `regex` crate; prefer `+` with `max_len` over `{1,N}` on Unicode classes such as `\w`, which make a pattern too large. The bot never sees the pattern.
- **Each parameter** may have a `label` (1 to 40 bytes; the key when left out) and a `default`; a `text` parameter may have a `hint` (1 to 80 characters), which the Mini App shows in the empty field. A parameter with a `default` is optional. An action whose parameters all have defaults runs from a plain tap, with the defaults.
- **Keys and placeholders:** a key is 1 to 32 characters, `a`-`z`, `0`-`9` and `-`. `{key}` may stand anywhere inside an argument, with text around it, and an argument may hold several. Write `{{` and `}}` for a brace. Every placeholder must name a parameter, and every parameter must be used; `program` never takes a value. These rules apply only to an entry with a `params` table: an entry without one keeps its arguments exactly as written, braces too (for example `awk '{print $1}'`).
- **No values into a shell or a script interpreter:** an entry with `params` is not valid when its program is `sh`, `bash`, `zsh`, `dash`, `ksh`, `fish`, `csh`, `tcsh`, `busybox`, `cmd`, `powershell`, `pwsh`, `python`, `python3`, `perl`, `ruby`, `node`, `php`, `osascript`, `wscript`, `cscript`, `env` or `xargs` (also with `.exe`, a version such as `python3.12`, or through a link). Those programs read an argument as code, so a value could run anything. If you accept that risk, write a script file with fixed content, make the script itself the `program`, and pass the values as its arguments; the agent cannot check what the script does with them.
- **No secrets:** values are journaled with the command like every command: they stay in the device's journal up to 7 days, and in the bot's journal until its next compaction after the result (and in backups made before that). Do not make an action that takes a password or other secret as a value.
- **Limits:** at most 5 parameters per action, 20 choices per parameter and 20 actions per device. The list that the agent sends stays under 20 KiB; an action that does not fit is left out and named as `listing too large`.
- **Names:** from 1.11.0 a name may not start with `-`, because words that start with `--` are options in the chat.
- **Older agents:** an agent before 1.11.0 does not know `description`, `params` and `confirm` and leaves such an entry out as not valid. Update the device first (`/update`).

**Check the actions on the device:** `devicemesh-agent action list` shows the valid actions with their parameters and the reason for each entry that is left out; `devicemesh-agent action check` exits with 0 when every entry is valid, else with 1 and the reasons. Both read the service's own `config.toml` (Linux `/var/lib/devicemesh`, macOS `/Library/Application Support/DeviceMesh/agent`, Windows `C:\ProgramData\DeviceMesh\agent`; `--config DIR` reads another folder), so run them as root or as `_devicemesh` (Windows: as an administrator). On Linux and macOS, `sudo -u _devicemesh devicemesh-agent action test NAME key=value …` checks the values as a run from the bot does and then really runs the program, as `_devicemesh` but without the service's sandbox (`NoNewPrivileges` and the rest), so results can differ a little. `test` refuses to run as root, and it is not available on Windows: run the action from the chat or the Mini App there.

### Wake-on-LAN

A device that is off cannot take a command, so another device of yours in the same local network wakes it: it sends the standard Wake-on-LAN magic packet to the sleeping computer's network card.

- **What the bot knows:** each agent from 1.9.0 reports the MAC address and the IPv4 subnet (address/prefix) of its wired and wireless network cards when it answers. The bot keeps the newest ones, also while the device is off. A device must answer once with 1.9.0 or newer before it can be woken.
- **Who sends it:** the bot picks an approved device that shares an IPv4 network with the sleeping one and runs agent 1.9.0 or newer, the one heard from most recently first. A wired card of the sleeping device comes before Wi-Fi. If that device does not answer or cannot send, the next one tries (up to 3). With no such device, the bot says so; with only older agents there, it says to update one first.
- **What the helper sends:** only the magic packet (6 bytes of 0xFF, then the MAC 16 times) by UDP to the subnet's broadcast address and to 255.255.255.255, ports 9 and 7, three times. The agent checks that the address is the broadcast address of one of its own subnets and sends at most 10 signals a minute.
- **After it:** the bot says that the signal was sent and asks the device for 5 minutes; it tells you when the device is online, or that it did not come up.
- **In the chat and the Mini App:** `/wake NAME`; **Wake** on the page of a device that the bot has not heard from for 2 minutes; **Wake** in the Power tab of such a device in the Mini App.

Wake-on-LAN must also be on at the sleeping computer itself. Most computers wake only from a wired network cable, and many only from sleep, not from a full shutdown.

1. **BIOS or UEFI:** open the setup at start (often Del, F2 or F10) and turn on "Wake on LAN", "Power on by PCI-E" or "Resume by LAN". Turn off "ErP" or "Deep Sleep" if the board has it: they cut the card's power when the computer is off.
2. **Windows:** in Device Manager, open the network card, then: on Power Management, turn on "Allow this device to wake the computer" and "Only allow a magic packet to wake the computer"; on Advanced, set "Wake on Magic Packet" to Enabled. Fast Startup can block waking from shutdown: Control Panel, Power Options, "Choose what the power buttons do", turn off "Turn on fast startup".
3. **macOS:** System Settings, Energy (or Battery, Options on a laptop), turn on "Wake for network access". A Mac wakes from sleep this way, not from shutdown.
4. **Linux:** `sudo ethtool -s eth0 wol g` (use your card's name from `ip link`); `ethtool eth0` shows `Wake-on: g` when it is on. To keep it after a restart with NetworkManager: `nmcli connection modify "CONNECTION" 802-3-ethernet.wake-on-lan magic`.

### Send a file

In the Mini App (live mode), open a device and press **Send file**. You can pick several files at once: they go one after the other, the page shows which file it is on ("2 / 5") with an upload bar, and at the end one message says how many were saved and why any were not. The page uploads the file to your bot, the bot sends it to the device over the same QUIC connection as commands, and the desktop helper of the user signed in at the screen saves it in their Downloads folder (on Linux, `XDG_DOWNLOAD_DIR`). A name that is taken gets ` (1)`, ` (2)` and so on; no file is ever replaced.

- **From the chat:** send a file to the bot as a document (up to 20 MB, a Telegram limit for bots). The bot asks which device gets it, with a button for each device that takes files now.
- **Get a file:** press **Get a file** on a device (agent 1.1.17 or newer). The bot lists the newest 40 files in that user's Downloads folder in the chat, one button each, and in the device's card in the Mini App. Nobody at the device has to allow it: the device may be far away. The bot checks the size and SHA-256 that the agent reports. Each file in the Mini App has:
  - **Download:** saves the file on the phone (Telegram 8.0 or newer), up to 500 MB. The bot makes a one-time address that works for 5 minutes and streams the file from the device; the last piece goes only when the size and SHA-256 match, so a broken copy never looks complete.
  - **To chat:** sends the file to the chat, up to 50 MB (a Telegram limit for bots). The chat buttons send the same. Under a file of up to 20 MB, a button for each of your other devices that takes files sends it on there, with no forward; the file stays for 30 minutes, so it can go to more than one device.
  - **To device:** copies the file straight to another device of the same account, up to 500 MB, over iroh (QUIC). The bot only gives the receiver a one-time permission for that file and that sender and tells the sender where to send it; the bytes do not pass through the bot. No device asks first; the receiver saves it in Downloads with a short note. Both devices need agent 1.1.18 or newer. A direct path needs an address that the sender can reach (the same network, a VPN such as Tailscale, or a public address); otherwise the copy goes through your relay on the bot host (`relay_url`), when the devices use one.
- **Other folders and pages:** `/files NAME [FOLDER] [PAGE]` lists one page of 40 files, the newest first, from one of four folders of the signed-in user: `Downloads` (the default), `Desktop`, `Documents` or `Pictures`, for example `/files Office-PC Documents 2`. Above the list in the chat are buttons for the four folders, and below it **Back** and **Next** when the folder has more than 40 files (at most 100 pages). In the Mini App the Files tab has the same folder buttons, and **Back** and **Next** under the list. A file from any of the four folders goes to the phone, the chat or another device as above. The bot names only one of these four folders, never a path: the device's desktop helper finds the real folder itself (the Windows known folder, also when it was moved to OneDrive; `~/Desktop`, `~/Documents` and `~/Pictures` on macOS; `XDG_DESKTOP_DIR`, `XDG_DOCUMENTS_DIR` and `XDG_PICTURES_DIR` on Linux, else `~/Desktop` and so on). It lists only plain files in that folder, no subfolders and no links. Other folders and pages need agent 1.9.0 or newer: an older agent lists only the newest 40 files in Downloads, and the bot says that the device needs `/update` for the rest. `extra_folders = false` in the agent's `config.toml` (the file that holds `remote_desktop_consent`) keeps the bot to Downloads on that device; restart the agent after you change it. On macOS the Mac may ask once to let `devicemesh-desktop` use each folder.
- **From the device itself:** right-click one or more files and pick **Send with DeviceMesh**. A small window lists your other devices that take files now; pick one and press **Send**. Each file goes straight to that device, as with **To device** above, with a progress bar, and the chat gets a line for each file. Nobody is asked on either device. Up to 20 files of 500 MB each; folders are skipped. The menu item is in:
  - **macOS:** Finder, under **Quick Actions** (or **Services**). The Mac may ask once to let `devicemesh-desktop` read the files.
  - **Windows:** Explorer (Windows 11: **Show more options**).
  - **Linux:** Dolphin, Nemo, and GNOME Files under **Scripts** (the script appears after the helper first runs at sign-in). Elsewhere run `devicemesh-send FILE...`.
  - It needs remote desktop on, and a relay on the bot host (`relay_url`), which the device uses to reach the bot. The receiver needs agent 1.1.18 or newer.
- **Needs:** remote desktop on and someone signed in at the screen; agent 1.1.15 or newer on macOS and Linux, 1.1.17 or newer on Windows.
- **Send to another folder:** a file that you send can go to `Desktop`, `Documents` or `Pictures` instead of Downloads, on an agent 1.10.0 or newer. In the chat, after you send a file and pick the device, the bot asks which folder, with **Downloads** first; a file that the bot sent to the chat asks the same when you send it on. In the Mini App, **Send file** has the four folders beside it (Downloads until you pick another), and **To device** asks for the folder of a receiver from 1.10.0. An older agent gets the file in Downloads, and the bot says that the device needs `/update` for the other folders. The same protections hold: the bot names one of the four folders and never a path, a taken name gets ` (1)`, no file is replaced, and `extra_folders = false` keeps a device to Downloads for files that come too.
- **Windows:** the agent starts a short-lived `devicemesh-desktop.exe --file-pipe` as the signed-in user, through a pipe only that user and LocalSystem can open, so the file is written with the user's own rights into their Downloads folder.
- **Size:** up to 500 MB; files over 50 MB from a device need agent 1.1.18 or newer. The bot keeps an uploaded file in `uploads/` in its data folder only until the device has it.
- **At once:** each account sends one file at a time, and the bot takes two files at once from the Mini App and two from the chat. One of each two is kept for you, the bot's owner; the people with their own setup on your bot share the other, so a slow upload of theirs never keeps you waiting.
- **Consent:** for a file that you send, with `--consent ask` the person at the screen gets Allow or Deny first, for each file; with `allow` the file arrives without a question and a short note says that it is in Downloads.
- **macOS:** the Mac may ask once to let `devicemesh-desktop` use the Downloads folder.
- **Checks:** the device checks the size and the SHA-256 that the signed command names, and the file name is one path component with no characters that an OS refuses.

## Run your own bot

1. Create a bot with BotFather and keep the token.
2. On the bot host, run the install script from `scripts/install/<os>/` as root or administrator. It asks for the token without echo, starts the service and prints a one-time link.

   | OS | Command |
   |----|---------|
   | Linux, macOS | `sudo sh install-bot.sh devicemesh-bot --bot <bot username>` |
   | Windows | `powershell -ExecutionPolicy Bypass -File install-bot.ps1 -Binary devicemesh-bot.exe -Bot <bot username>` |

3. Open the link in Telegram within 10 minutes. The bot binds your Telegram user ID and answers only you.
4. Backups: on Linux, a timer backs the bot up each day once the passphrase file exists:

   ```bash
   sudo sh -c 'umask 077; cat > /etc/devicemesh-bot/backup-passphrase'   # 12 characters or more, then Ctrl+D
   ```

   Keep a copy of the passphrase and of the newest backup off the host. Restore on a new host with `devicemesh-bot restore --from FILE`. Never run two bots with the same token.
5. Optional lines in the bot's `config.toml`:
   - `relay_url = "https://relay.example.org/"` and `relay_access_listen = "127.0.0.1:8789"`: devices reach the bot through an `iroh-relay` on the bot host (open TCP 80, TCP 443 and UDP 7842). Needed: without a relay no device can pair or report.
   - `api_listen = "127.0.0.1:8787"` and `api_url = "https://NAME.TAILNET.ts.net"`: the live Mini App, QR pairing and the device's screen, published with `tailscale funnel --bg 8787`.
     So that a device's QR opens the page itself: in BotFather, **Bot Settings > Configure Mini App**, set the Main Mini App to the bot's own page. Its address is under **Diagnostics > Main Mini App URL** in the page that the chat's DeviceMesh button opens. Then restart the bot. Without it, the QR opens the chat.
   - `auto_update = false`: the bot stops updating itself from the latest signed release, which it checks every 15 minutes.
   - `guests = false`: only you use the bot; other Telegram accounts can't set up their own DeviceMesh on it. On by default, with no limit on how many since 1.7.0. An older `max_users = 0` still means only you; any other `max_users` is ignored.

Other bot commands: `rebind-owner`, `rotate-controller-key`, `backup`, `restore`. Stop the service before you run one with `--config <data folder>`.

No mail since 1.5.0: devices report through the relay (agent 1.3.0 or newer) and pair by QR code (agent 1.4.0 or newer). With a relay, the bot and each device empty an old mailbox app password at start; you can then delete that app password in your Google account.

## Build and test

Rust is pinned in `rust-toolchain.toml`. Each pull request must pass:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
```

The Mini App has its own tests, run by CI too. They need Node.js (an LTS version) and load the page files of `apps/telegram-bot/miniapp` in jsdom, with a fake Telegram and a fake bot:

```bash
cd apps/telegram-bot/tests/miniapp
npm ci --ignore-scripts
node run-tests.js ../../miniapp
```

One test alone: `node NAME.js ../../miniapp`. A new Mini App button gets a test in that folder.

Rules: one topic per commit; no secret in code, logs or tests; no `unwrap()` on data from the network, Telegram or disk; a new dependency needs a permissive license (MIT, Apache-2.0, BSD, ISC, Zlib); `unsafe` only in the FFI crates.

## Release

A merge to `main` that raises the workspace version is released by `.github/workflows/release.yml`. It waits for CI on the same commit, builds every package, signs each file in the `release` environment with the secret `MINISIGN_KEY`, makes the tag and the release here, and copies the files to [devicemesh-releases](https://github.com/tabrizgulmammadov/devicemesh-releases) with the secret `RELEASES_TOKEN`. If that copy fails, set the secret and run the job again, or publish by hand with `scripts/release/publish-release.sh` (minisign 2 needed).

The bot and the agents install only a newer version, and only files that verify with this key:

```text
untrusted comment: minisign2 public key CBA80A1DE11D3C70
U0xwPB3hHQqoy8GMmE4JrJhIk948wkXBk7a6Gr1Och3KtvD+xI9Sd4oX
```

The same key is in `docs/minisign.pub`, and every build carries it.

## Security

Report security problems to `devicemesh.app@gmail.com`, not in public issues. Give the component, the version and the steps to reproduce. You get an answer within 7 days. Only the latest release gets fixes.

## Design notes

Code comments name design decisions as `ADR NNNN` and older documents as `docs/....md`. These files were removed after 1.0.0. They are still in the `docs` folder of the `v1.0.0` tag.

## History

The main problems met on the way to 1.0.0, in the order they came:

- **Lost work:** commands cut by a bot stop, and replies sent while Telegram was down, were lost. The bot now reports cut commands after a restart and keeps unsent replies in an outbox.
- **Device events:** no event came after a crash or a long network outage, and mail on servers that are not Gmail was read late or mislabelled.
- **Security audit:** secret backup copies, the pairing code in answers, loose file modes, unpinned CI actions, unsealed event mail and tools run from `PATH` were found and fixed.
- **Installers:** the Windows upgrade, 32-bit PowerShell, line endings in signed files and a half-pasted token or password broke installs.
- **Remote desktop on Windows and Linux:** the helper lost the screen at the sign-in and lock screens, kept privileges it did not need, and failed on machines without a GPU or with some Wayland frame formats.
- **Updates:** a failed download gave no reason, an update to the running version counted as a failure, and the Mac helper did not start again after an update.
- **Mac permissions:** macOS asked for Screen Recording and Accessibility again after each update, View asked for Accessibility, and the picture was grey with no reason when Screen Recording was off.
- **Screen speed:** the first picture stream was slow; H.264 video replaced it, and Mac video on Retina screens was sent at double size.
- **Screen sessions:** the stream stopped after 15 minutes or after a short capture error, Control fell back to pictures, and sessions stayed open after the page closed.
- **Phone view:** on a phone turned sideways, the screen view did not turn and the picture was cut.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.

The screen JPEG encoder (the `jpeg-encoder` crate) is based in part on the work of the Independent JPEG Group.
