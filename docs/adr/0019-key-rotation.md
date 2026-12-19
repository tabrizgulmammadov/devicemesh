# 0019. Key rotation for the device key and the controller key

- Status: Accepted (2026-12-13, the owner accepted it in the task chat). Device key and controller key: implemented.
- Date: 2026-12-13

## Context

ADR 0004 names key rotation as Phase 3 and gives only one line for each key. SECURITY.md lists "Signed rotation, Phase 3" for both keys. THREAT_MODEL T19 names controller key rotation as a mitigation. Today the only way to change a key is to pair the device again, which gives a new `DeviceId` and loses its history (ADR 0004, Recovery).

Facts from the code (2026-12-13):

- The device key is also the iroh `SecretKey`, so a new device key is a new iroh `EndpointId`. The agent must bind its endpoint again after the change.
- The controller key is also the bot's iroh identity. The agent closes any connection whose peer key is not the pinned `controller_key` from its `config.toml` (`apps/agent/src/node.rs`).
- Agents send events by email, signed by the device key, and can be offline for days. Events signed by the old key can still be in the mailbox when the new key is active.
- `Op` is a list of plain values with no data (`crates/protocol/src/msg.rs`). A new key cannot ride inside an `Op`.
- `Ack` is its own envelope kind on its own stream (ADR 0006). This is the pattern for a new message.

## Decision

### Device key

```mermaid
sequenceDiagram
    actor O as Owner
    participant B as devicemesh-bot
    participant A as devicemesh-agent
    participant M as Mailbox
    O->>B: Rotate key (Mini App, warning, ADR 0018)
    B->>B: journal CommandSent (op RotateKey)
    B->>A: Command RotateKey, signed by the controller
    A->>A: new key; one atomic write: new key + KEY_ROTATED in the outbox
    A->>B: Result: new public key + proof, signed by the old key
    A->>M: KEY_ROTATED, signed by the old key (same content)
    A->>A: switch to the new key, bind the endpoint again
    B->>B: journal KeyRotated, registry key = new key
    B->>O: "OFFICE-PC has a new key. Fingerprint: ..."
```

1. Only the owner starts it, from the bot: a Mini App action with a warning (ADR 0018) and the text command `/rotatekey NAME`. The bot journals `CommandSent` with a new `Op::RotateKey` before the dial (ADR 0006).
2. The agent creates the new key and stores it in the secret file together with a rotation mark (one atomic write). It then queues a `KEY_ROTATED` event, journals the result and clears the mark. At the next start a mark that is still there finishes these steps, so a crash at any point leaves either the old key with no change, or the new key with the event and the result. The event carries the `command_id`, the old and the new public key, and a proof: a signature by the new key over `devicemesh/v1/rotate`, the `DeviceId`, both public keys and the `command_id`. The old key signs the event.
3. The agent answers with the same content in the result, then switches to the new key and binds its endpoint again.
4. The bot accepts the change, from the result or from the email, whichever comes first, only if both signatures verify and the `command_id` is a `RotateKey` that the bot journaled for that device. A `KEY_ROTATED` without a matching command is logged and shown to the owner as a warning. It changes nothing.
5. The bot journals `KeyRotated`, sets the new key in the registry and keeps the old key as `retired_key` only to verify email events with a `seq` lower than the `seq` of `KEY_ROTATED`. Newer events signed by the old key are rejected.
6. The reply shows the new fingerprint. The `DeviceId` and the history stay.

### Controller key

Status: implemented 2026-12-13 as below, with these details:

- The secret file holds both keys; the journal says which one is current (`controller_rotation_started`, `controller_key_switched`, `controller_rotation_finished`). A crash between the two files leaves both keys, and the next command puts each in the role the journal gives it.
- The device moves at the first command the bot sends it: one extra connection with the old key carries `ControllerKey`, then the command goes with the new key. The agent finishes the stream only after `config.toml` holds the new key; only the key text changes in the file, so the owner's comments stay.
- A device that cannot move (agent too old, connection lost) gets the command with the old key, and the owner gets one note per bot run.
- The running bot deletes the old key itself after the last device moved. Pending devices count; revoked devices do not.
- `rotate-controller-key` without `--finish` while a change is open lists the devices on the old key. After `--finish` the registry keeps their old key, and a command to them says that the device must pair again.
- A running bot reads a change started by the command at its next start: the command says to restart it.

1. The owner runs `devicemesh-bot rotate-controller-key` on the controller host (local admin, like `rebind-owner`). The bot creates the new key and keeps both keys in the secret file. New pairing codes carry the new key at once.
2. On the next connection to each authorized device, the bot sends a new envelope kind `ControllerKey`, on its own stream like `Ack`: the new public key and a proof by the new key, signed by the old key. Since audit N5 (2026-12-19) it also carries the agent's `Hello` nonce of that connection, `issued_at` and `expires_at` (at most one minute, the clock skew of commands), all under the old key's signature, and the agent refuses a change for another session, an expired one, or one without these fields (a bot older than this change).
3. The agent checks both signatures, writes the new `controller_key` to `config.toml` atomically, answers, and from then on accepts only the new key.
4. The bot keeps a per-device field `controller_key` in the registry and dials each device with the key that the device has. For the switch it runs two endpoints, one per key.
5. The bot deletes the old key when every authorized device has the new one, or when the owner runs the command with `--finish`. A device that was offline then cannot be reached and must pair again. The bot lists those devices before `--finish` acts.

### Protocol and compatibility

- New: `Op::RotateKey`, envelope kind `ControllerKey`, event `KEY_ROTATED`, signature domain `devicemesh/v1/rotate`.
- An older agent cannot read `RotateKey` or `ControllerKey`. The bot then shows "agent too old for key rotation; update the agent" and changes nothing.

## Alternatives

| Option | Result | Reason |
|--------|--------|--------|
| Pair the device again | Kept as the fallback | Works today. Gives a new `DeviceId`; history and the alias link are lost. |
| Rotation started by the agent (local command), owner approves in the bot | Rejected | ADR 0004 sketched it. A person with the device key can already act as the device; an owner-started rotation needs no extra approval step and cannot be started by mail alone. |
| `KEY_ROTATED` by email only, no result | Rejected | The bot would learn the new key only after the next mail read; dials fail until then. The email stays as the backup path. |
| Agent keeps both device keys until the bot confirms | Rejected | Two iroh identities on one agent, and a confirm message that does not exist yet. The atomic write plus the email gives the same safety. |
| One controller key change for all devices at once, old key deleted at once | Rejected | Offline devices would be lost and need pairing again. |

## Consequences

- Easier: the owner can replace a key that may have been exposed, without losing the `DeviceId`.
- Easier: new pairings use the new controller key at once.
- Harder: the bot runs two endpoints while a controller rotation is open, and the registry gets two key fields per device.
- Harder: three new protocol items, with tests for each failure point (result lost, email lost, crash between the write and the switch).

## Limits and open points

- Rotation does not help when a key is already in the hands of an attacker: the attacker can rotate first, or keep using the stolen key until the rotation. For a known compromise, ADR 0004 Recovery stays: revoke and pair again. For the controller key (T19): pair every device again.
- Crash between the switch and the bot reading the result: the email carries the change. If the mailbox is also unavailable, the device is unreachable until the mail comes. Not tested; it is a design point.
- Controller key change, tested with real endpoints in `apps/telegram-bot/tests/connection.rs`: the agent stores the new key, only the new key connects after it, and a new agent process reads it from `config.toml`.
- Rebind with a new `SecretKey` (iroh 1.6): checked in `apps/telegram-bot/tests/connection.rs`. The UDP port is free only after `Endpoint::close` and after every handle to the old endpoint is dropped. The agent closes the endpoint after the result is sent, drops its handles, tries the same port for 3 s, then takes a free port, which its next address event names.
- Whether a `retired_key` limited by `seq` covers every in-flight email: Not verified.
- Device key: `/rotatekey NAME` (asks to confirm, ADR 0013) and the Mini App action "New key" (confirms in the page, ADR 0018).

## Sources

- ADR 0004, ADR 0006, ADR 0018 in this repository.
- `apps/agent/src/node.rs`, `crates/protocol/src/msg.rs`, `crates/protocol/src/envelope.rs` at commit 4a3a028.
