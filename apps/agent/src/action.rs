//! The owner's ready actions (`action_list`, `run_action`): programs that the `[actions]` table of
//! this device's `config.toml` names. The bot sends a name only; the program, its arguments and
//! its time come from the file on this device, which only someone with the right to change it can
//! write. The program starts directly, without a shell, as the agent's own account. At its time
//! the program and what it started stop together ([`Tree`]).
//!
//! ```toml
//! [actions.restart-web]
//! program = "/usr/bin/systemctl"
//! args = ["--no-ask-password", "restart", "nginx.service"]
//! timeout_secs = 120
//! ```
//!
//! On Linux the unit's `NoNewPrivileges=yes` keeps `sudo` and other set-user-ID programs from
//! getting root rights; systemctl asks systemd over D-Bus instead, and a polkit rule of the owner
//! allows that one unit and verb (README, Ready actions; checked in the agent-service workflow).

use crate::{AgentError, Paths};
use devicemesh_protocol::{
    ACTION_DEFAULT_TIMEOUT_SECS, ACTION_MAX_TIMEOUT_SECS, ActionListing, ActionName,
    MAX_ACTION_OUTPUT, MAX_ACTIONS, OpState,
};
use devicemesh_store::StoreError;
use serde::Deserialize;
use std::collections::HashSet;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Most arguments of one entry, and the longest argument in bytes.
pub const MAX_ARGS: usize = 64;
pub const MAX_ARG: usize = 4096;
/// Bytes of output kept while the program runs: the end of it. More than enough for
/// [`MAX_ACTION_OUTPUT`] characters.
const KEEP_BYTES: usize = 64 * 1024;
/// After the program ended, how long its output may still come (a child it started can hold the
/// pipes open).
const DRAIN: Duration = Duration::from_secs(2);

/// One entry of `[actions]` as written.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    program: PathBuf,
    #[serde(default)]
    args: Vec<String>,
    timeout_secs: Option<u64>,
}

/// A checked action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub name: ActionName,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub timeout: Duration,
}

/// The valid actions of an `[actions]` table, by name, and a short reason for each entry left
/// out. A bad entry never stops the agent or the other entries.
pub fn parse(table: &toml::Table) -> (Vec<Action>, Vec<String>) {
    let mut actions = Vec::new();
    let mut bad = Vec::new();
    for (key, value) in table {
        match check(key, value) {
            Ok(a) if actions.len() < MAX_ACTIONS => actions.push(a),
            Ok(_) => bad.push(format!("{key}: more than {MAX_ACTIONS} actions")),
            Err(why) => bad.push(format!("{}: {why}", short(key, 40))),
        }
    }
    (actions, bad)
}

fn check(key: &str, value: &toml::Value) -> Result<Action, String> {
    let name = ActionName::new(key)
        .map_err(|_| "the name must be 1 to 32 characters: a-z, 0-9 and -".to_owned())?;
    let entry: Entry = value
        .clone()
        .try_into()
        .map_err(|e: toml::de::Error| short(e.message(), 120))?;
    if !entry.program.is_absolute() {
        return Err("program must be a full path".into());
    }
    if entry.args.len() > MAX_ARGS {
        return Err(format!("more than {MAX_ARGS} arguments"));
    }
    if entry
        .args
        .iter()
        .any(|a| a.len() > MAX_ARG || a.contains('\0'))
    {
        return Err("an argument is too long or holds a NUL".into());
    }
    let secs = entry.timeout_secs.unwrap_or(ACTION_DEFAULT_TIMEOUT_SECS);
    if !(1..=ACTION_MAX_TIMEOUT_SECS).contains(&secs) {
        return Err(format!(
            "timeout_secs must be 1 to {ACTION_MAX_TIMEOUT_SECS}"
        ));
    }
    Ok(Action {
        name,
        program: entry.program,
        args: entry.args,
        timeout: Duration::from_secs(secs),
    })
}

fn short(text: &str, max: usize) -> String {
    let line = text.lines().next().unwrap_or_default();
    match line.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &line[..i]),
        None => line.to_owned(),
    }
}

/// The `[actions]` table of `config.toml` as it is on disk now: a change needs no restart.
pub fn load(paths: &Paths) -> Result<(Vec<Action>, Vec<String>), AgentError> {
    let text = std::fs::read_to_string(paths.config()).map_err(StoreError::Io)?;
    let file: toml::Table = toml::from_str(&text)
        .map_err(|e| AgentError::Usage(format!("config.toml: {}", short(e.message(), 120))))?;
    Ok(match file.get("actions") {
        Some(toml::Value::Table(t)) => parse(t),
        Some(_) => (Vec::new(), vec!["actions: must be a table".into()]),
        None => (Vec::new(), Vec::new()),
    })
}

/// The output of `action_list`.
pub fn list(paths: &Paths) -> OpState {
    match load(paths) {
        Ok((actions, bad)) => OpState::Completed {
            output: Some(
                serde_json::to_string(&ActionListing {
                    names: actions.iter().map(|a| a.name).collect(),
                    bad,
                })
                .unwrap_or_default(),
            ),
        },
        Err(e) => OpState::Failed {
            reason: e.to_string(),
        },
    }
}

/// The reason when the device's config has no action of the name.
pub const UNKNOWN: &str = "no action of this name in the device's config.toml";
/// The reason when the same action still runs.
pub const RUNNING: &str = "this action is still running";

/// `run_action`: look the name up in the file as it is now and run that entry.
pub fn run_named(paths: &Paths, name: ActionName) -> OpState {
    match load(paths) {
        Ok((actions, _)) => match actions.into_iter().find(|a| a.name == name) {
            Some(a) => run(&a),
            None => OpState::Failed {
                reason: UNKNOWN.into(),
            },
        },
        Err(e) => OpState::Failed {
            reason: e.to_string(),
        },
    }
}

/// Actions that run now: one run of each name at a time.
static RUNNING_NOW: Mutex<Option<HashSet<ActionName>>> = Mutex::new(None);

struct Slot(ActionName);

impl Slot {
    fn take(name: ActionName) -> Option<Self> {
        let mut set = RUNNING_NOW
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Lazy: a `Slot` made and dropped here would lock the set again and free the name.
        set.get_or_insert_with(HashSet::new)
            .insert(name)
            .then(|| Self(name))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut set = RUNNING_NOW
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(s) = set.as_mut() {
            s.remove(&self.0);
        }
    }
}

/// The end of the output: at most [`KEEP_BYTES`] while it runs, and whether its start was cut.
#[derive(Default)]
struct Tail(Vec<u8>, bool);

impl Tail {
    fn push(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
        if self.0.len() > KEEP_BYTES {
            let cut = self.0.len() - KEEP_BYTES;
            self.0.drain(..cut);
            self.1 = true;
        }
    }
}

/// Run one checked action and wait for it, at most its time. Blocking.
pub fn run(action: &Action) -> OpState {
    let Some(_slot) = Slot::take(action.name) else {
        return OpState::Failed {
            reason: RUNNING.into(),
        };
    };
    let mut command = Command::new(&action.program);
    command
        .args(&action.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // No console window flashes up on the desktop of the person at a Windows device.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    // A process group of its own, so that at its time the program and what it started stop
    // together.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => {
            return OpState::Failed {
                reason: format!("the program did not start: {e}"),
            };
        }
    };
    let tree = Tree::of(&child);
    let tail = Arc::new(Mutex::new(Tail::default()));
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let mut readers = 0;
    let pipes: [Option<Box<dyn Read + Send>>; 2] = [
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    ];
    for mut pipe in pipes.into_iter().flatten() {
        let (tail, done) = (tail.clone(), done_tx.clone());
        readers += 1;
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            while let Ok(n) = pipe.read(&mut buf) {
                if n == 0 {
                    break;
                }
                tail.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(&buf[..n]);
            }
            let _ = done.send(());
        });
    }
    drop(done_tx);
    let started = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if started.elapsed() >= action.timeout => {
                timed_out = true;
                tree.end(&mut child);
                break child.wait();
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => break Err(e),
        }
    };
    let drain_until = Instant::now() + DRAIN;
    for _ in 0..readers {
        let left = drain_until.saturating_duration_since(Instant::now());
        if done_rx.recv_timeout(left).is_err() {
            break;
        }
    }
    let output = {
        let t = tail
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        output_tail(&output_text(&t.0, t.1, local_text))
    };
    let with = |head: String| {
        if output.is_empty() {
            head
        } else {
            format!("{head}\n{output}")
        }
    };
    let status = match status {
        Ok(s) => s,
        Err(e) => {
            return OpState::Failed {
                reason: format!("the program's end is not known: {e}"),
            };
        }
    };
    if timed_out {
        return OpState::Failed {
            reason: with(format!("timeout {}", action.timeout.as_secs())),
        };
    }
    match status.code() {
        Some(0) => OpState::Completed {
            output: Some(with("exit 0".into())),
        },
        Some(code) => OpState::Failed {
            reason: with(format!("exit {code}")),
        },
        None => OpState::Failed {
            reason: with(signal_head(&status)),
        },
    }
}

/// A running action's program and the processes it started: on Unix its process group, on
/// Windows a job object.
struct Tree {
    /// The process group, listed in [`GROUPS`] while the program runs.
    #[cfg(unix)]
    group: Option<i32>,
    #[cfg(windows)]
    job: Option<devicemesh_winsession::ProcessTree>,
}

/// After the polite stop of a program (Unix `SIGTERM`, which `sudo` passes on to its command),
/// how long before the group is killed: at the program's time, and when the agent stops.
#[cfg(unix)]
const TERM_GRACE: Duration = Duration::from_secs(2);

/// The process groups of the ready actions that run now, for [`stop_running`].
#[cfg(unix)]
static GROUPS: Mutex<Vec<i32>> = Mutex::new(Vec::new());

#[cfg(unix)]
fn groups() -> std::sync::MutexGuard<'static, Vec<i32>> {
    GROUPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Send `signal` to each process group; ones that are gone are skipped.
#[cfg(unix)]
fn signal_groups(list: &[i32], signal: nix::sys::signal::Signal) -> bool {
    let mut any = false;
    for g in list {
        any |= nix::sys::signal::killpg(nix::unistd::Pid::from_raw(*g), signal).is_ok();
    }
    any
}

impl Tree {
    fn of(child: &std::process::Child) -> Self {
        #[cfg(windows)]
        {
            Self {
                job: devicemesh_winsession::ProcessTree::of(child).ok(),
            }
        }
        #[cfg(unix)]
        {
            // The program is reaped only after the tree drops, so its ID names its group till then.
            let group = i32::try_from(child.id()).ok();
            if let Some(g) = group {
                groups().push(g);
            }
            Self { group }
        }
    }

    /// Stop the program and what it started, then the program itself if that missed it.
    fn end(&self, child: &mut std::process::Child) {
        #[cfg(unix)]
        if let Some(g) = self.group
            && signal_groups(&[g], nix::sys::signal::Signal::SIGTERM)
        {
            std::thread::sleep(TERM_GRACE);
            signal_groups(&[g], nix::sys::signal::Signal::SIGKILL);
        }
        #[cfg(windows)]
        if let Some(job) = &self.job {
            let _ = job.end();
        }
        let _ = child.kill();
    }
}

#[cfg(unix)]
impl Drop for Tree {
    fn drop(&mut self) {
        if let Some(g) = self.group {
            groups().retain(|x| *x != g);
        }
    }
}

/// The agent stops: stop the ready actions that still run, with what they started, as the
/// service manager did before each action had a process group of its own (launchd kills only
/// the agent's group). On Windows a running action keeps running, as before. Returns how many
/// there were.
pub fn stop_running() -> usize {
    #[cfg(unix)]
    {
        let list = groups().clone();
        if signal_groups(&list, nix::sys::signal::Signal::SIGTERM) {
            std::thread::sleep(TERM_GRACE);
            signal_groups(&list, nix::sys::signal::Signal::SIGKILL);
        }
        list.len()
    }
    #[cfg(not(unix))]
    {
        0
    }
}

#[cfg(unix)]
fn signal_head(status: &std::process::ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    status
        .signal()
        .map_or_else(|| "exit unknown".into(), |s| format!("signal {s}"))
}

#[cfg(not(unix))]
fn signal_head(_: &std::process::ExitStatus) -> String {
    "exit unknown".into()
}

/// The output's bytes as text: UTF-8 when they are, else what `local` makes of them (Windows:
/// the OEM code page), else UTF-8 with U+FFFD for the bad bytes. `cut`: the start was dropped
/// ([`Tail`]), so the bytes may begin inside a UTF-8 character; those few bytes are skipped.
fn output_text(bytes: &[u8], cut: bool, local: impl Fn(&[u8]) -> Option<String>) -> String {
    let skip = if cut {
        bytes
            .iter()
            .take(3)
            .take_while(|b| **b & 0xC0 == 0x80)
            .count()
    } else {
        0
    };
    match std::str::from_utf8(&bytes[skip..]) {
        Ok(text) => return text.to_owned(),
        // Only the end is short of a character, as when the program was stopped mid-write.
        Err(e) if e.error_len().is_none() => {
            return String::from_utf8_lossy(&bytes[skip..]).into_owned();
        }
        Err(_) => {}
    }
    local(bytes).unwrap_or_else(|| String::from_utf8_lossy(bytes).into_owned())
}

/// cmd.exe and Windows PowerShell 5.1 write to a pipe in the console code page, which for the
/// new console of an action is the system's OEM code page (437, 857, 866 …), not UTF-8.
#[cfg(windows)]
fn local_text(bytes: &[u8]) -> Option<String> {
    devicemesh_winsession::oem_text(bytes)
}

#[cfg(not(windows))]
fn local_text(_: &[u8]) -> Option<String> {
    None
}

/// The last [`MAX_ACTION_OUTPUT`] characters of the output, without NULs and without blank lines
/// at its ends. A cut start begins with `…`.
pub fn output_tail(text: &str) -> String {
    let text = text.replace('\0', "");
    let text = text.trim_matches(|c: char| c == '\n' || c == '\r');
    let count = text.chars().count();
    if count <= MAX_ACTION_OUTPUT {
        return text.to_owned();
    }
    let skip = count - (MAX_ACTION_OUTPUT - 1);
    let start = text.char_indices().nth(skip).map_or(text.len(), |(i, _)| i);
    format!("…{}", &text[start..])
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn table(text: &str) -> toml::Table {
        let file: toml::Table = toml::from_str(text).unwrap();
        match file.get("actions") {
            Some(toml::Value::Table(t)) => t.clone(),
            _ => toml::Table::new(),
        }
    }

    /// A full path on this system, in a TOML literal string (`'…'`) so Windows backslashes stay.
    const ABS: &str = if cfg!(windows) {
        r"C:\Windows\System32\whoami.exe"
    } else {
        "/bin/true"
    };

    fn with_abs(text: &str) -> String {
        text.replace("{ABS}", ABS)
    }

    #[test]
    fn valid_entries_are_actions_and_bad_ones_are_named() {
        let (actions, bad) = parse(&table(&with_abs(
            r#"
            [actions.restart-web]
            program = '{ABS}'
            args = ["restart", "nginx"]
            timeout_secs = 120

            [actions.clear-cache]
            program = '{ABS}'

            [actions.Upper]
            program = '{ABS}'

            [actions.relative]
            program = "systemctl"

            [actions.too-long]
            program = '{ABS}'
            timeout_secs = 601

            [actions.zero]
            program = '{ABS}'
            timeout_secs = 0

            [actions.extra]
            program = '{ABS}'
            shell = true

            [actions.no-program]
            args = ["x"]
            "#,
        )));
        let names: Vec<&str> = actions.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["clear-cache", "restart-web"]);
        let web = &actions[1];
        assert_eq!(web.args, ["restart", "nginx"]);
        assert_eq!(web.timeout, Duration::from_secs(120));
        assert_eq!(actions[0].timeout, Duration::from_secs(60), "the default");
        assert_eq!(bad.len(), 6, "{bad:?}");
        let said = bad.join("\n");
        for word in [
            "Upper: the name",
            "relative: program must be a full path",
            "too-long: timeout_secs must be 1 to 600",
            "zero: timeout_secs",
            "extra: unknown field",
            "no-program: missing field",
        ] {
            assert!(said.contains(word), "{word} in {said}");
        }
    }

    #[test]
    fn at_most_twenty_actions_are_listed() {
        let mut text = String::new();
        for i in 0..25 {
            text += &format!("[actions.a{i:02}]\nprogram = '{ABS}'\n");
        }
        let (actions, bad) = parse(&table(&text));
        assert_eq!(actions.len(), MAX_ACTIONS);
        assert_eq!(bad.len(), 5);
    }

    #[test]
    fn the_output_keeps_its_last_characters() {
        assert_eq!(output_tail("\nhello\n"), "hello");
        let long = "é".repeat(MAX_ACTION_OUTPUT + 10) + "END";
        let out = output_tail(&long);
        assert_eq!(out.chars().count(), MAX_ACTION_OUTPUT);
        assert!(out.starts_with('…') && out.ends_with("END"));
        assert_eq!(output_tail("a\0b"), "ab");
        let mut t = Tail::default();
        t.push(&vec![b'x'; KEEP_BYTES]);
        t.push(b"tail");
        assert_eq!(t.0.len(), KEEP_BYTES);
        assert!(t.0.ends_with(b"tail"));
    }

    /// A stand-in for the OEM code page 866 of a Russian Windows: only "Привет".
    fn fake_866(bytes: &[u8]) -> Option<String> {
        (bytes == [0x8F, 0xE0, 0xA8, 0xA2, 0xA5, 0xE2]).then(|| "Привет".to_owned())
    }

    #[test]
    fn utf8_comes_first_then_the_local_code_page_then_replacement() {
        let none = |_: &[u8]| None;
        // UTF-8 stays, whatever the local code page.
        assert_eq!(
            output_text("Salam, dünya ə".as_bytes(), false, fake_866),
            "Salam, dünya ə"
        );
        assert_eq!(output_text("Привет".as_bytes(), false, fake_866), "Привет");
        // Not UTF-8: the local code page.
        let cp866 = [0x8F, 0xE0, 0xA8, 0xA2, 0xA5, 0xE2];
        assert_eq!(output_text(&cp866, false, fake_866), "Привет");
        // No local code page (Linux, macOS) or it failed: U+FFFD, as before.
        assert!(output_text(&cp866, false, none).contains('\u{fffd}'));
        // A start cut inside a UTF-8 character is still UTF-8 (the tail of "ə", then "x").
        assert_eq!(output_text(&[0x99, b'x'], true, fake_866), "x");
        assert_eq!(output_text(&[0x99, b'x'], false, none), "\u{fffd}x");
        // An end cut inside a character (stopped mid-write) is still UTF-8.
        assert_eq!(
            output_text(&[b'o', b'k', 0xC9], false, fake_866),
            "ok\u{fffd}"
        );
        // A cut Tail says so.
        let mut t = Tail::default();
        t.push(b"abc");
        assert!(!t.1);
        t.push(&vec![b'x'; KEEP_BYTES]);
        assert!(t.1);
    }

    /// cmd.exe writes `echo` to the pipe in the OEM code page; the result is text again.
    #[cfg(windows)]
    #[test]
    fn cmd_output_in_the_oem_code_page_is_read() {
        let action = Action {
            name: ActionName::new("cmd-echo").unwrap(),
            program: r"C:\Windows\System32\cmd.exe".into(),
            args: vec!["/d".into(), "/c".into(), "echo café".into()],
            timeout: Duration::from_secs(30),
        };
        let OpState::Completed { output: Some(out) } = run(&action) else {
            panic!("cmd did not finish");
        };
        assert!(!out.contains('\u{fffd}'), "{out:?}");
        // "é" is in the OEM code pages of Western and Turkish Windows, such as the CI runner's.
        if matches!(
            devicemesh_winsession::oem_code_page(),
            437 | 850 | 857 | 858
        ) {
            assert_eq!(
                out,
                "exit 0\ncafé",
                "{}",
                devicemesh_winsession::oem_code_page()
            );
        }
    }

    /// This test program itself, run as an action: `--exact NAME` runs one test of it, and the
    /// extra filter `mode-…` (which names no test) says what that child does.
    fn me(test: &str, timeout: Duration, mode: &str) -> Action {
        Action {
            name: ActionName::new(&format!("t-{}", mode.replace('_', "-"))).unwrap(),
            program: std::env::current_exe().unwrap(),
            args: vec![
                "--exact".into(),
                test.into(),
                "--nocapture".into(),
                "--test-threads=1".into(),
                "--ignored".into(),
                format!("mode-{mode}"),
            ],
            timeout,
        }
    }

    /// The child side of the tests below. Ignored, so it runs only when a test starts it.
    #[test]
    #[ignore = "run as a child by the action tests"]
    fn child() {
        let mode = std::env::args()
            .find_map(|a| a.strip_prefix("mode-").map(str::to_owned))
            .unwrap_or_default();
        match mode.as_str() {
            "ok" => println!("ACTION-OUTPUT-OK"),
            "fail" => {
                eprintln!("ACTION-ERROR-SAID");
                std::process::exit(3);
            }
            "sleep" => std::thread::sleep(Duration::from_secs(60)),
            // A program that starts another one and waits: both must stop at the time.
            "tree" => {
                let mut late = me("action::tests::child", Duration::from_secs(1), "late");
                late.args.extend(std::env::args().next_back());
                let mut child = Command::new(&late.program)
                    .args(&late.args)
                    .spawn()
                    .unwrap();
                std::thread::sleep(Duration::from_secs(60));
                let _ = child.wait();
            }
            // Started by "tree": leaves a mark unless it is stopped first.
            "late" => {
                std::thread::sleep(Duration::from_secs(4));
                if let Some(mark) = std::env::args()
                    .next_back()
                    .filter(|a| a.contains("dm-mark"))
                {
                    std::fs::write(mark, b"still ran").unwrap();
                }
            }
            "loud" => {
                let line = "y".repeat(99);
                for _ in 0..2000 {
                    println!("{line}");
                }
                println!("THE-LAST-LINE");
                // Before the test runner's own lines.
                std::process::exit(0);
            }
            _ => {}
        }
    }

    fn run_child(mode: &str, timeout: Duration) -> OpState {
        let _one = serial();
        run(&me("action::tests::child", timeout, mode))
    }

    /// One test at a time runs programs: [`stop_running`] stops every action of this process.
    fn serial() -> std::sync::MutexGuard<'static, ()> {
        static ONE: Mutex<()> = Mutex::new(());
        ONE.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[cfg(unix)]
    #[test]
    fn a_running_action_stops_when_the_agent_stops() {
        let _one = serial();
        let started = Instant::now();
        let sleeper = std::thread::spawn(|| {
            run(&me("action::tests::child", Duration::from_secs(60), "tree"))
        });
        while groups().is_empty() {
            assert!(started.elapsed() < Duration::from_secs(20), "never started");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(stop_running(), 1);
        let OpState::Failed { reason } = sleeper.join().unwrap() else {
            panic!("not failed");
        };
        assert!(reason.starts_with("signal 15"), "{reason}");
        assert!(started.elapsed() < Duration::from_secs(20));
        assert!(groups().is_empty());
        assert_eq!(stop_running(), 0);
    }

    #[test]
    fn a_program_runs_and_its_output_and_exit_code_come_back() {
        let OpState::Completed { output: Some(out) } = run_child("ok", Duration::from_secs(60))
        else {
            panic!("not completed");
        };
        assert!(out.starts_with("exit 0\n"), "{out}");
        assert!(out.contains("ACTION-OUTPUT-OK"), "{out}");

        let OpState::Failed { reason } = run_child("fail", Duration::from_secs(60)) else {
            panic!("not failed");
        };
        assert!(reason.starts_with("exit 3\n"), "{reason}");
        assert!(reason.contains("ACTION-ERROR-SAID"), "stderr too: {reason}");
    }

    #[test]
    fn a_program_past_its_time_is_stopped() {
        let started = Instant::now();
        let OpState::Failed { reason } = run_child("sleep", Duration::from_secs(1)) else {
            panic!("not failed");
        };
        assert!(reason.starts_with("timeout 1"), "{reason}");
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "killed, not waited for"
        );
    }

    #[test]
    fn what_a_program_started_stops_with_it_at_its_time() {
        let mark = std::env::temp_dir().join(format!("dm-mark-{}", std::process::id()));
        let _ = std::fs::remove_file(&mark);
        let mut tree = me("action::tests::child", Duration::from_secs(1), "tree");
        // The child hands the mark's path, its last argument, to its own child.
        tree.args.push(mark.display().to_string());
        let started = Instant::now();
        let state = {
            let _one = serial();
            run(&tree)
        };
        let OpState::Failed { reason } = state else {
            panic!("not failed");
        };
        assert!(reason.starts_with("timeout 1"), "{reason}");
        // The grandchild would write the mark 4 s after it started.
        std::thread::sleep(Duration::from_secs(7).saturating_sub(started.elapsed()));
        assert!(
            !mark.exists(),
            "a program that the action started still ran"
        );
    }

    #[test]
    fn long_output_is_cut_to_its_end() {
        let OpState::Completed { output: Some(out) } = run_child("loud", Duration::from_secs(60))
        else {
            panic!("not completed");
        };
        let body = out.strip_prefix("exit 0\n").unwrap();
        assert_eq!(body.chars().count(), MAX_ACTION_OUTPUT);
        assert!(
            body.starts_with('…') && body.ends_with("THE-LAST-LINE"),
            "{body}"
        );
    }

    #[test]
    fn a_missing_program_and_a_second_run_are_refused() {
        let _one = serial();
        let gone = Action {
            name: ActionName::new("gone").unwrap(),
            program: std::env::temp_dir().join("devicemesh-no-such-program"),
            args: Vec::new(),
            timeout: Duration::from_secs(5),
        };
        let OpState::Failed { reason } = run(&gone) else {
            panic!("not failed");
        };
        assert!(reason.starts_with("the program did not start"), "{reason}");

        let busy = me("action::tests::child", Duration::from_secs(1), "busy");
        let held = Slot::take(busy.name).unwrap();
        assert_eq!(
            run(&busy),
            OpState::Failed {
                reason: RUNNING.into()
            }
        );
        drop(held);
        assert!(matches!(run(&busy), OpState::Completed { .. }));
    }

    #[test]
    fn the_name_is_looked_up_in_the_file_as_it_is_now() {
        let _one = serial();
        let dir = std::env::temp_dir().join(format!("dm-action-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::new(&dir);
        let exe = std::env::current_exe().unwrap();
        let exe = exe.to_str().unwrap().replace('\\', "\\\\");
        std::fs::write(
            paths.config(),
            format!(
                "alias = \"x\"\n[actions.say-ok]\nprogram = \"{exe}\"\nargs = [\"--exact\", \
                 \"action::tests::child\", \"--nocapture\", \"--ignored\", \"mode-ok\"]\n"
            ),
        )
        .unwrap();
        let OpState::Completed { output: Some(json) } = list(&paths) else {
            panic!("no listing");
        };
        let listing: ActionListing = serde_json::from_str(&json).unwrap();
        assert_eq!(listing.names, [ActionName::new("say-ok").unwrap()]);
        assert!(matches!(
            run_named(&paths, ActionName::new("say-ok").unwrap()),
            OpState::Completed { .. }
        ));
        assert_eq!(
            run_named(&paths, ActionName::new("rm-everything").unwrap()),
            OpState::Failed {
                reason: UNKNOWN.into()
            }
        );
        // Without a table: an empty list.
        std::fs::write(paths.config(), "alias = \"x\"\n").unwrap();
        assert_eq!(
            list(&paths),
            OpState::Completed {
                output: Some(r#"{"names":[]}"#.into())
            }
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
