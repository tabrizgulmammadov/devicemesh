# 0005. Email is a signed event channel, IMAP and SMTP with an app password

- Status: Accepted (owner, 2026-12-04)
- Date: 2026-12-04

## Context

Email gives discovery and durable delivery of events when no P2P path exists, for example after an IP change.
All devices of one owner write to one owner mailbox. Email never carries commands.

Facts:

- Gmail app passwords need 2-Step Verification. They are not offered with security-key-only 2SV, Advanced Protection, or most work and school accounts. A change of the account password revokes all app passwords. ([Google](https://support.google.com/accounts/answer/185833))
- Gmail IMAP is always on for personal accounts. The real account password does not work for IMAP or SMTP. ([Google](https://support.google.com/mail/answer/7126229))
- Gmail limits: 500 emails per day, 15 simultaneous IMAP clients. ([limits](https://support.google.com/mail/answer/22839))
- Gmail API scopes to read mail are restricted and need verification. Apps in "Testing" status get refresh tokens that expire after 7 days. ([scopes](https://developers.google.com/workspace/gmail/api/auth/scopes), [OAuth](https://developers.google.com/identity/protocols/oauth2))
- Gmail labels appear as IMAP folders. `CREATE` makes a label. `STORE +X-GM-LABELS` adds a label. `X-GM-RAW` runs a Gmail web search. ([IMAP extensions](https://developers.google.com/workspace/gmail/imap/imap-extensions))
- IMAP cannot create Gmail filters. The API needs the restricted scope `gmail.settings.basic`.
- Outlook.com ended basic auth on 2024-09-16. ([Microsoft](https://support.microsoft.com/en-us/office/modern-authentication-methods-now-needed-to-continue-syncing-outlook-email-in-non-microsoft-email-apps-c5d65390-9676-4763-b41f-d7986499a90d))

## Decision

1. Each owner uses one mailbox for all their devices. Recommended: a new Gmail account only for DeviceMesh, not the owner's personal mailbox.
2. Authentication: IMAP and SMTP with an app password. No Gmail API and no OAuth in the MVP.
3. Agents only send (SMTP submission, TLS). The bot only reads (IMAP, TLS). Agents never read the mailbox.
4. Each event is a signed envelope (ADR 0006 defines the envelope). Headers and the subject are routing hints. Only the verified payload counts.
5. The bot reads all mail that matches the DeviceMesh subject tag, in UID order, and stores the last processed UID with the UIDVALIDITY. On Gmail it reads `[Gmail]/All Mail`, because self-sent mail can skip the Inbox (not verified for the plain address).
6. After verification, the bot adds the label or folder `DeviceMesh/Devices/<DeviceId>` if the provider supports it. This is for the owner's view only. Routing uses the verified `device_id`.
7. Agents send only meaningful events: `PAIR_REQUEST`, `BOOT`, `RECOVERED`, `IP_CHANGED`, `VPN_CHANGED`, `AGENT_UPDATED`, `SECURITY`, `OPERATION_RESULT`. No heartbeats.
8. Each agent keeps an outbox on disk, retries with exponential backoff and jitter, and has a send budget (default 20 emails per day per device). With 500 per day for the account, about 20 devices fit. Coalesce events in the outbox when the budget is low: the newest `IP_CHANGED` replaces an unsent older one.

Message format and state rules are in `docs/EMAIL_INTEGRATION.md`.

## Alternatives

| Option | Result | Reason |
|--------|--------|--------|
| Gmail API with OAuth | Rejected for MVP | Read scopes are restricted. Testing tokens expire after 7 days. Needs a Google Cloud project per owner. |
| One mailbox per device | Rejected | Forbidden by the requirements. More accounts to manage. |
| Agents also read the mailbox | Rejected for MVP | No MVP use case. More code on every device. Other devices can still use the events later. |
| Gmail filters for per-device labels | Rejected | Needs the web UI per device or a restricted API scope. The bot applies labels instead. |
| Email as command transport | Forbidden | Latency of minutes. Easy to delay and replay. |

## Consequences

- Each agent holds a credential with full access to the mailbox. A compromised device can read and delete all DeviceMesh mail and send mail. It cannot forge events of other devices, because it does not have their keys.
- Revoking that credential means a new app password on each remaining device. A provider with scoped app passwords (Fastmail allows this, [docs](https://www.fastmail.help/hc/en-us/articles/360058752854-App-passwords)) can limit agents to SMTP.
- Event payloads are signed, not encrypted, in the MVP. The mail provider and anyone with the mailbox password can read device addresses. See the open point. Update 2026-12-13: ADR 0023 seals the body to the controller key.

## Limits and open points

- Encrypt event payloads to the controller key (sealed box) so that a stolen agent credential does not reveal the other devices' addresses. Recommended for Phase 1 if the dependency cost is small. Owner decision. Closed 2026-12-13 by ADR 0023.
- Not verified on Gmail: arbitrary `X-` headers are kept, `SEARCH HEADER` on `X-` headers works, self-sent mail lands in the Inbox. Test these in Phase 1 with the development mailbox.
- Nested labels with `/` over IMAP are not verified.
- Providers without app passwords (Outlook.com) are not supported in the MVP.
