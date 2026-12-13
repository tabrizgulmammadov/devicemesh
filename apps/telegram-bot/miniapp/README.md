<p align="center"><img src="icon.svg" alt="DeviceMesh" width="96" height="96"></p>

<h1 align="center">DeviceMesh Mini App</h1>

<p align="center">Connect. Control. Anywhere.</p>

This is the Telegram Mini App of DeviceMesh. DeviceMesh lets one owner manage their own Windows, Linux and macOS devices from Telegram.

The page is a static user interface of the owner's own `devicemesh-bot`. It shows the device list that the bot puts in the link. It sends button actions back to the bot through Telegram.

## Open it from the chat button

Open the page with the **Open DeviceMesh** button under the message field of the bot chat. Only this launch can send actions back to the bot (Telegram `sendData`). Opened from the menu, the bot profile or a link, the page shows how to open it the right way.

## What the page does not do

- It has no server code and stores no data.
- It makes no network calls. Its Content Security Policy allows only the Telegram bridge script.
- It holds no secret. The bot checks the Telegram user ID of each action. The page shows a warning and asks for confirmation before approve, reject, revoke, restart and shut down (ADR 0018).

## Files

| File | Purpose |
|------|---------|
| `index.html` | Page and Content Security Policy |
| `app.css` | Styles, with Telegram theme colors |
| `app.js` | Reads the snapshot, sends actions |
| `icon.svg` | Logo and favicon |
| `.nojekyll` | Serves the files as they are on GitHub Pages |

## Host your own copy

Each owner must trust the page at their `miniapp_url`. Host your own copy:

1. Create a public GitHub repository and copy these files to its root.
2. Turn on GitHub Pages for the default branch, root folder.
3. Set `miniapp_url = "https://<user>.github.io/<repo>/"` in the bot `config.toml`.
4. Restart the bot.

## Source

The source of these files is the `apps/telegram-bot/miniapp/` folder of the main DeviceMesh repository. This repository is a published copy for GitHub Pages.

## License

MIT OR Apache-2.0, at your option. See `LICENSE-MIT` and `LICENSE-APACHE`.
