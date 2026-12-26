//! `devicemesh-desktop [--socket PATH] [--session N]`: the desktop helper (ADR 0026, ADR 0027).
//! It connects to the local agent and serves its session until it is stopped ([`app`]).
//!
//! [`app`]: devicemesh_desktop::app

// Windows: no console window behind the dialogs and the send window.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

fn main() -> ExitCode {
    devicemesh_desktop::app::main("devicemesh-desktop", |_session| {
        devicemesh_desktop::os_backend()
    })
}
