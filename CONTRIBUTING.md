# Contributing

DeviceMesh has one maintainer. Issues and pull requests are welcome. For a large change, open an issue first.

## Before you start

1. Read [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) and [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md).
2. Read the decisions in [docs/adr/](docs/adr/README.md). A change that goes against an accepted decision needs a new ADR first.
3. For a change to identity, pairing, commands, email parsing, listeners, privilege or updates, read [docs/SECURITY.md](docs/SECURITY.md) and [docs/THREAT_MODEL.md](docs/THREAT_MODEL.md).

## Rules

- There are two applications only: `apps/agent` and `apps/telegram-bot`. Do not add a server, a database or a relay that the project operates.
- Parse external data at the boundary into typed values. No `unwrap()` or `expect()` on data from the network, the mailbox, Telegram or disk.
- Keep secrets out of config files, logs, emails, Telegram messages and error text.
- A new dependency needs a permissive license (MIT, Apache-2.0, BSD, ISC, Zlib) and an entry in [docs/DEPENDENCIES.md](docs/DEPENDENCIES.md).
- Test the failure path, not only the success path. [docs/TESTING.md](docs/TESTING.md) lists the required cases.

## Checks

Each pull request must pass:

```powershell
cargo fmt --all --check
```

```powershell
cargo clippy --workspace --all-targets -- -D warnings
```

```powershell
cargo test --workspace
```

```powershell
cargo deny check
```

## License

By contributing, you agree that your contribution is licensed under MIT OR Apache-2.0, as the project is.
