//! `devicemesh-desktop-wayland [--socket PATH] [--session N]`: the desktop helper of a Wayland
//! session (ADR 0028). The same helper as `devicemesh-desktop`, with the screen and input of the
//! xdg-desktop-portal and PipeWire. Built with the feature `wayland`; Linux only.

use std::process::ExitCode;

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    use devicemesh_desktop::wayland::{Wayland, portal::Forget};
    use std::sync::Arc;
    // ADR 0028 Plan step 4 passes the token store of the consent rules here.
    let backend = Arc::new(Wayland::new(Arc::new(Forget)));
    devicemesh_desktop::app::main("devicemesh-desktop-wayland", backend)
}

#[cfg(not(target_os = "linux"))]
fn main() -> ExitCode {
    eprintln!("devicemesh-desktop-wayland runs only on Linux");
    ExitCode::from(2)
}
