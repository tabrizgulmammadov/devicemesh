<p align="center"><img src="https://raw.githubusercontent.com/tabrizgulmammadov/devicemesh/main/assets/brand/bot-avatar.jpg" alt="DeviceMesh bot profile picture" width="112" height="112"></p>

<h1 align="center">DeviceMesh Mini App</h1>

<p align="center">Connect. Control. Anywhere.</p>

This is the Telegram Mini App of DeviceMesh. DeviceMesh lets one owner manage their own Windows, Linux and macOS devices from Telegram.

The page is a static user interface of the owner's own `devicemesh-bot`. It shows the device list that the bot puts in the link. It sends button actions back to the bot through Telegram.

## Two modes

- **Chat button (default).** Open the page with the **Open DeviceMesh** button under the message field of the bot chat. Only this launch can send actions back to the bot (Telegram `sendData`). The page closes after each action, and the answer comes in the chat.
- **Live (optional).** The owner publishes the bot's local endpoint with Tailscale Funnel and sets `api_listen` and `api_url` in the bot `config.toml`. The bot then serves these same files itself, from the program, at `https://NAME.TAILNET.ts.net/app/`, and points the chat menu button there, with `?api=` and a page key `k=` in the address. That page stays open and shows the answers. The bot answers only requests from its own origin that carry the page key, checks the Telegram `initData` signature of each request and acts only for the owner. This GitHub Pages copy cannot act in live mode. With the bot's own page as its Main Mini App (BotFather), a device's pairing QR opens that page, which shows the code to type on the computer and then that the device is paired.

## What the page does not do

- It has no server code and stores no data.
- Its Content Security Policy allows the Telegram bridge script and, for live mode, calls to `https://*.ts.net` only. The page calls only an address of the form `https://NAME.TAILNET.ts.net` from its own `?api=` value.
- It holds no secret. The bot checks the Telegram user ID of each action, and in live mode the `initData` signature too. The page shows a warning and asks for confirmation before approve, reject, delete, restart and shut down.

## Files

| File | Purpose |
|------|---------|
| `index.html` | Page and Content Security Policy |
| `app.css` | Styles: design tokens on Telegram's theme colors (light and dark from Telegram's `colorScheme`), safe areas, the screen console |
| `i18n.js` | Every text of the page in English, Azerbaijani and Russian, and the language choice |
| `app.js` | Reads the snapshot, sends actions, live mode, and the per-system pair steps and commands |
| `screen.js` | The device's screen in live mode: stream, canvas, touch, mouse and keys |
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
