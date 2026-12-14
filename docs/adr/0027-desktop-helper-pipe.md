# 0027. Sessions, screens and the local pipe for the desktop helper

- Status: Accepted (2026-12-14)
- Date: 2026-12-14
- Related: ADR 0026 (remote desktop; this ADR changes its points 1, 2, 8 and 9), ADR 0007 (least privilege), ADR 0015 (no `unsafe` for power), ADR 0016 (service accounts)

## Context

ADR 0026 puts screen capture and input in a helper, and the network in the agent, which runs as a service (LocalSystem on Windows, root on Linux and macOS). The two talk over a local pipe. Since #123 the agent runs sessions and reaches the helper through one function; the pipe behind it is still missing.

ADR 0026 version 1 shared one screen of the signed-in user and left out the sign-in screen. The owner decided on 2026-12-14 to share without these limits (task chat: "xeyir mehdudiyye olmasin, full icaze ile islesin. Meselen istifadecinin bir nece ekrani varsa, onu option ile secib deyise bilsin. Multiple screen detection mumkun olsun").

What the code can do today:

- The workspace forbids `unsafe` (root `Cargo.toml`). ADR 0015 kept that rule for power operations by calling `shutdown.exe`.
- Linux and macOS: `tokio::net::UnixStream::peer_cred()` gives the client's user id without `unsafe`.
- Windows: `tokio` creates a named pipe with a custom access list only through `ServerOptions::create_with_security_attributes_raw`, which is `unsafe` (tokio 1.54.1, `src/net/windows/named_pipe.rs`). Listing sessions (`WTSEnumerateSessionsW`), finding a client's session (`GetNamedPipeClientSessionId`) and starting a process in another session (`CreateProcessAsUserW` with a duplicated token) are also FFI.
- Only a LocalSystem process in a session can see the Windows secure desktop: the sign-in screen, the lock screen and UAC prompts. Remote control products start their helper that way.
- `xcap` lists every monitor with its position and size (`Monitor::all`).

## Options

| Option | Result | Why |
|---|---|---|
| A. The agent is the pipe server on every OS, and checks who connects with OS facts. A small Windows crate holds the FFI | Chosen | The `unsafe` stays in one reviewed crate. The agent decides which helper serves a session. |
| B. The helper is the server, the agent connects | Rejected | Another user can create the pipe name first. The owner's keystrokes would go to that process. |
| C. Loopback TCP with a token file | Rejected | Any local process can reach the port, and protecting the token file needs FFI too. |
| D. No access list on Windows | Rejected | With the default list the helper cannot write, so it does not work. |
| E. Share the console session only (the earlier proposal) | Rejected by the owner | The owner wants every session and every screen. |

## Decision

1. **Every session can be shared.** The console session, Windows Remote Desktop sessions, and the sessions of other signed-in users. On Windows also the secure desktop (sign-in screen, lock screen, UAC prompts) and the sign-in screen when nobody is signed in.
2. **One helper per session.**
   - Windows: the agent starts the helper in each session itself, as LocalSystem in that session (`WTSEnumerateSessionsW`, a duplicated token with the session id set, `CreateProcessAsUserW`). It starts one for a new session and when a helper exits. The helper follows the input desktop, so it also sees the secure desktop. The Run key from ADR 0026 point 1 is not used.
   - macOS: a LaunchAgent with `LimitLoadToSessionType` `Aqua` and `LoginWindow`, so a helper runs for each signed-in user and for the sign-in window.
   - Linux: an XDG autostart entry, so a helper runs in each graphical session. A display manager's own screen (the greeter) is not covered: no shared way exists to run a program there.
3. **The agent is the pipe server.** Each helper connects at start, says which session it serves, and keeps the connection. The agent checks it with OS facts and keeps a table of sessions: id, user name, console or remote, and the helper's connection. A connection that fails the check is closed.
   - Linux: socket `/run/devicemesh/desktop.sock`, directory owned by root with mode 0755, socket mode 0666, so the check is the gate. The session's user comes from `loginctl list-sessions` and `loginctl show-session ID -p User -p Remote -p Type` (commands, like `shutdown.exe` in ADR 0015). A client is accepted only when `peer_cred` names that user.
   - macOS: socket `/var/run/devicemesh/desktop.sock`, same modes. A client is accepted when `peer_cred` names a signed-in user (`who`) or root for the sign-in window helper.
   - Windows: pipe `\\.\pipe\devicemesh-desktop` with the access list `D:P(A;;GA;;;SY)`: LocalSystem only, because the agent starts every helper as LocalSystem. `GetNamedPipeClientSessionId` gives the client's session, and the agent accepts only a process it started (`GetNamedPipeClientProcessId` matches a child it holds).
4. **Windows FFI in one crate.** `crates/winsession`, Windows only, not under the workspace `unsafe_code = "forbid"` lint, with `windows-sys`. It creates the pipe, lists sessions, finds a client's session and process, and starts the helper in a session. Every `unsafe` block gets a comment on why it is sound, and the crate gets a review entry in SECURITY_AUDIT.md. The owner allowed this on 2026-12-14 ("windows ucun en yaxsi yol unsafe-dirse icaze verirem").
5. **Screens.** The helper lists the monitors of its session (name, position, size, primary) and sends the list again when it changes. The viewer shows every session and its monitors, and the owner picks one and can switch during the session. The default is the console session (on macOS and Linux the active one) and its primary monitor. One monitor is streamed at a time.
6. **Protocol.** `ToViewer::Targets` carries the sessions and their monitors, `ToAgent::Select { session, monitor }` picks one. A select is not input, so it also works in view mode. The agent starts the stream from the chosen session's helper and ends the stream from the previous one.
7. **Start body.** After the check, the agent sends the helper the start body from #123 (session id and mode), plus the chosen monitor. The per-session token in ADR 0026 is dropped: the OS check says who the client is, which a token sent over the same pipe cannot add.
8. **Consent stays.** The consent dialog and the indicator from ADR 0026 point 6 show in the shared session. On the sign-in screen nobody can answer the dialog, so it is shared only when the device's own setting allows sessions without asking; otherwise the viewer gets Denied.

## Consequences

- The project gets its first own `unsafe` code, in one Windows-only crate. Dependencies already contain `unsafe` (for example `windows-services`, ADR 0016).
- On Windows the helper runs as LocalSystem in the user's session. A flaw in the helper's message handling would run with LocalSystem rights, so the helper accepts messages only from the agent's pipe and parses them with the bounded protocol decoders.
- A person signed in to another session can be watched by the owner. The consent dialog shows in that session, so it is not hidden, unless the device setting says not to ask.
- Programs that run as administrator take input on Windows too, because the helper is LocalSystem (ADR 0026 point 9 no longer lists them).
- A Linux greeter and a Linux desktop without `logind` cannot be shared. The agent logs why.
- Tests: Linux runs the socket, the peer check, the session table and a fake helper in CI. The `loginctl` parsing is a function with the command output as input. The Windows crate is built and linted on the Windows CI runner; starting a helper in another session needs the owner's device.

## Progress

- 2026-12-14: the messages of points 6 and 7 and the helper pipe are in `crates/protocol/src/desktop.rs` and `desktop_pipe.rs`; the agent has the `Helpers` interface that the pipe server implements (`apps/agent/src/desktop.rs`).
- 2026-12-14: the Linux and macOS pipe server is in `apps/agent/src/desktop_pipe.rs`. It checks each helper with `peer_cred` and `loginctl` (Linux) or `who` and `/dev/console` (macOS), keeps the session table and opens streams with a random nonce. Tested on Linux with a fake `loginctl`; the macOS check is tested only with recorded command output.
- 2026-12-14: the agent relay uses `Helpers` (`apps/agent/src/desktop.rs`). After the grant check it sends `Targets`, starts the console session's primary monitor with `ToHelper::Start`, sends `ToHelper::Monitor` for another monitor of the same session, and for another session starts that session's helper before it closes the old stream. It sends `Targets` again when they change and after a select it cannot do. The viewer keeps the latest targets and has pickers for the session and the monitor. On Linux and macOS the relay now uses the pipe server; the `ConnectHelper` adapter is gone.
- 2026-12-14: `crates/winsession` (point 4): `pipe_server`, `client_session_and_pid`, `sessions`, `spawn_in_session`, with the review in SECURITY_AUDIT.md. The agent does not use it yet. Open: the Windows install script runs the agent as `NT SERVICE\DeviceMeshAgent` (ADR 0016), not LocalSystem; it must change before the agent starts helpers (done below).
- 2026-12-14: the helper `devicemesh-desktop` (`apps/desktop-helper`): it connects to the pipe, sends `Hello` (Linux: `XDG_SESSION_ID`; macOS: `console`; Windows: `--session N`) and its monitors, again when they change, and runs a stream for each `Open` on its own thread. A stream sends `Screen` after every `Start` and monitor switch, then changed tiles; input applies only in `control` mode. Linux uses X11 through `x11rb` (RandR, `GetImage`, XTEST); Windows and macOS use `xcap` and `enigo`. Open: the consent dialog and indicator, following the Windows input desktop, macOS permissions, Wayland. The helper has its own `Cargo.lock` outside the workspace, because `xcap` brings `target-lexicon` (`Apache-2.0 WITH LLVM-exception`, build time, Linux dependencies of `xcap`) and `cargo deny check` counts it for every target. It joins the workspace and CI with one `deny.toml` exception for `target-lexicon`; CI needs no new package.
- 2026-12-14: the owner allowed that exception. `deny.toml` has it, and the helper is a workspace member, so CI builds and tests it on Windows, macOS and Linux.
- 2026-12-14: the Windows side in the agent (`apps/agent/src/desktop_win.rs`). With `remote_desktop` on, the agent creates `\\.\pipe\devicemesh-desktop` (first instance, then a new instance before each connected one is handed on, so the name is never free), lists the sessions every 2 s and starts `devicemesh-desktop.exe --session N` (next to the agent's program) in each one as LocalSystem. A helper that exits starts again after 1 s, then 2, 4 ... up to 60 s; one that ran a minute starts after 1 s again. The helper of a gone session is ended, and all helpers end when the agent stops. Helpers run in a job object with "kill on job close", so they also end when the agent crashes (`winsession::Job`, new FFI, reviewed in SECURITY_AUDIT.md). A client is accepted only when `GetNamedPipeClientProcessId` is the helper the agent holds for the client's session (`GetNamedPipeClientSessionId`) and its `Hello` names that session; a stream connection only from the same process. The session kind and user come from `WTSQuerySessionInformationW`, and the table shows a change (sign-in screen to a signed-in user) without a new helper. The handshake, table and streams (`apps/agent/src/desktop_hub.rs`) are now shared by the Unix and Windows servers. Tested on Linux with a fake session list, a fake spawner and in-memory connections; built and linted for Windows. Not run on a real Windows machine.
- 2026-12-14: service account. `install-agent.ps1` runs the agent as LocalSystem when `remote_desktop = true` is in `config.toml`, else as `NT SERVICE\DeviceMeshAgent` as before (ADR 0016). Why not always: a device without remote desktop gets nothing from LocalSystem, and ADR 0007 asks for least privilege. The required privileges (`sc privs`) still limit the LocalSystem token: `SeShutdownPrivilege`, `SeChangeNotifyPrivilege`, and for the helpers `SeTcbPrivilege`, `SeAssignPrimaryTokenPrivilege`, `SeIncreaseQuotaPrivilege`. The script restarts a running service when the account changes, and copies `devicemesh-desktop.exe` when it lies next to `-Binary`. Open: the release workflow and the setup `.exe` do not ship `devicemesh-desktop.exe` yet; the helper gets the agent's privileges with its token (it needs none of them); a real run on the owner's device (helper in another session, the secure desktop, `sc privs` with LocalSystem).
