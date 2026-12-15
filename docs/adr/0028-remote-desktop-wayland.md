# 0028. Remote desktop on Wayland

- Status: Accepted (2026-12-15, by the owner)
- Date: 2026-12-14
- Related: ADR 0026 (remote desktop; its Decision 6 and point 9), ADR 0027 (one helper per session, consent), ADR 0010 (supply chain), ADR 0017 (packages), threats T30, T31

## Context

The Linux helper (`apps/desktop-helper`, `x11.rs`) captures and sends input through X11 only (`x11rb`: RandR, `GetImage`, XTEST). On a Wayland session the autostart script (`scripts/package/linux/devicemesh-desktop-autostart.sh`) exits at once, so no helper runs and the agent has no target for that session. ADR 0026 point 9 lists "Wayland before the portal prompt is accepted" as a known limit. GNOME and KDE Plasma start Wayland sessions by default, so most new Linux desktops are not covered today.

What Wayland allows:

- A Wayland client cannot read other windows or send input to them. There is no XTEST and no `GetImage` of the root window.
- The shared way is the xdg-desktop-portal. `org.freedesktop.portal.ScreenCast` gives PipeWire streams of the monitors or windows that the person picks. `org.freedesktop.portal.RemoteDesktop` adds keyboard and pointer input to the same session. The portal backend of the desktop (`xdg-desktop-portal-gnome`, `-kde`, `-wlr`) shows the dialog. The calling program cannot skip it, except with a restore token (below).
- Desktops also have private interfaces (Mutter's `org.gnome.Mutter.ScreenCast` and `RemoteDesktop` D-Bus API, KWin's own). GNOME calls them private and unstable.

Facts checked on 2026-12-14. Sources are at the end; "not verified" marks what was not checked.

**Portal interfaces** (xdg-desktop-portal docs):

- RemoteDesktop is at version 2. `SelectDevices` takes `persist_mode`: 0 do not persist (default), 1 while the program runs, 2 until revoked. With 1 or 2, `Start` may return a `restore_token`. The next `SelectDevices` can pass it; if it cannot be restored, "the user will be prompted normally". A token works once; each start returns a new one.
- ScreenCast has the same `persist_mode` and `restore_token` since its version 4. For a session made by RemoteDesktop, the backend uses the values given to `SelectDevices` (the KDE change says so; the spec does not say it for ScreenCast).
- Input: `NotifyPointerMotionAbsolute(session, options, stream, x, y)` takes the PipeWire node of a stream and a position in that stream's logical size. So absolute pointer input needs a ScreenCast stream in the same session. `NotifyKeyboardKeycode` takes a key code and a state; buttons are Linux evdev codes. The spec does not say that key codes are evdev codes (not verified; libei uses evdev codes).
- `ConnectToEIS` (version 2) returns a file descriptor for libei. It may be called once per session. After it, every input must go through EIS, and the `Notify*` methods fail. The docs call EIS the recommended way.
- `clipboard_enabled` exists in version 2. Clipboard is out of scope (ADR 0026 point 8).

**Backends:**

| Backend | ScreenCast | RemoteDesktop | Restore without a prompt | EIS |
|---|---|---|---|---|
| GNOME (`xdg-desktop-portal-gnome`) | Yes | Yes | Yes since 45 ("Implement restoration of remote desktop sessions") | Yes since 45 ("communicate via an EIS socket") |
| KDE (`xdg-desktop-portal-kde`) | Yes | Yes, version 2 | Yes; restore after a reboot fixed in 6.1.1, a token given with restore unticked fixed in 6.6.6. Plasma 6.3 also lets an administrator pre-grant remote desktop: `flatpak permission-set kde-authorized remote-desktop APP_ID yes` | Portal side merged (`xdg-desktop-portal-kde!279`); the KWin version is not verified |
| wlroots (`xdg-desktop-portal-wlr`: sway, others) | Yes | No: it implements only Screenshot and ScreenCast | ScreenCast restore tokens since 0.7.0, only when the backend runs with `XDPW_PERSIST_MODE` set (0.7.1 source, see Spike results); `chooser_type = none` with `output_name` picks a monitor with no dialog | Not planned (libei tracking issue) |

Ubuntu 24.04 ships `xdg-desktop-portal` 1.18.4, `xdg-desktop-portal-gnome` 46.2, `xdg-desktop-portal-kde` 5.27.11 (Plasma 5: no restore fix, no pre-grant) and `xdg-desktop-portal-wlr` 0.7.1 (`apt-cache policy`). 1.18.4 sets RemoteDesktop version 2 and has no `org.freedesktop.host.portal.Registry` (its source; the Registry also checked over D-Bus, see Spike results).

The dialog: GNOME shows "Remote Desktop" / "Allow remote access" for a RemoteDesktop session (a third-party report; exact text not verified). KDE has a restore checkbox in its dialog (KDE bug 517454). The person picks the screens in the dialog, not the calling program. Both desktops show their own sign while a screen is shared (exact form not verified).

**App ID.** The permission store keys tokens and grants by app ID. For a program that is not a Flatpak, the portal reads the app ID from the systemd unit name (`app-…` only); otherwise it is empty. `org.freedesktop.host.portal.Registry` lets a host program set its app ID; it must be the first portal call. ashpd has `register_host_app`. xdg-desktop-portal 1.18.4 (Ubuntu 24.04) has no Registry, so there the app ID comes only from the unit name (Spike results). KDE warns that a host program "may impersonate any app_id", and that the empty app ID matches too broadly.

**Sign-in screen.** GNOME's own remote login uses Mutter's private API and GDM's handover between a system daemon, the greeter and the user session. A GNOME developer says the portals are for sharing a running physical session, and that for the remote login case "there is currently no alternative" to the private API. For third parties, GDM's maintainer suggests an autostart file in `/usr/share/gdm/greeter/autostart/`. Whether the portal runs in the GDM greeter is not verified; we assume it does not. ADR 0027 Decision 2 already leaves Linux greeters out.

**Reference designs.** `gnome-remote-desktop` (GNOME, RDP and VNC): in a user session it uses Mutter's private D-Bus API, and its headless and system mode (remote login, GNOME 46) uses the same API with GDM; it does not use the portal. KDE's `krdp` server goes through the RemoteDesktop portal; KDE's own pre-grant example in Plasma 6.3 names it (`org.kde.krdpserver`), so an administrator can let it run without a prompt. Neither is reused: they are separate servers with their own protocol (RDP, VNC), not a capture library.

**Crates** (read from the crate sources in `~/.cargo/registry` and crates.io on 2026-12-14):

| Crate | Version | License | In `Cargo.lock` now | Notes |
|---|---|---|---|---|
| `ashpd` | 0.14.3 | MIT | Yes, through `xcap` | ScreenCast, RemoteDesktop with `persist_mode`, `restore_token`, `Notify*`, `connect_to_eis`; `Stream` gives node ID, position, size, source type; `register_host_app` |
| `pipewire` / `pipewire-sys` | 0.10.1 | MIT | Yes, through `xcap` | `pipewire-sys` runs `bindgen` (BSD-3-Clause, feature `runtime`: loads libclang at build time) and `system-deps` (MIT OR Apache-2.0) on `libpipewire-0.3` |
| `libspa` / `libspa-sys` | 0.10.1 | MIT | Yes | Needs `libspa-0.2` |
| `zbus` | 6.6.0 | MIT | Yes | D-Bus for ashpd |
| `clang-sys` | 1.9.1 | Apache-2.0 | Yes | Build time |
| `reis` | 0.7.1 (2026-07-30) | MIT | No | Pure Rust libei protocol, no C library. Needs `enumflags2`, `rustix`, `log` |
| `xcap` | 0.10.1 | Apache-2.0 | Yes (Windows, macOS) | See Option B |

A scratch copy of the workspace with `ashpd` (features `tokio`, `screencast`, `remote_desktop`, `pipewire`) and `pipewire` added to the Linux helper: `Cargo.lock` gets no new package, only two new edges (`tokio` for `ashpd` and `zbus`); `cargo deny check licenses bans sources` passes with the current `deny.toml`. cargo-deny already counts these crates for every target through `xcap`, which is why `deny.toml` has the `target-lexicon` exception. A small program that calls `pipewire::init` built on Ubuntu 24.04 with `libpipewire-0.3-dev` (it pulls `libspa-0.2-dev`) and libclang 18 present; `readelf -d` shows `NEEDED libpipewire-0.3.so.0`. So such a binary does not start without that library. Not tried: a build without libclang (bindgen would fail, not verified), whether the GitHub `ubuntu-24.04` and `ubuntu-24.04-arm` images have libclang (not verified).

## Options

### A. Portal ScreenCast and RemoteDesktop through `ashpd`, frames through `pipewire`

The helper opens a RemoteDesktop session (control) or a ScreenCast session (view), reads the granted PipeWire streams, turns the frames into the same 64×64 zstd tiles and sends input through `Notify*` (later EIS).

- Works on GNOME and KDE for view and control, and on wlroots for view only.
- No private API. The desktop's own dialog and sign stay in place.
- The crates are permissive and already in the lock file and the deny graph.
- Cost: a C library at build and run time (`libpipewire`), libclang at build time, a second dialog, and no unattended first session.

### B. `xcap`'s Wayland path

Checked in `xcap` 0.10.1 (`src/linux`). It is not a fit:

- `Monitor::all` lists monitors with XCB RandR, so it needs Xwayland.
- `capture_image` on Wayland tries, per frame: GNOME Shell's private `org.gnome.Shell.Screenshot.ScreenshotArea` (writes a PNG to a temp file), then the Screenshot portal (non-interactive, a PNG file per call), then `libwayshot` (wlr-screencopy). A PNG through a file per frame is far too slow for 15 frames a second, and the GNOME Shell call is restricted to some callers (not verified for GNOME 46).
- Its video recorder uses the ScreenCast portal and PipeWire, but sets no `persist_mode` and no restore token, so it asks every time. It has no input.
- It would bring `libwayshot-xcap` (BSD-2-Clause), Wayland and GBM C libraries to the Linux build.

Rejected.

### C. Mutter and KWin private APIs

What `gnome-remote-desktop` does: `org.gnome.Mutter.ScreenCast` and `org.gnome.Mutter.RemoteDesktop` on the session bus, with no dialog.

- It gives real unattended access, and on GNOME a path to the sign-in screen through GDM.
- GNOME calls these APIs private and unstable. One code path per desktop (Mutter, KWin), none for wlroots. Whether Mutter limits who may call them is not verified.
- It shows no dialog by design, so it goes around the desktop's own consent. That fits ADR 0026 only with our dialog and our indicator, and it would need its own threat review.

Rejected for now. It can come back in its own ADR if the owner needs unattended access or the sign-in screen on GNOME.

### D. Stay X11-only and document it

- No work and no new dependency.
- Wayland users must choose "GNOME on Xorg" or similar at sign-in. Distributions and GNOME are moving away from the X11 session (how fast is not verified), so this gets worse over time.

Kept as the fallback until the owner decides.

## Decision

Option A. In detail:

1. **A second Linux program, `devicemesh-desktop-wayland`.** It is the same crate as the helper with a second binary, and it shares the pipe client, the consent dialog, the indicator, the tiler and the stream code. Only it links `libpipewire`. Why a second program: the X11 helper keeps its clean build (no system package, links only libc, libm, libgcc_s) and starts on servers and X11 desktops without PipeWire. The autostart script starts `devicemesh-desktop-wayland` when `XDG_SESSION_TYPE=wayland` and the X11 helper otherwise, with the same socket wait and upgrade loop. The agent needs no change: it already accepts `Type=wayland` sessions (`desktop_pipe.rs`).
2. **Portal calls.** At start the helper registers the app ID `io.github.tabrizgulmammadov.devicemesh.desktop` (`register_host_app`, first portal call), so the dialog and the permission store name DeviceMesh. For a stream it creates a portal session when the agent sends `Open`, not at sign-in:
   - `view`: ScreenCast only, `SourceType::MONITOR`, `multiple = true`, cursor `EMBEDDED` if offered. No input devices are asked for, so the dialog offers no control.
   - `control`: RemoteDesktop with `KEYBOARD | POINTER`, plus ScreenCast `select_sources` on the same session.
   - The session ends with the stream: Stop, `End`, viewer gone, 30 minutes idle.
3. **Frames.** The helper opens the stream with `OpenPipeWireRemote` and reads it with `pipewire`, asking for shared-memory buffers in BGRx or BGRA, so no GPU import is needed. `xdg-desktop-portal-wlr` 0.7.1 uses shared memory (MemFd) when the consumer offers no DMA-BUF modifier (its source; not run, see Spike results). GNOME and KDE: not verified. Frames go into the existing tiler. Frame rate stays at most 15 a second.
4. **Screens.** On Wayland the person at the device picks the screens in the portal dialog. So the helper's monitor list (ADR 0027 Decision 5) is the list of granted streams, with the position and size the portal gives. Before a session it lists one entry, "Chosen at the device". The owner can switch only between granted streams; another screen needs a new session and a new dialog. This may need a small protocol change (spike decides, with the `protocol-change` tests).
5. **Input.** Version 1 uses `NotifyPointerMotionAbsolute` (stream node and logical position), `NotifyPointerButton` (evdev), `NotifyPointerAxis` and `NotifyKeyboardKeycode` with a table from the protocol's HID usage IDs to evdev key codes. EIS through `reis` (MIT, pure Rust) comes later, when a backend needs it or `Notify*` is dropped; the two cannot be mixed in one session. wlroots has no RemoteDesktop portal: there `control` ends with a clear reason and `view` works.
6. **Lock screen.** With `ask`, the helper ends the stream with `End(SignInNotAllowed)` while logind says the session is locked (`LockedHint`), the same rule as the Windows lock screen in ADR 0027. Whether every desktop sets `LockedHint` is not verified.

### Consent (ADR 0026 Decision 6) on Wayland

The portal dialog is consent too, from the desktop, which our program cannot fake or skip. But it does not say who asks or why, it has no 30-second limit, and its answer does not reach the viewer as Deny or no answer. So:

- **`ask` (default): two dialogs.** First our dialog ("The owner wants to view this screen / control this computer", Allow and Deny, Deny after 30 s), then, after Allow, the portal dialog with `persist_mode = 0`, so nothing is remembered. Cancel in the portal dialog ends with `End(DeniedAtDevice)`. No answer in the portal dialog for 30 s ends with `End(NotAnswered)` and closes the portal session. Whether closing the session also closes the dialog on each backend is not verified. Why keep ours: it names the owner and the mode, and it keeps one rule on every OS. The cost: two clicks for the person at the device.
- **`allow`: one portal dialog, once.** Our dialog is skipped, as today. The helper asks with `persist_mode = 2` and keeps the token it gets in a file only the user can read (`$XDG_STATE_HOME/devicemesh/portal-token`, mode 0600). The `view` token is kept the same way in `portal-token-view` beside it, because the portal keeps ScreenCast and RemoteDesktop grants apart and a token restores only a session of its own mode (amended 2026-12-15, after review). Each session passes the token of its mode and stores the new one. On GNOME 45+ and KDE 6.1.1+ later sessions start with no prompt, until the person revokes it in the desktop or the token fails. When the setting goes back to `ask`, the helper deletes its token files at the next stream. The grant in the desktop's permission store stays until the person removes it there; the helper never uses it with `ask`.
- **Indicator.** The helper's indicator window with Stop shows as before. The helper draws through X11, so on Wayland it runs through Xwayland. winit 0.30.13 cannot keep a window on top on Wayland (`WindowLevel` is unsupported there, checked in its source); whether Mutter and KWin keep an Xwayland window on top is not verified. The desktop's own sharing sign shows as well. If the indicator cannot be shown, the stream ends before the first frame, as today.

### What "unattended" (`remote_desktop_consent = "allow"`) means on Wayland

- It can mean: no prompt after a person at the device has once approved in the portal dialog, while the token stays valid, in a signed-in session, on GNOME 45+ or KDE 6.1.1+.
- It can also mean no prompt at all on Plasma 6.3+, if an administrator on the device runs `flatpak permission-set kde-authorized remote-desktop io.github.tabrizgulmammadov.devicemesh.desktop yes` in the user's session. We document this; the install command does not do it, because the store is per user and the app ID can be claimed by any host program.
- It cannot mean: the first session without a person at the device (GNOME, KDE before 6.3); a session after the token failed (the dialog shows and nobody answers, so `NotAnswered`); the sign-in screen; a desktop without a RemoteDesktop portal (wlroots: view only); control of a screen the person did not pick.
- The owner sees why in the viewer: the existing end reasons, plus one for "no portal on this desktop".

### Sign-in screen

Not covered on Wayland, the same as on X11 today (ADR 0027 Decision 2). The portal is not available in the greeter (assumed, not verified). Only Option C could reach it on GNOME.

### Threat model (rows to add when accepted)

- **T32 Stored portal token.** A process of the same user reads `portal-token`, registers our app ID and starts a screen cast or remote desktop session without a prompt. Impact: screen and input of that user's session. Likelihood L. Mitigation: a token exists only with `allow`, the file is 0600 in the user's own folder, a token works once and is replaced each session, `ask` deletes it. Residual: malware that already runs as the user can use it; on X11 such malware could read the screen anyway.
- **T33 Misleading portal approval.** The person at the device approves the portal dialog, or ticks restore, without seeing who asks, or another host program uses our app ID so its own dialog shows "DeviceMesh". Impact: a lasting grant the person did not mean. Likelihood L. Mitigation: our dialog first with `ask`, `persist_mode = 0` with `ask`, the desktop's own sharing sign and our indicator while a session runs, SECURITY.md says how to revoke the grant in GNOME and KDE settings. Residual: the portal trusts any host program's app ID claim.
- T30 does not change: the Linux pipe check (`peer_cred`, logind) is the same for both helpers.

### New dependencies

`ashpd` 0.14.3 and `pipewire` 0.10.1 as direct dependencies of the Wayland program (MIT; already in `Cargo.lock` and in the deny graph). `reis` 0.7.1 (MIT) later, for EIS. `deny.toml` needs no new exception (checked in a scratch copy, see Context). DEPENDENCIES.md gets the rows in the step that adds them.

Build: `libpipewire-0.3-dev` (with `libspa-0.2-dev`) and libclang on the Linux CI and release runners, amd64 and arm64. The release builds both Linux packages natively (`ubuntu-24.04`, `ubuntu-24.04-arm`), so no cross sysroot is needed. CI and release workflow changes come in their own PR.

Run time, `.deb` Recommends: `libpipewire-0.3-0t64 | libpipewire-0.3-0` (Ubuntu 24.04 has the first, 942 KiB, it depends on `libspa-0.2-modules`) and `xdg-desktop-portal`. `.rpm` Recommends: `pipewire-libs` and `xdg-desktop-portal` (Fedora names, checked in Fedora 45 by `release` run 49463400330 (PR #160): `pipewire-libs` 1.6.12, `xdg-desktop-portal` 1.22.1). The backend (`-gnome`, `-kde`, `-wlr`) comes with the desktop. Recommends, not Depends: a server or an X11 desktop never runs the Wayland program, and a missing library only stops that program, which the autostart script logs.

## Consequences

- Wayland sessions on GNOME and KDE can be viewed and controlled, with the desktop's own consent on top of ours.
- Linux gets its first C library in a DeviceMesh program, and CI and the release need two more packages.
- `allow` is weaker on Wayland than on X11, Windows or macOS: the first session needs a person, and a failed token needs one again.
- The owner picks among the screens the person at the device granted, not among all monitors.
- Tests on a real compositor with a dialog need the owner's devices; CI covers only parts (below).

## Test plan

- Unit tests (any OS): HID to evdev table; portal streams to the monitor list; the consent rules for `ask` and `allow` with a fake portal (Cancel, no answer, token stored, token refused, token deleted with `ask`); `LockedHint` handling; the autostart script choosing the program by `XDG_SESSION_TYPE`.
- CI, view mode (to try in Plan step 1): `ubuntu-24.04` with `sway` 1.9 headless (`WLR_BACKENDS=headless`), `pipewire`, `wireplumber`, `xdg-desktop-portal` and `xdg-desktop-portal-wlr` 0.7.1 with `chooser_type = none`, all in `dbus-run-session`. The wlr chooser makes no dialog, so the Wayland program can open a ScreenCast session and send tiles to a fake agent. Spike result: `xdg-desktop-portal-wlr` 0.7.1 fails ScreenCast `Start` when the compositor has no DRM render node, so the job needs a runner with one; whether GitHub's `ubuntu-24.04` runner has one is not verified (Spike results, "A CI job").
- Weston (`weston --backend=headless`) is not useful here: no portal backend for Weston is known to us (not verified).
- GNOME in CI: `mutter --headless --wayland --no-x11 --virtual-monitor 1024x768` runs headless (gnome-remote-desktop's own tests use it), but `xdg-desktop-portal-gnome` would show a dialog that nothing in CI can answer. Not planned for CI.
- By hand on the owner's devices: GNOME 46+ and Plasma 6 on Wayland; view and control; Allow, Deny and no answer in both dialogs; `allow` with a token across a sign-out and a reboot; revoke in the desktop settings; the lock screen; the indicator on top; sway for view only.

## Plan (steps, each one or more PRs)

1. Spike in `spikes/desktop-capture`: ScreenCast and RemoteDesktop with `ashpd` and `pipewire` on GNOME and KDE (frame rate, CPU, shared memory buffers, restore token across a reboot, `Notify*` input), and the sway CI job. Results go into this ADR. About 2 to 3 days. Status 2026-12-15: the example and the headless sway script are done and ran in a container (Spike results). Frames were not measured there (no DRM render node); GNOME and KDE wait for the owner's devices; the CI job is described, not added.
2. The Wayland program: portal session, PipeWire frames into the tiler, the monitor list from the streams, possibly the protocol change. About 3 to 4 days. Status 2026-12-15: done, with steps 3 and 4 wired in; see Progress, step 2. CI builds it (the CI part of step 5); the release packages are still step 5.
3. Input with `Notify*` and the evdev table. About 1 to 2 days. Progress 2026-12-15: the table is done (`apps/desktop-helper/src/evdev.rs`: every key the HID table makes and the three mouse buttons, numbers from `linux/input-event-codes.h`, checked against the installed header in a test); wiring it into the Wayland program follows when both are on `main`. Wired in with step 2: keys go to `NotifyKeyboardKeycode` with `evdev::key_code`.
4. Consent on Wayland: the second dialog, the token file, `LockedHint`, the end reason for "no portal". About 2 days. Progress 2026-12-15: the parts that need no running portal are done in `apps/desktop-helper`. `restore_token.rs` keeps the token in `$XDG_STATE_HOME/devicemesh/portal-token` (or `~/.local/state/...`): new folders 0700, the file 0600, written to a new temporary file and renamed; it reads the file only when the file and its folder are the user's, are not links and have no group or other bits, and refuses and deletes anything else. Safer choices where this ADR left the detail open: the folder is checked too, any group or other bit (not only read) refuses the file, and the token is deleted before it is passed to the portal, because it works once. `wayland_consent.rs` has the rules behind a `Portal` trait and a `LockedHint` seam: `ask` deletes the token and never uses it, shows our dialog, then the portal with `persist_mode = 0`, and drops a token the portal returns anyway; `allow` passes the stored token with `persist_mode = 2` and stores the new one; Cancel is `DeniedAtDevice`, 30 s without an answer in the portal dialog is `NotAnswered` and drops the start (closing the portal session), a refused token prompts again and so ends with `NotAnswered` when nobody is there; no portal, no interface for the mode or a failed start is the new end reason `NoPortal` (protocol byte 8, with a viewer message). With `ask` a locked session, or a `LockedHint` that cannot be read (the safer choice), ends with `SignInNotAllowed` before any dialog; `SessionLock` turns `LockedHint` into the stream loop's `Desktop`, so a lock during an `ask` stream ends it the same way. The autostart script starts `/usr/bin/devicemesh-desktop-wayland` in a Wayland session when it is there and executable (else it exits as before), with the same socket wait and upgrade loop; its paths can be set through the environment for `apps/desktop-helper/tests/autostart.rs`. Tested with fakes only (unit tests, Linux, also as a user other than root); the Wayland program does not call these modules yet (step 2), and the D-Bus read of `LockedHint` comes with it. Not verified: everything with a real portal. Wired in with step 2: the program calls `portal_step` with the token file, and `LockedHint` is read from logind over D-Bus (Progress, step 2).
5. CI and release packages: build packages, Recommends, the autostart script, the install tests. About 2 days. Status 2026-12-15: done; see Progress, step 5. Passed in `release` run 49463400330 (PR #160) on amd64 and arm64.
6. Docs: SECURITY.md, THREAT_MODEL.md (T32, T33), DEPENDENCIES.md, TESTING.md. About 1 day.
7. Later, own PR: EIS through `reis` when needed. Status 2026-12-15 (the owner asked for it on 2026-12-15): done as an opt-in path, `Notify*` stays the default; see Progress, step 7. Not verified on a desktop with EIS (needs GNOME 45+).

Total about two to three weeks of work, plus the owner's tests on real desktops.

## Progress

- 2026-12-15, step 6 (docs, the parts that follow from this ADR): THREAT_MODEL.md has T32 and T33 with the mitigations above, and the restore token as an asset; docs/SECURITY.md has "Remote desktop on Wayland" (the portal dialog where the person at the device picks the screens, two dialogs with `ask`, the restore token with `allow`, no sign-in screen, wlroots view only, the KDE pre-grant, the app ID) and "Revoke a Wayland grant" (delete `$XDG_STATE_HOME/devicemesh/portal-token`, `--consent ask`, the desktop settings, where exactly not verified); TESTING.md has the planned unit tests, the headless sway script (it needs a DRM render node) and the by-hand cases for GNOME 46+, Plasma 6 and sway (view only); README.md says Wayland is planned and skipped until the program ships. DEPENDENCIES.md is unchanged: its rows for `ashpd` and `pipewire` come with the program (step 2). Open for this step: the place of the grant in the GNOME and KDE settings, and the docs that change once the program ships.

### Step 2 (2026-12-15): the Wayland program

`devicemesh-desktop-wayland` is a second binary of `apps/desktop-helper`, built only with the cargo feature `wayland` (`cargo build -p devicemesh-desktop --features wayland`). The feature turns on `ashpd` 0.14.3 (`tokio`, `screencast`, `remote_desktop`) and `pipewire` 0.10.1, Linux only. The default build, the X11 helper, is unchanged: it links only `libc`, `libm` and `libgcc_s` (`readelf`). CI's Ubuntu job installs `libpipewire-0.3-dev` and `libclang-dev` after the default checks and builds, lints and tests the feature. `Cargo.lock` gains no package (the `tokio` edges of `ashpd` and `zbus` only); `cargo deny check` passes with no new exception.

The code is in `apps/desktop-helper/src/wayland/` and is one more `Backend`, so the pipe client, our consent dialog, the indicator, the tiler and the stream loop are shared:

- Two small hooks in the shared code. `Capturer::open(mode, consent)` runs after our consent dialog and before the stream's first monitor list; the stream keeps reading the agent meanwhile (input dropped, a monitor switch kept, as during our dialog) and ends with the reason it returns. `Backend::screen_and_input` makes the screen and the input of a stream together, so both use one portal session. X11, Windows and macOS keep the defaults.
- Portal (Decision 2): a thread per stream with its own D-Bus connection. It calls `register_host_app` first on that connection and goes on when the Registry is missing (logged once). `view` asks ScreenCast only (`MONITOR`, `multiple`, cursor `EMBEDDED` when offered); `control` asks RemoteDesktop with `KEYBOARD | POINTER` and ScreenCast sources on the same session. The session is made when the agent starts the stream and closed when the stream ends, also while the desktop's dialog still shows. What the portal answers is decided by step 4's `portal_step` (below).
- Consent (step 4, wired in here): the program implements `wayland_consent::Portal` with the portal thread and calls `portal_step` after our dialog, with the token file of `restore_token` (no token is kept when neither `XDG_STATE_HOME` nor `HOME` is set). So `ask` uses `persist_mode` 0 and no token, `allow` uses 2 and the stored token; Cancel ends with `End(DeniedAtDevice)`, 30 s without an answer with `End(NotAnswered)`, no portal, no interface for the mode or a failed start with `End(NoPortal)`. `LockedHint` (`wayland::logind`): logind's session from `--session` or `XDG_SESSION_ID` (`GetSession`), else `session/auto`, read on a thread of its own every 500 ms with no property cache; the stream waits for the first read up to 2 s. It is the stream's `Desktop` through `SessionLock`, so an `ask` stream on a locked session ends with `SignInNotAllowed` before our dialog, and when the session locks during the stream.
- Frames (Decision 3): `OpenPipeWireRemote`, one PipeWire stream per granted node on a thread of its own, BGRx, BGRA, RGBx or RGBA in shared memory (RGBx is what `xdg-desktop-portal-wlr` gives on a GL renderer, CI run of #182) at most 15 frames a second, copied into tight BGRA with alpha 255 for the tiler. The latest frame is sent again while the screen does not change. Only `Loop::add_signal_local` in `pipewire` 0.10.1 checks for the thread named "main" (its source), so the loop need not run on the main thread, which shows the windows.
- Screens (Decision 4): no protocol change. Before a session the list has one entry, "Chosen at the device", id 0, size 0×0 (the viewer shows it without a size). During a session the list is the granted streams, ids 0, 1, … in the portal's order, the first primary, named "Screen 1", "Screen 2", …, with the portal's logical size and position (side by side when the portal gives no position for one of them; a stream without a size is left out). So `Start` for monitor 0 shows the first granted screen. The control connection lists the granted screens while the session runs and the agent passes a changed list to the viewer, so the owner can switch between them; after the session the list goes back to the one entry.
- Input (Decision 5): `NotifyPointerMotionAbsolute` with the node of the screen under the pointer and the position in its logical size, `NotifyPointerButton` with `BTN_LEFT`, `BTN_RIGHT`, `BTN_MIDDLE` (0x110 to 0x112), `NotifyPointerAxisDiscrete` with the protocol's wheel signs turned to Wayland's (positive is down and right; not verified on GNOME and KDE). Keys go to `NotifyKeyboardKeycode` with step 3's `evdev::key_code` (a key without a code is dropped and logged once per stream). Input goes to the portal thread through a queue of at most 256 events and never waits on the stream's thread (amended below, after review).

Checked here (Ubuntu 24.04 container, no GPU): unit tests with a fake portal (input in order, the session closed after a refusal and when the stream ends during the dialog), the stream list to monitors, BGRx and BGRA to frames, positions to a stream and its logical position, the control connection's list. On the headless sway of the spike (`wayland-headless.sh run`), a scratch program that opens the real backend: `view` reached `ScreenCast.Start`, which fails there as in the spike (no DRM render node), and ended with `NoPortal`; `control` ended at once with `NoPortal` (no RemoteDesktop on wlroots); the Registry was missing and logged. The `LockedHint` read against a fake logind on a private bus: unlocked, locked and unlocked again within one poll each, an unknown session as an error; with no system bus, an error (counted as locked). The PipeWire thread started off the main thread, reported a missing node as a broken stream and stopped in about 1 ms.

Progress 2026-12-15, hardening after a second review (unit tests, Linux, feature `wayland`; no real portal):

- A resolution change during a stream: the portal gives a stream's logical size only at `Start`, so the first frame of each screen sets its scale (logical size over frame pixels), and a frame of another size later gives the new logical size at that scale. `NotifyPointerMotionAbsolute` uses that size; the monitor list keeps the sizes of `Start` (`after_a_resolution_change_the_pointer_follows_the_screens_new_size`).
- A dropped frame (short buffer, bad stride) is logged the first time, then as a count at most once a minute (`dropped_frames_are_logged_once_and_then_counted_at_most_once_a_minute`).
- The black frame before a screen's first frame is scaled down, with its shape kept, to fit 8192×8192, the largest frame the PipeWire stream is asked for, instead of the portal's size claim (up to 65535×65535) (`the_black_frame_before_the_first_one_is_never_larger_than_a_stream_can_send`).
- The input queue to the portal thread holds 256 events. While it is full, the newest pointer motion and every key and button release wait on the stream's side and go on at the next event or frame, so no key stays down; presses and wheel steps are dropped and logged at most once a minute (`a_full_queue_keeps_the_newest_motion_and_every_release_and_drops_the_rest`).
- The portal session is held from `CreateSession` on, so the portal thread calls `Session.Close` also when the start failed, when the stream ended during the desktop's dialog, and when nobody answered within 30 s (the start is dropped then). The portal's documentation says `Close` ends "all related user interaction (dialogs, etc)"; not verified on a desktop, and not unit-tested (it needs a portal on D-Bus).
- The `LockedHint` reader is stopped without waiting for its thread: the stop ends a read where it waits (also a D-Bus call to a system bus that does not answer), and the thread ends on its own (`dropping_the_reader_never_waits_for_a_read_that_hangs`, `the_reader_stops_while_it_waits_on_the_bus`).

Not verified: frames through the portal on any desktop, GNOME and KDE (dialog, frames, input, the cursor, the restore token), `LockedHint` from a real logind, the wheel direction, whether `Session.Close` during `Start` closes the desktop's dialog, a resolution change on a real desktop, and a change of the desktop's scale during a stream (the helper keeps the scale of the first frame, so the pointer would be off after it). GNOME with fractional scaling: the spec says `NotifyPointerMotionAbsolute` takes a position in the stream's logical size, and the helper sends logical units from the portal's stream size; whether Mutter's stream size and the position it takes are logical units or pixels with fractional scaling (and with its `scale-monitor-framebuffer` setting) is not verified. These need the owner's devices.

### Step 5 (2026-12-15): the release packages

The Linux `.deb` and `.rpm` (amd64 and arm64) hold `/usr/bin/devicemesh-desktop-wayland` (mode 0755) next to the X11 helper, from the first release after 0.1.1. There is no Linux tarball (the release has only the two packages), and `install-agent.sh` installs no helper, so nothing else changes.

- **Build** (`release.yml`, job `linux`): both Linux targets build natively (`ubuntu-24.04` amd64, `ubuntu-24.04-arm` arm64), so no target is cross-compiled and none is left out. After the default build the job installs `libpipewire-0.3-dev` and `libclang-dev` (as `ci.yml`) and runs `cargo build --release --locked -p devicemesh-desktop --features wayland --bin devicemesh-desktop-wayland`. Only that binary is built with the feature: building every binary of the crate with it also rebuilds the X11 helper into another file (here 11.9 MB instead of 15.0 MB; still no `libpipewire`, because the linker drops unused libraries). With `--bin` the X11 helper stays the default build, byte for byte (`cmp`, checked here).
- **Link check.** The staging step allows `libpipewire-0.3.so.0` as a `NEEDED` library only for the Wayland helper, and requires it there; every other program may still link only `libc`, `libm`, `libgcc_s` and the loader. Here: the X11 helper, the viewer and the agent as before, the Wayland helper with `libpipewire-0.3.so.0` in addition, and `GLIBC_2.35` as its newest glibc symbol (`objdump -T`).
- **Recommends, not Depends** (Decision, New dependencies). `.deb`: `libpipewire-0.3-0t64 | libpipewire-0.3-0, xdg-desktop-portal`; `.rpm`: `pipewire-libs, xdg-desktop-portal`. The packages are built with nFPM (ADR 0017), not cargo-deb, so there is no `$auto` and no shared-library scan that could turn `libpipewire` into a hard dependency; nFPM's RPM writer adds no ELF `Requires` either. Checked on the built files: `dpkg -I` shows `Depends: systemd, polkitd (>= 121), passwd` as before; `rpm -qpR` shows `systemd`, `polkit >= 121`, `shadow-utils`, `util-linux` and the `rpmlib(...)` entries only. A new linked library fails the link check above instead.
- **Package names.** Ubuntu 24.04 (`apt-cache policy` and `apt-cache show` in this container): `libpipewire-0.3-0t64` 1.0.5-1ubuntu3.3 (942 KiB), which `Provides` and `Replaces` `libpipewire-0.3-0`; there is no real `libpipewire-0.3-0` package in 24.04. `libpipewire-0.3-0` as the package of older releases (Ubuntu 22.04, Debian 12): not verified. `xdg-desktop-portal` 1.18.4-1ubuntu2.24.04.3. Fedora names: the Fedora mirrors were not reachable from the container, so the Fedora install test installs with weak dependencies and runs `rpm -q pipewire-libs xdg-desktop-portal`, which fails if either name is wrong. In `release` run 49463400330 (PR #160) it found `pipewire-libs-1.6.12-1.fc45` and `xdg-desktop-portal-1.22.1-2.fc45` (x86_64 and aarch64), and `ldd` resolved `libpipewire-0.3.so.0` there.
- **What the Recommends cost a server.** In a clean `ubuntu:24.04` container with the package and its earlier Recommends installed, the two new Recommends add 29 packages and 54.2 MB (`apt-get`; among them `libicu74` through `shared-mime-info`, `bubblewrap`, `fuse3`, ALSA and gdk-pixbuf for `xdg-desktop-portal`). A server installed with `--no-install-recommends` gets none of it; then only the Wayland helper cannot start, which no server runs.
- **License notice.** `THIRD_PARTY_LICENSES.txt` has a fourth part, `devicemesh-desktop-wayland contains these crates` (cargo-about with `--features wayland` and the two Linux targets), which lists `ashpd`, `pipewire`, `libspa` and `zbus`; the workflow checks the part and the first two.
- **Upgrade and removal.** The helper's replace check (`upgrade.rs`) watches `std::env::current_exe()`, so the Wayland helper watches its own file; nothing there names a path. The autostart script already ran the Wayland helper in the same loop (#157). One fix: the package removal stopped running helpers with `pkill -f '^/usr/bin/devicemesh-desktop( |$)'`, which does not match `/usr/bin/devicemesh-desktop-wayland`; it is now `'^/usr/bin/devicemesh-desktop(-wayland)?( |$)'`.
- **Install tests** (`release.yml`). `.deb` on the runner: the file is there and executable, `--version` gives the package version, `ldd` resolves `libpipewire-0.3.so.0` (the runner has it from the build packages), the X11 helper does not link it, the Recommends line is there and `Depends` names neither; the autostart script skips a Wayland session at once when the Wayland helper is missing (now with a path override, since the package has it), and starts the Wayland helper, which serves the socket, when it is there; an X11 and a Wayland session run at the same time through `apt-get install --reinstall`, and both helpers say their program file was replaced and serve again; the removal's `pkill` pattern stops both and both scripts end with 143; the file is gone after removal. A new step installs the `.deb` in a clean `ubuntu:24.04` container: with `--no-install-recommends` it installs without `libpipewire` (the X11 helper's `--version` works, `ldd` shows `libpipewire-0.3.so.0 => not found` and the Wayland helper does not start); after removal, with Recommends, `libpipewire-0.3-0t64` and `xdg-desktop-portal` are installed and the Wayland helper starts. `.rpm` in Fedora: the file, both Recommends, no `pipewire` or `portal` in `Requires`, both packages installed as weak dependencies, `ldd`, the X11 helper without `libpipewire`, `--version`, gone after removal.

Checked here (Ubuntu 24.04 container, amd64, 2026-12-15): the release build in the workflow's order; the license notice step; the staging step and both nFPM packages (`dpkg -I`, `dpkg -c`, `rpm -qpR`, `--recommends`, `rpm -qpl`); the `.deb` install test on this container with the systemd checks left out (no systemd here), up to the pairing checks, which this container's older agent state stops, and then the removal by hand; the clean-container step as written (30 s). `actionlint` 1.7.12 on `release.yml`: no new finding (one older shellcheck note in the publish job). Then `release` run 49463400330 (PR #160) passed every job, with all the Linux install tests above on `ubuntu-24.04` (amd64) and `ubuntu-24.04-arm` (arm64), the Fedora step included. Not verified: everything on a real GNOME or KDE desktop (the table in TESTING.md), and an install on Ubuntu 22.04 or Debian.

### Step 7 (2026-12-15): EIS through `reis`

The Wayland program can send its input through EIS instead of `Notify*`. Code: `apps/desktop-helper/src/wayland/eis.rs`, wired into `portal.rs` (feature `wayland`).

- **The rule.** `Notify*` stays the default. A RemoteDesktop session uses EIS only when both hold: the environment variable `DEVICEMESH_WAYLAND_INPUT` is `eis` (case and spaces ignored) in the program's environment, and the portal's RemoteDesktop interface is version 2 or later (`ConnectToEIS`). Unset, empty or `notify` keeps `Notify*`; any other value, or `eis` on a version 1 portal, keeps `Notify*` and logs why. The choice is made once per session, right after `Start`, and holds for the session. Why this rule and not a measured fallback: `Notify*` works on every RemoteDesktop portal we target (GNOME, KDE), and no backend we know needs EIS today; `ConnectToEIS` may be called once per session and after it every `Notify*` call fails, so a fallback that tries one path and then the other cannot go back to `Notify*`, and a `Notify*` failure is not a reliable sign that EIS would work (the portal answers `Notify*` without saying whether the compositor applied it). An explicit switch keeps the tested path for everyone and lets the owner try EIS on GNOME 45+. Revisit when a backend drops `Notify*` or a test on a desktop shows EIS is better.
- **Failures.** `ConnectToEIS` fails: logged, input goes through `Notify*` (a failed call hands out no socket; that `Notify*` still works then is not verified). The handshake on the socket fails or takes more than 5 s: the start fails, so the stream ends with `End(NoPortal)` and the reason in the log, because the portal takes no `Notify*` after `ConnectToEIS` and a `control` session without input would mislead the owner. The server ends the connection during the session: the helper closes the portal session and the stream ends as when the person at the device stops sharing; `ConnectToEIS`'s documentation says the session should be closed when the EIS implementation disconnects (xdg-desktop-portal 1.18.4, `org.freedesktop.portal.RemoteDesktop.xml`).
- **Protocol** (`reis` 0.7.1, its `tokio` event stream, on the portal thread's runtime): the client says it is a sender, binds the seat's absolute pointer, button, scroll and keyboard capabilities, sends `start_emulating` when the server resumes a device, and stops sending on a device the server pauses or removes. Each event is followed by a `frame` with `CLOCK_MONOTONIC` in microseconds (`rustix`). At the end of the stream the keys and buttons still down are released through EIS first (the portal thread's existing release, `session.rs`), then `stop_emulating` goes to every device, then the portal session closes. The bounded input queue (256 events, releases never dropped) is the same as for `Notify*`.
- **Mapping.** Pointer: the region of an absolute pointer device whose `mapping_id` is the stream's `mapping_id` (ScreenCast stream property since its version 5, documented "to match a libei region of absolute libei devices", one region per device; ashpd 0.14.3 reads it), else the region at the stream's position, else the only region there is; the position in the stream's logical size becomes the region's offset plus that position, kept inside the region. With two or more regions and no match the motion is dropped and logged at most once a minute, rather than guessed. A device without regions gets the stream's desktop position plus the position (libei allows such devices; not verified on a desktop). Buttons and keys: the same evdev codes as `Notify*` (`evdev.rs`). Wheel: `scroll_discrete` in 120ths of a click, in Wayland's direction (positive is down and right), as for `NotifyPointerAxisDiscrete`. Input before the server resumed a device is dropped.
- **Dependency.** `reis` 0.7.1 (MIT, pure Rust, `forbid(unsafe_code)`), pinned with `=0.7.1` because its API changes between minor versions; features `tokio` only. It adds three packages to `Cargo.lock` (`reis`, `enumflags2` and `enumflags2_derive` 0.7.12, MIT OR Apache-2.0); its `rustix` 1.1.6, `futures-util`, `log` and `tokio` were there. `rustix` becomes a direct optional dependency (`time`) for the frame time. `cargo deny check` passes with no new exception. The X11 helper's default build does not change (the feature `wayland` only).

Checked here (Ubuntu 24.04 container, no compositor with EIS): the rule for every case above; the mapping (by `mapping_id`, by position, the only region, no match, a region without a size, clamping, a device without regions, the device for each capability, the wheel unit and direction); devices paused, resumed twice, removed; `stop_emulating` once per resumed device. And against an EIS server made with `reis`'s own server side on a socket pair, through the portal thread's real `serve` loop: the handshake as a sender, the bind, `start_emulating` for both devices, motion by `mapping_id` and clamped, a button, a wheel step, keys, and at the end the release of the key and the button still down, then `stop_emulating` for both, in that order (`input_reaches_an_eis_server_and_held_keys_are_released_at_the_end`); a server that ends the connection ends the portal thread's loop and so the stream (`the_session_ends_when_the_eis_server_ends_the_connection`). Not covered by a test: the D-Bus side (`ConnectToEIS`, the version property, `Session.Close` after EIS ended), which needs a portal. Not verified: EIS on any desktop (GNOME 45+ has it; the KDE portal side is merged, KWin's not verified; wlroots has no RemoteDesktop), whether Mutter's regions carry the streams' `mapping_id`, whether `Notify*` works after a failed `ConnectToEIS`, and the keymap (EIS servers send one; the client sends evdev codes and ignores it, as `Notify*` does).

## Spike results (2026-12-15, sway in a container only)

Code: `spikes/desktop-capture/examples/wayland.rs` and `spikes/desktop-capture/wayland-headless.sh` (outside the workspace, not built by CI). The example registers the app ID, opens a ScreenCast session (`MONITOR`, `multiple`, cursor `EMBEDDED` when offered, `persist_mode = 2`, restore token from `--token-file`), calls `Start` and `OpenPipeWireRemote`, and reads N frames with `pipewire`, asking for BGRx or BGRA in shared memory (MemPtr or MemFd, no modifier). It prints the format, data type, frames a second and CPU time per frame. `--remote-desktop` uses a RemoteDesktop session (`KEYBOARD | POINTER`) with ScreenCast sources on it and sends one `NotifyPointerMotionAbsolute` to the middle of the first stream, right after `Start`. `Data::data()` in `libspa` is safe, so the spike keeps `unsafe_code = "forbid"`.

Run on 2026-12-15 in an Ubuntu 24.04 cloud container: a Firecracker VM, 4 vCPU, no GPU, no `/dev/dri`, no systemd, as root. Packages: sway 1.9, `xdg-desktop-portal` 1.18.4, `xdg-desktop-portal-wlr` 0.7.1, PipeWire 1.0.5, WirePlumber 0.4.17, foot 1.16.2. GNOME and KDE were not run: they need the owner's desktops.

| Check | Result |
|---|---|
| Build on Ubuntu 24.04 | `libpipewire-0.3-dev` 1.0.5 and `libclang-dev` (clang 18) are enough for `pipewire-sys`. The example links `libpipewire-0.3.so.0` (`readelf -d`). Cargo builds all dev-dependencies of the spike, so the X11 spike's packages are needed too. Cold release build: 84 s. |
| sway 1.9 headless, no GPU | Starts with `WLR_BACKENDS=headless`, `WLR_RENDERER=pixman`: one output `HEADLESS-1`, 1920×1080. `WLR_RENDERER=gles2` fails: "Cannot create GLES2 renderer: no DRM FD available". `grim` (screencopy into shared memory) works. |
| Portal interfaces | ScreenCast version 5 (the backend's version is 4), source types `MONITOR` only, cursor modes `HIDDEN` and `EMBEDDED`. RemoteDesktop: not exported. `org.freedesktop.host.portal.Registry`: absent. |
| `register_host_app` | `org.freedesktop.DBus.Error.InvalidArgs: No such interface "org.freedesktop.host.portal.Registry"`. The example goes on with an empty app ID. |
| ScreenCast `CreateSession`, `SelectSources` | OK. `chooser_type = none` with `output_name = HEADLESS-1` picks the output without a dialog; a `dmenu` chooser is called and its choice is used. |
| ScreenCast `Start` | Fails: "Portal request didn't succeed with no information" (response 2). Backend log: "wlroots: unable to receive a valid format from wlr_screencopy". |
| RemoteDesktop (`--remote-desktop`) | Fails before `CreateSession`: `org.freedesktop.DBus.Error.InvalidArgs: No such interface "org.freedesktop.portal.RemoteDesktop"`. Expected on wlroots. |
| Shared memory, pixel format, frame rate at 15, CPU per frame, restore token, second run with the token | Not measured: `Start` fails first. |
| `wayland-headless.sh` | 8 s for its three steps after the build. Exit code 1 here, because step 1 fails. |

Why `Start` fails. The Wayland debug log of the backend shows the compositor's screencopy frame sending `buffer` (shared memory, XRGB8888, 1920×1080, stride 7680) and `buffer_done`, but no `linux_dmabuf`: the pixman renderer has no DMA-BUF. `xdg-desktop-portal-wlr` 0.7.1 (`start_screencast` in `src/screencast/screencast.c`) refuses a cast when the shared memory format is missing or, because its ScreenCast version is 4 (a constant, `XDP_CAST_PROTO_VER`), when the DMA-BUF format is missing. So it needs a compositor with a DRM render node (a GPU or a virtual one), even for a consumer that reads shared memory. This is a limit of that backend version, not of the portal or the example.

Read in the sources, not run:

- Shared memory on wlr: `xdg-desktop-portal-wlr` 0.7.1 uses DMA-BUF only when the consumer's format has a modifier, and MemFd shared memory otherwise (`src/screencast/pipewire_screencast.c`). The example offers no modifier.
- Restore token on wlr: `xdg-desktop-portal-wlr` 0.7.1 keeps `persist_mode` only when it runs with `XDPW_PERSIST_MODE=permanent` (or `transient`) in its environment, and sets it to 0 otherwise (`setup_target`). Its restore data is the output name. On a user's sway this is the user's setting, not ours; the script sets it.
- RemoteDesktop version 2: `xdg-desktop-portal` 1.18.4 sets version 2 and has `ConnectToEIS` and the clipboard (`src/remote-desktop.c`). It exports RemoteDesktop only when a backend implements it, so the property could not be read here.
- App ID on Ubuntu 24.04: 1.18.4 has no Registry. It takes a host program's app ID only from its systemd user unit, `app-[<launcher>-]<ID>-<random>.scope` or `.slice`, or `app-[<launcher>-]<ID>[@<random>].service` (`src/xdp-utils.c`), and uses an empty ID otherwise. So on Ubuntu 24.04 the Wayland program must run in such a unit to be named in the dialog and the permission store, for example `systemd-run --user --scope --unit=app-io.github.tabrizgulmammadov.devicemesh.desktop-RANDOM`. Not tried (no systemd user session in the container). With an empty ID the permission store keeps the grant under the empty key (`src/restore-token.c`); the token itself still has to be presented, so this adds nothing to T32.

Other findings:

- WirePlumber 0.4.17 disconnects at start where no systemd-logind runs ("failed to start systemd logind monitor"), because its Bluetooth monitor loads the logind module. The script turns Bluetooth off in WirePlumber's user configuration. PipeWire needs the session manager to link the stream.
- `xdg-document-portal`, which the portal starts, mounts a FUSE folder in `XDG_RUNTIME_DIR/doc`; the script unmounts it.
- PipeWire 1.0.5's own `videotestsrc` crashed the PipeWire daemon (segmentation fault) when the example linked to it, so it could not stand in for a screen source to measure the PipeWire side alone. Cause not investigated.
- In the spike, `xcap` turns on ashpd's `async-io` feature, and ashpd refuses `async-io` and `tokio` together, so the spike uses `async-io` with `zbus::block_on`. The Wayland program has no `xcap` on Linux, so `tokio` stays the plan there. The PipeWire loop runs on the main thread, because some `pipewire` 0.10.1 calls assert the thread named "main".
- The spike's lock file gains no package (`ashpd` and `pipewire` were there through `xcap`). The main workspace, its `Cargo.lock` and `cargo deny check` are unchanged.

### A CI job

- Runner: `xdg-desktop-portal-wlr` 0.7.1 needs a DMA-BUF format from screencopy. Added as `wayland-headless` in `ci.yml`, first passed in run 49514240317 (PR #182, 2026-12-15): `ubuntu-24.04`, `sudo modprobe vkms`, sway on the drm backend on the vkms card with gles2 (llvmpipe), so xdpw offers RGBx in shared memory (docs/TESTING.md, Wayland). Without a DRM device, `wayland-headless.sh` prints a note and exits 1 at step 1, as here.
- Packages: `sudo apt-get install -y --no-install-recommends sway xdg-desktop-portal xdg-desktop-portal-wlr pipewire wireplumber dbus foot libpipewire-0.3-dev libclang-dev clang pkg-config libwayland-dev libxkbcommon-dev libegl-dev libgbm-dev libxdo-dev`. The last five are for `xcap` and `enigo`, which the spike also builds. Here `apt-get` took 16 s, with `clang` and `libpipewire-0.3-dev` already installed.
- Command: `cd spikes/desktop-capture && ./wayland-headless.sh`. It builds the example (84 s cold here) and runs three steps in about 8 s, each in a new D-Bus session with a new compositor, PipeWire and portal: (1) ScreenCast with `persist_mode = 2` and no chooser; (2) the same with the restore token and a chooser that records each call, which must not be called; (3) `--remote-desktop`, which must fail with the RemoteDesktop error. Exit code 0 only if all three hold. Logs stay in the folder it prints.
- Not tried: running it as a non-root user (the container ran as root), and on arm64.

### On the owner's desktops (GNOME 46+, Plasma 6, Wayland)

Not measured here: view, control, `Notify*` input, restore after sign-out and after a reboot, the dialogs (text, the "remember" option), shared memory or DMA-BUF only, frame rate and CPU per frame, the app ID in the dialog. Commands, in a Wayland session (`echo $XDG_SESSION_TYPE` prints `wayland`):

```sh
# Build packages (Ubuntu or Debian; Fedora build package names not verified)
sudo apt-get install -y libpipewire-0.3-dev libclang-dev clang pkg-config \
  libwayland-dev libxkbcommon-dev libegl-dev libgbm-dev libxdo-dev
git clone https://github.com/tabrizgulmammadov/devicemesh && cd devicemesh/spikes/desktop-capture

# 1. View: a dialog shows; pick a screen and allow, tick "remember" if offered.
cargo run --release --locked --example wayland -- --frames 150 --fps 15 --token-file /tmp/dm-view-token
# 2. View again with the token: no dialog expected. Then sign out and in, and reboot, and run it again.
cargo run --release --locked --example wayland -- --frames 150 --fps 15 --token-file /tmp/dm-view-token
# 3. Control: the RemoteDesktop dialog; the pointer should jump to the middle of the first screen.
cargo run --release --locked --example wayland -- --remote-desktop --frames 60 --token-file /tmp/dm-control-token
# 4. Control again with the token, then after a reboot.
cargo run --release --locked --example wayland -- --remote-desktop --frames 60 --token-file /tmp/dm-control-token
# 5. The app ID on a portal without the Registry (Ubuntu 24.04): run 1 inside an app unit and
#    see whether the dialog names it.
systemd-run --user --scope --unit=app-io.github.tabrizgulmammadov.devicemesh.desktop-spike \
  cargo run --release --locked --example wayland -- --frames 30
```

For each run, keep the printed lines (`registry`, `format`, `data_type` (MemFd, MemPtr or DmaBuf), `fps`, `cpu_ms_per_frame`, `restore_token_returned`, `notify_pointer_motion_absolute`, any `error`), whether a dialog showed and its text, and the desktop and portal versions (`gnome-shell --version` or `plasmashell --version`, and `/usr/libexec/xdg-desktop-portal --version`). On a still screen a desktop may send few frames; move a window during the run. Afterwards, revoke the grants in the desktop's settings (where exactly is not verified).

## Questions for the owner (answered)

1. Is Option A right, with Option C (private Mutter and KWin APIs) left for a later ADR only if unattended first sessions or the sign-in screen become a need?
2. With `ask`, is it right to show our dialog and then the portal dialog (two clicks for the person at the device)?
3. With `allow`, may the helper keep the portal's restore token in the user's folder, accepting threat T32, and is a hard link to `libpipewire` in a separate Wayland program (with two new CI packages) acceptable?

The owner accepted this ADR on 2026-12-15 (task chat: "Qəbul edirəm"), with the answer offered: start with the spike, view and control on GNOME and KDE through xdg-desktop-portal. This answers yes to all three questions, including the two new CI build packages (`libpipewire-0.3-dev`, `libclang-dev`).

## Not verified

The KWin version with EIS; the exact GNOME and KDE dialog text and when a "remember" option shows; whether closing the portal session closes its dialog; shared memory buffers on GNOME and KDE; frame rate, CPU per frame and restore tokens through the portal on any desktop (Spike results); `NotifyPointerMotionAbsolute` on GNOME and KDE, and in logical units or pixels with GNOME's fractional scaling; the app ID through a systemd `app-…` unit on Ubuntu 24.04; which `xdg-desktop-portal` version added the Registry; `LockedHint` on every desktop; Xwayland windows kept on top by Mutter and KWin; the portal in the GDM greeter; whether Mutter limits callers of its private API; the GNOME Shell screenshot restriction for GNOME 46; libclang on the GitHub runner images; a DRM render node on GitHub's runners (a GPU or the `vkms` module); a portal backend for Weston; Fedora package names; how fast desktops drop the X11 session.

## Sources

- ScreenCast portal (backend): https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.impl.portal.ScreenCast.html
- RemoteDesktop portal: https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.RemoteDesktop.html
- RemoteDesktop portal (backend): https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.impl.portal.RemoteDesktop.html
- xdg-desktop-portal-gnome 45.beta news (restore, EIS): https://download.gnome.org/sources/xdg-desktop-portal-gnome/45/xdg-desktop-portal-gnome-45.beta.news
- xdg-desktop-portal-gnome persistent remote desktop sessions: https://gitlab.gnome.org/GNOME/xdg-desktop-portal-gnome/-/merge_requests/88
- xdg-desktop-portal-kde RemoteDesktop version 2: https://invent.kde.org/plasma/xdg-desktop-portal-kde/-/merge_requests/223
- KDE bug 480235 (restore after reboot, fixed in 6.1.1): https://bugs.kde.org/show_bug.cgi?id=480235
- KDE bug 517454 (restore checkbox, fixed in 6.6.6): https://bugs.kde.org/show_bug.cgi?id=517454
- KDE portal permissions (`kde-authorized`, Plasma 6.3): https://develop.kde.org/docs/administration/portal-permissions/
- KWin libeis backend: https://invent.kde.org/plasma/kwin/-/merge_requests/5496
- libei portal support tracking: https://gitlab.freedesktop.org/libinput/libei/-/issues/1
- xdg-desktop-portal-wlr (interfaces): https://www.github.com/emersion/xdg-desktop-portal-wlr
- xdg-desktop-portal-wlr releases (0.7.0 restore token): https://www.github.com/emersion/xdg-desktop-portal-wlr/releases
- xdg-desktop-portal-wlr(5) on Ubuntu 24.04 (`chooser_type`): https://manpages.ubuntu.com/manpages/noble/man5/xdg-desktop-portal-wlr.5.html
- Host app IDs and the Registry: https://blogs.gnome.org/ignapk/?p=69
- GNOME discourse, persistent remote access API: https://discourse.gnome.org/t/persistent-remote-desktop-access-api/19415
- GNOME discourse, remoting the GDM greeter: https://discourse.gnome.org/t/question-about-remoting-the-gdm-greeter-session/32812
- gnome-remote-desktop tests with headless Mutter: https://lists.gnome.org/archives/commits-list/2022-May/msg08259.html
- Third-party report of the GNOME dialog and restore tokens: https://screenconnect.product.connectwise.com/communities/1/topics/5169-bug-linux-client-repeatedly-opens-gnome-remote-desktop-permission-dialogs-and-ignores-restore-token
- Ubuntu 24.04 source packages read for the spike (`apt-get source`): `xdg-desktop-portal-wlr` 0.7.1-1build2 (`src/screencast/screencast.c`, `src/screencast/pipewire_screencast.c`, `src/core/main.c`), `xdg-desktop-portal` 1.18.4-1ubuntu2.24.04.3 (`src/remote-desktop.c`, `src/screen-cast.c`, `src/xdp-utils.c`, `src/restore-token.c`)
- Crate sources read locally: `ashpd` 0.14.3, `pipewire` and `pipewire-sys` 0.10.1, `libspa` 0.10.1, `zbus` 6.6.0, `xcap` 0.10.1, `winit` 0.30.13; `reis` 0.7.1 from https://crates.io/crates/reis
