# Release key

The owner makes the release key once, on their own computer (ADR 0010, ADR 0017). Only two copies of the private key exist: the CI secret `MINISIGN_KEY` and one offline backup. The public key goes into `docs/minisign.pub`, and the agent build carries it.

Use minisign 2. Its `minisign -G` makes a post-quantum SLH-DSA key, and the release workflow signs with minisign 2.0.1. Minisign 0.x makes an Ed25519 key. The agent accepts both, but a 0.x tool cannot check SLH-DSA signatures.

The steps are the same on each OS:

1. Install minisign 2.
2. Make the key pair with no password, because CI signs without a prompt.
3. Send the content of `minisign.pub`. It goes into `docs/minisign.pub` and the README of `devicemesh-releases`.
4. Save the whole content of `minisign.key` as the secret `MINISIGN_KEY` of the source repository `devicemesh`.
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
   Get-Content minisign.key -Raw | gh secret set MINISIGN_KEY --repo tabrizgulmammadov/devicemesh
   ```

   Without the GitHub CLI: open `minisign.key` in Notepad and copy all of it. On GitHub, open the repository, Settings, Secrets and variables, Actions, New repository secret. Name `MINISIGN_KEY`, paste, Add secret. Then clear the clipboard history: press Win+V and choose Clear all.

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
   gh secret set MINISIGN_KEY --repo tabrizgulmammadov/devicemesh < minisign.key
   ```

   Without the GitHub CLI, use the browser as on Windows.

5. Copy `minisign.key` to an encrypted USB drive, then `rm ~/devicemesh-key/minisign.key`.

## macOS

1. `brew install minisign`, then `minisign -v`. If the version does not start with `2.`, use the macOS build of the 2.0.1 release on GitHub.
2. to 5. As on Linux, from step 2.

## If the key is lost or leaked

Make a new key pair, replace `MINISIGN_KEY` and `docs/minisign.pub`, and release a new version. Agents built with the old public key do not accept files signed with the new key, so install the new version on each device by hand once.
