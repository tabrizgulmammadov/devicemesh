# 0003. iroh for P2P, relay off by default

- Status: Accepted (owner, 2026-12-04)
- Date: 2026-12-04

## Context

The bot must open an authenticated, encrypted connection to each agent. There is no mandatory relay and no paid service.
A slow out-of-band channel exists: signed email events carry each agent's addresses.

Facts:

- iroh 1.6.0 (2026-12-02), MIT OR Apache-2.0. Wire protocol and API are stable in 1.x. ([blog](https://www.iroh.computer/blog/v1))
- Each iroh endpoint has a `SecretKey`. Its `PublicKey` is the `EndpointId`. Peers dial a key, not an IP. ([docs.rs](https://docs.rs/iroh/latest/iroh/))
- `RelayMode::Default` uses relays that n0 runs. `RelayMode::Disabled` turns relays off. `RelayMode::Custom` uses a self-hosted `iroh-relay`. ([RelayMode](https://docs.rs/iroh/latest/iroh/endpoint/enum.RelayMode.html))
- The n0 public relays are free, rate-limited, without an uptime guarantee, and for "development and testing". ([relays](https://docs.iroh.computer/concepts/relays))
- iroh hole punching (QUIC NAT Traversal) is coordinated through the relay. ([NAT traversal](https://docs.iroh.computer/concepts/nat-traversal))
- `MemoryLookup` takes addresses that the application supplies. It needs no n0 service. ([address_lookup](https://docs.rs/iroh/latest/iroh/address_lookup/index.html))
- The `portmapper` feature (UPnP, NAT-PMP, PCP) is on by default. ([features](https://docs.rs/crate/iroh/latest/features))

## Decision

1. Use iroh for all bot-to-agent connections.
2. Default configuration: `RelayMode::Disabled`, no DNS or pkarr lookup, `MemoryLookup` fed from verified email events.
3. Keep `portmapper` on. A router with UPnP, NAT-PMP or PCP then gives the agent a reachable public port.
4. The owner can turn on a relay in the bot and agent config: a self-hosted `iroh-relay` URL, or the n0 public relays for tests. The bot shows the path type (direct or relayed) for each connection.
5. The agent accepts a connection only from the pinned controller `EndpointId`.

## What this means for connectivity

With the relay off, iroh has no channel to coordinate a hole punch. This is an inference from the docs, to confirm by test in Phase 2.
The expected result without a relay:

| Path from bot to agent | Expected without relay |
|------------------------|------------------------|
| Same LAN | Works |
| Existing VPN (WireGuard, Tailscale, ZeroTier) | Works, the VPN address is a normal reachable address |
| Agent has public IPv6 and the firewall allows the port | Works |
| Agent router supports UPnP, NAT-PMP or PCP | Works if the mapping succeeds |
| Agent behind CGNAT or symmetric NAT, no VPN | Fails. The bot reports `unreachable` with the reason |
| UDP blocked | Fails. The bot reports `unreachable` |

With an opt-in relay, iroh coordinates hole punching. The docs say "roughly 9 out of 10" setups then get a direct path. That number comes from n0 and was not measured by this project.
A relay forwards encrypted QUIC packets. It does not see the content and it cannot impersonate a peer, because peers authenticate each other by key.

## Alternatives

| Option | Result | Reason |
|--------|--------|--------|
| rust-libp2p 0.57.1 | Rejected | DCUtR needs a relay connection first. Larger API surface. |
| quinn 0.11.12 and own traversal | Rejected | Must build address discovery, candidate exchange, keepalive and path selection by hand. |
| WebRTC data channels (webrtc-rs 0.21.2, str0m 0.26.0) | Rejected | Needs ICE, signalling and TURN for the hard cases. More code, same NAT limits. |
| WireGuard (boringtun 0.7.1) built in | Rejected | Needs a TUN device and admin rights. boringtun is "undergoing a restructuring". |
| Require Tailscale | Rejected as a requirement | Free plan is non-commercial only. Kept as the best option for owners who already use it. |
| iroh with n0 relays on by default | Rejected | Silent dependency on a service for "development and testing". |

## Consequences

- Owners on CGNAT or strict networks need one of: an existing VPN, IPv6 with an open port, or an opt-in relay. The setup guide must say this first.
- The email event channel is the address source. A stale address gives `unreachable` until the next event.
- Connection encryption and peer authentication come from iroh (QUIC with TLS 1.3). Commands are also signed at the application layer (ADR 0006).

## Limits and open points

- Confirm in Phase 2 that `RelayMode::Disabled` plus `MemoryLookup` connects on LAN, IPv6 and a port-mapped IPv4 path.
- Confirm how to bind a fixed UDP port in the iroh 1.6 API, for manual port forwarding. Not verified.
- iroh 0.96 had a regression: no new hole punch after a network change. Check that the current version has fixed it.
- Point 4 is built with one relay URL, `relay_url`, the same in the bot and agent configs (2026-12-13, docs/NETWORKING.md). Tested on one host only.
- The 9-in-10 figure is n0's. The libp2p study measured 70 % ± 7.1 % hole-punch success ([arXiv 2510.27500](https://arxiv.org/abs/2510.27500)).

## Sources

- https://crates.io/api/v1/crates/iroh (read 2026-12-04)
- https://docs.iroh.computer/concepts/relays, https://docs.iroh.computer/concepts/nat-traversal
- https://tailscale.com/blog/how-nat-traversal-works
- RFC 4787, RFC 6092, RFC 8445, RFC 8489, RFC 8656 at https://www.rfc-editor.org
