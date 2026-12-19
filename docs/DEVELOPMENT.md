# Development

Status: Phase 0. No code exists. This file describes the planned setup for Phase 1.

## Prerequisites

| Tool | Why | Install |
|------|-----|---------|
| Rust 1.100.1, pinned in `rust-toolchain.toml` | Build | rustup, from https://rustup.rs. In the repository, rustup uses the pinned version and installs it on first use |
| Git | Source control | Already installed on the current machine (2.54.0) |
| A Telegram account and a test bot | Bot tests | BotFather |
| The project mailbox with an app password | Email tests | `devicemesh.app@gmail.com`. The same mailbox serves all environments (ADR 0001 amendment) |

Rust 1.100.1 is installed on the development machine with the `x86_64-pc-windows-gnu` toolchain (no Visual Studio needed). It uses the installed WinLibs `gcc` for C code.

`rust-toolchain.toml` pins the Rust version for local builds, CI and the release builds; every workflow reads its `channel` line. A cross target is per version: after a raise, add it again, for example `rustup target add x86_64-pc-windows-gnu`. To move to a new Rust version, change `channel` in a pull request of its own and merge it once CI passes; `rust-version` in `Cargo.toml` stays the lowest version the code needs.

## Build targets

| OS | Target triple | Built on |
|----|---------------|----------|
| Windows x64 | `x86_64-pc-windows-msvc` | Windows runner |
| Linux x64 | `x86_64-unknown-linux-gnu` | Linux runner |
| Linux ARM64 | `aarch64-unknown-linux-gnu` | Linux runner (cross) |
| macOS ARM64 | `aarch64-apple-darwin` | `macos-latest` (release only) |
| macOS x64 | `x86_64-apple-darwin` | `macos-15-intel` (CI and release) |

Windows GNU (`x86_64-pc-windows-gnu`, local development only): iroh 1.6 also builds as a `cdylib`, and GNU ld fails with "export ordinal too large" (more than 65535 exports). `.cargo/config.toml` passes `-Wl,--exclude-all-symbols` for this target. No DeviceMesh binary uses that DLL. MSVC targets are not affected.

CI runners: the macOS jobs of `ci` and `bot-service` run on `macos-15-intel`, because GitHub's Apple silicon pool was full on 2026-12-14 and jobs on `macos-latest` never started. When a job never gets a runner, the `retry-unstarted` workflow runs the failed jobs again, at most twice per run.

Local check for all targets: `cargo check --target <triple>`. macOS targets need a macOS SDK when you build on another OS ([cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild)).

## Planned commands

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

Desktop helper (ADR 0026, step 4): `apps/desktop-helper` is a workspace member, so the commands above check it. On Linux its tests also start `Xvfb` when it is installed. Run it on a desktop with `cargo run -- --socket PATH` (Windows: `--session N`).

Tests that need root (Linux): the full-disk tests mount a small tmpfs and are ignored by default; run `cargo test -p devicemesh-store --test disk_full -- --ignored` and `cargo test -p devicemesh-bot --test connection a_full_disk -- --ignored` as root.

Resource use (docs/TESTING.md, Resource use): `sudo -E scripts/measure-resources.sh [SECONDS]` on Linux builds the release binaries and prints their sizes, the idle memory and CPU of the agent and the bot, and the X11 helper's capture path on Xvfb. Needs root, `openssl`, `python3`, `iproute2` and `Xvfb`.

Remote desktop spike (ADR 0026): `cargo run --release --locked --example spike` in `spikes/desktop-capture` on a desktop session. For Windows and macOS, run the `desktop-measure` workflow from the Actions tab ("Run workflow"); the results are on the run page.

Wayland program (ADR 0028): `cargo build -p devicemesh-desktop --features wayland` builds `devicemesh-desktop-wayland` (Linux only; needs `libpipewire-0.3-dev` and `libclang-dev`, as in CI). The default build, the X11 helper, needs neither.

Wayland spike (ADR 0028): `cargo run --release --locked --example wayland` in `spikes/desktop-capture`, in a Wayland session with `xdg-desktop-portal` (Linux only; needs `libpipewire-0.3-dev` and libclang). `./wayland-headless.sh` runs it on a headless sway with `xdg-desktop-portal-wlr`; ADR 0028 (Spike results) has the packages and what it needs.

## Local development without a service

Both programs take `--config <dir>` and `--foreground`. In development, use `~/.config/devicemesh/` for the agent and `~/.config/devicemesh-bot/` for the bot. Use a separate test bot (its own BotFather token) and run `devicemesh-bot init` again for development, so that development has its own `OwnerId`. The mailbox is the shared project mailbox. Mail of other environments is skipped by `OwnerId`.

Windows local test of both programs: `powershell -ExecutionPolicy Bypass -File scripts\dev-run.ps1`. It builds both, opens the dev bot (`~/.config/devicemesh-bot-dev`) and the agent (`~/.config/devicemesh-dev`) in their own windows, and on the first run asks for the `/pair` code and the mailbox app password (not stored in history). The dev bot must exist (`devicemesh-bot init`).

## Secrets in development

- Put test secrets only in the `secret` file of the development config directory.
- `.gitignore` excludes `*.secret`, `*.key`, `.env` and state directories. Check `git status` before each commit.

## Release

The `release` workflow (ADR 0017, ADR 0029) runs on every push to `main` and on a `v*` tag. On `main` it reads the workspace version (`[workspace.package]` in `Cargo.toml`, the version of `devicemesh-agent`): when the tag `vX.Y.Z` exists, every job after `prepare` is skipped; when it does not, the workflow builds and install-tests every package, builds the bot programs (`devicemesh-bot-X.Y.Z-linux-x86_64`, `-linux-arm64`, `-macos-arm64`, `-macos-x86_64`, `-windows-x86_64.exe`; names in `crates/release`), signs all files, creates the tag on that commit and the GitHub release, and copies the same files to `devicemesh-releases` with the secret `RELEASES_TOKEN` ([RELEASE_REPOSITORY.md](RELEASE_REPOSITORY.md), Automatic publish). So to release, raise the version in `Cargo.toml` in a pull request; do not push a tag by hand. A pushed `v*` tag that matches the version still releases. Runs of one ref wait for each other. A pull request that touches the packaging runs the same jobs with a throwaway key and publishes nothing.

The workflow signs each file and `SHA256SUMS` with minisign (ADR 0010). One time, the owner makes the release key on their own computer, so the only copy of the private key is theirs and the CI secret. [RELEASE_KEY.md](RELEASE_KEY.md) has these steps as commands for Windows, Linux and macOS:

1. Install minisign 2 (`winget install jedisct1.minisign`, `brew install minisign`, or the official 2.0.1 build on Linux, because distribution packages are often 0.x).
2. Make the key pair with no password, because CI signs without a prompt: `minisign -G -W -p minisign.pub -s minisign.key`.
3. Copy `minisign.pub` to `docs/minisign.pub` and commit it.
4. Add the whole content of `minisign.key` as the repository secret `MINISIGN_KEY` (Settings, Secrets and variables, Actions).
5. Keep a backup of `minisign.key` offline. Never commit it: `.gitignore` excludes `*.key`.

Then a new version on `main` (or a tag `vX.Y.Z`) builds, signs and publishes the release. The release fails at the signing step if the secret or `docs/minisign.pub` is missing. Without `RELEASES_TOKEN` the source repository's release is still made and the run's summary warns that `devicemesh-releases` was not updated.

## Commits

- One topic per commit.
- No AI tool name and no AI co-author line in commits, PRs, code or docs.
- Update `memory.md` and the related doc in the same commit as a decision.
