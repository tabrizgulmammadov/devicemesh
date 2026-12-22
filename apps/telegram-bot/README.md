# devicemesh-bot

The bot is the owner's own control program and Telegram bot. It runs on one host that the owner keeps on. Set it up as in [Run your own bot](../../README.md#run-your-own-bot).

## What it does

- Answers the bound owner (Telegram user ID) and shows everything in the Mini App.
- In live mode, lets other Telegram accounts set up their own DeviceMesh on it, each with its own mailbox, controller key and devices ([Other people on your bot](../../README.md#other-people-on-your-bot)).
- Keeps the controller key and the device list.
- Reads the sealed, signed device events from the owner's mailbox by IMAP.
- Connects to a device and sends signed commands, directly or through the owner's relay.
- In live mode, serves the Mini App page itself and carries the device's screen to it.
- Sets its own name and profile picture, and updates itself from signed releases.

## What it does not do

- It does not run device operations itself.
- It does not mix setups: an account sees and commands only its own devices, and its devices trust only its own key.
