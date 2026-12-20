<p align="center">
  <img src="assets/brand/bot-avatar.jpg" width="112" height="112" alt="DeviceMesh bot profile picture">
</p>

<h1 align="center">DeviceMesh</h1>

<p align="center"><b>Connect. Control. Anywhere.</b></p>

<p align="center">
  <a href="https://github.com/tabrizgulmammadov/devicemesh/actions/workflows/ci.yml"><img src="https://github.com/tabrizgulmammadov/devicemesh/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/tabrizgulmammadov/devicemesh-releases/releases/latest"><img src="https://img.shields.io/github/v/release/tabrizgulmammadov/devicemesh-releases?label=release" alt="Latest release"></a>
  <img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue" alt="License: MIT OR Apache-2.0">
  <img src="https://img.shields.io/badge/platforms-Windows%20%7C%20Linux%20%7C%20macOS-0d9488" alt="Platforms: Windows, Linux, macOS">
</p>

DeviceMesh lets you manage your own Windows, Linux and macOS devices from a Telegram chat: status, network checks, restart, shutdown, updates and the device's screen. There is no central server. You run every part yourself.

The picture above is the bot's profile picture in Telegram. The bot sets it itself at start, from `assets/brand/bot-avatar.jpg`.

Signed releases are in [devicemesh-releases](https://github.com/tabrizgulmammadov/devicemesh-releases/releases/latest). 1.0.0 is the first stable release.

## How it works

```mermaid
flowchart LR
    YOU((You)) --> TG[Telegram chat<br/>and Mini App]
    TG <--> BOT[devicemesh-bot<br/>on a host you keep on]
    BOT == signed commands, QUIC ==> AG[devicemesh-agent<br/>on each device]
    AG -. your relay when there is no direct path .-> BOT
    AG -- sealed, signed event mail --> MAIL[(Your mailbox)]
    MAIL --> BOT
```

| Program | Runs on | Does |
|---------|---------|------|
| `devicemesh-agent` | Each device, as a service | Keeps the device key, sends boot and IP events by mail, runs signed commands |
| `devicemesh-desktop`, `devicemesh-desktop-wayland` | Each device, in the signed-in session | Captures the screen (H.264 or JPEG) and applies the mouse and keys |
| `devicemesh-bot` | One host you keep on | Your private Telegram bot, the only program that can send commands |
| `devicemesh-view` | Your computer (optional) | Desktop viewer for the remote screen |
| Mini App | Telegram | The page with the devices, the actions and the screen |

- The bot signs each command with its controller key. A device refuses anything else.
- Event mail is sealed to the controller key, so the mail provider cannot read it.
- Commands go to the device over QUIC (iroh). When there is no direct path, they go through an iroh relay that you run on the bot host.

## Limits

- The bot host must be on for you to send commands.
- A device behind carrier-grade NAT or on a network that blocks UDP needs your relay, a VPN you already use, or IPv6 with an open port.
- Telegram and your mail provider see that messages pass. They cannot forge commands.

## Install a device

1. Download the package for your system from [devicemesh-releases](https://github.com/tabrizgulmammadov/devicemesh-releases/releases/latest): `.exe` (Windows), `.deb` or `.rpm` (Linux), `.pkg` (macOS, one per CPU).
2. Check it with minisign 2 and the release key under [Release](#release).
3. In the Mini App, tap **Pair a device**. It shows the steps and the one-line pair command for each system.

From source, the install scripts are in `scripts/install/<os>/`.

### Remote desktop

Setup asks how remote desktop works: on with no question at the screen (the default), on with the person at the screen allowing each session, or off. To change it later, as an administrator:

| OS | Command (`off` turns it off; `--consent ask` asks the person at the screen) |
|----|------------------------------|
| Windows | `powershell -ExecutionPolicy Bypass -File "C:\Program Files\DeviceMesh\devicemesh-remote-desktop.ps1" on -Consent allow` |
| Linux | `sudo devicemesh-remote-desktop on --consent allow` |
| macOS | `sudo devicemesh-remote-desktop on --consent allow` |

- **macOS:** once, in System Settings > Privacy & Security, turn on `devicemesh-desktop` under Screen Recording and under Accessibility. If it is missing, add `/Library/Application Support/DeviceMesh/bin/devicemesh-desktop` with **+**. The helper is signed with a key made on the Mac, so updates keep these permissions.
- **Linux H.264:** `devicemesh-pair` offers to download Cisco's OpenH264 binary and checks its pinned SHA-256. Change it later with `sudo devicemesh-openh264 on` or `off`. Without it, the screen uses JPEG pictures.
- **Wayland:** the Wayland helper shares the screen through the desktop portal: view and control on GNOME and KDE Plasma, view only on wlroots desktops. It was tested in CI only, not by hand.

## Run your own bot

1. Create a bot with BotFather and keep the token. Make an app password for the mailbox that the bot and the devices use.
2. On the bot host, run the install script from `scripts/install/<os>/` as root or administrator. It asks for the token and the mail password without echo, starts the service and prints a one-time link.

   | OS | Command |
   |----|---------|
   | Linux, macOS | `sudo sh install-bot.sh devicemesh-bot --bot <bot username> --mail <address>` |
   | Windows | `powershell -ExecutionPolicy Bypass -File install-bot.ps1 -Binary devicemesh-bot.exe -Bot <bot username> -Mail <address>` |

3. Open the link in Telegram within 10 minutes. The bot binds your Telegram user ID and answers only you.
4. Backups: on Linux, a timer backs the bot up each day once the passphrase file exists:

   ```bash
   sudo sh -c 'umask 077; cat > /etc/devicemesh-bot/backup-passphrase'   # 12 characters or more, then Ctrl+D
   ```

   Keep a copy of the passphrase and of the newest backup off the host. Restore on a new host with `devicemesh-bot restore --from FILE`. Never run two bots with the same token.
5. Optional lines in the bot's `config.toml`:
   - `relay_url = "https://relay.example.org/"` and `relay_access_listen = "127.0.0.1:8789"`: devices reach the bot through an `iroh-relay` on the bot host (open TCP 80, TCP 443 and UDP 7842).
   - `api_listen = "127.0.0.1:8787"` and `api_url = "https://NAME.TAILNET.ts.net"`: the live Mini App and the device's screen, published with `tailscale funnel --bg 8787`.
   - `auto_update = false`: the bot stops updating itself from the latest signed release, which it checks every 15 minutes.

Other bot commands: `set-mail-password`, `rebind-owner`, `rotate-controller-key`, `backup`, `restore`. Stop the service before you run one with `--config <data folder>`.

## Build and test

Rust is pinned in `rust-toolchain.toml`. Each pull request must pass:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
```

Rules: one topic per commit; no secret in code, logs or tests; no `unwrap()` on data from the network, mail, Telegram or disk; a new dependency needs a permissive license (MIT, Apache-2.0, BSD, ISC, Zlib); `unsafe` only in the FFI crates.

## Release

A merge to `main` that raises the workspace version is released by `.github/workflows/release.yml`. It waits for CI on the same commit, builds every package, signs each file in the `release` environment with the secret `MINISIGN_KEY`, makes the tag and the release here, and copies the files to [devicemesh-releases](https://github.com/tabrizgulmammadov/devicemesh-releases) with the secret `RELEASES_TOKEN`. If that copy fails, set the secret and run the job again, or publish by hand with `scripts/release/publish-release.sh` (minisign 2 needed).

The bot and the agents install only a newer version, and only files that verify with this key:

```text
untrusted comment: minisign2 public key CBA80A1DE11D3C70
U0xwPB3hHQqoy8GMmE4JrJhIk948wkXBk7a6Gr1Och3KtvD+xI9Sd4oX
```

The same key is in `docs/minisign.pub`, and every build carries it.

## Security

Report security problems to `devicemesh.app@gmail.com`, not in public issues. Give the component, the version and the steps to reproduce. You get an answer within 7 days. Only the latest release gets fixes.

## Design notes

Code comments name design decisions as `ADR NNNN` and older documents as `docs/....md`. These files were removed after 1.0.0. They are still in [the 1.0.0 tree](https://github.com/tabrizgulmammadov/devicemesh/tree/v1.0.0/docs).

## History

Problems found from the start to 1.0.0, each with the pull request that fixed it.

- 2026-12-09: CI refused the `webpki-roots` license; it is allowed for that crate only ([#2](https://github.com/tabrizgulmammadov/devicemesh/pull/2)).
- 2026-12-11: A command cut by a bot stop was lost; the bot reports it after the next start ([#11](https://github.com/tabrizgulmammadov/devicemesh/pull/11)).
- 2026-12-11: Replies were lost while Telegram was down; they wait in an outbox now ([#16](https://github.com/tabrizgulmammadov/devicemesh/pull/16)).
- 2026-12-11: A command without a result showed "unreachable"; it shows "uncertain" now ([#27](https://github.com/tabrizgulmammadov/devicemesh/pull/27)).
- 2026-12-11: No `RECOVERED` event came after a crash or a long network outage ([#28](https://github.com/tabrizgulmammadov/devicemesh/pull/28), [#30](https://github.com/tabrizgulmammadov/devicemesh/pull/30)).
- 2026-12-13: Mail labels failed on IMAP servers that are not Gmail ([#36](https://github.com/tabrizgulmammadov/devicemesh/pull/36)); mail was read late, now with IMAP IDLE ([#42](https://github.com/tabrizgulmammadov/devicemesh/pull/42)).
- 2026-12-13: Five security advisories in `lettre` ([#48](https://github.com/tabrizgulmammadov/devicemesh/pull/48)).
- 2026-12-14: A security audit found 4 medium and 9 low problems, such as secret backup copies, the pairing code in answers, file modes and unpinned Actions ([#68](https://github.com/tabrizgulmammadov/devicemesh/pull/68) to [#87](https://github.com/tabrizgulmammadov/devicemesh/pull/87)).
- 2026-12-14: Signed test files broke on Windows line endings ([#95](https://github.com/tabrizgulmammadov/devicemesh/pull/95)); the Windows upgrade install failed ([#96](https://github.com/tabrizgulmammadov/devicemesh/pull/96)); setup ran in 32-bit PowerShell ([#105](https://github.com/tabrizgulmammadov/devicemesh/pull/105)).
- 2026-12-14: A bot token or mail password that was not pasted whole was accepted ([#101](https://github.com/tabrizgulmammadov/devicemesh/pull/101)).
- 2026-12-14: The Windows desktop helper kept privileges it did not need ([#142](https://github.com/tabrizgulmammadov/devicemesh/pull/142)) and lost the screen at the sign-in and lock screens ([#148](https://github.com/tabrizgulmammadov/devicemesh/pull/148)).
- 2026-12-15: The journal broke on a full disk ([#165](https://github.com/tabrizgulmammadov/devicemesh/pull/165)); an outage was forgotten across an agent restart ([#166](https://github.com/tabrizgulmammadov/devicemesh/pull/166)).
- 2026-12-15: The Wayland helper refused RGBx frames ([#183](https://github.com/tabrizgulmammadov/devicemesh/pull/183)); windows failed on Windows without a GPU ([#184](https://github.com/tabrizgulmammadov/devicemesh/pull/184)).
- 2026-12-16: Hidden parts of the Mini App showed ([#193](https://github.com/tabrizgulmammadov/devicemesh/pull/193)).
- 2026-12-17: Bot updates and Telegram requests failed with no reason given ([#198](https://github.com/tabrizgulmammadov/devicemesh/pull/198), [#201](https://github.com/tabrizgulmammadov/devicemesh/pull/201)).
- 2026-12-18: The 0.1.7 Windows setup had the wrong default ([#208](https://github.com/tabrizgulmammadov/devicemesh/pull/208)); `set-relay` changed the config owner ([#215](https://github.com/tabrizgulmammadov/devicemesh/pull/215)); macOS loaded a launchd job again too early ([#216](https://github.com/tabrizgulmammadov/devicemesh/pull/216)).
- 2026-12-18: The screen in the Mini App was slow ([#220](https://github.com/tabrizgulmammadov/devicemesh/pull/220), [#222](https://github.com/tabrizgulmammadov/devicemesh/pull/222)); H.264 video followed ([#233](https://github.com/tabrizgulmammadov/devicemesh/pull/233) to [#237](https://github.com/tabrizgulmammadov/devicemesh/pull/237)).
- 2026-12-19: `devicemesh-pair` ran `chown -R` as root ([#243](https://github.com/tabrizgulmammadov/devicemesh/pull/243)); update helpers could delete in their own folder ([#256](https://github.com/tabrizgulmammadov/devicemesh/pull/256)); programs that root runs sat in a folder that others could change ([#283](https://github.com/tabrizgulmammadov/devicemesh/pull/283)).
- 2026-12-19: Event mail that was not sealed was accepted ([#268](https://github.com/tabrizgulmammadov/devicemesh/pull/268)); the agent ran system tools from `PATH` ([#277](https://github.com/tabrizgulmammadov/devicemesh/pull/277)).
- 2026-12-19: The screen session stayed open after the page closed ([#258](https://github.com/tabrizgulmammadov/devicemesh/pull/258)); video showed nothing in some browsers ([#291](https://github.com/tabrizgulmammadov/devicemesh/pull/291)).
- 2026-12-19: macOS asked for the screen permissions again after each update ([#292](https://github.com/tabrizgulmammadov/devicemesh/pull/292)).
- 2026-12-20: View asked for Accessibility on the Mac ([#294](https://github.com/tabrizgulmammadov/devicemesh/pull/294)); the chat filled with "Path: relay." messages ([#295](https://github.com/tabrizgulmammadov/devicemesh/pull/295)).
- 2026-12-20: An update to the running version counted as a failure ([#299](https://github.com/tabrizgulmammadov/devicemesh/pull/299)); the Mac helper did not start again after an update ([#300](https://github.com/tabrizgulmammadov/devicemesh/pull/300)).
- 2026-12-20: Mac video was sent at 2x on Retina screens ([#304](https://github.com/tabrizgulmammadov/devicemesh/pull/304)); the picture was grey when Screen Recording was off ([#306](https://github.com/tabrizgulmammadov/devicemesh/pull/306)).
- 2026-12-20: The screen stopped after 15 minutes ([#309](https://github.com/tabrizgulmammadov/devicemesh/pull/309)) and after a short capture error ([#312](https://github.com/tabrizgulmammadov/devicemesh/pull/312)); Control fell back to JPEG ([#314](https://github.com/tabrizgulmammadov/devicemesh/pull/314)).
- 2026-12-20: On a phone turned sideways, the screen view did not turn and was cut ([#317](https://github.com/tabrizgulmammadov/devicemesh/pull/317)).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.

The screen JPEG encoder (the `jpeg-encoder` crate) is based in part on the work of the Independent JPEG Group.
