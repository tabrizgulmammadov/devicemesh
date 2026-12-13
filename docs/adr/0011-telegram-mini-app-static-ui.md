# 0011. Telegram Mini App as a static UI of the bot

- Status: Accepted (owner, 2026-12-08, with GitHub Pages from a public repository)
- Date: 2026-12-08
- Amends: ADR 0001 (application boundaries), ADR 0009 (Telegram client)

## Context

The owner wants the bot to look and feel like an app inside Telegram (owner request, 2026-12-08). Text commands work, but they look plain.

Telegram Mini Apps are web pages that open inside Telegram. Facts (read 2026-12-08):

- The page URL must be HTTPS. `WebAppInfo.url`: "An HTTPS URL of a Web App to be opened" ([Bot API](https://core.telegram.org/bots/api#webappinfo)).
- A Mini App opened from a reply keyboard button (`KeyboardButton.web_app`) can call `Telegram.WebApp.sendData(data)`. The bot gets a message with the field `web_app_data`. Data is up to 4096 bytes, and the Mini App closes. "only available for Mini Apps launched via a Keyboard button" ([Mini Apps](https://core.telegram.org/bots/webapps)).
- Telegram says this lets the bot respond "without communicating with any" external server ([Mini Apps](https://core.telegram.org/bots/webapps), Keyboard Button Mini Apps). `web_app_data` is a field of `Message` ([Bot API](https://core.telegram.org/bots/api#message)), so the current `allowed_updates: ["message"]` delivers it.
- Mini Apps opened from an inline button or the menu button send data back with `answerWebAppQuery`. In practice the page must call a server of the bot ([Mini Apps](https://core.telegram.org/bots/webapps)). The bot runs behind NAT with no public HTTPS endpoint (ADR 0009).
- The page must load `https://telegram.org/js/telegram-web-app.js` ([Mini Apps](https://core.telegram.org/bots/webapps), Initializing Mini Apps).
- Bot API 10.2 blocks Mini App methods from origins other than the Mini App domain ([changelog](https://core.telegram.org/bots/api-changelog)).
- GitHub Pages is free for public repositories. Private repositories need a paid plan. Limits: 1 GB site, soft 100 GB per month bandwidth ([GitHub Pages limits](https://docs.github.com/en/pages/getting-started-with-github-pages/github-pages-limits)).
- In a browser, iroh works only through a relay, because a browser cannot open UDP sockets ([iroh #2799](https://github.com/n0-computer/iroh/issues/2799)). Not verified in the iroh 1.6 documentation.

Hard constraints that apply: two applications only; no custom backend; no paid service; Telegram is the control interface only; no bulk data through Telegram; never trust a display name as identity.

## Decision

1. The Mini App is a static user interface of `devicemesh-bot`, not a third application. Source: `apps/telegram-bot/miniapp/` (HTML, CSS, plain JavaScript, no build step, no npm packages). It has no server code.
2. Hosting: a static HTTPS host from a public repository. Default: GitHub Pages (free). The bot config gets `miniapp_url`. The bot rejects a URL that is not `https://`.
3. Launch: only from a reply keyboard button (`KeyboardButton.web_app`). The bot attaches this keyboard to the messages that it already sends. No menu button and no inline button Mini Apps.
4. Bot to page: the bot puts a display snapshot in the URL fragment: `#s=<base64url(JSON)>`. A browser does not send the fragment to the host in the HTTP request ([RFC 3986 §3.5](https://www.rfc-editor.org/rfc/rfc3986#section-3.5)). The snapshot holds only display fields: alias, Device ID, OS, state, last seen, the snapshot time. The page shows "as of HH:MM".
5. Page to bot: only `sendData`, with a small JSON value: `{"v":1,"op":"<op>","dev":"<Device ID>"}`. The bot parses it at the boundary into typed values, looks up the Device ID in the registry, and rejects unknown values. A `web_app_data` message passes the same owner-only filter as a text command.
6. The bot treats the page as untrusted input, like typed text. For `restart` and `shutdown`, the bot sends its own confirm step in the chat with the alias and the full Device ID from the registry. The page cannot confirm a power operation.
7. The page has a Content Security Policy: scripts only from itself and `telegram.org`, `connect-src 'none'`. The page cannot send data to any server. Changed by ADR 0021 (2026-12-13): `connect-src https://*.ts.net`, for the optional live mode to the owner's own bot.
8. Text commands stay. The Mini App is an extra view, not a replacement.
9. Remote desktop (Phase 4) does not use the Mini App. It needs a direct iroh path, and a browser has only a relay path.

```mermaid
sequenceDiagram
    participant O as Owner in Telegram
    participant B as devicemesh-bot
    participant P as Mini App page (static host)
    B->>O: message + keyboard button, URL#s=snapshot
    O->>P: tap button, Telegram opens the page
    Note over P: shows snapshot, no network calls
    P->>O: sendData {"op":"restart","dev":"..."}, page closes
    O->>B: message with web_app_data (owner-only filter)
    B->>O: confirm step: alias + full Device ID
    O->>B: confirm
```

## Alternatives

| Option | Result | Reason |
|--------|--------|--------|
| A. Chat dashboard only (inline buttons, edited messages) | Not chosen by the owner | Fits all constraints, but does not look like an app. Stays as the text fallback. |
| Mini App with a server that validates `initData` | Rejected | Custom backend. The bot has no public HTTPS endpoint. |
| Menu button or inline button Mini App with `answerWebAppQuery` | Rejected | The page must reach a server of the bot. |
| Page hosted on the controller host | Rejected | Needs a public HTTPS endpoint and a certificate. |
| Private repository with GitHub Pages | Rejected | Needs a paid GitHub plan. |
| Other free static hosts (Cloudflare Pages, Netlify) | Allowed, not the default | Not verified in this ADR. The owner can set `miniapp_url` to any HTTPS host. |
| Snapshot in the URL query string | Rejected | The query string goes to the static host and its logs. |
| Remote desktop inside the Mini App | Rejected | Browser iroh is relay-only. Mandatory relay is forbidden. |

## Consequences

- The bot looks like an app: device cards, status colors, buttons, Telegram theme colors.
- One new trust boundary: the page code on the static host. Whoever can change the page can show false data or request operations. Power operations still need the confirm step that the bot writes. See `docs/THREAT_MODEL.md` T24.
- The snapshot is old when the owner opens the page later. The bot sends a fresh keyboard with each reply, and the page shows the snapshot time.
- Each action closes the page (`sendData` behavior). The owner opens it again from the keyboard.
- The project needs a public repository or a public page repository. The page holds no secret, so this is acceptable.
- New code: in the bot, the keyboard, the snapshot builder and the `web_app_data` parser; one static page. No new Rust dependency.

## Limits and open points

- Not verified: Telegram keeps a fragment that the bot puts in the URL and adds its own launch parameters without loss. Test this first (spike, step 1 below).
- Not verified: the maximum URL length of `KeyboardButton.web_app`. The spike measures the snapshot size for 50 devices.
- Not verified: a CSP with `connect-src 'none'` does not break the Telegram bridge script.
- Not verified: `sendData` delivery with `getUpdates` long polling. The facts above suggest it works.
- Each owner must trust the page code at `miniapp_url`. Another installer should host their own copy, not the project copy.

## Plan after acceptance

1. Spike with the dev bot: a minimal page, the fragment, `sendData`, the CSP. Record results in `docs/TELEGRAM_INTEGRATION.md`.
2. Bot: `miniapp_url` config, the keyboard, the snapshot builder, the `web_app_data` parser, with tests for malformed, oversized and unknown input.
3. Page: device list, device card, actions, Telegram theme colors.

## Sources

- Telegram Mini Apps, https://core.telegram.org/bots/webapps, read 2026-12-08.
- Telegram Bot API (WebAppInfo, KeyboardButton, Message, answerCallbackQuery), https://core.telegram.org/bots/api, read 2026-12-08.
- Bot API changelog (10.2, 10.5), https://core.telegram.org/bots/api-changelog, read 2026-12-08.
- GitHub Pages limits, https://docs.github.com/en/pages/getting-started-with-github-pages/github-pages-limits, read 2026-12-08.
- RFC 3986 §3.5 Fragment, https://www.rfc-editor.org/rfc/rfc3986#section-3.5.
- WebAssembly support for iroh, https://github.com/n0-computer/iroh/issues/2799, read 2026-12-08.
