# 0022. Controller key backup and move to another host

- Status: Accepted (2026-12-13, the owner in the task chat: "Butun aciq isleri tamamla")
- Date: 2026-12-13
- Related: ADR 0008 (local files), ADR 0019 (key rotation), ROADMAP Phase 3

## Context

The controller key lives only in the bot `secret` file on one host. If that disk dies, every device must pair again. The owner also has no supported way to move the bot to a new computer: copying the folder by hand works, but the copy is plain text with the controller key, the bot token and the mailbox app password.

Needs:

- A backup that is safe to keep on a USB stick or in cloud storage.
- A restore that never mixes two installations.
- No new server and no account (hard constraint 1).

## Decision

Two new bot commands:

- `devicemesh-bot backup --out FILE` writes one encrypted file with the installation: `config.toml`, `secret`, `journal.jsonl`, `state.json` and their `.bak` copies. The rotated journals (`.1`, `.2`) stay behind; they are only an audit trail.
- `devicemesh-bot restore --from FILE` writes those files into the `--config` folder. It refuses a folder that already has a `secret`, `secret.bak` or `journal.jsonl`.

Both read the passphrase from `DEVICEMESH_BACKUP_PASSPHRASE`, like the other secrets, so it is never in the shell history or a process list. The bot refuses a passphrase under 12 characters.

File format (version 1):

| Bytes | Field |
|-------|-------|
| 6 | `DMBK1\n` |
| 4, 4, 4 | Argon2id memory in KiB, passes, lanes (big-endian) |
| 16 | random salt |
| 12 | random nonce |
| rest | AES-256-GCM ciphertext and tag of a JSON object `{"v":1,"files":{name: text}}` |

- The key is Argon2id (version 0x13) of the passphrase, 32 bytes. The cost is 64 MiB, 3 passes, 1 lane: RFC 9106 section 4, second recommended option, with one lane. A release build takes about 0.15 s on the build host (2026-12-13).
- The whole header is the AAD, so a changed cost, salt or nonce fails the tag check.
- On open, the bot refuses a cost outside 8 KiB–1 GiB, 1–10 passes, 1–8 lanes, so a crafted file cannot make it use all memory.
- A restored file is written with `write_atomic`: mode 0600 on Unix.

Move to another host:

1. Old host: `devicemesh-bot backup --out devicemesh.backup`.
2. Stop the bot on the old host for good (stop and disable the service).
3. New host: `devicemesh-bot restore --from devicemesh.backup`, then `run` or the install script.
4. Delete the bot folder on the old host.

Devices need no change: the controller key, the Device IDs and the pinned keys stay the same. The bot reaches each device by its last known address, and the agent checks the controller key only.

## Consequences

- The backup file plus its passphrase is the whole controller: the key, the bot token and the mailbox app password. Threat T29.
- Two bots must never run with the same bot token. Telegram gives one of them `409 Conflict`, and both would read the mailbox. Step 2 is the owner's job; the bot cannot see the other host.
- A backup is a point in time. Devices paired or revoked later are not in it. Restoring an old backup brings back a revoked device as authorized; the agent's own state does not change this. The owner should make a new backup after each pairing or revoke.
- A backup taken during a controller key change (ADR 0019) holds both keys and works the same way.
- New crate: `argon2` 0.6.0 (adds `blake2`, `password-hash`, `phc` to `Cargo.lock`). `aes-gcm` and `getrandom` were already in the tree. See DEPENDENCIES.md.

## Alternatives

- Plain copy of the folder: the copy is as secret as the host. Rejected as the supported way, still possible.
- age or minisign format: one more tool for the owner. A single file that the bot reads is simpler.
- scrypt or PBKDF2: Argon2id is the RFC 9106 recommendation; both alternatives would also be new crates.
- Backup to the mailbox: the mailbox is a third party and the backup would leave the owner's control. Rejected.
