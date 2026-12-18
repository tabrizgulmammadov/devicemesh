# 0032. A relay on the bot host, given to each device at pairing

- Status: Accepted (owner, 2026-12-18: "Qəbul et, başla")
- Date: 2026-12-18
- Amends: ADR 0003 (Decision 4: the relay URL comes from the bot, not from each agent config), ADR 0004 (the pairing code)
- Related: ADR 0021 (Tailscale Funnel), ADR 0022 (bot move), threats T19, T36

## Context

Owner request, 2026-12-18: run the bot on a free Oracle Cloud server, so it works all the time and not only while the Mac is on. Then: "men her device-a tailscale qura bilmerem, sabah qosulan her istifadeci ucun agent olan device-a nece qosum tailscale-i". (Tailscale on every device does not scale; a new device must work with the agent alone.)

Why a bot in the cloud cannot reach the devices today:

- The bot dials each agent (docs/NETWORKING.md). The agent never connects to the bot; it only sends mail.
- With `RelayMode::Disabled` (ADR 0003) the bot reaches a device only on a LAN, a VPN, a public IPv6 with an open port, or a router port mapping. A home router drops a connection that comes in from the internet. Behind carrier-grade NAT nothing helps.
- On the Mac the bot shared the LAN with the devices, so it worked.

Facts, read 2026-12-18:

- `relay_url` is built: the same URL in the bot `config.toml` and in each agent `config.toml` turns on `RelayMode::Custom` with that relay (ADR 0003 point 4, docs/NETWORKING.md). The agent then keeps an outgoing connection to the relay, which a home router lets through. iroh tries a direct path through hole punching and keeps the relay as a fallback.
- Today the owner writes `relay_url` into each agent config by hand.
- `iroh-relay` 1.7.0 (crate source, `src/main.rs`, `src/defaults.rs`): TOML config; HTTP on port 80, HTTPS on 443, QUIC address discovery on UDP 7842 (`DEFAULT_RELAY_QUIC_PORT`); `cert_mode = "LetsEncrypt"` with a `hostname`, or `Manual` with a certificate file; without a `tls` section everything is plain HTTP and QUIC address discovery is off. The relay path is `/relay`.
- `iroh-relay` access control: `everyone` (default), `allowlist` of endpoint IDs, `denylist`, `shared_token`, or `http`: for each connecting endpoint the relay POSTs to a URL with the header `X-Iroh-Endpoint-Id`, and only a `200` answer with the text `true` admits it.
- Self-hosting: binary from the `n0-computer/iroh` releases or the `n0computer/iroh-relay` image, config at `/etc/iroh-relay/config.toml`, health check `https://HOST/healthz` ([self-hosted relay](https://docs.iroh.computer/iroh-services/relays/self-hosted.md)).
- Oracle Cloud Always Free: Ampere A1 with 2 OCPUs and 12 GB in total, one public IPv4 per instance, 10 TB outbound a month; an Always Free instance idle for 7 days (CPU, network and, on A1, memory under 20 %) may be reclaimed ([Always Free resources](https://docs.oracle.com/en-us/iaas/Content/FreeTier/resourceref.htm)).
- The pairing code `dm1-` is fixed length: pairing ID, secret, `OwnerId`, controller key, expiry (`crates/protocol/src/pairing.rs`).

## Decision

1. **The relay runs on the bot host.** The owner runs `iroh-relay` next to the bot, with a public hostname and TLS (`cert_mode = "LetsEncrypt"`), TCP 80 and 443 and UDP 7842 open. One server holds the bot, the relay and the Funnel for the Mini App. The relay stays optional: a bot on the same LAN or VPN as its devices needs none.
2. **Only this bot's endpoints may use it.** The relay uses `access.http` with a URL on the bot: `http://127.0.0.1:8789/relay-access`, a new loopback-only listener (`relay_access_listen` in the bot config, never behind Funnel). It answers `true` for the controller key, the bot's in-memory screen viewer key (ADR 0031), the stored viewer keys (`/viewer`), and devices in the registry that are `authorized`. Everything else gets `false`. A revoked device loses the relay at its next connect.
3. **The pairing code carries the relay URL.** A new code `dm2-` is the `dm1-` fields plus a length byte and the relay URL (UTF-8, `https://` only, at most 200 bytes). The bot makes `dm2-` when its config has `relay_url`, else `dm1-` as today. `devicemesh-agent pair` writes `relay_url` into the agent config when the code has one and the config has no `relay_url` line. The code comes over the same path as the controller key it already carries, so it adds no new trust.
4. **Paired devices get it by command.** A new signed operation `SetRelay(Option<String>)` (ADR 0006 command, `devicemesh/v1/command`) sets or clears `relay_url` on a device. The agent checks the URL as in point 3, writes it to its config and restarts its iroh endpoint. The bot sends it to each authorized device whose last reported relay differs from its own `relay_url`, when it reaches the device. An older agent fails to parse it and closes the connection, as with the other new operations.
5. **Move order for the owner.** While the bot still shares a LAN with the devices: start the relay, set `relay_url` in the bot, let it push `SetRelay` to every device, check `Path: relay.` or `Path: direct.` with `/status`, then move the bot (ADR 0022). A device that was off during the push gets `relay_url` by hand once (`sudo devicemesh-agent set-relay URL`, a new local command).
6. **What does not change.** Pairing by mail, the controller key check on every connection, signed commands, the viewer flow. The relay forwards encrypted QUIC packets and cannot read or change them (ADR 0003).

## Consequences

- A new device needs only the agent and the pairing code. No Tailscale, no port, no router setting.
- The owner needs a hostname that points to the server. An own domain, or a free DNS name that supports an A record and Let's Encrypt; which free service: the owner's choice, not verified here.
- Three ports open on the server (TCP 80, 443, UDP 7842). Oracle has a security list per subnet; the Ubuntu image may also have its own firewall rules. Not verified on a real Oracle instance.
- The relay sees which endpoint IDs talk, when and how much. Not the content.
- Relay down: devices without a direct path become `unreachable` until it is back. Commands are not lost: the bot reports the failure as today.
- The bot is still for one owner. Devices of other people need their own bot, or a new design for several owners; this ADR does not cover it.
- Hard constraint 1 ("No mandatory relay"): the relay stays opt-in. It becomes the recommended setup for a bot in the cloud, and the owner accepts it with this ADR.

## Steps

1. Protocol: `dm2-` code and `Op::SetRelay`, with tests for both versions and a URL that is too long, not `https`, or not UTF-8.
2. Agent: `pair` writes `relay_url` from `dm2-`; `SetRelay` and `set-relay`; restart of the iroh endpoint.
3. Bot: `relay_access_listen` and its answer; `dm2-` when `relay_url` is set; the push after a connect.
4. Docs: NETWORKING.md, TELEGRAM_INTEGRATION.md, OWNER_STEPS.md (an Oracle server with bot, relay and Funnel), THREAT_MODEL.md T36, TESTING.md.
5. A Linux test: a local `iroh-relay` with `access.http` against the bot, an allowed device connects, a revoked one is refused.

## Built (2026-12-18)

- `RelayText` (`crates/protocol/src/relay.rs`): `https://`, printable ASCII, a host, at most 200 bytes; checked again when it is read. `dm2-` in `crates/protocol/src/pairing.rs`; a code without a relay stays `dm1-`, so an older agent reads it.
- `Hello` names the agent's relay (`relay_url`, absent from older agents).
- Agent: `pair` takes the relay of a `dm2-` code unless the config already had a `relay_url` line; `set_relay` writes `config.toml` and binds the endpoint again on the same port; `devicemesh-agent set-relay URL|off` writes the line, then the owner restarts the service.
- Bot: `/pair` gives `dm2-` when `relay_url` is an `https://` URL. After each answer from a device on another relay, with agent 0.1.8 or newer, the bot sends `set_relay` in a quiet dial, once per bot start; a failed one goes again at the next contact. `relay_access_listen` serves `POST /relay-access` (`apps/telegram-bot/src/relay_access.rs`); the main loop renews the key set each turn.
- Tests: `crates/protocol/tests/protocol.rs` (dm1/dm2, `set_relay` JSON, http refused), `apps/agent/tests/pair.rs` (dm2 writes the relay, `write_relay`, a line before pairing wins), `apps/telegram-bot/tests/connection.rs` (`set_relay` through a real agent: config, new bind on the same port, the next `Hello`), `tests/pairing.rs` (dm2 code, key set, one quiet push, none for 0.1.7, revoke), `tests/relay_access.rs` (a local relay asks the check as `access.http` does: the approved device gets the relay, another device does not and is `unreachable`).

## Not checked

- `iroh-relay` with Let's Encrypt on a real public host. The project tested only a local relay over plain HTTP.
- How often hole punching gives a direct path from the Oracle server to home devices. n0 says about 9 in 10; a libp2p study measured 70 % ± 7.1 % (ADR 0003).
- Remote desktop speed over the relay when there is no direct path.

## Rejected

| Option | Reason |
|--------|--------|
| Tailscale on every device | Each new device and each new person needs a Tailscale account or an invite; the free plan is non-commercial (ADR 0003). The owner rejected it on 2026-12-18. |
| n0 public relays | "development and testing", rate-limited, no uptime guarantee (ADR 0003). |
| `iroh-relay` without TLS behind Tailscale Funnel | No domain and no open port, but no QUIC address discovery (it needs TLS), so fewer direct paths and all relayed traffic through Funnel, whose bandwidth limits have no figures. WebSocket upgrade through Funnel not verified. |
| `access = "everyone"` | Anyone could use the owner's free server as a relay and its 10 TB. |
| `allowlist` in the relay config | Needs a relay restart after every pairing and revoke. |
| Agent dials the bot | A reverse channel and a public listener on the bot: more code, the same need for a public address. |
