<p align="center">
  <img src="assets/brand/devicemesh-128.png" width="96" height="96" alt="DeviceMesh logo">
</p>

<h1 align="center">DeviceMesh</h1>

<p align="center"><b>Connect. Control. Anywhere.</b></p>

<p align="center">
  <a href="https://github.com/tabrizgulmammadov/devicemesh/actions/workflows/ci.yml"><img src="https://github.com/tabrizgulmammadov/devicemesh/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue" alt="License: MIT OR Apache-2.0">
  <img src="https://img.shields.io/badge/platforms-Windows%20%7C%20Linux%20%7C%20macOS-0d9488" alt="Platforms: Windows, Linux, macOS">
  <img src="https://img.shields.io/badge/rust-1.100%2B-orange" alt="Rust 1.100 or later">
</p>

DeviceMesh lets you manage your own Windows, Linux and macOS devices from a Telegram chat. There is no central server. You run every part yourself.

> Status: Phase 1 (minimal working system) is in progress. The agent and the bot work in tests and in live pairing. Signed releases are in [devicemesh-releases](https://github.com/tabrizgulmammadov/devicemesh-releases/releases/latest). See [docs/ROADMAP.md](docs/ROADMAP.md).

## How it works

```mermaid
flowchart LR
    YOU((You)) --> TG[Telegram]
    TG <--> BOT[devicemesh-bot<br/>on one of your devices]
    BOT == signed commands, direct P2P ==> AG[devicemesh-agent<br/>on each device]
    AG -- signed events --> MAIL[(Your mailbox)]
    MAIL --> BOT
```

- **devicemesh-agent** runs as a background service on each device.
- **devicemesh-bot** runs on one device that you keep on. It is your private Telegram bot and the only program that can send commands.
- Your devices report boots and IP changes to your own mailbox as signed emails.
- Commands go directly from the bot to a device over an encrypted, authenticated QUIC connection.

## Limits

- A direct connection is not always possible. Devices behind carrier-grade NAT or networks that block UDP need a VPN you already use, IPv6 with an open port, or a relay that you turn on. Without one of these, DeviceMesh reports the device as unreachable.
- The device that runs the bot must be on for you to send commands.
- Telegram and your mail provider can read what passes through them. Commands are signed, so they cannot forge them.

## Features

| Feature | State |
|---------|-------|
| Pairing with a one-time code and owner approval | Code and tests done |
| Device list from signed boot and recovery emails | Code and tests done |
| Status, uptime, network diagnostics, public IP | Code and loopback tests done |
| Restart and shutdown with a confirm step | Code and tests done; no real reboot test yet |
| Telegram Mini App with buttons | Live on GitHub Pages |
| Install as a service on Windows, Linux, macOS | Scripts done; Linux tested in WSL |
| Installer packages (`.exe`, `.deb`, `.rpm`, `.pkg`) | Released ([ADR 0017](docs/adr/0017-agent-release-packages-per-os.md)) |

## Install

Download the package for your system from [devicemesh-releases](https://github.com/tabrizgulmammadov/devicemesh-releases/releases/latest) ([ADR 0017](docs/adr/0017-agent-release-packages-per-os.md)). In the bot's Mini App, "Pair a device" shows the steps and commands for Windows, macOS and Linux. From source, use the install script of your OS; see [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md).

| OS | Script |
|----|--------|
| Windows | `scripts/install/windows/install-agent.ps1` (elevated PowerShell) |
| Linux (systemd) | `sudo sh scripts/install/linux/install-agent.sh` |
| macOS | `sudo sh scripts/install/macos/install-agent.sh` |

### Remote desktop files

The packages also install the desktop helper `devicemesh-desktop` and the viewer `devicemesh-view` ([ADR 0026](docs/adr/0026-remote-desktop.md)). Setup asks how remote desktop should work: on with no question at the screen (the default, so the owner reaches a computer with nobody at it), on with the person at the screen allowing each session, or off ([ADR 0031](docs/adr/0031-screen-in-the-mini-app.md)). On Windows these are the setup's two options "Allow remote desktop" and "No question at the screen" (silent: `/REMOTEDESKTOP=0|1`, `/CONSENT=ask|allow`). On macOS and Linux `devicemesh-pair` asks, also when it runs again on a paired device, so running `sudo devicemesh-pair` again changes it; `--remote-desktop allow|ask|off` answers without the question. To change it later with a command, run as an administrator on the device:

| OS | Turn on (`off` turns it off) |
|----|------------------------------|
| Windows | Tick "Allow remote desktop" in the setup (silent: `/S /REMOTEDESKTOP=1`), or in an elevated PowerShell: `powershell -ExecutionPolicy Bypass -File "C:\Program Files\DeviceMesh\devicemesh-remote-desktop.ps1" on -Consent allow` |
| Linux | `sudo devicemesh-remote-desktop on --consent allow` |
| macOS | `sudo devicemesh-remote-desktop on --consent allow` |

The command sets `remote_desktop` in the agent's `config.toml` and keeps the other lines and the file's access, then restarts a running agent. On Windows it also switches the service to LocalSystem with only the privileges the helper needs, and back to `NT SERVICE\DeviceMeshAgent` with `off` ([ADR 0027](docs/adr/0027-desktop-helper-pipe.md)). It works before or after pairing; pairing keeps the setting. Without `--consent`, the person at the screen is asked before each session (`remote_desktop_consent = "ask"`). `--consent allow` (Windows: `-Consent allow`) skips that question, and `--consent ask` brings it back. The Mini App shows these commands for each device, and each package installs a README with them. The setup's option only turns remote desktop on; a silent update of a paired device without `/REMOTEDESKTOP=` leaves the setting as it is. From the source scripts: `scripts/install/<os>/devicemesh-remote-desktop.sh` (Windows `.ps1`).

| OS | Helper starts | Viewer and `devicemesh-view://` links |
|----|---------------|----------------------------------------|
| Windows | The agent starts it in each session | Start menu: DeviceMesh Viewer; links open it |
| Linux | At sign-in (XDG autostart), only while the agent's helper socket exists: `devicemesh-desktop` in X11 sessions, `devicemesh-desktop-wayland` in Wayland sessions. Turned on while you are signed in: sign out and in again | Menu entry DeviceMesh Viewer; links open it |
| macOS | launchd (LaunchAgent `devicemesh.desktop`), only while the agent's helper socket exists | `devicemesh-view` in a terminal; links do not open it yet: paste the link into the viewer |

H.264 video on Linux ([ADR 0036](docs/adr/0036-h264-on-linux-with-cisco-openh264.md)): the Mini App screen uses H.264 on Linux with the OpenH264 Video Codec provided by Cisco Systems, Inc., which the packages do not contain. `devicemesh-pair` asks whether to download Cisco's binary (about 1 MB) from Cisco; it checks a pinned SHA-256 and installs it in `/usr/lib/devicemesh`. Change it later with `sudo devicemesh-openh264 on` or `off`; without it the screen uses pictures. Cisco's licence for the binary is in `/usr/share/doc/devicemesh-agent/OPENH264_BINARY_LICENSE.txt`.

Wayland ([ADR 0028](docs/adr/0028-remote-desktop-wayland.md)): the Linux packages hold the Wayland helper `devicemesh-desktop-wayland` from the first release after 0.1.1, and the autostart entry starts it in Wayland sessions. It shares the session through the desktop portal: view and control on GNOME and KDE Plasma, view only on wlroots desktops such as sway. The person at the device picks the screens in the desktop's own dialog, which comes after DeviceMesh's dialog with `ask`; with `--consent allow` they approve once in the desktop's dialog (GNOME 45+, KDE Plasma 6.1.1+). It needs `libpipewire-0.3` and `xdg-desktop-portal`, which the packages recommend (installed by default; not with `--no-install-recommends`, where only the Wayland helper cannot start). **Not yet tested by hand on GNOME or KDE**: it was built and tested in CI and in a container only, with no real portal dialog, frames or input. Until it is, choose an X11 session such as "GNOME on Xorg" at sign-in if you need sharing that has been tried. [Remote desktop on Wayland](docs/SECURITY.md#remote-desktop-on-wayland-adr-0028) has the details and how to revoke a grant.

## Documents

| Topic | File |
|-------|------|
| Architecture | [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) |
| Security model | [docs/SECURITY.md](docs/SECURITY.md) |
| Threat model | [docs/THREAT_MODEL.md](docs/THREAT_MODEL.md) |
| Security audit (open findings) | [docs/SECURITY_AUDIT.md](docs/SECURITY_AUDIT.md) |
| Networking | [docs/NETWORKING.md](docs/NETWORKING.md) |
| Email | [docs/EMAIL_INTEGRATION.md](docs/EMAIL_INTEGRATION.md) |
| Telegram | [docs/TELEGRAM_INTEGRATION.md](docs/TELEGRAM_INTEGRATION.md) |
| Dependencies | [docs/DEPENDENCIES.md](docs/DEPENDENCIES.md) |
| Development | [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) |
| Testing | [docs/TESTING.md](docs/TESTING.md) |
| Owner steps (open work) | [docs/OWNER_STEPS.md](docs/OWNER_STEPS.md) |
| Release repository | [docs/RELEASE_REPOSITORY.md](docs/RELEASE_REPOSITORY.md) |
| Roadmap | [docs/ROADMAP.md](docs/ROADMAP.md) |
| Decisions | [docs/adr/](docs/adr/README.md) |
| Branding | [docs/BRANDING.md](docs/BRANDING.md) |
| Changes | [CHANGELOG.md](CHANGELOG.md) |
| Contributing | [CONTRIBUTING.md](CONTRIBUTING.md) |

## Security

Report security problems to `devicemesh.app@gmail.com`, not in public issues. See [SECURITY.md](SECURITY.md).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.

The bot's screen JPEG encoder (the `jpeg-encoder` crate) is based in part on the work of the Independent JPEG Group (ADR 0033).
