# 0014. Telegram Serverless is not a live link to the bot (spike result)

- Status: Accepted (owner, 2026-12-11)
- Date: 2026-12-08
- Related: ADR 0001 (application boundaries), ADR 0009 (Telegram client), ADR 0011 and ADR 0013 (Mini App)

## Context

The owner wants the Mini App to stay open and to do everything inside it (owner request, 2026-12-08). With a keyboard-button launch, `sendData` closes the app after each action (ADR 0011, ADR 0013). To stay open, the page needs a live link to `devicemesh-bot`, which runs on the owner's PC with `getUpdates` long polling, behind NAT, without a public HTTPS address.

The owner chose a spike on Telegram Serverless first, because it needs no open port and adds no third party besides Telegram.

Facts, read 2026-12-08 at https://core.telegram.org/bots/serverless, https://core.telegram.org/bots/webapps and https://core.telegram.org/bots/api:

- Serverless runs "backend code for your bot and Mini App directly on Telegram's infrastructure" (Serverless, intro). The page calls an endpoint with `Telegram.WebApp.Serverless.call(name, input)` and gets JSON back (Endpoints). Listed on the Serverless page as new on 2026-10-06.
- "Endpoints can only be called this way", that is, from the bot's Mini App by a Telegram user (Endpoints). "A call without valid init data is rejected with 401 before your code runs" (Endpoints).
- `initData` "is empty if the Mini App was launched from a keyboard button or from inline mode" (webapps, WebAppInitData). Our launch (ADR 0011) is a keyboard button.
- Updates of a Serverless bot: "Telegram delivers updates to your bot through a webhook", "which the platform manages for you" (CLI reference, webhook). The Bot API: "You will not be able to receive updates using getUpdates for as long as an outgoing webhook is set up" (Getting updates, setWebhook).
- The CLI uses "a separate token from your bot's API token". The CLI has no command to read or write the Serverless key-value store (CLI reference). No outside HTTP API for that store was found.
- An endpoint has "no network except through the SDK's fetch", which is HTTP (The module system; HTTP). No UDP and no IMAP.
- Endpoint timeout, price, free tier, quotas per account, SLA, data location and terms: not found on the page or in the Telegram FAQ.

## Decision

Do not use Telegram Serverless as the live link between the Mini App and `devicemesh-bot`.

## Reasons

| Path that the link needs | Serverless | Result |
|--------------------------|-----------|--------|
| Page to the cloud | `Serverless.call` with `initData` | Works only with a menu button or Main Mini App launch, not with our keyboard button. |
| Cloud to the PC bot | Endpoint `fetch()` over HTTP | The PC has no public HTTPS address. Same problem as before. |
| PC bot to the cloud | Key-value store, endpoint call | No outside access was found. Endpoints accept only Mini App calls. |
| Cloud updates and PC `getUpdates` together | Platform webhook | A webhook stops `getUpdates`. Not found: a Serverless project without the webhook. |
| Move the whole bot to Serverless | Endpoint code | Not possible: the bot dials devices over iroh (UDP) and reads IMAP. Both are outside HTTP `fetch`. The controller private key would leave the owner's PC. |

Indirect signals through Bot API state (for example a pinned message that both sides read with `getChat`) are possible in theory. They are fragile, not documented for this use and can hit rate limits. Rejected.

## Consequences

- The Mini App still closes after each action, as in ADR 0013.
- A Mini App that stays open needs a public HTTPS address of the bot: its own (port forward or IPv6, a domain, a certificate) or a tunnel service. Both break hard constraint 1 ("No custom backend", "No mandatory relay") and need a new ADR that the owner accepts.
- If Telegram adds a documented way for a program outside Telegram to call or be called by Serverless endpoints, check this ADR again.

## Sources

- Telegram Serverless, https://core.telegram.org/bots/serverless, read 2026-12-08.
- Telegram Mini Apps (WebAppInitData, Serverless), https://core.telegram.org/bots/webapps, read 2026-12-08.
- Telegram Bot API (setWebhook), https://core.telegram.org/bots/api#setwebhook, read 2026-12-08.
- Telegram FAQ, https://telegram.org/faq, read 2026-12-08 (no Serverless entry found).
