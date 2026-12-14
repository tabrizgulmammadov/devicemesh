# Changelog

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Versions follow [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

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

### Changed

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

### Fixed

- Remote desktop: the agent no longer breaks a session when viewer input arrives while a large frame from the helper is half read. It keeps partly read messages in a buffer.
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

[Unreleased]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.1...HEAD
[0.1.1]: https://github.com/tabrizgulmammadov/devicemesh/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/tabrizgulmammadov/devicemesh/releases/tag/v0.1.0
