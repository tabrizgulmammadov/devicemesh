# Branding

One name, one icon and one set of texts for the repository, the bot and the installers.

## Name and texts

| Item | Value |
|------|-------|
| Product name | DeviceMesh |
| Tagline | Connect. Control. Anywhere. |
| One line | Manage your own Windows, Linux and macOS devices from Telegram. |
| Agent product name | DeviceMesh Agent (`devicemesh-agent`) |
| Bot product name | DeviceMesh Bot (`devicemesh-bot`) |
| Publisher | DeviceMesh |
| Contact | `devicemesh.app@gmail.com` |
| License | MIT OR Apache-2.0 |

## Icon and colors

The icon shows six devices on a hexagon, all linked to one controller in the center.

| File | Use |
|------|-----|
| `assets/brand/devicemesh.svg` | Source shape, README, web |
| `assets/brand/devicemesh-512.png`, `-256.png`, `-128.png` | README, Mini App, store listings |
| `assets/brand/devicemesh.ico` | Windows installer and uninstaller (16 to 256 px) |
| `assets/brand/devicemesh-256.png` (embedded) | Window icon of the viewer and the desktop helper's windows (title bar, taskbar, Dock) |
| `DeviceMesh.icns` (made in `release.yml` from `devicemesh-512.png`) | `DeviceMesh Viewer.app` on macOS |
| `assets/brand/bot-avatar.jpg` | Telegram bot photo, 640 x 640, full-bleed square (Telegram crops it to a circle; the Bot API accepts only JPG) |
| `assets/brand/social-preview.png` | GitHub social preview, 1280 x 640 |

| Color | Hex | Use |
|-------|-----|-----|
| Teal | `#0D9488` | Gradient top |
| Navy blue | `#1E3A8A` | Gradient bottom |
| Accent | `#5EEAD4` | Controller node, tagline |
| Ink | `#0F172A` | Dark background |

Do not edit the files by hand. Change `scripts/brand/make-icons.py` and run it:

```powershell
python scripts/brand/make-icons.py
```

The script needs Pillow. The SVG and the raster files come from the same geometry.

## Telegram bot profile

`devicemesh-bot profile` sets the profile with the Bot API. The bot uses its own token, so the token never leaves the bot device.

| Field | Bot API method | Source in code |
|-------|----------------|----------------|
| Name | `setMyName` | `PROFILE_NAME` in `apps/telegram-bot/src/lib.rs` |
| Short description (profile page, shared links) | `setMyShortDescription` | `PROFILE_SHORT` |
| Description (empty chat) | `setMyDescription` | `PROFILE_DESCRIPTION` |
| Command menu, owner chat only | `setMyCommands` with scope `chat` | `COMMANDS` |
| Photo | `setMyProfilePhoto` | `assets/brand/bot-avatar.jpg` |

- Run it once after the owner is bound, and again after an upgrade.
- The name needs no run: at each start the bot sets `PROFILE_NAME` when Telegram shows another name.
- Each run adds a new photo to the bot's photo history.
- The command menu is set only for the owner's chat. Other users see no menu, and the bot ignores them.
- Telegram limits: name 64, short description 120, description 512 characters. A test checks the limits and checks that each menu command has a handler (`apps/telegram-bot/tests/bot.rs`).

## Installer metadata (ADR 0017)

| Field | Windows (NSIS) | Linux (nFPM `.deb`, `.rpm`) | macOS (`.pkg`) |
|-------|----------------|-----------------------------|----------------|
| Name | DeviceMesh Agent | `devicemesh-agent` | DeviceMesh Agent |
| Identifier | Uninstall key `DeviceMeshAgent` | package `devicemesh-agent` | `io.github.tabrizgulmammadov.devicemesh.agent` |
| Icon | `devicemesh.ico` for installer, uninstaller and Settings > Apps | none | none for the `.pkg` (it shows no app icon); `DeviceMesh Viewer.app` has `DeviceMesh.icns` |
| Version | Version resource of the setup file and `DisplayVersion` | package version | `--version` |
| Publisher or vendor | DeviceMesh | `vendor: DeviceMesh`, `maintainer: Tabriz Gulmammadov <devicemesh.app@gmail.com>` | in the welcome text |
| Description | One line (above) | One line, then the agent description from `apps/agent/Cargo.toml` | Welcome page |
| Home page | `URLInfoAbout` | `homepage` | Welcome page |
| License | License page: `LICENSE-MIT` and `LICENSE-APACHE` | `license: MIT OR Apache-2.0` | License page |

Sources of the fields: `scripts/package/windows/installer.nsi`, `scripts/package/linux/nfpm.yaml` and the `macos` job of `.github/workflows/release.yml`.

Not planned now: an icon and a version resource inside `devicemesh-agent.exe` itself. That needs a resource compiler step and a build dependency, which needs an entry in `DEPENDENCIES.md`.

## GitHub

| Repository | Description | Topics |
|------------|-------------|--------|
| `devicemesh` (public since 2026-12-14) | Manage your own Windows, Linux and macOS devices from Telegram. Self-hosted: signed commands over direct P2P, signed events through your mailbox. No central server. | `rust`, `telegram-bot`, `device-management`, `remote-management`, `self-hosted`, `p2p`, `iroh`, `quic`, `ed25519`, `windows`, `linux`, `macos` |
| `devicemesh-miniapp` (public, GitHub Pages) | Telegram Mini App for DeviceMesh: a static page that sends button actions to your own bot. No server, no data storage. | `telegram-mini-app`, `telegram`, `github-pages`, `static-site`, `devicemesh` |

GitHub has no API for the social preview image. Upload `assets/brand/social-preview.png` in the repository Settings > General > Social preview.
