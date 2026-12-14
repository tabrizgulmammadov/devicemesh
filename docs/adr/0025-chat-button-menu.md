# 0025. Button menu in the chat

- Status: Accepted (2026-12-14, the owner in the task chat: "Duymeni veya funnel-i kenara qoyma, onlari da et. Sadece funnel optional qalsin.")
- Date: 2026-12-14
- Related: ADR 0009 (Telegram bot), ADR 0011 (Mini App), ADR 0018 (confirm in the page), ADR 0021 (live Mini App), threats T1, T12, T24

## Context

The owner wants every action by tapping, with no typed command and no added infrastructure. The Mini App (ADR 0011) works from the reply keyboard button only; from the menu button or the bot profile it needs live mode, and live mode needs a public HTTPS endpoint through Tailscale Funnel (ADR 0021). Funnel stays, but optional.

Telegram inline keyboards need nothing outside Telegram: a button press reaches the bot as a `callback_query` update through the same `getUpdates` long poll. The bot answers with `answerCallbackQuery` and can change the message and its buttons with `editMessageText`. Callback data holds 1 to 64 bytes. Sources: [Bot API, CallbackQuery and InlineKeyboardButton](https://core.telegram.org/bots/api#callbackquery), read from the existing client code and the Bot API reference; not checked in a real chat.

## Decision

1. `/menu`, and `/start` from the owner, send one menu message with inline buttons: one button per device (alias and state, at most 30), Pair a device, Refresh.
2. A device button changes the same message to the device view: OS, agent version, state, last seen, last command, Device ID, and the fingerprint while pending. Buttons by state: approved has Status, Uptime, Net diag, Public IP, Connection test, Restart, Shut down, New key, Revoke, and "Update to X.Y.Z" when a newer release is known (ADR 0024); pending has Approve and Reject; revoked has none. Each view has a way back to the list.
3. Restart, Shut down, New key, Update, Approve, Reject and Revoke first change the message to a question with Yes and Cancel. Approve shows the fingerprint to compare. Yes acts only if it answers the last question, for the same device and step, within 2 minutes (`CONFIRM_TTL_MS`). The question lives in memory only.
4. Read commands answer as a new message, as with typed commands. Pair sends the code as a new message with its Copy button.
5. Callback data is short text, parsed strictly: `m`, `p`, `d:ID`, `r:CODE:ID`, `a:CODE:ID`, `y:CODE:ID`, with the full lower-case Device ID. Anything else shows the list again.
6. A press counts only from the bound owner, in the private chat with the owner. Others are ignored like other updates. Each press is journaled as an update, so a press is never handled twice.
7. `getUpdates` asks for `message` and `callback_query`.

## Consequences

- Every action works by taps in the chat with no endpoint, no tunnel and no account other than Telegram. The Mini App and the optional live mode stay as they are.
- The state checks are the same as for typed commands: a stale button gets the current state, not an action.
- A captured Telegram session (T1) can still press the buttons, as it can type commands. The confirm step and the 2-minute limit stay.
- Not checked in a real Telegram chat (docs/OWNER_STEPS.md, section 5).
