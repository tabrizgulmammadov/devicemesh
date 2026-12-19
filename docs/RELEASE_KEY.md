# Release key

The owner makes the release key once, on their own computer (ADR 0010, ADR 0017). Only two copies of the private key exist: the CI secret `MINISIGN_KEY` of the environment `release` (below) and one offline backup. The public key goes into `docs/minisign.pub`, and the agent build carries it.

Use minisign 2. Its `minisign -G` makes a post-quantum SLH-DSA key, and the release workflow signs with minisign 2.0.1. Minisign 0.x makes an Ed25519 key. The agent accepts both, but a 0.x tool cannot check SLH-DSA signatures.

The steps are the same on each OS:

1. Install minisign 2.
2. Make the key pair with no password, because CI signs without a prompt.
3. Send the content of `minisign.pub`. It goes into `docs/minisign.pub` and the README of `devicemesh-releases`.
4. Save the whole content of `minisign.key` as the secret `MINISIGN_KEY` of the environment `release` in the source repository `devicemesh` ([Environment](#environment-release)).
5. Keep one backup of `minisign.key` offline. Never commit it, never paste it in a chat, never send it to anyone.

## Windows (PowerShell)

1. Install, then open a new PowerShell window so that `minisign` is on the path:

   ```powershell
   winget install jedisct1.minisign
   minisign -v
   ```

   Check: the version starts with `2.`.

2. Make the key pair in a new folder:

   ```powershell
   mkdir $HOME\devicemesh-key
   cd $HOME\devicemesh-key
   minisign -G -W -p minisign.pub -s minisign.key
   ```

3. Show the public key and send both lines:

   ```powershell
   Get-Content minisign.pub
   ```

4. Save the secret. With the GitHub CLI, the key does not pass through the clipboard:

   ```powershell
   Get-Content minisign.key -Raw | gh secret set MINISIGN_KEY --env release --repo tabrizgulmammadov/devicemesh
   ```

   Without the GitHub CLI: open `minisign.key` in Notepad and copy all of it. On GitHub, open the repository, Settings, Environments, `release`, Environment secrets, Add environment secret. Name `MINISIGN_KEY`, paste, Add secret. Then clear the clipboard history: press Win+V and choose Clear all.

5. Copy `minisign.key` to an encrypted USB drive (for example BitLocker To Go). Then remove the copy on the computer:

   ```powershell
   Remove-Item $HOME\devicemesh-key\minisign.key
   ```

## Linux

Distribution packages are often minisign 0.x (Debian has 0.12). Use the official 2.0.1 build, with the same checksum as the release workflow. These commands are for x86_64:

1. Install:

   ```sh
   cd "$(mktemp -d)"
   curl -fsSLo minisign.tar.gz https://github.com/jedisct1/minisign/releases/download/2.0.1/minisign-2.0.1-linux.tar.gz
   echo "a6e6f0eb5affcd13b730fcd04acc0537c9260ef03eee0b510af2c35255c4273d  minisign.tar.gz" | sha256sum -c -
   tar -xzf minisign.tar.gz
   sudo install -m 0755 minisign-linux/x86_64/minisign /usr/local/bin/minisign
   minisign -v
   ```

   Check: `sha256sum` prints `OK`, and the version starts with `2.`.

2. Make the key pair in a folder only you can read:

   ```sh
   umask 077
   mkdir -p ~/devicemesh-key && cd ~/devicemesh-key
   minisign -G -W -p minisign.pub -s minisign.key
   ```

3. Show the public key and send both lines: `cat minisign.pub`.

4. Save the secret with the GitHub CLI:

   ```sh
   gh secret set MINISIGN_KEY --env release --repo tabrizgulmammadov/devicemesh < minisign.key
   ```

   Without the GitHub CLI, use the browser as on Windows.

5. Copy `minisign.key` to an encrypted USB drive, then `rm ~/devicemesh-key/minisign.key`.

## macOS

1. `brew install minisign`, then `minisign -v`. If the version does not start with `2.`, use the macOS build of the 2.0.1 release on GitHub.
2. to 5. As on Linux, from step 2.

## If the key is lost or leaked

Make a new key pair, replace `MINISIGN_KEY` in the environment `release` and `docs/minisign.pub`, and release a new version. Agents built with the old public key do not accept files signed with the new key, so install the new version on each device by hand once.

## Environment `release`

**Owner decision, 2026-12-19:** `MINISIGN_KEY` stays a repository secret. The offline backup of `minisign.key` cannot be found, and a secret cannot be read back from GitHub, so step 4 below is not possible without a new key. A new key would stop every installed agent and bot from accepting updates, because they trust only `docs/minisign.pub`. Do not delete the repository secret `MINISIGN_KEY`: without it no release can be signed. The release jobs still run in the environment `release`, and the `ci-gate` job still stops a release whose `ci` run failed. `RELEASES_TOKEN` can still be replaced by a new fine-grained token in the environment (step 5). A move to a new key needs a release that trusts both keys first; that needs an ADR.

The release workflow reads the two release secrets, `MINISIGN_KEY` and `RELEASES_TOKEN`, only in its jobs `sign` (in a publishing run) and `publish`, and both jobs name the GitHub environment `release`. A pull request's jobs never name it. Until the owner moves the secrets, they are still repository secrets, which any workflow job of the repository can read; after the move, only a job of the environment `release`, on `main` or a `v*` tag, can. GitHub creates the environment by itself at the first publishing run that names it, with no rules; the steps below set its rules. GitHub labels are from GitHub's documentation, not verified on your account.

1. **Create it.** Open https://github.com/tabrizgulmammadov/devicemesh/settings/environments (Settings, Environments). If `release` is not listed, New environment, name `release`, Configure environment.
2. **Only `main` and release tags.** Deployment branches and tags: **Selected branches and tags**. Add a rule of type Branch, `main`. Add a rule of type Tag, `v*`. Save. A job of any other branch, a pull request included, then cannot use the environment or read its secrets.
3. **Reviewer (optional).** Required reviewers: yourself. Then every release waits in its run ("Review deployments") until you approve it, before the release key is read. Leave it off to keep releases automatic (ADR 0029); the workflow already waits for the `ci` run of the same commit to pass.
4. **Move `MINISIGN_KEY`.** Environment secrets, Add environment secret, name `MINISIGN_KEY`, the whole content of `minisign.key` from your offline backup (a secret cannot be read back from GitHub). With the GitHub CLI: `gh secret set MINISIGN_KEY --env release --repo tabrizgulmammadov/devicemesh < minisign.key`. Put the backup away again afterwards.
5. **Check and move `RELEASES_TOKEN`.** Open https://github.com/settings/personal-access-tokens (Settings, Developer settings, Personal access tokens, Fine-grained tokens) and open the token of [OWNER_STEPS.md](OWNER_STEPS.md) 2.5. It must be fine-grained (not under "Tokens (classic)"), with Repository access **Only select repositories**: `tabrizgulmammadov/devicemesh-releases` alone, Repository permissions **Contents: Read and write** and Metadata: Read-only, nothing else, and an expiration date (not "No expiration"). If any of this differs, or the token is older than you want, Regenerate it or make a new one with these settings. Then add it as the environment secret `RELEASES_TOKEN` of `release`, as in step 4 (`gh secret set RELEASES_TOKEN --env release --repo tabrizgulmammadov/devicemesh`, then paste). Note the expiry date: when it passes, the copy to `devicemesh-releases` stops with a warning, and step 5 is done again.
6. **Remove the repository secrets.** Settings, Secrets and variables, Actions, Repository secrets: delete `MINISIGN_KEY` and `RELEASES_TOKEN`. Do this after steps 4 and 5: an environment secret wins over a repository secret of the same name, so nothing breaks in between.
7. **Check.** `gh secret list --repo tabrizgulmammadov/devicemesh` lists neither name; `gh secret list --env release --repo tabrizgulmammadov/devicemesh` lists both. The next release run shows the jobs `sign` and `publish` with the environment `release`, its summary says "Published vX.Y.Z in tabrizgulmammadov/devicemesh-releases", and the environment page lists the deployment.
