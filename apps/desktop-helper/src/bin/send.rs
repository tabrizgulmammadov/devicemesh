//! `devicemesh-send FILE...`: the "Send with DeviceMesh" window ([`devicemesh_desktop::send`]).
//! The same as `devicemesh-desktop --send`, built as a Windows GUI program so that Explorer's
//! right-click menu opens no console window for it.

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

fn main() -> ExitCode {
    devicemesh_desktop::app::send_main(std::env::args().skip(1).collect())
}
