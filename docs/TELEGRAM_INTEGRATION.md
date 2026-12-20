# Telegram integration

Status: Phase 1. Decision: ADR 0009. Implemented (Windows tests only): `init`, `rebind-owner`, `run` with long polling, owner binding by `/start` link, owner-only filter, `update_id` journal, `/help`, `/pair`, `/approve`, `/revoke`, a short `/devices` list (alias, Device ID prefix, OS, authorization state). Other device commands: planned.

## Setup by the owner

1. Create a bot with BotFather. Keep the token.
2. On the controller host, set `DEVICEMESH_BOT_TOKEN` and `DEVICEMESH_MAIL_PASSWORD` in your terminal. Then run `devicemesh-bot init --bot <bot username> --mail <mailbox address>`.
3. Run `devicemesh-bot run`.
4. Open the printed link `https://t.me/<bot>?start=<token>` within 10 minutes. The bot binds your numeric Telegram user ID.

`init` refuses a bot token that is not `<number>:<text>` and a mail password under 8 characters: a paste that failed in a hidden prompt leaves only a character or two. If `service.log` shows `deleteWebhook: Not Found` again and again, Telegram does not know the bot token; before any device is paired, stop the service, remove the data folder and run the install script again.

If Gmail rejects the mail app password (for example after an account password change): set `DEVICEMESH_MAIL_PASSWORD` to a new app password, run `devicemesh-bot set-mail-password`, and restart `run`.

If the owner loses the Telegram account: run `devicemesh-bot rebind-owner`, restart `run`, and open the new link from the new account.

To replace the controller key (ADR 0019): run `devicemesh-bot rotate-controller-key` and restart `run`. New pairing codes carry the new key, and each device moves to it at its next command. The bot deletes the old key after the last device moved. Run the command again to list the devices on the old key; `--finish` deletes the old key at once, and those devices must pair again.

To back up the bot or move it to another computer (ADR 0022): set `DEVICEMESH_BACKUP_PASSPHRASE` (12 characters or more) and run `devicemesh-bot backup --out FILE`. The file holds the controller key, the bot token and the mail app password, encrypted. Keep the file and the passphrase apart, off the host. To move: stop the bot on the old computer for good, run `devicemesh-bot restore --from FILE` on the new one with the same passphrase, then start it. Never run two bots with the same token. Make a new backup after each pairing or revoke.

## Run the bot as a service

Run the install script once on the controller host (ADR 0016, ADR 0007 accounts). On the first run it asks for the bot token and the mailbox app password without echo, runs `init`, starts the service and shows the one-time link.

| OS | Command (elevated or root) | Service | Data |
|----|---------------------------|---------|------|
| Windows | `powershell -ExecutionPolicy Bypass -File install-bot.ps1 -Binary devicemesh-bot.exe -Bot <bot username> -Mail <address>` | `DeviceMeshBot` as `NT SERVICE\DeviceMeshBot` | `%ProgramData%\DeviceMesh\bot` |
| Linux (systemd) | `sudo sh install-bot.sh devicemesh-bot --bot <bot username> --mail <address>` | `devicemesh-bot` as user `devicemesh-bot` | `/var/lib/devicemesh-bot` |
| macOS | `sudo sh install-bot.sh devicemesh-bot --bot <bot username> --mail <address>` | LaunchDaemon `devicemesh.bot` as `_devicemeshbot` | `/Library/Application Support/DeviceMesh/bot` |

- The scripts are in `scripts/install/<os>/`. The agent packages (ADR 0017) do not contain the bot.
- `rebind-owner`, `set-mail-password` and `rotate-controller-key` with the service: stop the service, run the command as an administrator or root with `--config <data folder>`, then run the script again without the binary argument. On Linux and macOS this gives the new files to the service user.
- Stop a console `run` before you start the service. Telegram allows one update consumer per token: two pollers take updates from each other.
- Not handled: move of a console bot folder into the service folder. A new `init` makes a new controller identity, and each device must pair again.
- `-Uninstall` (Windows) and `--uninstall` remove the service and the binary. The data folder stays.
- The scripts also install the bot's update helper (ADR 0024, "Bot self-update", 2026-12-15): Windows the demand-start service `DeviceMeshBotUpdate` as SYSTEM with its own copy `devicemesh-bot-update.exe` and the folder `%ProgramData%\DeviceMesh\bot-update`; Linux the oneshot unit `devicemesh-bot-update.service`, the folder `/var/lib/devicemesh-bot-update` and the polkit rule `50-devicemesh-bot.rules`; macOS the LaunchDaemon `devicemesh.bot.update`, the folder `/Library/Application Support/DeviceMesh/bot-update` and `/etc/sudoers.d/devicemesh-bot`. A bot installed before 2026-12-15 has none of them: run the script once more (without the binary argument is enough), or the bot cannot update itself and says so. See "Bot self-update" below.
- Linux only, since 2026-12-19: the unit `devicemesh-bot` has `MemoryHigh=256M`, `MemoryMax=384M` and `OOMScoreAdjust=-300`, sized for a 1 GB server that also runs the relay (the bot idles at about 18 MiB; [TESTING.md](TESTING.md), Resource use). Above 256 MiB the kernel slows the bot down; above 384 MiB it stops it, and systemd starts it again after 60 s. The script also installs two timers, below. Run it once more on a bot installed before.

### Backups on Linux

`install-bot.sh` installs `devicemesh-bot-backup.timer`: each day at about 03:30 it runs `devicemesh-bot backup` as the bot account into `/var/lib/devicemesh-bot-backup/bot-YYYYMMDDTHHMMSSZ.dmbk` and keeps the newest 14 (`Environment=KEEP=14` in `devicemesh-bot-backup.service`; change it with `systemctl edit devicemesh-bot-backup.service`). It runs only once the passphrase file exists; the script never writes it:

```bash
sudo sh -c 'umask 077; cat > /etc/devicemesh-bot/backup-passphrase'   # type the passphrase, Enter, then Ctrl+D
sudo systemctl start devicemesh-bot-backup.service                    # the first backup now
sudo ls -l /var/lib/devicemesh-bot-backup && journalctl -u devicemesh-bot-backup -n 5
```

The passphrase must have 12 characters or more. systemd hands the file to the backup as a credential (`LoadCredential=`); it is not in a unit file, the environment of the bot or the journal. Keep a second copy of the passphrase off this host (a password manager): a backup without it cannot be read.

These copies stay on the host, so they help after a damaged or deleted file, not after the loss of the host. The off-site copy is the owner's: after each pairing or revoke, and at least each month, copy the newest file off the host, for example `scp HOST:/var/lib/devicemesh-bot-backup/bot-….dmbk .` after `sudo cp` to your account, or with an encrypted backup tool you already use. The file is encrypted with the passphrase (ADR 0022), so it may sit in a cloud drive; the passphrase must not sit next to it. Restore as in "To back up the bot or move it" above, with `devicemesh-bot restore --from FILE`.

### Health checks on Linux

`install-bot.sh` installs `devicemesh-bot-health.timer`: every 5 minutes a root oneshot checks the host and writes to `journalctl -u devicemesh-bot-health` (problems at priority err, so `journalctl -p err -u devicemesh-bot-health` lists only them):

- `devicemesh-bot`: a unit that systemd stopped restarting (state `failed`) is started again. A bot stopped by hand stays stopped, with a warning.
- `iroh-relay`, when the unit exists (section 10.1 of [OWNER_STEPS.md](OWNER_STEPS.md)): started when it failed or is enabled but not running, and its `/healthz` is read on this host (`https://HOSTNAME/healthz` through 127.0.0.1 with the `hostname` of `/etc/iroh-relay.toml`, else `http://127.0.0.1/healthz`). Two failed reads in a row restart the relay.
- Backups, when the passphrase file exists: a warning when the newest copy is older than 2 days.
- Disk: an error at 90 % or more on the file system of `/var/lib`.

The unit fails when it found a problem, so `systemctl --failed` shows it until the next good check. It cannot see a bot that runs but no longer polls Telegram, and nothing on the host can report a host that is off. For that, an outside monitor (owner step, [OWNER_STEPS.md](OWNER_STEPS.md) 10.1 step 10): put `HEARTBEAT_URL=https://...` into `/etc/devicemesh-bot/health.env` (root, mode 0600; the URL of a heartbeat check at a monitoring service), and the check fetches it after each good run, so the service alerts when the pings stop. `RELAY_HEALTH_URL=` in the same file replaces the relay URL above.

## Commands

| Command | Does | Needs a connection to the agent |
|---------|------|---------------------------------|
| `/menu` | The button menu (ADR 0025). `/start` from the owner does the same only when no `miniapp_url` is set; with a page, `/start` and any other text answer with the Open DeviceMesh button only (ADR 0030). Status: implemented 2026-12-14 (Linux tests) | No |
| `/devices` | List all devices. Now: alias, Device ID prefix, OS, authorization state, and `screen` or `no screen` when the last `Hello` showed it (ARCHITECTURE.md, "Display information"). Status: planned | No (uses the registry) |
| `/device <name>` | Details of one device | No |
| `/status <name>` | Live status: alias, OS, agent version, uptime, addresses, display (`Display: …`) and `Remote desktop: on` or `off`. Status: implemented (step 7); display 2026-12-15 (Linux tests) | Yes |
| `/uptime <name>` | Uptime and boot time. Status: implemented (step 7) | Yes |
| `/publicip <name>` | Public IPv4 by STUN from the device, public IPv6 from its interfaces. Status: implemented (step 7) | Yes |
| `/ip <name>` | Addresses with labels (verified, last known, stale) | No, plus live check if online |
| `/netdiag <name>` | Network diagnostics: listen sockets and addresses. Status: implemented (step 7); VPN, mapped port and path type planned | Yes |
| `/restart <name>` | Restart, with a confirm step | Yes |
| `/shutdown <name>` | Shut down, with a confirm step | Yes |
| `/rotatekey <name>` | Give the device a new key, with a confirm step (ADR 0019) | Yes |
| `/update <name> <X.Y.Z>` | Install a signed release, with a confirm step (ADR 0024). Status: implemented 2026-12-14 (Linux tests); a real device: not checked | Yes |
| `/updatebot` | Update this bot to the newest release now (ADR 0024, "Bot self-update"). No confirm step: it restarts only the bot. Without a newer release the answer says which version runs and which is the newest. Status: implemented 2026-12-15 (Linux tests); a real service: not verified | No |
| `/pair` | Create a pairing code: 10 minutes, one use, closed by a bot restart. If a request with a correct MAC is refused (it came after the code expired, or the device is already known), the bot tells the owner once and closes the code. A request without a correct MAC is only logged. | No |
| `/approve <Device ID>` | Approve a pending device after the fingerprint comparison. Needs the full Device ID | No |
| `/revoke <name>` | Revoke a device. A name or a prefix answers with the full Device ID to send; the full Device ID revokes | No |
| `/connect <name>` | Open a connection and test it: sends a read-only `uptime`, then shows the path (direct with the address, or through the relay) and the round-trip time of the path iroh had selected. Status: implemented 2026-12-13 (Linux tests); a real network: not checked | Yes |
| `/viewer` | Remote desktop viewers (ADR 0026): list them with their fingerprints. `/viewer add CODE` shows the fingerprint of the code that DeviceMesh Viewer shows and asks Yes or Cancel; only Yes stores it. `/viewer revoke FINGERPRINT` removes one; a link already sent still works once within its 10 minutes. The answer also shows the bot key fingerprint that signs viewer links (T31): the viewer shows it the first time it opens a link, to compare. Status: implemented 2026-12-14 (Linux tests) | No |
| `/desktop <name> [view\|control] [fingerprint]` | Remote desktop (ADR 0026): sends a grant for a stored viewer, never a raw key. `view` (the default) runs at once; `control` asks Yes or Cancel first. With several viewers, name one by its fingerprint; without it the bot asks which. The answer has a `devicemesh-view://` link in a code block, because Telegram does not open this kind of link: copy it into DeviceMesh Viewer. It works once within 10 minutes. The link is signed with the controller key, and the answer names that bot key; the viewer names the device and the mode and asks before it connects (T31). `/desktop <name> stop` ends a session. Status: implemented 2026-12-14 (Linux tests); a real viewer: not checked | Yes |
| `/sessions <name>` | Phase 4: remote desktop sessions | Yes |

Without `<name>`, the bot shows a keyboard with all authorized devices.

## Only the Mini App in the chat (ADR 0030)

With `miniapp_url` set, the chat shows only the Mini App. `/start`, and any text that is not a command, answer "Everything is in the DeviceMesh app. Tap Open DeviceMesh under the message field." with the one keyboard button. The owner's chat has no command list (`deleteMyCommands`). The menu button opens the page in live mode, and is Telegram's default without it, because only the keyboard button can act then. Telegram cannot open a Mini App by itself when the chat opens; one tap is always needed. The typed commands, `/menu` and `/help` still work if the page is down. The pairing code and the command output stay in the chat (T24).

The page also has what only the chat had (step 2): a banner to update the bot when a new release is out, a Remote desktop part in the device sheet (View screen, Control, End session, with a viewer choice when there are several), and a Remote desktop viewers list with Remove and "Show the bot key in the chat". Add a viewer in the chat with `/viewer add CODE`, where you compare the fingerprints (T31). The session link and the bot key come in the chat. Publish the bot release before the new page: an older bot refuses these actions.

In live mode (ADR 0031), View screen and Control open the device's screen inside the page: no viewer app, no `/viewer add`, no link. The page shows it full screen, with touch (tap, drag, long press for the right button, two fingers to scroll), a key row and the phone keyboard. On a Mac, the page and the bot's approval answer say to turn on Screen Recording and Accessibility once.

## Button menu (ADR 0025)

Every action works by taps in the chat, with no Mini App, no endpoint and no tunnel. Send `/menu`, or tap Start.

```mermaid
flowchart LR
    H[List: one button per device<br>Pair a device, Refresh] -- device --> D[Device: details<br>buttons for its state]
    D -- Status, Uptime, Net diag,<br>Public IP, Connection test --> R[Answer as a new message]
    D -- Refresh --> D
    D -- Restart, Shut down, New key, Update,<br>Approve, Reject, Revoke --> Q[Question: Yes or Cancel]
    Q -- Yes within 2 minutes --> D
    Q -- Cancel --> D
    D -- All devices --> H
```

- The buttons change one message in place. Answers and pairing codes come as new messages.
- Yes acts only for the last question, the same device and step, within 2 minutes. A late Yes only says so.
- Approve shows the fingerprint to compare with the one the device printed.
- Remote desktop on an approved device asks for a view session with the one viewer. With no viewer or several, the answer says what to send.
- Only the owner's private chat counts. A press from anyone else is ignored.
- When a release newer than the bot is out, the list says so and has the button "Update the bot to X.Y.Z" (ADR 0024, "Bot self-update"). It works like `/updatebot` for the version on the button; a button for an older version does nothing.
- The list shows the first 30 devices; `/devices` lists all.
- Display (2026-12-15, Linux tests): a list button reads `NAME · seen 5 min ago · screen` (or `no screen`) when the device's last `Hello` showed it, and nothing when it is not known. The device page of an approved device shows `Display: …, seen 5 min ago` and `Remote desktop: on|off` from that `Hello`, or "not reported yet" for an agent before this report. The list's Refresh redraws from the registry.
- Refresh on the device page runs `status` now and redraws the same page with the answer on top; no new message. Its connection brings a new `Hello`, so the display line is new too. If the device does not answer, the page shows why. There is no periodic display check and no email event for it (ARCHITECTURE.md, "Display information").

## Mini App (ADR 0011, spike in progress)

A static web page in `apps/telegram-bot/miniapp/`, hosted on a free HTTPS static host (`miniapp_url` in the bot config).

Spike code (2026-12-08, Windows tests only): the bot sends the keyboard button with each reply if `miniapp_url` is set, builds the snapshot, and accepts three actions from the page: `devices`, `pair`, `ping` (more actions since ADR 0013, below). Parser tests: owner-only, strict JSON, 4096-byte limit, unknown actions refused. The page was checked in a desktop browser only: snapshot shown, CSP blocks nothing. Not yet tested inside Telegram.

Setup for the spike:

1. Create a public GitHub repository. Upload the files of `apps/telegram-bot/miniapp/` to its root, including `.nojekyll`.
2. Open Settings, then Pages. Under "Build and deployment", set "Source" to "Deploy from a branch", branch `main`, folder `/` ([GitHub Docs](https://docs.github.com/en/pages/getting-started-with-github-pages/configuring-a-publishing-source-for-your-github-pages-site)).
3. Add `miniapp_url = "https://<user>.github.io/<repo>/"` to the bot `config.toml`. Restart `devicemesh-bot run`.
4. Send `/help`. Tap "Open DeviceMesh". Open "Diagnostics" and tap "Send test data".

Done for the dev bot on 2026-12-08: public repository `tabrizgulmammadov/devicemesh-miniapp` (the page files of this folder plus the two license files), Pages built, `https://tabrizgulmammadov.github.io/devicemesh-miniapp/` returns HTTP 200 for the page, `app.js` and `app.css`. The page files exist in two places: this repository is the source. If a page file changes, push it to the Pages repository too.

Every operation from the page (ADR 0018, Accepted, supersedes ADR 0013; code done 2026-12-11, Windows tests and a desktop browser only). The page shows a warning with OK and Cancel (`showConfirm`, or the browser dialog before Bot API 6.2) before Approve, Reject, Revoke, Restart and Shut down. OK sends the action, and the bot acts at once. The bot refuses `"v":1`, the version of the old page that only asked.

| Page button | `sendData` | Bot answer |
|-------------|------------|------------|
| Refresh | `{"v":2,"op":"devices"}` | One line with the device count |
| Pair a device, then a system, then Get a pairing code | `{"v":2,"op":"pair"}` | The code, with an inline "Copy code" button |
| Status, Uptime, Network, Public IP | `{"v":2,"op":"status","dev":ID}` | The result from the device (authorized devices only) |
| Approve (pending), after a warning with the fingerprint | `{"v":2,"op":"approve","dev":ID}` | "Approved NAME." (pending devices only) |
| Revoke or Reject, after a warning | `{"v":2,"op":"revoke","dev":ID}` | "Revoked NAME." (devices not revoked) |
| Restart, Shut down, after a warning | `{"v":2,"op":"restart","dev":ID}` | The result from the device (authorized devices only) |

The snapshot also has `p` (expiry of the open pairing code) and, per device, `l` (last operation, outcome, time), `w` (when the bot last heard from the device, since 2026-12-13), `f` (fingerprint, pending devices only) and `u` (a newer release for an approved device, ADR 0024, absent otherwise). The code and the command output stay in the chat.

Page layout since 2026-12-13 (owner request, redesign): a header with the snapshot age, filter tiles (All, Active, Pending, Revoked), one card per device with its OS icon, state and "seen" time (since 2026-12-15 also `screen` or `no screen` from the snapshot field `x`, absent when not known; the sheet has a Display row then), Approve and Reject on pending cards, and a bottom sheet with the device details and its actions. Refresh and Pair a device are Telegram's own bottom buttons on Bot API 7.10 and later, and page buttons before that. The page uses Telegram's theme colors, back button and haptic feedback. Since 2026-12-18, Pair a device opens a sheet that asks for the new device's system (Windows, macOS, Linux, remembered in `localStorage`) and lists its steps: the release file, the install, the pair command, remote desktop and, on macOS, the Screen Recording and Accessibility permissions. Each command has a Copy button. Only "Get a pairing code" sends `pair`, so the 10-minute code starts after the install; the code itself stays in the chat (T24). The device sheet also shows the remote desktop commands (on without a question, on with a question, off) for the device's system.

Page look since 2026-12-19 (redesign "Signal"): the header reads "DeviceMesh" over "Your devices", with the freshness chip on the right ("Updated 2 min ago", "Loading…", "No data"). The filter is one segmented control with a count in each segment (label then count; the count goes under the label below 400 px); the Pending count is amber when it is above 0. Each card shows its OS tile, the name, a status badge that has a shape as well as a word (filled dot Active, ring Pending, dash Revoked), the system, `screen` or `no screen`, and the "seen" time, which turns amber when an active device was last heard from more than 24 hours ago. The last action line has a check or an alert icon. In live mode an active device that is not known to have no screen also gets **View** and **Control** on its card (Control asks first, as in the sheet). The device sheet puts Remote desktop first, then "Checks" (Status, Uptime, Network, Public IP, and "Update to X" with a New tag), then "Power and access" (Restart, Shut down, New key, Revoke); a pending device shows its fingerprint large and one full-width Approve, with Reject below. Remote desktop viewers and Diagnostics are two disclosure rows at the end. Live mode without a snapshot shows three placeholder cards while the first list loads; if that load fails, a panel says "Could not reach your bot" with the bot's reason and a **Try again** button (Refresh and the next list also clear it); with a snapshot a failure stays a toast. The page follows Telegram's theme (`tg.colorScheme` sets `<html data-scheme>`), not the phone's, and uses Telegram's theme colors with darker or lighter mixes where Telegram's own colors are below WCAG AA for text; every control is at least 44 px; animations stop with the system's reduced-motion setting. The screen view (live) is a dark console in every theme: the device name and a mode chip ("View only" grey, "Control" amber) with Stop at the top, the picture, the keys row in control mode, and a dock below the picture with zoom out, the zoom level (tap to fit), zoom in, the hand (zoomed control) and the monitor picker (two or more monitors). Telegram's header and bottom bar take the console's color while it is open (Bot API 6.9 and 7.10). On a phone (Telegram for iOS or Android, Bot API 8.0) the screen view asks Telegram for full screen and frees the orientation, so the phone on its side shows the device's screen across; Stop leaves full screen only if the screen view entered it. When the phone is on its side, the keys row and the dock share one row below the picture. While the page waits for the first picture, a note appears after 4 seconds: "If the device asks each time, the person at it has 30 seconds to allow the session." An ended session shows its reason in red with **Open again**. The bot ends each screen stream after 15 minutes; when a stream that ran 14 minutes or more ends while the page is in view, the page asks for a new session for the same device and mode by itself and keeps the zoom, so a long session only pauses for the new connection; the "input blocked" notice shows at the top of the screen view.

Launch check: Telegram leaves `initData` empty only for a keyboard-button launch, and only that launch can use `sendData`. A page opened from the menu button, the bot profile or a link without the live link shows only the launch page "Your devices are in the bot chat" (no device list, no buttons) and sends nothing. Since 2026-12-19 that page says that this window cannot reach the bot, shows a drawing of the chat's **Open DeviceMesh** button, lists three steps, notes that the live link makes this window work too, and has **Close and go to the chat** as its main button (inside Telegram). It also offers **Add to Home Screen** where Telegram supports it (Bot API 8.0, `checkHomeScreenStatus` answers `unknown` or `missed`) and shows "DeviceMesh is on your Home Screen." once it is added. Diagnostics stay below. The Home Screen icon opens this same page; with a live link (ADR 0021) it opens the full list. A Mini App that works from every launch and stays open needs a live link to the bot: ADR 0021 (Accepted), below.

- The bot opens it only from a reply keyboard button. The bot puts a display snapshot in the URL fragment `#s=...`.
- The page sends one action with `sendData` (up to 4096 bytes) and closes. The bot gets it as `web_app_data` in a normal message.
- The bot treats the page as untrusted input and checks the registry state again. An altered page can act in the owner's name (T24, risk accepted by the owner in ADR 0018). The pairing request message points to the app and has no confirm buttons. Typed `/restart` and `/shutdown` keep the chat confirm step.
- Remote desktop never runs in the Mini App (browser iroh is relay-only).
- Spike results inside Telegram (fragment kept, URL length, CSP, delivery with long polling): not yet tested. The URL is 11141 characters for 50 pending devices with 32-character aliases (2026-12-13, with `f` and `w`) (test `mini_app_snapshot_is_in_the_fragment_with_plain_aliases`). If a send with the button fails, the bot sends the reply again without the button.

## Live Mini App with Tailscale Funnel (ADR 0021, optional)

Off by default. With live mode on, the page opens from the chat menu button, the bot profile, a link and the keyboard button alike. It stays open after an action and shows the answer and the outcome of an operation. The full command output stays in the chat. Code done 2026-12-13 with tests in the cloud workspace; not yet tested with a real Funnel host or inside Telegram.

```mermaid
flowchart LR
    P[Mini App page<br>served by the bot, /app/] -- "HTTPS POST /v1<br>initData + page key + action" --> F[Tailscale Funnel<br>NAME.TAILNET.ts.net]
    F -- "HTTP, 127.0.0.1" --> B[devicemesh-bot<br>api_listen]
    B -- "signed command, iroh" --> A[devicemesh-agent]
```

In live mode the bot serves the page itself, from the files built into the program, at `https://NAME.TAILNET.ts.net/app/` (ADR 0035), with a Content Security Policy header that allows calls to that origin only. The chat menu button opens that address with `?api=` and a page key `k=`. The page at `miniapp_url` (GitHub Pages) stays the page that the chat list's Open button shows; it cannot act in live mode.

The bot checks each request: the `Origin` must be the bot's own origin (`api_url`), the request must carry the page key, the `initData` signature must match the bot token, `auth_date` must be at most 1 hour old (the page cannot get a new `initData` while it stays open; the page key closes the replay of a captured one, T28), and the Telegram user must be the bound owner. Other requests get 401, 403, 404, 413 or 429 and change nothing. Page data sent with a keyboard button does nothing in live mode.

Setup on the bot host (the owner's steps; they need a Tailscale account):

1. Install Tailscale 1.38.3 or later and sign in ([Tailscale Funnel](https://tailscale.com/docs/features/tailscale-funnel)). On macOS, Funnel needs the open source `tailscaled`, not the App Store or Standalone app ([macOS variants](https://tailscale.com/kb/1065/macos-variants)): `brew install --formula tailscale`, `sudo brew services start tailscale`, `sudo tailscale up`, and `sudo tailscale ...` for the commands below.
2. In the Tailscale admin console, turn on MagicDNS and HTTPS certificates. The first `tailscale funnel` command asks to add the `funnel` node attribute to the policy if it is missing.
3. Publish the bot port in the background, so it stays on after a restart:
   ```
   tailscale funnel --bg 8787
   ```
   The command prints the public address, for example `https://home-pc.tail1234.ts.net`.
4. Add to the top of the bot `config.toml`, next to `miniapp_url`:
   ```toml
   api_listen = "127.0.0.1:8787"
   api_url = "https://home-pc.tail1234.ts.net"
   ```
   `api_listen` must be a loopback address with the same port as step 3. `api_url` is the address from step 3 with no path and no `/` at the end.
5. Restart `devicemesh-bot run` or the service. The log shows "Live Mini App endpoint on http://127.0.0.1:8787". The bot sets the chat menu button to DeviceMesh, and its replies take the Open DeviceMesh keyboard button off the screen: that button opens the page without initData, so it could only use sendData, with Telegram's "Data from ..." note. Leave BotFather's Main Mini App at the GitHub Pages address: the menu button's address holds the page key, and BotFather's address opens for any Telegram user.
6. In Telegram, open the bot chat and tap the menu button. Open "Diagnostics": "live link" shows the address.

To turn live mode off: remove `api_listen` and `api_url`, restart the bot (the menu button goes back to Telegram's default; with no `miniapp_url` either, to the command list), then run `tailscale funnel reset`.

## Relay on the bot host (ADR 0032, optional)

For a bot that does not share a LAN or VPN with its devices, for example on a cloud server. The devices need only the agent and the pairing code.

```mermaid
flowchart LR
    A[devicemesh-agent<br>at home] -- "outgoing, HTTPS / QUIC" --> R[iroh-relay<br>on the bot host]
    B[devicemesh-bot] -- "iroh" --> R
    R -- "POST /relay-access<br>X-Iroh-Endpoint-Id" --> B
```

- `relay_url` in the bot `config.toml`, an `https://` URL: `/pair` gives a `dm2-` code that carries it, and `devicemesh-agent pair` writes it to the agent config. A plain `http://` relay (tests) gives a `dm1-` code, as before.
- A paired device on another relay or none gets `set_relay` with the bot's relay after its next answer, once per bot start, if its agent is 0.1.8 or newer. The agent writes it and binds again. No message in the chat.
- A device that was off or that the bot cannot reach yet, on the device (agent 0.1.8 or newer). macOS: `sudo devicemesh-agent --config "/Library/Application Support/DeviceMesh/agent" set-relay URL`, then `sudo launchctl kickstart -k system/devicemesh.agent`. Linux: `sudo devicemesh-agent --config /var/lib/devicemesh set-relay URL`, then `sudo systemctl restart devicemesh-agent`. Windows, as administrator: `& "$env:ProgramFiles\DeviceMesh\devicemesh-agent.exe" --config "$env:ProgramData\DeviceMesh\agent" set-relay URL`, then `Restart-Service DeviceMeshAgent`. `set-relay off` removes the line. Without `--config` the command writes to the home folder, not to the agent service.
- `relay_access_listen = "127.0.0.1:8789"` in the bot config turns on the check that the relay asks (`access.http`). It answers `true` only for the controller keys, the viewer keys, the Mini App screen viewer and authorized devices. Loopback only; never publish it with Funnel.

The server steps are in [OWNER_STEPS.md](OWNER_STEPS.md), section 10.1.

## Name resolution

```mermaid
flowchart TD
    N[Owner types a name] --> M{How many devices match the alias?}
    M -- 0 --> E[Show "no device" and the list]
    M -- 1 --> R[Resolve to DeviceId]
    M -- more --> K[Keyboard: alias, DeviceId first 8 chars, OS, last seen]
    K --> R
    R --> C{Power operation?}
    C -- yes --> Y[Confirm: alias, full DeviceId, operation]
    C -- no --> X[Run]
    Y --> X
```

The bot resolves the name to a `DeviceId` before it creates the command. The command contains only the `DeviceId`.

Now (step 7): only approved devices match. A name is the alias (case ignored), a Device ID prefix of 8 or more characters, or the full Device ID. More than one match gives a text list of commands with the full Device ID, not a keyboard yet.

## Device list format

```text
OFFICE-PC   3f9a1c2e   Windows 11   online      203.0.113.7 (verified)   VPN on    v0.1.0   seen 1 min ago
LAPTOP      8d21b0f4   macOS 15     unreachable 198.51.100.4 (stale)     VPN off   v0.1.0   seen 2 d ago
SERVER-01   c07e9a55   Ubuntu 24.04 unknown     -                        -         v0.1.0   never
```

## Operation messages

The bot sends one message per operation and edits it when the state changes:
`Requested`, `Authorized`, `Pending`, `Executing`, `Completed`, `Failed`, `Timed out`, `Unreachable`, `Result uncertain`.
States and transitions are in `docs/ARCHITECTURE.md`.

Restart and shutdown (step 8): `/restart NAME` or `/shutdown NAME` only asks. The question shows the alias and the full Device ID, and says that open apps close without saving. The owner taps `/restart <Device ID> confirm` within 2 minutes. The bot keeps only one question, in memory. The next `/restart` or `/shutdown` message, or a Restart or Shut down tap in the page, uses or replaces it. A bot restart clears it. The device answers `started`. The final result comes later: in `Hello` on the next dial, or in a `BOOT` or `OPERATION_RESULT` email. The bot shows it once and sends a signed `Ack` on the next dial to that device.

Device key (ADR 0019): `/rotatekey NAME` asks like `/restart`; the Mini App action "New key" asks in the page. The device must be online. The bot accepts the new key from the result, or from the `KEY_ROTATED` email if the result was lost, and replies with the new fingerprint. The Device ID and the history stay. An agent older than the bot gives no answer to `RotateKey`; the reply says to update it.

Update (ADR 0024): `/update NAME X.Y.Z` asks like `/restart` and names the version the device runs now. The confirm line carries the version, so a confirm for another version only asks again. The device must be online; it downloads the signed release from `devicemesh-releases`, checks it and starts the update helper, so the bot waits up to 16 minutes for the answer instead of 30 seconds. After the update the bot checks the version quietly about every 3 minutes and sends one note: "NAME now runs X.Y.Z.", or, after 20 minutes without it, the version the device last reported. A new agent that does not run a command from the bot within 10 minutes is put back by the update helper, so the bot's checks also keep a good update. An agent older than the bot gives no answer to `Update`. In `/menu`, an approved device shows "Update to X.Y.Z" when the newest release is newer than the agent version it last reported. The bot reads that version from the redirect of `https://github.com/tabrizgulmammadov/devicemesh-releases/releases/latest` at start and every 15 minutes: one request to github.com, no token, no file. A wrong answer there can only offer a version that the device then refuses unless the release key signed it. The button carries its version, so Yes runs exactly what the question showed. The Mini App shows the same "Update to X.Y.Z" in the device sheet, asks in the page, and sends `{"v":2,"op":"update","dev":ID,"ver":"X.Y.Z"}`; `ver` is refused on any other action.

Now (step 7): no `Requested` message, and only one edit: the restart or shutdown reply that waits for the final result (`Executing`) is edited to the final result when it arrives, from `Hello` or an email, also after a bot restart (the message ID is in the journal). Telegram sends no notification for an edit, so the final result also goes out as a new note. A failed edit is only logged. The bot journals `command_sent` (with the `update_id`) before the dial and `command_done` after it, then sends one reply: the device output, `failed`, `rejected` with the reason, `unreachable` with the reason (the command did not leave the bot), or `result uncertain` (the command was sent, then the connection ended or 30 seconds passed without a result). Device text is shown with control, bidi and zero-width characters replaced by `?`, at most 2000 characters.

## Bot self-update (ADR 0024)

Status: implemented 2026-12-15 (Linux tests of each step). The swap, restart and rollback through a real service on Windows, Linux and macOS: not verified. The release files it needs come from the release workflow change that adds the bot programs; until a release has them, an update answers "the release has no devicemesh-bot-…".

The bot reads the newest release at start and every 15 minutes (the same `releases/latest` redirect as the device update button). When it is newer than the running bot:

1. With `auto_update = true` in the bot `config.toml` (the default; a missing line is `true`) the bot starts the update by itself, once per version and bot run. `auto_update = false` leaves `/updatebot` and the menu button. Restart the service after a change. A version that the helper rolled back is not tried again by itself; `/updatebot` still tries it.
2. The bot says "Updating the bot to X.Y.Z." and downloads `devicemesh-bot-X.Y.Z-<os>-<cpu>` (`linux-x86_64`, `linux-arm64`, `macos-arm64`, `macos-x86_64`, `windows-x86_64.exe`) and its `.minisig2` or `.minisig` from `https://github.com/tabrizgulmammadov/devicemesh-releases/releases/download/vX.Y.Z/`, HTTPS only, at most 256 MiB. It checks the file with the release key built into the bot, the same check as the agent: the signature must match, the trusted comment must name exactly that file, and the version must be newer than the running one. A failure says "Bot update to X.Y.Z failed: …" and nothing is run or written.
3. The bot writes the checked file, its signature and the version to `update` in its data folder and asks the OS to start the helper. Only the installed service updates itself: a bot started in a console with another `--config` folder says so.
4. The helper runs as root or SYSTEM. It reads only the version line, builds the file name itself, copies the file and its signature into its own folder, checks them again with its own built-in key, keeps the running program as `bot.old` in its folder and puts the new one in place with one rename. Then it restarts the bot service: `systemctl restart devicemesh-bot.service` (Linux), `launchctl kickstart -k system/devicemesh.bot` (macOS), `sc.exe stop` and `start DeviceMeshBot` (Windows, where the program can be replaced only once the service stopped).
5. The new bot writes its version to `update/confirmed` after its first good Telegram poll. Without that within 5 minutes, the helper puts `bot.old` back and restarts the service again. The helper's result goes to `result` in its folder, and the running bot tells the owner once: "Bot updated to X.Y.Z." or "Bot update to X.Y.Z failed: X.Y.Z did not answer within 5 minutes; W.V.U is back", with the old version as W.V.U.

On Windows the helper runs from its own copy `devicemesh-bot-update.exe`, because the program it replaces must not run. After a kept update it refreshes that copy, so the next helper checks with the newest code. The helper's log: `journalctl -u devicemesh-bot-update` (Linux), `helper.log` in the helper folder (macOS and Windows).

## Rules

- Only the bound user ID in the private chat. Other updates are ignored.
- No keys, passwords, tokens or pairing secrets in messages, except the pairing code itself, in the owner's private chat. The bot deletes that message (`deleteMessage`) after the device pairs, or at most 2 minutes after the code expires (the mail poll interval). A bot restart forgets the message IDs, so the message stays; the code is useless after a restart. A failed delete is only logged.
- No screen frames or bulk data. Telegram carries text and small keyboards only.
- Rate: at most about 1 message per second per chat ([FAQ](https://core.telegram.org/bots/faq)). The bot edits messages instead of sending new ones.
- `callback_data` holds an opaque short key, at most 64 bytes ([Bot API](https://core.telegram.org/bots/api)).
- Aliases are escaped before they are shown.

## Outage behavior

| Case | Behavior |
|------|----------|
| Telegram unreachable | Bot retries `getUpdates` with backoff. Replies, results and notifications wait in the bot outbox, in order, and go out at the next mail tick, dial result or update. The outbox is in memory: at most 100 messages (more drop the oldest), and a bot restart drops them. No answer, 429 and 5xx keep a message; another error drops it. A message whose answer was lost can arrive twice. A pairing code is not kept: send /pair again. |
| Bot off for more than 24 hours | Telegram drops old updates ([Bot API](https://core.telegram.org/bots/api)). The owner sends them again. |
| Delayed result | The operation message is edited when the result arrives, also after a reboot. |
