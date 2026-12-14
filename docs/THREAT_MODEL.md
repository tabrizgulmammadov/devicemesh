# Threat model

Status: Phase 1. Mitigations describe the design in `docs/adr/`. `memory.md` lists what is implemented.

## Assets

| Asset | Where it is | Why it matters |
|-------|-------------|----------------|
| Controller key | Bot secret file, controller host | Signs commands to all devices |
| Device keys | Agent secret file, one per device | Signs events and results of one device |
| Mailbox app password | Each agent, and the bot | Full mailbox access (Gmail) |
| Bot token | Bot secret file | Control of the Telegram bot |
| Owner Telegram account | Owner's phone and clients | Sends commands through the bot |
| Device addresses and status | Mailbox, bot registry | Location and reachability data |
| Power to restart and shut down | Each agent | Availability of each device |

## Trust boundaries

```mermaid
flowchart LR
    subgraph Untrusted
      TG[Telegram cloud]
      MP[Mail provider]
      NET[Internet, NAT, relay]
      TS[Tailscale Funnel<br/>optional, ADR 0021]
    end
    subgraph ControllerHost[Controller host]
      BOT[devicemesh-bot]
    end
    subgraph Device[Each device]
      AG[devicemesh-agent<br/>low privilege]
      OS[OS power API<br/>polkit / SeShutdown / sudoers]
    end
    TG -- updates --> BOT
    TS -- "HTTP to 127.0.0.1, live Mini App" --> BOT
    MP -- IMAP --> BOT
    BOT -- iroh QUIC --> NET --> AG
    AG -- SMTP --> MP
    AG -- restart, shutdown only --> OS
```

## Threats

Likelihood: L (needs a rare skill or rare access), M (plausible for a targeted attacker), H (expected to happen).

| ID | Threat | Attack scenario | Impact | Likelihood | Mitigation | Residual risk |
|----|--------|-----------------|--------|------------|------------|---------------|
| T1 | Compromised Telegram account | Attacker takes the owner's Telegram session and sends `/restart` or `/shutdown` through the bot | Restart and shutdown of devices. Status data leak. Rogue device approval. | M | Bot accepts only the bound user ID. Confirm step for power operations: a chat button with the full `DeviceId`, valid 2 minutes, one use. The button menu (ADR 0025) asks the same way, also before approve and revoke, and acts only on presses from the owner in the private chat. Only fixed MVP operations exist. Pairing a rogue device also needs the owner's approval after the fingerprint comparison (T11). Audit journal on the controller host. | High while the account is compromised. Owner must secure Telegram (2FA password) and can stop the bot locally. |
| T2 | Compromised mailbox | Attacker gets the app password from a device or the provider | Reads device addresses. Deletes or delays events. Sends mail. | M | Events are signed per device and the body is encrypted to the controller key (ADR 0023). Bot ignores unsigned, unknown-key and revoked-key mail. Dedicated mailbox. Commands never use email. | Subject and headers show device ID, event type and alias; the body is sealed to the controller key since ADR 0023 (agents built before it send plain bodies). Events can be deleted, so the registry can be stale. Mailbox labels are a view only: the attacker can set or remove them. |
| T3 | Compromised device | Malware with admin rights on one managed device | Device key and mailbox password stolen. | M | Keys are per device. Revoke that device. Other devices keep their keys. The controller key is not on agents. | The mailbox password must be rotated on all other devices. |
| T4 | Stolen device identity | Copy of a device's secret file used on another machine | Forged events from that device. Commands to the copy only if the controller dials it. | L | Revoke. File mode 0600 on Linux and macOS. On Windows, the directory ACL from the installer (ADR 0007). DPAPI (ADR 0007) is not built yet. | Root, an administrator or a disk image can copy the key, on Windows too until DPAPI is built. Disk encryption reduces this. |
| T5 | Forged event | Attacker sends mail with DeviceMesh headers and subject | Wrong IP or status in the registry | H | Signature check with the key from the registry. A header that names another device than the signed event gives the owner a security note; the signed event stands, because only that device's key signed it. | None for forgery. Spam volume can cost IMAP bandwidth. |
| T6 | Replayed command | Attacker records a command and sends it again | Second restart | L | Session nonce, 60-second expiry, command ID journal, iroh peer authentication. | Very low. |
| T7 | Malicious or delayed email | Attacker or provider delays an old `IP_CHANGED` event | Old IP overwrites new IP | M | Per-field sequence numbers. Older `seq` never overwrites newer state. Event ID deduplication. | Delayed events make state stale, not wrong. |
| T8 | Mail provider compromise | Provider reads or changes mail | Same as T2, at scale | L | Same as T2. | Provider sees addresses and event times. |
| T9 | P2P interception | Man in the middle on the network or a relay | Read or change commands | L | QUIC with TLS 1.3, peer keys pinned on both sides. Relay forwards ciphertext only. | Traffic metadata (timing, size, IPs) visible. |
| T10 | NAT traversal abuse | Attacker uses the open UDP port or port mapping to scan or flood the agent | Exposure of a listener, CPU use | M | Agent accepts only the pinned controller key: after the QUIC handshake it closes any other key before it sends anything (`node.rs` `session`). At most `MAX_CONNECTIONS` (8) connections in handshake or open at one time, and at most `MAX_PER_SOURCE` (4) from one source: the IP address, or the peer key that the relay reports. More are refused (`serve`, tested). Port mapping can be turned off. | The UDP port is visible to scanners. A flood from one address leaves 4 slots free. The source IP is not validated before the handshake, so spoofed packets count against the spoofed address. A flood from many addresses or many relay keys can still fill the 8 slots and delay the owner's command. No limit on the connection rate over time. |
| T11 | Unauthorized pairing | Attacker sends `PAIR_REQUEST` mail | Rogue device in the registry | M | One-time secret from the owner's chat, MAC, 10-minute expiry, single use, owner approval with fingerprint comparison. The secret stays in bot memory only; a bot restart closes all open codes. The bot checks the expiry after the MAC and shows a refused request to the owner only if its MAC is correct, once per code, so pairing spam does not reach the chat. | An attacker with the owner's Telegram (T1) can pair a machine of their own: mail to the mailbox needs no app password, because any sender can mail it (security audit M3). The bot reads only mail whose `From` is the mailbox; `From` can be forged. It can report only about itself and receives only commands for its own `DeviceId`. |
| T11a | Cross-device forgery by a paired device | A paired device signs an event or a result that names another `DeviceId` | Wrong state for another device | M | The bot requires `registry[body.device_id].key == signer` (SECURITY.md). | None if the check is implemented. Covered by a required test. |
| T12 | Device name collision | Two devices named `LAPTOP`, owner targets the wrong one | Restart of the wrong device | H | Aliases are display text. Collision shows a selection list with `DeviceId` prefix, OS and last seen. Confirm step shows the resolved `DeviceId`. | Owner error is still possible. |
| T13 | Local credential theft | A local user reads the agent secret or config | Mailbox and device key leak | M | Secret file readable only by the service account (ACL or 0600). No secrets in `config.toml` or logs. | Administrators and root can read it. |
| T14 | Privilege escalation through the agent | Bug in email, Telegram or network parsing code | Attacker runs code as the agent | L | Agent has low privilege, systemd hardening, no shell calls, size limits, no `unwrap` on input. Remote input selects only a fixed operation. | Attacker gets the agent account and the power operations. |
| T15 | Malicious update | Attacker replaces a release file or the GitHub release | Code execution on every device | L | minisign signatures, artifact attestations. Self-update (ADR 0024): the agent and, again, the root update helper accept only a file the release key signed under the exact name for that device and a higher version; the helper copies it into its own folder before it installs. | Owner can install an unsigned file by mistake. The minisign key is a GitHub Actions secret (ADR 0017): control of the repository or a workflow can sign a malicious file; the attestation names the workflow run. No OS code signing in the MVP, so SmartScreen and Gatekeeper warn on every release. |
| T16 | Dependency compromise | A crate release with malicious code | Code execution on every device | L | `cargo deny`, `cargo audit`, committed `Cargo.lock`, small dependency list, review of updates. | Supply chain attacks that are not yet known. |
| T17 | Denial of service | Flood of mail, Telegram spam, UDP flood, send budget used up by a boot loop | No events or commands | M | Ignore non-owner Telegram updates. Agent send budget. Outbox coalescing. Connection rate limits. | A flood of the mailbox can hide real events until it stops. |
| T18 | Telegram or email outage | Provider is down | No control, or no events | M | Agents keep events in the outbox and retry with backoff. Commands work without email. Bot status shows the outage. | No remote control while Telegram is down. |
| T19 | Controller host compromise | Malware on the controller host | Controller key and bot token stolen. Commands to all devices. | L | Run the bot on a trusted, updated host. Secret file protection. Controller key rotation (ADR 0019; it does not help once the key is stolen). | Full control of all devices until the owner re-pairs them. This is the most valuable target. |
| T21 | Bot token theft | Attacker reads the bot token from the controller host, a backup or a log | Attacker polls updates and gets the owner's requests and pairing codes (a code message is deleted after use or expiry, but a poller that runs at the same time sees it). Can send messages as the bot. Cannot sign commands. | L | Token only in the bot secret file, never logged. A second poller makes Telegram answer `409 Conflict` or hide updates. The bot only logs the error and retries; it does not alert the owner (not built). Owner revokes the token with BotFather `/token`. | A stolen pairing code plus the mailbox password allows a rogue pairing (T11). |
| T22 | Leaked start link | Someone sees the `init` or `rebind-owner` link (terminal scrollback, screen share, Telegram servers see the `/start` payload) and opens it first | That account becomes the owner (T1) | L | Link works once and for 10 minutes. Only a SHA-256 of the token is stored. The bot prints the bound numeric user ID on the controller host and tells the old owner chat that another account took over. If the bot does not answer the owner's link, the owner runs `rebind-owner`. | Control by the attacker until the owner notices and rebinds. |
| T23 | Spoofed approval message | A pairing request carries an alias with a line break or a right-to-left mark, so the message to the owner shows a fake `Fingerprint:` line or a reordered Device ID | Owner approves a rogue device (T11) | L | The bot shows alias and OS with letters, digits, space and `-_.()` only, at most 32 characters. `/approve` and `/revoke` need the full Device ID; an alias or a prefix does not act. | A look-alike alias (homoglyphs). The fingerprint comparison is still the check. |
| T24 | Altered Mini App page (ADR 0011) | Attacker changes the static page at `miniapp_url` (host account, repository or DNS) | False device data shown. Operations requested in the owner's name | L | Page is untrusted input. Bot parses `web_app_data` into typed values and checks the registry. The page asks the owner before approve, revoke, restart and shutdown; the bot checks the registry state again (ADR 0018). The page action version is 2, so an old page cannot act. Protect the page host account and repository with two-factor authentication. The pairing code and command output never go into the page. CSP `connect-src` allows only `https://*.ts.net` (live mode, ADR 0021, T28). Snapshot in the URL fragment, not sent to the host. | Accepted by the owner (ADR 0018, 2026-12-11): an altered page can approve a rogue device, revoke devices, and restart or shut down devices in the owner's name, with no tap in the chat. False status display until the owner checks with a text command. |
| T25 | Address steering by a paired device | A rogue or compromised paired device reports addresses of a third party in its signed events. A third-party STUN server gives an honest agent a false public IPv4, which the agent signs and sends (`IP_CHANGED`, 2026-12-11) | When the owner sends a command to that device, the bot sends QUIC handshake packets to the third party | L | Only after an owner command. One dial per command, 30-second timeout. The handshake fails without that device's key. The agent drops a private, loopback, link-local, multicast or broadcast STUN answer (`stun::public_ipv4`). | A few packets per command to an address the device chose. |
| T26 | Planted service data folder (ADR 0016) | A normal local user creates `%ProgramData%\DeviceMesh\agent` with a `secret` and a `config.toml` that pins their own controller key before the owner installs the service. The same for `%ProgramData%\DeviceMesh\bot` with their own owner binding | The installer sees a paired device. The service runs with the attacker's identity and obeys their commands, restart and shutdown included. For the bot: the attacker is the owner | L | The Windows installers (`install-agent.ps1`, `install-bot.ps1`) refuse a `DeviceMesh`, `agent` or `bot` folder that is a link or is not owned by Administrators, SYSTEM or the installing user, then remove inherited access. On Linux and macOS the parent folders are writable by root only. | A folder made by an administrator account is trusted. |
| T27 | Root ownership change in the bot data folder | A compromised bot service (T19) puts a hard link to a system file, for example `/etc/sudoers`, in its data folder. Then the owner runs `install-bot.sh` as root, which gives root-written files to the service user | The service user owns the system file and gets root | L | The script changes only root-owned folders and regular files with one link, with `chown -h`. Tested in WSL 2026-12-09: a hard link to `/etc/hostname` stays root's. Linux also blocks the hard link (`fs.protected_hardlinks=1`). | macOS: a race between the `find` check and `chown` is still possible. Not verified: macOS lets a user make a hard link to a file that the user does not own. The attacker already holds the controller key (T19). |
| T28 | Live Mini App endpoint (ADR 0021) | Anyone on the internet reaches `https://NAME.TAILNET.ts.net` and posts requests; a captured `initData` is sent again; another website's page calls the endpoint; a flood of requests | Operations in the owner's name; bot busy or out of memory | M | The bot listens on loopback only and checks `api_listen` at load. Every request needs an `initData` with a valid HMAC-SHA256 signature from the bot token (constant-time compare), `auth_date` at most 1 hour old, and the bound owner's Telegram user ID; then the same typed actions and registry checks as `sendData` (T24). `Origin` must be the `miniapp_url` origin. `POST /v1` only, 8 KiB body, unknown JSON fields refused, 60 requests a minute, 32 connections, 10 s header and 30 s connection limits. TLS from Tailscale. No cookies or sessions. Opt-in. | A captured `initData` works for up to 1 hour (it travels only over TLS to the owner's own bot and to Telegram). A flood can fill the minute's 60 requests and delay the owner's page; the chat still works. Tailscale is a new third party and its Funnel is beta. Accepted by the owner with ADR 0021 (2026-12-13). |
| T29 | Stolen bot backup (ADR 0022) | Attacker gets a backup file: a lost USB stick, a cloud storage account, a shared folder | With the passphrase: the whole controller (controller key, bot token, mailbox app password), so T19. Without it: an offline passphrase guess | M | AES-256-GCM with a key from Argon2id (64 MiB, 3 passes) and a random salt. Passphrase at least 12 characters, from an environment variable. The header is authenticated. The bot refuses a file that asks for more than 1 GiB or 10 passes. | A weak passphrase can be guessed offline; length is the only check. An old backup brings back devices revoked after it. The owner keeps the file and the passphrase apart. |
| T20 | Clock skew | Device clock is wrong | Valid commands rejected, or events ordered wrongly | M | Order events by `seq`, not time. Command skew limit with a clear `clock_skew` error. | Commands fail until the clock is fixed. |

## What signatures do not solve

- A signature proves which key signed. It does not prove that the owner wanted the action (T1, T19).
- A signature does not stop deletion or delay of mail (T2, T7, T17).
- A signature does not hide data (T2, T8).
- A signature does not help if the private key is stolen (T3, T4, T19).

## Review

Update this file when a change adds a new input, a new secret, a new privilege or a new external service. Use the `threat-review` skill.
