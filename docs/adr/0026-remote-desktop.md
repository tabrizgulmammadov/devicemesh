# 0026. Remote desktop: a helper in the user's session, a viewer app, iroh only

- Status: Accepted (2026-12-14, the owner in the task chat: "Qəbul edirəm", answering whether ADR 0026 is accepted as written, with the three open questions answered as the ADR proposes)
- Date: 2026-12-14
- Related: ROADMAP Phase 4, ADR 0001 (owner-hosted controller), ADR 0003 (iroh), ADR 0006 (signed commands), ADR 0007 (least privilege), ADR 0010 (supply chain), ADR 0016 (service accounts), threats T1, T11, T19, T24

## Context

The owner wants a remote desktop like AnyDesk (task chat, 2026-12-14: "anydeks kimi funksionalliq"). This message is the owner's approval to start Phase 4, which needs its own approval. This ADR is the design for that phase. Code starts after the owner accepts it.

The parts of the project that matter here:

- **Agent account.** The agent runs as a service with almost no rights: `NT SERVICE\DeviceMeshAgent` on Windows, `_devicemesh` on Linux and macOS (ADR 0007, ADR 0016). A Windows service runs in Session 0 and cannot see the signed-in user's desktop. On macOS, a daemon that is not in the user's GUI session cannot capture that session.
- **Controller.** The controller key exists only on the bot host (ADR 0001). The bot dials and listens for nothing (ADR 0003, `dial::bind`).
- **Telegram.** Telegram carries requests, never secrets that act without the controller key. A captured Telegram session can already send commands (T1), but it cannot sign one.
- **Mini App.** "Remote desktop never runs in the Mini App" (TELEGRAM_INTEGRATION.md). A browser has no direct iroh path, and video through the bot would need the optional public endpoint of ADR 0021.
- **Licenses.** The project is MIT OR Apache-2.0, and `deny.toml` allows only permissive licenses.

What each OS allows (ROADMAP Phase 4, known limits):

| OS | Screen and input | Permission |
|----|------------------|------------|
| Windows | A process in the user's session can capture the screen and send input. The sign-in screen, the lock screen and UAC prompts are on the secure desktop. Only a SYSTEM process can see the secure desktop. | None for a normal process. Input to a program that runs as administrator needs a helper with the same level or higher (UIPI). |
| macOS | ScreenCaptureKit or CoreGraphics capture, CGEvent input. | Screen Recording and Accessibility, granted by the user in System Settings. They cannot be granted silently. |
| Linux X11 | Any client of the X server. | None. |
| Linux Wayland | Only through the xdg-desktop-portal ScreenCast and RemoteDesktop portals. | The compositor asks the user. A restore token can skip later prompts on some desktops. |

Libraries checked on 2026-12-14 (crates.io and the projects' license files):

| Name | License | Use | Fits `deny.toml` |
|------|---------|-----|------------------|
| RustDesk | AGPL-3.0 | Whole product | No: copyleft over the whole program |
| TigerVNC | GPL-2.0 | VNC server | No |
| FreeRDP | Apache-2.0 | RDP client and server library, C | Yes, but it is C. Its server side does not capture the desktop by itself |
| noVNC | MPL-2.0 (core) | Browser VNC client | Not as a crate. It would be page code, and the page is ruled out |
| `xcap` 0.10.1 | Apache-2.0 | Screen capture: Windows, macOS, Linux X11 and Wayland | Yes |
| `enigo` 0.6.1 | MIT | Keyboard and mouse input | Yes |
| `ashpd` 0.14.3 | MIT | Linux portals (ScreenCast, RemoteDesktop) | Yes |
| `zstd` 0.14.5 | BSD-3-Clause | Frame compression (C library, built like aws-lc) | Yes |
| `openh264` 0.9.10 | BSD-2-Clause | H.264 encoder | Yes, but H.264 patents: Cisco's patent cover applies only to Cisco's own binaries. Not for the first version |
| `jpeg-encoder` 0.7.1 | (MIT OR Apache-2.0) AND IJG | JPEG | No: IJG is not allowed |
| `eframe` 0.38.0 | MIT OR Apache-2.0 | Viewer window | Yes |

Not checked: how well `xcap` performs for video, and whether it uses ScreenCaptureKit on current macOS. A spike measures this first (Plan, step 1).

## Options

1. **Tunnel the OS's own server.** RDP on Windows, Screen Sharing (VNC) on macOS, a VNC server on Linux. The agent forwards one TCP port over iroh, and the owner uses any RDP or VNC client.
   - Windows Home has no RDP server. RDP opens a new session and does not show the screen the user sees. macOS Screen Sharing needs a setting and a password. The owner needs another program on every OS.
   - Rejected as the main path. It can come later as "port forward" in its own ADR.
2. **Reuse RustDesk.** It does not fit the license (AGPL-3.0). Rejected.
3. **Our own capture and input, viewed in the Mini App through the bot.** Video would go through the bot and Tailscale Funnel, Telegram's web view, and a browser with no direct path. Rejected (TELEGRAM_INTEGRATION.md).
4. **Our own capture and input, viewed in a small viewer app, over iroh only.** Chosen, below.

## Decision

### Parts

```mermaid
flowchart LR
  T[Telegram: /desktop NAME] --> B[Bot: signs DESKTOP_GRANT]
  B -- iroh, signed command --> A[Agent service]
  V[Viewer app on the owner's computer] -- iroh, ALPN devicemesh/desktop/1, own key --> A
  A -- local pipe, per-session token --> H[Desktop helper in the user's session]
  H -- consent prompt and indicator --> U[Person at the device]
```

1. **Desktop helper** (`devicemesh-desktop`). A new program in the agent package. It starts at user sign-in in that user's session, with that user's rights: a Run key on Windows, a LaunchAgent on macOS, an XDG autostart entry on Linux. It captures the screen, applies input, shows the consent prompt and a visible indicator, and talks only to the local agent. It never opens a network socket. It is off until the installer or the person turns it on (install option "Allow remote desktop", default off). Changed by ADR 0027: one helper per session, started by the agent as LocalSystem on Windows, so every session and the secure desktop can be shared.
2. **Agent.** It gets a second ALPN, `devicemesh/desktop/1`, and a local pipe to the helper: a named pipe on Windows, a Unix socket on Linux and macOS. The pipe has an ACL for the agent's account and the signed-in user. The agent sends the helper a random token per session. The agent keeps its rights. It gets no SYSTEM rights and no new privilege. Changed by ADR 0027: the OS checks who connects, and the token is dropped.
3. **Viewer** (`devicemesh-view`). A desktop app for Windows, Linux and macOS (`eframe`), on any computer of the owner. It has its own key. The owner adds it once: the viewer shows a code, the owner sends `/viewer add CODE`, and the bot shows the viewer's fingerprint to compare and asks Yes or Cancel (the same check as device pairing, ADR 0004). `/viewer revoke` removes it.
   - Note 2026-12-14 (threat T31, crafted viewer link): the viewer trusted any `devicemesh-view://` link, so a link on a web page or in a message could point it at an attacker's endpoint that shows a fake screen and, in `control` mode, receives the owner's keys. Now the bot signs each link with its controller key over the Device ID, the device key, the session ID, the mode, the addresses, the relay, the device name and the grant's expiry (domain `devicemesh/v1/viewer-link`, `SignedViewerLink` in `crates/protocol/src/viewer_link.rs`). The viewer pins the bot key on first use, after a screen that shows its fingerprint, the device name and the mode; the owner compares it with the bot key that `/viewer` and the link message show. After that, a link signed by another key, changed or expired is refused and never dialed. Every link, also one the OS opens, dials only after Connect on a screen that names the device and the mode. The pin is the `controller` file in the viewer's config folder; Forget bot key in the window deletes it. A controller key change (ADR 0019) is not followed by the viewer: after `rotate-controller-key` ends, the viewer refuses links from the new key until the owner presses Forget bot key and compares the new fingerprint, which keeps the change visible to the owner. The bot signs with its current controller key, so links change key only when the change ends. Links without a signature, from before this note, are refused; none was released.
4. **Grant.** `/desktop NAME [view|control]`, or a Desktop button in `/menu`, makes the bot send a signed command `DESKTOP_GRANT { viewer_key, mode, expires_at (now + 10 min), session_id }` over the existing channel (ADR 0006). Then the bot sends the owner a `devicemesh-view://` link in the chat with the Device ID, the device key and its addresses. The link holds no secret.
5. **Session.** The viewer dials the device with its own key. The agent accepts it only when an unexpired, unused grant names that key. The grant is used once, and one session runs at a time per device. The session ends when the viewer disconnects, after 30 minutes without input, after a `/desktop NAME stop`, or when the person at the device presses Stop on the indicator.
6. **Consent.** The default is **ask each time**: a dialog on the device, "The owner wants to view this screen / control this computer", with Allow and Deny, and Deny after 30 s. A setting on the device itself, set at install time or by an administrator, can allow the owner without a prompt ("unattended", for the owner's own computers). It cannot be changed remotely. With either setting, the indicator always shows while a session runs (a tray or menu bar icon and a screen-edge border), and it always has Stop. Built on 2026-12-14: the setting is `remote_desktop_consent = "ask" | "allow"` in the agent's `config.toml` (default `"ask"`), sent to the helper as the first body of each stream (`ToHelper::Consent`). The dialog and the indicator are small always-on-top egui windows in the helper (the same `eframe` as the viewer, so no new crate and no system package). Deny gives the viewer `End(DeniedAtDevice)`, no answer in 30 s `End(NotAnswered)`, Stop or closing the indicator `End(StoppedAtDevice)`. No frame is sent before the indicator is on the screen; if it cannot be shown, the stream ends. The indicator is a window with Stop, not yet a tray or menu bar icon, and there is no screen-edge border yet (open, see Plan step 4).
7. **Stream.** The first version sends tiles of 64×64 pixels that changed since the last frame, as raw BGRA compressed with zstd, at up to 15 frames a second. Input events go the other way: mouse position, buttons, wheel and keys. A codec (H.264 or AV1) comes later, after a patent and license review.
8. **Scope of version 1.** One monitor at a time, the signed-in user's desktop only, view and control. No file transfer, clipboard, audio or sign-in screen. Each of these needs its own ADR and threat review. Changed by ADR 0027 on 2026-12-14: every session, every monitor (picked and switched in the viewer) and the sign-in screen are in scope.
9. **What it does not cover** (written in SECURITY.md and shown by `/desktop`): Changed by ADR 0027: the Windows sign-in screen, the lock screen and programs that run as administrator are covered now.
   - The sign-in screen and the lock screen on Windows (secure desktop, Session 0).
   - Programs that run as administrator on Windows: they can be viewed but take no input (UIPI).
   - macOS before the person grants Screen Recording and Accessibility.
   - Wayland before the portal prompt is accepted.

### Threats to add to THREAT_MODEL.md

- **Viewer key theft.** Someone gets the viewer key, for example from a stolen laptop. They also need a grant, which only the controller signs, so they cannot open a session alone. The owner runs `/viewer revoke`.
- **Grant replay.** A grant is used once, is bound to one viewer key, and lasts 10 minutes. The agent journals it (ADR 0006).
- **Hidden viewing.** The helper does not run without the indicator. The unattended setting is only local. The Stop button works without the network.
- **Local abuse of the pipe.** Another local user or process connects to the helper's pipe. The ACL and the per-session token stop it, and the helper ignores everything except the agent.
- **Captured Telegram session (T1).** Such a session can ask for a grant, but only for a viewer that the owner has added, and the device asks the person unless the setting there says not to.

## Consequences

- The project keeps its rules: no SYSTEM service, no capture without a visible sign, permissive licenses only, iroh only, nothing through Telegram but requests.
- There are two new programs: the helper, in each agent package, and the viewer, as a new release file per OS. ADR 0017 packages and ADR 0024 updates must cover the helper.
- Without SYSTEM, the sign-in screen is never reachable. An owner who needs that would have to accept a SYSTEM launcher in a later ADR. ADR 0027 accepts the SYSTEM helper on Windows.
- The viewer does not run on a phone. A phone viewer would be a separate decision: it could be a mobile app with iroh, but no Mini App.
- Bandwidth: zstd tiles are fine on a LAN and on direct paths. On a relay, and with full-screen video, the speed is low until a codec comes.

## Plan (each step one or more PRs, with tests where the OS allows them in CI)

1. Spike: `xcap` capture speed and CPU on each OS, `enigo` input, and the portal on Wayland. Results go into this ADR. Linux X11 done on 2026-12-14 (Spike results); Windows, macOS and Wayland still open.
2. Protocol: `DESKTOP_GRANT`, the desktop ALPN and its frame and input messages, with the `protocol-change` tests. Done on 2026-12-14: `crates/protocol/src/desktop.rs`. The grant is `Op::DesktopGrant` in a normal signed command, with its own 10-minute `expires_at`; `Op::DesktopStop` ends a session. Desktop messages are binary: a tag byte and big-endian fields, at most 4 MiB, tiles at most 64×64; keys are USB HID usage IDs, the same on every OS. The add code is the viewer key as base64url (43 characters); the link is `devicemesh-view://connect?d=DEVICE&k=KEY&s=SESSION&m=view|control&a=IP:PORT…&r=RELAY` (`crates/protocol/src/viewer_link.rs`); since 2026-12-14 it also carries `e=EXPIRES&n=NAME&c=CONTROLLER&g=SIGNATURE` (see the note under Decision 3).
3. Agent: grant check, the session and the pipe server. Grant check and session done on 2026-12-14 (`apps/agent/src/desktop.rs`): `remote_desktop = true` in `config.toml` turns it on; grants live in memory only, at most 4 wait, each is used once, and a viewer with another key does not use one up; one session at a time; the session ends on `desktop_stop`, the helper's `End`, 30 minutes without input or the viewer leaving; in `view` mode input is dropped in the agent. The pipe server waits for ADR 0027 (Proposed), so the agent answers a granted viewer with `End(HelperGone)` until it exists.
4. Helper: capture, tiles, input, the consent dialog and the indicator. Windows first, then macOS and Linux. Consent and indicator done on 2026-12-14 (Decision 6): dialog with Allow and Deny and a 30-second countdown, indicator window with Stop, both on every OS through egui; checked by hand on Linux Xvfb only. Open: a tray or menu bar icon (`tray-icon` 0.28.0 would need GTK and appindicator packages in CI on Linux), the screen-edge border. First part done on 2026-12-14 in `apps/desktop-helper` (`devicemesh-desktop`): it connects to the agent pipe, lists the monitors, sends the chosen monitor as changed zstd tiles at up to 15 frames a second and applies input; X11 through `x11rb` on Linux, `xcap` and `enigo` on Windows and macOS. Consent dialog and indicator done on 2026-12-14 (see point 6 below). Not done: packaging, a tray or menu bar icon and the screen-edge border. The Windows helper follows the input desktop since 2026-12-14 (ADR 0027, Progress). `deny.toml` allows `target-lexicon` for it, so the helper is in the workspace and CI (ADR 0027, Progress).
5. Viewer: adding the viewer, the link, the window and input. Done on 2026-12-14 in `apps/viewer` (`eframe` with `glow`, the fonts and clipboard tools of the OS) and tested over iroh on Linux; a real Windows or macOS display is not checked.
6. Bot: `/viewer`, `/desktop`, and the Desktop button. Done on 2026-12-14 (`apps/telegram-bot/src/desktop.rs`): viewers are stored after a Yes, a grant names only a stored viewer, `control` asks first, the reply carries the link in a code block, and the menu button grants view with the only viewer.
7. Packages, the install option, docs and the threat model. Packages done on 2026-12-14 (`.github/workflows/release.yml`, `scripts/package/**`): every package holds `devicemesh-desktop` and `devicemesh-view` next to the agent, and the third-party notice has a part for each program.
   - Linux (`.deb`, `.rpm`): `/usr/bin/devicemesh-desktop` and `/usr/bin/devicemesh-view`; the XDG autostart entry `/etc/xdg/autostart/devicemesh-desktop.desktop` runs `/usr/libexec/devicemesh/desktop-autostart`, which starts the helper only when the agent's helper socket exists (the agent makes it only with `remote_desktop = true`), waits up to 5 minutes for an agent that is not running yet, and skips Wayland sessions; `devicemesh-view.desktop` registers `x-scheme-handler/devicemesh-view`. The agent unit gets `RuntimeDirectory=devicemesh` (0755), because the agent runs as `_devicemesh` and `/run` is read-only for it. The window libraries are loaded at run time, so the package recommends the X11 and xkbcommon libraries and only suggests OpenGL (it would pull Mesa and LLVM onto servers).
   - macOS (`.pkg`): the helper in `/usr/local/bin`, the viewer as an app (see the note below); the LaunchAgent `/Library/LaunchAgents/devicemesh.desktop.plist` (`Aqua` and `LoginWindow`) does not start at load: launchd runs the helper while the helper socket exists (`KeepAlive` `PathState`). `setup.sh` makes `/var/run/devicemesh` for the agent's account, and (2026-12-14) the root LaunchDaemon `devicemesh.rundir` makes it again at each boot, because macOS empties `/var/run` then (ADR 0027, Progress).
   - 2026-12-14: `devicemesh-view://` links on macOS. macOS opens a URL scheme only with an app bundle whose `Info.plist` names it (`CFBundleURLTypes`), and it sends the URL as an Apple Event (`kInternetEventClass`/`kAEGetURL`), not in `argv`; `LSArguments` or the plist alone pass nothing. eframe 0.38 and winit 0.30.13 (checked in their sources) have no API for it, and winit sets its own `NSApplicationDelegate`, so the viewer cannot add `application:openURLs:`. The new crate `crates/macurl` (`devicemesh-macurl`, macOS only, like `crates/winsession` the one place for its OS's FFI) registers a handler with `NSAppleEventManager`, once at the start of `main` and again on `NSApplicationWillFinishLaunchingNotification`, Apple's place for it, so the link that starts the app is not missed. It needs only `objc2` 0.6.5 and `objc2-foundation` 0.3.2, already in `Cargo.lock` through eframe, so the lock file gets only the new workspace crate; its `unsafe` is reviewed in `docs/SECURITY_AUDIT.md`. The handler sends the link to the window through a channel and wakes it; the window shows the same confirm screen as for a pasted link (T31), also over a running session (Connect then ends that session) and in a viewer that is already open, where macOS sends the event. The `.pkg` installs `/Applications/DeviceMesh Viewer.app` (bundle ID `io.github.tabrizgulmammadov.devicemesh.viewer`, `LSMinimumSystemVersion` read from the built program, ad-hoc signed, not relocatable) and makes `/usr/local/bin/devicemesh-view` a link to its program; the postinstall registers it with Launch Services for the user at the screen; `devicemesh-uninstall` removes it. Not tried on a real Mac: a browser opening a link (it asks first) and the confirm screen on a real display.
   - 2026-12-14: app icon. The viewer and the helper's windows set the brand icon (`assets/brand/devicemesh-256.png`, embedded and decoded with eframe's own PNG reader, so no new crate) as their window icon; eframe also sets it as the Dock icon on macOS and the taskbar icon on Windows. The macOS `.pkg` gives `DeviceMesh Viewer.app` the icon `Contents/Resources/DeviceMesh.icns` (`CFBundleIconFile`), made on the runner from `devicemesh-512.png` with `sips` and `iconutil` before the bundle is signed; the install test reads it back with `iconutil`. Linux already had `Icon=devicemesh` in `devicemesh-view.desktop`. `devicemesh-view.exe` has no icon resource: the build has no resource compiler step, so Explorer and the Start menu entry show the default program icon (the running window has the brand icon).
   - Windows (setup `.exe`): both programs in `Program Files\DeviceMesh`; the agent starts the helper (ADR 0027); `devicemesh-view://` under `HKLM\Software\Classes` runs `"…\devicemesh-view.exe" "%1"`, and the Start menu has DeviceMesh Viewer. The uninstaller removes all of it.
   - Self-update (ADR 0024) installs the same packages, so it covers both programs.
   - 2026-12-14: the install option "Allow remote desktop". One command per OS, the same on each: `devicemesh-remote-desktop on|off [--consent ask|allow]` (Linux `/usr/bin`, macOS `/usr/local/bin`; Windows `devicemesh-remote-desktop.ps1 on|off [-Consent ask|allow]` next to the agent). It replaces the `remote_desktop` line in `config.toml` (and `remote_desktop_consent` with the option), or adds it before the first table, and keeps every other line. The data folder belongs to the agent's account, so the command never opens a path in it as root or as an administrator that the agent could point at a system file: on Linux and macOS it reads and writes the file as `_devicemesh` (`runuser`, `sudo -u`; the new file keeps the old mode), and on Windows it refuses a link or a file with a second name (`fsutil hardlink list`) and moves a new file over the old one, which inherits the data folder's ACL. It restarts a running agent; on Windows it runs `install-agent.ps1 -NoPair`, which picks the service account from the file, and restarts the service only when that did not already. Before pairing there is no `config.toml`, so the command writes one with only its lines (Unix `_devicemesh`, 0600; Windows the data folder's ACL), and `devicemesh-agent pair` now keeps these two lines from an existing file (a file that is not TOML stops pairing before the identity is made). The Windows setup has a components page with the unticked option "Allow remote desktop" (silent: `/REMOTEDESKTOP=1`), which runs the command with `on`; unticked, it changes nothing, so an upgrade keeps the setting. Defaults stay off and `ask`. The `release` workflow's install tests run it on each OS. Not tried on a real device: a running, paired agent restarted by the command, and the helper starting afterwards.
   - 2026-12-14: a helper that runs in a signed-in session replaces itself after an upgrade, once no session runs (ADR 0027 Progress); before, on Linux it kept the old program until the next sign-in.
   - Open: the threat model entry for the link scheme (a web page can open a `devicemesh-view://` link after the browser asks, and the viewer then dials the addresses in it).

## Spike results (2026-12-14, Linux X11 only)

Code: `spikes/desktop-capture` (outside the workspace, not built by CI). Run on a cloud Linux machine, Xvfb 1920×1080, 4 vCPU at 2.3 GHz, release build.

| Measurement | Result |
|---|---|
| `xcap` capture, one full frame | about 11 ms (about 85 to 93 frames a second) |
| Tile diff, 64×64 tiles, one frame | about 1 ms |
| zstd level 1, full frame of 8100 KiB, empty screen | 10 KiB, 13 ms |
| zstd level 1, text like an editor | 314 KiB, 14 ms |
| zstd level 1, photo-like content | 5654 KiB, 24 ms |
| zstd level 3 | little smaller than level 1, slower |
| `enigo` mouse move | works: (960,540) to (970,550) and back |

Findings:

- zstd tiles are fine for text and normal windows. Photos and video need a lossy codec later, as Consequences says.
- `xcap` opens a new X connection for each capture. Up to 10 of 30 captures failed with `XcbConnError(Connection)` in one run, none in others. The helper keeps one connection on X11 (for example `x11rb` with shared memory) instead of calling `xcap` per frame.
- Linux builds of `xcap` need `libwayland-dev`, `libxkbcommon-dev`, `libpipewire-0.3-dev`, `libegl-dev`, `libgbm-dev` and, for `enigo`, `libxdo-dev`. The binary links `libgbm`, `libwayland-client`, `libxcb` and `libdrm`. CI needs these packages before the helper joins the workspace (step 4). Step 4 uses `x11rb` on Linux instead of `xcap` and `enigo`, so the Linux helper needs no package (2026-12-14).
- `xcap` pulls `target-lexicon` at build time (through `pipewire` and `system-deps`). Its license is `Apache-2.0 WITH LLVM-exception`. The exception only removes conditions, so `deny.toml` gets an exception for this crate alone in step 4.
- Not measured: Windows, macOS, Wayland through the portal, and CPU use. These need a CI job or the owner's devices.
- Windows and macOS are measured by the manual workflow `desktop-measure` (Actions tab, "Run workflow"). Results not yet recorded.

## Questions the owner answered on 2026-12-14 (accepted as proposed)

1. Is the default "ask each time", with "unattended" allowed only as a local setting on the device, right?
2. Is a desktop viewer app enough for now, so no phone viewer yet?
3. Is it right that the sign-in screen is out of scope, because the agent would need SYSTEM?
