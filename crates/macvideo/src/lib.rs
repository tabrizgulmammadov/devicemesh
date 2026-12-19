//! macOS FFI for the desktop helper: H.264 with VideoToolbox (ADR 0034).
//!
//! [`Encoder`] takes BGRA frames of one size and gives each encoded frame as its NAL units in
//! AVCC (each after its length) and, for a key frame, the SPS and PPS. The helper turns them into
//! Annex B. On other systems the crate is empty.

#[cfg(target_os = "macos")]
mod mac;

#[cfg(target_os = "macos")]
pub use mac::{Encoder, Frame};
