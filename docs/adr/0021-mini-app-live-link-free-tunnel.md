# 0021. A Mini App that stays open: the bot's own HTTPS endpoint through a free tunnel

- Status: Accepted (2026-12-13, the owner in the task chat: "butun task-lari icra et ve bitir, aciq hec bir task qalmasin")
- Date: 2026-12-13
- Related: ADR 0011 (static page), ADR 0014 (Serverless is not a live link), ADR 0018 (actions from the page)
- Amended by: ADR 0035 (2026-12-19): the bot serves the page itself; only its own origin with the page key may call the endpoint.

## Context

Owner request, 2026-12-13: "mini app-i muasir uslubda yeniden dizayn et, tam islek olsun ... mini app hemise islemir bezen command teleb edir. Tam mini app kimi isletmek ucun neler lazimdir, novebti task kimi elave et. Tam pulsuz yol varsa, onu elave et."

Why the page sometimes needs a typed command today:

- `sendData` "is only available for Mini Apps launched via a Keyboard button" ([Mini Apps](https://core.telegram.org/bots/webapps)). A page opened from the menu button, the bot profile ("Open App") or a link cannot send an action. It also has no snapshot, so it shows no devices.
- `sendData` closes the page after each action ([Mini Apps](https://core.telegram.org/bots/webapps)). The answer is a chat message.
- The keyboard button can be hidden behind the keyboard icon, or missing when Telegram refused a message with the button (the bot then sends the text without it, `outbox::deliver`).

The redesign on 2026-12-13 (this ADR's pull request) fixes what a static page can fix: it finds a launch that cannot send (`initData` is empty only for a keyboard-button launch) and tells the owner where the working button is. It cannot remove the limits above. Only a live link between the page and the bot removes them.

ADR 0014: a live link needs a public HTTPS address of the bot, and that "need[s] a new ADR that the owner accepts", because hard constraint 1 says "No custom backend" and "No mandatory relay".

Facts, read 2026-12-13:

- Telegram: the Mini App gets `initData` for menu button, Main Mini App and link launches; "Validate data from this field before using it on the bot's server" ([Mini Apps](https://core.telegram.org/bots/webapps)). Since Bot API 8.0 a third party can validate it "without knowing the App's bot token" (same page, changelog).
- Tailscale Funnel: "available for all plans", including the free Personal plan. Ports 443, 8443 and 10000 only. Names in the form `<tailnet-name>.ts.net`. HTTPS only. Beta. Bandwidth limits exist but are "non-configurable", with no figures given. Needs Tailscale 1.38.3 or later, MagicDNS and HTTPS certificates on ([Tailscale Funnel](https://tailscale.com/docs/features/tailscale-funnel)).
- Cloudflare Quick Tunnels (`trycloudflare.com`): free, no account, a random subdomain at each start, 200 requests in flight, no Server-Sent Events, no SLA or uptime guarantee, "intended for testing and development only" ([TryCloudflare](https://developers.cloudflare.com/cloudflare-one/networks/connectors/cloudflare-tunnel/do-more-with-tunnels/trycloudflare/)).
- Tailscale Funnel ends TLS on the Tailscale client of the bot host and proxies plain HTTP to the local service; "only http://127.0.0.1 is currently supported for proxies". `tailscale funnel --bg 8787` keeps it on after a restart; `tailscale funnel reset` turns it off ([tailscale funnel command](https://tailscale.com/kb/1311/tailscale-funnel), read 2026-12-13).
- The `initData` check, read 2026-12-13 from the source of the `tma-init-data` crate and a published example, because the fetch tool cut the Telegram page before that section: the data-check string is every field except `hash`, URL-decoded, as `key=value` lines sorted by key, joined with a line feed; the secret key is HMAC-SHA256 of the bot token under the key `WebAppData`; `hash` is the lowercase hex HMAC-SHA256 of the data-check string under the secret key. The `signature` field stays in the data-check string. Check this against the Telegram page on a real device (TESTING.md).
- `setChatMenuButton` takes `chat_id` and `menu_button`; a `MenuButtonWebApp` is `{"type":"web_app","text":...,"web_app":{"url":...}}` ([Bot API](https://core.telegram.org/bots/api#setchatmenubutton)).
- Not verified: the cost of a Cloudflare named tunnel without an own domain.

## Options

| Option | Free | Stable address | Account | Extra third party | Result |
|--------|------|----------------|---------|-------------------|--------|
| A. Keep the static page (today, after the redesign) | Yes | Yes | No | No | Works only from the keyboard button. Closes after each action. |
| B. Tailscale Funnel to a local port of the bot | Yes (all plans) | Yes, `*.ts.net` | Tailscale | Tailscale | Proposed default. |
| C. Cloudflare Quick Tunnel | Yes | No, new name at each start | No | Cloudflare | For tests only. The bot would set the new address at each start. |
| D. Port forward or public IPv6, own domain, Let's Encrypt | Domain may cost money | Yes | Domain registrar | No relay | Fails behind CGNAT. Router setup for each owner. |
| E. Cloudflare named tunnel | Account free, needs a domain on Cloudflare | Yes | Cloudflare | Cloudflare | Not fully free. |
| F. Telegram Serverless | Unknown | Yes | Telegram | No | Rejected in ADR 0014. |

## Decision

1. Add an opt-in live mode to `devicemesh-bot`. Off by default; the static page and the keyboard button stay as they are.
2. In live mode the bot listens on `127.0.0.1` only, on a port from `config.toml` (`api_listen`). Tailscale Funnel (option B) publishes that port with HTTPS. The bot never opens a port on a public interface itself.
3. Every request carries the Mini App `initData`. The bot checks its signature with the bot token, as the Telegram docs say, refuses an old `auth_date`, and accepts only the bound owner's Telegram user ID. No other login, no cookies, no stored session.
4. The page calls the same typed actions as today (`AppAction`), with the same registry checks, warnings and journal (ADR 0006, ADR 0018). The answer goes back to the page as JSON: the result of the operation and a fresh snapshot. The page stays open.
5. The bot sets the owner chat's menu button to the Mini App (`setChatMenuButton`, per chat), so the page opens from the menu, the profile and the keyboard alike.
6. The page CSP gets `connect-src https://*.ts.net`. One static page serves every owner, so the CSP cannot name one host; `app.js` calls only an address of the form `https://NAME.TAILNET.ts.net` from its own `?api=` value. An altered page could call any address anyway (T24), so the wildcard adds no new attacker.
7. Command output stays in the chat. The page shows the operation's outcome (done, failed, refused, not reached) from the fresh snapshot, which it asks for again every 3 seconds for up to a minute after an operation.

```mermaid
sequenceDiagram
    participant O as Owner in Telegram
    participant P as Mini App page (static host)
    participant F as Tailscale Funnel (HTTPS)
    participant B as devicemesh-bot (127.0.0.1)
    participant A as devicemesh-agent
    O->>P: open from menu, profile or keyboard
    P->>F: POST /v1, initData + {"v":2,"op":"uptime","dev":ID}
    F->>B: forward to the local port
    B->>B: check initData signature, owner ID, age
    B->>A: signed command over iroh (as today)
    A-->>B: signed result
    B-->>P: JSON: reply text + fresh snapshot
    A-->>B: (later) signed result
    B-->>O: result message in the chat
    P->>F: POST /v1 "devices" (every 3 s, up to 1 min)
    B-->>P: snapshot with the outcome
    Note over P: page stays open
```

## Consequences

- The page works from every launch, stays open and shows results in place. No typed command is needed.
- New trust boundary: a public HTTPS endpoint on the controller host. Anyone can reach it; only a valid owner `initData` gets past it. Threat model entry T28 and rate limits.
- New third party: Tailscale (account, client on the bot host, beta service). The owner must accept it, because hard constraint 1 forbids a custom backend and a mandatory relay. Live mode stays optional, so no owner must use it.
- New code in the bot: a small HTTP server (new Rust dependency, a separate decision in `docs/DEPENDENCIES.md`), the `initData` check, JSON answers. New code in the page: `fetch` calls and a live status.
- The Main Mini App and `setChatMenuButton` details, and the exact `initData` check, are read and recorded in the spike before code.

## Implementation (2026-12-13)

- `config.toml`: `api_listen` (a loopback address, for example `127.0.0.1:8787`) and `api_url` (`https://NAME.TAILNET.ts.net`, port 443, 8443, 10000 or none). Both or neither; live mode also needs `miniapp_url`. `load` refuses anything else.
- `apps/telegram-bot/src/live.rs`: `verify_init_data` (constant-time HMAC compare; `auth_date` at most 1 hour old and at most 60 s in the future), and the endpoint: HTTP/1.1, `POST /v1` only, body `{"init_data":...,"action":...}` at most 8 KiB, `Origin` must be the `miniapp_url` origin, 60 requests a minute for the whole endpoint, 32 connections, 10 s to read the header, 30 s per connection, no keep-alive.
- The main loop answers each request: `Bot::live` checks `initData` and the owner, then runs the same `app_action` as `sendData`. The chat gets the same reply as with `sendData`, except the list refresh and the test ping, which only the page needs.
- The bot adds `?api=` to every Mini App address it sends, and at start and at owner binding sets the owner chat menu button to the page (or back to the command list when live mode is off).
- No new crate in `Cargo.lock`: `hyper`, `hyper-util`, `http-body-util`, `hmac` and `form_urlencoded` were already in the tree (`docs/DEPENDENCIES.md`).
- No spike on a real Funnel host was possible from the cloud workspace. The owner's setup steps are in `docs/TELEGRAM_INTEGRATION.md`, and the real-device checks in `docs/TESTING.md`.

## Plan after acceptance (done 2026-12-13 except the spike on a real host)

1. Spike: Funnel on the dev bot host, a test endpoint, `initData` check, page `fetch` from the menu button. Record the results in `docs/TELEGRAM_INTEGRATION.md`.
2. Threat model T28 and the HTTP dependency decision.
3. Bot: `api_listen`, the endpoint, the menu button. Tests for a bad signature, an old `auth_date`, another user, oversized and unknown input.
4. Page: live mode with results in the page; the keyboard mode stays.
5. Install docs for Tailscale Funnel on Windows, Linux and macOS.

## Sources

- Telegram Mini Apps, https://core.telegram.org/bots/webapps, read 2026-12-13.
- Tailscale Funnel, https://tailscale.com/docs/features/tailscale-funnel, read 2026-12-13.
- Cloudflare TryCloudflare, https://developers.cloudflare.com/cloudflare-one/networks/connectors/cloudflare-tunnel/do-more-with-tunnels/trycloudflare/, read 2026-12-13.
- Tailscale Funnel command, https://tailscale.com/kb/1311/tailscale-funnel, read 2026-12-13.
- Telegram Bot API, setChatMenuButton, https://core.telegram.org/bots/api#setchatmenubutton, read 2026-12-13.
- `tma-init-data` crate source, the `initData` check, read 2026-12-13.
- ADR 0014, this repository.
