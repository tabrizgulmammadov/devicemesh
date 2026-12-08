# devicemesh-bot

Status: Phase 0. No source code exists yet.

The bot is the control program of the owner. It runs on one device that the owner controls.
It is one of the two applications in this project. The other application is `apps/agent`.

## Responsibility

- Receive Telegram updates from the paired owner (Telegram user ID).
- Keep the controller key and the device registry.
- Read signed device events from the owner mailbox by IMAP.
- Open an authenticated connection to an agent and send signed commands.
- Show the state of each operation in Telegram.

## Not a responsibility

- The bot does not run device operations itself.
- The bot does not carry screen frames or bulk data through Telegram.
- The bot is not a server that the project operates. Each owner runs their own bot.

See `docs/ARCHITECTURE.md` for the design and `docs/adr/` for the decisions.
