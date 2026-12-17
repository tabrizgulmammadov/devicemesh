//! The viewer app of DeviceMesh (ADR 0026, Decision 3).
//!
//! [`session`] runs one remote desktop session without a window, so tests can drive it.
//! [`keymap`] turns egui keys into USB HID usage IDs. [`config`] keeps the viewer key and the
//! pinned bot key. [`trust`] decides which links the viewer may dial (threat T31). [`note`] is the
//! sentence the window shows the owner.
//! The window itself is in `main.rs`.

pub mod config;
pub mod keymap;
pub mod note;
pub use devicemesh_viewer_session as session;
pub mod trust;

/// The window's renderer. Windows: wgpu on Direct3D 12, which uses WARP (the CPU) when there is no
/// GPU driver; Windows then offers only OpenGL 1.1 and glow needs 2.0. Elsewhere glow: Mesa's
/// llvmpipe on Linux and macOS draw OpenGL without a GPU too. The helper chooses the same.
pub fn renderer() -> eframe::Renderer {
    #[cfg(windows)]
    return eframe::Renderer::Wgpu;
    #[cfg(not(windows))]
    return eframe::Renderer::Glow;
}
