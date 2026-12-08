# 0006. Signed commands, a session nonce and an operation journal

- Status: Accepted (owner, 2026-12-04)
- Date: 2026-12-04

## Context

Each command must have a unique ID, an authenticated sender, an authorized target, an expiry, replay protection, idempotency, a timeout, a durable result and an audit record.
Restart and shutdown stop the agent before it can report the result.

## Decision

### Envelope

All signed messages (events, commands, results, pairing requests) use one envelope:

```text
Envelope {
  v: 1,                    // envelope schema version
  kind: "event" | "command" | "result" | "pair" | "hello" | "ack",
  signer: <Ed25519 public key, 32 bytes>,
  body: <bytes>,           // UTF-8 JSON of the typed body
  sig: <Ed25519 signature over "devicemesh/v1/" + kind + 0x00 + body>
}
```

- The receiver verifies in this order:
  1. `signer` is a known key in its own registry. Exception: `kind = pair` (see ADR 0004, pairing path).
  2. The signature over the exact `body` bytes is valid. The receiver never serializes the body again before the verification.
  3. The body `device_id` (events, results) maps to exactly this `signer` in the registry: `signer == registry[device_id].public_key`. A valid signature from device A over a body that names device B is rejected and logged as a `SECURITY` note.
  4. The device is `authorized`, not `pending` or `revoked`.
- Timestamps are Unix milliseconds (`u64`). No date library is needed in the protocol crate.

### Command flow

```mermaid
sequenceDiagram
    participant B as Bot (controller)
    participant A as Agent
    participant J as Agent journal (disk)
    B->>A: iroh connect (agent accepts only the pinned controller key)
    A->>B: Hello { device_id, seq, boot_id, session_nonce, unacked_results[] } signed
    B->>A: Ack { command_ids of results now stored by the bot } signed
    B->>A: Command { command_id, target, op, issued_at, expires_at, session_nonce } signed
    A->>A: Verify: signature, target == own DeviceId, not expired, nonce matches, op allowed
    A->>J: If command_id is known, return stored result. Else append ACCEPTED and fsync.
    A->>J: Append EXECUTING (with boot_id) and fsync
    A->>A: Run the operation
    A->>J: Append COMPLETED or FAILED and fsync
    A->>B: Result signed by device key
```

- The agent rejects a command with one of these reasons, in this check order: `wrong_target` (target or owner), `bad_nonce`, `malformed` (expiry before issue time, or a TTL over 60 seconds), `clock_skew`, `expired`. An unknown `op` does not parse, so it is `malformed`. Code: `crates/protocol/src/rules.rs`.
- `command_id` is a UUID v7, so it also sorts by time.
- `expires_at` is at most 60 seconds after `issued_at`. Clock skew between bot and agent is accepted up to 30 seconds. A larger skew gives the error `clock_skew` that the owner sees.
- The session nonce is 16 random bytes that the agent creates for each connection. A command copied from one connection does not work on another connection.
- The journal keeps command IDs for 7 days. With the 60-second expiry, an older command cannot be valid again.
- `Hello` carries every result that the controller has not acknowledged. This is how a result reaches the bot after a reboot or a lost connection. No command is sent again to get a result.

### Restart and shutdown

1. The agent appends `EXECUTING { command_id, op, boot_id_before, started_at, deadline = started_at + 10 min }` and calls fsync.
2. The agent sends `Result { state: "executing" }` to the bot before it calls the OS.
3. The agent calls the OS (ADR 0007).
4. If the OS call returns an error, the agent writes `FAILED` and reports it.
5. If the agent is still running at `deadline`, the OS did not act (for example, `shutdown /a` aborted it). The agent writes `FAILED { reason: "not_executed" }`.
6. After the next start, the agent reads all `EXECUTING` records:

| Record | Boot marker | New boot time | Result |
|--------|-------------|---------------|--------|
| restart or shutdown | Different from `boot_id_before` | Between `started_at` and `deadline`, with 2 minutes clock tolerance | `COMPLETED` |
| restart or shutdown | Different | Outside that window | `UNCERTAIN`: a boot happened, but maybe not from this command |
| restart or shutdown | Same as `boot_id_before` | n/a | `INTERRUPTED`: agent restarted, machine did not |
| any other op | any | n/a | `UNCERTAIN` |

7. The agent reports the result in the `BOOT` or `RECOVERED` email event and in `Hello` on the next connection.

### One state table

| Agent journal record | Bot state shown | Final? |
|----------------------|-----------------|--------|
| (no answer, no path) | `Unreachable` | Yes |
| `REJECTED { expired, clock_skew, bad_nonce, wrong_target, op_not_allowed }` | `Failed` with the reason | Yes |
| `ACCEPTED`, `EXECUTING` | `Executing`. For shutdown: `Executing, device offline as expected` | No |
| `COMPLETED` | `Completed` | Yes |
| `FAILED { os_error, not_executed }` | `Failed` with the reason | Yes |
| `INTERRUPTED` | `Failed: agent restarted, machine did not` | Yes |
| `UNCERTAIN` | `Result uncertain` | Yes |
| No result before the bot timeout | `Timed out`. Changes to the real state if a result arrives later | No |

The bot never shows `Completed` before the target device sends a signed `COMPLETED` record.

### Bot side recovery

The bot writes `{ update_id, command_id, device_id, op, telegram_message_id }` to its journal before it confirms the Telegram update offset and before it dials. After a crash, it reads open operations from the journal and continues them. A Telegram update that is delivered again has a known `update_id`, so it does not create a second command.

### Allowed operations in the MVP

`status`, `uptime`, `net_diag`, `public_ip`, `restart`, `shutdown`. The command has no free-form arguments. The agent rejects any other `op`.

## Alternatives

| Option | Result | Reason |
|--------|--------|--------|
| Rely on iroh peer authentication only, no command signature | Rejected | No durable proof in the audit record. A bug in the connection handling would allow any command. |
| Monotonic counter instead of a nonce | Rejected | Counter state must survive reinstall and restore on both sides. |
| SQLite for the journal | Rejected for MVP | See ADR 0008. |

## Consequences

- An attacker who only records traffic or emails cannot replay a command.
- A duplicate delivery returns the stored result and does not repeat a restart.
- Each command needs a connection first. No path, no command: the bot reports `unreachable`.
