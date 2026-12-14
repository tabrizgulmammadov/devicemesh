# 0017. Agent release packages: CI builds one native installer per OS, and pairing is one command after install

- Status: Accepted (owner, 2026-12-08)
- Date: 2026-12-08

## Context

- Owner requirement (2026-12-08): a managed device needs no Rust and no build tools. The owner installs the agent like an app, and it reaches a ready state.
- ADR 0010 (Accepted): GitHub Actions builds releases on Windows, Linux and macOS. Each file gets a minisign signature and a GitHub attestation. No automatic update in the MVP.
- ADR 0016 (Proposed): the install logic is in one script per OS and uses OS tools. Linux was tested in WSL. Windows and macOS were not run.
- Pairing needs the pairing code and the mailbox password from the owner. A package script must not wait for input: winget requires a non-interactive mode, and a secret must not pass through installer arguments or installer logs.
- Windows Installer and WiX have no element that grants the `SeShutdownPrivilege` user right. Every Windows tool needs a custom step for it.
- cargo-dist 0.34.0 (planned in `DEPENDENCIES.md`) cannot run custom install logic. Its `.pkg` calls `pkgbuild` without `--scripts`. Its MSI uses WiX v3, which the WiX project no longer supports.
- All tools must be free (ADR 0010). A license outside the allowed list needs an ADR (CONTRIBUTING.md).

## Decision

1. A workflow `.github/workflows/release.yml` runs on a tag `v*`. It builds `devicemesh-agent` on GitHub-hosted runners, builds the packages below, signs each file with minisign and adds an attestation (ADR 0010).
2. One package per OS. Each package holds the binary and the ADR 0016 install steps, moved into package scripts:

   | OS | File | Tool | Install steps run by |
   |----|------|------|----------------------|
   | Windows | `devicemesh-agent-<ver>-setup.exe` | NSIS 3.13 | Installer runs the steps of `install-agent.ps1` elevated; silent mode `/S`; uninstaller in Settings > Apps |
   | Linux (Debian, Ubuntu) | `.deb` | nFPM v2.49.0 | `postinstall`: user, data folder, unit, polkit rule, `systemctl enable` |
   | Linux (Fedora, RHEL) | `.rpm` | nFPM, same config | same scripts as `.deb` |
   | macOS | `.pkg` | `pkgbuild` + `productbuild` | `postinstall`: user, plist, sudoers file checked with `visudo -cf` |

3. The package installs and registers the service, but does not start it. Pairing is one command after install: the pairing part of each ADR 0016 script becomes a `devicemesh-pair` script that the package installs. It asks for the code and the password, runs `devicemesh-agent pair`, then starts the service and turns on start at boot. The interactive Windows installer opens this step on its last page. The silent install skips it.
4. Signing (owner decision 2026-12-08: the free path on every OS). Integrity comes from minisign and the attestation.
   - Windows: no Authenticode signature in the MVP. After the repository is public and has a first release, apply to SignPath Foundation (free).
   - macOS: no Developer ID signature and no notarization.
   - Linux: no package signature beyond minisign; no apt or dnf repository.
   - The minisign private key is a GitHub Actions secret. Only the release workflow on a tag reads it.
5. Targets of the first release (owner decision 2026-12-08): Windows x86_64, Linux x86_64, Linux aarch64, macOS aarch64 and macOS x86_64 (two separate `.pkg` files). Linux aarch64 builds on the GitHub-hosted `ubuntu-24.04-arm` runner. Windows on ARM is not a target.
6. The Linux service user is `_devicemesh` (owner decision 2026-12-08), as on macOS and as Debian Policy 9.2.1 recommends. This changes the user name in ADR 0007 and ADR 0016.
7. Distribution is GitHub Releases only. winget, an apt or dnf repository and Homebrew are later steps.

## Alternatives

| Option | Result | Reason |
|--------|--------|--------|
| cargo-dist 0.34.0 | Rejected | No custom install logic. `.pkg` without scripts. MSI on WiX v3. |
| WiX v7.0.1 MSI | Not chosen now | Native service settings (virtual account, privileges, SID type, failure actions). But: MS-RL license needs an ADR; v7 needs EULA acceptance and the Open Source Maintenance Fee terms; the user right still needs a custom action; `NT SERVICE\` account and the ACL for it: Not verified. |
| cargo-wix 0.3.9 | Rejected | WiX v3 only. WiX v4+ support is on `main`, not released. |
| Inno Setup 7.1.1 | Not chosen | Own license text: OSI or SPDX status Not verified. Asks commercial users to buy a license. |
| cargo-deb 3.8.0 + cargo-generate-rpm 0.21.1 | Not chosen | Two tools and two configs for two formats. nFPM uses one config. cargo-deb has systemd support, which is a plus. |
| `curl ... \| sh` script only | Rejected | Not an app-like install. No package-manager uninstall. |
| Pairing inside the package script | Rejected | A package script must not wait for input. The password would pass through installer arguments or logs. |
| `devicemesh-agent install` subcommand | Not chosen | ADR 0016 keeps OS tools in scripts. It would add ACL and LSA code to the agent. |

## Consequences

- Easier: the owner downloads one file, installs it with the OS installer, runs one pairing command, and removes the agent with the OS uninstaller.
- Easier: `apt install ./file.deb` and `dnf install ./file.rpm` install the dependencies of the package.
- Harder: three package formats and their scripts must stay in step with the ADR 0016 scripts. The ADR 0016 scripts stay as the source of the steps and for development installs.
- Watch: nFPM and NSIS are downloaded in CI. Pin the version and check the SHA-256 (supply chain, ADR 0010).
- Watch: an unsigned `.exe` shows "Windows protected your PC", and the owner must choose "Run anyway". Smart App Control on Windows 11 blocks unsigned files without reputation. Enterprise policy can block it fully.
- Watch: an unsigned `.pkg` opened with a double-click is blocked by Gatekeeper. The owner must use System Settings > Privacy & Security > Open Anyway. Control-click no longer overrides Gatekeeper since macOS 15.
- A platform is "supported" only after the package was installed on a real device or VM of that OS (TESTING.md).

## Limits and open points

- Decided 2026-12-08 (Decision 4). The options were for Windows: (a) none; (b) SignPath Foundation, free for OSI-licensed open source, but the certificate names SignPath Foundation as publisher and needs a manual approval per release, MFA and a code signing policy page; (c) Azure Artifact Signing, from about USD 9.99 per month, regions limited (Microsoft pages disagree). Option (c) is paid, so it needs the owner to change the earlier decision "no paid code signing" (memory.md).
- For macOS: Apple Developer Program, USD 99 per year, also paid. For the minisign key: offline on the owner's computer, or a CI secret.
- SignPath Foundation conditions to meet before the application: public repository, OSI license (the workspace is MIT OR Apache-2.0), MFA for all members, a "Code signing policy" section and a privacy statement on the home page, a manual approval per release. The publisher name is "SignPath Foundation", not the owner.
- Risk of the CI secret: a person who controls the repository or a workflow can sign a malicious file. Keep the secret in a protected `release` environment and require a tag. Whether environment protection rules are available for this repository plan: Not verified.
- macOS x86_64: Apple says macOS Tahoe 26 is the last release for Intel Macs. How the x86_64 `.pkg` is built: a cross build (`--target x86_64-apple-darwin`) on the Apple silicon runner (2026-12-09); the workflow checks the architecture with `lipo -archs`. Since 2026-12-14 it is a native build on the Intel image `macos-15-intel`, so the install test runs the x86_64 programs without Rosetta and one job stays off the arm64 pool, which was full that day.
- NSIS: the LZMA module is CPL-1.0 with a linking exception. Use `SetCompressor zlib`. That this keeps CPL code out of the installer: Not verified.
- NSIS publishes no checksum. The workflow pins the SHA-256 of the 2026-12-09 download (trust on first use).
- The workflow does not use a protected `release` environment yet. The tag check and the secret are the only gates.
- Not verified: whether `sudo installer -pkg ... -target /` runs a Gatekeeper check; whether files from `curl` get the quarantine flag (only an Apple forum post says no); whether `pkgbuild` ships with macOS or with the Command Line Tools.
- The bot package is not part of this ADR. It follows the same pattern after the bot service step.

## Sources

Read 2026-12-08.

- WiX releases, https://github.com/wixtoolset/wix/releases ; OSMF, https://docs.firegiant.com/wix/osmf/ ; ServiceConfig, https://docs.firegiant.com/wix/schema/wxs/serviceconfig/ ; util User, https://docs.firegiant.com/wix/schema/util/user/
- MsiServiceConfig, https://learn.microsoft.com/en-us/windows/win32/msi/msiserviceconfig-table ; MsiLockPermissionsEx, https://learn.microsoft.com/en-us/windows/win32/msi/msilockpermissionsex-table
- cargo-wix, https://github.com/volks73/cargo-wix
- NSIS license, https://nsis.sourceforge.io/License ; download, https://nsis.sourceforge.io/Download
- Inno Setup license, https://jrsoftware.org/files/is/license.txt ; order, https://jrsoftware.org/isorder.php
- winget repository, https://learn.microsoft.com/en-us/windows/package-manager/package/repository
- SmartScreen reputation, https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation ; code signing options, https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/code-signing-options ; SignPath terms, https://signpath.org/terms
- nFPM, https://nfpm.goreleaser.com/docs/configuration/ ; https://github.com/goreleaser/nfpm
- cargo-deb, https://github.com/kornelski/cargo-deb ; cargo-generate-rpm, https://github.com/cat-in-136/cargo-generate-rpm
- GitHub-hosted runners, https://docs.github.com/en/actions/reference/runners/github-hosted-runners ; arm64 runners in private repositories, https://blog.github.com/changelog/2026-01-29-arm64-standard-runners-are-now-available-in-private-repositories/ ; macOS 26.4 release notes (last Intel release), https://developer.apple.com/documentation/macos-release-notes/macos-26_4-release-notes
- Debian Policy 9.2, https://www.debian.org/doc/debian-policy/ch-opersys.html ; apt changelog, https://salsa.debian.org/apt-team/apt/-/raw/main/debian/changelog ; DNF5 install, https://dnf5.readthedocs.io/en/latest/commands/install.8.html
- Packaging Mac software, https://developer.apple.com/documentation/xcode/packaging-mac-software-for-distribution ; pkgbuild man page (mirror), https://keith.github.io/xcode-man-pages/pkgbuild.1.html
- Gatekeeper, https://support.apple.com/guide/security/gatekeeper-and-runtime-protection-sec5599b66df/web ; Open Anyway, https://support.apple.com/guide/mac-help/open-a-mac-app-from-an-unknown-developer-mh40616/mac ; Sequoia change, https://developer.apple.com/news/?id=saqachfa ; curl quarantine (forum), https://developer.apple.com/forums/thread/706442 ; Apple Developer Program, https://developer.apple.com/programs/
- cargo-dist installers, https://github.com/axodotdev/cargo-dist/blob/main/book/src/installers/index.md ; changelog, https://github.com/axodotdev/cargo-dist/blob/main/CHANGELOG.md
