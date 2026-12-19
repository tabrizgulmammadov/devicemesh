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
| N2 | protocol, agent, bot | Key bytes are not zeroed after use. Consider `zeroize`. **Fixed (#274):** `zeroize` zeroes the agent and bot `Secret` (keys, bot token, mail password) and the agent's rotation key on drop, the bytes in `secret_key_from_text`/`to_text`, the pairing secret, the X25519 shared point, the sealed-mail and backup AES keys (with `aes-gcm`'s `zeroize`), the backup plaintext and the Telegram client's token URL. `SigningKey` already zeroes itself. Not covered: copies that libraries make (reqwest's request URL, IMAP and SMTP clients' password copies, serde's buffers while a secret file is read). |
| N3 | `crates/protocol/src/sealed.rs:5`, `63`, `112` | The Ed25519 controller key also makes the X25519 key. The KDF is HMAC-SHA256 with a fixed key. This is acceptable. HKDF with a context is cleaner. |
| N4 | `crates/protocol/src/sealed.rs` `from_mail` | Mail without the sealed marker falls back to plain armor. Remove the fallback when no old agent needs it. **Fixed (#268):** every released agent (0.1.0 on) seals; `from_mail` refuses a plain body, also a signed one. Tests `plain_mail_is_refused_even_when_signed` (bot) and the protocol test. Mail transport was already TLS only (IMAP over TLS, SMTP implicit TLS or required STARTTLS). |
| N5 | `apps/agent/src/node.rs:295` (`controller_change`) | `ControllerKeyChange` has no expiry. Only the pinned controller can send it, so the risk is low. **Fixed (#271):** it carries the session nonce, `issued_at` and `expires_at` under the old key's signature, checked like a command (one minute, 30 s skew); a change without them is refused. Test `controller_key_change_expires_and_is_bound_to_the_session`. |
| N6 | `Cargo.lock` | `chrono 0.4.45` (RUSTSEC-2026-0543) and `pin-utils 0.1.1` (RUSTSEC-2026-0441) are unmaintained, both through `async-imap 0.12.0`. |
| N7 | `scripts/install/linux` unit | Add `RestrictAddressFamilies`, `SystemCallFilter=@system-service`, `ProtectKernelTunables`, `ProtectKernelModules`, `PrivateDevices`, `MemoryDenyWriteExecute`, `LockPersonality`. **Fixed:** the bot unit in #241, the agent unit in #279 (audit O6). |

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
- Installers set private folder ACLs. The Windows service has only `SeShutdownPrivilege` (with remote desktop on: LocalSystem with five required privileges, ADR 0027).
- CI downloads of minisign and nfpm are pinned by SHA-256. CI runs `cargo deny`.

## Review 2026-12-19 (main at `7107978`)

A second pass over every flow: Telegram updates, the live endpoint and the screen, the relay
check, pairing and iroh, protocol parsing, the FFI crates, self-update, install scripts, mail and
backup, the Mini App page, the workflows and the history. Each fix is its own pull request.

| ID | Severity | Where | Problem | Status |
|----|----------|-------|---------|--------|
| S1 | Medium | `apps/telegram-bot/src/live.rs` `handle` | Screen requests skip the main loop, and the endpoint checked only the `initData` signature, not that it names the owner. Any Telegram account that opens the page gets signed `initData`, so the 64-hex session token was the only check (T35 says owner `initData` is needed), and such requests used up the owner's per-minute limit (L5). | **Fixed:** `live::Owner`, set by the main loop at start and after each `/start` link; other accounts get 403 before they are counted. Test `another_account_gets_no_screen_and_does_not_use_up_the_limit`. |
| S2 | Medium | `scripts/install/linux/devicemesh-pair.sh:112`, `scripts/install/macos/devicemesh-pair.sh:133` | The pair scripts ran `chown -R _devicemesh "$data"` as root on every run. A compromised agent account (T14) could put a hard link to a root file in its folder and get that file on the owner's next `devicemesh-pair` or `install-agent.sh` run: on macOS, which has no `protected_hardlinks`, `/private/etc/sudoers` is on the same volume, so root. T27 fixed this for the bot only. | **Fixed:** the same `find -user root ( -type d -o -type f -links 1 ) -exec chown -h` as `install-bot.sh`. Checked by hand: a hard link to a root file stays root's. |
| S3 | Low | `apps/agent/src/desktop.rs` `session`, `apps/agent/src/desktop_hub.rs` `connection` | The first body of an unchecked connection (any iroh key with the desktop ALPN while remote desktop is on; any local process on the 0666 helper socket) was read with the 4 MiB message limit: `vec![0; len]` before the grant or OS check, held for up to 10 s (viewer) or 5 s (helper). 8 viewer slots or 32 helper handshakes: 32 or 128 MiB. | **Fixed:** the first body is read with `Limit::FIRST` (4 KiB; the largest first body is a helper `Hello` of about 520 bytes), now in `crates/framing`. Tests `a_length_over_the_limit_is_refused_before_the_body_comes` (`crates/framing`), `an_unchecked_viewer_with_a_large_hello_gets_nothing`. |
| S4 | Medium | `scripts/install/windows/install-agent.ps1:131-136`, `devicemesh-pair.ps1:59-68` | Privilege escalation on Windows: the service account (virtual account or LocalSystem with `SeTcbPrivilege`, ADR 0027) was taken from `remote_desktop = true` in `config.toml`, which the virtual account may modify (`(OI)(CI)M`). The update helper runs the setup with `/S`, which runs `install-agent.ps1 -NoPair`, and the agent may request an update itself. So a compromised agent with remote desktop off (T14) became LocalSystem at the next update. | **Fixed:** the account comes from `-RemoteDesktop on|off` (passed by `devicemesh-remote-desktop.ps1` and by `devicemesh-pair.ps1` right after it paired in the same run); otherwise the current account stays. The Windows install test in `release.yml` writes the line as the agent could and checks that the account stays. |
| S5 | Medium | `apps/agent/src/update.rs` `run`, `apps/telegram-bot/src/selfupdate.rs` `run` | The update helpers run as root or SYSTEM and deleted `<data>/update/request` after reading it. The folder belongs to the agent or bot account. On Windows that account may make the folder a junction to `\RPC Control` with an object manager link named `request`, and swap the link between the read and the delete: a SYSTEM delete of any file, a known way to SYSTEM. On Linux and macOS a symbolic link in place of the folder gives a root delete of any file named `request`. Needs a compromised service account (T14, T19). | **Fixed:** the helpers no longer write or delete anything in the service's folder; they only read there. The service starts the helper only right after it staged a new request, so nothing repeats an install. |

### Owner decisions (closed 2026-12-19 unless noted)

These changed the threat model, the package layout or the repository settings. The owner asked on
2026-12-19 to close every gap; each row names its pull request. O3 is repository settings and the
release job (branch protection, a release environment, the release key), outside the code of this
pass: its own change records it.

| ID | Severity | Where | Problem | Proposed fix |
|----|----------|-------|---------|--------------|
| O1 | High | ADR 0031 screen in the Mini App, `apps/telegram-bot/src/desktop.rs` `screen_from_page`, the setup's and the Mini App guide's default `remote_desktop_consent = "allow"` | T24 accepts that an altered page (GitHub Pages site, the `devicemesh-miniapp` repository or the owner's GitHub account) acts in the owner's name, and says remote desktop sessions go only to a viewer the owner added in the chat. With the live link, the screen in the Mini App makes the page itself the viewer: an altered page opens a control session on any device with no chat tap, gets the picture and sends input. With `allow`, the default that pairing and the setup suggest, nobody at the device is asked, and on Windows that includes the sign-in screen and UAC prompts. The page sets its own CSP, so an altered page can also send the picture anywhere. | **Fixed (#264, ADR 0035):** the owner keeps `allow`. In live mode the bot serves the page from files built into the signed program at `/app/`, with a header CSP (`connect-src 'self'`, `frame-ancestors` Telegram Web), `nosniff`, `no-referrer` and no CORS; the menu button opens that page with a page key; the endpoint takes only its own origin with the key; `sendData` does nothing in live mode. The GitHub Pages copy is the chat list's signpost and cannot act. T24 and T28 restated. Tests in `tests/live.rs` (served bytes, headers, GitHub origin and missing key refused, menu button URL, `sendData`) and `live.rs`. |
| O2 | Medium | `scripts/install/macos/setup.sh` (`devicemesh.update`), `devicemesh.bot.update.plist`, the `.pkg` layout | launchd runs `/usr/local/bin/devicemesh-agent` and `/usr/local/bin/devicemesh-bot` as root for the update helpers, and the owner runs `sudo devicemesh-pair` from there. Homebrew on Intel Macs makes `/usr/local/bin` owned by the user, so any process of that user can replace the program that root runs next. | **Fixed (#283):** `/Library/Application Support/DeviceMesh/bin` (root:wheel 0755) holds the agent, `devicemesh-pair`, `devicemesh-remote-desktop`, `devicemesh-uninstall`, the agent's LaunchDaemon template and the bot; `/usr/local/bin` keeps links for the commands. `setup.sh` and `install-bot.sh` refuse when `/Library` or `/Library/Application Support` is not root's or is group or world writable, and make the `DeviceMesh` and `bin` folders root:wheel 0755 (a link is refused). The LaunchDaemons (`devicemesh.agent`, `devicemesh.update`, `devicemesh.bot`, `devicemesh.bot.update`) run the programs there; the update helpers' program paths too, with the old path only until an install moves. Migration: the `.pkg` postinstall takes its payload from `/usr/local` only when the file is root's, has one link and is not writable by others, and reloads the update job when it is not running; `install-bot.sh` takes an old root-owned `/usr/local/bin/devicemesh-bot` the same way. Checked by the release workflow's macOS install test and the bot-service macOS job. Left: the `.pkg` payload still passes through `/usr/local` (its layout is in `release.yml`); a file that another account put there is refused, and a root-owned file renamed there by that account can only be another DeviceMesh program of an earlier install. The desktop helper stays in `/usr/local/bin`: it runs as the user and its Screen Recording grant is for that path. |
| O3 | Medium | `.github/workflows/release.yml` `release` job, repository settings | The minisign secret key is an Actions secret without a password, every push to `main` with a new version signs and publishes, the bot updates itself to a signed release, and pull requests are merged without review or required checks (also by automated agents). One bad merge is a signed release on every device (T15). | Branch protection on `main` with required checks and a review; a GitHub environment with a required reviewer for the job that reads `MINISIGN_KEY`; later an offline release key (ADR 0010). |
| O4 | Low | `docs/OWNER_STEPS.md` 10.1, `/etc/iroh-relay.toml` | The relay config sets no metrics option. iroh-relay has a Prometheus metrics endpoint with the default port 9090; whether 1.7.0 turns it on without a setting, and on which address, was not checked. If it is on all addresses and the cloud firewall lets the port through, anyone sees connection counts. | **Fixed (#282):** checked in the iroh-relay 1.7.0 source (`src/main.rs`): `enable_metrics` defaults to `true` with the `server` feature (which turns on `metrics`), and `metrics_bind_addr` defaults to `http_bind_addr`'s address with port 9090, so `[::]:9090` with the documented config. OWNER_STEPS 10.1 now sets `enable_metrics = false`, checks with `ss` that nothing listens on 9090, and tells an existing relay to add the line. The owner's running relay is changed only by the owner (a step on the server). |
| O5 | Low | `apps/agent/src/desktop_pipe.rs` (`loginctl`, `stat`, `id`, `who`) | The agent runs these by `PATH` lookup. The service `PATH` comes from systemd or launchd, so this is not reachable today. | **Fixed (#277):** `run_command` runs only a fixed absolute path per command: `loginctl` from `/usr/bin` (merged `/usr`: Debian 12, Ubuntu, Fedora, Arch, openSUSE), `/bin` (older Debian) or `/run/current-system/sw/bin` (NixOS); `stat`, `id`, `who` from `/usr/bin` (macOS). The file must be a regular file owned by root and not writable by group or others, the environment is cleared (`LC_ALL=C`), and with no such file nothing runs. Tests `commands_run_from_fixed_absolute_paths_only`, `a_program_must_be_roots_and_not_writable_by_others`. |
| O6 | Low | `scripts/install/linux/devicemesh-agent.service`, packaged unit | The agent unit lacks the sandboxing the bot unit got (#241, note N7). The agent needs D-Bus for logind and polkit, netlink, and runs `loginctl`. | **Fixed (#279):** the agent unit has the bot unit's set (`PrivateDevices`, `ProtectKernel*`, `ProtectControlGroups`, `ProtectClock`, `ProtectHostname`, `RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK`, `RestrictNamespaces`, `RestrictRealtime`, `RestrictSUIDSGID`, `LockPersonality`, `MemoryDenyWriteExecute`, `SystemCallFilter=@system-service`), without `ProtectProc` and `PrivateUsers` (polkit and systemctl must see the caller). The new `agent-service` workflow runs the agent as that service on Ubuntu 24.04 and, inside the unit's sandbox, checks the helper socket, `loginctl`, logind `CanReboot` through polkit and the start of the update helper, and that the agent account cannot stop other units. On Linux the agent starts no program in a user session: the helpers start from the session's autostart and connect to the socket. |
| O7 | Low | `crates/viewer-session` `MAX_SIDE`, `apps/telegram-bot/src/screen.rs` | A compromised paired device can make the bot hold a 8192 x 8192 RGBA screen (256 MiB) plus 16 MiB of video during a screen session the owner opened, and its H.264 goes unchanged into the decoder of the owner's Telegram WebView (ADR 0034). | **Fixed (#276):** `viewer_session::Limits::WEB` for the bot's web viewer: at most 6144 × 3456 pixels (81 MiB as RGBA, was 256 MiB), video frames of at most 2 MiB and 8 MiB kept (was 4 and 16 MiB). Every video frame is checked before it is kept or forwarded (`check_annex_b`): Annex B start code, forbidden bit clear, NAL types 1 to 23, a key frame has SPS and PPS before its IDR slice, every frame has a slice, sides 1 to 8192. A bad frame ends the session. The Telegram WebView still decodes the device's H.264 (ADR 0034): the check narrows what reaches it, it is not a decoder. |
| O8 | Low | `apps/agent/src/update.rs`, `apps/telegram-bot/src/selfupdate.rs` (`check_work_dir`, `same_file` on Windows) | On Windows the helper checks only that its folder is a folder and compares file sizes, not identities; it relies on the installer's access list (SYSTEM and Administrators only). | **Fixed (#280):** on Windows both helpers refuse a work folder that is a link or junction, and read its owner and access list (`devicemesh_winsession::check_admin_folder`, `GetNamedSecurityInfoW`): the owner must be SYSTEM or Administrators, there must be an access list, every allow entry with a write, delete, owner or access-list right must be for SYSTEM or Administrators (inherit-only CREATOR OWNER aside), and an entry of another kind is refused. Files are opened with `FILE_FLAG_OPEN_REPARSE_POINT` and refused when the opened object is a link. The install scripts now also set the folder's owner to Administrators. Tests: the rule on every OS, and on the Windows runner a folder with the installers' list passes and one that lets Users write does not. |

O3 status (2026-12-19): the release jobs run in the environment `release` and wait for the `ci` run of the same commit (PR #266). By the owner's decision `MINISIGN_KEY` stays a repository secret, because its offline backup is lost and a new key would stop all updates ([RELEASE_KEY.md](RELEASE_KEY.md)). Branch protection on `main` is the owner's step in the repository settings.

From the first review, closed 2026-12-19: N2 (zeroize, #274), N4 (no plain mail, #268), N5 (controller key change for one session and one minute, #271). The 1 hour `initData` window (T28) stays, because the page cannot refresh its `initData` while open; since ADR 0035 (#264) a captured `initData` without the page key is refused, so a replay needs the owner's open page itself (THREAT_MODEL T28, #284).

### Closed after the review

| ID | Severity | Where | Problem | Status |
|----|----------|-------|---------|--------|
| R1 | Low | `apps/agent/src/desktop.rs`, `apps/desktop-helper/src/framing.rs`, `crates/viewer-session` `write_body` | The three copies of the desktop framing differed: only the helper's writer checked `MAX_DESKTOP_MESSAGE`; the agent's and the viewer's checked only that the length fits in a `u32`. | **Fixed (#260):** every writer and reader checks the same limit. Since then the three copies are one, `crates/framing`, with one limit per kind of stream; tests `a_body_over_the_limit_is_not_written` and `a_length_over_the_limit_is_refused_before_the_body_comes` there. |

### Checked, no finding

- Telegram: every update and button press checks the private chat and the owner ID; `web_app_data` too; the start token is a SHA-256 hash, 10 minutes, once, cleared in the journal.
- `initData`: HMAC with a constant-time compare, duplicate keys refused, `auth_date` at most 1 hour old and 60 s ahead; body 8 KiB, header 10 s, `Origin` must match, loopback only.
- Mini App page: `textContent` only, no `innerHTML`; `?api=` must be a Funnel address; the GitHub Pages copy is the same as `apps/telegram-bot/miniapp` (2026-12-19).
- iroh: the agent closes a control connection from any key but the pinned controller, a desktop connection is checked against a signed grant; commands check target, owner, nonce, TTL and skew; the bot accepts no iroh connections.
- Protocol: every length is bounded before allocation, zstd tiles unpack to the fixed tile size, video logs are capped.
- FFI: `winvideo` and `macvideo` reviewed again: buffers are locked for exactly the copied size, refcons outlive their sessions, `CoInitializeEx` and `MFStartup` are balanced on the same thread (the encoders are not `Send`), `mfplat.dll` comes from System32 only. `winsession` privilege list parsing checked again. No unsound block found.
- Self-update: minisign prehashed only, trusted comment names the exact file, version must be newer; downloads HTTPS only with size caps; helper folders root's or SYSTEM's.
- Mail: IMAP over TLS with the platform verifier; SMTP implicit TLS or required STARTTLS; reads capped at 200 mails of 128 KiB.
- Backup: AES-256-GCM, Argon2id, output written 0600.
- History and workflows: no bot token, GitHub token, cloud key or private key in any commit; actions pinned to SHAs; `retry-unstarted.yml` passes event values through the environment only. `cargo deny check advisories`: ok.

## Review: `crates/winsession` (2026-12-14)

The first own `unsafe` code of the project (ADR 0027 Decision 4, allowed by the owner on 2026-12-14). Windows only; on other systems the crate is empty. The crate turns off the workspace `unsafe_code = "forbid"` for itself only, and denies `unsafe_op_in_unsafe_fn` and `clippy::undocumented_unsafe_blocks`, so every block has a `// SAFETY:` comment. No raw handle or pointer leaves the crate: the API returns a tokio `NamedPipeServer`, plain numbers, strings, a `Child` that owns its process handle, and an `InputDesktop` that owns the desktop handle it opened.

| Call | Why it is sound |
|------|-----------------|
| `ConvertStringSecurityDescriptorToSecurityDescriptorW` | Input is a NUL-terminated UTF-16 copy of the fixed SDDL `D:P(A;;GA;;;SY)`. The descriptor goes into a guard that calls `LocalFree` once on drop, also on the error path. |
| `ServerOptions::create_with_security_attributes_raw` (tokio) | The pointer is a local `SECURITY_ATTRIBUTES` with `bInheritHandle = 0`; its descriptor is freed only after the call returns. Windows copies the descriptor into the pipe. |
| `GetNamedPipeClientSessionId`, `GetNamedPipeClientProcessId` | The handle is borrowed from the `NamedPipeServer` for the call; the out values are local `u32`s. |
| `WTSEnumerateSessionsW`, `WTSQuerySessionInformationW`, `WTSFreeMemory` | Results go into a guard that calls `WTSFreeMemory` once. The session array is read as `count` entries, as documented. The user name is read as `bytes / 2` UTF-16 units up to the first NUL, the protocol as an unaligned `u16` only when the buffer holds 2 bytes. The slices do not outlive the guard. |
| `WTSGetActiveConsoleSessionId`, `GetCurrentProcess` | No arguments. The pseudo handle needs no close. |
| `OpenProcessToken`, `DuplicateTokenEx`, `SetTokenInformation(TokenSessionId)` | The copy is opened with `TOKEN_ADJUST_PRIVILEGES` too (2026-12-14). Each new handle is wrapped once in std `OwnedHandle`, so it is closed once. The session value is a local `u32` with its exact size. |
| `GetTokenInformation(TokenPrivileges)`, `LookupPrivilegeNameW`, `AdjustTokenPrivileges` (2026-12-14) | The size is asked first with a null buffer; the list is read into a `Vec<u32>` (4-aligned, the alignment of `LUID_AND_ATTRIBUTES`), and `count` entries are read only after a check that `offset_of!(TOKEN_PRIVILEGES, Privileges) + count * 12` lies inside both the bytes Windows wrote and the buffer. Names are read into a 64-unit UTF-16 buffer (the longest name is 41), with one retry at the size Windows asks for; the length Windows returns is checked against the buffer with `get`. Each removal is a local one-entry `TOKEN_PRIVILEGES` with `SE_PRIVILEGE_REMOVED`, no previous state asked for. `ERROR_NOT_ALL_ASSIGNED` after a call that returned success is an error. |
| `CreateProcessAsUserW` | Program path, command line and `winsta0\default` are NUL-terminated UTF-16 buffers that live through the call; the command line buffer is writable. `bInheritHandles = 0`, so the helper gets no handle of the agent. Null environment and directory: the agent's own. Both returned handles go into `OwnedHandle`; the thread handle is closed at once. |
| `CreateJobObjectW`, `SetInformationJobObject`, `AssignProcessToJobObject`, `ResumeThread` (2026-12-14) | The job handle goes into `OwnedHandle` inside `Job` at once. The limit is a local `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` with its exact size, only `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` set. `spawn_in_session` creates the process suspended, puts it in the job, then resumes its first thread; the thread handle stays open in `OwnedHandle` until then. If either step fails, the never-run process is ended, so no helper runs outside the job. |
| `OpenInputDesktop`, `GetUserObjectInformationW(UOI_NAME)`, `CloseDesktop` (2026-12-14) | The input desktop is opened with `DESKTOP_READOBJECTS`, `DESKTOP_WRITEOBJECTS` and `DESKTOP_JOURNALPLAYBACK` only (no window or hook creation, no switch, no `WRITE_DAC` or `WRITE_OWNER`), not inheritable, and the handle goes into a guard that calls `CloseDesktop` once on drop. The name is read into a 64-unit UTF-16 buffer with one retry at the size Windows asks for (bytes, NUL included), up to the first NUL. |
| `GetThreadDesktop`, `GetCurrentThreadId`, `SetThreadDesktop` (2026-12-14) | `InputDesktop` keeps the handle from `GetThreadDesktop` (never closed, as documented) and holds raw handles, so it is neither `Send` nor `Sync`: every call runs on the thread that made it. A handle set on the thread is kept open while it is the thread's desktop and closed only after `SetThreadDesktop` moved the thread away (to a newer handle or back to the first one); on drop the thread goes back to its first desktop first. A second handle to the thread's own desktop is closed at once (checked on the Windows CI runner: `CloseDesktop` on it succeeds, so `follow` leaks no handle). `SetThreadDesktop` fails on a thread that owns a window or a hook; the helper calls it only on its stream thread, which has none. On failure the thread stays where it was. |
| `WaitForSingleObject`, `GetExitCodeProcess`, `TerminateProcess` | The process handle is owned by `Child` and open while it lives. Because the handle stays open, Windows does not reuse the process id, so the agent's check "the pipe client is a process I started" cannot match a new process with an old id. |

Other points:

- Pipe access: only LocalSystem may open the pipe or create another instance of it. With `first_pipe_instance(true)` the agent's first create fails if any process holds the name, so a squatter is seen, not served. `reject_remote_clients(true)`.
- Command line: a pure function with tests for spaces, quotes and trailing backslashes (the `CommandLineToArgvW` rules). A path with a quote or any NUL is refused. `lpApplicationName` is the full path, so the first token cannot pick another program.
- Session mapping: a pure function with tests. Session 0 and sessions that are not active or connected (listener, down, disconnected) are left out.
- Checked: Linux `cargo clippy` and `cargo test` (the pure rules), `cargo clippy --target x86_64-pc-windows-gnu -D warnings` and a test build for that target on Linux, and clippy and tests on the `windows-latest` CI runner (PR #132, passed), where a test shows that the pipe refuses an administrator that is not LocalSystem and that a second first instance fails.
- Not checked: `client_session_and_pid` and `spawn_in_session` with a real LocalSystem caller, and the helper in another session or on the secure desktop. These need the owner's device with the agent as LocalSystem.
- Open point (closed 2026-12-14): ADR 0016 installed the agent as the virtual account `NT SERVICE\DeviceMeshAgent` with only `SeShutdownPrivilege` and `SeChangeNotifyPrivilege`, but `spawn_in_session` needs `SeTcbPrivilege`, `SeAssignPrimaryTokenPrivilege` and `SeIncreaseQuotaPrivilege`, and the pipe accepts only LocalSystem. Now `install-agent.ps1` runs the agent as LocalSystem with those five required privileges when `remote_desktop = true`, and the agent uses this crate (`apps/agent/src/desktop_win.rs`).
- Job object (2026-12-14): helpers run in one job with "kill on job close", so they end when the agent's last handle to it closes, also when the agent crashes. Checked: `cargo clippy --target x86_64-pc-windows-gnu -D warnings` on Linux; Windows CI. Not checked on a real machine.
- Input desktop (2026-12-14): the helper's stream thread follows the input desktop with `InputDesktop::follow` before each capture and each input event; with the consent setting `ask` a desktop other than `Default` ends the stream before anything is captured from it or sent to it (ADR 0027, Progress). The choice of step (stay, back to the first desktop, switch) and the name rules (`Default`, compared without case) are pure functions with Linux tests. Checked: `cargo clippy --target x86_64-pc-windows-gnu -D warnings` on Linux; on the Windows CI runner a test opens the input desktop, reads its name, moves a new thread to it, calls `follow` 100 more times without a change and closes a second handle (skipped when `OpenInputDesktop` is refused with access denied). Not checked: `Winlogon` (lock screen, UAC, Ctrl+Alt+Del) on a real device as SYSTEM with the stripped token, and whether the three access rights cover GDI capture and `SendInput` there.
- Open point (closed 2026-12-14): the helper got the agent's token with the same privileges, `SeTcbPrivilege` included; it needs none of them. Now `spawn_in_session` removes from the copied token every privilege that is not in the allowlist `rules::HELPER_PRIVILEGES` (only `SeChangeNotifyPrivilege`), with `AdjustTokenPrivileges` and `SE_PRIVILEGE_REMOVED`, then reads the list again and fails, starting nothing, if any other privilege is left. A privilege whose name Windows cannot give is removed. Why not `CreateRestrictedToken`: `AdjustTokenPrivileges` changes only the privilege list of the copy, so the SYSTEM SID, groups, integrity level, session and default access list stay and the helper can still open the input desktop and the Winlogon desktop; restricting SIDs or `WRITE_RESTRICTED` would add a second access check that the desktops would fail, and `DISABLE_MAX_PRIVILEGE` keeps Windows's choice, not this crate's list. The choice of privileges to keep is a pure function with Linux tests (a full LocalSystem list and the agent's five required privileges). Checked: `cargo clippy --target x86_64-pc-windows-gnu -D warnings` on Linux; on the Windows CI runner a unit test removes the privileges from a copy of the administrator's token, sees only `SeChangeNotifyPrivilege` left and fails to enable each removed one again. `tests/windows.rs` checks `whoami /priv` of a process started in a session, but only when run as LocalSystem, which CI is not. Not checked: the helper on a real device with the stripped token (capture, input, the secure desktop). Left as it is: the helper is still SYSTEM by SID, so code that takes it over can open what the access lists grant SYSTEM.

## Review: `crates/macurl` (2026-12-14)

macOS FFI of the viewer (ADR 0026 step 7): it receives the `devicemesh-view://` links that macOS opens, which come as Apple Events. macOS only; on other systems the crate is empty. The same lint table as `crates/winsession`: `unsafe_code` allowed for this crate only, `unsafe_op_in_unsafe_fn` and `clippy::undocumented_unsafe_blocks` denied. No pointer leaves the crate: the API is `install(impl Fn(String))`, and the viewer gets the link as a `String` that it checks like a pasted one (`trust::check_link`, T31), so a link from the OS never dials by itself.

| Call | Why it is sound |
|------|-----------------|
| `define_class!` `LinkHandler` (superclass `NSObject`, `MainThreadOnly`) | `NSObject` has no subclassing rules and the class has no `Drop`. Its two methods have the signatures their callers use: `applicationWillFinishLaunching:` takes one `NSNotification`; `handleGetURLEvent:withReplyEvent:` takes two `NSAppleEventDescriptor`s; both return nothing. Main thread only, and AppKit sends both on the main thread; `install` returns without doing anything on another thread. |
| `msg_send![super(this), init]` | `init` of `NSObject` on a newly allocated object whose ivars are set. |
| `setEventHandler:andSelector:forEventClass:andEventID:` (`msg_send!`) | An object, a selector of that object with the handler signature, and two `UInt32` codes (`GURL`, `GURL`), as declared. The manager does not retain the handler. |
| `addObserver:selector:name:object:` | The observer is the handler and the selector its one-argument method; the name is `NSApplicationWillFinishLaunchingNotification`; no object. The center does not retain the observer. |
| `paramDescriptorForKeyword:` (`msg_send!`) | One `UInt32` (`keyDirectObject`, `----`); the result is a descriptor or nil, read as `Option<Retained<_>>`. |
| Types of the `msg_send!` calls | With `debug_assertions` objc2 checks each message's argument and return encodings against the runtime's method. `tests/install.rs` runs `install` on the main thread in a debug build on the macOS CI runner, which checks `init`, `setEventHandler:…` and `addObserver:…`; `paramDescriptorForKeyword:` runs only for a real event, in the release install test. |
| Lifetime | `install` keeps the handler alive until the process ends (`mem::forget` of its one reference), so neither unretained reference can dangle. It is called once. |

Other points:

- The link is any string a sender of the Apple Event chose (any app on the Mac, or a web page after the browser asks). The viewer treats it as untrusted: signature, pinned bot key and expiry are checked, and the confirm screen waits for Connect. The viewer writes only a fixed line to stderr, not the link, which holds a grant.
- Checked: `cargo clippy -p devicemesh-macurl --target x86_64-apple-darwin -D warnings` on Linux, clippy and tests on the `macos-15-intel` CI runner, and the `release` workflow's macOS install tests, which open a link with `open` and see it arrive, once to start the viewer and once in the running viewer (passed on arm64 and x86_64, `release` run 49390774962, PR #147).
- Not checked: a browser opening a link on a real Mac with a display.

## How the checks ran

- Toolchain: rustc 1.100.1. Clippy and tests ran on `77913ae`. The code review covers `7f64ffc`.
- `cargo audit` 0.23.0, `cargo deny` 0.22.3.
- Secret search: `grep` for bot token, `ghp_`, `AKIA`, `PRIVATE KEY` and minisign secret key patterns.

## Review: `crates/macvideo` (2026-12-19)

macOS FFI of the desktop helper (ADR 0034): an H.264 encoder with VideoToolbox. macOS only; on other systems the crate is empty. No dependencies: the C functions of CoreFoundation, CoreMedia, CoreVideo and VideoToolbox are declared in `src/mac.rs` with the types of Apple's headers and linked from the system frameworks. The same lint table as `crates/macurl`: `unsafe_code` allowed for this crate only, `unsafe_op_in_unsafe_fn` and `clippy::undocumented_unsafe_blocks` denied. Every symbol is in macOS 10.9 or earlier.

| Call | Why it is sound |
|------|-----------------|
| `VTCompressionSessionCreate` | The out pointer is a local; the refcon is the address of the encoder's boxed `Mutex`, which lives until `Drop`, where `VTCompressionSessionInvalidate` runs first, so no callback runs after it. |
| `CVPixelBufferCreate`, `Lock`/`Unlock`, `GetBaseAddress`, `GetBytesPerRow` | One BGRA buffer of the session's size, written only while locked, each row within `bytes_per_row` (checked to be at least the row), from a slice whose length is checked against the size. |
| `VTSessionSetProperty`, `CFNumberCreate`, `CFDictionaryCreate`, `CFRelease` | Keys and values are framework constants or numbers made here and released after the call (`Number`'s `Drop`, the frame options after the encode). |
| `VTCompressionSessionEncodeFrame`, `CompleteFrames` | The session and the buffer are ours; `CompleteFrames` returns after every output callback ran, so the buffer is not reused while the encoder reads it. |
| The output callback (`output`, `frame_of`) | It reads only the sample buffer it is given, for the time of the call, checks every pointer for null, copies the parameter sets and the data into owned `Vec`s, and never panics (no `unwrap`; a poisoned lock is skipped). |

Other points:

- The input is the helper's own capture, scaled; the output goes to the agent like the tiles. Nothing from the network reaches this crate.
- Checked: `cargo clippy -p devicemesh-macvideo --target x86_64-apple-darwin -D warnings` on Linux (C parts built with `zig cc`, no linking); `tests/encode.rs` on the `macos-15-intel` CI runner encodes a key frame and later frames.
- Not checked: a real Mac's hardware encoder, and the frames in Telegram.

## Review: `crates/winvideo` (2026-12-19)

Windows FFI of the desktop helper (ADR 0034): the H.264 encoder of Media Foundation (`CLSID_MSH264EncoderMFT`), driven synchronously. The colour conversion (BGRA to NV12) and the Annex B scan are plain Rust and are tested on every system; the encoder is Windows only. One dependency, `windows` 0.62 (MIT or Apache-2.0, already in the lock file through other crates), for the COM interfaces, the constants and the kernel32 and ole32 functions. The same lint table as `crates/winsession`: `unsafe_code` allowed for this crate only, `unsafe_op_in_unsafe_fn` and `clippy::undocumented_unsafe_blocks` denied.

| Call | Why it is sound |
|------|-----------------|
| `LoadLibraryExW("mfplat.dll", LOAD_LIBRARY_SEARCH_SYSTEM32)`, `GetProcAddress` | System32 only, so no DLL from the working folder. The module is never freed, so the five function pointers (`MFStartup`, `MFShutdown`, `MFCreateMediaType`, `MFCreateSample`, `MFCreateMemoryBuffer`) stay valid; each is cast to its `mfapi.h` signature. The helper does not import mfplat.dll, so it still starts on Windows N without the Media Feature Pack and keeps tiles there. |
| `CoInitializeEx` (multithreaded), `CoUninitialize` | On the stream thread, which has no windows. `CoUninitialize` only balances a call of this encoder that succeeded; `RPC_E_CHANGED_MODE` is accepted and not balanced. The probe runs on a thread of its own, so the apartment of the control thread is not touched. |
| `MFStartup`, `MFShutdown` | `MFShutdown` only after this encoder's `MFStartup` succeeded, after the encoder is released. |
| `CoCreateInstance`, `SetOutputType`, `SetInputType`, `ICodecAPI::SetValue` | The documented attributes of the H.264 encoder; the VARIANTs are zeroed and get a `VT_UI4` or `VT_BOOL` value only. |
| `MFCreateMemoryBuffer`, `Lock`/`Unlock`, `ProcessInput` | One buffer of exactly the NV12 size, written while locked with a copy of that many bytes from a `Vec` of that length. |
| `ProcessOutput` | One `MFT_OUTPUT_DATA_BUFFER` for stream 0. Its sample and events are taken out of the `ManuallyDrop`s after the call, so they are released once. The data is copied out of the locked contiguous buffer for the length the buffer gives. |

Other points:

- The input is the helper's own capture, scaled; the output goes to the agent like the tiles. Nothing from the network reaches this crate.
- Checked: `cargo clippy -p devicemesh-winvideo -p devicemesh-desktop --target x86_64-pc-windows-gnu -D warnings` on Linux; the conversion and scan tests on Linux; `tests/encode.rs` on the `windows-latest` CI runner, which skips with a message where the runner has no Media Foundation.
- Not checked: a real PC, hardware encoders (not used: the software encoder is synchronous and present on every Windows with Media Foundation), and the frames in Telegram.

## Review: OpenH264 on Linux (2026-12-19)

H.264 in the Linux desktop helpers (ADR 0036) with Cisco's OpenH264 binary, loaded at run time through the `openh264` and `openh264-sys2` crates 0.9.10 (`libloading` feature only). No new `unsafe` in DeviceMesh: the helper keeps `unsafe_code = "forbid"`, and the FFI is the crates' own. A new download: `devicemesh-openh264` fetches the binary from Cisco as root.

| Point | Review |
|-------|--------|
| Which file is loaded | Only `/usr/lib/devicemesh/libopenh264.so.8`, an absolute path, so `dlopen` searches nothing (no `LD_LIBRARY_PATH`, no `RPATH`, no working folder). The helper runs as the signed-in user; before loading it refuses a link, and a file or any folder above it that is not root's or that group or others can write. The crate then reads the file, compares its SHA-256 with its list of Cisco binaries and loads it only on a match. The check and the load read the file twice; only root can change it between them. |
| What the library can do | It runs in the helper's process with the user's rights, like any library. Its trust rests on Cisco's build and the pinned hash, not on a signature: Cisco publishes signed MD5 files, not SHA-256. The hash values in `devicemesh-openh264.sh` are those of `openh264-sys2` 0.9.10 (`src/blobs/hashes-2.6.0.txt`); CI downloads from Cisco and fails on a mismatch. |
| The crates' `unsafe` | `libloading::Library::new` and symbol lookups (bindgen output); `EncoderRawAPI` calls the encoder's vtable, checked for null entries; `EncodeFrame` gets the three I420 planes from `YUVSlices`, which asserts their lengths against the size and strides (the helper's own conversion makes them exactly that size, and a short BGRA frame is an error before that); `Layer::nal_unit` trusts OpenH264's NAL lengths inside its own buffer, copied out at once by `to_vec`. `Encoder` is marked `Send`; the helper uses each encoder on the stream thread only. |
| Input and output | The input is the helper's own capture, scaled; the output goes to the agent like the tiles. Nothing from the network reaches the encoder. |
| The download | Root, only on the person's yes (`devicemesh-pair`, `devicemesh-openh264 on`) and on package updates where the file is already there (`refresh`). HTTPS only (`curl --proto =https --tlsv1.2`), the unpacked file is compared with the pinned SHA-256 for this CPU before it is renamed into place, so a wrong or cut file is never loaded and never replaces a good one. The temporary file is made with `mktemp` in the root-owned target folder; mode 0644, `root:root`. `off` and package removal delete it. |

Other points:

- Checked: `cargo clippy` with and without the `wayland` feature, Windows and macOS cross clippy, `cargo deny check`; the owner check, the colour conversion and the Annex B scan as unit tests; `apps/desktop-helper/tests/openh264.rs` with Cisco's binary on the Linux CI runner; `scripts/install/linux/test-devicemesh-openh264.sh` (wrong hash, not bzip2, right file); a real `devicemesh-openh264 on` and removal in the release workflow's package test on amd64 and arm64. Locally the same encoder settings were run against OpenH264 built from source (the crate's `source` feature, outside the repository): IDR with SPS and PPS, profile 66, Annex B, no frame delay, an IDR on request.
- Not checked: a real Linux desktop with the frames in Telegram.
