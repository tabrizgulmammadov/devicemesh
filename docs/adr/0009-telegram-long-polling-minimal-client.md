# 0009. Telegram: long polling and a minimal hand-written client

- Status: Accepted (owner, 2026-12-04)
- Date: 2026-12-04

## Context

The bot runs on an owner device, usually behind NAT, with no public HTTPS endpoint.
Current Bot API version: 10.5, 2026-11-22 ([changelog](https://core.telegram.org/bots/api-changelog)).

## Decision

1. Use `getUpdates` long polling. No webhook.
2. Write a small client for the methods that the bot uses: `getUpdates`, `sendMessage`, `editMessageText`, `deleteMessage`, `answerCallbackQuery`, `setMyCommands`, `deleteWebhook`. Use `reqwest` with `rustls` and `serde`.
3. Accept updates only from the bound owner's numeric Telegram user ID, and only in the private chat with that user. Ignore all other senders silently. Log a counter of ignored updates, not their content.
4. Put a short opaque key in `callback_data` (limit 64 bytes): for example `c:<12-char id>`. The bot keeps the full request in memory and in its journal. `callback_data` never contains a Device ID that the bot trusts without a lookup.
5. Escape every device alias before it goes into a message.
6. Store the bot token in the bot secret file. It never appears in logs or errors.
7. Confirm an update (next `getUpdates` offset) only after the bot has written it to its journal (ADR 0006, bot side recovery).

ADR 0011 adds a reply keyboard with a `web_app` button and the `web_app_data` message field. No new method.

## Facts

- `getUpdates` and webhooks are mutually exclusive. ([Bot API](https://core.telegram.org/bots/api))
- Undelivered updates are kept for at most 24 hours. ([Bot API](https://core.telegram.org/bots/api))
- Message text is 1 to 4096 characters. `callback_data` is 1 to 64 bytes. ([Bot API](https://core.telegram.org/bots/api))
- About 1 message per second per chat. ([FAQ](https://core.telegram.org/bots/faq))
- User IDs have at most 52 significant bits. ([Bot API](https://core.telegram.org/bots/api))
- Telegram servers can read bot chats. Only secret chats are end-to-end encrypted, and bots do not use them. ([Telegram FAQ](https://telegram.org/faq)) The statement "bot chats are cloud chats" is an inference, not verified on a page.

## Alternatives

| Option | Result | Reason |
|--------|--------|--------|
| teloxide 0.17.0 | Rejected | No release since 2025-07-11. Large framework for six methods. |
| frankenstein 0.54.0 | Rejected | WTFPL license is outside the permissive list. |
| Webhook | Rejected | Needs a public HTTPS endpoint. |
| Local Bot API server | Rejected | A third program to run. No need for large files. |

## Consequences

- Telegram sees the commands and results in the chat. It cannot forge a command to an agent, because the agent accepts only commands signed by the controller key, which stays on the controller host.
- An attacker with the owner's Telegram account can send commands through the bot. Mitigation: a confirm step for `restart` and `shutdown`, and Telegram's own account protection. See `docs/THREAT_MODEL.md` T1.
- If the bot is off for more than 24 hours, old Telegram requests are lost. This is acceptable: the owner sends them again.
- Each new Bot API version can add fields. The client ignores unknown fields.
