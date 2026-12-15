# 0024. Signed self-update with rollback

- Status: Accepted (2026-12-14). Proposed 2026-12-13. Update source chosen by the owner on 2026-12-14: B, a separate public release repository ("Public repo yaradib eslinde hazir executable numunelerini ve ferqli versiyalarini saxliya bilerik. En yaxsidi public repo daxilinden olsun."). Install rights chosen on 2026-12-14: a separate update helper ("1-cini yeni ayrica yenileme komekcisi olsun."). The release public key exists since 2026-12-14; it still waits for the first releases. The source repository became public on 2026-12-14 ("Mənbə repo public olsun"); the decision stands, see Update below.
- Date: 2026-12-13
- Related: ADR 0007 (least privilege), ADR 0010 (release integrity, "Automatic update in MVP: Rejected"), ADR 0017 (release packages), ROADMAP Phase 5

## Context

Today the owner updates each device by hand with the package for its OS (ADR 0017). ROADMAP Phase 5 asks for a signed self-update with rollback.

Facts, checked 2026-12-13:

- The repository is private (GitHub API, `private: true`). A device cannot download a GitHub release asset of a private repository without a GitHub token. Putting a token on every device is not acceptable (T3).
- The release public key is in `docs/minisign.pub` since 2026-12-14 (minisign 2 SLH-DSA, key ID `CBA80A1DE11D3C70`). The owner set the `MINISIGN_KEY` secret the same day. A first pair (`2F194E7F5579B1F0`) was replaced before any release, because its private key had no offline copy. No release has been made, because CI stops on billing.
- `minisign-verify` 0.3.2 (2026-12-10, MIT, no dependencies, by the minisign author) verifies minisign signatures (crates.io, read 2026-12-13).
- The agent runs as a service on three OSes (ADR 0016). Each replaces a running program differently: Windows can rename a running `.exe` but not delete it; systemd and launchd restart a service that exits.

## Proposal

Two sources are possible. The owner picks one.

| | A. The bot pushes the update | B. Devices download it |
|-|-|-|
| Where the file comes from | The owner puts the signed release files on the controller host once | A public HTTPS place: GitHub Releases of a public repository, or another host |
| Network | The existing signed QUIC connection (ADR 0006) | A new outbound HTTPS call from every device |
| Repository | Can stay private | Must be public, or a second public release repository |
| New code | A new operation `Update` with a chunked file transfer | An HTTPS client in the agent and an update check |
| Recommended | Yes: no new third party, no new network path, fits "No custom backend" | No |

The parts that are the same for both:

1. The release key's public key is built into the agent (`docs/minisign.pub` at build time). Without it the agent has no update operation.
2. The agent verifies the minisign signature of the file before it writes anything, and accepts only a higher version than its own (no downgrade). The trusted comment carries the file name (minisign default, checked with minisign 2.0.1 on 2026-12-14), and the name carries the version and the target (crate `devicemesh-release`).
3. The owner starts an update from the bot (`/update NAME`, Mini App action, warning and confirm as for restart, ADR 0018). A signed controller command is still required (ADR 0006); the release signature is a second, separate check.
4. The agent keeps the old program as `devicemesh-agent.old`, puts the new one in place and exits; the service manager starts the new one.
5. Rollback: the new agent must reach the bot (a `Hello` with its new version) within 10 minutes. A small start check in the old program's place (or the service's own restart limit) puts `.old` back after three failed starts. The bot reports the version after the update, or the rollback.
6. The same for the bot later, with a manual step only: the bot cannot restart its own host safely without the owner. Replaced on 2026-12-15 by the owner's request for an automatic bot update, which restarts only the bot service, not the host: see "Bot self-update" below.

## Owner decision, 2026-12-14

Source B with a separate public repository, `devicemesh-releases`. The source repository stayed private at the time of this decision; it is public since 2026-12-14 (see Update). The release repository holds only the signed release files and `SHA256SUMS`, one GitHub release per version, so older versions stay available for a rollback.

- A device reads the newest release from the public repository over HTTPS and downloads the file for its OS and CPU. The host is not trusted: only the minisign signature with the built-in release key decides.
- The owner creates the repository, because this session cannot create one (GitHub API 403, 2026-12-14). Settings and checks: docs/RELEASE_REPOSITORY.md. Not checked yet: who builds and uploads the files while CI in the private repository is stopped by billing.

## Owner decision, 2026-12-14: a separate update helper

The agent runs with no rights (ADR 0007), so it cannot replace its own program or run an installer. The owner chose a separate update helper ("1-cini yeni ayrica yenileme komekcisi olsun."). This replaces steps 4 and 5 above where they differ.

```mermaid
sequenceDiagram
    participant B as Bot
    participant A as Agent (no rights)
    participant R as devicemesh-releases (not trusted)
    participant H as Update helper (root / SYSTEM)
    B->>A: signed command Update(version)
    A->>R: HTTPS download: installer + signature
    A->>A: verify signature, version, target
    A->>A: write both files to the update folder
    A->>H: start the helper (fixed OS command)
    H->>H: copy to its own folder, verify again with its own key file
    H->>H: run the OS installer
    Note over A: the service manager starts the new agent
    A->>B: Hello with the new version
```

1. **Helper.** `devicemesh-agent --config DATA update-helper WORK`, the same root-owned program file in a second role, so the package and the release workflow stay as they are. It has no network and no input but two folders: the agent's update folder `DATA/update` and its own folder `WORK`. It runs as root (Linux, macOS) or SYSTEM (Windows), only when the OS starts it.
2. **Trust.** The helper does not trust the agent. It reads only a version line from the update folder, builds the file name for its own OS and CPU itself, reads that file and its signature (regular files only, size-limited), checks them with the release key built into its own program file (from `docs/minisign.pub` at build time; the program file is root's, like a separate key file would be), and installs the checked copy from `WORK/files`, which only it can write. The outcome goes to `WORK/result`; the helper never writes into the agent's folder. A compromised agent can start the helper, but it cannot make the helper install a file the release key did not sign, an older version or a file for another target.
3. **Start right.** The agent can only start the helper, the same way it asks for a restart today:
   - Linux: a oneshot unit `devicemesh-update.service` in the `.deb` and `.rpm`, with `StateDirectory=devicemesh-update` as `WORK`; the polkit rule allows `_devicemesh` to start that one unit (details `unit` and `verb`, which systemd passes to JavaScript polkit rules; systemd-devel, 2019-09).
   - Windows: a demand-start service `DeviceMeshUpdate` running as SYSTEM, with `WORK` = `%ProgramData%\DeviceMesh\update` (SYSTEM and Administrators only, the agent may read). Its security descriptor lets the agent's service SID start it and read its state (RP, LC), nothing else. It runs from its own copy `devicemesh-update.exe`, because the setup must replace `devicemesh-agent.exe` while the helper runs; a running copy is moved aside, not overwritten. When the install is done, the helper asks the SCM to stop it, so the SCM sees a clean stop.
   - macOS: a launchd daemon `devicemesh.update` that `setup.sh` writes and loads, never unloads (the `.pkg` postinstall runs `setup.sh` while the helper installs); one sudoers line allows `launchctl kickstart system/devicemesh.update`. Its log is in `WORK`, not in the agent's log folder.
4. **Install.** The helper runs the OS installer for the signed file: `dpkg -i` or `rpm -U` (Linux), `installer -pkg FILE -target /` (macOS), the NSIS setup with `/S` (Windows). The installer restarts the agent service, as a manual update does.
5. **Rollback.** The helper copies the current agent program before it installs. If the new agent does not send `Hello` with the new version within 10 minutes, or the service fails three starts, the helper puts the copy back and the bot reports the rollback. Real-device tests decide the exact trigger per OS (docs/OWNER_STEPS.md).
6. **Rejected:** the agent owns its program file. A compromised agent could then stay after a reboot and after a manual reinstall.

Agent side, built 2026-12-14: the command is `Update(X.Y.Z)` (JSON `{"update": "X.Y.Z"}`), so an older agent cannot parse it and closes the connection, as with `RotateKey`. The agent refuses a version that is not newer, finds its package kind and the file name, downloads the file and its signature from `https://github.com/tabrizgulmammadov/devicemesh-releases/releases/download/vX.Y.Z/` (HTTPS only, also after GitHub's redirect; file at most 512 MiB, signature at most 64 KiB), checks them with `accept`, writes them to `DATA/update` with the `request` line last, and starts the helper (`systemctl start --no-block devicemesh-update.service`, `sudo -n launchctl kickstart system/devicemesh.update`, `sc.exe start DeviceMeshUpdate`). Its result is `completed` with "installing X.Y.Z", sent before the installer stops the agent. One update at a time. The bot command is `/update NAME X.Y.Z` with a confirm that carries the version; its dial waits up to 16 minutes (docs/TELEGRAM_INTEGRATION.md). The `/menu` button "Update to X.Y.Z" uses the newest release that the bot reads every 15 minutes from the `releases/latest` redirect; it is only a hint, the signature still decides. The Mini App gets the same offer as `u` in its snapshot and sends the version with the action. Report, built 2026-12-14: after a `completed` answer, or a dial that sent `Update` and got no result (the installer may have stopped the agent first), the bot dials a quiet `uptime` about every 3 minutes and reads the version in `Hello`. When the device runs the new version, it says "NAME now runs X.Y.Z." once. A failed check says nothing. After 20 minutes without the new version, it says so with the version the device last reported. These checks are in memory: a bot restart drops them, and the next answer of the device still shows its version. Rollback, built 2026-12-14: before the installer, the helper copies the agent program (`/usr/bin/devicemesh-agent`, `/usr/local/bin/devicemesh-agent`, or `devicemesh-agent.exe` next to its own copy on Windows) to `WORK/agent.old`. The agent writes its version to `DATA/update/confirmed` when it accepts its first controller command after a start; a new download deletes that file. The helper waits up to 10 minutes for the new version there. Without it, it puts the copy back with one rename (on Windows after `sc.exe stop DeviceMeshAgent`, trying again for a minute) and restarts the agent (`systemctl reset-failed` and `restart devicemesh-agent.service`, `launchctl kickstart -k system/devicemesh.agent`, `sc.exe start DeviceMeshAgent`). Its result then says that the new version did not reach the bot. One wait covers both triggers of step 5: an agent that fails to start never accepts a command. The package database still names the new version after a rollback; the next update replaces the program anyway. The bot's note after 20 minutes says that such an agent is rolled back. The file `confirmed` is only a signal to keep the new program: an agent that writes it can only stop a rollback of itself.

Build order, one small pull request each: release signature check (a crate shared by the agent and the helper), the helper, its start rights in the install scripts and packages, the agent download and `Update` operation, the bot `/update NAME` with confirm, then rollback and the report.

## Bot self-update, built 2026-12-15

Owner's request (2026-12-15): when a change reaches `main`, a release is published, and the running bot moves to the new version by itself. Each release carries the plain bot program per target, `devicemesh-bot-X.Y.Z-linux-x86_64`, `-linux-arm64`, `-macos-arm64`, `-macos-x86_64` and `-windows-x86_64.exe`, each with `.minisig2` (or `.minisig`), plus `SHA256SUMS`; the release workflow change for these files is separate work. The file name logic is in the bot (`apps/telegram-bot/src/selfupdate.rs`, `asset_name`); `devicemesh-release` got `accept_named`, the check of `accept` for a name the caller builds.

The design follows the agent's helper, because the bot account cannot write its program either:

1. **Trigger.** The bot reads the newest release at start and every 15 minutes (6 hours until 2026-12-15). With `auto_update = true` in `config.toml` (default) it updates by itself, once per version and run, and never to a version the helper rolled back. `/updatebot` and the menu button "Update the bot to X.Y.Z" start it at once.
2. **Bot side.** "Updating the bot to X.Y.Z." to the owner, then the download over HTTPS, the check with the built-in release key (`accept_named`: signature, exact file name in the trusted comment, newer version), and the files with a `request` line last in `DATA/update`. Only the installed service updates itself (its data folder is the install script's). Then it starts the helper: `systemctl start --no-block devicemesh-bot-update.service`, `sudo -n launchctl kickstart system/devicemesh.bot.update`, `sc.exe start DeviceMeshBotUpdate`.
3. **Helper.** `devicemesh-bot --config DATA update-helper WORK`, the same program file, as root or SYSTEM. It trusts nothing in `DATA/update`: version line only, its own file name, regular files only, a copy in `WORK/files`, a second check. It keeps the program as `WORK/bot.old`, puts the copy in place of `/usr/local/bin/devicemesh-bot` or `devicemesh-bot.exe` with one rename, and restarts the bot service. On Windows it stops the service first and runs from its own copy `devicemesh-bot-update.exe`, refreshed after each kept update.
4. **Rollback.** The new bot writes its version to `DATA/update/confirmed` after its first good Telegram poll. Without it within 5 minutes, or when the swap or the restart fails, the helper puts `bot.old` back and restarts the service. A bot needs no device to answer, so 5 minutes is enough; the agent's 10 minutes wait for the bot's checks.
5. **Report.** The helper writes `WORK/result` (`installed X.Y.Z MS` or `failed X.Y.Z MS REASON`). The running bot reads it every few seconds and tells the owner once: "Bot updated to X.Y.Z." or "Bot update to X.Y.Z failed: …". The line it told is kept in `DATA/self-update-reported`, so a restart does not repeat it.
6. **Start rights,** in the install scripts, which an existing install must run once more: Linux the unit, its folder (root, 0755) and the polkit rule `50-devicemesh-bot.rules` for the user `devicemesh-bot`, start only; macOS the daemon `devicemesh.bot.update`, its folder and `/etc/sudoers.d/devicemesh-bot` with one line; Windows the service `DeviceMeshBotUpdate` as LocalSystem, `(A;;RPLC;;;<bot service SID>)` in its security descriptor, and its folder with read access for the bot. Threat T34.

Not verified: the swap, the restart and the rollback through a real service on each OS; that systemctl reaches polkit from the hardened bot unit (`NoNewPrivileges`, `ProtectSystem=strict`; the agent unit does the same); that the virtual account `NT SERVICE\DeviceMeshBot` may start the helper service; the macOS paths (no macOS SDK on the build host, so not compiled for macOS here).

## Consequences

- The release key becomes as important as the controller key for every device: whoever has it and a controller command can run code on every device. It stays offline or in the CI secret only (ADR 0017).
- Each OS needs real-device tests of the swap and the rollback before this ships. They cannot run in the cloud build host.
- Until this is accepted and built, updates stay manual with the packages.

## Open items for the owner

1. Make the release key (docs/DEVELOPMENT.md, Release), so the agent and the helper can carry it. Done 2026-12-14: `docs/minisign.pub`.
2. Who builds and uploads the release files while CI is stopped by billing (docs/OWNER_STEPS.md, 1.2). Decided 2026-12-14: A, by hand ("Əl ilə"). The workflow in the private repository builds and signs; the owner uploads (docs/RELEASE_REPOSITORY.md, Publish a release by hand). Changed on 2026-12-15 by ADR 0029: the workflow publishes a new version on `main` to `devicemesh-releases` itself.

## Update 2026-12-14: source repository public

The owner made `tabrizgulmammadov/devicemesh` public. Option A (releases in the source repository) would now work without a token. Source B stays: the release repository holds only signed files, a device never reads the source repository, and docs, scripts and the agent already use `devicemesh-releases`. The facts above that say "private" describe 2026-12-13.

## Update 2026-12-15: release from main and the bot's own update

ADR 0029: a new workspace version on `main` is released and copied to `devicemesh-releases` by the workflow, and each release holds the signed bot programs. The bot updates its own program without a hand step, which replaces point 6 above for the bot program. Agents still update only through the owner's Update.
