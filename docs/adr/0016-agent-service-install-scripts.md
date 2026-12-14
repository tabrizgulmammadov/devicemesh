# 0016. Agent service install: OS tools in scripts, and windows-services for the SCM protocol

- Status: Accepted (owner, 2026-12-11)
- Date: 2026-12-08
- Builds on: ADR 0007 (accounts, privileged path, paths), ADR 0015 (Windows `shutdown.exe`). Roadmap Phase 1, item 9.

## Context

ADR 0007 decides the service, the account and the privileged path on each OS. It does not decide how they get installed.
The workspace forbids `unsafe` code (`unsafe_code = "forbid"` in the root `Cargo.toml`).
Installation needs administrator or root rights. The agent itself must run with least privilege.
A Windows service process must talk to the Service Control Manager (SCM) through `StartServiceCtrlDispatcherW`. A console program that does not do this is stopped by the SCM.

## Decision

1. One install script per OS in `scripts/install/<os>/`. The scripts use only tools that the OS ships. The agent binary has no install code and no administrator code path.
2. The agent gets a Windows-only subcommand `service`. It uses the crate `windows-services` 0.101.0 for the SCM protocol. `run` stays the entry point on Linux and macOS, where systemd and launchd run a foreground process.
3. Each script installs, upgrades (run it again) and, with `--uninstall` / `-Uninstall`, removes the service. Uninstall keeps the data directory, because it holds the device identity.
4. If the device is not paired, the script asks for the `/pair` code and the mailbox app password and runs `pair` into the service data directory. The password never shows on screen or in a command line.

| | Windows | Linux (systemd) | macOS |
|---|---------|-----------------|-------|
| Script | `install-agent.ps1` (elevated PowerShell 5.1) | `install-agent.sh` (root) | `install-agent.sh` (root) |
| Binary | `%ProgramFiles%\DeviceMesh\devicemesh-agent.exe` | `/usr/local/bin/devicemesh-agent` | `/usr/local/bin/devicemesh-agent` |
| Data | `%ProgramData%\DeviceMesh\agent` | `/var/lib/devicemesh` (`StateDirectory=`) | `/Library/Application Support/DeviceMesh/agent` |
| Service | `DeviceMeshAgent`, `start= auto`, `obj= NT SERVICE\DeviceMeshAgent`, command `--config <data> service` | `devicemesh-agent.service`, `User=_devicemesh`, hardening of ADR 0007, `Restart=on-failure` | LaunchDaemon `devicemesh.agent`, `UserName=_devicemesh`, `KeepAlive` on failure, `Umask` 077 |
| Account | Virtual account, created by the SCM | `useradd --system`, shell `nologin` | `dscl`: hidden user and group, free ID in 300 to 399, shell `/usr/bin/false`, no password |
| Privilege | `sc privs`: `SeShutdownPrivilege/SeChangeNotifyPrivilege`. `sc sidtype unrestricted`. User right "Shut down the system" for the service SID through a `secedit` template with only that line | polkit rule `/etc/polkit-1/rules.d/50-devicemesh-agent.rules`: 4 logind actions of ADR 0007 | `/etc/sudoers.d/devicemesh`: the two command lines of ADR 0007, checked with `visudo -cf` first |
| Secret protection | The script refuses a `DeviceMesh` or `agent` folder that is a link or is not owned by Administrators, SYSTEM or the installing user (T26). `DeviceMesh` ACL: SYSTEM and Administrators full, the service SID read. Data directory ACL: no inheritance; SYSTEM and Administrators full; the service SID Modify; `OWNER RIGHTS` Modify (removes the owner's implicit `WRITE_DAC`). ACEs use the SID from `sc showsid` and are set after `sc create`: `icacls` rejects a service SID before the service exists (error 1332, checked 2026-12-09) | Directory 0700, owner `_devicemesh`, `UMask=0077` | Directory 0700, owner `_devicemesh`, umask 077 |
| Crash policy | `sc failure`: restart after 60 s twice, then none; reset after 1 day | `RestartSec=60` | `ThrottleInterval` 60 |
| Logs | All log lines in `<data>\service.log`; moved to `service.log.1` before it passes 1 MiB (2026-12-13). SCM event in the System log | journald | `/Library/Logs/DeviceMesh/agent.log` |

## Changed by ADR 0027 (2026-12-14)

With `remote_desktop = true` in `config.toml`, `install-agent.ps1` runs the Windows service as `LocalSystem`, not as `NT SERVICE\DeviceMeshAgent`. The agent then starts the desktop helper in each session, which needs `SeTcbPrivilege`, `SeAssignPrimaryTokenPrivilege` and `SeIncreaseQuotaPrivilege`, and the helper pipe admits LocalSystem only. `sc privs` lists those three besides the two above, so the token keeps only these five. The service SID, the data folder ACL and the shutdown right stay as in the table. Without remote desktop nothing changes. Run the script again after changing the line; it restarts a running service when the account changes. Since 2026-12-14 `devicemesh-remote-desktop.ps1 on|off` changes the line and runs this script (ADR 0026 step 7).

## Facts behind the decision

- `windows-services` 0.101.0: Microsoft `windows-rs` repository, MIT OR Apache-2.0, one dependency (`windows-link`), about 350 lines. Its readme: "Installation and configuration belong to an installer or the Service Control Manager (SCM)." ([crate](https://crates.io/crates/windows-services), [source](https://github.com/microsoft/windows-rs/tree/master/crates/libs/services)). Release date 2026-11-30 from the crates.io API.
- `windows-service` 0.8.1 (Mullvad), the crate planned in `docs/DEPENDENCIES.md`: its `define_windows_service!` macro expands an `unsafe` block in the calling crate (`src/service_dispatcher.rs` of 0.8.1). Read on this machine.
- `windows-services` calls `Command::Start` inside `service_main` and holds a lock during each callback, so the callback starts a thread and returns. `SERVICE_CONTROL_SHUTDOWN` arrives as `Command::Stop` (source read, `src/lib.rs`).
- `sc.exe showsid <name>` prints the service SID without administrator rights and also for a service that does not exist yet. Run on this machine.
- `sc.exe` commands `create`, `config`, `privs`, `sidtype`, `failure`: the syntax is from memory. The Microsoft page for `sc failure` returned HTTP 404 on 2026-12-08. Not verified.
- `secedit /configure`: `/db` is required; `/areas` "Specifies the security areas to be applied to the system"; `user_rights` is one area ([secedit configure](https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/secedit-configure)). The page does not say that only the rights in the template change. The script uses a new database that holds only the template. Not verified on a machine.
- SCM: "If N is greater than cActions, the service controller repeats the last action" ([SERVICE_FAILURE_ACTIONSW](https://learn.microsoft.com/en-us/windows/win32/api/winsvc/ns-winsvc-service_failure_actionsw)). `SC_ACTION_NONE` (0) means "No action" ([SC_ACTION](https://learn.microsoft.com/en-us/windows/win32/api/winsvc/ns-winsvc-sc_action)). So the script ends the list with an empty action.
- `OWNER RIGHTS` (`S-1-3-4`) replaces the implicit rights of the object owner: [well-known SIDs](https://learn.microsoft.com/en-us/windows-server/identity/ad-ds/manage/understand-security-identifiers).
- systemd `StateDirectory=`, `UMask=`, hardening options: [systemd.exec](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html). `systemd-analyze verify` on systemd 259 (WSL Ubuntu 26.04 on this machine) reports only the missing binary.
- polkit JavaScript rules in `/etc/polkit-1/rules.d`: [polkit(8)](https://www.freedesktop.org/software/polkit/docs/latest/polkit.8.html). WSL Ubuntu 26.04 has polkit 127.
- launchd keys `UserName`, `GroupName`, `KeepAlive`, `Umask`, `ThrottleInterval`: `man launchd.plist`. Not read on a Mac in this session.

## Alternatives

| Option | Result | Reason |
|--------|--------|--------|
| `devicemesh-agent install` subcommand | Rejected | The SCM configuration, LSA rights and ACL calls need `unsafe` or more crates, and the agent binary would hold an administrator code path. |
| `windows-service` 0.8.1 (Mullvad) | Rejected | Its macro puts an `unsafe` block into our crate. It is larger (about 3000 lines) and its SCM management part is not needed. It is more widely used (about 10 million downloads against about 62 thousand). |
| Native packages (MSI, .deb, .rpm, .pkg) | Later | Each needs its own tool chain. Release packaging belongs to ADR 0010 work. |
| Run `pair` as the service account | Rejected | On macOS, `sudo` drops the password variable unless sudoers allows it. The scripts run `pair` as root or Administrator and then hand the directory to the service account (`chown -R`, or the inherited ACL on Windows). |
| DPAPI for the Windows secret (ADR 0007) | Not in this step | Needs `unsafe` or a Windows API crate. Until then the secret is protected by the directory ACL only. |

## Consequences

- The agent binary stays free of `unsafe` and of administrator code.
- One new Windows-only dependency: `windows-services` and its `windows-link` 0.101.0.
- The scripts are not tested by `cargo test`. Each needs a run on a real machine of its OS.
- In Windows service mode, stderr is lost. Since 2026-12-13 both programs write their log lines to `<data>\service.log` instead, at most 1 MiB plus one old file `service.log.1` (`devicemesh_store::log`). Console output of the CLI commands is unchanged.

## Limits and open points

- Not verified: a virtual account with the user right gets `SeShutdownPrivilege` in its token, and `shutdown.exe` works from it (TESTING.md platform table). The owner runs the script in an elevated PowerShell to check it.
- Not verified: `secedit` changes no other user right. Compare `secedit /export /areas USER_RIGHTS` before and after the install.
- Not verified: `sc.exe failure` accepts the empty third action in `restart/60000/restart/60000//1000`. Check with `sc.exe qfailure DeviceMeshAgent`.
- Linux: tested 2026-12-08 in WSL Ubuntu 26.04 (systemd 259, polkit 127): install with pairing from stdin, second run, uninstall; service user, capabilities, secret access and polkit actions as in `docs/TESTING.md`. No real reboot and no other distribution.
- macOS: not checked. Only `dash -n` and a plist parse ran.
- `.gitattributes` keeps `*.sh`, `*.service`, `*.rules`, `*.plist` LF: with `core.autocrlf=true` a Windows checkout gave CRLF, and `dash` rejected the script.
- Older polkit (0.105, `.pkla` files) does not read JavaScript rules. Not supported.
- Bot service (added 2026-12-09), same pattern with the ADR 0007 bot accounts: `install-bot.ps1` (service `DeviceMeshBot`, automatic start, only `SeChangeNotifyPrivilege`), `install-bot.sh` and `devicemesh-bot.service` (user `devicemesh-bot`, no capabilities, no polkit rule), macOS `install-bot.sh` and `devicemesh.bot.plist` (`_devicemeshbot`, no sudoers rule). The first run asks for the bot token and the mailbox app password and runs `init`. The agent service gets no access to the bot data folder. Linux: tested in WSL Ubuntu 26.04. Workflow `bot-service.yml` passed on `windows-latest`, `ubuntu-24.04` and `macos-latest` (CI run 48292209960, 2026-12-09). No real machine and no reboot.
- Windows Fast Startup and DPAPI: see ADR 0007.
