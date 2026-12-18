# Networking

Status: Phase 0 design. Decision: ADR 0003. Nothing is implemented or measured yet.

## Direct P2P is not always possible

The bot (controller) dials each agent. This works only if a path exists from the bot to the agent.

| Case | Why it is hard | Source |
|------|----------------|--------|
| Carrier-grade NAT (CGNAT) | The device has no public IPv4. Port mapping on the home router does not reach the carrier NAT. | [Tailscale](https://tailscale.com/blog/how-nat-traversal-works) |
| Symmetric NAT | A new external port for each destination, so a learned address does not work for another peer. | RFC 4787 |
| Restrictive firewall, UDP blocked | QUIC uses UDP. No UDP, no iroh path without a relay. | [Tailscale](https://tailscale.com/blog/how-nat-traversal-works) |
| IPv6 home router | Drops unsolicited inbound traffic by default. | [RFC 6092](https://www.rfc-editor.org/rfc/rfc6092) |
| Public IP changes | The bot has an old address until the next `IP_CHANGED` email. | Design |
| Sleep, hibernation, Wi-Fi to Ethernet | Addresses and NAT mappings change. | Design |
| Corporate network | Often UDP blocked and no port mapping. | Design |

Measured hole-punch success with a relay for coordination: 70 % ± 7.1 % over 4.4 million attempts ([libp2p study](https://arxiv.org/abs/2510.27500)). UDP hole punching worked on more than 80 % of NATs tested in 2005 ([RFC 5128](https://www.rfc-editor.org/rfc/rfc5128)). Without a coordination channel, DeviceMesh cannot hole-punch at all (ADR 0003).

## Connection order

The bot tries the addresses of a device in this order. It uses the first one that connects. iroh can also try several paths at the same time; the order sets the preference.

```mermaid
flowchart TD
    S[Dial device] --> V{VPN address known?}
    V -- yes --> V1[Dial VPN address]
    V -- no --> L
    V1 -- fail --> L{Same LAN address?}
    L -- yes --> L1[Dial LAN address]
    L -- no --> S6
    L1 -- fail --> S6{Public IPv6?}
    S6 -- yes --> S61[Dial IPv6]
    S6 -- no --> S4
    S61 -- fail --> S4{Public IPv4 with mapped port?}
    S4 -- yes --> S41[Dial IPv4]
    S4 -- no --> R
    S41 -- fail --> R{Relay configured by owner?}
    R -- yes --> R1[iroh with relay: hole punch, else relayed]
    R -- no --> U[Report unreachable with reason]
    R1 -- fail --> U
```

Every path uses the same authentication: the bot dials the device `EndpointId`, and the agent checks the controller `EndpointId`. An IP address only says where to send packets.

## Address discovery on the agent

| Data | Method | When |
|------|--------|------|
| Local addresses | Interface list | Start, network change |
| VPN addresses | An interface is a VPN interface only if its type or name marks it (tun, wg, utun, `tailscale0`, `ZeroTier`). The address range alone is not enough: Tailscale uses `100.64.0.0/10` ([docs](https://tailscale.com/kb/1015/100.x-addresses)), and carrier-grade NAT uses the same range. | Start, network change |
| Public IPv6 | Global unicast address on an interface | Start, network change |
| Public IPv4 | 1. UPnP, NAT-PMP or PCP external address (portmapper). 2. STUN binding request to configured servers | Start, network change, every 30 minutes |
| Mapped port | portmapper | Start, network change, before the lease ends |

- Network change detection: `netwatch` (the crate that iroh uses) or the OS notification. No fixed fast polling.
- STUN servers are optional third-party services. Default list: `stun.cloudflare.com:3478` ([Cloudflare](https://developers.cloudflare.com/realtime/turn/)) and `stun.l.google.com:19302`. Neither has published terms for STUN. Treat both as best effort. The owner can change or empty the list.
- If all STUN servers fail and port mapping fails, the public IPv4 is `unknown`. The agent still sends the other addresses.
- An `IP_CHANGED` event goes out only when the set of addresses changes, after the value is stable for 60 seconds. This stops a flapping link from using the send budget.

### Status (Phase 1 step 7, 2026-12-08)

- The agent (`devicemesh-agent run`) binds UDP `listen_port` (default 47100) on `0.0.0.0` and, if possible, `[::]` with iroh `Endpoint::builder(presets::Minimal)`, `bind_addr`, `RelayMode::Disabled`. The iroh secret key is the device's Ed25519 key (same seed).
- It reads the endpoint addresses at start, without loopback, and queues one signed `IP_CHANGED` event if they differ from the last sent set. After start it follows iroh `Endpoint::watch_addr()` (iroh watches the OS network changes with `netwatch`): after a change, it waits until no change came for 60 seconds (`net::settle`), then queues `IP_CHANGED` only if the set differs from the last sent set (2026-12-09). Tested in WSL Ubuntu 26.04: an address added to `eth0` gave no event after 30 s and one event after 75 s; its removal gave one more. Windows and macOS: not checked. VPN addresses (2026-12-13): an endpoint address goes to `vpn` and out of `local` only if a host interface whose name, Windows friendly name or description marks a VPN holds it (`net::is_vpn_interface`: starts with `tun`, `utun`, `wg`, `tailscale` or `zt` plus letters and digits, or contains `wireguard`, `tailscale`, `zerotier` or `wintun`). The agent reads the interfaces with `netdev` at each address read. The interface type is not used: Windows labels Teredo and other non-VPN tunnels as tunnels too. Tested: unit tests on Linux, including a `100.64.0.0/10` address on a plain interface that stays local. A real VPN: not checked.
- Public IPv4 (2026-12-11): STUN only (own RFC 5389 client, `apps/agent/src/stun.rs`), no portmapper address. The agent asks the STUN servers at start, after each settled network change and every 30 minutes (`node::PUBLIC_IPV4_EVERY`; after a sleep, one ask). While no server gives a public IPv4, it asks every 60 seconds (`node::PUBLIC_IPV4_RETRY`). That time counts as a network outage, from the first failed ask (kept in `state.json`, so an agent restart on the same boot keeps it; a boot drops it): if it lasts 30 minutes or more, the next address event is `RECOVERED` (reason `network_outage`, with the outage length) in place of `IP_CHANGED` (2026-12-11). Limits: the outage starts at the first failed ask, so it can be up to 30 minutes longer than reported; with no STUN servers there is no outage detection; a STUN outage while the network works also counts. The first server that answers with a public IPv4 wins; a private, loopback, link-local, multicast or broadcast answer is dropped. `IP_CHANGED` goes out when the address set or the public IPv4 differs from the last sent one (`state.json` keeps both). If every server fails, the agent keeps the last known value, also across a restart, so a short STUN outage does not erase the address at the bot. The value can then be stale until the next answer. The port in the event stays the listen port, not the NAT port that the STUN answer shows. Tested: loopback STUN server on Windows (`apps/agent/tests/addr_change.rs`). Linux and macOS: CI. Real NAT: not checked.
- `/publicip` uses the same STUN path and the same filter.
- The bot dials with the controller key, relay off, no address lookup. It passes the registry addresses directly in `EndpointAddr`, in the order VPN, local, public IPv6, public IPv4, with the reported port. Timeout: 30 seconds.
- Opt-in relay (2026-12-13, ADR 0003 point 4): `relay_url` in the bot `config.toml` and in each agent `config.toml`, the same URL in all of them. It is a self-hosted `iroh-relay` or, for tests, one n0 public relay URL. Not set: `RelayMode::Disabled`, as before. Set: both sides bind with `RelayMode::Custom` and that one relay, and the bot adds the URL to `EndpointAddr`. A device with no known address can then still be dialed. iroh starts on the relay and moves to a direct path when a hole punch works. The relay URL is not in any event: the owner sets it on each side. With a relay set, each command reply ends with `Path: relay.` or `Path: direct.`: the path iroh had selected when the result came. Tested: a local relay server over plain HTTP on Linux (`apps/telegram-bot/tests/relay.rs`): a device with no address answers over the relay, and without the relay the same dial is `unreachable`. On one host iroh moves to the direct path at once. A real NAT and a TLS relay: not checked.
- The agent accepts at most 8 connections at one time and closes any peer that is not the controller key.
- Tested: loopback on Windows only. LAN, IPv6, port mapping and NAT cases: not checked.

- Relay on the bot host (2026-12-18, ADR 0032): the bot's `https://` `relay_url` goes into the pairing code (`dm2-`) and, by the signed `set_relay` command, to devices paired before. The agent reports its relay in `Hello`. The relay serves only the endpoints the bot's loopback check (`relay_access_listen`) allows. Tested on Linux with a local relay over plain HTTP (`apps/telegram-bot/tests/relay_access.rs`); a public TLS relay: not checked.

## Sleep and resume

On resume, the agent runs discovery again. If the addresses changed, it sends `IP_CHANGED`. A resume is not a boot. A Windows Fast Startup power-on is also a resume for the agent (ADR 0007).

## Optional external dependencies

| Dependency | Used for | Default | Limit |
|------------|----------|---------|-------|
| Public STUN servers | Public IPv4 | On | Best effort, no terms |
| Router UPnP, NAT-PMP, PCP | Port mapping | On | Many routers disable it. Exposes the UDP port. |
| n0 public relays | Hole punching and fallback | Off; one URL in `relay_url` | "development and testing", rate-limited, no uptime guarantee ([n0](https://docs.iroh.computer/concepts/relays)) |
| Self-hosted `iroh-relay` | Same | Off; its URL in `relay_url` | The owner runs and pays for it |
| Existing VPN | Stable addresses | Used if present | Tailscale free plan is non-commercial ([pricing](https://tailscale.com/pricing)) |

## Phase 2 tests to confirm the design

- iroh 1.6 with `RelayMode::Disabled` and `MemoryLookup`: LAN, IPv6, port-mapped IPv4, Tailscale.
- Bind a fixed UDP port (API not verified).
- Re-connect after a network change and after resume. Network change: done 2026-12-13 on one Linux host (docs/TESTING.md); resume: not checked.
- Path type (direct or relayed) visible in the bot. Done 2026-12-13 on a local relay; a real NAT: not checked.
