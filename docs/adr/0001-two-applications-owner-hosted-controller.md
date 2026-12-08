# 0001. Two applications, and the owner hosts the bot as the controller

- Status: Accepted (owner, 2026-12-04)
- Date: 2026-12-04

## Context

The product has exactly two applications: the device agent and the Telegram bot.
The project operates no backend, database or relay.

Three facts limit where the bot can run:

- Telegram delivers updates to one consumer per bot token. `getUpdates` and a webhook exclude each other. A webhook needs a public HTTPS endpoint. ([Bot API](https://core.telegram.org/bots/api))
- Telegram keeps an undelivered update for at most 24 hours. ([Bot API](https://core.telegram.org/bots/api), [FAQ](https://core.telegram.org/bots/faq))
- A shared bot that the project runs for all users is a central backend. The constraints forbid it.

The prompt names `devicemesh.app@gmail.com` as the application email. It can mean two different things:

1. The project contact address.
2. One shared runtime mailbox for all users.

Reading 2 is a security defect. Each device of each user would hold the password of the same mailbox, so any user could read and delete the events of every other user. It also makes the project operate infrastructure.

## Decision

1. Each owner creates their own Telegram bot with BotFather and runs `devicemesh-bot` on one device that they choose. This device is the controller host.
2. The bot holds the controller key. It is the only program that sends commands to agents.
3. Agents never talk to Telegram and never hold the bot token.
4. A shared library `crates/protocol` holds the message types and the signature code. Both applications link it. It is not deployed alone.
5. The mailbox is a config value, never a constant in the code. Each owner uses a mailbox that only their own devices use. The owner should create a dedicated mailbox for DeviceMesh (see ADR 0005).
6. `devicemesh.app@gmail.com` is the dedicated mailbox of the project owner, for all of the project owner's environments (development, test and production). See the amendment below.

```mermaid
flowchart LR
    TG[Telegram cloud] <-- long polling --> BOT[devicemesh-bot<br/>controller host]
    BOT -- signed commands over iroh --> A1[agent OFFICE-PC]
    BOT -- signed commands over iroh --> A2[agent LAPTOP]
    A1 -- signed events, SMTP --> MB[(owner mailbox)]
    A2 -- signed events, SMTP --> MB
    MB -- IMAP --> BOT
```

## Alternatives

| Option | Result | Reason |
|--------|--------|--------|
| One public bot that the project operates | Rejected | Central backend. Holds all users' trust. |
| Each agent polls Telegram with the same token | Rejected | One consumer per token. Pollers take updates from each other. |
| Each agent is its own bot, bots talk to each other | Rejected | Bot-to-bot needs an opt-in mode in BotFather and loop protection ([features](https://core.telegram.org/bots/features#bot-to-bot-communication)). The owner manages many tokens. Telegram servers see all commands. |
| Bot in a free cloud VM | Allowed, not the default | It is infrastructure that the owner runs. Document it as an option. |
| One runtime mailbox shared by different owners | Rejected | Cross-user data access. Project-operated infrastructure. |

## Consequences

- The controller host is a single point of control. If it is off, the owner cannot send commands. Agents keep running and keep sending events by email.
- The owner must keep one device on. A home server, a NAS-class Linux box or an always-on PC fits.
- If the owner shuts down the controller host with `/shutdown`, control stops until it starts again. The bot must warn before it does this.
- No component holds data of more than one owner.

## Limits and open points

- Moving the controller to a different device needs an export and import of the controller key. Design in Phase 3.
- A hot standby controller is out of scope.

## Amendment (ADR 0011, 2026-12-08)

The bot has a static web UI, the Telegram Mini App, in `apps/telegram-bot/miniapp/`. It is part of the bot, not a third application. It has no server code and holds no secret.

## Amendment (owner decision, 2026-12-04)

The owner decided that `devicemesh.app@gmail.com` (a free Gmail account) is used in all environments of the project owner, not only for tests.

- This fits the rule above: one owner, one dedicated mailbox. The owner's devices are the only writers.
- If another person installs DeviceMesh, they configure their own mailbox. They never get the password of `devicemesh.app@gmail.com`.
- Environments are separated by `OwnerId`. Each environment runs its own `devicemesh-bot init`, so it has its own `OwnerId` and controller key. A bot skips mail whose `X-DeviceMesh-User-ID` is not its own `OwnerId`. This is a filter only. The signature check (ADR 0006) still decides trust.
- All environments share the Gmail limits: 500 emails per day and 15 IMAP connections ([Google](https://support.google.com/mail/answer/22839), [Google](https://support.google.com/mail/answer/7126229)). Each bot uses one IMAP connection.
- A development machine holds the same app password as production. A leaked development secret therefore exposes the production mailbox (`docs/THREAT_MODEL.md` T2). Keep the development `secret` file out of Git and backups.
- The account is also the project contact address for security reports.
