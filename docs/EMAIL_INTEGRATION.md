# Email integration

Status: Phase 1. Decision: ADR 0005.
Implemented and tested with a stub transport (Windows): agent outbox (`Queued`/`Sent`/`Replaced` records), message format, envelope armor (`Envelope::to_armor`, `Envelope::from_armor` in `crates/protocol`), `devicemesh-agent send`.
Real Gmail: the owner ran `apps/agent/tests/live_mail.rs` on 2026-12-04 (Windows, `smtp.gmail.com:465`). The `PAIR_REQUEST` email arrived in `devicemesh.app@gmail.com`. Folder (Inbox, All Mail or Spam) and kept headers: not checked yet. Bot IMAP read (Windows tests with built mail; live read-only check on Gmail passed 2026-12-04): `apps/telegram-bot/src/mail.rs`. Every 120 s the bot opens the `\All` folder (RFC 6154; Gmail `[Gmail]/All Mail`) read-only with `EXAMINE`, searches `SUBJECT "[DeviceMesh]" FROM "<mailbox>"` after the last UID (agents send from the mailbox to itself; other senders are noise, security audit M3), reads at most 200 messages of at most 128 KiB each with `BODY.PEEK`, verifies them, and saves the registry and the read position together in `state.json`. The envelope is found in the raw message text, so a provider that re-encodes the body (base64, quoted-printable) is not supported yet.
Labels (code done 2026-12-08, Windows unit test only, live check not run): after the state is saved, the bot opens a second session, and only if the server has `X-GM-EXT-1` it `SELECT`s the `\All` folder, checks `UIDVALIDITY`, runs `CREATE` and `UID STORE +X-GM-LABELS` for the mail of applied events (`mail::add_labels`). A failed label waits in bot memory and is tried again at each poll while `UIDVALIDITY` stays the same (`mail::PendingLabels`, Windows unit test, 2026-12-11). A bot restart drops it; the event stays applied. Other providers (code done 2026-12-13, tests with a fake IMAP server only, live check not run): the bot `CREATE`s the folder `DeviceMesh<d>Devices<d><DeviceId>` with the server's hierarchy delimiter `<d>` from `LIST`, then `UID COPY`s the mail into it; the mail also stays in its folder (no `MOVE`). If `CREATE` fails and the folder is not in the `LIST`, or the namespace is flat, the server gets no view and nothing waits for a retry (`mail::add_views`).
Send budget, retry backoff and replacement of an older unsent `IP_CHANGED`/`VPN_CHANGED` (2026-12-09, Windows unit tests with a stub transport): `mail::flush` and `mail::send_loop` in `apps/agent`. When the outbox is empty, `send_loop` waits until `run` queues a new event (`IP_CHANGED` after a network change, 2026-12-09).
Not implemented: outbox limit (200 events or 7 days) and the dropped-event count. They cannot trigger yet: replacement keeps at most one unsent event of each replaceable type, and the only drop is of those types.

IMAP IDLE (code done 2026-12-13, tests with a fake IMAP server only, live check not run): besides the read every 120 seconds, the bot holds a third session that `EXAMINE`s the `\All` folder (else `INBOX`) and waits in `IDLE` (RFC 2177), renewed every 25 minutes. A new message (`EXISTS`) starts a read at once and restarts the 120-second timer; flag changes do not. A server without `IDLE` gets only the timed reads. A lost session comes back after 1 s, doubling up to 5 minutes (`mail::watch`, `watch_mail` in `main.rs`).

## Roles

| | Agent | Bot |
|---|-------|-----|
| Protocol | SMTP submission with TLS | IMAP with TLS |
| Does | Sends signed events from the outbox | Reads, verifies, routes by `DeviceId`, labels |
| Never | Reads the mailbox. Receives commands. | Sends commands by email |

## Logical channels

```text
DeviceMesh/
└── Devices/
    ├── <DeviceId of OFFICE-PC>/
    ├── <DeviceId of LAPTOP>/
    └── <DeviceId of SERVER-01>/
```

A channel is the set of verified events with one `device_id`. It exists in the bot registry. A mailbox label or folder is an optional view of it.

| Provider type | View | How |
|---------------|------|-----|
| Gmail | Label `DeviceMesh/Devices/<DeviceId>` | Bot creates the label with IMAP `CREATE` and adds it with `STORE +X-GM-LABELS` ([Google](https://developers.google.com/workspace/gmail/imap/imap-extensions)) |
| IMAP with folder creation | Folder `DeviceMesh/Devices/<DeviceId>` | Bot `CREATE`, then `COPY` (or `MOVE` if supported, RFC 6851) |
| IMAP without folder creation | None | Bot uses the subject tag and the verified payload only |

No provider-side filter is needed. Gmail filters cannot be made over IMAP.

## Message format

Subject:

```text
[DeviceMesh][<DeviceId>][<EVENT_TYPE>] <alias>
```

Example: `[DeviceMesh][3f9a1c2e-7b4d-4e8a-9c1f-2d5e6a7b8c9d][IP_CHANGED] OFFICE-PC`

Headers:

```text
X-DeviceMesh-User-ID: <OwnerId>
X-DeviceMesh-Device-ID: <DeviceId>
X-DeviceMesh-Event-ID: <EventId, UUID v7>
X-DeviceMesh-Event-Type: <EVENT_TYPE>
X-DeviceMesh-Schema-Version: 1
```

Body: one `text/plain` part. It contains the envelope (ADR 0006), encrypted to the pinned controller key (ADR 0023), as base64url between two marker lines, with lines of at most 76 characters:

```text
-----BEGIN DEVICEMESH SEALED-----
AQ3x...
-----END DEVICEMESH SEALED-----
```

The decoded bytes are `0x01`, the controller Ed25519 public key (32 bytes), an ephemeral X25519 key (32 bytes), then the AES-256-GCM ciphertext and tag of the envelope JSON. ADR 0023 has the key derivation. The bot refuses the older plain form (the envelope JSON as base64url between `-----BEGIN DEVICEMESH ENVELOPE-----` and `-----END DEVICEMESH ENVELOPE-----`): every released agent seals its mail (audit N4, 2026-12-19).

Headers and the subject are hints for search and for the owner's view. The bot trusts only the verified envelope. If the `X-DeviceMesh-Device-ID` header names another device than a verified event, the event still counts (only that device's key signed it, about itself), and the bot sends the owner a security note. The header is compared only after verification, so forged mail cannot make the bot send notes.

## Event body

```json
{
  "owner_id": "uuid",
  "device_id": "uuid",
  "event_id": "uuid v7",
  "event_type": "IP_CHANGED",
  "seq": 1764849600123,
  "boot_id": "string",
  "created_at": 1764849600123,
  "agent_version": "0.1.0",
  "data": { }
}
```

`seq` rule: `seq = max(last_seq + 1, now_ms)`. One counter per agent is used for email events, `Hello` and live results. The agent stores `last_seq` in `state.json` before it queues the event. If `state.json` is lost but the clock is right, `seq` still grows. If the clock also goes back, the new events go into the device history but do not change state fields that a higher `seq` set. The bot tells the owner that the device reports a `seq` regression.

## Event types

| Type | When | `data` |
|------|------|--------|
| `PAIR_REQUEST` | `devicemesh-agent pair` | `pairing_id`, alias, OS, OS version, agent version, public key, addresses, MAC (ADR 0004 pairing path) |
| `BOOT` | New boot marker | boot time, addresses, recovered operations |
| `RECOVERED` | Agent crash restart (reason `agent_crash`, outage length 0 because the crash time is not known), or network outage of 30 minutes or more (reason `network_outage`, outage length from the first failed STUN ask to the first answer, also across an agent restart on the same boot: see "Network outage and agent restarts") | reason, outage length, addresses, recovered operations |
| `IP_CHANGED` | Address set changed and stable for 60 seconds | all addresses, discovery time |
| `VPN_CHANGED` | VPN interface up or down | VPN addresses |
| `AGENT_UPDATED` | Version differs from the stored one | old and new version |
| `SECURITY` | Rejected command, state reset, many failed connections | type, count |
| `OPERATION_RESULT` | Result that the bot could not receive live | command ID, state |

### Network outage and agent restarts

The agent keeps the time of the first failed STUN ask of an outage in `state.json` (`offline_since`, ADR 0008), from that ask until the outage is over and its `RECOVERED` event is in the outbox. So an outage keeps its start across an agent restart on the same boot (crash, kill, service restart or clean stop):

| Case | Events |
|------|--------|
| Agent restarts during an outage, network back after it | One `RECOVERED` (`network_outage`) when the network returns, with the length from the first failed ask before the restart. A crash also gives `RECOVERED` (`agent_crash`, length 0) at the start. |
| Network back at the first ask of the start | Same rule. After a crash the start queues both, `agent_crash` first, then `network_outage`. Each reports one fact and only `network_outage` carries the length, so the outage is never counted twice. The bot handles both reasons the same way (addresses and recovered operations). |
| Outage shorter than 30 minutes in all | Nothing. |
| The device booted during the outage | `BOOT` only. The outage start of the old boot is dropped and `BOOT` carries nothing about it: an outage after the boot is measured from its own first failed ask. |
| The stored start is after now (the clock went back) or before this boot (the clock jumped forward) | Nothing, and the start is dropped. Clock checks use the boot time with 2 minutes of tolerance (as for power results, ADR 0006). |

Limits: time while the agent did not run counts as outage, because the agent cannot tell when the network came back; a long clean stop during an outage therefore gives a long length. A clock jump forward after the outage started, but less than the time since the boot, is not detected. A `state.json` of an older agent has no `offline_since` and loads as "no outage"; an older agent ignores the field.

No event carries the display report (ARCHITECTURE.md, "Display information"): it travels only in `Hello`, so it costs no email of the daily send budget. A session that starts or ends or a monitor change sends no mail.

## State rebuild in the bot

```mermaid
flowchart TD
    F[Fetch new UIDs after last processed UID] --> P[Parse envelope with size limit 64 KiB]
    P -->|bad| Q[Quarantine, count]
    P --> PR{kind = pair?}
    PR -- yes --> PP[Pairing path, ADR 0004]
    PR -- no --> K{Signer is a known key?}
    K -- no --> Q
    K -- yes --> S{Signature valid?}
    S -- no --> Q
    S -- yes --> M{"registry[body.device_id].key == signer,<br/>headers match body?"}
    M -- no --> Q
    M -- yes --> A{Device authorized?}
    A -- pending --> Q
    A -- revoked --> Q
    A -- authorized --> D{event_id seen before?}
    D -- yes --> X[Skip, duplicate]
    D -- no --> H[Append to device history]
    H --> U[For each field: update only if seq > field seq]
    U --> L[Add label, store last UID]
```

| Case | Result |
|------|--------|
| Same email twice | `event_id` seen, no change |
| Old `IP_CHANGED` after a newer one | History gets the event. Current IP does not change. |
| Email from a revoked device | Quarantine, `SECURITY` note to the owner |
| Device A signs an event that names device B | Quarantine, `SECURITY` note to the owner |
| Event from a `pending` device | Kept in quarantine. Applied in `seq` order after approval. |
| Mailbox `UIDVALIDITY` changed | Read all DeviceMesh mail again. Deduplication by `event_id` makes it safe. |
| Missing events | Shown as a gap only if a later event reports it. The registry keeps the newest known values. |
| Provider outage | Agents keep events in the outbox. Bot retries IMAP with backoff. |
| Device offline | No events. `last_seen_at` shows how old the data is. |

The bot never reads "the newest mail in the mailbox" to get a device IP. It reads the field of that device in the registry.

## Delivery policy on the agent

- Outbox on disk. An event is in the outbox before the agent tries to send it.
- Retry: exponential backoff from 30 seconds to 1 hour, with ±20 % jitter. Keep at most 200 events or 7 days. On overflow, drop the oldest event of a replaceable type (`IP_CHANGED`, `VPN_CHANGED`) and count the drop.
- Send budget: 20 emails per day per device (config `send_budget_per_day`), counted over the last 24 hours. When the budget is used up, the next email waits until the oldest counted email is 24 hours old. Order is kept: a waiting event is never skipped. A budget of 0 sends nothing.
- Replaceable types: an unsent event is replaced by a newer unsent event of the same type before each send, also when the budget is not used up. The newer event carries the current values, so the older one adds nothing.
- Never dropped and never replaced: `PAIR_REQUEST`, `BOOT`, `RECOVERED`, `SECURITY`, `OPERATION_RESULT`. Results of several commands can go into one `OPERATION_RESULT` email.
- An event leaves the outbox only after the SMTP server accepts it. A result also leaves the agent's unacknowledged list only after the bot acknowledges it (ADR 0006).
- Gmail account limit: 500 emails per day ([Google](https://support.google.com/mail/answer/22839)).
- No heartbeat emails.

## New mailbox app password

After a new app password, the bot and every agent need it. The bot: run its setup again with the new
password. An agent keeps its identity; `set-mail-password` checks the sign-in with the new password,
saves it in the secret file and keeps the file's owner. Run it as root or an administrator, then restart
the agent service. The password comes from `DEVICEMESH_MAIL_PASSWORD`, read with a hidden prompt, so it is
not in the shell history or the process list.

- macOS:
  ```
  sudo sh -c 'printf "Mailbox app password: "; stty -echo; read -r p; stty echo; echo; DEVICEMESH_MAIL_PASSWORD=$p devicemesh-agent --config "/Library/Application Support/DeviceMesh/agent" set-mail-password' && sudo launchctl kickstart -k system/devicemesh.agent
  ```
- Linux: the same with `--config /var/lib/devicemesh`, then `sudo systemctl restart devicemesh-agent`.
- Windows, in PowerShell as administrator:
  ```
  $s = Read-Host "Mailbox app password" -AsSecureString; $env:DEVICEMESH_MAIL_PASSWORD = [Net.NetworkCredential]::new("", $s).Password; & "$env:ProgramFiles\DeviceMesh\devicemesh-agent.exe" --config "$env:ProgramData\DeviceMesh\agent" set-mail-password; Remove-Item Env:DEVICEMESH_MAIL_PASSWORD; Restart-Service DeviceMeshAgent
  ```

## Provider support

| Provider | Status | Reason | Source |
|----------|--------|--------|--------|
| Gmail (personal) | Target for MVP | App password with 2-Step Verification | [Google](https://support.google.com/accounts/answer/185833) |
| Fastmail | Expected to work | App passwords, can limit scope. Not on Basic plans. | [Fastmail](https://www.fastmail.help/hc/en-us/articles/360058752854-App-passwords) |
| iCloud Mail | Expected to work | App-specific passwords, max 25 active | [Apple](https://support.apple.com/en-us/102654) |
| Yahoo | Expected to work | App passwords, "not available for every account" | [Yahoo](https://help.yahoo.com/kb/SLN15241.html) |
| Outlook.com | Not supported | Basic auth ended 2024-09-16 | Microsoft (ADR 0005) |
| Proton | Not supported in MVP | Needs the paid Bridge. Not verified. | — |

"Expected to work" means not tested.

## Open checks for Phase 1 (with the development mailbox)

The owner runs `cargo test -p devicemesh-bot --test live_imap -- --ignored --nocapture` with `DEVICEMESH_MAIL_PASSWORD` set. It is read-only and prints the answers.


Results of the owner's run on 2026-12-04 (Windows, `imap.gmail.com:993`, one `PAIR_REQUEST` mail from the agent live test):

| Check | Result |
|-------|--------|
| Gmail keeps the five `X-DeviceMesh-*` headers | Yes |
| Where self-sent mail appears | `INBOX` and `[Gmail]/All Mail` (found by `\All`). Not in `[Gmail]/Spam`. |
| Envelope found in the raw message | Yes, without MIME decoding |
| `UID SEARCH SUBJECT "[DeviceMesh]" FROM "<mailbox>"` finds the mail | `SUBJECT`: yes (2026-12-04). `FROM` (2026-12-14): not checked on real Gmail |
| Post-login `CAPABILITY` | CONDSTORE, UIDPLUS, MOVE, X-GM-EXT-1, SPECIAL-USE, IDLE: all present |
| Nested labels with `/` over IMAP | Not checked. Code done; the owner runs `cargo test -p devicemesh-bot --test live_imap gmail_labels -- --ignored --nocapture` (writes one label) |
| Spam marking over time and with many devices | Not checked (one message only) |
