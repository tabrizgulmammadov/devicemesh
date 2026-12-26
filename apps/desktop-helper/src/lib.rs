//! `devicemesh-desktop`, the desktop helper (ADR 0026 and ADR 0027).
//!
//! It runs in one session of the device, talks only to the local agent over the helper pipe,
//! lists the session's monitors, sends the chosen monitor as changed zstd tiles and applies the
//! viewer's input. It never opens a network socket.
//!
//! The core ([`tiler`], [`input`], [`stream`], [`control`], [`consent`], [`desktop`]) needs no
//! screen and is tested with fakes. [`evdev`] maps keys and mouse buttons to Linux evdev codes
//! for the Wayland portal (ADR 0028); it needs no OS either. The OS parts: X11 on Linux (`x11`),
//! `xcap` and `enigo` on Windows and macOS (`native`), and the consent dialog and indicator
//! windows ([`ui`], egui on every OS). [`upgrade`] makes a helper that an upgrade replaced exit,
//! so that its starter runs the new program.
//! [`wayland_consent`] and [`restore_token`] hold the consent rules of the Wayland program (ADR
//! 0028): the portal dialog, the stored restore token and logind's `LockedHint`.
//!
//! The second Linux program, `devicemesh-desktop-wayland` (ADR 0028), is the same crate with the
//! feature `wayland`: the portal, PipeWire and logind in `wayland`, everything else shared
//! ([`app`] is the command line of both).

pub mod app;
pub mod capture;
pub mod consent;
pub mod control;
pub mod desktop;
pub mod evdev;
pub mod file;
pub mod input;
pub mod keys;
pub mod restore_token;
pub mod send;
pub mod stream;
pub mod tiler;
pub mod ui;
pub mod upgrade;
pub mod video;
pub mod wayland_consent;
pub mod winlock;

#[cfg(any(windows, target_os = "macos"))]
pub mod native;
#[cfg(all(target_os = "linux", feature = "wayland"))]
pub mod wayland;
#[cfg(all(unix, not(target_os = "macos")))]
pub mod x11;

/// The backend of this OS.
pub fn os_backend() -> std::sync::Arc<dyn control::Backend> {
    #[cfg(all(unix, not(target_os = "macos")))]
    return std::sync::Arc::new(x11::X11);
    #[cfg(any(windows, target_os = "macos"))]
    return std::sync::Arc::new(native::Native);
}

/// One line on standard error. The helper has no log file of its own; the session's launcher
/// (systemd user journal, launchd, the agent on Windows) keeps it.
pub fn log(line: &str) {
    eprintln!("devicemesh-desktop: {line}");
}
