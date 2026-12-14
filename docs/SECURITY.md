# Security model

Status: Phase 1. Most of this model is implemented. `docs/THREAT_MODEL.md` marks what is not built, and `docs/SECURITY_AUDIT.md` lists the gaps found in the code.
Threats and residual risks are in `docs/THREAT_MODEL.md`. Decisions are in `docs/adr/`.

## Principles

1. Identity is a key, never a name, an address or a sender.
2. Each device has its own key. The loss of one device key affects only that device.
3. Commands go only from the controller key to one target device, over an authenticated connection, with a signature, a nonce and an expiry.
4. Email and Telegram are untrusted transports.
5. The agent runs with low privilege. Only restart and shutdown cross the privilege boundary, with fixed arguments.
6. No OS password, administrator credential or private key ever leaves the machine that owns it.

## Keys and secrets

| Secret | Holder | Protection | Rotation |
|--------|--------|------------|----------|
| Device key (Ed25519) | Agent | ADR 0007 secret storage | Signed rotation from the bot: `/rotatekey` or the Mini App (ADR 0019). Implemented. |
| Controller key (Ed25519) | Bot | Same, on the controller host | Signed rotation: `devicemesh-bot rotate-controller-key`, each device moves at its next command (ADR 0019). Implemented. The viewer pins the controller key that signs viewer links: after a change ends, press Forget bot key in the viewer and compare the new fingerprint with `/viewer` (T31). Encrypted backup and move: `devicemesh-bot backup` and `restore` (ADR 0022). |
| Mailbox app password | Each agent and the bot | Same | New app password, entered locally on each device |
| Bot token | Bot | Same | BotFather `/token`, then update the bot secret |
| Pairing secret | Bot memory only (never on disk), the owner's chat, the agent during `pair` | 10-minute expiry, single use | Closed on use, on expiry and on bot restart |

## Authorization rules

| Action | Allowed if |
|--------|-----------|
| Bot accepts a Telegram update | Sender user ID equals the bound owner ID, and the chat is the private chat |
| Bot accepts an event or a result | Signature is valid, the key registered for the body `device_id` equals the signer, the device is `authorized`, header `X-DeviceMesh-Device-ID` equals the body `device_id` |
| Bot accepts a pairing request | Open `pairing_id`, not expired, valid MAC, valid signature with the key in the body, new `DeviceId`. The device becomes `pending`, never `authorized`, until the owner approves. |
| Bot changes a state field | Event `seq` is greater than the `seq` stored for that field |
| Agent accepts a connection | Peer `EndpointId` equals the pinned controller key |
| Agent runs a command | Signature by the controller key, `target` equals own `DeviceId`, not expired, nonce matches the session, `op` is in the allowed list, `command_id` is new |
| Bot shows `Completed` | A signed result from the target device says `completed` |
| Viewer dials a `devicemesh-view://` link (T31) | The link's signature verifies with the bot key the viewer pinned, over the Device ID, device key, session ID, mode, addresses, relay, device name and expiry; the link has not expired; and the owner pressed Connect on a screen that names the device and the mode. With no pinned key, the screen also shows the bot key fingerprint to compare with `/viewer`, and Connect pins it. |

## Privilege boundary

```mermaid
flowchart TB
    IN[Network, mail, config input] --> AG[devicemesh-agent<br/>NT SERVICE\DeviceMeshAgent / _devicemesh<br/>Windows with remote desktop: LocalSystem]
    AG -- "op = restart | shutdown<br/>no arguments from input" --> GATE{OS mechanism}
    GATE -- Windows --> W[SeShutdownPrivilege<br/>InitiateSystemShutdownExW]
    GATE -- Linux --> L[polkit rule<br/>logind Reboot / PowerOff]
    GATE -- macOS --> M[sudoers: two fixed command lines]
```

On Windows with `remote_desktop = true`, the agent runs as LocalSystem (ADR 0027), because it starts the desktop helper in each session and only LocalSystem may open the helper pipe. The service's required privileges limit its token to `SeShutdownPrivilege`, `SeChangeNotifyPrivilege`, `SeTcbPrivilege`, `SeAssignPrimaryTokenPrivilege` and `SeIncreaseQuotaPrivilege`. The helper runs as SYSTEM in the user's session, so it can reach the sign-in and lock screen (the Winlogon desktop), but the agent removes every privilege except `SeChangeNotifyPrivilege` from the helper's token before it starts it (removed, not only disabled, so they cannot be enabled again). The agent accepts a pipe client only when it is a helper process that the agent started for the client's own session. Without remote desktop the agent stays the virtual account `NT SERVICE\DeviceMeshAgent`.

## Logging rules

- Log event IDs, command IDs, Device IDs, states and error codes.
- Never log keys, passwords, tokens, pairing codes, message bodies of email, or Telegram message text.
- The audit journal on each side keeps every command and its result. It keeps the current file and two rotated files of 1 MiB each (ADR 0008). Agent and bot: implemented. The retention time depends on the number of commands.

## Reporting a vulnerability

Send a report to `devicemesh.app@gmail.com`. Do not open a public issue for a vulnerability.
