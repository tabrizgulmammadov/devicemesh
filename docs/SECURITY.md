# Security model

Status: Phase 1. Most of this model is implemented. `docs/THREAT_MODEL.md` marks what is not built, and `docs/SECURITY_AUDIT.md` lists the gaps found in the code.
Threats and residual risks are in `docs/THREAT_MODEL.md`. Decisions are in `docs/adr/`.

## Principles

1. Identity is a key, never a name, an address or a sender.
2. Each device has its own key. The loss of one device key affects only that device.
3. Commands go only from the controller key to one target device, over an authenticated connection, with a signature, a nonce and an expiry.
4. Email and Telegram are untrusted transports.
5. The agent runs with low privilege. Only restart and shutdown cross the privilege boundary, with fixed arguments.
6. No OS password, administrator credential or private key ever leaves the machine that owns it.

## Keys and secrets

| Secret | Holder | Protection | Rotation |
|--------|--------|------------|----------|
| Device key (Ed25519) | Agent | ADR 0007 secret storage | Signed rotation from the bot: `/rotatekey` or the Mini App (ADR 0019). Implemented. |
| Controller key (Ed25519) | Bot | Same, on the controller host | Signed rotation: `devicemesh-bot rotate-controller-key`, each device moves at its next command (ADR 0019). Implemented. The viewer pins the controller key that signs viewer links: after a change ends, press Forget bot key in the viewer and compare the new fingerprint with `/viewer` (T31). Encrypted backup and move: `devicemesh-bot backup` and `restore` (ADR 0022). |
| Mailbox app password | Each agent and the bot | Same | New app password, entered locally on each device |
| Bot token | Bot | Same | BotFather `/token`, then update the bot secret |
| Pairing secret | Bot memory only (never on disk), the owner's chat, the agent during `pair` | 10-minute expiry, single use | Closed on use, on expiry and on bot restart |
| Portal restore token (Wayland, `allow` only; ADR 0028) | Wayland desktop helper, `$XDG_STATE_HOME/devicemesh/portal-token` (control) and `portal-token-view` (view) of the signed-in user | Mode 0600 in the user's own folder; a token works once (T32) | Replaced at each session; deleted at the next stream once consent is `ask` again; see "Revoke a Wayland grant" |

## Authorization rules

| Action | Allowed if |
|--------|-----------|
| Bot accepts a Telegram update | Sender user ID equals the bound owner ID, and the chat is the private chat |
| Bot accepts an event or a result | Signature is valid, the key registered for the body `device_id` equals the signer, the device is `authorized`, header `X-DeviceMesh-Device-ID` equals the body `device_id` |
| Bot accepts a pairing request | Open `pairing_id`, not expired, valid MAC, valid signature with the key in the body, new `DeviceId`. The device becomes `pending`, never `authorized`, until the owner approves. |
| Bot changes a state field | Event `seq` is greater than the `seq` stored for that field |
| Agent accepts a connection | Peer `EndpointId` equals the pinned controller key |
| Agent runs a command | Signature by the controller key, `target` equals own `DeviceId`, not expired, nonce matches the session, `op` is in the allowed list, `command_id` is new |
| Bot shows `Completed` | A signed result from the target device says `completed` |
| The bot or its update helper runs a new bot program (ADR 0024, T34) | The release key built into the program signed the file, the trusted comment names exactly `devicemesh-bot-X.Y.Z-<os>-<cpu>` for this OS and CPU, and X.Y.Z is newer than the running program. The helper checks again on its own copy; the new program stays only if it polls Telegram within 5 minutes |
| Viewer dials a `devicemesh-view://` link (T31) | The link's signature verifies with the bot key the viewer pinned, over the Device ID, device key, session ID, mode, addresses, relay, device name and expiry; the link has not expired; and the owner pressed Connect on a screen that names the device and the mode. With no pinned key, the screen also shows the bot key fingerprint to compare with `/viewer`, and Connect pins it. |

## Privilege boundary

```mermaid
flowchart TB
    IN[Network, mail, config input] --> AG[devicemesh-agent<br/>NT SERVICE\DeviceMeshAgent / _devicemesh<br/>Windows with remote desktop: LocalSystem]
    AG -- "op = restart | shutdown<br/>no arguments from input" --> GATE{OS mechanism}
    GATE -- Windows --> W[SeShutdownPrivilege<br/>InitiateSystemShutdownExW]
    GATE -- Linux --> L[polkit rule<br/>logind Reboot / PowerOff]
    GATE -- macOS --> M[sudoers: two fixed command lines]
```

On Windows with `remote_desktop = true`, the agent runs as LocalSystem (ADR 0027), because it starts the desktop helper in each session and only LocalSystem may open the helper pipe. The service's required privileges limit its token to `SeShutdownPrivilege`, `SeChangeNotifyPrivilege`, `SeTcbPrivilege`, `SeAssignPrimaryTokenPrivilege` and `SeIncreaseQuotaPrivilege`. The helper runs as SYSTEM in the user's session, so it can reach the sign-in and lock screen (the Winlogon desktop), but the agent removes every privilege except `SeChangeNotifyPrivilege` from the helper's token before it starts it (removed, not only disabled, so they cannot be enabled again). The agent accepts a pipe client only when it is a helper process that the agent started for the client's own session. Without remote desktop the agent stays the virtual account `NT SERVICE\DeviceMeshAgent`.

The bot runs with no rights too (`NT SERVICE\DeviceMeshBot`, `devicemesh-bot`, `_devicemeshbot`), so it cannot replace its own program. For its self-update (ADR 0024, "Bot self-update") it may only start its update helper, which runs as root or SYSTEM: a polkit rule for the unit `devicemesh-bot-update.service` and the verb `start` (Linux), one sudoers line for `launchctl kickstart system/devicemesh.bot.update` (macOS), and start and query rights on the service `DeviceMeshBotUpdate` for the bot's service SID (Windows). The helper takes no input but a version line from the bot's folder (T34).

## Remote desktop on Wayland (ADR 0028)

Status 2026-12-15: the Wayland program `devicemesh-desktop-wayland` is built (ADR 0028 Plan step 2) and is in the Linux `.deb` and `.rpm` from the first release after 0.1.1 (step 5). In a Wayland session the autostart script starts it, with the same socket wait as the X11 helper, so a Wayland session can be shared once remote desktop is on. It has not been tested by hand on GNOME or KDE yet: the portal dialog, frames, input, the restore token and the window on top were checked with fakes and in a container only (ADR 0028, Progress). Threats T32 and T33.

- **The desktop asks too.** A Wayland program cannot read the screen or send input by itself. The helper asks the xdg-desktop-portal, and the desktop shows its own dialog. DeviceMesh cannot fake or skip that dialog, except with a restore token (below).
- **The person at the device picks the screens** in the portal dialog, not DeviceMesh and not the owner. The owner can switch only between the granted screens; another screen needs a new session and a new dialog.
- **`remote_desktop_consent = "ask"` (default): two dialogs.** First DeviceMesh's own ("The owner wants to view this screen" or "… control this computer", Deny after 30 s), then, after Allow, the portal dialog, which remembers nothing (`persist_mode = 0`). Cancel in the portal dialog ends the session as denied at the device; no answer there for 30 s ends it as not answered.
- **`allow`: the restore token.** DeviceMesh's dialog is skipped. The portal dialog shows once; the helper asks the portal to keep the grant (`persist_mode = 2`) and keeps the restore token in `$XDG_STATE_HOME/devicemesh/portal-token` for control and `portal-token-view` for view (the portal keeps the two grants apart), mode 0600, in the user's own folder. Each session uses the token once and stores the new one. On GNOME 45+ and KDE Plasma 6.1.1+ later sessions start with no prompt, until the person revokes the grant or the token fails; then the dialog shows again and, with nobody there, the session ends as not answered. The first session always needs a person at the device. When consent goes back to `ask`, the helper deletes both token files at the next stream.
- **KDE Plasma 6.3+ pre-grant.** An administrator can let the program start with no prompt at all by running `flatpak permission-set kde-authorized remote-desktop io.github.tabrizgulmammadov.devicemesh.desktop yes` in the user's session. The DeviceMesh install does not do this: the store is per user, and any host program can claim that app ID (T33).
- **No sign-in screen on Wayland.** Only a signed-in session can be shared, as on X11. With `ask`, a session that logind reports as locked (`LockedHint`) ends the stream. Whether every desktop sets `LockedHint`: not verified.
- **wlroots desktops (sway and others): view only.** `xdg-desktop-portal-wlr` has no RemoteDesktop portal, so `control` ends with a reason and `view` works. A restore token works there only when the user runs that backend with `XDPW_PERSIST_MODE` set.
- **Signs while a session runs.** The desktop shows its own sharing sign, and the helper shows its window with Stop (through Xwayland). Whether Mutter and KWin keep that window on top: not verified. If the window cannot be shown, the stream ends before the first frame.
- **App ID.** The helper names itself `io.github.tabrizgulmammadov.devicemesh.desktop`, so the dialog and the desktop's permission store can say DeviceMesh. On Ubuntu 24.04 (`xdg-desktop-portal` 1.18.4) the portal takes the app ID only from the program's systemd `app-…` unit; outside such a unit it is empty and the dialog does not name DeviceMesh (ADR 0028, Spike results).

### Revoke a Wayland grant

| To | Do |
|----|----|
| Stop a running session | Press Stop in the DeviceMesh window, or send `/desktop NAME stop` |
| Make the next session ask again | As the signed-in user, delete `$XDG_STATE_HOME/devicemesh/portal-token` and `portal-token-view` (in `~/.local/state/devicemesh/` when `XDG_STATE_HOME` is not set, the XDG default). A restore needs the token, so the portal dialog shows again |
| Stop keeping a token | `sudo devicemesh-remote-desktop on --consent ask`; the helper deletes the token file at the next stream |
| Remove the grant from the desktop | Remove DeviceMesh's screen sharing or remote desktop permission in the GNOME or KDE settings (where exactly is not verified). Until then the grant stays in the desktop's permission store; the helper never uses it with `ask` |
| Undo a KDE pre-grant | The same `flatpak permission-set` command with `no` in place of `yes` (not verified) |
| Turn remote desktop off | `sudo devicemesh-remote-desktop off` |

## Logging rules

- Log event IDs, command IDs, Device IDs, states and error codes.
- Never log keys, passwords, tokens, pairing codes, message bodies of email, or Telegram message text.
- The audit journal on each side keeps every command and its result. It keeps the current file and two rotated files of 1 MiB each (ADR 0008). Agent and bot: implemented. The retention time depends on the number of commands.

## Reporting a vulnerability

Send a report to `devicemesh.app@gmail.com`. Do not open a public issue for a vulnerability.
