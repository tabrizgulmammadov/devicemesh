//! The viewer app of DeviceMesh (ADR 0026, Decision 3).
//!
//! [`session`] runs one remote desktop session without a window, so tests can drive it.
//! [`keymap`] turns egui keys into USB HID usage IDs. [`config`] keeps the viewer key.
//! The window itself is in `main.rs`.

pub mod config;
pub mod keymap;
pub mod session;
