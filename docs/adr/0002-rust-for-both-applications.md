# 0002. Rust for both applications

- Status: Accepted (owner, 2026-12-04)
- Date: 2026-12-04

## Context

The agent is an always-on service on Windows, Linux and macOS. It needs QUIC with NAT traversal, SMTP, Ed25519, durable local files and OS service integration.
The bot needs the same message and signature code, the same P2P library, an HTTPS client for Telegram and an IMAP client.

Current toolchains: Rust 1.100.1 (2026-11-27), Go 1.27.4 (2026-11-10).
Sources: [Rust blog](https://blog.rust-lang.org/2026/11/27/Rust-1.100.1/), [Go releases](https://go.dev/doc/devel/release).

## Decision

Use Rust for the agent and the bot, in one Cargo workspace.

The deciding fact is the P2P library. iroh is a Rust library at version 1.6.0 with a stable wire protocol and API since 1.0 (2026-06-15). It gives QUIC, NAT traversal, port mapping, relay-optional operation and manual address lookup in one dependency (ADR 0003). Go has no equal library: go-libp2p hole punching (DCUtR) starts from a relay connection ([spec](https://github.com/libp2p/specs/blob/master/relay/DCUtR.md)), and quic-go needs all traversal logic written by hand.

The bot uses the same language so that both sides use one implementation of signing and verification. Two implementations of the same security check can disagree. A disagreement is a vulnerability.

## Comparison

| Criterion | Rust | Go | Source |
|-----------|------|----|--------|
| P2P library fit | iroh 1.6.0, MIT/Apache-2.0 | go-libp2p v0.52.0 needs a relay for hole punching | crates.io, libp2p spec |
| Binary size | Not verified (Phase 1 gate) | 2.0-2.2 MB, measured, tiny TCP daemon, stripped | local build on 2026-12-04 |
| Idle memory | Not verified (Phase 1 gate) | about 7.5 MiB working set, measured, Windows | local `Get-Process` |
| Memory control | No GC | GC, soft limit with `GOMEMLIMIT` | [GC guide](https://tip.golang.org/doc/gc-guide) |
| Cross-compile | cargo-zigbuild. macOS target needs a macOS SDK | `GOOS`/`GOARCH` only | [cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild) |
| Telegram client | teloxide 0.17.0 has no release since 2025-07. frankenstein is WTFPL | go-telegram/bot v1.31.1, MIT, 2026-12-02 | crates.io, Go proxy |
| IMAP client | async-imap 0.12.0 (pre-1.0) | go-imap v2.0.0-beta.9 | crates.io, Go proxy |
| OS service | windows-service 0.8.1 | kardianos/service v1.3.0 | crates.io, Go proxy |
| Security patch rate | High in 2026: rustls, lettre, snow, tokio advisories, all fixed | govulncheck exists, not verified | OSV.dev |
| Release signing | cargo-dist 0.34.0, minisign-verify 0.3.0 | goreleaser, not researched | crates.io |

## Alternatives

| Option | Result | Reason |
|--------|--------|--------|
| Go for both | Rejected | No relay-free P2P library on the level of iroh. More traversal code to write and to secure. |
| Rust agent, Go bot | Rejected | Two implementations of the protocol and the signatures. Two toolchains. |
| Rust agent, Python bot | Rejected | Adds a runtime to install on the controller host. Same duplication problem. |

## Consequences

- One toolchain, one dependency policy (`cargo deny`, `cargo audit`), one protocol crate.
- Cross-compiling for macOS needs a macOS SDK or a macOS CI runner. Use a GitHub-hosted macOS runner.
- The Telegram client is a small set of hand-written calls (ADR 0009). No Telegram crate is needed.
- Rust is not installed on the current development machine. Install it with rustup in Phase 1.

## Phase 1 gate

Measure the agent on each OS after Phase 1: stripped binary size, idle RSS, idle CPU over 10 minutes.
If idle RSS is more than 30 MiB or idle CPU is more than 0.5 %, open an issue and decide before Phase 2.
These limits are project targets, not measured facts.

### Result (2026-12-09)

Gate passed on Windows and Linux. macOS: not checked. Details and method: `docs/TESTING.md`, "Resource use".

| Measure | Windows 11 (x86_64) | Linux, WSL2 Ubuntu 26.04 (x86_64) |
|---------|---------------------|-----------------------------------|
| Release binary, as shipped (not stripped) | 26.0 MB | 22.7 MB |
| Stripped binary | 17.7 MB | 16.1 MB |
| Idle memory after 10 minutes | 19.8 MiB working set, 7.3 MiB private | 16.5 MiB RSS, 4.0 MiB anonymous |
| Idle CPU over 10 minutes | below the timer resolution (0.000 s) | 0.01 s, 0.0017 % of one core |

The binary is about 8 times larger than the Go estimate above. The gate has no size limit, so this needs no decision.

## Sources

- iroh: https://crates.io/api/v1/crates/iroh, https://www.iroh.computer/blog/v1 (read 2026-12-04)
- Go numbers: local measurement with go1.26.4, 2026-12-04, one run
- All crate versions: https://crates.io/api/v1/crates/<name> (read 2026-12-04)
