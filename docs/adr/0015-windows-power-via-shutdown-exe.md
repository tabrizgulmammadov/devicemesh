# 0015. Windows restart and shutdown through shutdown.exe with fixed arguments

- Status: Accepted (owner, 2026-12-11)
- Date: 2026-12-08
- Supersedes: the Windows cell "Restart and shutdown" of ADR 0007. The other cells of ADR 0007 stay.

## Context

ADR 0007 says: on Windows, enable `SeShutdownPrivilege` and call `InitiateSystemShutdownExW`.
That needs FFI, which needs `unsafe`. The workspace sets `unsafe_code = "forbid"` (root `Cargo.toml`, `[workspace.lints.rust]`).
A `forbid` lint cannot be allowed again in one module. A Windows API crate would also add a dependency for two calls.

## Decision

The agent runs one fixed program with fixed arguments. Remote input selects only restart or shutdown.

| OS | Program | Arguments |
|----|---------|-----------|
| Windows | `%SystemRoot%\System32\shutdown.exe` | `/r` or `/s`, then `/t 0 /f /d p:0:0` |
| Linux | `/usr/bin/busctl` (ADR 0007, unchanged) | `call org.freedesktop.login1 /org/freedesktop/login1 org.freedesktop.login1.Manager Reboot` or `PowerOff`, then `b false` |
| macOS | `/usr/bin/sudo -n /sbin/shutdown` (ADR 0007, unchanged) | `-r now` or `-h now` |

- The agent reads `SystemRoot` from its own environment. The service manager sets it. If it is missing, the agent uses `C:\Windows`.
- A nonzero exit status is a `FAILED` result with the status and the program's error text. A zero status only means that the OS accepted the request. ADR 0006 still decides `COMPLETED` after the next boot.
- Code: `apps/agent/src/power.rs`, function `command()`, one `cfg` branch per OS.

## Facts behind the decision

Source: [shutdown command](https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/shutdown).

- `/r` restarts after shutdown. `/s` shuts down.
- `/t` sets the time-out. "If the timeout period is greater than 0, the /f parameter is implied." With `/t 0` the agent gives `/f` itself.
- `/f` forces running applications to close without warning users.
- `/d p:0:0` is the reason "Other (Planned)" in the reason table.
- Users must have the "Shut down the system" user right. This is `SeShutdownPrivilege`, which ADR 0007 already grants to the agent account.
- The page does not document exit codes. Not verified: the exit status for each failure.

## Alternatives

| Option | Result | Reason |
|--------|--------|--------|
| `InitiateSystemShutdownExW` through FFI (ADR 0007) | Rejected | Needs `unsafe` in a workspace that forbids it, or a separate crate with its own lint policy. |
| `windows-sys` or `windows` crate | Rejected | Still `unsafe` at the call site. A new dependency for two calls. |
| `ExitWindowsEx` | Rejected | ADR 0007: it can succeed without a shutdown when the caller is not the interactive user. |
| `shutdown.exe` without `/f` | Rejected for MVP | An app with unsaved work can block the shutdown. The owner is not at the machine to answer. The confirm text in Telegram says that open apps close without saving. |

## Consequences

- No `unsafe` code and no new dependency.
- The agent starts one more process. The program path is absolute, so `PATH` cannot select another program.
- An attacker who can change `SystemRoot` in the service environment already has administrator rights.
- `/f` closes apps without a save prompt, the same as macOS `shutdown` (ADR 0007).

- Linux uses the `busctl` program for the logind D-Bus call that ADR 0007 names. A D-Bus crate (`zbus`) would add a large dependency for one call. `busctl` is part of systemd, and ADR 0007 supports systemd Linux only.

## Limits and open points

- `/s` without `/hybrid` should be a full shutdown, so the boot time changes and ADR 0006 can see the new boot. Not verified on a machine with Fast Startup on.

- Phase 1 test on a real machine: `shutdown.exe` from `NT SERVICE\DeviceMeshAgent` with only `SeShutdownPrivilege` and `SeChangeNotifyPrivilege`. Not verified.
- (Decided 2026-12-11) The owner accepted this ADR as written: `/f` stays.
