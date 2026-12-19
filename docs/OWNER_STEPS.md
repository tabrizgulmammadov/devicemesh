# Owner steps: open work

Everything that is still open and that the cloud workspace cannot do. It needs your accounts, your decisions or real devices and networks. State on 2026-12-14.

✅ marks a finished step. Do the parts in order: each part needs the parts before it. After each step, send the result (the output, a screenshot or "done"). The result goes into `docs/TESTING.md` and this file.

```mermaid
flowchart LR
    A[1. Decisions] --> B[2. Accounts and settings]
    B --> C[3. Bot host]
    C --> D[4. One device per OS]
    D --> E[5. Telegram checks]
    D --> F[6. Mail checks]
    D --> G[7. Commands on real devices]
    D --> H[8. Platform checks]
    D --> I[9. Network lab]
    G --> J[10. Bot move]
    B --> K[11. Later]
```

## What you need

- One computer that stays on, for the bot (Windows, Linux or macOS).
- One device of each OS: Windows, Linux (systemd), macOS. A virtual machine counts for most checks; sections 7 and 8 need real power off and boot.
- A Gmail mailbox for DeviceMesh with an app password, and a test Telegram bot from BotFather.
- For section 9: a phone hotspot (mobile networks are often carrier-grade NAT), a router where you can turn UPnP on and off, and a network with IPv6.

## 1. Decisions

Each decision only needs your answer in the chat.

1. ✅ **Self-update install rights (ADR 0024).** Decided on 2026-12-14: a separate update helper (A). Nothing to do here. Its real-device tests come to section 7 when it is built.
2. ✅ **How release files reach `devicemesh-releases`.** Decided on 2026-12-14: A, by hand. Changed on 2026-12-15 to B, by the workflow, at the owner's request (ADR 0029): a new version on `main` is released and copied without a hand step. It needs the token of step 2.5. The hand commands stay as a fallback in [RELEASE_REPOSITORY.md](RELEASE_REPOSITORY.md). The options were:
   - **A. By hand (recommended to start).** After each release: download the files of the source repository's release, then upload them: `gh release create vX.Y.Z FILES --repo tabrizgulmammadov/devicemesh-releases --title "DeviceMesh agent X.Y.Z"`. No new secret.
   - **B. By the workflow.** A fine-grained token with "Contents: Read and write" on `devicemesh-releases` only, saved as a secret in the source repository. The workflow then uploads too. One more secret to protect.

## 2. Accounts and settings

1. ✅ **GitHub Actions billing.** Done on 2026-12-14, not needed any more. CI stopped on billing from 2026-12-13 while the repository was private. The owner made it public on 2026-12-14, and standard GitHub-hosted runners are free for public repositories. Checked on 2026-12-14: `ci` on `main` is green on Windows, Linux and macOS (run 49226674737).
   - Recommended for a public repository: Settings, Actions, General, "Fork pull request workflows from outside collaborators": "Require approval for all external contributors". (Menu names not verified on your account.)
2. ✅ **`devicemesh-releases` settings.** Done on 2026-12-14; see the state in [RELEASE_REPOSITORY.md](RELEASE_REPOSITORY.md). Only Actions, collaborators and secrets cannot be checked from here. The steps, kept for reference: follow the checklist in [RELEASE_REPOSITORY.md](RELEASE_REPOSITORY.md), items 1 to 8. Also:
   - Repository page, About (gear icon): description `Signed release files of DeviceMesh for Windows, Linux and macOS. One release per version. Verify each file with minisign before you install it. No source code.` Topics: `devicemesh`, `releases`, `minisign`, `signed-releases`, `windows`, `linux`, `macos`.
   - Settings, Code security: turn on "Private vulnerability reporting". Its `SECURITY.md` points to it.
   - Check: send "done"; the settings that can be read are checked again from here.
3. ✅ **Release key.** Public key done on 2026-12-14: `docs/minisign.pub`, minisign 2 SLH-DSA, key ID `CBA80A1DE11D3C70`. The secret `MINISIGN_KEY` holds the private key of this pair, and an offline backup exists. The first pair of the same day was replaced before any release, because its private key had no backup. Follow [RELEASE_KEY.md](RELEASE_KEY.md) for your OS. Then send the content of `minisign.pub` (the public key only, never `minisign.key`). It goes into `docs/minisign.pub` and the README of `devicemesh-releases`.
4. ✅ **First release.** Done on 2026-12-14. The `release` workflow for tag `v0.1.0` was green on all 7 jobs (run 49232843210), after the Windows upgrade install fix in #96. The owner published it with `scripts/release/publish-release.ps1 0.1.0`: [devicemesh-releases v0.1.0](https://github.com/tabrizgulmammadov/devicemesh-releases/releases/tag/v0.1.0), marked latest. Checked from here: 16 files (7 packages, 7 `.minisig2`, `SHA256SUMS` and its `.minisig2`), every signature verifies with `docs/minisign.pub`, and `sha256sum -c SHA256SUMS` passes.
   - ✅ **v0.1.1** on 2026-12-14: `release` run 49269268047 green on all 7 jobs, published with `publish-release.ps1 0.1.1` as [devicemesh-releases v0.1.1](https://github.com/tabrizgulmammadov/devicemesh-releases/releases/tag/v0.1.1), now marked latest. Checked from here the same way: 16 files, every signature verifies, `sha256sum -c` passes. With two releases, the update test 7.7 can run.
5. **Token for automatic releases (ADR 0029).** Without it, a new version is still released in the source repository, but not copied to `devicemesh-releases`. GitHub labels below are from GitHub's documentation, not verified on your account.
   1. Open https://github.com/settings/personal-access-tokens/new (profile picture, Settings, Developer settings, Personal access tokens, Fine-grained tokens, Generate new token).
   2. Token name: `devicemesh-releases publish`. Resource owner: `tabrizgulmammadov`. Expiration: your choice (a shorter one is safer; when it expires, repeat steps 1 to 4 with a new token).
   3. Repository access: **Only select repositories**, then pick `tabrizgulmammadov/devicemesh-releases` and nothing else. Repository permissions: **Contents: Read and write** (GitHub adds Metadata: Read-only by itself). No other permission, no account permission. Generate token, and copy it now: GitHub shows it once.
   4. Save it as the secret `RELEASES_TOKEN` of the environment `release`: Settings, Environments, `release`, Add environment secret ([RELEASE_KEY.md](RELEASE_KEY.md), Environment `release`, step 5). Do not put it anywhere else, and never into `devicemesh-releases`. (Before 2026-12-19 this step made a repository secret; step 2.6 moves it.)
   5. Check: send "done". The next merge that raises the version in `Cargo.toml` shows "Published vX.Y.Z in tabrizgulmammadov/devicemesh-releases" in the `release` run's summary, and the release appears there with the same files as in the source repository. A warning "RELEASES_TOKEN is not set" means the secret is missing or misnamed.
6. **Release secrets only for release jobs.** Since 2026-12-19 the jobs that read `MINISIGN_KEY` and `RELEASES_TOKEN` run in the GitHub environment `release`. Limit it to `main` and `v*` tags, optionally add yourself as reviewer, move both secrets into it, check that `RELEASES_TOKEN` is fine-grained with only Contents: Read and write on `devicemesh-releases` and has an expiry, then delete the two repository secrets: [RELEASE_KEY.md](RELEASE_KEY.md), Environment `release`, steps 1 to 7. Until then releases work as before, with the repository secrets. Check: send the output of `gh secret list --repo tabrizgulmammadov/devicemesh` and `gh secret list --env release --repo tabrizgulmammadov/devicemesh` (names and dates only, no values).

## 3. Bot host

1. ✅ Build: `cargo build --release -p devicemesh-bot` (v0.1.0 and v0.1.1 have no bot program; ADR 0017). Done on 2026-12-14 on Windows. From the first release after 0.1.1 each release also holds the signed bot program for each OS and CPU (`devicemesh-bot-X.Y.Z-…`, ADR 0029); the bot's own update uses it.
2. ✅ Done on 2026-12-14: service `DeviceMeshBot` on Windows, owner bound, the bot answers. The first try stored a one-character token from a failed paste; #101 makes `init` refuse that. Install the service with the script for your OS: [TELEGRAM_INTEGRATION.md](TELEGRAM_INTEGRATION.md), Run the bot as a service. Open the printed link within 10 minutes. Check: the bot answers `/help`.
3. ✅ Done on 2026-12-14. Mini App: add `miniapp_url = "https://tabrizgulmammadov.github.io/devicemesh-miniapp/"` to the bot `config.toml` and restart the service. Check: replies show the "Open DeviceMesh" button.
4. Optional, live Mini App with Tailscale Funnel. It is off by default and the bot works fully without it. Turn it on whenever you need it: [TELEGRAM_INTEGRATION.md](TELEGRAM_INTEGRATION.md), Live Mini App with Tailscale Funnel, steps 1 to 6. Turn it off again with the last paragraph of that section.
5. ✅ Done on 2026-12-14; make a new one after each pairing or revoke (on a Linux bot host the daily timer does it once its passphrase file exists, 10.1 step 10). Backup: `devicemesh-bot backup --out FILE` with `DEVICEMESH_BACKUP_PASSPHRASE` set ([TELEGRAM_INTEGRATION.md](TELEGRAM_INTEGRATION.md), Setup by the owner). Keep the file and the passphrase in two different places, off the host.

## 4. One device per OS

Status: Windows ✅ on 2026-12-14 (`tabriz/work-pc`, from the v0.1.0 setup). macOS ✅ on 2026-12-14: the owner reports that restart and the other commands work. Linux is open.

On each OS:

1. Download the package for the OS from [devicemesh-releases](https://github.com/tabrizgulmammadov/devicemesh-releases/releases/latest) with its `.minisig2` file, and check it as its README says.
2. Install it: `.exe` on Windows, `.deb` or `.rpm` on Linux, `.pkg` on macOS. (From source instead: `cargo build --release -p devicemesh-agent`, then the script in [README.md](../README.md), Install.)
3. In the Mini App, tap Pair a device, pick the system and follow its steps (or send `/pair`). On macOS and Linux run `sudo devicemesh-pair --alias NAME --mail ADDRESS --smtp HOST:PORT`; on Windows the setup asks at the end. Paste the code. The mailbox is the bot's mailbox, with that account's app password, not your own address.
4. In Telegram, compare the fingerprint with the one the device printed, then approve.
5. Check: `/devices` shows the device as `authorized`.

## 5. Telegram checks

| # | Do | Expected |
|---|----|----------|
| 5.0 | Send `/menu`. Tap a device, then Status. Tap Restart, then Cancel. Tap Restart, wait 3 minutes, then Yes. | The list of devices shows as buttons. Status answers as a new message. Cancel goes back. The late Yes only says that the question expired. |
| 5.1 | Open the Mini App from the "Open DeviceMesh" button. Tap Refresh, Pair a device, and an action on a device. | Each action answers in the chat. The pairing code message has a "Copy code" button that copies the code. |
| 5.2 | Switch Telegram between light and dark theme. Open a device's details sheet, then press Telegram's back button. Open the page from the bot profile too. | Colors follow the theme. Back closes the sheet. From the profile, the page shows only "Open DeviceMesh inside the bot chat" (unless live mode is on). |
| 5.3 | With live mode on (3.4): open the page from the chat menu button. Run `status` on a device. | The list loads, the page stays open and shows the outcome. |
| 5.4 | Restart a device. | The restart message changes to the final result after the device starts again, and a new note arrives too. |
| 5.5 | On the bot host, block `api.telegram.org` for 10 minutes (firewall rule or a hosts file line `0.0.0.0 api.telegram.org`). Run `/status` on a device just before. Remove the block. | The bot keeps running. The replies arrive after the block ends, in order. |
| 5.6 | After the bot updates to the release with ADR 0030, close and open the bot chat. Type `/`, then any word. | Only the Open DeviceMesh button shows under the message field. No command list opens on `/`. Any word gets "Everything is in the DeviceMesh app…". `/menu` still shows the buttons. |
| 5.7 | After the bot release and the new page with ADR 0030 step 2, open the page. Open an approved device with a screen, tap View screen, then Control. Open Remote desktop viewers. | View screen sends the session link to the chat. Control asks first, then sends the link. The viewers list shows the viewers you added; "Show the bot key in the chat" sends the key fingerprint to the chat, not to the page. |

## 6. Mail checks

1. Gmail labels: on any computer with the source, set `DEVICEMESH_MAIL_PASSWORD` and run `cargo test -p devicemesh-bot --test live_imap gmail_labels -- --ignored --nocapture`. Check: Gmail shows the label `DeviceMesh/Devices/<DeviceId>` on the device's mail.
2. Sealed mail: restart a paired device's agent service. Check: in Gmail, the newest DeviceMesh mail body starts with `-----BEGIN DEVICEMESH SEALED-----`, and `/devices` shows the device seen in the last minutes.
3. Spam: after a week with all devices, search Gmail Spam for `[DeviceMesh]`. Check: no DeviceMesh mail there.

## 7. Commands on real devices

Do each line on Windows, Linux and macOS.

| # | Do | Expected |
|---|----|----------|
| 7.1 | `/status`, `/uptime`, `/netdiag`, `/publicip`, `/connect` on a device in the same LAN. | Each answers; `/connect` names a direct path. |
| 7.2 | `/restart NAME`, then tap the confirm button. | First `Executing`, then `Completed` after the device is back. |
| 7.3 | `/shutdown NAME`, confirm, then power the device on within 10 minutes. | `Executing, device offline as expected`, then `Completed`. |
| 7.4 | Windows only: `/restart NAME`, confirm, then at once run `shutdown /a` in an administrator terminal on the device. | After the deadline: `Failed`, `not_executed`. |
| 7.5 | `/rotatekey NAME`, confirm (Windows and macOS). | The reply names a new fingerprint. A later `/status` still works. |
| 7.6 | On the bot host with the service: stop it, run `devicemesh-bot rotate-controller-key --config <data folder>`, run the install script again without the binary argument, then run `/status` on each device. | Each device answers. When the last one moved, the bot says that it deleted the old key. |
| 7.7 | After the release key and the first two releases exist (section 2): install the older package, pair, then `/update NAME X.Y.Z` with the newer version and confirm. | "installing X.Y.Z", then within about 10 minutes "NAME now runs X.Y.Z." |
| 7.8 | Same start, but stop the bot service right after the "installing" answer and start it again after 12 minutes. | The helper put the old program back: `/status` shows the old version, and the helper folder holds `result` with "did not reach the bot". |
| 7.9 | Bot self-update (ADR 0024), on the bot host, once a release has the bot programs: run the install script once more (it adds the update helper), install the older bot, then send `/updatebot` (or wait for the automatic update). | "Updating the bot to X.Y.Z.", then within a minute or two "Bot updated to X.Y.Z." `/updatebot` then says there is nothing to update. |
| 7.10 | Same start, but block `api.telegram.org` on the bot host (as in 5.5) right after "Updating the bot to X.Y.Z." and remove the block after 7 minutes. | The helper put the old bot back. After the block: "Bot update to X.Y.Z failed: X.Y.Z did not answer within 5 minutes; … is back", and no new automatic try of X.Y.Z. |

## 8. Platform checks

Windows: service `DeviceMeshAgent`. Linux: unit `devicemesh-agent`, data `/var/lib/devicemesh`. macOS: `devicemesh.agent`, data `/Library/Application Support/DeviceMesh/agent`.

| # | Do | Expected |
|---|----|----------|
| 8.1 | Reboot and do not sign in. From the bot, `/status` the device. | It answers before anyone signs in. |
| 8.2 | Windows: `sc.exe qprivs DeviceMeshAgent`. macOS: `ps -o user= -p $(pgrep devicemesh-agent)`. | Windows: only `SeShutdownPrivilege` and `SeChangeNotifyPrivilege`. macOS: `_devicemesh`, not `root`. |
| 8.3 | As a normal user, try to read the secret file in the data folder. | Access denied. |
| 8.4 | Restart the agent service only, then reboot the device. | No `BOOT` event after the service restart; one after the reboot. |
| 8.5 | Windows: with Fast Startup on, shut down from the Start menu and power on. | No `BOOT` event (it counts as resume). |
| 8.6 | Run the install script again, then uninstall it. | The second run works. Uninstall removes the service and keeps the data folder. |
| 8.7 | Windows and macOS: as another service account, try to read or change the rights of the secret file. | Denied. |
| 8.8 | Sleep the device for 5 minutes, then wake it. | No `BOOT` event. Windows: if a `BOOT` event comes, send the agent log; it decides the open point in [TESTING.md](TESTING.md), Network. |
| 8.9 | macOS: measure as in [TESTING.md](TESTING.md), Resource use. | Under 20 MiB and near 0 CPU when idle. |

## 9. Network lab

| # | Setup | Do | Expected |
|---|-------|----|----------|
| 9.1 | Device and bot on one LAN, IPv4 | `/connect NAME` | Direct path. |
| 9.2 | Device with public IPv6 and the agent port open in its firewall, bot on another network | `/connect NAME` | Direct path over IPv6. |
| 9.3 | Device behind a router with UPnP or NAT-PMP on, bot elsewhere | `/connect NAME` | Direct path over the mapped port. |
| 9.4 | Device on a phone hotspot (carrier-grade NAT), relay off | `/status NAME` | `unreachable` with a reason. No crash. |
| 9.5 | Device behind symmetric NAT, relay off, then with `relay_url` set in both configs | `/connect NAME` | Without relay: `unreachable`. With relay: the reply names the relay path. |
| 9.6 | Device and bot in one Tailscale or WireGuard network, not on one LAN | `/connect NAME` | Path over the VPN address. |

## 10. Bot move

After section 7 works: on a second computer, `devicemesh-bot restore --from FILE` with the backup from 3.5. Stop the bot on the first computer for good, start it on the second, then `/status` each device. Expected: each answers with no new pairing. Never run two bots with the same token.

### 10.1 Bot on a cloud server with a relay (ADR 0032, not checked on a real server)

For a bot on a server that has no LAN or VPN with the devices, for example an Oracle Cloud Always Free instance with Ubuntu 24.04: an Ampere A1 (aarch64, bot program `devicemesh-bot-X.Y.Z-linux-arm64`) or an E2.1.Micro (x86_64, 1 GB of memory, `devicemesh-bot-X.Y.Z-linux-x86_64`). The devices need only the agent and the pairing code.

On an E2.1.Micro, add a swap file before anything else. Without swap, the kernel stops a process (it may be the bot) when the 1 GB runs out, and a Rust build such as step 3 can need more than that (not measured here). Check with `free -m` (Swap line) afterwards:
```bash
sudo fallocate -l 2G /swapfile && sudo chmod 600 /swapfile
sudo mkswap /swapfile && sudo swapon /swapfile
echo '/swapfile none swap sw 0 0' | sudo tee -a /etc/fstab
```

1. **Ports.** In the cloud firewall (Oracle: Security List of the subnet) allow in TCP 80, TCP 443 and UDP 7842. On the server:
   ```bash
   sudo iptables -I INPUT 6 -p tcp -m multiport --dports 80,443 -j ACCEPT
   sudo iptables -I INPUT 6 -p udp --dport 7842 -j ACCEPT
   sudo netfilter-persistent save
   ```
2. **Name.** A DNS `A` record, for example `relay.example.org`, to the server's public IPv4. Let's Encrypt needs it. With no domain, `A-B-C-D.nip.io` for the IP `A.B.C.D` resolves to it, and nip.io says Let's Encrypt issues certificates for such names.
3. **Relay binary.** The same version as the bot's iroh (1.7.0):
   ```bash
   sudo apt install -y build-essential pkg-config
   curl https://sh.rustup.rs -sSf | sh -s -- -y && . "$HOME/.cargo/env"
   # -j 1 on a 1 GB instance: one compiler at a time, so the build fits with the swap file.
   cargo install iroh-relay --version 1.7.0 --features server --locked -j 1
   sudo install -m 0755 ~/.cargo/bin/iroh-relay /usr/local/bin/iroh-relay
   ```
4. **Relay config** `/etc/iroh-relay.toml` (replace the host name and the mail):
   ```toml
   enable_relay = true
   enable_quic_addr_discovery = true
   # iroh-relay 1.7.0 built with --features server serves Prometheus metrics by default on port 9090
   # of every address (http_bind_addr's address, default [::]). Off: nobody else sees connection counts.
   enable_metrics = false

   [tls]
   hostname = "relay.example.org"
   cert_mode = "LetsEncrypt"
   contact = "you@example.org"
   cert_dir = "/var/lib/iroh-relay/certs"

   [access.http]
   url = "http://127.0.0.1:8789/relay-access"
   ```
5. **Relay service** `/etc/systemd/system/iroh-relay.service`:
   ```ini
   [Unit]
   Description=iroh relay for DeviceMesh
   After=network-online.target devicemesh-bot.service
   Wants=network-online.target

   [Service]
   ExecStart=/usr/local/bin/iroh-relay --config-path /etc/iroh-relay.toml
   DynamicUser=yes
   StateDirectory=iroh-relay
   AmbientCapabilities=CAP_NET_BIND_SERVICE
   CapabilityBoundingSet=CAP_NET_BIND_SERVICE
   NoNewPrivileges=yes
   Restart=on-failure

   [Install]
   WantedBy=multi-user.target
   ```
   Then `sudo systemctl daemon-reload && sudo systemctl enable --now iroh-relay`. Check: `curl -sI https://relay.example.org/` answers over HTTPS, and `sudo ss -ltnp | grep 9090` prints nothing (no metrics port). A relay set up before 2026-12-19: add `enable_metrics = false` above `[tls]` in `/etc/iroh-relay.toml`, then `sudo systemctl restart iroh-relay`.
6. **Bot.** Install the bot as in section 3 (`install-bot.sh`), or move it as in section 10 with `restore`. Add two lines to `/var/lib/devicemesh-bot/config.toml`, then `sudo systemctl restart devicemesh-bot`:
   ```toml
   relay_url = "https://relay.example.org/"
   relay_access_listen = "127.0.0.1:8789"
   ```
   Never publish port 8789 with Funnel or the cloud firewall.
7. **Devices that already exist.** Do this before the move, while the old bot still reaches them. The relay's `access.http` check asks the bot on the server, so leave the `[access.http]` part out of `/etc/iroh-relay.toml` until the move. Put only `relay_url` in the old bot's config, restart it, then `/status` each device. Each agent 0.1.8 or newer gets the relay and binds again. A device that was off, or one the moved bot cannot reach: run `set-relay` on it with the agent service folder, as [TELEGRAM_INTEGRATION.md](TELEGRAM_INTEGRATION.md), Relay on the bot host, says. After the move, add `relay_access_listen` to the bot config and `[access.http]` to the relay config, and restart both.
8. **New devices.** `/pair` gives a `dm2-` code. `devicemesh-agent pair dm2-...` on the device is the whole setup.
9. **Check.** From a phone hotspot (no LAN, no VPN): `/status NAME` answers. Expected in `/connect NAME`: the relay path.
10. **Backups and monitoring (2026-12-19).** Run `install-bot.sh` once more if the bot was installed before this date: it adds memory limits for this 1 GB server, a daily backup timer and a check every 5 minutes ([TELEGRAM_INTEGRATION.md](TELEGRAM_INTEGRATION.md), Backups on Linux and Health checks on Linux).
    1. Make the backup passphrase file and the first backup, with the commands in Backups on Linux. Keep a second copy of the passphrase in your password manager.
    2. Off-site copy: after each pairing or revoke, and at least each month, copy the newest `/var/lib/devicemesh-bot-backup/bot-*.dmbk` off the server (your computer or a cloud drive; the file is encrypted). Never store the passphrase next to it.
    3. Outside monitoring: at an uptime service of your choice, add an HTTPS check of `https://relay.example.org/healthz` (expects HTTP 200 and `"status":"ok"`), and a heartbeat check that alerts when no ping came for 15 minutes. Put its ping URL into `/etc/devicemesh-bot/health.env` as `HEARTBEAT_URL=...` (`sudo sh -c 'umask 077; cat > /etc/devicemesh-bot/health.env'`). The host check pings it only after a good run, so a stopped server, a failed bot or a broken relay all alert.
    4. Check: `systemctl list-timers 'devicemesh-bot-*'` lists both timers; `journalctl -u devicemesh-bot-health -n 3` ends with "All checks passed."; the monitoring service shows both checks up.

Oracle can take back an Always Free instance that stays under 20 % CPU, network and memory for 7 days. A bot and a relay alone use little, so watch for a mail from Oracle about an idle instance. (Not checked: whether a Pay As You Go upgrade stops this; read Oracle's Always Free page first.)

## 11. Later

1. **External security review** (ROADMAP Phase 5). Choose a reviewer. Give them [THREAT_MODEL.md](THREAT_MODEL.md), [SECURITY.md](SECURITY.md) and read access to the source.
2. **Windows code signing.** SignPath Foundation is free only for a public source repository with a first release (ADR 0017). The source repository is public and the first release exists since 2026-12-14, so you can apply now.
3. **Remote desktop** (ROADMAP Phase 4). It starts only after your separate approval.
