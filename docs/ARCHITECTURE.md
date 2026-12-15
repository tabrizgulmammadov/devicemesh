# Architecture

Status: Phase 0 design, proposed. No code exists. Each section names the ADR that decides it.

## System view

```mermaid
flowchart LR
    OWNER((Owner)) -- Telegram app --> TG[Telegram cloud]
    TG <-- getUpdates long polling --> BOT

    subgraph CH[Controller host: one owner device]
      BOT[devicemesh-bot<br/>controller key<br/>device registry]
    end

    subgraph D1[OFFICE-PC]
      A1[devicemesh-agent<br/>device key]
    end
    subgraph D2[LAPTOP]
      A2[devicemesh-agent<br/>device key]
    end

    BOT == "iroh QUIC: signed commands, signed results" ==> A1
    BOT == "iroh QUIC" ==> A2
    A1 -- "SMTP: signed events" --> MB[(Owner mailbox)]
    A2 -- "SMTP: signed events" --> MB
    MB -- "IMAP: read, label" --> BOT
    RELAY[[Optional relay<br/>off by default]] -.-> BOT
    RELAY -.-> A1
```

| Path | Carries | Latency | Required? |
|------|---------|---------|-----------|
| Telegram to bot | Owner requests, results for the owner | Seconds | Yes, for control |
| Bot to agent (iroh) | Commands, results, live status | Sub-second | Yes, for commands |
| Agent to mailbox to bot | Events: pairing, boot, IP change, results after reboot | Seconds to minutes | Yes, for discovery |
| Relay | Encrypted QUIC packets | Adds a hop | No, opt-in (ADR 0003) |

## Applications

| | `apps/agent` | `apps/telegram-bot` |
|---|---|---|
| Binary | `devicemesh-agent` | `devicemesh-bot` |
| Runs on | Each managed device | One owner-chosen device |
| Service | Windows Service, systemd, LaunchDaemon | Same mechanisms, own service name and own account (ADR 0007) |
| Holds | Device key, mailbox app password, pinned controller key | Controller key, bot token, mailbox app password, registry |
| Talks to | Mailbox (send), bot (accept connection) | Telegram, mailbox (read), agents (dial) |
| Never does | Talk to Telegram, read commands from email | Run device operations |

A controller host can also run an agent. They are two separate services with separate keys.

Planned workspace layout (Phase 1):

```text
DeviceMesh/
├── Cargo.toml              workspace
├── apps/agent/             devicemesh-agent
├── apps/telegram-bot/      devicemesh-bot
├── crates/protocol/        shared types, envelope, signatures (library only)
└── crates/store/           atomic files and CRC journal, ADR 0008 (library only)
```

## Data model

```mermaid
erDiagram
    OWNER ||--o{ DEVICE : owns
    OWNER {
      uuid owner_id
      int telegram_user_id
      bytes controller_public_key
    }
    DEVICE ||--o{ EVENT : emits
    DEVICE ||--o{ OPERATION : receives
    DEVICE {
      uuid device_id "immutable"
      bytes public_key "iroh EndpointId"
      string alias "display only"
      enum auth_state "pending, authorized, revoked"
      string os
      string agent_version
      u64 registered_at
    }
    EVENT {
      uuid event_id
      uuid device_id
      u64 seq
      string event_type
      u64 created_at
    }
    OPERATION {
      uuid command_id
      uuid device_id
      string op
      enum state
      u64 issued_at
    }
```

### Device registry (in the bot)

The registry is a map `DeviceId -> DeviceRecord` in the bot `state.json`. It is rebuilt from verified events and from the bot journal. Each state field stores the `seq` of the event that set it.

Every signed message from an agent carries `seq` from one counter on that agent: email events, `Hello` and live status results. The bot compares only agent `seq` values, never its own clock, so a live status and a delayed email are ordered correctly.

| Field | Source | Rule |
|-------|--------|------|
| `alias`, `os`, `os_version`, `agent_version` | `PAIR_REQUEST`, `BOOT`, `AGENT_UPDATED`, `Hello` | Newer `seq` wins. Now (2026-12-13): only `PAIR_REQUEST` carries `os` and `os_version`; `Hello` carries `agent_version`. An OS upgrade after pairing is not seen yet. |
| `registered_at` | Owner approval | Set once |
| `public_ipv4`, `public_ipv6`, `local_addrs`, `vpn_addrs` | `PAIR_REQUEST`, `BOOT`, `IP_CHANGED`, `VPN_CHANGED`, live status | Newer `seq` wins |
| `last_boot_at` | `BOOT`, `Hello` | Newer `seq` wins |
| `last_discovery_at` | Agent network discovery time inside the message | Newer `seq` wins |
| `last_seen_at` | Any verified event or connection | Maximum |
| `last_heartbeat_at` | Last successful connection from the bot to the agent. There are no email heartbeats. | Maximum |
| `display` | `Hello` (see "Display information" below), with the bot time it came | Newer `seq` wins. Absent in `state.json` of older bots and until an agent that reports it connects; a `Hello` without it keeps the stored one |
| `connectivity` | Bot dial results | See below |
| `auth_state` | Pairing, owner approval, `/revoke`, from the bot journal | Owner actions only |

`connectivity` is one of:

| Value | Meaning |
|-------|---------|
| `online` | A connection succeeded in the last 2 minutes |
| `reachable_unverified` | Has addresses, no dial tried since they changed |
| `unreachable` | Last dial failed. The reason is stored (timeout, no address, CGNAT suspected, UDP blocked suspected) |
| `expected_offline` | A shutdown was confirmed as accepted |
| `unknown` | No addresses and no events yet |

An IP address shown to the owner has a label: `verified` (a connection to it succeeded), `last known` (from the newest event), or `stale` (older than 24 hours, or a dial to it failed).

### Display information

Since 2026-12-15 every `Hello` of the agent carries `display`, what the agent knows about the device's screens. It is a report for the owner: no decision of the bot or the agent depends on it.

| Field | Meaning | How the agent gets it |
|-------|---------|-----------------------|
| `remote_desktop` | `remote_desktop` in the agent `config.toml` | Config |
| `sessions` | Graphical sessions that have a desktop helper connected now and accepted by the OS check (ADR 0027), at most 32. Each has `kind` (`x11`, `wayland`, `windows`, `macos`, `unknown`), `monitors` and `largest` (`width`, `height`) | The helper table: `kind` from the OS check (logind `Type` on Linux; every Windows or macOS session has the OS kind), the monitors from the helper. Only monitors with a known size count: a Wayland helper lists one placeholder of size 0x0, "Chosen at the device", before a session (ADR 0028, Decision 4), so it shows as "screens chosen at the device" |
| `drm_cards` | Linux only: the kernel's graphics devices | Entries `card<N>` in `/dev/dri`. A missing `/dev/dri` is 0. Absent on Windows and macOS, or when the folder cannot be read |
| `connected_outputs` | Linux only: monitors plugged in | Entries `card<N>-<connector>` in `/sys/class/drm` whose `status` file reads `connected`. Absent on Windows and macOS, or when it cannot be read |
| `headless` | The agent knows the device has no screen | True only when `sessions` is empty, `drm_cards` is 0 and `connected_outputs` is 0. Always false on Windows and macOS: the agent checks no hardware there, and no session can also mean that nobody is signed in |

Helpers run only with `remote_desktop` on, so with it off `sessions` is always empty and says nothing; on Linux the hardware counts still show a headless server. The agent reads no GPU model or driver.

Compatibility: the field is optional JSON (`skip_serializing_if`), and message bodies allow unknown fields, so an older bot reads a newer agent's `Hello` and a newer bot reads an older agent's `Hello` (no display, shown as "not reported yet"). An unknown `kind` from a newer agent reads as `unknown`. `status` adds the same report as two lines, `Display: …` and `Remote desktop: on|off`.

How it stays current: the report travels only in `Hello`, so it is as new as the bot's last connection to the device. The device page's Refresh button runs `status` and so gets a new `Hello`. There is no email event for it: email has a send budget of 20 a day per device (EMAIL_INTEGRATION.md), and a session that starts or ends, or a monitor that changes, would spend it on a fact that the owner sees on the next connection anyway. The 30-minute STUN check and the `IP_CHANGED`, `VPN_CHANGED` and `RECOVERED` events stay network only.

### Consistency limits

- The registry is only as new as the newest delivered event. A deleted or delayed email makes it stale, not wrong.
- Only the bot has the full registry. Agents know only themselves. If the controller host is lost, the registry can be rebuilt from the mailbox, if the mail is still there and the device keys are still known.
- No component has a global order of events. Order exists per device (`seq`).

## Agent life cycle

```mermaid
stateDiagram-v2
    [*] --> LoadIdentity
    LoadIdentity --> RecoverJournal: key and config ok
    LoadIdentity --> Unpaired: no key
    Unpaired --> [*]: wait for "devicemesh-agent pair"
    RecoverJournal --> DetectBoot
    DetectBoot --> WaitNetwork
    WaitNetwork --> Discover: interface with a route
    Discover --> Publish: addresses found
    Publish --> Running: BOOT or RECOVERED queued in outbox
    Running --> Discover: network change, resume, 30-minute timer
    Running --> Executing: valid command
    Executing --> Running: result written
    Running --> [*]: service stop
```

Boot detection compares the stored boot marker with the current one (ADR 0007):

| Stored vs current | Event |
|-------------------|-------|
| Different boot marker | `BOOT` |
| Same boot marker, agent was stopped cleanly | No event |
| Same boot marker, agent crashed or was killed | `RECOVERED` |
| Network was down for 30 minutes or more | `RECOVERED` with the outage length, also when the agent restarted on the same boot during the outage (the start of the outage is in `state.json`). A boot during the outage gives `BOOT` only (EMAIL_INTEGRATION.md, "Network outage and agent restarts"). |
| Resume from sleep or hibernation, network reconnect | No boot event. Discovery runs again. `IP_CHANGED` only if addresses changed. |
| Windows Fast Startup user shutdown and power on | Same as resume: the service was not restarted (ADR 0007). |

## Operation states (bot)

The mapping from agent journal records to these states is the table "One state table" in ADR 0006.

```mermaid
stateDiagram-v2
    [*] --> Requested
    Requested --> Authorized: owner confirmed, target resolved to DeviceId
    Authorized --> Pending: dialing agent
    Pending --> Unreachable: no path
    Pending --> Failed: agent rejected (expired, clock_skew, bad_nonce, wrong_target)
    Pending --> Executing: agent accepted
    Executing --> Completed: signed COMPLETED
    Executing --> Failed: signed FAILED or INTERRUPTED
    Executing --> Uncertain: signed UNCERTAIN
    Executing --> TimedOut: no result before timeout
    TimedOut --> Completed: signed COMPLETED arrives later
    TimedOut --> Failed: signed FAILED or INTERRUPTED arrives later
    TimedOut --> Uncertain: signed UNCERTAIN arrives later
    Unreachable --> [*]
    Completed --> [*]
    Failed --> [*]
    Uncertain --> [*]
```

For shutdown, `Executing` shows "device offline as expected" until the next boot.

## Configuration

| File | Agent keys | Bot keys |
|------|-----------|----------|
| `config.toml` | `owner_id`, `controller_key`, `alias`, mailbox host, port, user, `relay_url` (not set: relay off), `listen_port`, `stun_servers`, `send_budget_per_day`, `remote_desktop` (off; ADR 0026), `remote_desktop_consent` (`"ask"` or `"allow"`, default `"ask"`; ADR 0026 Decision 6) | `owner_id`, mailbox host, port, user, mailbox folder, `relay_url` (not set: relay off), `confirm_power_ops` (on) |
| `secret` | `DeviceId`, device key, app password | Controller key, bot token, app password |

The paths are in ADR 0008.

With `remote_desktop` on, the agent on Linux listens on `/run/devicemesh/desktop.sock` and on macOS on `/var/run/devicemesh/desktop.sock` for the desktop helpers (directory 0755, socket 0666, ADR 0027). On macOS the root LaunchDaemon `devicemesh.rundir` makes `/var/run/devicemesh` at each boot, because macOS empties `/var/run`; when the agent cannot make its socket at start, it tries again every 2 s for 60 s. It removes an old socket file at start. On Windows it creates `\\.\pipe\devicemesh-desktop` (LocalSystem only) and starts `devicemesh-desktop.exe --session N` in each session itself; the service then runs as LocalSystem (ADR 0027).

`remote_desktop_consent` says whether the person at the device is asked before each remote desktop session. `"ask"` (the default, also when the line is missing): the helper shows "The owner wants to view this screen" or "The owner wants to control this computer" with Allow and Deny, and no answer in 30 seconds is a no; the sign-in screen is never shared, and on Windows a session ends when the lock screen, a UAC prompt or Ctrl+Alt+Del shows (the secure desktop). `"allow"`: no dialog ("unattended", for the owner's own computers), and the sign-in screen and the Windows secure desktop can be shared. With both, the helper shows a small always-on-top window with Stop while a session runs. Only someone who can edit `config.toml` on the device sets it, at install or as an administrator; no command from the bot changes it. Any other value stops the agent at start with an error. Restart the agent after a change. `devicemesh-remote-desktop on|off [--consent ask|allow]` (Windows `devicemesh-remote-desktop.ps1`) sets both lines and restarts a running agent; before pairing it writes a `config.toml` with only these lines, and `pair` keeps them (ADR 0026 step 7).
