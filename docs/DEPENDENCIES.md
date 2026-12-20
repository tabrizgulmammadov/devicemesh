# Dependency and license inventory

Status: Phase 1. The "In use" table lists what is in a `Cargo.toml` now. The other tables are planned.
`cargo deny check` (cargo-deny 0.22.3) on 2026-12-08: advisories, bans and sources ok; licenses FAILED on one crate, `webpki-roots` 1.0.12 (`CDLA-Permissive-2.0`), a required dependency of iroh. ADR 0012 (Accepted 2026-12-09) allows it for this crate only; `deny.toml` has the exception.

## In use (2026-12-04)

| Crate | Version | License | Used by | Why |
|-------|---------|---------|---------|-----|
| ed25519-dalek | 3.0.0 | BSD-3-Clause | protocol | Envelope signatures |
| serde, serde_json | 1.0.229, 1.0.157 | MIT OR Apache-2.0 | all | Message bodies, state files |
| base64 | 0.23.1 | MIT OR Apache-2.0 | protocol; bot tests (Mini App snapshot) | base64url text for keys, bodies, pairing code |
| getrandom | 0.4.3 | MIT OR Apache-2.0 | protocol | OS random bytes for keys, secrets, nonces |
| hmac, sha2 | 0.13.0, 0.11.3 | MIT OR Apache-2.0 | protocol; sha2 also bot | Pairing MAC (HMAC-SHA256), key fingerprint, hash of the `/start` token |
| thiserror | 2.0.21 | MIT OR Apache-2.0 | protocol | Error type |
| uuid | 1.29.3 (v4, v7, serde) | MIT OR Apache-2.0 | protocol | `DeviceId`, `CommandId`, `EventId` |
| toml | 1.2.3 | MIT OR Apache-2.0 | agent, bot | `config.toml` |
| lettre | 0.11.26, no default features; `smtp-transport`, `builder`, `rustls`, `aws-lc-rs`, `rustls-native-certs` | MIT | agent | SMTP send with TLS. Roots from the OS certificate store. |
| reqwest | 0.13.5, no default features; `rustls-no-provider`, `json` | MIT OR Apache-2.0 | bot, agent (`rustls-no-provider` only) | Bot: Telegram Bot API over HTTPS (ADR 0009). Agent: release file download from the public release repository (ADR 0024), HTTPS only, also after a redirect. Certificates checked by `rustls-platform-verifier` (OS verifier). Already in the tree through the bot. |
| rustls | 0.23.48, no default features; `aws_lc_rs`, `std` | Apache-2.0 OR ISC OR MIT | bot, agent | Crypto provider for reqwest. |
| windows-services | 0.101.0 (2026-11-30), Windows only; brings `windows-link` 0.101.0 | MIT OR Apache-2.0 | agent, bot | SCM protocol for `devicemesh-agent service` and `devicemesh-bot service` (ADR 0016). Microsoft `windows-rs` repository, one dependency, about 350 lines. |
| tokio | 1.54.1; bot: `rt`, `macros`, `time`, `net`, `sync`; agent: `rt`, `rt-multi-thread`, `macros`, `time`, `sync`, `signal` (clean stop on SIGTERM or Ctrl+C; `signal-hook-registry` was already in the tree); agent tests: `test-util` (paused time) | MIT | agent, bot | Async runtime: bot polling loop, IMAP, dials; agent iroh listener. |
| iroh | 1.6.0, no default features; agent: `portmapper`, `tls-aws-lc-rs`; bot: `tls-aws-lc-rs` | MIT OR Apache-2.0 | agent, bot | QUIC connection bot to agent, relay off unless the owner sets `relay_url` (ADR 0003). `presets::Minimal`: no address lookup service. Pulls `webpki-roots` (`CDLA-Permissive-2.0`, ADR 0012) through `iroh-relay`. |
| aws-lc-rs | 1.20.0 (through rustls, iroh, lettre) | ISC AND (Apache-2.0 OR ISC) | agent, bot | TLS crypto (ADR 0020). Pulls `aws-lc-sys` 0.48.0 (C code, license in ADR 0020) and, at build time, `cmake`, `dunce`, `jobserver`, `pkg-config`. |
| sysinfo | 0.40.5, no default features; `system` | MIT | agent | Uptime, boot time, OS version for `status` and `uptime`. Boot marker on Windows and macOS for restart and shutdown recovery (ADR 0006). |
| netdev | 0.48.1, no default features | MIT | agent | Interface names, Windows friendly names and descriptions, to tell VPN addresses apart (docs/NETWORKING.md). Already in the tree through iroh (`netwatch`), which hides the Windows friendly name. |
| n0-watcher | 1.0.1, dev-dependency | MIT OR Apache-2.0 | agent tests | `Watchable` drives the address debounce test. Already in the tree through iroh. |
| devicemesh-agent | path, dev-dependency | workspace | bot tests | End-to-end test of the bot dialer against a real agent node. Never in the bot binary. |
| iroh-relay | 1.6.0, dev-dependency, no default features; `server` | MIT OR Apache-2.0 | bot tests | A local relay server for the opt-in relay test. Already in the tree through iroh; the `server` feature adds 47 crates (`clap`, `rcgen`, `tokio-rustls-acme` and others) to the lock file, test builds only. Never in a binary. |
| minisign-verify | 0.3.2 (2026-12-10), no dependencies | MIT | release (agent, update helper and bot, ADR 0024) | `serde` is an optional feature of `devicemesh-release`: `Version` travels as `X.Y.Z` in the protocol `Update` command. Checks release signatures: SLH-DSA (minisign 2 default) and Ed25519. By the minisign author. |
| async-imap | 0.12.0, no default features; `runtime-tokio` | MIT OR Apache-2.0 | bot | IMAP read (ADR 0005). Transitive: `imap-proto`, `nom`, `chrono`, `thiserror` 1. |
| tokio-rustls | 0.26.6, no default features | MIT OR Apache-2.0 | bot | TLS for IMAP (implicit TLS, port 993). Already in the tree through reqwest. |
| rustls-platform-verifier | 0.7.1 | MIT OR Apache-2.0 | bot | OS certificate check for IMAP. Already in the tree through reqwest. |
| futures-util | 0.3.34, no default features | MIT OR Apache-2.0 | bot | Collect the async-imap result streams. Already in the tree. |
| hyper, hyper-util, http-body-util | 1.13.0 (`server`, `http1`), 0.1.21 (`tokio`), 0.1.5 | MIT | bot | Live Mini App endpoint on loopback (ADR 0021): HTTP/1.1 server, header timeout, body size limit. All three were already in the tree through reqwest and iroh, so `Cargo.lock` gets no new package (checked 2026-12-13). |
| argon2 | 0.6.0, no default features; `alloc` | MIT OR Apache-2.0 | bot | Key from the backup passphrase, Argon2id (ADR 0022). New in `Cargo.lock` with `blake2` 0.11.0, `password-hash` 0.6.1, `phc` 0.6.1 (RustCrypto, MIT OR Apache-2.0). Released 2026-08-27 (crates.io, read 2026-12-13). |
| zeroize | 1.9.2 | Apache-2.0 OR MIT | protocol, agent, bot | Zeroes secret key material in memory when it goes away: the secret files' keys, token and mail password, the pairing secret, the sealed-mail and backup keys (audit N2). Already in `Cargo.lock` through `ed25519-dalek` and RustCrypto; `aes-gcm` gets its `zeroize` feature too. No new package. |
| aes-gcm, curve25519-dalek (protocol) | 0.10.3 (`aes`, `alloc`, `zeroize`), 5.1.0 (no default features) | MIT OR Apache-2.0, BSD-3-Clause | protocol | Event mail sealed to the controller key: X25519 and AES-256-GCM (ADR 0023). Both already in `Cargo.lock` through iroh and `ed25519-dalek`; no new package. |
| aes-gcm, getrandom (bot) | 0.10.3 (`aes`, `alloc`, `zeroize`), 0.4.3 | MIT OR Apache-2.0 | bot | Backup encryption, AES-256-GCM with a random salt and nonce (ADR 0022). Both already in the tree through iroh and the protocol crate. |
| hmac (bot), form_urlencoded | 0.13.0, 1.2.3 | MIT OR Apache-2.0 | bot | Telegram `initData` check (ADR 0021): HMAC-SHA256 with a constant-time compare, URL decoding of the fields. Both already in the tree. |
| eframe | 0.38.0 (2026-12-01), no default features; `glow`, `x11`, `wayland`, `system_fonts` | MIT OR Apache-2.0 | viewer | Window of `devicemesh-view` (ADR 0026). `glow` and winit load OpenGL, X11 and Wayland at run time, so the build needs no system packages; at run time Linux needs `libxkbcommon-x11` (X11) or `libwayland-client` (Wayland), OpenGL and fontconfig. Not used: `default_fonts` (OFL-1.1 and Ubuntu font licenses; text uses the OS fonts through `egui_system_font_provider` and `fontique`, fontconfig loaded at run time), `clipboard` (`clipboard-win` is BSL-1.0 on Windows; the viewer runs `clip.exe`/PowerShell, `pbcopy`/`pbpaste` or `wl-copy`/`xclip`/`xsel`), `wgpu`, `accesskit`. About 116 new crates on Linux, 81 on Windows, 91 on macOS (`cargo tree`, 2026-12-14). |
| winit | 0.30.13 (2026-03-02), no default features; `wayland-dlopen`, `wayland-csd-adwaita` | Apache-2.0 | viewer | Already in the tree through eframe. Direct only to load Wayland at run time and draw the window frame on Wayland. |
| zstd | 0.14.5 (2026-11-24), no default features | BSD-3-Clause | viewer | Unpacks the screen tiles (ADR 0026, Decision 7). Builds the bundled C library with `cc`; no system package. Output size is fixed to the tile size. |
| zstd (helper) | 0.14.5 (2026-11-24), no default features | BSD-3-Clause | desktop helper | Packs the changed tiles, level 1 (ADR 0026, Decision 7). Same crate and build as the viewer. |
| jpeg-encoder | 0.7.1, no default features; `std` | (MIT OR Apache-2.0) AND IJG | bot | JPEG patches of the screen for the Mini App (ADR 0031, ADR 0033). Pure Rust, no dependencies, no unsafe code without `simd`. IJG allowed for this crate only; the acknowledgment is in README.md. |
| x11rb | 0.13.2 (2025-08-29, crates.io read 2026-12-14); `damage`, `randr`, `xfixes`, `xtest` | MIT OR Apache-2.0 | desktop helper, Linux only | X11 in Rust: monitors (RandR 1.5), capture (`GetImage`) of what DAMAGE reports changed (2026-12-15; features of the same crate, no new crate), input (XTEST) over one connection. No C library: the Linux helper links only `libc` and `libgcc_s` (`readelf`). Already in the main lock file through winit (viewer). |
| xcap | 0.10.1 (2026-12-12) | Apache-2.0 | desktop helper, Windows and macOS only | Monitors and capture (ADR 0026). On Linux it would need PipeWire, Wayland and GBM, so the helper does not use it there. Its Linux dependencies bring `target-lexicon` 0.13.5 (`Apache-2.0 WITH LLVM-exception`, build time) into the `cargo deny` graph for every target, so the helper keeps its own lock file until `deny.toml` has an exception for that crate. |
| enigo | 0.6.1 (2025-08-28), no default features | MIT | desktop helper, Windows and macOS only | Mouse and keys. On Linux it links `libxkbcommon`, which the CI image does not have, so the helper uses XTEST there. |
| ashpd | 0.14.3 (2026-11-21, crates.io read 2026-12-15), optional, Linux only; no default features; `tokio`, `screencast`, `remote_desktop` | MIT | `devicemesh-desktop-wayland` (feature `wayland`) | ScreenCast and RemoteDesktop portals over D-Bus (`zbus`), `register_host_app` (ADR 0028, Decisions 2 and 5); its `zbus` also reads logind's `LockedHint` on the system bus (Decision 6). Already in `Cargo.lock` through `xcap`; the feature adds only the `tokio` edges of `ashpd` and `zbus`. Not in the default helper. |
| pipewire | 0.10.1 (2026-08-19, crates.io read 2026-12-15), optional, Linux only | MIT | `devicemesh-desktop-wayland` (feature `wayland`) | Frames of the granted streams in shared memory (ADR 0028, Decision 3). `pipewire-sys` runs `bindgen` (needs libclang) and `system-deps` on `libpipewire-0.3`, so building the feature needs `libpipewire-0.3-dev` and `libclang-dev` (CI installs them on Ubuntu), and the program links `libpipewire-0.3.so.0` (`readelf`). Already in `Cargo.lock` through `xcap`. The default helper build stays without it: it links only `libc`, `libm` and `libgcc_s` (`readelf`, 2026-12-15). With the feature the helper has 232 crates on Linux instead of 185 (`cargo tree -e normal,build`, 2026-12-15). |
| reis | 0.7.1 (2026-07-30, crates.io read 2026-12-15), optional, Linux only; pinned `=0.7.1`; no default features; `tokio` | MIT | `devicemesh-desktop-wayland` (feature `wayland`) | libei's protocol in pure Rust (`forbid(unsafe_code)`, no C library) for input through the RemoteDesktop portal's `ConnectToEIS` (ADR 0028, Plan step 7), used only with `DEVICEMESH_WAYLAND_INPUT=eis` on a version 2 portal; `Notify*` stays the default. Pinned because its API changes between minor versions. New in `Cargo.lock` with it: `enumflags2` and `enumflags2_derive` 0.7.12 (MIT OR Apache-2.0); its `rustix`, `futures-util`, `log` and `tokio` were there. With the feature the helper has 235 crates on Linux instead of 232 (`cargo tree -e normal,build`, 2026-12-15). `cargo deny check` passes with no new exception. Not in the default helper. |
| rustix | 1.1.6 (already in `Cargo.lock` through `reis` and others), optional, Linux only; no default features; `std`, `time` | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | `devicemesh-desktop-wayland` (feature `wayland`) | `CLOCK_MONOTONIC` for the time of each EIS frame (libei's event time), without `unsafe`. Adds no package. |
| openh264, openh264-sys2 | 0.9.10 (crates.io read 2026-12-19), Linux only; no default features; `libloading` | BSD-2-Clause | desktop helper, Linux only (X11 and Wayland) | H.264 with Cisco's OpenH264 binary, loaded at run time from `/usr/lib/devicemesh/libopenh264.so.8` (ADR 0036). Without the `source` feature nothing of OpenH264 is built or linked. `from_blob_path` loads a file only when its SHA-256 is one of Cisco's binaries. The crates' FFI is their own `unsafe` code; the helper keeps `unsafe_code = "forbid"`. New in `Cargo.lock`: `openh264`, `openh264-sys2`, `wide` 1.8.0 (Zlib OR Apache-2.0 OR MIT) and `sha2` 0.10.9 with `digest` and `block-buffer` 0.10 (MIT OR Apache-2.0; a second version beside 0.11, which `deny.toml` only warns about); `libloading` and `bytemuck` were there. `cargo deny check` passes with no new exception. |
| iroh, tokio, serde (viewer) | 1.6.0 (`tls-aws-lc-rs`), 1.54.1, 1.0.229 | as above | viewer | Viewer endpoint with its own key and `presets::Minimal`, the async runtime of the session, the `secret` file. Already in the tree. |
| devicemesh-agent, devicemesh-bot | path, dev-dependencies | workspace | viewer tests | End-to-end test of the viewer against a real agent, with the grant sent by the bot dialer. Never in the viewer binary. |
| eframe (helper) | 0.38.0 (2026-12-01, crates.io read 2026-12-14), no default features; `glow`, `x11`, `system_fonts` | MIT OR Apache-2.0 | desktop helper | Consent dialog and session indicator windows (ADR 0026, Decision 6). The same crate as the viewer, so `Cargo.lock` gets no new package (only the helper's dependency line). No `wayland`: the Linux helper uses X11. The Linux build needs no system package (`PKG_CONFIG_LIBDIR=/nonexistent` clean build, 2026-12-14) and the binary links only `libc`, `libm` and `libgcc_s` (`readelf`); at run time Linux needs `libxkbcommon-x11`, OpenGL and fontconfig, which desktops have. |
| eframe `wgpu_no_default_features`, wgpu | eframe 0.38.0, wgpu 30.0.2 (crates.io read 2026-12-15), wgpu with only `dx12` | MIT OR Apache-2.0 | desktop helper and viewer, Windows only | Windows draws the windows with wgpu on Direct3D 12 instead of `glow`: without a GPU driver Windows offers only OpenGL 1.1, and Direct3D 12 falls back to WARP, which draws on the CPU (#184). Only the `dx12` backend is built. `cargo deny check` passes (2026-12-15). Linux and macOS keep `glow`. |
| objc2, objc2-foundation (macurl) | 0.6.5, 0.3.2 (crates.io read 2026-12-14), macOS only; `objc2` default features, `objc2-foundation` no default features, `std`, `NSAppleEventDescriptor`, `NSAppleEventManager`, `NSNotification`, `NSString` | MIT | `crates/macurl` | macOS FFI of the viewer (ADR 0026 step 7): the Apple Event handler for opened `devicemesh-view://` links. Both already in `Cargo.lock` through eframe, arboard and glutin, so the lock file gets only the new workspace crate. `setEventHandler:…` and `paramDescriptorForKeyword:` are sent with `msg_send!`, because their typed bindings need the feature `objc2-core-services`, which would add a crate. |
| objc2-core-graphics (helper) | 0.3.2 (crates.io read 2026-12-14), macOS only; no default features; `std`, `CGDataProvider`, `CGDirectDisplay`, `CGImage`, `CGWindow` | Zlib OR Apache-2.0 OR MIT | desktop helper | Video frames at 1x on a Retina screen (`CGWindowListCreateImage` with `NominalResolution`), safe bindings. Already in `Cargo.lock` through `xcap` with these features, so no new crate. |
| windows-sys, tokio (winsession) | 0.61.2 (2025-10-06, crates.io read 2026-12-14), Windows only; features `Win32_Foundation`, `Win32_Security`, `Win32_Security_Authorization`, `Win32_System_Pipes`, `Win32_System_RemoteDesktop`, `Win32_System_Threading`; tokio 1.54.1 `net` | MIT OR Apache-2.0, MIT | `crates/winsession` | Windows FFI of ADR 0027 Decision 4: pipe with an access list, sessions, start in a session. Both already in `Cargo.lock` (windows-sys 0.61.2 through tokio, mio and others), so the lock file gets only the new workspace crate. Bindings only (`windows-link`), no code of its own. |

lettre transitive licenses: `quoted_printable` 0.5.2 is `0BSD` (BSD family, allowed in `deny.toml`). `rustls-platform-verifier` 0.7.1 depends on `webpki-root-certs` (`CDLA-Permissive-2.0`) only for `wasm32` (its `Cargo.toml`). `deny.toml` now checks only the shipped targets, so it passes. The earlier rejection for lettre was based on the all-targets check.
TLS provider: `aws-lc-rs` in rustls, iroh and lettre (ADR 0020, 2026-12-13). `ring` was deprecated in rustls 0.23.48 because it has no post-quantum key exchange. `aws-lc-rs` 1.20.0 and `aws-lc-sys` 0.48.0 add about 2.2 MB per binary and need a C compiler. `ring` stays only in test builds, through the `iroh-relay` `server` dev-dependency.
Release build of `devicemesh-bot.exe`: 10.3 MB on Windows GNU with IMAP (not stripped, 2026-12-04).
Release build of `devicemesh-agent.exe` with lettre: 7.1 MB on Windows GNU (not stripped, 2026-12-04).

CRC32 for journal lines is own code in `crates/store` (about 15 lines), so no crate.
`crates/store` is a workspace library for atomic files and the journal (ADR 0008). Both applications use it.
`crates/framing` is a workspace library for the length-prefixed bodies of the desktop connection and the helper pipe (ADR 0026, ADR 0027), with one size limit per kind of stream. The agent, the desktop helper and `crates/viewer-session` use it; it needs only `tokio` `io-util`, which all three had already.
Data read on 2026-12-04 from `https://crates.io/api/v1/crates/<name>` unless a row says otherwise.
Before you add a crate, check it again. Versions change.

ADR 0026 spike (`spikes/desktop-capture`, outside the workspace, 2026-12-14): `xcap` 0.10.1 (Apache-2.0, 2026-12-12), `enigo` 0.6.1 (MIT, 2025-08-28), `zstd` 0.14.5 (BSD-3-Clause, 2026-11-24), read from crates.io on 2026-12-14. Not in any binary yet. `xcap` brings about 100 crates and needs Wayland, PipeWire and GBM development packages on Linux; build-time `target-lexicon` is `Apache-2.0 WITH LLVM-exception`. Rows go into the tables when the helper uses them (step 4).

ADR 0028 spike (`spikes/desktop-capture`, Linux only, 2026-12-15): `ashpd` 0.14.3 (MIT) and `pipewire` 0.10.1 (MIT), versions and licenses as in ADR 0028. Both were already in the spike's lock file through `xcap`, so it gains no package. The spike uses ashpd's `async-io` feature, because `xcap` turns it on and ashpd refuses it together with `tokio`. The Wayland program uses them since ADR 0028 step 2 (rows above), with `tokio` instead of `async-io`, because the Linux helper has no `xcap`. `cargo deny check` passes with no new exception (2026-12-15).

ADR 0026 helper (`apps/desktop-helper`, 2026-12-14): `cargo deny check licenses bans sources` failed only on `target-lexicon` 0.13.5 (`Apache-2.0 WITH LLVM-exception`), through `xcap` → `pipewire`/`libspa` → `system-deps` → `cfg-expr`. cargo-deny keeps a target-only edge when it matches any listed target, so `xcap`'s Linux dependencies count although the helper uses `xcap` only on Windows and macOS. The owner allowed it on 2026-12-14, so `deny.toml` has the exception `crate = "target-lexicon" allow = ["Apache-2.0 WITH LLVM-exception"]` and the helper is a workspace member with the root `Cargo.lock`. Crates in the helper's tree (`cargo tree -e normal,build`): about 90 on Linux, 134 on Windows, 133 on macOS. Bans: 19 crates with two versions (warnings), most of them `windows-*` 0.61 (enigo) next to 0.62 (xcap).

ADR 0026 viewer (`apps/viewer`, 2026-12-14): `cargo deny check licenses bans sources` passes with no new exception. Bans: 10 more crates with two versions (warnings): `bitflags`, `block2`, `core-foundation`, `linux-raw-sys`, `miniz_oxide`, `objc2`, `objc2-app-kit`, `objc2-foundation`, `quick-xml`, `rustix`. The new build scripts with `pkg-config` do not need it here: `wayland-sys` and `yeslogic-fontconfig-sys` load the library at run time, `zstd-sys` builds its bundled copy, and `x11-dl` goes on when no `.pc` file is found. The Linux binary links only `libc`, `libm` and `libgcc_s` (`readelf`), so CI needs no new package. If the owner accepts BSL-1.0 in an ADR, eframe's own clipboard can replace the OS tools.

ADR 0026 consent and indicator (`apps/desktop-helper`, 2026-12-14): the windows use `eframe` 0.38.0, already in the tree through the viewer, so `cargo deny check` and `Cargo.lock` see no new crate. Checked and not used: `tray-icon` 0.28.0 (MIT OR Apache-2.0, 2026-12-03) for a tray or menu bar icon; on Linux it needs `libappindicator` (GTK) or `ksni`, and its menus (`muda`) need GTK, so CI on Linux would need `libgtk-3-dev`, `libayatana-appindicator3-dev` and `libxdo-dev`. `rfd` 0.18.0 (MIT, 2026-11-07) for the dialog; on Linux it needs GTK (`gtk-sys`) or the XDG portal, and it cannot close a dialog when the 30 s run out. Neither is needed for the window with Stop.

## Runtime dependencies

Maintenance: "active" means a release or a push in the last 3 months on 2026-12-04. Platforms: "all" means Windows, Linux and macOS, from the crate docs; not tested by this project.

| Crate | Purpose | Used by | Version, date | License | Repository | Platforms | Maintenance | Security notes and limits |
|-------|---------|---------|---------------|---------|------------|-----------|-------------|---------------------------|
| iroh | QUIC P2P, NAT traversal, port mapping | agent, bot | 1.6.0, 2026-12-02 | MIT OR Apache-2.0 | github.com/n0-computer/iroh | all (desktop list not verified) | active | Stable wire and API in 1.x. Relay off in our config (ADR 0003). Hole punching needs a relay. |
| tokio | Async runtime | agent, bot | 1.54.1, 2026-10-21 | MIT | github.com/tokio-rs/tokio | all | active | Needs ≥ 1.54.1 (RUSTSEC-2026-0384 in 1.54.0). iroh needs it anyway. |
| ed25519-dalek | Envelope signatures | protocol | 3.0.0, 2026-07-06 | BSD-3-Clause | github.com/dalek-cryptography/curve25519-dalek | all | active | New major version. Drop it if iroh's key type can sign directly. |
| serde | Serialization | all | 1.0.229, 2026-07-18 | MIT OR Apache-2.0 | github.com/serde-rs/serde | all | active | |
| serde_json | Message bodies, state files | all | 1.0.157 (date not verified); 1.0.154 had RUSTSEC-2026-0649, -0650, -0659 | MIT OR Apache-2.0 | github.com/serde-rs/json | all | active | Set size limits before parsing input. |
| toml | Config files | agent, bot | 1.2.3, 2026-11-25 | MIT OR Apache-2.0 | github.com/toml-rs/toml | all | active | |
| lettre | SMTP submission | agent | 0.11.25, 2026-12-02 | MIT | github.com/lettre/lettre | all | active | Needs ≥ 0.11.24: six advisories fixed 2026-11-17 (STARTTLS and SMTP command injection). Use the rustls backend. |
| async-imap | IMAP client | bot | 0.12.0, 2026-09-30 | MIT OR Apache-2.0 | github.com/chatmail/async-imap | all | active | Pre-1.0 API. Crate metadata links an old repository URL. |
| mail-parser (not used, 2026-12-04: the bot finds the armored envelope in the raw message) | Parse fetched mail | bot | 1.0.4, 2026-12-03 | Apache-2.0 OR MIT | github.com/stalwartlabs/mail-parser | all | active | Parses untrusted input: fuzz our wrapper. |
| reqwest | Telegram Bot API over HTTPS | bot | 0.13.5, 2026-09-08 | MIT OR Apache-2.0 | github.com/seanmonstar/reqwest | all | active | Use rustls, no native TLS. |
| rustls | TLS (through lettre, reqwest, iroh) | all | 0.23.48, 2026-12-03 | Apache-2.0 OR ISC OR MIT | github.com/rustls/rustls | all | active | Needs ≥ 0.23.46 (five advisories in 2026). |
| windows-service (not used, 2026-12-08: replaced by `windows-services`, ADR 0016) | Windows service life cycle | agent, bot | 0.8.1, 2026-05-08 | MIT OR Apache-2.0 | github.com/mullvad/windows-service-rs | Windows | active (push 2026-11-27) | Its `define_windows_service!` macro expands `unsafe` in the calling crate. |
| tracing | Logs | all | 0.1.44, 2025-12-18 | MIT | github.com/tokio-rs/tracing | all | active repo, last release about 1 year old | Never log secrets (SECURITY.md). |

## Not yet chosen (Phase 1 decision)

| Need | Candidates | Note |
|------|-----------|------|
| Windows APIs (DPAPI, ACL) | `windows` or `windows-sys` crate | Not researched. Shutdown uses `shutdown.exe`, no crate (ADR 0015). |
| Linux logind D-Bus | `zbus` crate, or call `systemctl reboot` | Not researched. `systemctl` keeps the dependency list shorter but starts a process. |
| STUN client | Small own code (one binding request, RFC 8489), or a crate | Not researched. |
| Uptime, OS name | Direct OS calls, or `sysinfo` 0.40.5 (MIT) | `sysinfo` is large for two values. |
| Network change | `netwatch` 0.20.3 (MIT OR Apache-2.0) | iroh already depends on it. |

## Rejected

| Crate | Reason |
|-------|--------|
| teloxide 0.17.0 | No release since 2025-07-11. Large for six API methods. |
| frankenstein 0.54.0 | WTFPL license. |
| imap 2.4.1 | Last stable release 2021-01-13. |
| keyring 4.2.0 | Needs a D-Bus Secret Service on Linux. Headless servers do not have one. The keyutils store does not survive a reboot. |
| rusqlite, redb | No need for a database (ADR 0008). |
| libp2p 0.57.1 | ADR 0003. |
| snow 0.10.3 | No need: iroh gives the encrypted channel. |

## Development and release tools

| Tool | Version, date | License | Use |
|------|---------------|---------|-----|
| cargo-deny | 0.22.3, 2026-12-03 | MIT OR Apache-2.0 | Licenses, advisories, sources |
| cargo-audit | 0.23.0, 2026-11-10 | Apache-2.0 OR MIT | RustSec advisories |
| cargo-zigbuild | not checked | not checked | Optional local cross builds |
| minisign | 2.0.1, 2026-12-08 | ISC | CI only (ADR 0010, ADR 0017): the `sign` job of the release workflow signs each package and `SHA256SUMS`; the `publish` job checks them again. Linux x86_64 binary, SHA-256 pinned in the workflow. Not shipped. |
| cargo-about | 0.9.3, 2026-10-26 | Apache-2.0 (GitHub license detection) | CI only (ADR 0012 point 2): `THIRD_PARTY_LICENSES.txt` from `scripts/package/about.toml` and `third-party.hbs`. Installed with `cargo install --locked`. Not shipped. |
| nFPM | v2.49.0, 2026-11-12 | MIT | CI only (ADR 0017): `.github/workflows/release.yml` builds Linux `.deb` and `.rpm` from `scripts/package/linux/nfpm.yaml`. Version and SHA-256 pinned in the workflow. Not shipped. |
| cargo-cyclonedx | 0.5.10, 2026-11-06 | Apache-2.0 (crates.io) | CI only: the `prepare` job of the release workflow writes a CycloneDX 1.5 SBOM per program (`devicemesh-agent-X.Y.Z.cdx.json`, `devicemesh-desktop-…`, `devicemesh-view-…`, `devicemesh-bot-…`), signed and published with the packages. Built with `cargo install --locked` from the crates.io crate, whose SHA-256 is pinned in the workflow. Not shipped in a package. |
| NSIS | 3.13, 2026-09-27 | zlib/libpng; bzip2 module bzip2; LZMA module CPL-1.0 with linking exception | CI only (ADR 0017): Windows setup `.exe` from `scripts/package/windows/installer.nsi`, `SetCompressor zlib`. NSIS publishes no SHA-256: the workflow pins the hash of the 2026-12-09 download (trust on first use). Not shipped. |
| pkgbuild, productbuild | Apple tools on the macOS runner, version not checked | Apple | CI only (ADR 0017): macOS `.pkg` per architecture. |

Not used: cargo-dist 0.34.0 (MIT OR Apache-2.0). Its installers cannot run custom install logic, its `.pkg` has no scripts and its MSI uses WiX v3 (ADR 0017). WiX v7.0.1 (MS-RL), cargo-wix 0.3.9, Inno Setup 7.1.1, cargo-deb 3.8.0 and cargo-generate-rpm 0.21.1: not chosen, reasons in ADR 0017.

## Transitive dependencies

`cargo deny check` checks all of them in CI (`.github/workflows/ci.yml`). Known duplicate: `syn` 2 (through curve25519-dalek) and `syn` 3 (through serde). Warning only.
