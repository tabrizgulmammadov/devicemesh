# 0024. Signed self-update with rollback

- Status: Proposed (2026-12-13). Update source chosen by the owner on 2026-12-14: B, a separate public release repository ("Public repo yaradib eslinde hazir executable numunelerini ve ferqli versiyalarini saxliya bilerik. En yaxsidi public repo daxilinden olsun."). Still waits for the release key and the build path.
- Date: 2026-12-13
- Related: ADR 0007 (least privilege), ADR 0010 (release integrity, "Automatic update in MVP: Rejected"), ADR 0017 (release packages), ROADMAP Phase 5

## Context

Today the owner updates each device by hand with the package for its OS (ADR 0017). ROADMAP Phase 5 asks for a signed self-update with rollback.

Facts, checked 2026-12-13:

- The repository is private (GitHub API, `private: true`). A device cannot download a GitHub release asset of a private repository without a GitHub token. Putting a token on every device is not acceptable (T3).
- No release key exists yet: `docs/minisign.pub` and the `MINISIGN_KEY` secret are owner steps (docs/DEVELOPMENT.md, Release). No release has been made, because CI stops on billing.
- `minisign-verify` 0.3.2 (2026-12-10, MIT, no dependencies, by the minisign author) verifies minisign signatures (crates.io, read 2026-12-13).
- The agent runs as a service on three OSes (ADR 0016). Each replaces a running program differently: Windows can rename a running `.exe` but not delete it; systemd and launchd restart a service that exits.

## Proposal

Two sources are possible. The owner picks one.

| | A. The bot pushes the update | B. Devices download it |
|-|-|-|
| Where the file comes from | The owner puts the signed release files on the controller host once | A public HTTPS place: GitHub Releases of a public repository, or another host |
| Network | The existing signed QUIC connection (ADR 0006) | A new outbound HTTPS call from every device |
| Repository | Can stay private | Must be public, or a second public release repository |
| New code | A new operation `Update` with a chunked file transfer | An HTTPS client in the agent and an update check |
| Recommended | Yes: no new third party, no new network path, fits "No custom backend" | No |

The parts that are the same for both:

1. The release key's public key is built into the agent (`docs/minisign.pub` at build time). Without it the agent has no update operation.
2. The agent verifies the minisign signature of the file before it writes anything, and accepts only a higher version than its own (no downgrade). The trusted comment carries the file name, version and target.
3. The owner starts an update from the bot (`/update NAME`, Mini App action, warning and confirm as for restart, ADR 0018). A signed controller command is still required (ADR 0006); the release signature is a second, separate check.
4. The agent keeps the old program as `devicemesh-agent.old`, puts the new one in place and exits; the service manager starts the new one.
5. Rollback: the new agent must reach the bot (a `Hello` with its new version) within 10 minutes. A small start check in the old program's place (or the service's own restart limit) puts `.old` back after three failed starts. The bot reports the version after the update, or the rollback.
6. The same for the bot later, with a manual step only: the bot cannot restart its own host safely without the owner.

## Owner decision, 2026-12-14

Source B with a separate public repository, `devicemesh-releases`. The source repository stays private. The release repository holds only the signed release files and `SHA256SUMS`, one GitHub release per version, so older versions stay available for a rollback.

- A device reads the newest release from the public repository over HTTPS and downloads the file for its OS and CPU. The host is not trusted: only the minisign signature with the built-in release key decides.
- The owner creates the repository, because this session cannot create one (GitHub API 403, 2026-12-14). Settings and checks: docs/RELEASE_REPOSITORY.md. Not checked yet: who builds and uploads the files while CI in the private repository is stopped by billing.

## Consequences

- The release key becomes as important as the controller key for every device: whoever has it and a controller command can run code on every device. It stays offline or in the CI secret only (ADR 0017).
- Each OS needs real-device tests of the swap and the rollback before this ships. They cannot run in the cloud build host.
- Until this is accepted and built, updates stay manual with the packages.

## Open questions for the owner

1. Update source: A (bot pushes, recommended) or B (public download)?
2. Make the release key (docs/DEVELOPMENT.md, Release), so the agent can carry it.
