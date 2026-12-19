# Architecture Decision Records

Use the `adr` skill to add a record. Only the owner changes a status to `Accepted`.

| No. | Decision | Status |
|-----|----------|--------|
| [0001](0001-two-applications-owner-hosted-controller.md) | Two applications, and the owner hosts the bot as the controller | Accepted |
| [0002](0002-rust-for-both-applications.md) | Rust for both applications | Accepted |
| [0003](0003-iroh-p2p-relay-off-by-default.md) | iroh for P2P, relay off by default | Accepted |
| [0004](0004-device-identity-and-pairing.md) | Device identity, owner identity and pairing | Accepted |
| [0005](0005-email-event-channel.md) | Email is a signed event channel, IMAP and SMTP with an app password | Accepted |
| [0006](0006-signed-commands-and-operation-journal.md) | Signed commands, a session nonce and an operation journal | Accepted |
| [0007](0007-least-privilege-and-power-operations.md) | Least privilege, and one narrow privileged path for restart and shutdown | Accepted |
| [0008](0008-local-files-not-sqlite.md) | Local persistence: TOML config, JSON state, JSON-lines journal | Accepted |
| [0009](0009-telegram-long-polling-minimal-client.md) | Telegram: long polling and a minimal hand-written client | Accepted |
| [0010](0010-supply-chain-and-release-integrity.md) | Supply chain and release integrity | Accepted |
| [0011](0011-telegram-mini-app-static-ui.md) | Telegram Mini App as a static UI of the bot | Accepted |
| [0012](0012-allow-cdla-permissive-for-webpki-roots.md) | Allow CDLA-Permissive-2.0 for webpki-roots only (iroh dependency) | Accepted |
| [0013](0013-mini-app-first-with-chat-confirm.md) | Mini App first, with the confirm step in the chat | Superseded by 0018 |
| [0014](0014-telegram-serverless-not-a-live-link.md) | Telegram Serverless is not a live link to the bot (spike result) | Accepted |
| [0015](0015-windows-power-via-shutdown-exe.md) | Windows restart and shutdown through shutdown.exe with fixed arguments | Accepted |
| [0016](0016-agent-service-install-scripts.md) | Agent service install: OS tools in scripts, and windows-services for the SCM protocol | Accepted |
| [0017](0017-agent-release-packages-per-os.md) | Agent release packages: one native installer per OS, pairing is one command after install | Accepted |
| [0018](0018-mini-app-confirm-in-the-page.md) | Every operation from the Mini App, warning and confirm in the page | Accepted |
| [0019](0019-key-rotation.md) | Key rotation for the device key and the controller key | Accepted |
| [0020](0020-tls-crypto-aws-lc-rs.md) | TLS crypto provider: aws-lc-rs in place of ring | Accepted |
| [0021](0021-mini-app-live-link-free-tunnel.md) | A Mini App that stays open: the bot's own HTTPS endpoint through a free tunnel | Accepted |
| [0022](0022-controller-backup-and-move.md) | Controller key backup and move to another host | Accepted |
| [0023](0023-sealed-event-mail.md) | Event mail sealed to the controller key | Accepted |
| [0024](0024-signed-self-update.md) | Signed self-update with rollback | Accepted |
| [0025](0025-chat-button-menu.md) | Button menu in the chat | Accepted |
| [0026](0026-remote-desktop.md) | Remote desktop: a helper in the user's session, a viewer app, iroh only | Accepted |
| [0027](0027-desktop-helper-pipe.md) | Sessions, screens and the local pipe for the desktop helper | Accepted |
| [0028](0028-remote-desktop-wayland.md) | Remote desktop on Wayland: the desktop portal and PipeWire | Accepted |
| [0029](0029-release-from-main.md) | Release from main, with the bot programs and the bot's own update | Accepted |
| [0030](0030-mini-app-only-chat.md) | The chat shows only the Mini App | Accepted |
| [0031](0031-screen-in-the-mini-app.md) | The device's screen in the Mini App | Accepted |
| [0032](0032-relay-on-the-bot-host.md) | A relay on the bot host, given to each device at pairing | Accepted |
| [0033](0033-jpeg-encoder-ijg.md) | jpeg-encoder for the Mini App screen, with the IJG license | Accepted |
| [0034](0034-h264-video-from-the-device.md) | H.264 video from the device for the Mini App screen | Accepted |
| [0035](0035-mini-app-page-served-by-the-bot.md) | The bot serves the Mini App page itself in live mode | Accepted |
| [0036](0036-h264-on-linux-with-cisco-openh264.md) | H.264 on Linux with Cisco's OpenH264 binary | Accepted |
| [0037](0037-mac-helper-signed-with-a-local-key.md) | The Mac desktop helper is signed with a key made on the Mac | Accepted |
