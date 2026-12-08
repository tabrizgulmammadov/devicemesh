# 0010. Supply chain and release integrity

- Status: Accepted (owner, 2026-12-04)
- Date: 2026-12-04

## Context

The agent runs on every device of the owner with the power to restart it. A malicious release or dependency is the largest single risk.
All tools must be free.

## Decision

1. CI runs `cargo deny check` (licenses, advisories, banned crates, sources) and `cargo audit` on each change and each day.
2. The allowed license list in `deny.toml`: MIT, Apache-2.0, BSD-2-Clause, BSD-3-Clause, ISC, Zlib, Unicode-3.0. Any other license fails the build until an ADR accepts it.
3. Releases are built by GitHub Actions on GitHub-hosted runners for Windows, Linux and macOS.
4. Each release file gets a minisign signature. The public key is in the README and in the installer.
5. Each release also gets a GitHub artifact attestation (`actions/attest`), which links the file to the workflow run.
6. The MVP has no automatic update. The owner installs a new version. A signed self-update is Phase 5.
7. `Cargo.lock` is committed. Dependency updates are separate commits.

## Facts

- minisign uses Ed25519, signs a trusted comment, and has an ISC license. ([minisign](https://jedisct1.github.io/minisign/))
- GitHub artifact attestations use `actions/attest` and verify with `gh attestation verify`. Public repositories use the Sigstore public instance. ([GitHub docs](https://docs.github.com/en/actions/concepts/security/artifact-attestations))
- In 2026, rustls, lettre, snow and tokio had security advisories, all fixed in current versions ([OSV](https://osv.dev)). Frequent updates are necessary.

## Alternatives

| Option | Result | Reason |
|--------|--------|--------|
| No signatures, trust GitHub releases | Rejected | A stolen GitHub token could replace a file. |
| Sigstore cosign keyless only | Not chosen | Verification needs cosign on the device. minisign verify is one small binary or crate. |
| Automatic update in MVP | Rejected | A signed, rollback-safe updater is a project of its own. |

## Limits and open points

- macOS Gatekeeper and notarization: see ADR 0007. Owner decision.
- Windows SmartScreen warns for unsigned binaries. Authenticode certificates cost money. Owner decision.
- The minisign private key must stay offline or in a CI secret. Where it lives is an owner decision.
