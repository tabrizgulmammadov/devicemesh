# devicemesh-agent

Status: Phase 0. No source code exists yet.

The agent is the background program that runs on each managed device.
It is one of the two applications in this project. The other application is `apps/telegram-bot`.

## Responsibility

- Keep the device identity (one Ed25519 key pair per device).
- Publish signed device events to the owner mailbox by SMTP.
- Accept authenticated connections from the controller only.
- Verify each signed command, then run the permitted operation.
- Keep the local state and the operation journal.

## Not a responsibility

- The agent does not talk to Telegram.
- The agent does not hold the bot token.
- The agent does not read commands from email.

See `docs/ARCHITECTURE.md` for the design and `docs/adr/` for the decisions.
