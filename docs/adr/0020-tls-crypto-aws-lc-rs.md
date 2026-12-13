# 0020. TLS crypto provider: aws-lc-rs in place of ring

- Status: Accepted (2026-12-13). The owner approved the move in the task chat on 2026-12-13.
- Date: 2026-12-13

## Context

rustls 0.23.48 marks its `ring` provider as deprecated, because `ring` has no post-quantum key exchange. Both applications used `ring` (DEPENDENCIES.md, `install_crypto` in `apps/telegram-bot/src/lib.rs`):

| Crate | Where | Feature before |
|---|---|---|
| rustls | bot (Telegram over reqwest, IMAP) | `ring` |
| iroh | agent and bot (QUIC between them) | `tls-ring` |
| lettre | agent (SMTP) | `ring` |

Each crate also offers `aws-lc-rs`: rustls `aws_lc_rs`, iroh `tls-aws-lc-rs`, lettre `aws-lc-rs`. With it, rustls offers `X25519MLKEM768` (a hybrid post-quantum key exchange) first.

## Decision

Use aws-lc-rs everywhere. ring stays out of both binaries.

- rustls: `features = ["aws_lc_rs", "std"]`. `install_crypto` installs `rustls::crypto::aws_lc_rs::default_provider()`.
- iroh: `tls-aws-lc-rs` in the agent and the bot.
- lettre: `aws-lc-rs`. lettre picks this provider itself (`src/rustls_crypto.rs`).

## Facts (2026-12-13, Linux cloud VM)

- New crates: `aws-lc-rs` 1.20.0 (`ISC AND (Apache-2.0 OR ISC)`), `aws-lc-sys` 0.48.0 (`ISC AND (Apache-2.0 OR ISC) AND Apache-2.0 AND MIT AND BSD-3-Clause AND (Apache-2.0 OR ISC OR MIT) AND (Apache-2.0 OR ISC OR MIT-0)`). Build only: `cmake`, `dunce`, `jobserver`, `pkg-config`. `cargo deny check licenses`: ok with no change to `deny.toml`.
- `cargo tree -i ring -e normal,build --target all` for each binary: nothing. ring is left only in test builds, through the `iroh-relay` `server` dev-dependency.
- aws-lc-sys builds C code. It needs a C compiler on every target, and NASM or its prebuilt NASM objects on Windows MSVC (rustls turns on `prebuilt-nasm`). The cross build to `x86_64-pc-windows-gnu` with mingw worked.
- Release size, not stripped:

| Binary | ring | aws-lc-rs |
|---|---|---|
| `devicemesh-agent` Linux x86_64 | 22.98 MB | 25.17 MB |
| `devicemesh-bot` Linux x86_64 | 24.20 MB | 26.39 MB |
| `devicemesh-agent.exe` Windows GNU | 27.51 MB | 29.89 MB |
| `devicemesh-bot.exe` Windows GNU | 28.52 MB | 30.88 MB |

## Consequences

- TLS to Telegram, Gmail IMAP and SMTP offers post-quantum key exchange first. The server picks; a server without it falls back to X25519.
- About 2.2 to 2.4 MB more per binary.
- A C toolchain is part of every build. The release workflow already has one on each runner (NSIS, `pkgbuild`, nFPM jobs use the default images). Not checked yet: Windows MSVC and macOS builds, because CI is stopped by billing.
- `apps/telegram-bot/tests/crypto.rs` checks that the installed provider puts `X25519MLKEM768` first.
