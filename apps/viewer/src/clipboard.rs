//! Copy and paste text through the clipboard tools of the OS.
//!
//! eframe's own clipboard needs `clipboard-win` (BSL-1.0) on Windows, which `deny.toml` does not
//! allow, so the viewer runs the tools that come with the OS: `clip.exe` and PowerShell on Windows,
//! `pbcopy` and `pbpaste` on macOS, and `wl-copy`/`wl-paste`, `xclip` or `xsel` on Linux if one is
//! installed. Only the add code and the link pass through here; neither is a secret.

use std::io::Write;
use std::process::{Command, Stdio};

/// Put `text` on the clipboard.
pub fn copy(text: &str) -> Result<(), String> {
    let mut last = String::new();
    for (program, args) in copy_tools() {
        // stdout goes nowhere: xclip and wl-copy leave a process behind that keeps the selection,
        // and it would hold a pipe open.
        let mut cmd = command(&program, &args);
        cmd.stdin(Stdio::piped()).stdout(Stdio::null());
        match run(&mut cmd, Some(text)) {
            Ok(_) => return Ok(()),
            Err(e) => last = e,
        }
    }
    Err(no_tool(&last))
}

/// The text on the clipboard.
pub fn paste() -> Result<String, String> {
    let mut last = String::new();
    for (program, args) in paste_tools() {
        let mut cmd = command(&program, &args);
        cmd.stdin(Stdio::null()).stdout(Stdio::piped());
        match run(&mut cmd, None) {
            Ok(out) => return Ok(out.trim().to_owned()),
            Err(e) => last = e,
        }
    }
    Err(no_tool(&last))
}

fn no_tool(last: &str) -> String {
    if cfg!(any(windows, target_os = "macos")) {
        format!("The clipboard did not work: {last}")
    } else {
        "The clipboard needs wl-clipboard, xclip or xsel. Install one, or type the text.".into()
    }
}

fn run(cmd: &mut Command, input: Option<&str>) -> Result<String, String> {
    let mut child = cmd
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    if let Some(text) = input
        && let Some(mut stdin) = child.stdin.take()
    {
        stdin
            .write_all(text.as_bytes())
            .map_err(|e| e.to_string())?;
        // Dropping stdin closes it, so the tool sees the end of the text.
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("exit status {}", out.status));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(windows)]
fn command(program: &str, args: &[&str]) -> Command {
    use std::os::windows::process::CommandExt;
    /// No console window flashes up.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = Command::new(program);
    cmd.args(args).creation_flags(CREATE_NO_WINDOW);
    cmd
}

#[cfg(not(windows))]
fn command(program: &str, args: &[&str]) -> Command {
    let mut cmd = Command::new(program);
    cmd.args(args);
    cmd
}

#[cfg(windows)]
fn system32(name: &str) -> String {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    format!(r"{root}\System32\{name}")
}

#[cfg(windows)]
fn copy_tools() -> Vec<(String, Vec<&'static str>)> {
    vec![(system32("clip.exe"), vec![])]
}

#[cfg(windows)]
fn paste_tools() -> Vec<(String, Vec<&'static str>)> {
    vec![(
        system32(r"WindowsPowerShell\v1.0\powershell.exe"),
        vec![
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Get-Clipboard -Raw",
        ],
    )]
}

#[cfg(target_os = "macos")]
fn copy_tools() -> Vec<(String, Vec<&'static str>)> {
    vec![("/usr/bin/pbcopy".into(), vec![])]
}

#[cfg(target_os = "macos")]
fn paste_tools() -> Vec<(String, Vec<&'static str>)> {
    vec![("/usr/bin/pbpaste".into(), vec![])]
}

#[cfg(not(any(windows, target_os = "macos")))]
fn copy_tools() -> Vec<(String, Vec<&'static str>)> {
    let mut tools = Vec::new();
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        tools.push(("wl-copy".into(), vec![]));
    }
    tools.push(("xclip".into(), vec!["-selection", "clipboard", "-in"]));
    tools.push(("xsel".into(), vec!["--clipboard", "--input"]));
    tools
}

#[cfg(not(any(windows, target_os = "macos")))]
fn paste_tools() -> Vec<(String, Vec<&'static str>)> {
    let mut tools = Vec::new();
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        tools.push(("wl-paste".into(), vec!["--no-newline"]));
    }
    tools.push(("xclip".into(), vec!["-selection", "clipboard", "-out"]));
    tools.push(("xsel".into(), vec!["--clipboard", "--output"]));
    tools
}
