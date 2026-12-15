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
| wlroots (`xdg-desktop-portal-wlr`: sway, others) | Yes | No: it implements only Screenshot and ScreenCast | ScreenCast restore tokens since 0.7.0; `chooser_type = none` with `output_name` picks a monitor with no dialog | Not planned (libei tracking issue) |

Ubuntu 24.04 ships `xdg-desktop-portal` 1.18.4, `xdg-desktop-portal-gnome` 46.2, `xdg-desktop-portal-kde` 5.27.11 (Plasma 5: no restore fix, no pre-grant) and `xdg-desktop-portal-wlr` 0.7.1 (`apt-cache policy`). Whether 1.18.4 carries RemoteDesktop version 2 is not verified.

The dialog: GNOME shows "Remote Desktop" / "Allow remote access" for a RemoteDesktop session (a third-party report; exact text not verified). KDE has a restore checkbox in its dialog (KDE bug 517454). The person picks the screens in the dialog, not the calling program. Both desktops show their own sign while a screen is shared (exact form not verified).

**App ID.** The permission store keys tokens and grants by app ID. For a program that is not a Flatpak, the portal reads the app ID from the systemd unit name (`app-…` only); otherwise it is empty. `org.freedesktop.host.portal.Registry` lets a host program set its app ID; it must be the first portal call. ashpd has `register_host_app`. KDE warns that a host program "may impersonate any app_id", and that the empty app ID matches too broadly.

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
3. **Frames.** The helper opens the stream with `OpenPipeWireRemote` and reads it with `pipewire`, asking for shared-memory buffers in BGRx or BGRA, so no GPU import is needed. Whether every backend offers shared memory is not verified (spike). Frames go into the existing tiler. Frame rate stays at most 15 a second.
4. **Screens.** On Wayland the person at the device picks the screens in the portal dialog. So the helper's monitor list (ADR 0027 Decision 5) is the list of granted streams, with the position and size the portal gives. Before a session it lists one entry, "Chosen at the device". The owner can switch only between granted streams; another screen needs a new session and a new dialog. This may need a small protocol change (spike decides, with the `protocol-change` tests).
5. **Input.** Version 1 uses `NotifyPointerMotionAbsolute` (stream node and logical position), `NotifyPointerButton` (evdev), `NotifyPointerAxis` and `NotifyKeyboardKeycode` with a table from the protocol's HID usage IDs to evdev key codes. EIS through `reis` (MIT, pure Rust) comes later, when a backend needs it or `Notify*` is dropped; the two cannot be mixed in one session. wlroots has no RemoteDesktop portal: there `control` ends with a clear reason and `view` works.
6. **Lock screen.** With `ask`, the helper ends the stream with `End(SignInNotAllowed)` while logind says the session is locked (`LockedHint`), the same rule as the Windows lock screen in ADR 0027. Whether every desktop sets `LockedHint` is not verified.

### Consent (ADR 0026 Decision 6) on Wayland

The portal dialog is consent too, from the desktop, which our program cannot fake or skip. But it does not say who asks or why, it has no 30-second limit, and its answer does not reach the viewer as Deny or no answer. So:

- **`ask` (default): two dialogs.** First our dialog ("The owner wants to view this screen / control this computer", Allow and Deny, Deny after 30 s), then, after Allow, the portal dialog with `persist_mode = 0`, so nothing is remembered. Cancel in the portal dialog ends with `End(DeniedAtDevice)`. No answer in the portal dialog for 30 s ends with `End(NotAnswered)` and closes the portal session. Whether closing the session also closes the dialog on each backend is not verified. Why keep ours: it names the owner and the mode, and it keeps one rule on every OS. The cost: two clicks for the person at the device.
- **`allow`: one portal dialog, once.** Our dialog is skipped, as today. The helper asks with `persist_mode = 2` and keeps the token it gets in a file only the user can read (`$XDG_STATE_HOME/devicemesh/portal-token`, mode 0600). Each session passes the token and stores the new one. On GNOME 45+ and KDE 6.1.1+ later sessions start with no prompt, until the person revokes it in the desktop or the token fails. When the setting goes back to `ask`, the helper deletes its token file at the next stream. The grant in the desktop's permission store stays until the person removes it there; the helper never uses it with `ask`.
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

Run time, `.deb` Recommends: `libpipewire-0.3-0t64 | libpipewire-0.3-0` (Ubuntu 24.04 has the first, 942 KiB, it depends on `libspa-0.2-modules`) and `xdg-desktop-portal`. `.rpm` Recommends: `pipewire-libs` and `xdg-desktop-portal` (Fedora names, not verified). The backend (`-gnome`, `-kde`, `-wlr`) comes with the desktop. Recommends, not Depends: a server or an X11 desktop never runs the Wayland program, and a missing library only stops that program, which the autostart script logs.

## Consequences

- Wayland sessions on GNOME and KDE can be viewed and controlled, with the desktop's own consent on top of ours.
- Linux gets its first C library in a DeviceMesh program, and CI and the release need two more packages.
- `allow` is weaker on Wayland than on X11, Windows or macOS: the first session needs a person, and a failed token needs one again.
- The owner picks among the screens the person at the device granted, not among all monitors.
- Tests on a real compositor with a dialog need the owner's devices; CI covers only parts (below).

## Test plan

- Unit tests (any OS): HID to evdev table; portal streams to the monitor list; the consent rules for `ask` and `allow` with a fake portal (Cancel, no answer, token stored, token refused, token deleted with `ask`); `LockedHint` handling; the autostart script choosing the program by `XDG_SESSION_TYPE`.
- CI, view mode (to try in Plan step 1): `ubuntu-24.04` with `sway` 1.9 headless (`WLR_BACKENDS=headless`), `pipewire`, `wireplumber`, `xdg-desktop-portal` and `xdg-desktop-portal-wlr` 0.7.1 with `chooser_type = none`, all in `dbus-run-session`. The wlr chooser makes no dialog, so the Wayland program can open a ScreenCast session and send tiles to a fake agent. Whether this runs on a GitHub runner without a GPU is not verified.
- Weston (`weston --backend=headless`) is not useful here: no portal backend for Weston is known to us (not verified).
- GNOME in CI: `mutter --headless --wayland --no-x11 --virtual-monitor 1024x768` runs headless (gnome-remote-desktop's own tests use it), but `xdg-desktop-portal-gnome` would show a dialog that nothing in CI can answer. Not planned for CI.
- By hand on the owner's devices: GNOME 46+ and Plasma 6 on Wayland; view and control; Allow, Deny and no answer in both dialogs; `allow` with a token across a sign-out and a reboot; revoke in the desktop settings; the lock screen; the indicator on top; sway for view only.

## Plan (steps, each one or more PRs)

1. Spike in `spikes/desktop-capture`: ScreenCast and RemoteDesktop with `ashpd` and `pipewire` on GNOME and KDE (frame rate, CPU, shared memory buffers, restore token across a reboot, `Notify*` input), and the sway CI job. Results go into this ADR. About 2 to 3 days.
2. The Wayland program: portal session, PipeWire frames into the tiler, the monitor list from the streams, possibly the protocol change. About 3 to 4 days.
3. Input with `Notify*` and the evdev table. About 1 to 2 days.
4. Consent on Wayland: the second dialog, the token file, `LockedHint`, the end reason for "no portal". About 2 days.
5. CI and release packages: build packages, Recommends, the autostart script, the install tests. About 2 days.
6. Docs: SECURITY.md, THREAT_MODEL.md (T32, T33), DEPENDENCIES.md, TESTING.md. About 1 day.
7. Later, own PR: EIS through `reis` when needed.

Total about two to three weeks of work, plus the owner's tests on real desktops.

## Questions for the owner (answered)

1. Is Option A right, with Option C (private Mutter and KWin APIs) left for a later ADR only if unattended first sessions or the sign-in screen become a need?
2. With `ask`, is it right to show our dialog and then the portal dialog (two clicks for the person at the device)?
3. With `allow`, may the helper keep the portal's restore token in the user's folder, accepting threat T32, and is a hard link to `libpipewire` in a separate Wayland program (with two new CI packages) acceptable?

The owner accepted this ADR on 2026-12-15 (task chat: "Qəbul edirəm"), with the answer offered: start with the spike, view and control on GNOME and KDE through xdg-desktop-portal. This answers yes to all three questions, including the two new CI build packages (`libpipewire-0.3-dev`, `libclang-dev`).

## Not verified

The KWin version with EIS; whether `xdg-desktop-portal` 1.18.4 has RemoteDesktop version 2; the exact GNOME and KDE dialog text and when a "remember" option shows; whether closing the portal session closes its dialog; shared memory buffers on every backend; `LockedHint` on every desktop; Xwayland windows kept on top by Mutter and KWin; the portal in the GDM greeter; whether Mutter limits callers of its private API; the GNOME Shell screenshot restriction for GNOME 46; libclang on the GitHub runner images; the sway CI job on a runner without a GPU; a portal backend for Weston; Fedora package names; how fast desktops drop the X11 session.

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
- Crate sources read locally: `ashpd` 0.14.3, `pipewire` and `pipewire-sys` 0.10.1, `libspa` 0.10.1, `zbus` 6.6.0, `xcap` 0.10.1, `winit` 0.30.13; `reis` 0.7.1 from https://crates.io/crates/reis
