# Changelog

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Versions follow [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.1.27] - 2026-12-20

### Fixed

- Remote desktop: a viewer's video request that arrives while the consent dialog is open or the
  screen opens is kept, so the session starts with H.264 instead of falling back to JPEG tiles
  (seen in control mode on macOS) (#314).

## [0.1.26] - 2026-12-20

### Fixed

- Remote desktop: captures that fail for a moment (macOS gives empty images while it switches a
  Space, a full-screen window or the lock screen) no longer end the session; it ends only when
  captures fail for 3 seconds, and then says that the screen could not be read. The 1x capture
  on macOS is tried again like the others (#312).
- Mini App: the keys row in control mode no longer fades the last key when it is scrolled to
  its end (#311).

## [0.1.25] - 2026-12-20

### Fixed

- Mini App: a screen session no longer stops with "network error" after 15 minutes; when the
  bot's time bound ends a stream, the page opens a new one for the same device and mode and keeps
  the zoom (#309).
- Mini App: the device sheet's checks section is titled "Checks and update" when it offers an
  update (#308).

## [0.1.24] - 2026-12-20

### Fixed

- macOS: when devicemesh-desktop has no Screen Recording permission, the Mini App says so and
  names the file to allow, instead of showing a grey desktop with only DeviceMesh's own window
  (#306).

## [0.1.23] - 2026-12-20

### Changed

- macOS: video frames are taken at 1x on a Retina screen when the viewer is not wider than the
  screen, so frames are smaller and steady at 30 fps (#304).
- The bot sets its Telegram name to "DeviceMesh" at start when Telegram shows another (#303).
- Mini App screen view: frames and kilobytes a second next to the mode chip (#302).

## [0.1.22] - 2026-12-20

### Fixed

- macOS: after an update the desktop helper runs again at once. The installer waited for the old
  helper job to go before it loaded the new one, so the load failed and no helper ran until the
  next sign-in (#300).
- An update to the version that already runs reports "already runs" instead of "update failed:
  not newer" (#299).

## [0.1.21] - 2026-12-20

### Fixed

- macOS: a View session no longer opens the Accessibility question; the helper asks for input
  only at the first click or key of a Control session (#294).
- A screen opened from the Mini App leaves no "Path: relay." message in the chat (#295).
- Mini App: the device list is drawn again only when it changed, so polling keeps focus and the
  buttons in place. The Mac note names the helper path for agents before and from 0.1.20 (#296).
- A device's "seen" time moves on with each verified answer, not only with its email events
  (#297).

## [0.1.20] - 2026-12-19

### Fixed

- macOS: the desktop helper keeps its Screen Recording and Accessibility permissions across updates.
  The installer signs it with a key made on the Mac, the same each time, and the helper moved to
  `/Library/Application Support/DeviceMesh/bin` (ADR 0037). Turn the two permissions on once more
  after this update.
- Mini App screen: H.264 goes to the browser's decoder with its avcC description and
  length-prefixed frames, which Safari needs. A decoder that shows no picture within 4 seconds
  gives way to JPEG. On a Mac, no picture after 10 seconds shows the Screen Recording hint.

## [0.1.19] - 2026-12-19

### Changed

- Docs: `MINISIGN_KEY` stays a repository secret by the owner's decision; RELEASE_KEY.md and
  SECURITY_AUDIT.md say why. No program changes; this release checks the release token in the
  environment `release`.

## [0.1.18] - 2026-12-19

### Added

- Linux: H.264 video for the Mini App screen in both desktop helpers (X11 and Wayland), with the
  OpenH264 Video Codec provided by Cisco Systems, Inc. The packages do not contain it:
  `devicemesh-pair` asks, while remote desktop is on, whether to download Cisco's binary (about
  1 MB) from Cisco, checks its pinned SHA-256 and installs it in `/usr/lib/devicemesh`;
  `--openh264 on|off` answers without the question. `sudo devicemesh-openh264 on|off` turns it on
  or off later, and removing the package removes it. Without it the screen uses pictures as before
  (ADR 0036).
- Linux bot host: `install-bot.sh` adds a daily encrypted backup (`devicemesh-bot-backup.timer`,
  the newest 14 copies in `/var/lib/devicemesh-bot-backup`, on once the owner makes the passphrase
  file `/etc/devicemesh-bot/backup-passphrase`) and a check every 5 minutes
  (`devicemesh-bot-health.timer`) that starts a failed bot or relay again, restarts a relay whose
  `/healthz` fails twice, warns about old backups and a full disk, and can ping an outside heartbeat
  URL. The bot unit gets memory limits for a 1 GB server (`MemoryHigh=256M`, `MemoryMax=384M`,
  `OOMScoreAdjust=-300`). Run `install-bot.sh` once more to get them.
- Releases: a CycloneDX SBOM per program (`devicemesh-agent-X.Y.Z.cdx.json`,
  `devicemesh-desktop-…`, `devicemesh-view-…`, `devicemesh-bot-…`), signed and published with the
  packages, listing the Rust crates of each program for every OS.

### Changed

- Releases: a new version on `main` is signed and published only after the `ci` run of the same
  commit passed. The release key and the release token are read only by the release jobs, through
  the GitHub environment `release`, and the jobs that run for pull requests have read-only rights.
  docs/RELEASE_REPOSITORY.md has a fix-forward runbook for a bad release.

- Mini App: new look ("Signal"). The page follows Telegram's light or dark theme even when the
  phone's setting differs, and all text now meets WCAG AA contrast (secondary text, Approve in dark
  mode and the tonal buttons did not). The filter is a segmented control with counts; status badges
  have a shape as well as a word; a device not heard from for a day shows its "seen" time in amber.
  In live mode the first list shows placeholder rows while it loads and a "Could not reach your
  bot" panel with Try again if it fails, and active devices get View and Control on their cards.
  The device sheet puts Remote desktop first, then Checks, then Power and access. The screen view
  keeps the picture clear: zoom, the hand and the monitor picker are in a dock below it, a mode
  chip says View only or Control, Telegram's header and bottom bar turn dark with it, and a note
  explains the wait when the device asks the person at it. The launch page opened from the chat
  list says where the devices are and offers Close and go to the chat.

- Linux bot service: `devicemesh-bot.service` adds more systemd sandboxing (no devices, no kernel
  or clock changes, only the address families and system calls a network service needs; systemd's
  exposure score goes from 6.1 to 2.0). A running bot gets it when `install-bot.sh` runs again; the
  bot's self-update changes only the program, not the unit. The bot-service workflow now checks that
  the bot account can still start its update helper through polkit from inside this sandbox, and
  nothing else.

### Fixed

- Mini App screen on a Mac: the hint to turn on Screen Recording and Accessibility now comes only
  when the session ended because remote desktop could not run or capture on the device. Before,
  it came after every end, also after Deny, Stop or no answer at the device.

- macOS: the agent and bot logs (`/Library/Logs/DeviceMesh/agent.log`,
  `/Library/Logs/DeviceMeshBot/bot.log`) no longer grow without a limit. The program now writes
  them itself and moves the file to `.log.1` at 1 MiB, as on Windows; each line starts with a
  millisecond time. launchd's own file (`agent.stderr.log`, `bot.stderr.log`) keeps only what comes
  before, such as a crash message. The agent package updates its LaunchDaemon by itself; on a macOS
  bot host, run `install-bot.sh` once more.

- Mini App screen: when the page closes during H.264 video, or while nothing changes on the
  screen, the bot now ends the session at once, so the device's indicator goes too.

### Security

- Linux agent service: `devicemesh-agent.service` gets the sandbox of the bot's unit (private
  devices, read-only kernel settings, only Unix, IP and netlink sockets, no namespaces, no
  writable and executable memory, the `@system-service` system call set). A new CI workflow runs
  the agent as that service and checks, inside the sandbox, the desktop helper socket, logind
  through busctl and loginctl, and the start of the update helper (audit O6).

- Windows update helpers (agent and bot): before they use their folder, the helpers now check
  that it is a real folder owned by SYSTEM or Administrators and that its access list lets no
  other account change it, instead of only trusting the installer; files from the service's
  folder are opened without following links. The setup now also makes Administrators the owner
  of that folder. An update on a device whose folder another account owns stops with a message:
  run the setup again as an administrator (audit O8).

- macOS: the agent, the bot and the commands that run as root (`devicemesh-pair`,
  `devicemesh-remote-desktop`, `devicemesh-uninstall`) now live in
  `/Library/Application Support/DeviceMesh/bin`, a folder only root may change; `/usr/local/bin`
  keeps links to them. On a Mac with Homebrew for Intel, `/usr/local/bin` belongs to the user, and
  launchd ran the programs there as root for the update helpers (audit O2). The setup refuses a
  `/Library` or `/Library/Application Support` that others may write. The `.pkg` moves an existing
  install by itself; a Mac that runs the bot needs one more run of `install-bot.sh`.

- Relay on the bot host (OWNER_STEPS 10.1): the documented `/etc/iroh-relay.toml` now sets
  `enable_metrics = false`. iroh-relay 1.7.0 otherwise serves its metrics on port 9090 of every
  address. On a relay set up before, add the line above `[tls]` and restart `iroh-relay`
  (audit O4).

- Agent (Linux, macOS): the desktop helper check runs `loginctl`, `stat`, `id` and `who` only from
  fixed system paths, only when the file is root's and not writable by others, and with an empty
  environment; it no longer looks them up in `PATH` (audit O5).

- Mini App screen: the bot's web viewer now accepts a device screen of at most 6144 × 3456
  pixels (it held up to 8192 × 8192, 256 MiB) and H.264 frames of at most 2 MiB, keeping 8 MiB,
  and it checks every video frame before it keeps it or passes it to the page: Annex B, defined
  NAL unit types, the SPS and PPS before the picture of a key frame. A device that sends anything
  else ends the session (audit O7).

- Secrets in memory are zeroed when they go away (audit N2): the device key and mail password of
  the agent, the controller keys, bot token and mail password of the bot, the pairing secret,
  the keys of sealed mail and of backups, and the backup's plain bytes. New direct dependency
  `zeroize` (Apache-2.0 OR MIT), already in the tree.

- Controller key change (ADR 0019): the change that moves a device to a new controller key now
  holds for one connection and one minute, like a command: it carries the device's session nonce
  and a validity window under the old key's signature, and the agent refuses it otherwise
  (audit N5). The bot builds it after the device's hello. An updated agent refuses a key change
  from a bot without this change; the bot updates itself, so update the bot first.

- Mail: the bot no longer reads event mail whose body is not sealed to the controller key. Every
  released agent seals its mail (ADR 0023), so the plain form was only a way to put unencrypted
  bodies in the mailbox (audit N4).

- Live Mini App (ADR 0035): the bot now serves the Mini App page itself, from files built into
  the signed program, at `https://NAME.TAILNET.ts.net/app/`, and the chat menu button opens that
  page. Before, the page that opens screen sessions came from GitHub Pages, so whoever could
  change that site, its repository or the GitHub account could open a control session on a device
  with no tap in the chat and send the picture anywhere. The endpoint now answers only its own
  origin with a page key from the menu button's address, sends a strict Content Security Policy
  header (calls to its own origin only) and no CORS header, and page data from a keyboard button
  does nothing in live mode. The GitHub Pages copy stays the page of the chat list's Open button
  and cannot act. In BotFather, leave the Main Mini App at the GitHub Pages address.

- Remote desktop: every writer of the length-prefixed desktop bodies (agent, desktop helper and
  viewer) now refuses a body over the 4 MiB message limit, as every reader already did. Before,
  the agent and the viewer checked only that the length fit in 32 bits, so a bug could send a body
  the other side drops with the whole connection.

- Windows: `install-agent.ps1` no longer picks the service account from `config.toml`, which the
  agent's own virtual account may write. A compromised agent could add `remote_desktop = true` and
  become LocalSystem, with `SeTcbPrivilege`, the next time the setup ran, which the agent's own
  update does. The account now comes from the new `-RemoteDesktop on|off` parameter, which
  `devicemesh-remote-desktop.ps1` and a pairing that turns remote desktop on pass; without it the
  service keeps the account it has. `devicemesh-pair.ps1` reads `remote_desktop` only right after it
  paired the device in the same run.

- Update helpers (agent and bot): the helper, which runs as root or SYSTEM, no longer deletes the
  `request` file in the service's own update folder after it read it. That folder belongs to the
  agent or bot account, which could put a link or, on Windows, a junction there and so have a
  system file deleted. The service starts the helper only right after it staged a new request.

- Agent: the first message of a desktop connection that is not checked yet (a viewer before its
  grant, a local process on the helper socket before the OS check) may be at most 4 KiB. Before,
  anyone who could open such a connection made the agent set aside up to 4 MiB for it and hold it
  for up to 10 seconds, 8 or 32 connections at a time.

- `devicemesh-pair` (Linux and macOS) no longer runs `chown -R` on the agent's data folder as
  root. Like `install-bot.sh` since T27, it gives the service user only root-owned folders and
  single-link files, so a hard link that a compromised agent account made to a system file (for
  example `/etc/sudoers` on macOS, which has no `protected_hardlinks`) is not handed to it.

- Live Mini App endpoint: screen requests (`screenstream`, `screeninput`, `screenstop`) now need
  `initData` of the bound owner, as threat T35 says. Before, any Telegram account that opened the
  page had `initData` signed with the bot token and only the session token stood in the way; such
  requests also used up the owner's per-minute limit. The endpoint now refuses other accounts with
  403 before it counts or serves a request.

## [0.1.17] - 2026-12-19

### Added

- Windows: the desktop helper encodes the Mini App screen as H.264 with the Media Foundation
  encoder (ADR 0034), like macOS since 0.1.16. The new crate `devicemesh-winvideo` is the helper's
  Windows video FFI. Windows without Media Foundation (the N editions) keeps tiles.

## [0.1.16] - 2026-12-19

### Added

- macOS: the desktop helper encodes the Mini App screen as H.264 with VideoToolbox (ADR 0034),
  scaled on the Mac to the page width, a key frame at least every 4 seconds and nothing while the
  screen does not change. The new crate `devicemesh-macvideo` is the helper's macOS video FFI. On
  an encoder error the stream goes back to tiles, and the bot back to JPEG patches.

- Mini App screen: H.264 video from the device, where the device encodes it (ADR 0034). The page
  asks for it where the browser has `VideoDecoder`, decodes it on the canvas, and goes back to JPEG
  patches for the same session on any decoder error or with a bot that does not know it. The bot
  passes the frames on unchanged; a page that falls behind gets the next key frame. No device
  encodes yet: macOS and Windows come next.

### Fixed

- The agent builds on Windows again under `-D warnings` (an unused variable in `keep_owner`).

## [0.1.15] - 2026-12-19

### Added

- Mini App screen: when the device drops clicks and keys because its system does not let
  devicemesh-desktop send them (macOS without Accessibility), the page says so and where to turn
  it on (ADR 0034). Needs this version of the agent and its helper on the device.
- Protocol for H.264 video from the device (ADR 0034): `ToAgent::Video`, `ToViewer::Video`,
  `ToViewer::InputBlocked` and the helper's `Features`. The agent sends the new messages only to a
  viewer that asked, so DeviceMesh Viewer and older bots see no change; it now skips control
  messages from a helper that it does not know. No encoder yet.
- Mini App screen: in control mode a zoomed picture has a hand button: on, the mouse or one finger
  drags the picture left, right, up and down instead of the device's pointer. Shift and the wheel
  move it sideways (also in view mode).

## [0.1.14] - 2026-12-19

### Added

- Mini App screen: zoom in view and control mode, up to 4 times: the −, % and + buttons (the %
  button fits the screen again), two fingers apart or together, or Ctrl and the wheel (a touchpad
  pinch). A zoomed picture moves with one finger or the mouse in view mode, with two fingers in
  control mode, and with the mouse near an edge in control mode.

### Fixed

- Mini App screen, control mode with a mouse: the page no longer hides the computer's own pointer.
- macOS: the helper opens the system's Accessibility question once per run, which also lists
  devicemesh-desktop under Accessibility, and input starts working within a second of turning it
  on, in the running session. Before, clicks were dropped without a word until a new session.

## [0.1.13] - 2026-12-19

### Added

- Setup asks how remote desktop should work: on with no question at the screen (the default), on
  with the person at the screen allowing each session, or off. Windows: the setup's new option
  "No question at the screen" (silent `/CONSENT=ask|allow`). macOS and Linux: `devicemesh-pair`
  asks, also when run again on a paired device, or takes `--remote-desktop allow|ask|off`.

## [0.1.12] - 2026-12-18

### Changed

- Mini App screen: the bot encodes the JPEG patches with `jpeg-encoder` in place of `image`, about
  3.5 times faster at the same size (ADR 0033). A whole-screen change, such as scrolling, costs the
  bot about a third of the CPU time.

## [0.1.11] - 2026-12-18

### Fixed

- Mini App screen: the bot now scales only the parts of the screen that changed, not the whole
  screen on every change (a one-tile change: about 70 ms to 0.1 ms on a 2940 × 1912 screen), and
  input no longer waits while it scales. The page asks for at most 1600 pixels across at 2× instead
  of up to 2560 at 3×, about a third of the pixels to scale, encode and send.
- Mini App screen, control mode: the page draws the pointer where it sent it, since the macOS
  capture leaves the pointer out, and a click shows as a short ring. On a Mac, a click that changes
  nothing for a few seconds shows once where to turn on Accessibility.

## [0.1.10] - 2026-12-18

### Added

- `devicemesh-agent set-mail-password` saves a new mailbox app password on a paired device, after a sign-in check, without pairing again (docs/EMAIL_INTEGRATION.md, New mailbox app password).

## [0.1.9] - 2026-12-18

### Fixed
- macOS: an upgrade of the agent package stopped the agent and left it stopped, with "Bootstrap failed: 5: Input/output error" from the package script. `launchctl bootout` returns before launchd has removed the job; the package script, `devicemesh-pair` and `install-bot.sh` now wait until the job is gone and retry the bootstrap.
- `devicemesh-agent set-relay` run as root kept the new `config.toml` as root's, so the agent service could not read it. It now keeps the file's owner. The docs give the `--config` folder of the agent service for each system.

## [0.1.8] - 2026-12-18

### Added
- A relay on the bot host (ADR 0032), so a bot on a cloud server reaches devices at home with no Tailscale on them. With an `https://` `relay_url`, `/pair` gives a `dm2-` code that carries it; the agent takes it at pairing.
- `set_relay`: the bot moves a paired device (agent 0.1.8 or newer) to its relay after the device's next answer. On the device, `devicemesh-agent set-relay URL|off` does the same by hand.
- `relay_access_listen` in the bot config: the relay's access check. Only the bot, its viewers and approved devices may use the relay.

## [0.1.7] - 2026-12-18

### Added
- Mini App: "Pair a device" first asks for the new device's system (Windows, macOS, Linux) and shows its steps, with the real commands and a Copy button. Only "Get a pairing code" asks the bot for a code; the code stays in the chat.
- Mini App: the device sheet shows the commands that turn remote desktop on, on without a question, or off, for the device's system.
- A README next to the installed programs: `C:\Program Files\DeviceMesh\README.txt`, `/usr/local/share/doc/devicemesh-agent/README.txt` (macOS) and `/usr/share/doc/devicemesh-agent/README` (Linux).
- The Mini App screen switches between the device's monitors: a picker in its top bar when the device has two or more (ADR 0031).
- The device's screen in the Mini App (ADR 0031): in live mode, View screen and Control open the screen inside the page, with touch, mouse and keyboard. No viewer app and no link.
- Pairing a new device turns remote desktop on with consent `allow`, so the screen is ready after install. Turn it off with `devicemesh-remote-desktop off` before pairing, or untick "Allow remote desktop" in the Windows installer.
- On macOS, the pair script, the bot's approval answer and the page say to turn on Screen Recording and Accessibility once.

### Changed
- The desktop helper sends up to 30 frames a second (was 15).

### Fixed
- The pairing code message gave a bare `devicemesh-pair`, which stops with a usage error on macOS and Linux. It now gives `sudo devicemesh-pair --alias NAME --mail ADDRESS --smtp HOST:PORT` with the bot's mailbox.
- The Windows setup no longer turns remote desktop on when the agent updates itself: on a paired device the "Allow remote desktop" box starts unticked, so the device keeps its own setting.
- `devicemesh-remote-desktop` on macOS and Linux no longer prints "getcwd: cannot access parent directories" lines when it is run from a home folder.

## [0.1.6] - 2026-12-17

### Changed
- Live mode: the chat shows one DeviceMesh button, the menu button. Replies take the Open DeviceMesh keyboard button off the screen; it could only send with Telegram's "Data from ..." note.
- Mini App: opened from the chat list or the bot profile, the page shows an "Open DeviceMesh in one tap" screen with an Add to Home Screen button (Telegram 8.0 and later) and where the devices are. It showed a warning box.
- Mini App: with no viewer added, the Remote desktop part of a device shows the three steps to add one, and that the device needs remote desktop turned on. It showed one small grey line.

### Fixed
- Bot self-update and Telegram polling: a failed request says why (DNS, TLS, timeout, reset or refused), not only "error sending request".
- Windows setup: the pair box on the last page has a one-line label again, and the page text says to send /pair first.

## [0.1.5] - 2026-12-16

### Fixed
- A device name with a slash, like `tabriz/macbook`, shows as typed. It showed as `tabriz?macbook`. A slash is still replaced at the start of a name, where Telegram would show it as a command.
- Mini App: a part that the page hides stays hidden. The page's own styles showed it anyway, so the "Open DeviceMesh" notice and the bot update banner stayed on screen, and the in-page Refresh and Pair a device buttons showed under Telegram's own bottom buttons (iOS, 2026-12-16).
- Mini App: opened from the chat list or the bot profile, where it can neither list devices nor act, the page shows only the notice that says how to open it in the bot chat.

## [0.1.4] - 2026-12-15

### Added

- The Mini App does what only the chat did before (ADR 0030, step 2): update the bot to the release on offer, open a view or control session on an approved device for a viewer that the owner added, end the session, list and remove viewers, and send the bot key fingerprint to the chat. Adding a viewer stays in the chat. The page asks before control, end, remove and update. Publish the bot release before the new page: an older bot refuses the new actions.

### Changed

- The chat shows only the Mini App (ADR 0030). With `miniapp_url` set, `/start` and any text that is not a command answer with one line and the Open DeviceMesh button, not the button menu. The owner's chat has no command list, and without live mode the menu button is Telegram's default. `/menu`, `/help` and the typed commands still work if the page is down. Telegram cannot open a Mini App by itself when the chat opens, so one tap on the button is still needed.

### Fixed
- The Wayland desktop helper also takes RGBx and RGBA frames from the ScreenCast stream, not only BGRx and BGRA. `xdg-desktop-portal-wlr` on a GL renderer offers only RGBx (CI run of #182), so screen sharing from such a compositor failed with "unexpected format".
- On Windows the consent dialog, the session indicator and the viewer open on a PC without a GPU driver. They draw with wgpu on Direct3D 12, which falls back to WARP (drawing on the CPU); before, they used OpenGL and failed with "egui_glow requires opengl 2.0+" (CI runner, #184). Linux (Mesa llvmpipe) and macOS already drew without a GPU. CI now opens both windows on Windows, Linux and macOS.

## [0.1.3] - 2026-12-15

### Changed

- The bot looks for a new release every 15 minutes, not every 6 hours, so a release from `main` reaches the running bot within about 15 minutes. The bot service always restarts after it stops on its own: Windows restarts it 60 s after every crash or error exit (before: twice, then not), Linux uses `Restart=always`, macOS `KeepAlive` true. Needs one more run of `install-bot` on an existing host.

## [0.1.2] - 2026-12-15

### Added

- The bot updates itself (ADR 0024, "Bot self-update"). When the newest release in `devicemesh-releases` is newer than the bot, it says "Updating the bot to X.Y.Z.", downloads its own program for its OS and CPU and the signature, checks them with the built-in release key like the agent does (exact file name in the trusted comment, no downgrade, no reinstall), and starts a new update helper that runs as root or SYSTEM. The helper checks the file again, keeps the old program, swaps in the new one and restarts the bot service; if the new bot does not poll Telegram within 5 minutes, it puts the old one back. The bot then says "Bot updated to X.Y.Z." or why it failed. On by default (`auto_update` in the bot `config.toml`); `/updatebot` and the menu button "Update the bot to X.Y.Z" update at once. An existing bot service needs one more run of `install-bot` for the helper and its start right. Not verified on a real service yet.
- Releases from `main` (ADR 0029): when a merge to `main` raises the workspace version in `Cargo.toml`, the `release` workflow builds, tests and signs every file, creates the tag `vX.Y.Z` and the release, and publishes the same files to `devicemesh-releases` with the new secret `RELEASES_TOKEN` (docs/OWNER_STEPS.md, 2.5). No hand-made tag and no hand copy; the hand scripts stay as a fallback. A push that does not change the version releases nothing. Each release now also holds the signed bot program for each OS and CPU: `devicemesh-bot-X.Y.Z-linux-x86_64`, `-linux-arm64`, `-macos-arm64`, `-macos-x86_64` and `-windows-x86_64.exe`, the names in `crates/release` (`Kind::BotLinux`, `Kind::BotMacos`, `Kind::BotWindows`).

- Display report (2026-12-15): every `Hello` of the agent carries what it knows about the device's screens: whether remote desktop is on, the graphical sessions with a desktop helper (X11, Wayland, Windows, macOS) with their monitor count and largest size, and on Linux the graphics devices in `/dev/dri` and the monitors plugged in, so a headless server says so. `/status` adds `Display: …` and `Remote desktop: on|off`. The bot keeps the newest report per device; the device page shows it with its age, the device list, `/devices` and the Mini App mark a device `screen` or `no screen`, and the device page has a Refresh button that runs `status` and redraws the page with the answer. Older agents and bots ignore the new field. No email event and no periodic check for it: it is as new as the last connection (docs/ARCHITECTURE.md, "Display information").
- Network lab: `scripts/lab/nat-lab.sh` runs a real agent behind real NAT rules in Linux network namespaces (symmetric NAT, CGNAT, UDP blocked, IPv6, a bot behind its own NAT) and dials it from the bot.
- Protocol for the remote desktop (ADR 0026, step 2): the `desktop_grant` and `desktop_stop` operations and the viewer-to-agent message format. Remote desktop in the agent, off by default (`remote_desktop` in `config.toml`): it keeps grants, checks the viewer key, runs one session at a time and relays screen and input. The helper that captures the screen is not built yet.
- Remote desktop in the bot (ADR 0026, step 6): `/viewer add CODE` adds a viewer after you compare its fingerprint and tap Yes, `/viewer` lists them, `/viewer revoke FINGERPRINT` removes one. `/desktop NAME [view|control]` sends a grant for a stored viewer and answers with a `devicemesh-view://` link that works once within 10 minutes; `control` asks first. `/desktop NAME stop` ends a session. The device menu has a Remote desktop button for view.
- `devicemesh-view`, the viewer app for the remote desktop (ADR 0026, step 5). It makes its own key and shows the add code for `/viewer add` with its fingerprint. It opens a `devicemesh-view://` link from the bot, shows the screen of the device and, in `control` mode, sends the mouse and the keys. Registering the `devicemesh-view://` scheme with the OS comes in step 7.
- Protocol for sessions and monitors (ADR 0027): the agent can list every session of the device with its monitors (`Targets`), and the viewer picks one (`Select`). The helper pipe messages are defined in `devicemesh_protocol`.
- Desktop helper pipe on Linux and macOS (ADR 0027): with `remote_desktop` on, the agent listens on `/run/devicemesh/desktop.sock` (macOS `/var/run/devicemesh/desktop.sock`). It accepts a helper only when the OS says the helper's user owns that graphical session (`loginctl` on Linux, `who` and the console owner on macOS), keeps one helper per session with its monitors, and opens a stream to it with a random nonce.
- Remote desktop: pick the session and the monitor (ADR 0027). The agent sends the viewer the sessions and monitors of the device and starts on the console session's primary monitor. The viewer has two lists in its toolbar to switch the session or the monitor during a session, also in view mode.
- `devicemesh-winsession`, the Windows-only crate for the desktop helper (ADR 0027, point 4): it creates the helper pipe that only LocalSystem can open, lists the sessions of the device, finds the session and process of a pipe client, and starts a program in a session. It holds the project's only `unsafe` code, reviewed in `docs/SECURITY_AUDIT.md`.
- `devicemesh-desktop`, the desktop helper (ADR 0026 step 4, first part; ADR 0027). It connects to the agent's helper pipe, tells the agent its session and monitors, and for each stream sends the chosen monitor as changed tiles at up to 15 frames a second and applies the mouse and keys in `control` mode. Linux uses X11; Windows and macOS use `xcap` and `enigo`. Not yet: the packages. It is a workspace member, so CI builds and tests it on Windows, macOS and Linux; `deny.toml` allows the build-time crate `target-lexicon` (`Apache-2.0 WITH LLVM-exception`) for it.
- Desktop helper pipe on Windows (ADR 0027): with `remote_desktop` on, the agent creates `\\.\pipe\devicemesh-desktop` and starts `devicemesh-desktop.exe --session N` in each session as LocalSystem. It starts a helper again with a growing wait (1 s to 60 s) when it exits, ends it when its session goes, and ends all helpers when it stops; a job object ends them also when the agent crashes. It accepts a pipe client only when it is the helper process it started for that client's own session. The session kind and user come from Windows. `devicemesh-winsession` has a new `Job` type and `spawn_in_session` takes a job.
- Remote desktop consent (ADR 0026 Decision 6, ADR 0027 Decision 8). The agent's `config.toml` has `remote_desktop_consent = "ask"` (default) or `"allow"`; no bot command changes it. With `"ask"` the helper shows "The owner wants to view this screen" or "… control this computer" with Allow and Deny before the first frame, and no answer in 30 seconds is a no; the sign-in screen is never shared. With either setting a small always-on-top window shows "Remote session" and the mode with a Stop button while a session runs. The viewer shows why a session ended: Deny, no answer, Stop at the device, or the sign-in screen needing `"allow"`.
- Release packages hold the desktop helper `devicemesh-desktop` and the viewer `devicemesh-view` (ADR 0026 step 7). Linux: both in `/usr/bin`, an XDG autostart entry that starts the helper at sign-in only while the agent's helper socket exists (remote desktop on; X11 sessions only), and a viewer menu entry that opens `devicemesh-view://` links. macOS: the helper in `/usr/local/bin` and the LaunchAgent `devicemesh.desktop`, which launchd runs only while the helper socket exists; the viewer as the app `/Applications/DeviceMesh Viewer.app`, with `devicemesh-view` in `/usr/local/bin` as a link to it. Windows: both next to the agent, `devicemesh-view://` links open the viewer, and the Start menu has DeviceMesh Viewer. Remote desktop stays off until `remote_desktop = true` is in the agent's `config.toml`. The third-party license notice has one part per program.
- macOS: `devicemesh-view://` links open the viewer (ADR 0026 step 7). The `.pkg` installs the viewer as the app DeviceMesh Viewer, which registers the scheme. macOS sends a link as an Apple Event, also to a viewer that is already open; the new macOS-only crate `devicemesh-macurl` receives it and the viewer shows the same confirm screen as for a pasted link. Its `unsafe` code is reviewed in `docs/SECURITY_AUDIT.md`.
- Install option "Allow remote desktop" (ADR 0026 step 7): `devicemesh-remote-desktop on|off [--consent ask|allow]` on Linux and macOS, `devicemesh-remote-desktop.ps1 on|off [-Consent ask|allow]` on Windows. It sets `remote_desktop` (and `remote_desktop_consent`) in the agent's `config.toml`, keeps the other lines and the file's access (Linux and macOS: the agent's account, the same mode; Windows: the data folder's ACL), and restarts a running agent; on Windows it also switches the service between LocalSystem and `NT SERVICE\DeviceMeshAgent` through `install-agent.ps1`. It works before pairing too, because pairing now keeps these two lines. The Windows setup has the unticked option "Allow remote desktop" (silent: `/REMOTEDESKTOP=1`). Remote desktop stays off and consent stays `ask` unless the owner turns them on.
- The viewer and the desktop helper's windows show the DeviceMesh icon in the title bar, the taskbar and the Dock, instead of eframe's default icon. On macOS `DeviceMesh Viewer.app` has the icon too (`DeviceMesh.icns`, made from the brand PNG in the release workflow). `devicemesh-view.exe` itself has no icon resource yet.
- `devicemesh-desktop-wayland`, the desktop helper for Wayland sessions (ADR 0028, step 2), built from the same crate with the feature `wayland` (needs `libpipewire-0.3-dev` and libclang). For each stream it asks the desktop through xdg-desktop-portal, after DeviceMesh's own consent dialog: ScreenCast for `view`, RemoteDesktop with the screens for `control`. The person at the device picks the screens in the desktop's dialog, so before a session the viewer lists one monitor, "Chosen at the device", and during it the granted screens. Frames come through PipeWire; mouse and keys go through the portal. The consent rules of ADR 0028 apply: with `ask` no portal grant is kept and a locked session is not shared (read from logind), with `allow` the desktop's grant is kept in the portal token file; Cancel in the desktop's dialog ends the session as Deny, no answer within 30 s as not answered, and a desktop without the portal for the mode with `NoPortal`. Not in the packages yet, and not tried on GNOME or KDE yet. The X11 helper `devicemesh-desktop` is unchanged and still links no PipeWire.
- Wayland helper: input can go through EIS (ADR 0028, step 7). With `DEVICEMESH_WAYLAND_INPUT=eis` in its environment and a RemoteDesktop portal of version 2 or later, `devicemesh-desktop-wayland` asks the portal for an EIS connection (`ConnectToEIS`) after the desktop's dialog and sends the mouse, wheel and keys through it with the `reis` crate (MIT, pure Rust); keys and buttons still down are released when the stream ends, and the stream ends when the desktop ends the EIS connection. Without the variable, with another value or on an older portal, input goes through the portal's `Notify*` calls as before. Not yet tried on a desktop (needs GNOME 45+).
- Linux packages (`.deb`, `.rpm`, amd64 and arm64) hold the Wayland helper `/usr/bin/devicemesh-desktop-wayland` (ADR 0028, step 5), so the autostart entry starts it in Wayland sessions. It links `libpipewire-0.3`; the packages recommend `libpipewire-0.3-0t64 | libpipewire-0.3-0` and `xdg-desktop-portal` (Fedora: `pipewire-libs`, `xdg-desktop-portal`) and do not depend on them, so a server installed with `--no-install-recommends` gets neither and only the Wayland helper cannot start. Removing the package now stops running Wayland helpers too. The license notice has a part for the Wayland helper. Not yet tested by hand on GNOME or KDE.

### Changed

- X11 desktop helper: a screen that does not change costs almost no CPU. The helper asks the X server what was drawn (the DAMAGE extension) and captures only the 64×64 tiles that were drawn on, or nothing; a whole frame still comes every 2 s in case a driver or compositor draws without reporting it, and a server without DAMAGE gets a whole frame every time as before. On a static 1920×1080 Xvfb screen the capture path went from 9.6 % to 0.4 % of one core, and with a 512×512 square changing from 12.7 % to 4.9 % (docs/TESTING.md, "Resource use after damage").
- Windows setup: the viewer's Start menu entry and the `devicemesh-view://` link handler show the DeviceMesh icon (`devicemesh.ico` next to the programs, the shortcut's icon and the scheme's `DefaultIcon`). The program files still have no icon resource.
- Remote desktop: viewer links are signed (threat T31). A `devicemesh-view://` link on a web page or in a message could make the viewer dial an attacker's endpoint that shows a fake screen and, in `control` mode, gets the keys you type. The bot now signs each link with its controller key over the device, its key, the session, the mode, the addresses, the relay, the device name and a 10-minute expiry. The viewer never dials a link by itself: it first shows the device name and the mode and waits for Connect. The first link shows the bot key, which you compare with the one `/viewer` and the link message show; the viewer then remembers it (`controller` in its config folder) and refuses links that another key signed, that were changed or that expired. After `rotate-controller-key` ends, press Forget bot key in the viewer and compare the new key.
- CI: the macOS test job and the bot service install test run on the Intel image `macos-15-intel`. GitHub's Apple silicon pool was full on 2026-12-14, and `macos-latest` jobs were cancelled before they started ("The job was not acquired"). The release workflow builds the x86_64 `.pkg` natively on `macos-15-intel` and the arm64 `.pkg` on `macos-latest`. Each macOS job has a time limit. A new workflow, `retry-unstarted`, runs the failed jobs of a `ci`, `bot-service` or `release` run again (at most two more attempts) when one of its jobs never got a runner.
- Linux agent unit: `RuntimeDirectory=devicemesh` (mode 0755), so the agent, which runs as `_devicemesh`, can make its helper socket in `/run/devicemesh`. macOS `setup.sh` makes `/var/run/devicemesh` for the same reason; `devicemesh-uninstall` removes it and the helper's LaunchAgent.
- The Linux packages recommend the X11 and xkbcommon libraries that the helper and the viewer load at run time, and suggest `libegl1` and `libgl1` (Fedora: `libglvnd-egl`, `libglvnd-glx`).
- Desktop helper pipe: each stream starts with the device's consent setting (`ToHelper::Consent`) before `Start`. The agent and the helper must be updated together.
- The viewer's message for a refused session no longer says that the person at the device can say no; that case has its own message now.
- Windows `install-agent.ps1`: with `remote_desktop = true` in `config.toml` the service runs as LocalSystem, limited to five required privileges (`SeShutdownPrivilege`, `SeChangeNotifyPrivilege`, `SeTcbPrivilege`, `SeAssignPrimaryTokenPrivilege`, `SeIncreaseQuotaPrivilege`), because the agent then starts the desktop helpers (ADR 0027). Without it the service stays `NT SERVICE\DeviceMeshAgent`. The script restarts a running service when the account changes, and copies `devicemesh-desktop.exe` when it lies next to `-Binary`.
- The agent's helper table and handshake are one module for Linux, macOS and Windows (`apps/agent/src/desktop_hub.rs`).
- CI: a newer `ci` run on the same branch or pull request cancels the older one.
- macOS: the desktop helper socket folder `/var/run/devicemesh` comes back after a restart. macOS empties `/var/run` at every boot, so the agent could not make its helper socket until `setup.sh` ran again. `setup.sh` now installs the root LaunchDaemon `devicemesh.rundir`, which makes the folder at each boot, and `devicemesh-uninstall` removes it. With `remote_desktop` on, an agent that cannot make its socket at start (on any Unix) logs it once and tries again every 2 s for 60 s instead of giving up.
- CI: a manual `desktop-measure` workflow runs the remote desktop spike on Windows, macOS and Linux (Xvfb). The spike prints an error line for a measure that fails, in place of a panic.
- Windows desktop helper: the agent starts `devicemesh-desktop.exe` with only `SeChangeNotifyPrivilege` in its token. Every other privilege the agent's LocalSystem token holds, such as `SeTcbPrivilege`, `SeAssignPrimaryTokenPrivilege` and `SeDebugPrivilege`, is removed before the helper starts and cannot be enabled again; the helper still runs as SYSTEM, so it can still reach the sign-in and lock screen. If a privilege cannot be removed, the helper is not started.
- Windows desktop helper: it follows the input desktop, so the lock screen, UAC prompts and Ctrl+Alt+Del (the secure desktop) show in the viewer instead of a black or old picture, and input reaches them. With `remote_desktop_consent = "ask"` they are never shared: when one shows, before or during a session, the session ends and the viewer says that this screen needs `"allow"`; start it again with `/desktop` once the device is back on the user's desktop. With `"allow"` they are shared, and the Stop window does not show on them. The viewer's message for this end names the lock screen and UAC prompts too.
- Desktop helper after an upgrade (ADR 0027): on Linux and macOS a helper that runs in a signed-in session no longer keeps the old program until the next sign-in. It checks its program file every 10 s; when an upgrade replaced it and no remote session runs, it exits with status 75 and starts again as the new program (Linux: the autostart script starts it again, at most five quick times in a row; macOS: launchd's `KeepAlive`). A running session is never cut for this. Windows was already right: the agent ends and starts its helpers.
- Linux desktop autostart: in a Wayland session (`XDG_SESSION_TYPE=wayland`) the autostart script now starts `/usr/bin/devicemesh-desktop-wayland`, with the same socket wait and upgrade loop as the X11 helper, when that program is installed and executable; without it a Wayland session is still skipped. The Linux packages ship that program (ADR 0028, step 5; see Added). The viewer has a message for the new end reason `NoPortal`: the Wayland desktop has no screen sharing portal for the mode (for example `control` on sway) or it did not start. The agent, the helper and the viewer should be updated together: an older viewer shows that the device sent a message it does not understand.

### Fixed
- A network outage that spans an agent restart on the same boot is no longer lost. The agent keeps the time of the first failed STUN ask in `state.json`, so when the network returns it sends one `RECOVERED` (`network_outage`) with the length from that ask; before, the new process measured a new outage from its own first failed ask and often sent nothing. After a crash the start also sends `RECOVERED` (`agent_crash`) as before. A boot during the outage gives `BOOT` only. A stored start that the clock makes impossible (after now, or before the boot) is dropped. Older `state.json` files load unchanged (docs/EMAIL_INTEGRATION.md, "Network outage and agent restarts").
- Remote desktop: the agent no longer breaks a session when viewer input arrives while a large frame from the helper is half read. It keeps partly read messages in a buffer.
- Agent and bot: a disk that was full for a moment no longer leaves a journal that stops the next start with "damaged at line N". A full disk could take the first part of a journal line; the next record then followed the broken part, so `ops.jsonl`, `outbox.jsonl` or the bot's `journal.jsonl` was damaged in the middle. A failed write is now cut back, and the record is reported as not written.
- Viewer: a `devicemesh-view://` link that arrives during a session and fails its check (changed, signed by another bot key, or expired) now says why. Before, the session screen had no place for the note, so nothing seemed to happen. A bar under the toolbar shows the note until you press Dismiss; the remote screen is drawn below it, so clicks still land where they point.

## [0.1.1] - 2026-12-14

### Changed

- `devicemesh-pair` shows its steps (mail sign-in and identity, service start, device mail) and waits for the first mail result, so a wrong password or a stopped service shows at once and not only in the agent log.
- The `/pair` message names the mailbox that the bot reads and the `devicemesh-pair` steps. The Mini App pairing banner shows when the bot last read the mailbox.

### Fixed
- Windows `devicemesh-pair.ps1` gives a removed agent data folder its service rights again before pairing, and says so when the service stops right after it starts. Before, the service could not read its identity and stopped with no log.
- `devicemesh-agent pair` signs in to the mail server first and stops with a clear message when the address or app password is wrong. Before, pairing finished and the service only logged "Mail not sent", so the bot never saw the device.
- `devicemesh-bot init` and `set-mail-password` refuse a bot token or mail password that was not pasted whole. The Windows bot install script says to paste with a right click.
- `devicemesh-bot` says that a needed variable such as `DEVICEMESH_BACKUP_PASSPHRASE` is not set or is empty, in place of a bare "set NAME".
- The Windows setup with a window ran its scripts in the 32-bit PowerShell, which looked for the program in `Program Files (x86)` and stopped with "Give -Binary". The setup now starts the 64-bit PowerShell, and the Windows scripts stop with a clear message in a 32-bit PowerShell.

## [0.1.0] - 2026-12-14

### Added

- `devicemesh-agent`: pairing, signed boot and recovery events with the device addresses by email, iroh listener for signed commands, status, uptime, network diagnostics, public IP, restart and shutdown.
- `devicemesh-agent service` for the Windows service manager, and install scripts for Windows, Linux and macOS (`scripts/install/`).
- `devicemesh-bot`: owner binding, pairing with approval, device registry from mail events, Telegram commands, Telegram Mini App actions.
- `devicemesh-bot profile`: sets the bot name, descriptions, owner command menu and photo.
- Brand assets in `assets/brand/`.
- Device key rotation (ADR 0019): `/rotatekey NAME` and the Mini App action "New key". The Device ID and the history stay.
- Controller key change (ADR 0019): `devicemesh-bot rotate-controller-key [--finish]`. Each device moves to the new key at its next command.
- Event mail is encrypted to the controller key (ADR 0023). The bot still reads plain mail from older agents.
- Encrypted bot backup and move (ADR 0022): `devicemesh-bot backup --out FILE` and `restore --from FILE`, passphrase from `DEVICEMESH_BACKUP_PASSPHRASE`.
- Button menu in the chat (ADR 0025): `/menu` and `/start` show inline buttons for every device and action. Restart, shutdown, a new key, approve and revoke ask first. No endpoint needed.
- Live Mini App, optional (ADR 0021): `api_listen` and `api_url` in the bot `config.toml`. With Tailscale Funnel, the page opens from the chat menu button too, stays open and shows answers. The bot checks the Telegram `initData` signature and the owner.
- `devicemesh-release` crate (ADR 0024): checks a release file against the release key (minisign 2 SLH-DSA or Ed25519), the signed file name and the version. No downgrade. First part of the signed self-update.
- `devicemesh-agent update-helper WORK` (ADR 0024): the update helper role, started by the OS as root or SYSTEM. It checks the requested release file again and runs the OS installer. Registered by the Linux packages (`devicemesh-update.service`, started through the polkit rule) and the macOS setup (`devicemesh.update`, started through one sudoers line). On Windows the setup registers the demand-start service `DeviceMeshUpdate`.
- Signed `Update(version)` command (ADR 0024): the agent downloads the release file and its signature for its OS and CPU from `devicemesh-releases` over HTTPS, checks them with the built-in release key, leaves them in `DATA/update` and starts the helper. An older agent cannot read the command.
- `/update NAME X.Y.Z` (ADR 0024): asks first like `/restart`, then sends the signed `Update` command. The bot waits up to 16 minutes for this answer.
- Update button in `/menu` (ADR 0024, ADR 0025): "Update to X.Y.Z" when the newest release in `devicemesh-releases` is newer than the device agent. The bot reads that version every 6 hours. The Mini App device sheet shows the same button.
- Update report (ADR 0024): after an update the bot checks the agent version quietly every few minutes and says when the device runs the new version, or that it did not within 20 minutes.
- Release public key `docs/minisign.pub` (minisign 2 SLH-DSA, key ID `CBA80A1DE11D3C70`). Agent builds now carry it, so they offer the signed update.
- `scripts/release/publish-release.ps1` and `.sh`: copy a signed release to `devicemesh-releases` by hand after checking every file with minisign 2 (owner decision of 2026-12-14).
- Update rollback (ADR 0024): the helper keeps a copy of the agent program and puts it back when the new agent does not run a command from the bot within 10 minutes.

### Changed

- The source repository is public since 2026-12-14. Docs no longer call it private; CI billing is no longer an owner step; `devicemesh-releases` stays the update source (ADR 0024, Update).
- Telegram Mini App redesign: filter tiles, device cards with the OS and last seen time, a details sheet, Telegram bottom buttons, and a note when the page was not opened from the chat button.

[Unreleased]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.27...HEAD
[0.1.27]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.26...v0.1.27
[0.1.26]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.25...v0.1.26
[0.1.25]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.24...v0.1.25
[0.1.24]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.23...v0.1.24
[0.1.23]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.22...v0.1.23
[0.1.22]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.21...v0.1.22
[0.1.21]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.20...v0.1.21
[0.1.20]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.19...v0.1.20
[0.1.19]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.18...v0.1.19
[0.1.18]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.17...v0.1.18
[0.1.17]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.16...v0.1.17
[0.1.16]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.15...v0.1.16
[0.1.15]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.14...v0.1.15
[0.1.14]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.13...v0.1.14
[0.1.13]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.12...v0.1.13
[0.1.12]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.11...v0.1.12
[0.1.11]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.10...v0.1.11
[0.1.10]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.9...v0.1.10
[0.1.9]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.8...v0.1.9
[0.1.8]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.7...v0.1.8
[0.1.7]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.6...v0.1.7
[0.1.6]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.5...v0.1.6
[0.1.5]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.4...v0.1.5
[0.1.4]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.3...v0.1.4
[0.1.3]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/tabrizgulmammadov/devicemesh/releases/tag/v0.1.0
