# Public release repository

Decision: ADR 0024, owner choice of 2026-12-14. The source repository stays private. A separate public repository, `tabrizgulmammadov/devicemesh-releases`, holds only signed release files, one GitHub release per version.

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
| 7 | Settings, Secrets | None | The release key never goes here. CI in the private repository signs (docs/DEVELOPMENT.md, Release). | |
| 8 | The owner's GitHub account | Two-factor sign-in on | Whoever controls the account controls the files; the signature check still stops a changed file. | |

## State on 2026-12-14

The first commit (README with the trust model and the check steps, SECURITY.md, both licenses) is on `main`. Read through the GitHub API the same day:

| Item | State |
|------|-------|
| Visibility | Public |
| 1. Release immutability | Off: owner step |
| 2. Actions | Could not be read from this session: owner step |
| 3, 4. Rulesets | None: owner step |
| 5. Wiki, Projects | On: owner step. Discussions off. |
| 6, 7. Collaborators, secrets | Could not be read from this session: owner check |
| Private vulnerability reporting | Off: owner step, because SECURITY.md points to it |
| Secret scanning and push protection | On |
| Description and topics | Empty: owner step |

This session cannot change repository settings: the proxy answered `Repository settings writes are not permitted` on 2026-12-14.

## What a release holds

- One file per OS and CPU, as built by the release workflow (ADR 0017).
- A signature for each file and for `SHA256SUMS`: `<file>.minisig2` with a minisign 2 key (SLH-DSA, the default of `minisign -G`) or `<file>.minisig` with an Ed25519 key (`minisign -G -E`). The agent tries both names.
- The trusted comment of each signature holds the file name (minisign default). The name holds the version and the target, so a file cannot be passed off as another (ADR 0024).
- Nothing unsigned. No source code.

## Not decided yet

- Who builds and uploads while CI in the private repository is stopped by billing. GitHub Actions in a public repository would need a read-only access token to the private source, stored as a secret there; that conflicts with item 7 and needs its own decision.
