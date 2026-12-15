//! The command line of both helper programs: `devicemesh-desktop` (X11, Windows, macOS) and
//! `devicemesh-desktop-wayland` (ADR 0028). Each connects to the local agent and serves its
//! session until it is stopped.
//!
//! The main thread shows the consent dialog and the indicator (macOS needs windows there); the
//! agent connection runs on its own thread. It exits with status 75 when an upgrade replaced its
//! program file while no stream ran ([`crate::upgrade`]), so that its starter runs the new
//! program.

use crate::consent::Ui;
use crate::control::{Backend, Endpoint, hello, run};
use crate::upgrade::{Program, REPLACED};
use crate::{log, ui};
use std::process::ExitCode;
use std::sync::Arc;

const OPTIONS: &str = "[--socket PATH] [--session N]

  --socket PATH  the agent's helper pipe (default: /run/devicemesh/desktop.sock on Linux,
                 /var/run/devicemesh/desktop.sock on macOS, \\\\.\\pipe\\devicemesh-desktop on Windows)
  --session N    the session this helper serves (Windows: required, the agent passes it;
                 Linux: default XDG_SESSION_ID)";

struct Args {
    socket: Option<String>,
    session: Option<String>,
}

fn parse(program: &str, mut args: impl Iterator<Item = String>) -> Result<Option<Args>, String> {
    let mut out = Args {
        socket: None,
        session: None,
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => out.socket = Some(args.next().ok_or("--socket needs a path")?),
            "--session" => out.session = Some(args.next().ok_or("--session needs a value")?),
            "--help" | "-h" => return Ok(None),
            "--version" | "-V" => {
                println!("{program} {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    Ok(Some(out))
}

/// Run the helper `program` until an upgrade replaced it. `backend` makes the screen and input
/// from the `--session` value, if one was given.
pub fn main(program: &str, backend: impl FnOnce(Option<&str>) -> Arc<dyn Backend>) -> ExitCode {
    let usage = format!("usage: {program} {OPTIONS}");
    let args = match parse(program, std::env::args().skip(1)) {
        Ok(Some(args)) => args,
        Ok(None) => {
            println!("{usage}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("{e}\n{usage}");
            return ExitCode::from(2);
        }
    };
    let hello = match hello(args.session.as_deref()) {
        Ok(hello) => hello,
        Err(e) => {
            eprintln!("{e}\n{usage}");
            return ExitCode::from(2);
        }
    };
    let backend = backend(args.session.as_deref());
    let endpoint = args
        .socket
        .as_deref()
        .map_or_else(Endpoint::default_for_os, Endpoint::from_arg);
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            log(&format!("runtime: {e}"));
            return ExitCode::FAILURE;
        }
    };
    let (windows, ui_loop) = ui::windows();
    let ui = Ui {
        dialog: Arc::new(windows.clone()),
        indicator: Arc::new(windows),
    };
    // Noted before the first connection, while the file is still the one this process runs.
    let current = Program::current();
    log(&format!("serving {endpoint:?}"));
    let agent = std::thread::Builder::new()
        .name("agent".into())
        .spawn(move || runtime.block_on(run(endpoint, hello, backend, ui, current)));
    let agent = match agent {
        Ok(agent) => agent,
        Err(e) => {
            log(&format!("agent thread: {e}"));
            return ExitCode::FAILURE;
        }
    };
    // Returns only when the agent thread is gone: it returns only after an upgrade.
    ui_loop.run();
    match agent.join() {
        Ok(_replaced) => ExitCode::from(REPLACED),
        Err(_) => ExitCode::FAILURE,
    }
}
