# 0029. Release from main, with the bot programs and the bot's own update

- Status: Accepted (2026-12-15, owner request: "When a change reaches main, the bot's code should change and releases should be published: new versions, when needed, for every platform, each version as its own folder.")
- Date: 2026-12-15
- Related: ADR 0010 (release integrity), ADR 0017 (release packages), ADR 0024 (signed self-update, `devicemesh-releases`), docs/RELEASE_REPOSITORY.md

## Context

Until 2026-12-15 a release needed two hand steps by the owner:

1. Push a tag `vX.Y.Z`. The `release` workflow then built, install-tested and signed the packages and made a GitHub release in the source repository.
2. Copy the files to the public repository `devicemesh-releases` with `scripts/release/publish-release.ps1` or `.sh` (owner decision "Əl ilə" of 2026-12-14, docs/OWNER_STEPS.md 1.2). No token for that repository existed anywhere.

Releases `v0.1.0` and `v0.1.1` were made this way and exist in both repositories. The bot was never in a release: the owner built it from source (docs/OWNER_STEPS.md 3.1).

The owner now wants releases to follow `main` with no hand step, for every platform, one release (a "folder") per version, and wants the bot to update itself.

## Decision

1. **A version on main is released.** The `release` workflow also runs on every push to `main`. Its first job reads the workspace version (the version of `devicemesh-agent`). If the tag `v<version>` exists already, every other job is skipped, so a push that does not change the version costs one short job. If the tag does not exist, the workflow builds, install-tests and signs as for a tag, creates the tag `v<version>` on that commit and the GitHub release in the source repository, then publishes the same files in `devicemesh-releases`. Releasing a version is therefore one decision in a pull request: raise `version` in `Cargo.toml` (`[workspace.package]`).
2. **A pushed tag still releases.** The tag path stays as it was, and it also copies to `devicemesh-releases`. A tag that does not match the workspace version still fails.
3. **One release at a time.** A concurrency group per ref (all pushes to `main` share one) runs main pushes one after the other; the second sees the tag of the first and stops. GitHub keeps only the newest waiting run of a group, so when several pushes wait, only the newest is built; it carries the newest version. A tag that the workflow creates with the workflow token starts no new run (GitHub does not start workflows for events made with `GITHUB_TOKEN`).
4. **The copy needs a token.** The secret `RELEASES_TOKEN` in the source repository holds a fine-grained token with "Contents: Read and write" on `devicemesh-releases` only (docs/OWNER_STEPS.md 2.5). The copy step alone gets it, and nothing prints it. When the secret is empty the release in the source repository is still made, and the step summary warns that `devicemesh-releases` was not updated; the hand scripts stay as the fallback (docs/RELEASE_REPOSITORY.md).
5. **The bot programs are in each release.** The release jobs also build `devicemesh-bot` and add it as a plain program, signed like every other file:

   | OS and CPU | File |
   |------------|------|
   | Linux x86_64 | `devicemesh-bot-<ver>-linux-x86_64` |
   | Linux ARM64 | `devicemesh-bot-<ver>-linux-arm64` |
   | macOS ARM64 | `devicemesh-bot-<ver>-macos-arm64` |
   | macOS x86_64 | `devicemesh-bot-<ver>-macos-x86_64` |
   | Windows x86_64 | `devicemesh-bot-<ver>-windows-x86_64.exe` |

   The names are defined once, in `crates/release` (`Kind::BotLinux`, `Kind::BotMacos`, `Kind::BotWindows`, `Kind::bot(os)`), and tested against this table. The agent's update helper refuses these kinds: it installs agent packages only.
6. **The bot updates itself** (a separate pull request). The bot reads the newest release of `devicemesh-releases`, downloads the program for its OS and CPU and its signature, and checks it with `devicemesh_release::accept` and the release key built into the bot (`docs/minisign.pub`): the signature, the signed file name and a version higher than its own. It then replaces its own program file and restarts through its service manager (systemd, launchd, the Windows SCM). This changes ADR 0024 point 6 ("the same for the bot later, with a manual step only") for the bot program: no hand step. The rest of the bot host, such as its config and keys, is not touched.
7. **Agents do not change.** A device still updates only when the owner taps Update (or sends `/update NAME X.Y.Z`), as in ADR 0024.

## Consequences

- Security trade-off: a token that can write `devicemesh-releases` now lives as a secret of the source repository. Whoever can run a workflow with that secret, or steal it, can add or replace files there (releases are immutable, but a new version can be added). Devices and the bot still install only files signed with the release key, which stays in `MINISIGN_KEY` and offline, so a stolen token gives no code on a device; it can hide a release or offer a version that every device refuses. Keep the token on one repository, with an expiry, and replace it when it expires. The publish steps run only for pushes to `main` and `v*` tags of the source repository; pull requests get neither secret.
- Signing now happens on every version change on `main`, not on the owner's tag. A change merged to `main` that raises the version is released without a second look. The install tests still gate the release: any failed job stops it.
- The bot binaries are plain programs, not packages. On macOS they are not notarized; a program downloaded by the bot itself gets no quarantine mark (not verified on a real Mac). Installing the bot the first time is still a hand step (docs/TELEGRAM_INTEGRATION.md).
- Not verified: whether the source repository's rules let the workflow token create a `v*` tag. If a tag rule blocks it, the release job fails at that step and the owner allows GitHub Actions in that rule or pushes the tag by hand.
- A failed copy to `devicemesh-releases` after the source release exists is not repeated by the next push (the tag exists). Re-run the failed job (the source release and tag are kept and skipped), or use the hand script.
