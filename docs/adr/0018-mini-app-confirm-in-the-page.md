# 0018. Every operation runs from the Mini App, with the warning and the confirm step in the page

- Status: Accepted (owner, 2026-12-11)
- Date: 2026-12-11
- Supersedes: ADR 0013 (points 2 and 4, and the chat confirm for restart and shutdown)

## Context

Owner request, 2026-12-11: "butun emeliyyatlar mini app-den edilsin, chat-dan hec bir is gorulmesin. App-de saadece warning gostermek olar, tesdiqledikde emeliyyati icra etmek olar." ADR 0013 kept one tap in the chat for approve, revoke, restart and shutdown, because the page is untrusted (T24).

The owner was told the risk before the decision: an altered page (GitHub Pages account, repository or DNS) can then approve a rogue device, revoke devices, or restart and shut down devices without a tap in the chat. The owner chose "all in the app" and accepted this risk. Text commands stay as the fallback (owner answer, 2026-12-11).

Facts (read 2026-12-11):

- `sendData` sends data "of the length up to 4096 bytes, and the Mini App is closed". It "is only available for Mini Apps launched via a Keyboard button" ([Mini Apps](https://core.telegram.org/bots/webapps)).
- `showConfirm(message[, callback])` shows a confirmation window with OK and Cancel. It came in Bot API 6.2 (change log on the same page). `isVersionAtLeast(version)` checks the client version (Bot API 6.1). Message length limit of `showConfirm`: Not verified.

## Decision

1. The page shows a warning before Approve, Reject, Revoke, Restart and Shut down. Approve shows the device fingerprint. OK sends the action; Cancel sends nothing. The page uses `showConfirm` and falls back to `window.confirm` on a client older than 6.2.
2. The bot runs these actions at once, through the same checks as the text commands: approve acts only on a pending device, revoke only on a device that is not revoked, restart and shutdown only on an authorized device. The bot journals `CommandSent` before the dial (ADR 0006).
3. The `sendData` JSON version goes from 1 to 2. The bot refuses version 1, so a cached old page, which sent these actions without a warning, cannot act.
4. The snapshot gets `f`, the fingerprint of each pending device. The fingerprint is a hash of the public key, not a secret.
5. The pairing request message in the chat has no Approve or Reject buttons. It points to the app. It still shows the fingerprint and the text commands.
6. Unchanged from ADR 0013: the pairing code stays in the chat with the Copy button, and command output stays in the chat.

## Alternatives

| Option | Result | Reason |
|--------|--------|--------|
| ADR 0013: confirm with a chat button | Rejected by the owner | The owner wants no work in the chat. |
| Approve stays in the chat, the rest in the app | Rejected by the owner | It keeps T11 safe against an altered page, but the owner chose one place for every action. |
| A confirm flag in the `sendData` JSON | Not chosen | An altered page can set the flag. The version bump already stops an old page. |
| Remove the text commands | Rejected by the owner | If the page is down, the owner keeps control. |

## Consequences

- Each action is two taps in the page: the action and OK. The chat shows only the answer.
- T24 is larger: an altered page can approve, revoke, restart and shut down in the owner's name. The page host account and the repository are now as sensitive as the owner's Telegram account. Protect them with two-factor authentication.
- The page files must go to the Pages repository in the same step as the bot update, or the old page gets "Update the page" for every action.

## Limits and open points

- Not verified inside Telegram: `showConfirm`, the version check, `sendData`. Tested with unit tests and a desktop browser only.
- The restart and shutdown confirm in the chat stays for the typed fallback (`/restart NAME`).

## Sources

- Telegram Mini Apps, https://core.telegram.org/bots/webapps, read 2026-12-11.
