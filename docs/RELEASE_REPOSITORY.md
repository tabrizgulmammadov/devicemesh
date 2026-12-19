# Public release repository

Decision: ADR 0024, owner choice of 2026-12-14. Publishing from `main`: ADR 0029, 2026-12-15. The source repository `tabrizgulmammadov/devicemesh` was private then; the owner made it public on 2026-12-14 ("Mənbə repo public olsun"). The separate release repository stays: a device reads only signed release files from it, never the source repository. The public repository, `tabrizgulmammadov/devicemesh-releases`, holds only signed release files, one GitHub release per version.

Security does not come from the host. A device accepts a file only if its minisign signature verifies with the release key built into the agent (ADR 0010). The settings below make it harder to change or remove a published file, and keep the repository free of code and secrets.

## Create it (owner)

Done by the owner on 2026-12-14. This session could not create a repository: the GitHub API answered `403 Resource not accessible by integration`, twice.

1. Open https://github.com/new.
2. Owner: `tabrizgulmammadov`. Name: `devicemesh-releases`. Visibility: **Public**.
3. Tick "Add a README file". No `.gitignore`, no license template.
4. Create. Then give this project's Claude access to it, like the other repositories.

## Settings checklist

| # | Setting | Value | Why | Source |
|---|---------|-------|-----|--------|
| 1 | Settings, Releases, "Enable release immutability" | On, before the first release | Release files and the tag cannot be changed or deleted while the release exists; a deleted tag name cannot be used again. Applies only to releases made after it is on. | [GitHub Docs](https://docs.github.com/en/code-security/concepts/supply-chain-security/immutable-releases), read 2026-12-14 |
| 2 | Settings, Actions, General | "Disable actions" until a build workflow is decided | No workflow can run or read a secret in a public repository by mistake. | Not verified on this account |
| 3 | Settings, Rules, a branch ruleset for `main` | Block force pushes and deletion | The README with the public key and the check steps cannot be rewritten silently. | Not verified on this account |
| 4 | Settings, Rules, a tag ruleset for `v*` | Block updates and deletion | Same for tags, also before immutability applies. | Not verified on this account |
| 5 | Settings, General, Features | Wiki, Projects and Discussions off | Less to watch. Issues can stay on for download problems. | Not verified on this account |
| 6 | Settings, Collaborators | Nobody else | Only the owner publishes. | |
| 7 | Settings, Secrets | None | The release key never goes here. CI in the source repository signs (docs/DEVELOPMENT.md, Release). The token that publishes here is a secret of the source repository, not of this one (ADR 0029). | |
| 8 | The owner's GitHub account | Two-factor sign-in on | Whoever controls the account controls the files; the signature check still stops a changed file. | |

## State on 2026-12-14

The owner did the settings on 2026-12-14. Read through the GitHub API the same day, after that:

| Item | State |
|------|-------|
| Visibility | Public |
| 1. Release immutability | On |
| 2. Actions | Cannot be read from this session: owner check |
| 3. Branch ruleset `protect-main` (default branch) | Active: blocks deletion and force push. No bypass. |
| 4. Tag ruleset `protect-tags` (`refs/tags/v*`) | Active: blocks deletion, update and force push. No bypass. |
| 5. Wiki, Projects, Discussions | Off. Issues on. |
| 6, 7. Collaborators, secrets | Cannot be read from this session: owner check |
| Private vulnerability reporting | On |
| Secret scanning and push protection | On |
| Description and topics | Set. Topics: `devicemesh`, `minisign`, `releases`, `signed-releases`. |

The README and `SECURITY.md` state immutable releases and private reporting as on again (devicemesh-releases PR #2).

This session cannot change repository settings: the proxy answered `Repository settings writes are not permitted` on 2026-12-14.

## What a release holds

- One agent package per OS and CPU, as built by the release workflow (ADR 0017).
- From the first release after 0.1.1, the bot program alone for each OS and CPU (ADR 0029): `devicemesh-bot-<ver>-linux-x86_64`, `devicemesh-bot-<ver>-linux-arm64`, `devicemesh-bot-<ver>-macos-arm64`, `devicemesh-bot-<ver>-macos-x86_64`, `devicemesh-bot-<ver>-windows-x86_64.exe`. The names are defined in `crates/release` (`Kind::BotLinux`, `Kind::BotMacos`, `Kind::BotWindows`).
- From the first release after 2026-12-19, a CycloneDX 1.5 SBOM per program: `devicemesh-agent-<ver>.cdx.json`, `devicemesh-desktop-<ver>.cdx.json` (also the Wayland helper), `devicemesh-view-<ver>.cdx.json`, `devicemesh-bot-<ver>.cdx.json`. Each lists the Rust crates of that program for every OS, from `cargo-cyclonedx` (docs/DEPENDENCIES.md). They are signed and in `SHA256SUMS` like the other files.
- A signature for each file and for `SHA256SUMS`: `<file>.minisig2` with a minisign 2 key (SLH-DSA, the default of `minisign -G`) or `<file>.minisig` with an Ed25519 key (`minisign -G -E`). The agent tries both names.
- The trusted comment of each signature holds the file name (minisign default). The name holds the version and the target, so a file cannot be passed off as another (ADR 0024).
- Nothing unsigned. No source code.

## Automatic publish

Decided by the owner on 2026-12-15 (ADR 0029). It replaces the hand step of 2026-12-14 ("Əl ilə").

When a change reaches `main` and the workspace version in `Cargo.toml` (`[workspace.package]`) has no tag `vX.Y.Z` yet, the `release` workflow of the source repository builds, install-tests and signs every file, creates the tag on that commit and the release in the source repository, then creates the same release here with the same files: the packages, the bot programs, each `.minisig2` signature, `SHA256SUMS` and its signature. One release per version. A push that does not change the version releases nothing. A pushed `v*` tag still releases too.

If the GitHub release step fails, the next push to `main` releases the same version again, because the tag is still missing. Seen on 2026-12-15: v0.1.3 on #178 was refused with "Resource not accessible by integration" (HTTP 403) while a later merge (#179) had changed `ci.yml` on `main`; the run after #180, with no workflow change in between, published it. The likely cause is GitHub's rule that the workflow token may not create a ref whose workflow files differ from the branch it checks; not confirmed. So do not merge a change to `.github/workflows/` while a release runs, or push once more after it.

To release: raise the version in `Cargo.toml` in a pull request and merge it.

A publishing run signs and publishes only after the `ci` run of a push to `main` on the same commit passed (job `ci-gate`, 2026-12-19): all three OSes, fmt, clippy, the tests and `cargo deny`. It waits up to 120 minutes for that run. If `ci` fails, nothing is signed or published and the run says so; see [Fix forward](#fix-forward). A `v*` tag must point to a commit on `main` whose `ci` run passed. The jobs: `prepare`, then `linux`, `macos`, `windows` and `ci-gate`, then `sign` (read-only rights; the release key only in a publishing run, environment `release`, [RELEASE_KEY.md](RELEASE_KEY.md)), then `publish` (write rights and `RELEASES_TOKEN`, publishing runs only). A pull request that changes the packaging runs the same jobs except `publish`, signs with a throwaway key and does not wait for `ci`.

It needs the secret `RELEASES_TOKEN` in the source repository: a fine-grained token with "Contents: Read and write" on this repository only (docs/OWNER_STEPS.md, 2.5). Without it the release in the source repository is still made, and the workflow's summary warns that this repository was not updated; then use the steps below.

Check: the run's summary says "Published vX.Y.Z in tabrizgulmammadov/devicemesh-releases", and the new release here lists the same files as the one in the source repository. If the copy was skipped or failed after the source release was made (no token, or an expired one), set or replace the token and re-run the failed `publish` job of that run (Re-run failed jobs): it copies the files of the existing source release. A later push does not repeat it, because the tag exists.

## Publish a release by hand (fallback)

Use this only when the automatic copy above was skipped or failed and a re-run is not possible. It was the way for v0.1.0 and v0.1.1 (owner decision "Əl ilə" of 2026-12-14).

After the `release` workflow is green for `vX.Y.Z`, run the script for your OS from a clone of the source repository `devicemesh` on your own computer. It downloads the release of the source repository, checks every file with minisign 2 and `docs/minisign.pub`, stops if one does not verify, lists the files, asks once, then creates the release here.

- Windows: `powershell -ExecutionPolicy Bypass -File scripts\release\publish-release.ps1 X.Y.Z`
- Linux and macOS: `sh scripts/release/publish-release.sh X.Y.Z`

It needs `gh` signed in to your account and minisign 2 (docs/RELEASE_KEY.md).

Check: the new release in this repository lists the same files. Immutable releases are on, so a published release cannot be changed; the script asks before it publishes.

## Fix forward

A release cannot be taken back: releases here are immutable, the agent and the bot refuse a version that is not newer than the one they run (`crates/release`), and the bot updates itself to the newest release within about 15 minutes (`auto_update`, [TELEGRAM_INTEGRATION.md](TELEGRAM_INTEGRATION.md), Bot self-update). A bad release is fixed with a newer one. Two safety nets act before that: the bot's update helper puts the old bot back when the new one does not poll Telegram within 5 minutes, and the agent's helper puts the old agent back when the new one runs no command from the bot within 10 minutes.

When a release turns out bad:

1. **Stop more updates where you can.** For the bot, if it still answers: set `auto_update = false` in the bot `config.toml` and restart the service, so a host that has not updated yet stays. Do not send `/update` to more devices.
2. **Make the fix.** On `main`, a pull request that reverts the bad change or fixes it, and raises the version in `Cargo.toml` (`[workspace.package]`) above the bad one, for example 0.4.1 after a bad 0.4.0. A revert alone is not enough: without a higher version nothing is released, and no device would take it. Add a `### Fixed` line to `CHANGELOG.md` that names the bad version.
3. **Merge and watch.** The `release` run of the merge waits for `ci` of the same commit, then publishes. Check its summary ("Published vX.Y.Z in tabrizgulmammadov/devicemesh-releases").
4. **Bring the hosts forward.** The bot updates itself (or `/updatebot`; set `auto_update = true` again if step 1 turned it off). Devices: `/update NAME X.Y.Z`, or the "Update to X.Y.Z" button.
5. **When the bad bot cannot update itself** (it does not answer, or its update fails): on the bot host, download `devicemesh-bot-X.Y.Z-<os>-<cpu>` of the fixed release and its `.minisig2`, check it with `minisign -V -p minisign.pub -m FILE` (README.md and [RELEASE_KEY.md](RELEASE_KEY.md) for minisign 2), and install it with the install script for the OS and the file as BINARY ([TELEGRAM_INTEGRATION.md](TELEGRAM_INTEGRATION.md), Run the bot as a service). The install scripts do not check versions, so the same way can also put the previous bot back by hand while the fix is made; do that only if the bad version did not change the bot's stored files (its CHANGELOG entry says so), because an older bot may not read a newer state file.
6. **When a bad agent cannot update itself**: install the fixed package on the device by hand, as in [OWNER_STEPS.md](OWNER_STEPS.md) section 4, steps 1 and 2. Pairing and the identity stay.

When a release run stops half-way, nothing needs a new version:

- `ci-gate` failed because `ci` failed: fix `main` in a pull request that raises the version again (the failed version was never published, so the same version can also be used: its tag does not exist). If `ci` failed for a reason outside the code (a runner that never started, a network error), re-run the failed jobs of the `ci` run, and after it passes, Re-run failed jobs of the `release` run.
- `ci-gate` timed out (no `ci` result within 120 minutes): once `ci` has finished with success, Re-run failed jobs of the `release` run.
- `publish` failed after the GitHub release was made (copy to this repository refused, token missing or expired): fix the token, then Re-run failed jobs; it copies the existing release's files.
- Do not merge a change to `.github/workflows/` while a release run is between `prepare` and `publish` (see Automatic publish above), or push once more after it.
