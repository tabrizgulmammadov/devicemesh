# Public release repository

Decision: ADR 0024, owner choice of 2026-12-14. The source repository `tabrizgulmammadov/devicemesh` was private then; the owner made it public on 2026-12-14 ("Mənbə repo public olsun"). The separate release repository stays: a device reads only signed release files from it, never the source repository. The public repository, `tabrizgulmammadov/devicemesh-releases`, holds only signed release files, one GitHub release per version.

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
| 7 | Settings, Secrets | None | The release key never goes here. CI in the source repository signs (docs/DEVELOPMENT.md, Release). | |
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

- One file per OS and CPU, as built by the release workflow (ADR 0017).
- A signature for each file and for `SHA256SUMS`: `<file>.minisig2` with a minisign 2 key (SLH-DSA, the default of `minisign -G`) or `<file>.minisig` with an Ed25519 key (`minisign -G -E`). The agent tries both names.
- The trusted comment of each signature holds the file name (minisign default). The name holds the version and the target, so a file cannot be passed off as another (ADR 0024).
- Nothing unsigned. No source code.

## Publish a release by hand

Decided by the owner on 2026-12-14: by hand ("Əl ilə", docs/OWNER_STEPS.md 1.2). No token for this repository exists anywhere. The `release` workflow in the source repository still builds and signs, so CI must work there.

After the `release` workflow is green for tag `vX.Y.Z`, run the script for your OS from a clone of the source repository `devicemesh` on your own computer. It downloads the release of the source repository, checks every file with minisign 2 and `docs/minisign.pub`, stops if one does not verify, lists the files, asks once, then creates the release here.

- Windows: `powershell -ExecutionPolicy Bypass -File scripts\release\publish-release.ps1 X.Y.Z`
- Linux and macOS: `sh scripts/release/publish-release.sh X.Y.Z`

It needs `gh` signed in to your account and minisign 2 (docs/RELEASE_KEY.md).

Check: the new release in this repository lists the same files. Immutable releases are on, so a published release cannot be changed; the script asks before it publishes.
