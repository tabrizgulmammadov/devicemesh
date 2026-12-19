# 0037. The Mac desktop helper is signed with a key made on the Mac

- Status: Accepted (owner, 2026-12-19: "niye hamisini setup zamani full icaze alinib edilmir? hamisini bir-bir istifadeciden istemek, teleb etmek duz deyil", "why is it not all allowed at setup? asking the user for each one is not right")
- Date: 2026-12-19
- Related: ADR 0026 and ADR 0027 (the desktop helper), ADR 0017 (macOS package), security audit O2 (root-only folder)

## Context

On macOS the desktop helper `devicemesh-desktop` needs Screen Recording (capture) and Accessibility (input). Only the person at the Mac can turn these on, in System Settings; no program can, root included. The one other way is a configuration profile from a device management (MDM) server, which a personal Mac does not have.

macOS keeps each permission with a code requirement taken from the program's signature. The release builds the helper with an ad hoc signature, whose requirement is the program's hash (`cdhash`). Each update is a new hash, so after an update System Settings still shows the helper as allowed, but the new program does not meet the stored requirement: capture shows nothing and input fails ("Privacy & Security > Accessibility"). The owner saw exactly this after 0.1.18 and 0.1.19, and had to remove and add the helper again in both lists.

A requirement that names a certificate instead of a hash stays met by every program signed with that certificate. A Developer ID certificate from Apple would do this for every Mac, but needs a paid Apple account and keeping its key in CI. A self-signed certificate does the same on one Mac: the requirement is `identifier "…" and certificate leaf = H"…"`, which does not ask whether the certificate is trusted. Checked on the release workflow's macOS runners (2026-12-19): `codesign` signs with the untrusted certificate (`security find-identity` lists it as `CSSMERR_TP_NOT_TRUSTED`) once its keychain is on the search list, and finds no identity while it is not.

## Decision

1. **The key is made on the Mac, once.** The .pkg postinstall runs `sign-helper.sh` (`scripts/install/macos/`), which makes an RSA 3072 key and a self-signed certificate "DeviceMesh local signing" (code signing only, 100 years) with the system's `openssl`, the first time. The key goes into a keychain of its own, `/Library/Application Support/DeviceMesh/signing/signing.keychain-db`, with a random password in `keychain-password` next to it; the folder is root's, mode 0700, and the files 0600. Not the System keychain, which would ask for a password in a window during an install that has none. The keychain is on root's search list only while the script runs, because `codesign` looks only there; the list is put back after. The key never leaves the Mac and is in no release.
2. **Every install signs the helper with it.** After the files are in place, the postinstall signs the helper with `codesign --force --sign <certificate SHA-1> --keychain <that keychain> --identifier io.github.tabrizgulmammadov.devicemesh.desktop`, then locks the keychain. The same certificate each time keeps the requirement, so an update, which runs the same installer (ADR 0017), keeps the permissions.
3. **The helper moves to the root-only folder.** Signing a file that another account can replace would put this Mac's signature on that account's program. So the helper goes where the agent already is: `/Library/Application Support/DeviceMesh/bin/devicemesh-desktop`, taken from the package with the same checks as the other programs (security audit O2), with a link in `/usr/local/bin`. The LaunchAgent starts it there, and that is the path System Settings lists.
4. **Failure is not fatal.** If signing fails, the install goes on, the helper keeps its ad hoc signature, and the postinstall says that its permissions must be turned on again after each update.
5. **Uninstall removes the key** with the helper. A later install makes a new key, and the permissions are asked again once.

## Consequences

- The person turns the two permissions on once per Mac. This update itself is one more time, because the helper's path and requirement change.
- Root on the Mac can sign any program with this key and give it the identifier, and so get the helper's permissions without asking. Root can already replace the helper or the agent, so this widens little; it is the price of permissions that last across updates without a paid certificate.
- The release workflow checks on its macOS runners that the installed helper's requirement names the identifier and a certificate, not a hash, and that a second install gives the same requirement. Whether macOS keeps the permissions across a real update is checked only on a real Mac; CI runners cannot change Privacy & Security.
