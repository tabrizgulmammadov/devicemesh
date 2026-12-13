# 0023. Event mail sealed to the controller key

- Status: Accepted (2026-12-13, the owner in the task chat: "Butun aciq isleri tamamla")
- Date: 2026-12-13
- Related: ADR 0005 (email event channel, open point), ADR 0006 (signed envelope), ADR 0019 (key rotation), threat T2

## Context

ADR 0005 left one open point: "Encrypt event payloads to the controller key (sealed box) so that a stolen agent credential does not reveal the other devices' addresses." Every agent holds the mailbox app password, and the mail provider reads every message. Today an event mail shows the device's public and local addresses, its VPN state and its OS in plain base64.

What the agent already has: the controller's Ed25519 public key, pinned at pairing (the pairing code carries it). What the bot has: the controller's Ed25519 secret key, and a second one during a key change.

Facts, read 2026-12-13 from the crate sources in the build cache:

- `ed25519-dalek` 3.0.0 has `VerifyingKey::to_montgomery` and `SigningKey::to_scalar_bytes`: the X25519 key pair of the same key. Its comments point to [eprint 2021/509](https://eprint.iacr.org/2021/509) on the security of one key pair for Ed25519 signatures and an X25519 key exchange.
- `curve25519-dalek` 5.1.0 has `MontgomeryPoint::mul_base_clamped` and `mul_clamped` (X25519).
- `aes-gcm` 0.10.3 and `curve25519-dalek` 5.1.0 are already in `Cargo.lock` for both apps (through iroh and `ed25519-dalek`). `hmac` and `sha2` are already used by the protocol crate.

## Decision

The agent encrypts the mail body to its pinned controller key. The signed envelope stays the same and goes inside.

Sealing, in `crates/protocol` (`Envelope::to_sealed_armor`):

1. A new random X25519 key `e` for each mail; `E = X25519(e, 9)`.
2. `S = X25519(e, controller.to_montgomery())`.
3. Header `H = 0x01 || controller Ed25519 public key (32) || E (32)`.
4. Key `K = HMAC-SHA256(key = "devicemesh sealed v1", S || H)`.
5. `AES-256-GCM(K, nonce = 0, plaintext = envelope JSON, aad = H)`. The nonce can be fixed, because `K` is used for one message only.
6. The body is base64url of `H || ciphertext || tag` between `-----BEGIN DEVICEMESH SEALED-----` and `-----END DEVICEMESH SEALED-----`, 76 characters a line.

Opening, in the bot (`Envelope::from_mail`):

- The bot finds its controller key that the header names: the current one or, during a key change, the new one (`Secret::controller_keys`). Another key: rejected.
- `S` that is all zero (a low-order `E`) is rejected.
- Size limit before decoding: the envelope limit (64 KiB) plus 81 bytes.
- After decryption the bot verifies the envelope signature exactly as before. Sealing gives secrecy, the signature still gives the device's identity.
- A body with the old `BEGIN DEVICEMESH ENVELOPE` marker is still read, for agents built before this change. A later ADR can drop it.

Every mail the agent sends is sealed: events and the pairing request.

## Consequences

- Someone with the mailbox password or at the mail provider sees only the subject and headers: device ID, event type, alias, owner ID. Not the addresses. Threat T2 is smaller.
- The subject and headers still show the alias and the event type. They stay, because the bot searches by subject and the owner reads the subject. An owner who wants less can choose a neutral alias.
- During a controller key change (ADR 0019), a device seals to whichever key it has pinned, and the bot holds both. After `rotate-controller-key --finish` deletes the old key, old mail sealed to it cannot be read again. The bot rebuilds state from the journal (ADR 0008), not from old mail, so this changes nothing in normal use. A restore from an old mailbox only loses those old events.
- A stolen controller key (T19) also reads all sealed mail, past and future. A new controller key protects new mail only.
- A compromised agent can still send mail; the bot still checks the signature and the registry.
- No new package in `Cargo.lock`. The protocol crate now names `aes-gcm` and `curve25519-dalek` directly.

## Alternatives

- `crypto_box` (libsodium sealed box) crate: a new package for about 30 lines of own code over crates already in the tree.
- A separate X25519 key for the controller in the pairing code: a cleaner key split, but a new pairing code format and a migration for every paired device. The shared key pair is covered by eprint 2021/509.
- age format: a new crate and a format with features the bot does not need.
- Encrypt only the addresses: more code paths, and the next new field would leak again.
