//! Windows FFI for the desktop helper (ADR 0027 Decision 4).
//!
//! The agent uses this crate to create the helper pipe, to list the sessions of
//! the device, to find the session and process of a pipe client, and to start
//! the helper in a session, to end a ready action with what it started, to read a ready action's
//! output in the OEM code page, and to switch the
//! console to UTF-8 for the QR code of `devicemesh-agent join`; the helper uses it to follow the input desktop and to read the
//! clipboard's text when the viewer asks.
//! Every call into Windows is here, behind a safe API.
//! On other systems the crate is empty.

// The rules are plain functions, so their tests also run on Linux and macOS.
#[cfg_attr(not(windows), allow(dead_code))]
mod rules;

#[cfg(windows)]
mod win;

#[cfg(windows)]
pub use win::{
    Child, InputDesktop, Job, KnownFolder, ProcessTree, SessionInfo, UserToken, check_admin_folder,
    client_session_and_pid, clipboard_text, code_page_text, current_session, downloads_folder,
    input_desktop_name, known_folder, lock_workstation, move_mouse, oem_code_page, oem_text,
    pipe_server, pipe_server_session, sessions, set_console_utf8, spawn_as_user, spawn_in_session,
    user_pipe_next, user_pipe_server,
};
