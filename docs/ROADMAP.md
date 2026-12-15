# Roadmap

Current phase: **Phase 1, in progress.** Phase 0 approved on 2026-12-04.
A phase starts only after the owner approves it.
Work that needs the owner's accounts, decisions or real devices is listed step by step in [OWNER_STEPS.md](OWNER_STEPS.md).

## Phase 0: workspace, research, architecture (done, approved 2026-12-04)

- [x] Cargo workspace and project rules.
- [x] Research: P2P, Rust and Go, email, Telegram, OS security, persistence.
- [x] ADRs 0001 to 0010 (status `Proposed`).
- [x] Threat model and security model.
- [x] Owner accepted the ADRs. Defaults recorded in `memory.md`.

## Phase 1: minimal working system

Scope: bot-to-agent connections over LAN and VPN paths only. No NAT traversal and no relay work. Public IP discovery (STUN, port mapping) is in scope because the events report it.

1. Cargo workspace with `apps/agent`, `apps/telegram-bot`, `crates/protocol`. CI with fmt, clippy, test and `cargo deny` on three OSes.
2. `crates/protocol`: envelope, signatures, event and command types, `seq` rules. With all tests from the `protocol-change` skill.
3. Agent: identity, config, secret file, state, journal, outbox. Runs in the foreground.
4. Bot: `init`, owner binding, Telegram client, registry.
5. Email: SMTP send on the agent, IMAP read and labels on the bot. Run the open Gmail checks.
6. Pairing and revocation.
7. iroh connection with the relay off. Commands: `status`, `uptime`, `net_diag`, `public_ip`. Status: code and loopback tests done 2026-12-08 (Windows); live test on two machines not done.
8. Restart and shutdown with the journal and boot detection. Status: code, unit and loopback tests done 2026-12-08 (Windows). macOS: the owner reports on 2026-12-14 that restart and the other commands work on a real Mac. Linux: not checked. A real shutdown on each OS: not done. ADR 0015 (Windows `shutdown.exe`) is Accepted.
9. Service install on Windows, Linux, macOS. Status 2026-12-08: agent scripts in `scripts/install/<os>/` and the Windows `service` subcommand (ADR 0016, Accepted 2026-12-11). Linux: tested in WSL Ubuntu 26.04. Windows and macOS: not run. Bot service 2026-12-09: `install-bot.*` scripts and the bot `service` subcommand; Linux tested in WSL; Windows, Linux and macOS: CI workflow `bot-service.yml` passed (CI run 48292209960); not run on a real machine.
10. Resource measurement gate (ADR 0002). Status 2026-12-09: passed on Windows and Linux (WSL2): idle memory under 20 MiB, idle CPU near 0. macOS: not checked.
11. Telegram Mini App UI (owner request 2026-12-08, ADR 0011 accepted 2026-12-08): spike, bot side, page. Status 2026-12-13: page redesigned (owner request): filter tiles, device cards, a details sheet, Telegram bottom buttons, a launch check. Inside Telegram: not checked.
12. A Mini App that works from every launch and stays open (owner request 2026-12-13, ADR 0021 Accepted 2026-12-13). Status 2026-12-13: code and tests done in the cloud workspace: `api_listen` and `api_url`, the `initData` check, the loopback endpoint, the chat menu button, page live mode, threat model T28. Not done: a real Tailscale Funnel host and a check inside Telegram (owner's steps in `docs/TELEGRAM_INTEGRATION.md`).

Done when: all Phase 1 cases in `docs/TESTING.md` pass on all three OSes, or the gap is written down.

## Phase 2: P2P connectivity

- Public IPv6 and port-mapped IPv4 paths.
- Opt-in relay (self-hosted `iroh-relay` or n0 public for tests), path type shown. Status: code and a local relay test done 2026-12-13 (Linux); a real NAT: not checked.
- Connection recovery after network change and resume. Status: address change tested 2026-12-13 (Linux, one host); resume: not checked, needs a device that sleeps.
- Network lab tests: CGNAT, symmetric NAT, UDP blocked. Status 2026-12-14: `scripts/lab/nat-lab.sh` builds real NAT rules in Linux network namespaces; CGNAT, symmetric NAT, UDP blocked and a bot behind its own NAT pass (docs/TESTING.md, Network). IPv6 lab test written, not run (no IPv6 in the cloud kernel). Port mapping, VPN and real routers: not checked.
- `/connect`. Status: done 2026-12-13 (Linux tests): path and round-trip time; a real network: not checked.

## Phase 3: advanced management

- Key rotation for devices and the controller (ADR 0019). Status: device key and controller key done 2026-12-13 (Linux tests); real devices: not checked.
- Controller key backup and move to another host (ADR 0022). Status: done 2026-12-13 (Linux tests); a real move between two hosts: not checked.
- Event payload encryption (ADR 0023). Status: done 2026-12-13 (Linux tests); real Gmail: not checked.
- More operations, each with its own ADR and threat review.
- Better Telegram UX (the Mini App moved to Phase 1, item 11). Button menu in the chat (ADR 0025). Status: done 2026-12-14 (Linux tests); a real Telegram chat: not checked.

## Phase 4: remote desktop (approved by the owner on 2026-12-14)

Status 2026-12-14: the owner asked to start (task chat: "anydeks kimi funksionalliq"). Design: ADR 0026, Accepted on 2026-12-14. Spike on Linux X11 done on 2026-12-14 (ADR 0026, Spike results). Protocol done on 2026-12-14 (step 2): the grant command, `/desktop stop`, the desktop ALPN and the binary frame and input messages. Until step 3 an agent answers a grant with "not available". Agent session done on 2026-12-14 (step 3 without the pipe to the helper). Viewer app (step 5) and bot commands (step 6) done on 2026-12-14. ADR 0027 Accepted on 2026-12-14: every session and every monitor can be shared, with one helper per session and the agent as the pipe server. Session and monitor choice (#134), the helper `devicemesh-desktop` with its pipe from the agent (#135, #138, #142), the consent dialog and session indicator (#139) and partial capture on X11 (#167) done by 2026-12-15. Windows and macOS measurements run with the manual `desktop-measure` workflow. Not done: tests on real Windows and macOS desktops.

- Evaluated in ADR 0026 (2026-12-14): FreeRDP (Apache-2.0) is C and does not capture the desktop, noVNC (MPL-2.0) is page code, RustDesk (AGPL-3.0) does not fit the license. DeviceMesh has its own helper.
- Visible session indicator, explicit consent, no hidden capture, no bypass of OS privacy permissions.
- Known limits: Windows secure desktop and Session 0, Wayland portal permissions, macOS Screen Recording permission that cannot be granted silently.
- Wayland: ADR 0028 Accepted on 2026-12-15 (portal and PipeWire). Spike (step 1) done on 2026-12-15 in a container on headless sway: the portal answers, RemoteDesktop is absent on wlroots as expected, and `xdg-desktop-portal-wlr` 0.7.1 needs a DRM render node, so frames, frame rate and restore tokens were not measured there. GNOME and KDE wait for the owner's desktops (commands in ADR 0028, Spike results). The Wayland program `devicemesh-desktop-wayland` (step 2) is done on 2026-12-15: portal session per stream, PipeWire frames, the granted screens as the monitor list, pointer, buttons and keys through the portal (the evdev table of step 3), and the consent rules, restore token file and logind `LockedHint` of step 4; CI builds it with the feature `wayland`. Packages (step 5) done on 2026-12-15: the Linux `.deb` and `.rpm` (amd64 and arm64) hold `/usr/bin/devicemesh-desktop-wayland` from the first release after 0.1.1, with `libpipewire` and `xdg-desktop-portal` as Recommends, and the autostart script starts it in Wayland sessions. Not yet: tests on GNOME and KDE by the owner, and EIS (step 7).
- Transport over iroh, never through Telegram.

## Phase 5: hardening

- External security review.
- Signed self-update with rollback (ADR 0024, Accepted 2026-12-14). Source: a separate public release repository, `devicemesh-releases`. Install: a separate update helper that checks the signature again. Status 2026-12-14: code and Linux tests done: the signature check, the helper and its start rights per OS, the agent download, `/update NAME X.Y.Z`, the update button in `/menu` and the Mini App, the version report after an update and the rollback (PRs #63 to #86). Release public key in `docs/minisign.pub` since 2026-12-14. The `MINISIGN_KEY` secret is set. Waits for the owner: the first two releases; then the real-device steps 7.7 and 7.8 in docs/OWNER_STEPS.md.
- Recovery tests, performance, resource use. Status 2026-12-15: recovery tests on Linux for an outbox through an SMTP outage and an agent crash, a mail sent again after a crash, torn writes, a command cut by a crash (`Uncertain`, no second run) and a full disk (tmpfs, root); the full-disk test found a journal bug, fixed (docs/TESTING.md, Reliability). Resource use measured on a 4 vCPU Linux VM with `scripts/measure-resources.sh`: agent idle 19.3 MiB RSS and 0.017 % CPU (within ADR 0002), bot idle 18.3 MiB, the X11 helper's capture path 10 % to 25 % of one core (docs/TESTING.md, Resource use). Not done: the agent during a desktop stream (needs logind), Windows and macOS numbers, network traffic per idle hour, a real Telegram outage.
- Release signing: decided 2026-12-08, free path on every OS (ADR 0017). Later: SignPath Foundation for Windows after the first public release.
- Release packages per OS (ADR 0017, Accepted 2026-12-08): release workflow, NSIS setup `.exe`, nFPM `.deb` and `.rpm`, macOS `.pkg`, `devicemesh-pair` script. Status 2026-12-13: the workflow builds and install-tests every package. CI run 48292209710 on a pull request (2026-12-09, commit 3a374e6) passed Windows NSIS, macOS `.pkg` (arm64 and x86_64), Linux `.deb` and `.rpm` (x86_64 and arm64) and the signing job with a throwaway key. Not done: the first `v*` tag. The release key is in place since 2026-12-14 (`docs/minisign.pub` and the `MINISIGN_KEY` secret); CI stopped on billing from 2026-12-13 while the repository was private; it is public since 2026-12-14, so standard runners are free and the attestation step runs on a tag. Not rechecked since ADR 0020 (aws-lc-rs needs a C compiler on each runner).
