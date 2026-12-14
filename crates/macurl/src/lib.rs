//! macOS FFI for the viewer: `devicemesh-view://` links that macOS opens (ADR 0026 step 7).
//!
//! macOS does not pass an opened link in `argv`. It sends the app an Apple Event
//! (`kInternetEventClass`/`kAEGetURL`), to the app that is already running if there is one,
//! and winit 0.30 has no handler for it. [`install`] registers one. On other systems the
//! crate is empty.

#[cfg(target_os = "macos")]
mod mac;

#[cfg(target_os = "macos")]
pub use mac::install;
