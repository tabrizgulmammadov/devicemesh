# 0007. Least privilege, and one narrow privileged path for restart and shutdown

- Status: Accepted (owner, 2026-12-04)
- Date: 2026-12-04
- Note: ADR 0015 (Proposed) replaces the Windows "Restart and shutdown" cell with `shutdown.exe`, because the workspace forbids `unsafe` code.

## Context

The agent must start at boot before a user logs in, keep its secrets, and restart or shut down the machine.
It must not run as root or Administrator only to do this. No OS password is ever sent.

## Decision

| | Windows | Linux (systemd) | macOS |
|---|---------|-----------------|-------|
| Service | Windows Service `DeviceMeshAgent` | `devicemesh-agent.service` | LaunchDaemon `/Library/LaunchDaemons/` |
| Account (agent) | Virtual account `NT SERVICE\DeviceMeshAgent`. The installer grants it `SeShutdownPrivilege` with the LSA account-rights API. Fallback: `NT AUTHORITY\LocalService` (see below) | Dedicated system user `_devicemesh` (renamed from `devicemesh` by ADR 0017, 2026-12-08) | Dedicated user `_devicemesh` |
| Account (bot) | Virtual account `NT SERVICE\DeviceMeshBot`, no shutdown right | System user `devicemesh-bot`, no polkit rule | User `_devicemeshbot`, no sudoers rule |
| Privilege limits | Required privileges list: `SeShutdownPrivilege`, `SeChangeNotifyPrivilege`. The SCM removes all other privileges. | `NoNewPrivileges=yes`, `ProtectSystem=strict`, `ProtectHome=yes`, `PrivateTmp=yes`, empty `CapabilityBoundingSet` | Runs as the dedicated user |
| Restart and shutdown | Enable `SeShutdownPrivilege`, call `InitiateSystemShutdownExW` with a planned reason code | logind D-Bus `Reboot(false)` and `PowerOff(false)` | `sudo -n /sbin/shutdown -r now` or `-h now` |
| Privileged path | The privilege itself, limited by the SCM. Since ADR 0024: start and query (RP, LC) on the service `DeviceMeshUpdate` only | polkit rule: user `_devicemesh` may use `org.freedesktop.login1.reboot`, `power-off` and their `-multiple-sessions` variants. Not `-ignore-inhibit`. Since ADR 0024: also `org.freedesktop.systemd1.manage-units` for verb `start` of `devicemesh-update.service` only. | `/etc/sudoers.d/devicemesh`: `_devicemesh` may run exactly these two command lines, nothing else. Since ADR 0024: also `/bin/launchctl kickstart system/devicemesh.update` |
| Secret storage | File in `%ProgramData%\DeviceMesh\`, encrypted with DPAPI in the scope of the service account. Directory ACL: the service account, SYSTEM and Administrators only, plus an inherited `OWNER RIGHTS` entry so that the file owner cannot change the ACL | File `/var/lib/devicemesh/secret`, mode 0600, owner `_devicemesh`. Optional: `LoadCredentialEncrypted` (minimum systemd version to verify: sources say 247 or 250) | File in `/Library/Application Support/DeviceMesh/`, mode 0600, owner `_devicemesh` |
| Boot marker | Boot time = now minus `GetTickCount64`, compared with a 60-second tolerance | `/proc/sys/kernel/random/boot_id` (clock-free) | `sysctl kern.boottime`, compared with a 60-second tolerance |

Remote input selects only the operation (`restart` or `shutdown`). It never selects a program, a path or an argument.

## Facts behind the decision

- LocalService has `SeShutdownPrivilege`, disabled by default. ([LocalService](https://learn.microsoft.com/en-us/windows/win32/services/localservice-account))
- The SCM removes privileges that are not in the required privileges list. ([SERVICE_REQUIRED_PRIVILEGES_INFO](https://learn.microsoft.com/en-us/windows/win32/api/winsvc/ns-winsvc-service_required_privileges_infow))
- `InitiateSystemShutdownExW` needs `SE_SHUTDOWN_NAME`. A nonzero return only means that Windows accepted the request. ([API](https://learn.microsoft.com/en-us/windows/win32/api/winreg/nf-winreg-initiatesystemshutdownexw))
- `ExitWindowsEx` can succeed without a shutdown if the caller is not the interactive user. Do not use it. ([API](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-exitwindowsex))
- A shutdown through the API is a full shutdown. A normal user shutdown with Fast Startup is a hibernation of the kernel session, and services are not restarted. ([power states](https://learn.microsoft.com/en-us/windows/win32/power/system-power-states))
- Credential Manager binds credentials to the credential set of a logon session ([CredWrite](https://learn.microsoft.com/en-us/windows/win32/api/wincred/nf-wincred-credwritew)). Its behavior for a service logon session is not verified, so the agent does not use it.
- A virtual account is unique to one service, so its DPAPI scope and file ownership are not shared with other services. LocalService is shared by many services: one of them that owns a file can change its ACL. ([service accounts](https://learn.microsoft.com/en-us/windows-server/identity/ad-ds/manage/understand-service-accounts))
- DPAPI machine scope lets any local user decrypt. Use the account scope. ([CryptProtectData](https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata))
- logind `Reboot` and `PowerOff` check the polkit actions listed above. Raw `reboot(2)` needs `CAP_SYS_BOOT` and does not sync. ([logind](https://www.freedesktop.org/software/systemd/man/latest/org.freedesktop.login1.html), [reboot(2)](https://man7.org/linux/man-pages/man2/reboot.2.html))
- A macOS LaunchDaemon cannot connect to the window server. A daemon with no GUI session can run `shutdown`. ([TN2083](https://developer.apple.com/library/archive/technotes/tn2083/), [QA1134](https://developer.apple.com/library/archive/qa/qa1134/_index.html))

## Alternatives

| Option | Result | Reason |
|--------|--------|--------|
| Run the agent as LocalSystem or root | Rejected | Full machine access for every bug in network and email parsing code. |
| Separate privileged helper process | Rejected for MVP | A second program to install and secure. The OS mechanisms above give the same boundary with no new code. Revisit if more privileged operations come. |
| Windows LocalService | Fallback only | Has documented `SeShutdownPrivilege`, but the account is shared with other services (secret isolation is weaker). Use it if the Phase 1 test shows that a virtual account cannot get `SeShutdownPrivilege`. |
| macOS: Apple Events to loginwindow | Rejected for MVP | Needs a per-user LaunchAgent and a logged-in user. |

## Consequences

- A bug in the agent gives the attacker the agent account (`NT SERVICE\DeviceMeshAgent` or `_devicemesh`) plus the power to restart and shut down. Not more.
- An administrator or root can still read the secret on every OS.
- On Linux and macOS the secret is a file protected by permissions. Root can read it. Disk encryption protects it at rest.

## Limits and open points

- macOS `shutdown` stops logged-in users' apps without a save prompt. Owner decision: accept, or add a LaunchAgent in a later phase.
- macOS code signing and notarization need a paid Apple Developer Program. This conflicts with the zero-cost goal. Owner decision. The price was not verified.
- Phase 1 test: grant `SeShutdownPrivilege` to `NT SERVICE\DeviceMeshAgent` and confirm that `InitiateSystemShutdownExW` works. Not verified.
- Windows Fast Startup: a user shutdown is a hibernation and services are not restarted. The agent sees a resume: it runs network discovery and sends `IP_CHANGED` only if addresses changed. No `BOOT` event. Documented limit.
- The Windows and macOS boot markers depend on the wall clock. A clock jump of more than 60 seconds plus an agent restart can look like a boot. ADR 0006 limits the damage: `COMPLETED` needs a boot time inside the command window.
- Non-systemd Linux (OpenRC, elogind) is not supported in the MVP. Not verified.
- The System keychain from a LaunchDaemon was not verified, so the MVP uses a file.
