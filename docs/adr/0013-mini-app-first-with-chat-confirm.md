# 0013. Mini App first, with the confirm step in the chat

- Status: Superseded by 0018 (owner decision, 2026-12-11)
- Date: 2026-12-08
- Amends: ADR 0011 (points 5, 6 and 8)

## Context

The owner wants to do every operation in the Mini App and not type commands (owner request, 2026-12-08: "Birbasa ancaq mini app istifade olunsun, butun emeliyyatlar uidan icra olunsun."). The owner chose "App-first, no server" over a bot with a public HTTPS address or a tunnel.

Facts (read 2026-12-08):

- A Mini App launched from a keyboard button sends data with `sendData`, "and the Mini App is closed" ([Mini Apps](https://core.telegram.org/bots/webapps)). Without a server, the page cannot stay open after an action.
- A reply keyboard button with only `text`: "it will be sent as a message when the button is pressed" ([Bot API, KeyboardButton](https://core.telegram.org/bots/api#keyboardbutton)).
- `InlineKeyboardButton.copy_text` (CopyTextButton) copies text to the clipboard, "1-256 characters" ([Bot API, CopyTextButton](https://core.telegram.org/bots/api#copytextbutton)). Added in Bot API 7.11 ([changelog](https://core.telegram.org/bots/api-changelog)). A `dm1-` pairing code is shorter than 256 characters (test `mini_app_runs_an_operation_and_the_snapshot_shows_its_outcome`).
- `sendMessage.reply_markup` is one of "InlineKeyboardMarkup or ReplyKeyboardMarkup or ReplyKeyboardRemove or ForceReply" ([Bot API, sendMessage](https://core.telegram.org/bots/api#sendmessage)). One message has one markup.
- ADR 0011: the page is untrusted (T24), and "The page holds no secret". Whoever changes the page at `miniapp_url` can also remove its CSP, because the CSP is in the page.

## Decision

1. The Mini App is the main interface. Each device card has buttons for the actions that its state allows: authorized devices get Status, Uptime, Net diag, Public IP and Revoke; pending devices get Approve and Reject. The page also has Refresh list and Pair device. Text commands stay as the fallback (ADR 0011 point 8 changes from "extra view" to "main view").
2. `sendData` JSON: `{"v":1,"op":"<op>","dev":"<Device ID>"}`. `dev` is required for `approve`, `revoke`, `status`, `uptime`, `netdiag` and `publicip`, and not allowed for `devices`, `pair` and `ping`. Unknown fields and other values are refused. `restart` and `shutdown` are refused until they get their own confirm step.
3. Read-only operations from the page run at once, through the same path as the text command: the bot resolves the full Device ID to an authorized device in its registry and writes `CommandSent` before the dial.
4. Approve and revoke from the page only ask. The bot answers with the alias, the full Device ID and, for approve, the fingerprint from its own registry. The reply keyboard then has the buttons `/approve <Device ID>` and `/revoke <Device ID>`. A tap sends that text command as the owner. The page cannot press a chat button, so an altered page cannot approve or revoke. The pairing request message gets the same two buttons.
5. The pairing code never goes into the page. The code message has an inline "Copy code" button (`copy_text`). The snapshot has only the expiry time of the open code (`p`), so the page can show "a code is open until HH:MM".
6. The snapshot gets the outcome of the last command for each device: operation, `ok`, `failed`, `rejected` or `unreachable`, and the time (`l`). The command output stays in the chat.
7. Chat replies to page actions are short, and each reply carries a fresh "Open DeviceMesh" button.

```mermaid
sequenceDiagram
    participant O as Owner
    participant P as Mini App page
    participant B as devicemesh-bot
    O->>P: tap Approve on a pending device
    P->>B: sendData {"op":"approve","dev":ID}, page closes
    B->>O: "Approve NAME? Fingerprint ..." + buttons /approve ID, /revoke ID
    O->>B: tap /approve ID (a text message)
    B->>O: "Approved NAME." + Open DeviceMesh
```

## Alternatives

| Option | Result | Reason |
|--------|--------|--------|
| Approve and revoke directly from the page | Rejected | An altered page (T24) could approve a rogue device (T11) or revoke all devices. |
| Pairing code in the snapshot, Copy button in the page | Rejected | The page would hold a secret. An altered page could send the code out and pair a rogue device first. Clipboard write in the Telegram web view: not verified. |
| Command output in the snapshot | Rejected | Public IP and network addresses would reach the page code. The output is already in the chat, where the page closes. |
| Inline confirm buttons (`callback_data`) | Not chosen | Needs `callback_query` updates and `answerCallbackQuery`. A reply keyboard text button uses the text command path that exists and is tested. |
| Page stays open (bot with HTTPS, or a tunnel) | Rejected by the owner | Custom backend or a third-party relay. |

## Consequences

- The owner does not type: each step is a tap in the page or a tap on a chat button.
- Approve, revoke and the pairing code need one tap in the chat. This is the trust step that the page cannot fake.
- A reply keyboard with confirm buttons stays on screen until the next bot reply. A late tap still checks the state again (`/approve` acts only on a pending device).
- The Copy button message replaces no keyboard: the keyboard from the earlier message stays, with its older snapshot.
- The page files must be copied to the Pages repository after each change (ADR 0011, TELEGRAM_INTEGRATION.md).

## Limits and open points

- Not verified inside Telegram: the page, `sendData` delivery, the reply keyboard text buttons and `copy_text`. Tested only with unit tests and a desktop browser.
- Not verified: the maximum URL length of `KeyboardButton.web_app` (no limit is stated in the Bot API). The `l` and `p` fields make the snapshot longer.

## Sources

- Telegram Mini Apps, https://core.telegram.org/bots/webapps, read 2026-12-08.
- Telegram Bot API (KeyboardButton, InlineKeyboardButton, CopyTextButton, sendMessage), https://core.telegram.org/bots/api, read 2026-12-08.
- Bot API changelog (7.11), https://core.telegram.org/bots/api-changelog, read 2026-12-08.
