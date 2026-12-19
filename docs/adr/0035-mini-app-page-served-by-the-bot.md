# 0035. The bot serves the Mini App page itself in live mode

- Status: Accepted (2026-12-19, the owner in the task chat: "Butun bosluqlar, problemleri hell et. aciq hec bir problem olmasin")
- Date: 2026-12-19
- Amends: ADR 0011 (where the page is hosted), ADR 0021 (who may call the endpoint), ADR 0031 (who is the viewer)
- Related: threats T24, T28, T35; security audit 2026-12-19 finding O1

## Context

Security audit 2026-12-19, O1 (High): in live mode the page that the chat menu button opened came from GitHub Pages (the `devicemesh-miniapp` repository) with `?api=` pointing at the bot's Funnel address. Since ADR 0031 that page is the viewer of the device's screen. With `remote_desktop_consent = "allow"`, the default that pairing and the setup suggest and that the owner chose (nobody at the device is asked), whoever could change that page, the repository or the owner's GitHub account could open a control session on any device with no tap in the chat, take the picture and send input, and, because the page sets its own CSP in a `<meta>` tag, remove that CSP and send the picture anywhere. T24 said that remote desktop sessions go only to viewers that the owner added in the chat; the page broke that.

The owner asked for no question at the device, so the consent stays `allow`. What changes is where the page comes from and who may call the endpoint.

Facts:

- Telegram signs `initData` with the bot token for every launch that has it: the menu button, the chat list's Open button (Main Mini App), a link. `initData` does not say which page address was opened. So any page that this bot opens, the GitHub Pages copy from the chat list included, gets an `initData` of the owner that the endpoint accepts (T28).
- A browser sends `Origin` on every `POST`, and a page cannot change it. A program outside a browser can send any `Origin`.
- Tailscale Funnel ends TLS on the bot host (ADR 0021), so the page address, query included, travels only between the owner's Telegram client and the bot.
- `frame-ancestors` works only in a header, not in a `<meta>` policy. Telegram Web shows a Mini App in a frame of `web.telegram.org`; the mobile and desktop apps open it in their own web view.

## Decision

1. **The page is in the program.** `apps/telegram-bot/miniapp/{index.html,app.js,screen.js,app.css,icon.svg}` are built into `devicemesh-bot` with `include_bytes!`, so a release signs them with the bot (ADR 0010, 0024). In live mode the endpoint serves them on `GET /app/` (the index) and `GET /app/<name>`; any other `GET` is 404. A test checks that the served bytes are the repository files.
2. **Headers.** Each file goes out with its own `Content-Type`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer` (the address holds the page key), `Cross-Origin-Resource-Policy: same-origin`, `Cache-Control: no-cache`, and a `Content-Security-Policy` header equal to the page's `<meta>` policy except `connect-src 'self'` and `frame-ancestors https://web.telegram.org https://webk.telegram.org https://webz.telegram.org`. Both policies apply, so the page can call only the bot's own origin. API answers carry no CORS header.
3. **Same origin only.** The endpoint accepts `POST /v1` only with `Origin` equal to the origin of `api_url`, the bot's own page. Before, it was the origin of `miniapp_url` (GitHub Pages).
4. **Page key.** The chat menu button opens `https://NAME.TAILNET.ts.net/app/?api=https://NAME.TAILNET.ts.net&k=KEY`. `KEY` is HMAC-SHA256 of `devicemesh/v1/miniapp-page-key` under the bot token, 64 hex digits: no file, and it changes when the owner changes the bot token. The page sends it with every request and the endpoint compares it in constant time before it checks `initData`; a request without it gets 403 "open DeviceMesh from the menu button of the bot chat". So an `initData` that another page of this bot captured is useless even from a program that forges `Origin`. The page key is never logged; the page's diagnostics show only whether it is there.
5. **The GitHub Pages copy is a signpost.** The chat list's Open button (BotFather's Main Mini App) keeps the GitHub Pages address. It has no key and the wrong origin, so it cannot act in live mode; `app.js` treats a page without a key as not live and shows the launch page that points to the chat. The owner must not put the menu button's address (with `k=`) into BotFather: BotFather's address opens for any user. The page code is the same file in both places.
6. **No `sendData` in live mode.** Page data from a keyboard button (only a button left from before live mode can still open another copy of the page) does nothing; the bot answers that only the menu button's page acts.
7. **Unchanged.** Without live mode, the page at `miniapp_url` and `sendData` work as before (ADR 0011, 0018, 0030; T24 as accepted). The consent default stays `allow` (ADR 0031, Decision 5).

## Consequences

- An altered GitHub Pages site, repository or GitHub account can no longer open a screen session or act in live mode. Changing the page that acts now needs a signed release of the bot (T15).
- The page in the bot is the page of the bot's version. An update of the page needs a bot release; the bot updates itself (ADR 0024).
- The GitHub Pages copy is still published for the chat list and for owners without live mode. It should be refreshed with each release so the two stay the same file.
- The page key is a bearer value in the menu button's address. Who can see it: the owner's Telegram clients and Telegram's servers (which also hold the bot token), and anyone who can read the bot host's memory or bot token (T19). It does not replace `initData`; both are needed.

## Rejected

- A chat tap for each control session from the page: the owner asked for one tap in the page (ADR 0031).
- `ask` as the default consent: the owner asked for no question at the device.
- Keeping the GitHub page and trusting `Origin` only: a program can forge it with a captured `initData`.
- A random page key per start: a Telegram client that kept the old menu button address would fail until it reloads the bot's menu.

## Not checked

- Telegram Web in a browser frame and each Telegram app with the page on a `ts.net` address (the Linux tests run the endpoint on loopback).
