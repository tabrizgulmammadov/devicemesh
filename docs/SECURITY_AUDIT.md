# Security audit

Status: findings from a code review of `main` at commit `7f64ffc` (2026-12-14).
The refactor work fixes these findings. Each fix closes its row here.

This document lists what is wrong today. The design and the accepted risks stay in
[THREAT_MODEL.md](THREAT_MODEL.md) and [SECURITY.md](SECURITY.md).

## Result

- No critical finding. No high finding.
- 4 medium findings, 9 low findings, 7 notes.
- `cargo audit`: 0 vulnerabilities in 462 crates. 2 warnings for unmaintained crates.
- `cargo deny check`: advisories, bans, licenses and sources pass.
- `cargo clippy --workspace --all-targets --locked -- -D warnings`: pass.
- `cargo test --workspace --locked`: 202 passed, 0 failed, 4 ignored.
- No secret (bot token, GitHub token, cloud key, private key, minisign secret key) in the repository.

## Attack surface

```mermaid
flowchart LR
    TG[Telegram users] -->|Bot API, private chat| BOT[telegram-bot]
    WEB[Internet] -->|HTTPS via Tailscale Funnel| LIVE[live Mini App endpoint]
    LIVE --> BOT
    MAILX[Any mail sender] -->|IMAP, subject filter| BOT
    BOT -->|SMTP sealed mail| AG[agent]
    BOT <-->|iroh QUIC, pinned keys| AG
    AG -->|fixed argv| OS[shutdown / busctl / sudo -n]
    REL[GitHub releases] -->|minisign, planned ADR 0024| AG
    DISK[(secret.json, state, journals)] --- BOT
    DISK --- AG
```

Entry points: Telegram updates, the live Mini App endpoint, the mailbox, the iroh
connection, local files, and the release pipeline.

## Findings

| ID | Severity | Where | Problem |
|----|----------|-------|---------|
| M1 | Medium | `crates/store/src/lib.rs:53-66`, `apps/agent/src/node.rs:230-290` (`rotate`, `finish_rotation`), `apps/telegram-bot/src/setup.rs:326-334` | Old private keys stay in `secret.json.bak` after key rotation. **Fixed:** `save_secret_json` (ADR 0008 amendment). |
| M2 | Medium | `apps/telegram-bot/src/main.rs:112-141`, `apps/telegram-bot/src/lib.rs:1305`, `881`, `1337` | The live Mini App gets the pairing code in its response. **Fixed:** the page gets "The pairing code is in the chat." |
| M3 | Medium | `apps/telegram-bot/src/mail.rs:289`, `docs/adr/0004-device-identity-and-pairing.md:66`, `docs/THREAT_MODEL.md` T1/T11 | Anyone can put mail in the bot's queue. The docs say a mail proves the app password. **Fixed:** docs corrected; the IMAP search keeps only mail from the mailbox; reads stay capped at 200 mails of 128 KiB. |
| M4 | Medium | `.github/workflows/release.yml:25-235`, `ci.yml`, `bot-service.yml` | Actions use mutable tags in jobs whose output gets signed. **Fixed:** every action is pinned to a full commit SHA with its version in a comment. |
| L1 | Low | `apps/telegram-bot/src/registry.rs:65`, `249` | Held events for a pending device have no limit and go to `state.json`. **Fixed:** at most 32 per device, newest kept, no duplicates. |
| L2 | Low | `crates/store/src/lib.rs:188`, `255-261`, `crates/store/src/log.rs:67` | Private files can get a wrong mode. Journals and logs have no 0600 mode. **Fixed:** a left `.tmp` file or link is removed and the file is made new with 0600; journals and logs get 0600 on open. |
| L3 | Low | `devicemesh-releases` `README.md:25-26`, `76` | The public releases README states controls that are not on. **Fixed:** devicemesh-releases PR #1 says what is on. The owner turned on immutable releases and private reporting on 2026-12-14; PR #2 states them again. |
| L4 | Low | `docs/THREAT_MODEL.md` T4, T21, `docs/SECURITY.md:3` | Docs state controls that do not exist. **Fixed:** T4, T21 and the `SECURITY.md` status now say what is built. |
| L5 | Low | `apps/telegram-bot/src/live.rs:183`, `216-233` | Requests without valid initData use up the global rate limit. **Fixed:** the endpoint checks initData first and counts only signed requests. |
| L6 | Low | `apps/telegram-bot/src/lib.rs:787` | `/start <token>` moves the owner with no message to the old owner chat. **Fixed:** the old owner chat gets a message. |
| L7 | Low | `scripts/install/linux/devicemesh-pair.sh:45`, macOS and Windows pair scripts | The pairing code is on the command line. **Fixed:** the scripts pass it in `DEVICEMESH_PAIR_CODE`; `pair` reads it there when no code argument is given. |
| L8 | Low | `apps/agent/src/main.rs:203-204` | `pair` does not show the controller fingerprint. **Fixed:** `pair` prints it and asks the user to compare it with the one the bot host printed. |
| L9 | Low | `crates/release/src/lib.rs` `accept` | The caller gives the file name and the version as two values. They can disagree. **Fixed:** `accept` builds the name from the version (commit 6de7135); test `crates/release/tests/accept.rs`. |

### M1. Old private keys stay on disk after rotation

`write_atomic` renames the old file to `<name>.bak` before it writes the new file.
`secret.json` uses this path.

- Agent: `rotate` writes `Secret.rotating` with the old device key.
  `finish_rotation` clears it. The previous file, with the old key, becomes `secret.json.bak`.
- Bot: `finish_controller_key` replaces the controller key. The old controller key stays in `secret.json.bak`.

Impact: a copy of the data folder (backup, stolen disk, T4) gives the key that rotation
was meant to retire. Devices that did not get the change still pin the old controller key.

Fix plan:
1. Add a store function for secret files that writes without a `.bak` copy, or removes the `.bak` file after a good write.
2. Use it for every `secret.json` write in the agent and the bot.
3. Add a test: after rotation, no file in the data folder holds the old key bytes.

### M2. The live Mini App gets the pairing code

`app_action` with `AppAction::Pair` calls `open_pairing`, which returns the text with the
`dm1-` code. `live()` returns this text, and `answer_live` sends it as `"text"` to the page.
THREAT_MODEL T24 says the pairing code never goes into the page.

Impact: an altered page (T24) or a script in the page gets a valid code. With the code, an
attacker can send a `PAIR_REQUEST`. If the page also approves, a rogue device joins without
a Telegram message from the owner.

Fix plan:
1. In live mode, return a neutral text for `Pair` ("The code is in the chat").
2. Send the code to the owner chat only.
3. Add a test: the live response for `Pair` does not contain `dm1-`.

### M3. Anyone can send mail to the bot

The IMAP search uses only `SUBJECT "[DeviceMesh]"`. There is no sender check.
ADR 0004 line 66 says "Sending the email proves that the sender has the mailbox app password".
This is not true: any sender can mail the address.

The crypto checks still stop forged events (signature, pinned device key, pairing MAC).
The risk is wrong trust in the docs, plus parse and storage load from junk mail.

Fix plan:
1. Correct ADR 0004 and THREAT_MODEL T1/T11: the mailbox is a transport, the signature is the control.
2. As a noise filter, keep mail only when `From` is the bot address.
3. Keep size limits on every mail before parse.

### M4. GitHub Actions use mutable tags

`actions/checkout@v7`, `dtolnay/rust-toolchain@stable`, `actions/upload-artifact@v7`,
`actions/download-artifact@v8` and `actions/attest@v4` are tags. A moved tag changes the
build that produces signed release files.

Fix plan: pin each action to a full commit SHA with the tag in a comment.
Dependabot already watches `github-actions` and keeps the pins current.

### L1. Held events have no limit

`held: Vec<Envelope>` grows with each event from a device that waits for approval. The list
goes to `state.json`.

Fix plan: cap the count and the bytes per pending device, drop duplicates by `seq`, and drop
the list when the pairing expires.

### L2. File modes

- `create_private` opens with `create(true).truncate(true)`. Mode 0600 applies only when the
  file is new. A left `.tmp` file keeps its old mode. The open follows symlinks.
- `Journal::open` (`lib.rs:188`) and `log.rs:67` set no mode. Outside the systemd service (no `UMask=0077`) they are world-readable.
- On Windows, the code depends on the installer ACL.

Fix plan: remove the `.tmp` file first, open with `create_new` and `O_NOFOLLOW`, set 0600 on
journals and logs. Add a Unix test for each mode.

### L3. Releases README states controls that are not on

The public `devicemesh-releases` README says:
- "Releases are immutable" (line 26). Immutable releases are not on.
- The agent checks the signature on update. Only the check library exists (`crates/release`). No download or install code exists yet.
- "Security, Report a vulnerability" (line 76). Private vulnerability reporting is not on.

Fix plan: change the README to match today, or turn on the settings (owner step). Add the
mail address from `SECURITY.md` as a second way to report.

### L4. Docs state controls that do not exist

- THREAT_MODEL T4 says the Windows secret uses DPAPI. No code uses DPAPI.
- THREAT_MODEL T21 describes a 409-Conflict alert. It is not built.
- `docs/SECURITY.md` line 3 says "Phase 0 design. Nothing is implemented."

Fix plan: correct the docs, or build the controls and add tests.

### L5. Rate limit counts unauthenticated requests

The global window (60 per minute) counts a request after the Origin check but before
initData verification. Anyone who can reach the Funnel URL can block the page for the owner.
THREAT_MODEL T28 accepts some of this.

Fix plan: verify initData first, then count. Keep a separate, cheap limit for bad requests.

### L6. Owner rebind gives no notice

`/start <token>` with a valid token makes the new chat the owner. The old owner chat gets no
message.

Fix plan: send a message to the old owner chat before the change.

### L7. Pairing code on the command line

The pair scripts call `pair "$code"`. Other local users can see the code in `ps` while the
command runs.

Fix plan: read the code from standard input or an environment variable.

### L8. `pair` does not show the controller fingerprint

The agent prints its own fingerprint only. A fake code makes the agent pin a wrong
controller key, and the user cannot see it.

Fix plan: print the controller fingerprint from the code. The user compares it with the
fingerprint the bot shows at init.

### L9. Release check takes name and version apart

`accept` compares the signed file name with `wanted` and compares `offered` with `running`.
It does not check that `wanted` is the name for `offered`. A caller bug can accept an old
signed file with a new version number. The minisign default trusted comment holds the file
name, and the name holds the version and the target, so the signature itself is sound.

Fix plan:
1. Make `accept` take `offered`, `kind` and `arch`, and build the name with `asset_name` inside.
2. The helper stores the highest installed version and uses it as `running`.
3. Add a test: a signed `0.2.0` file offered as `0.3.0` fails.

## Notes

| ID | Where | Note |
|----|-------|------|
| N1 | `crates/protocol/src/pairing.rs:9` | `PairingCode` derives `Debug`, which prints the secret. Use a manual `Debug` that hides it. **Fixed.** |
| N2 | protocol, agent, bot | Key bytes are not zeroed after use. Consider `zeroize`. |
| N3 | `crates/protocol/src/sealed.rs:5`, `63`, `112` | The Ed25519 controller key also makes the X25519 key. The KDF is HMAC-SHA256 with a fixed key. This is acceptable. HKDF with a context is cleaner. |
| N4 | `crates/protocol/src/sealed.rs` `from_mail` | Mail without the sealed marker falls back to plain armor. Remove the fallback when no old agent needs it. |
| N5 | `apps/agent/src/node.rs:295` (`controller_change`) | `ControllerKeyChange` has no expiry. Only the pinned controller can send it, so the risk is low. |
| N6 | `Cargo.lock` | `chrono 0.4.45` (RUSTSEC-2026-0543) and `pin-utils 0.1.1` (RUSTSEC-2026-0441) are unmaintained, both through `async-imap 0.12.0`. |
| N7 | `scripts/install/linux` unit | Add `RestrictAddressFamilies`, `SystemCallFilter=@system-service`, `ProtectKernelTunables`, `ProtectKernelModules`, `PrivateDevices`, `MemoryDenyWriteExecute`, `LockPersonality`. |

ADR 0024 (self-update with a separate update helper, accepted, not built) also needs:
- Keep the release key offline. It can run code as root or SYSTEM on every device.
- The helper stores the highest installed version and refuses a lower one.
- The helper opens files in its own folder with no symlink follow, and checks the file it verified is the file it installs.
- A plan to rotate the release key.

## Controls that work

- Envelopes use `verify_strict` and a domain per kind.
- The signer key comes from the registry. The envelope `device_id` must match.
- Commands check nonce, TTL and clock skew. A journal drops repeated `command_id` values.
- Power actions run fixed programs with fixed arguments.
- The bot accepts private chats only, with `chat.id == from.id` and the owner id. Menu button presses (`menu.rs` `tap`) use the same check, and power, approve and revoke need a fresh confirm tap.
- initData HMAC uses a constant-time compare and a 1-hour limit.
- Bot errors remove the token from URLs.
- The Mini App uses `textContent` only and a CSP with `connect-src https://*.ts.net`.
- STUN checks the transaction id and the source address.
- Installers set private folder ACLs. The Windows service has only `SeShutdownPrivilege`.
- CI downloads of minisign and nfpm are pinned by SHA-256. CI runs `cargo deny`.

## How the checks ran

- Toolchain: rustc 1.100.1. Clippy and tests ran on `77913ae`. The code review covers `7f64ffc`.
- `cargo audit` 0.23.0, `cargo deny` 0.22.3.
- Secret search: `grep` for bot token, `ghp_`, `AKIA`, `PRIVATE KEY` and minisign secret key patterns.
