# 0027. The local pipe between the agent and the desktop helper

- Status: Proposed (2026-12-14)
- Date: 2026-12-14
- Related: ADR 0026 (remote desktop, Plan step 3), ADR 0007 (least privilege), ADR 0015 (no `unsafe` for power), ADR 0016 (service accounts), threat "Local abuse of the pipe" in ADR 0026

## Context

ADR 0026 puts screen capture and input in a helper that runs as the signed-in user, and the network in the agent, which runs as a service (LocalSystem on Windows, root on Linux and macOS). The two talk over a local pipe. Since #123 the agent runs sessions and reaches the helper through one function; the pipe behind it is still missing.

The pipe carries the owner's keystrokes to the helper and the screen to the agent. So the agent must know that the other end is the helper of the person at the screen, not another local user or a process that took the pipe name first.

What the code can do today:

- The workspace forbids `unsafe` (root `Cargo.toml`). ADR 0015 kept that rule for power operations by calling `shutdown.exe`.
- Linux and macOS: `tokio::net::UnixStream::peer_cred()` gives the client's user id without `unsafe`. The owner of `/dev/console` (macOS) is a safe file metadata read.
- Windows: `tokio` creates a named pipe with a custom access list only through `ServerOptions::create_with_security_attributes_raw`, which is `unsafe` (tokio 1.54.1, `src/net/windows/named_pipe.rs`). A pipe that LocalSystem creates with the default access list gives other users read access only, so the helper could not write frames. Finding which Windows session a client runs in (`GetNamedPipeClientSessionId`, `WTSGetActiveConsoleSessionId`) is also FFI.

## Options

| Option | Result | Why |
|---|---|---|
| A. The agent is the server on every OS. Unix: socket with a peer user check. Windows: a small separate crate with its own lint policy for the pipe access list and the session check | Proposed | The agent checks who connects, with OS facts. The `unsafe` stays in one reviewed file outside the workspace lint. |
| B. The helper is the server, the agent connects | Rejected | Another user can create the pipe name first, and the agent cannot check the server without the same FFI. The owner's keystrokes would go to that process. |
| C. Loopback TCP with a token file | Rejected | Any local process can reach the port. Giving only the right user the token file needs a file access list: FFI or `icacls.exe` on every session. |
| D. No access list on Windows | Rejected | With the default list the helper cannot write, so it does not work. |

## Decision (proposed)

1. **The agent is the pipe server.** The helper connects at sign-in and keeps the connection open. The agent uses the helper of the console user only. A helper of any other user is closed.
2. **Linux.** Socket `/run/devicemesh/desktop.sock` in a directory owned by root, mode 0755; the socket is mode 0666, so the check below is the gate. The agent takes the user of the active session on `seat0` from `loginctl show-seat seat0 -p ActiveSession` and `loginctl show-session ID -p User` (commands, like `shutdown.exe` in ADR 0015), and accepts a client only with that user id (`peer_cred`).
3. **macOS.** Socket `/var/run/devicemesh/desktop.sock`, same modes. The console user is the owner of `/dev/console`. Same `peer_cred` check.
4. **Windows.** A new crate `crates/winpipe`, Windows only, not under the workspace `unsafe_code = "forbid"` lint, with `windows-sys`. One file, about 80 lines, two jobs: create `\\.\pipe\devicemesh-desktop` with the access list `D:P(A;;GA;;;SY)(A;;GRGW;;;IU)` (LocalSystem full, interactive users read and write), and tell whether a connected client runs in the active console session. Every `unsafe` block gets a comment on why it is sound, and the crate gets a review entry in SECURITY_AUDIT.md.
5. **Start body.** After the check, the agent sends the helper the start body from #123 (session id and mode). The per-session token in ADR 0026 is dropped: the OS check above says who the client is, which a token sent over the same pipe cannot add.
6. **Version 1 shares only the console session.** A Windows Remote Desktop session or a second signed-in user is not shared.

## Consequences

- The project gets its first own `unsafe` code, in one Windows-only crate. Dependencies already contain `unsafe` (for example `windows-services`, ADR 0016).
- A Linux desktop without `logind` (no `loginctl`) cannot be shared. The agent logs why.
- The tests: Linux runs the socket, the peer check and a fake helper in CI; the console user check is a function with the command output as input. Windows and macOS need the owner's devices or a CI job.

## Questions for the owner

1. Is one small Windows-only crate with `unsafe` (pipe access list and console session check) acceptable, as in point 4?
2. Is sharing only the console session in version 1 right (no Remote Desktop sessions, no second signed-in user)?
