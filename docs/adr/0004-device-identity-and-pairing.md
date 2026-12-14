# 0004. Device identity, owner identity and pairing

- Status: Accepted (owner, 2026-12-04)
- Date: 2026-12-04

## Context

One owner has many devices. Each device needs an immutable ID, its own key, and its own authorization and revocation.
A device alias can collide and can change. The email sender, the Telegram name and the IP address are not identity.

## Decision

### Identifiers and keys

| Name | Type | Created by | Changes? | Stored in |
|------|------|-----------|----------|-----------|
| `DeviceId` | Random UUID v4 | Agent, at first install | Never | Agent secret file (with the device key), bot registry |
| Device key | Ed25519 key pair | Agent, at first install | Rotation only (signed by old key) | Agent secret store |
| `OwnerId` | Random UUID v4 | Bot, at `devicemesh-bot init` | Never | Bot state, each agent config |
| Controller key | Ed25519 key pair | Bot, at init | Rotation only | Bot secret store |
| Owner Telegram ID | Integer from Telegram | Telegram | Only by explicit re-binding | Bot state |

- The device key is also the iroh `SecretKey`, so the iroh `EndpointId` is the device public key. One key per device, one identity to revoke.
- Every application-level signature covers a domain prefix (`devicemesh/v1/event`, `devicemesh/v1/command`, `devicemesh/v1/result`, `devicemesh/v1/pair`). A signature for one purpose then never verifies for another purpose. TLS signatures inside iroh use their own context strings.
- The `DeviceId` is random, not derived from the key. Key rotation then keeps the `DeviceId`.

### Bind the owner's Telegram account

1. The owner runs `devicemesh-bot init` on the controller host. The bot creates the controller key and prints a one-time link `https://t.me/<bot>?start=<token>`. The token is 32 random bytes in base64url (43 characters). The limit for a start payload is 64 characters of `A-Za-z0-9_-` ([features](https://core.telegram.org/bots/features)).
2. The owner opens the link in Telegram. The bot binds the numeric Telegram user ID that sent `/start <token>`.
3. The token expires after 10 minutes and works once.

### Pair a device

```mermaid
sequenceDiagram
    actor O as Owner
    participant B as devicemesh-bot
    participant A as devicemesh-agent (new device)
    participant M as Owner mailbox
    O->>B: /pair
    B->>O: Pairing code (controller key, OwnerId, one-time secret, expiry)
    O->>A: devicemesh-agent pair <code>  (local, with admin rights)
    A->>A: Create DeviceId and device key. Pin controller key.
    A->>O: Show device fingerprint on the local screen
    A->>M: PAIR_REQUEST, signed by device key, MAC with one-time secret
    M->>B: IMAP read
    B->>B: Verify signature and MAC. Check expiry and single use.
    B->>O: "Approve OFFICE-PC, fingerprint 7K3M-Q9XA-...?"
    O->>B: Approve (after comparing the fingerprint)
    B->>B: Add device to registry as authorized
```

#### Pairing path (the only exception to "signer must be in the registry")

- The pairing code contains: `pairing_id` (16 random bytes), `pairing_secret` (32 random bytes), `owner_id`, the controller public key, `expires_at`.
- `PAIR_REQUEST` body: `pairing_id`, `owner_id`, `device_id`, device public key, alias, OS, OS version, agent version, addresses, `created_at`, and `mac`.
- `mac = HMAC-SHA256(pairing_secret, "devicemesh/v1/pair-mac" || pairing_id || owner_id || device_id || device_public_key || expires_at)`.
- The bot accepts a `PAIR_REQUEST` only if: `pairing_id` is open and not expired, the MAC is valid, the envelope signature verifies with the public key inside the body, and `device_id` is new. Then the bot closes the `pairing_id` and creates the device as `pending`.
- A `pending` device can send nothing else that the bot uses. Its other events are kept in quarantine and applied after approval, in `seq` order.
- After approval the device is `authorized`, `registered_at` is the approval time, and the bot dials the agent with the addresses from the request. No `REGISTERED` email exists. Agents do not read mail, so they cannot learn about the approval by email.

What each step proves:

- The MAC proves that the sender saw the pairing code from the owner's Telegram chat.
- Sending the email proves nothing: any sender can mail the mailbox. Email is only the transport; the MAC, the signature and the owner's approval are the controls. The bot reads only mail whose `From` is the mailbox, to drop noise; `From` can be forged (security audit M3, 2026-12-14).
- The fingerprint comparison stops a second machine that also has the code.
- Pairing uses email, so it works before any P2P path exists.

### Revocation

- The owner runs `/revoke <device>`. The bot marks the `DeviceId` as revoked in its registry. Events and results from that device are then rejected and logged.
- Other devices do not change. Their keys and their entries are separate.
- A revoked device cannot pair again with the same `DeviceId`. Reinstall creates a new `DeviceId`.
- The mailbox password on the revoked device stays valid. ADR 0005 covers this risk.

### Key rotation

ADR 0019 (Accepted 2026-12-13) replaces the two lines that stood here: the owner starts a device key change from the bot (`/rotatekey`, or "New key" in the Mini App), and a controller key change with `devicemesh-bot rotate-controller-key` on the controller host. Both are implemented.

### Recovery

| Case | Behavior |
|------|----------|
| Device lost or stolen | `/revoke`. Change the mailbox password if the device held it. |
| OS reinstalled, local key deleted | Device pairs again and gets a new `DeviceId`. Revoke the old entry. |
| Device key compromised | Same as lost device. |
| Owner loses Telegram account | On the controller host, run `devicemesh-bot rebind-owner` (local admin). It prints a new start link. |
| Controller host lost | Install the bot again and pair each device again. Controller key backup and restore is Phase 3. |
| Mailbox password changed | Enter the new app password on each agent locally, and on the controller host with `devicemesh-bot set-mail-password`. Gmail revokes all app passwords when the account password changes ([Google](https://support.google.com/accounts/answer/185833)). |

## Alternatives

| Option | Result | Reason |
|--------|--------|--------|
| `DeviceId` = hash of the public key | Rejected | Key rotation would change the ID. |
| Separate transport key and signing key | Rejected for MVP | Two keys to store, rotate and revoke for the same identity. Domain prefixes prevent cross-use. |
| Pairing through Telegram only | Rejected | The agent has no Telegram access (ADR 0001). |
| Trust on first use without a fingerprint check | Rejected | A second device with the same code could pair first. |

## Limits and open points

- An attacker who controls the owner's Telegram account and has the mailbox app password can pair a machine of their own. That rogue device can send events only about itself and gets only commands addressed to its own `DeviceId`. It cannot forge events of other devices or receive their commands. It can confuse the owner with a similar alias.
- Multi-owner devices are out of scope.
