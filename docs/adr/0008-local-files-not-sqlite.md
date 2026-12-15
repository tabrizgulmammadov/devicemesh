# 0008. Local persistence: TOML config, JSON state, JSON-lines journal

- Status: Accepted (owner, 2026-12-04)
- Date: 2026-12-04

## Context

Each agent keeps its identity reference, config, current state, an event outbox and an operation journal.
The bot keeps its config, the device registry, the mailbox read position and the command journal.
There is no central database. The data is small: tens of devices, hundreds of records per week.

## Decision

| File | Format | Write method | Owner |
|------|--------|--------------|-------|
| `config.toml` | TOML, no secrets | Written by the installer and by `pair` | Agent, bot |
| `secret` | Platform-protected blob (ADR 0007). Agent: `DeviceId`, device key, app password. Bot: controller key, bot token, app password | Atomic replace | Agent, bot |
| `state.json` | JSON with `schema_version` | Atomic replace | Agent, bot |
| `journal.jsonl` | One JSON record per line, with a CRC32 of the line | Append and fsync | Agent, bot |
| `outbox.jsonl` | One pending email event per line | Append and fsync. Compacted by atomic replace | Agent |

### Atomic replace

1. Write `state.json.tmp`.
2. Flush the file to disk (fsync, or `F_FULLFSYNC` on macOS).
3. Keep the previous file as `state.json.bak`.
4. Rename the temp file over `state.json`. On Linux and macOS, fsync the directory.

POSIX `rename` replaces the target atomically ([rename(2)](https://man7.org/linux/man-pages/man2/rename.2.html)).
Microsoft documents no atomic guarantee for `MoveFileEx` or `ReplaceFile`, and `ReplaceFile` has partial failure states ([MoveFileEx](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-movefileexw), [ReplaceFile](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-replacefilew)).
So, on start: if `state.json` does not parse, load `state.json.bak`, then replay the journal records that are newer than the state.

Security decisions are never only in `state.json`. The bot writes owner binding, device approval and device revocation to its journal first, and `state.json` is a cache of the journal. A `.bak` that is one version old therefore cannot undo a `/revoke`.

If both state files fail:

- Agent: start with empty state. `DeviceId` and the device key are in the secret file, so the identity stays. `seq` continues from the clock (see `docs/EMAIL_INTEGRATION.md`). Send a `SECURITY` event of type `state_reset`.
- Bot: rebuild the state from the full journal. If the journal is also damaged, stop with a clear error. Never start with an empty registry, because that would drop the owner binding and all revocations.

### Journal

- A torn last line (no newline, or a CRC mismatch) is cut off at start. Earlier lines stay.
- A failed append (for example on a full disk, which can take the first part of a line) is cut back to the length before it, so the next record never follows a broken line (2026-12-15, `crates/store/tests/disk_full.rs`).
- The journal rotates at 1 MiB. Keep two old files. Before a file is deleted, the data still needed is copied into a new snapshot record at the start of the current journal: command IDs of the last 7 days, and on the bot, the owner binding and the authorization state of each device.

### Paths

| | Agent (service) | Bot |
|---|-----------------|-----|
| Windows | `%ProgramData%\DeviceMesh\` | `%ProgramData%\DeviceMesh\bot\` |
| Linux | `/etc/devicemesh/` (config), `/var/lib/devicemesh/` (state) | `/etc/devicemesh-bot/`, `/var/lib/devicemesh-bot/` |
| macOS | `/Library/Application Support/DeviceMesh/` | `/Library/Application Support/DeviceMesh/bot/` |

The requirements name `~/.config/devicemesh/`. That is a user-level path. A service that starts before login has no user home, so the service uses the system paths above. `~/.config/devicemesh/` is for a user-level install and for development.

## Alternatives

| Option | Result | Reason |
|--------|--------|--------|
| SQLite (rusqlite 0.43.0, bundled) | Rejected for MVP | Needs a C compiler for cross builds. Has its own corruption causes ([howtocorrupt](https://sqlite.org/howtocorrupt.html)). No query need. |
| redb 5.0.1 | Rejected for MVP | A dependency for a problem that two file types solve. |
| One JSON file for everything | Rejected | Rewriting the whole file for each journal record costs more and loses history on a torn write. |

## Consequences

- Each file is readable with a text editor, which helps support.
- A schema change needs a migration function per `schema_version`. Unknown newer versions stop the program with a clear error, so an older binary never damages newer data.
- Backup: copy the directory while the service is stopped. The `secret` file on Windows cannot be restored to another machine (DPAPI). This is intended.

## Revisit

Move to SQLite if the bot needs queries over history that are slow with files, for example more than 100 devices.

## Amendment (security audit M1, 2026-12-14)

The `secret` file keeps no `.bak` copy. `save_secret_json` writes it like any state file, then removes the `.bak` file after the good write, so a key that rotation replaced (ADR 0019) does not stay on disk. A crash during the write still leaves one readable copy. A damaged `secret` file has no fallback: restore it from a backup (ADR 0022).
