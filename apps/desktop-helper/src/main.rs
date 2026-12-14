//! `devicemesh-desktop [--socket PATH] [--session N]`: the desktop helper (ADR 0026, ADR 0027).
//! It connects to the local agent and serves its session until it is stopped.
//!
//! The main thread shows the consent dialog and the indicator (macOS needs windows there); the
//! agent connection runs on its own thread. It exits with status 75 when an upgrade replaced its
//! program file while no stream ran (`devicemesh_desktop::upgrade`), so that its starter runs the
//! new program.

use devicemesh_desktop::consent::Ui;
use devicemesh_desktop::control::{Endpoint, hello, run};
use devicemesh_desktop::upgrade::{Program, REPLACED};
use devicemesh_desktop::{log, os_backend, ui};
use std::process::ExitCode;
use std::sync::Arc;

const USAGE: &str = "usage: devicemesh-desktop [--socket PATH] [--session N]

  --socket PATH  the agent's helper pipe (default: /run/devicemesh/desktop.sock on Linux,
                 /var/run/devicemesh/desktop.sock on macOS, \\\\.\\pipe\\devicemesh-desktop on Windows)
  --session N    the session this helper serves (Windows: required, the agent passes it;
                 Linux: default XDG_SESSION_ID)";

struct Args {
    socket: Option<String>,
    session: Option<String>,
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Option<Args>, String> {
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
                println!("devicemesh-desktop {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    Ok(Some(out))
}

fn main() -> ExitCode {
    let args = match parse(std::env::args().skip(1)) {
        Ok(Some(args)) => args,
        Ok(None) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let hello = match hello(args.session.as_deref()) {
        Ok(hello) => hello,
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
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
    let program = Program::current();
    log(&format!("serving {endpoint:?}"));
    let agent = std::thread::Builder::new()
        .name("agent".into())
        .spawn(move || runtime.block_on(run(endpoint, hello, os_backend(), ui, program)));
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
