# devicemesh-agent

The agent is the background service on each managed device. Install it from the packages in [devicemesh-releases](https://github.com/tabrizgulmammadov/devicemesh-releases/releases/latest) and pair it from the Mini App (see the [main README](../../README.md)).

## What it does

- Keeps the device identity: one key pair per device.
- Sends signed boot, recovery and IP change events to the owner's mailbox, sealed to the bot's key.
- Accepts connections from the paired bot only, checks each signed command, then runs it: status, uptime, network checks, public IP, restart, shutdown, update, remote desktop.
- Starts the desktop helper for remote desktop sessions and relays its screen and input.
- Installs only signed updates that are newer than its own version.

## What it does not do

- It does not talk to Telegram and does not hold the bot token.
- It does not read commands from mail.
