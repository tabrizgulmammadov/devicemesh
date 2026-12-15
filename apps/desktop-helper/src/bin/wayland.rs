//! `devicemesh-desktop-wayland [--socket PATH] [--session N]`: the desktop helper of a Wayland
//! session (ADR 0028). The same helper as `devicemesh-desktop`, with the screen and input of the
//! xdg-desktop-portal and PipeWire. Built with the feature `wayland`; Linux only.

use std::process::ExitCode;

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    use devicemesh_desktop::restore_token::{TokenFile, TokenStore};
    use devicemesh_desktop::wayland::{NoTokenFolder, Wayland};
    use std::sync::Arc;
    devicemesh_desktop::app::main("devicemesh-desktop-wayland", |session| {
        // The portal token of `allow` (ADR 0028), in this user's state folder.
        let tokens: Arc<dyn TokenStore> = match TokenFile::for_this_user() {
            Some(file) => Arc::new(file),
            None => Arc::new(NoTokenFolder),
        };
        // The logind session whose LockedHint the lock rule reads: the one the helper serves.
        let session = session.map(str::to_owned).or_else(|| {
            std::env::var("XDG_SESSION_ID")
                .ok()
                .filter(|s| !s.is_empty())
        });
        Arc::new(Wayland::new(tokens, session))
    })
}

#[cfg(not(target_os = "linux"))]
fn main() -> ExitCode {
    eprintln!("devicemesh-desktop-wayland runs only on Linux");
    ExitCode::from(2)
}
