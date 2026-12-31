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

const OPTIONS: &str = "[--socket PATH] [--session N] [--file-pipe NAME] [--send PATH...]

  --socket PATH  the agent's helper pipe (default: /run/devicemesh/desktop.sock on Linux,
                 /var/run/devicemesh/desktop.sock on macOS, \\\\.\\pipe\\devicemesh-desktop on Windows)
  --session N    the session this helper serves (Windows: required, the agent passes it;
                 Linux: default XDG_SESSION_ID)
  --file-pipe NAME
                 Windows: save one file from the agent in this user's Downloads and exit
                 (the agent starts it as the signed-in user)
  --send PATH... send these files to another of the owner's devices: a window asks which
                 (the \"Send with DeviceMesh\" menu item runs this)";

struct Args {
    socket: Option<String>,
    session: Option<String>,
    file_pipe: Option<String>,
    send: Option<Vec<String>>,
}

fn parse(program: &str, mut args: impl Iterator<Item = String>) -> Result<Option<Args>, String> {
    let mut out = Args {
        socket: None,
        session: None,
        file_pipe: None,
        send: None,
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => out.socket = Some(args.next().ok_or("--socket needs a path")?),
            "--session" => out.session = Some(args.next().ok_or("--session needs a value")?),
            "--file-pipe" => {
                out.file_pipe = Some(args.next().ok_or("--file-pipe needs a pipe name")?);
            }
            // The rest are file names, whatever they look like.
            "--send" => {
                out.send = Some(args.by_ref().collect());
                break;
            }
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

/// `--file-pipe`: take one file from the agent on `pipe`, save it in this user's Downloads and
/// exit once the dialogs are closed. Windows only: the agent starts this process as the user,
/// so the file is written with the user's rights.
fn save_one_file(pipe: &str) -> ExitCode {
    if !pipe.starts_with(r"\\.\pipe\devicemesh-file-") {
        eprintln!("--file-pipe: not a DeviceMesh file pipe");
        return ExitCode::from(2);
    }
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
    let endpoint = Endpoint::Pipe(pipe.to_owned());
    let worker = std::thread::Builder::new()
        .name("file".into())
        .spawn(move || {
            runtime.block_on(async move {
                let io = endpoint
                    .connect()
                    .await
                    .map_err(|e| format!("connect: {e}"))?;
                let places = crate::file::Places::user();
                if let Some(dir) = places.get(devicemesh_protocol::Folder::Downloads) {
                    crate::file::clean(dir);
                }
                crate::file::receive(io, places, &ui).await
            })
        });
    let worker = match worker {
        Ok(w) => w,
        Err(e) => {
            log(&format!("file thread: {e}"));
            return ExitCode::FAILURE;
        }
    };
    // Shows the question and the note; returns once the file thread dropped its handles.
    ui_loop.run();
    match worker.join() {
        Ok(Ok(name)) => {
            log(&format!("file saved as {name}"));
            ExitCode::SUCCESS
        }
        Ok(Err(e)) => {
            log(&format!("file not saved: {e}"));
            ExitCode::FAILURE
        }
        Err(_) => ExitCode::FAILURE,
    }
}

/// `devicemesh-send FILE...`: the files, or `--version`.
pub fn send_main(args: Vec<String>) -> ExitCode {
    if args.len() == 1 && matches!(args[0].as_str(), "--version" | "-V") {
        println!("devicemesh-send {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    send_files(args)
}

/// `--send`: the "Send with DeviceMesh" window. The agent work runs on its own thread; the
/// window runs here, on the main thread.
fn send_files(paths: Vec<String>) -> ExitCode {
    use crate::send::{Shared, View};
    if paths.is_empty() {
        eprintln!("--send needs at least one file");
        return ExitCode::from(2);
    }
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
    let view: Shared = Arc::new(std::sync::Mutex::new(View::Connecting));
    let (picks, picked) = tokio::sync::mpsc::unbounded_channel();
    let worker = {
        let view = view.clone();
        std::thread::Builder::new()
            .name("send".into())
            .spawn(move || runtime.block_on(crate::send::run(paths, view, picked)))
    };
    let worker = match worker {
        Ok(w) => w,
        Err(e) => {
            log(&format!("send thread: {e}"));
            return ExitCode::FAILURE;
        }
    };
    // A joining process hands its files to the first window and shows none of its own.
    let quiet = std::time::Instant::now() + crate::send::GATHER * 3;
    while std::time::Instant::now() < quiet {
        if matches!(view.lock().map(|v| v.clone()), Ok(View::Quit)) || worker.is_finished() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    if !matches!(view.lock().map(|v| v.clone()), Ok(View::Quit)) {
        ui::send_window(view.clone(), picks.clone());
    }
    // Closing the window cancels the work; it ends at its next step.
    let _ = picks.send(crate::send::Pick::Cancel);
    drop(picks);
    let _ = worker.join();
    match view.lock().map(|v| v.clone()) {
        Ok(View::Error(e)) => {
            log(&format!("not sent: {e}"));
            ExitCode::FAILURE
        }
        _ => ExitCode::SUCCESS,
    }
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
    if let Some(pipe) = args.file_pipe {
        return save_one_file(&pipe);
    }
    if let Some(paths) = args.send {
        return send_files(paths);
    }
    crate::send::nautilus_script();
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Result<Option<Args>, String> {
        parse("devicemesh-desktop", list.iter().map(|s| (*s).to_owned()))
    }

    #[test]
    fn send_takes_every_later_argument_as_a_file() {
        let a = args(&["--send", "a.txt", "--help", "b c.pdf"])
            .unwrap()
            .unwrap();
        assert_eq!(
            a.send.unwrap(),
            vec!["a.txt".to_owned(), "--help".into(), "b c.pdf".into()]
        );
    }

    #[test]
    fn the_file_pipe_is_its_own_mode() {
        let a = args(&["--file-pipe", r"\\.\pipe\devicemesh-file-0011"])
            .unwrap()
            .unwrap();
        assert_eq!(
            a.file_pipe.as_deref(),
            Some(r"\\.\pipe\devicemesh-file-0011")
        );
        assert!(args(&["--file-pipe"]).is_err());
        // Only the agent's file pipes: never the helper pipe or another program's.
        assert_eq!(
            save_one_file(r"\\.\pipe\devicemesh-desktop"),
            ExitCode::from(2)
        );
    }
}
