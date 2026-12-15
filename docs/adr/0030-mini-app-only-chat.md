# 0030. The chat shows only the Mini App

- Status: Accepted (owner, 2026-12-15)
- Date: 2026-12-15
- Amends: ADR 0025 (point 1: `/start` no longer sends the button menu), ADR 0021 (point 5: the menu button without live mode)
- Related: ADR 0011, ADR 0018, ADR 0026, threats T24, T31

## Context

Owner request, 2026-12-15: "Hemcinin bot-da ancaq miniapp-in gorunmeyini isteyirem. bot-a daxil olan kimi miniapp acilsin, her sey onun daxilinde olsun." (The bot should show only the Mini App. When the owner enters the bot, the Mini App opens, and everything is inside it.)

Facts, read 2026-12-15 ([Telegram Mini Apps](https://core.telegram.org/bots/webapps)):

- Every launch of a Mini App needs a user action: a keyboard button, an inline button, the menu button, the "Launch app" button of a Main Mini App on the bot profile, a link or the attachment menu. Telegram has no way to open a Mini App by itself when the owner opens the chat.
- `sendData` "is only available for Mini Apps launched via a Keyboard button". Without live mode (ADR 0021), only the keyboard button can act.
- A Main Mini App is set in BotFather and adds a "Launch app" button to the bot profile.

## Decision

1. With `miniapp_url` set, the bot answers `/start` and any text that is not a command with one line, "Everything is in the DeviceMesh app. Tap Open DeviceMesh under the message field.", and the persistent keyboard with the one "Open DeviceMesh" button. No button menu, no command list in the reply.
2. With `miniapp_url` set, the owner's chat has no command list (`deleteMyCommands` for the owner's chat). The menu button opens the live page in live mode; without live mode it is Telegram's default (`MenuButtonDefault`), because a page opened from the menu button cannot act without live mode. `devicemesh-bot profile` follows the same rule.
3. The text commands, `/menu` and `/help` stay as a typed fallback for when the page is down (owner decision in ADR 0018: "Remove the text commands" rejected). They are not shown.
4. Without `miniapp_url`, nothing changes: `/start` sends the button menu, and the chat has the command list.
5. The functions that only the chat has today move into the page in a second step: the bot's own update, the remote desktop for a viewer that the owner already added, and the viewer list with remove. These keep every security check, because the bot does the same registry checks for a page action as for a typed command.
6. These stay in the chat on purpose: the pairing code with its Copy button (the page never holds it, T24) and the command output (ADR 0011). Adding a viewer key from the page is not moved without the owner's decision: an altered page (T24) could add its own viewer key and then open a control session.

## Step 2: the chat functions in the page (2026-12-15)

Point 5 is built. Page actions (version 2, strict fields):

| `op` | Fields | What the bot does |
|---|---|---|
| `updatebot` | `ver` | Updates itself only if `ver` is the release it offers now (`b` in the snapshot). Any other `ver` gets "The page showed an older release". |
| `desktop` | `dev`, `mode` (`view` or `control`), optional `fp` | Checks that the device is approved, picks a stored viewer (`fp` when there are several), and sends the grant. The link comes in the chat, as for `/desktop`. |
| `desktopstop` | `dev` | Ends the session on an approved device. |
| `viewers` | none | Sends the viewer list and the bot key fingerprint to the chat. |
| `viewerrevoke` | `fp` | Removes that stored viewer. |

- `mode` is allowed only with `desktop`, and `fp` only with `desktop` and `viewerrevoke`. `fp` must look like a fingerprint. Any other field or `op`, `vieweradd` included, is refused.
- The snapshot adds `b` (the bot release on offer) and `vw` (viewer fingerprints with the time they were added). It never holds the bot key fingerprint: the owner compares that in the chat (T31).
- The page asks the owner before a control session, before the end of a session, before a viewer is removed and before the bot update. The bot does not ask again in the chat for a control session from the page, like restart and shutdown (ADR 0018). A grant names only a viewer that the owner added in the chat, so an altered page (T24) can open a session only to the owner's own viewer.
- Viewer add stays in the chat (point 6). The page shows "/viewer add CODE" as a hint when there is no viewer.

## Consequences

- The owner sees one thing in the chat: the Open DeviceMesh button. One tap opens the page.
- Without live mode the page still closes after each action, and the answer is a chat message (ADR 0021).
- With live mode the page opens from the menu button and the profile too, and stays open. Setting the Main Mini App in BotFather to `miniapp_url` with `?api=` adds "Launch app" to the profile (docs/TELEGRAM_INTEGRATION.md, Live Mini App with Tailscale Funnel, step 5).
- The page and the bot must match: a page with the step 2 actions needs a bot release with step 2. An older bot refuses the new actions with its usual error, so publish the bot release first, then the page.
- Not checked in a real Telegram chat: `deleteMyCommands`, `MenuButtonDefault` with no command list, and how the persistent keyboard shows on each Telegram app (docs/OWNER_STEPS.md, 5.6).

## Sources

- Telegram Mini Apps, https://core.telegram.org/bots/webapps, read 2026-12-15.
- Telegram Bot API, https://core.telegram.org/bots/api, read 2026-12-15: version 10.5 of 2026-11-22. The fetch tool cut the page before `deleteMyCommands` and `MenuButtonDefault`; both are named in the python-telegram-bot reference (https://docs.python-telegram-bot.org/en/v22.0/telegram.menubuttondefault.html). Check them on a real chat (5.6).
