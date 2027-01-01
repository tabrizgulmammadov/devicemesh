//! `devicemesh-agent action list|check|test`: the owner checks the ready actions of this device
//! at the device itself. `list` and `check` only read `config.toml`; `test` runs one action for
//! real, with the same checks of its values as a run from the bot, as the account that starts it.
//! No service, no journals, no network.

use crate::action::{Action, Parsed, TOO_LARGE, UNKNOWN, parse_config, run_with};
use devicemesh_protocol::{
    ActionName, ActionValue, OpState, ParamKind, valid_param_key, values_within_limits,
};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const USAGE: &str = "\
usage:
  devicemesh-agent [--config DIR] action list
  devicemesh-agent [--config DIR] action check
  devicemesh-agent [--config DIR] action test NAME [KEY=VALUE ...]   (Linux and macOS)

DIR is the service's folder when left out. check exits 0 when every entry is valid, else 1.
test runs the program for real and prints its output and exit code.";

/// The folder of the agent's service, where its `config.toml` is.
pub fn service_dir() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(r"C:\ProgramData\DeviceMesh\agent")
    } else if cfg!(target_os = "macos") {
        PathBuf::from("/Library/Application Support/DeviceMesh/agent")
    } else {
        PathBuf::from("/var/lib/devicemesh")
    }
}

/// `config.toml` as text. On Unix a link is not followed and only a regular file is read.
pub fn read_config(dir: &Path) -> Result<String, String> {
    use std::io::Read;
    let path = dir.join("config.toml");
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(nix::libc::O_NOFOLLOW);
    }
    let cannot = || {
        format!(
            "cannot read {}: run as root or as _devicemesh (Windows: as an administrator)",
            path.display()
        )
    };
    let mut file = options.open(&path).map_err(|_| cannot())?;
    if !file.metadata().map_err(|_| cannot())?.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    let mut text = String::new();
    file.read_to_string(&mut text).map_err(|_| cannot())?;
    Ok(text)
}

/// Who runs `test`: whether it is root, and the account's name.
pub struct Runner {
    pub root: bool,
    pub user: String,
}

impl Runner {
    /// The account of this process.
    #[cfg(unix)]
    pub fn current() -> Self {
        let uid = nix::unistd::geteuid();
        let user = nix::unistd::User::from_uid(uid)
            .ok()
            .flatten()
            .map_or_else(|| uid.to_string(), |u| u.name);
        Self {
            root: uid.is_root(),
            user,
        }
    }

    #[cfg(not(unix))]
    pub fn current() -> Self {
        Self {
            root: false,
            user: String::new(),
        }
    }
}

/// Run `action ARGS…` with the config in `dir`; the lines go to `out`. Returns the exit code.
pub fn run(args: &[String], dir: &Path, runner: &Runner, out: &mut impl Write) -> u8 {
    let result = match args.first().map(String::as_str) {
        Some("list") if args.len() == 1 => list(dir, out),
        Some("check") if args.len() == 1 => check(dir, out),
        Some("test") if args.len() >= 2 => test(&args[1], &args[2..], dir, runner, out),
        _ => Err((2, USAGE.to_owned())),
    };
    match result {
        Ok(code) => code,
        Err((code, text)) => {
            let _ = writeln!(out, "{text}");
            code
        }
    }
}

type Outcome = Result<u8, (u8, String)>;

fn load(dir: &Path) -> Result<Parsed, (u8, String)> {
    let text = read_config(dir).map_err(|e| (2, e))?;
    parse_config(&text).map_err(|e| (2, e.to_string()))
}

fn list(dir: &Path, out: &mut impl Write) -> Outcome {
    let parsed = load(dir)?;
    if parsed.actions.is_empty() {
        let _ = writeln!(out, "No valid ready actions.");
    }
    for a in &parsed.actions {
        for line in describe(a) {
            let _ = writeln!(out, "{line}");
        }
    }
    write_bad(&parsed, out);
    Ok(0)
}

fn check(dir: &Path, out: &mut impl Write) -> Outcome {
    let parsed = load(dir)?;
    if parsed.bad.is_empty() {
        let _ = writeln!(out, "All {} ready actions are valid.", parsed.actions.len());
        return Ok(0);
    }
    write_bad(&parsed, out);
    Ok(1)
}

fn write_bad(parsed: &Parsed, out: &mut impl Write) {
    if parsed.bad.is_empty() {
        return;
    }
    let _ = writeln!(out, "Not valid, left out:");
    for reason in &parsed.bad {
        let _ = writeln!(out, "  {reason}");
    }
}

/// An argument for a line: as it is, or in quotes when it holds a space or a quote.
fn shown_arg(a: &str) -> String {
    if a.is_empty() || a.contains([' ', '"', '\'', '\\']) {
        format!("{a:?}")
    } else {
        a.to_owned()
    }
}

/// The lines of `list` for one valid action.
pub fn describe(a: &Action) -> Vec<String> {
    let mut command = vec![shown_arg(&a.program.to_string_lossy())];
    command.extend(a.args.iter().map(|x| shown_arg(x)));
    let mut lines = vec![format!("{}: {}", a.name, command.join(" "))];
    if let Some(d) = &a.description {
        lines.push(format!("  {d}"));
    }
    lines.push(format!(
        "  time: {} s, {}",
        a.timeout.as_secs(),
        if a.confirm {
            "asks before it runs"
        } else {
            "runs at once (confirm = false)"
        }
    ));
    for p in &a.params {
        let i = &p.info;
        let what = match &i.kind {
            ParamKind::Choice { values, default } => format!(
                "one of {}{}",
                values.join(", "),
                default
                    .as_ref()
                    .map_or_else(String::new, |d| format!(" (default {d})"))
            ),
            ParamKind::Int { min, max, default } => format!(
                "a whole number from {min} to {max}{}",
                default.map_or_else(String::new, |d| format!(" (default {d})"))
            ),
            ParamKind::Text {
                max_len,
                hint,
                default,
            } => format!(
                "text of up to {max_len} bytes that matches its pattern{}{}",
                hint.as_ref()
                    .map_or_else(String::new, |h| format!(", e.g. {h}")),
                default
                    .as_ref()
                    .map_or_else(String::new, |d| format!(" (default {d})"))
            ),
        };
        lines.push(format!("  {{{}}} {}: {what}", i.key, i.label));
    }
    lines
}

fn test(
    name: &str,
    pairs: &[String],
    dir: &Path,
    runner: &Runner,
    out: &mut impl Write,
) -> Outcome {
    if cfg!(windows) {
        return Err((
            2,
            "action test is not available on Windows: use /action in the chat or the Mini App"
                .into(),
        ));
    }
    if runner.root {
        return Err((
            2,
            "Run it as the service account: sudo -u _devicemesh devicemesh-agent action test …"
                .into(),
        ));
    }
    let text = read_config(dir).map_err(|_| {
        (
            2,
            format!(
                "Cannot read {}: run it as the service account: sudo -u _devicemesh \
                 devicemesh-agent action test {name} …",
                dir.join("config.toml").display()
            ),
        )
    })?;
    let parsed = parse_config(&text).map_err(|e| (2, e.to_string()))?;
    let mut values = Vec::new();
    for pair in pairs {
        match pair.split_once('=') {
            Some((k, v)) if valid_param_key(k) => values.push(ActionValue::new(k, v)),
            _ => return Err((2, format!("{pair}: write KEY=VALUE\n{USAGE}"))),
        }
    }
    if !values_within_limits(&values) {
        return Err((
            1,
            "at most 5 values, keys of at most 32 and values of at most 200 bytes".into(),
        ));
    }
    let Ok(name) = ActionName::new(name) else {
        return Err((1, UNKNOWN.into()));
    };
    if parsed.too_large.contains(&name) {
        return Err((1, format!("{name}: {TOO_LARGE}")));
    }
    let Some(action) = parsed.actions.iter().find(|a| a.name == name) else {
        return Err((1, format!("{name}: {UNKNOWN}")));
    };
    let args = action.args_for(&values).map_err(|e| (1, e))?;
    let _ = writeln!(
        out,
        "This runs the program for real, as {}, but without the service's sandbox \
         (NoNewPrivileges etc.).",
        runner.user
    );
    if runner.user != "_devicemesh" {
        let _ = writeln!(
            out,
            "The service runs it as _devicemesh, so results can differ."
        );
    }
    let mut command = vec![shown_arg(&action.program.to_string_lossy())];
    command.extend(args.iter().map(|x| shown_arg(x)));
    let _ = writeln!(out, "Running: {}", command.join(" "));
    let ran = run_with(action, args);
    let whole = ran
        .run_id
        .and_then(|id| crate::action::kept_output(action.name, id))
        .unwrap_or_default();
    let whole = whole.trim_end_matches(['\n', '\r']);
    if !whole.is_empty() {
        let _ = writeln!(out, "{whole}");
    }
    let (code, head) = match &ran.state {
        OpState::Completed { .. } => (0, "exit 0".to_owned()),
        OpState::Failed { reason } => (1, reason.lines().next().unwrap_or_default().to_owned()),
        other => (1, format!("{other:?}")),
    };
    let _ = writeln!(out, "{head}");
    Ok(code)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dm-cli-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn cli(args: &[&str], dir: &Path, runner: &Runner) -> (u8, String) {
        let mut out = Vec::new();
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        let code = run(&args, dir, runner, &mut out);
        (code, String::from_utf8(out).unwrap())
    }

    fn user() -> Runner {
        Runner {
            root: false,
            user: "tester".into(),
        }
    }

    const ABS: &str = if cfg!(windows) {
        r"C:\Windows\System32\whoami.exe"
    } else {
        "/bin/true"
    };

    #[test]
    fn list_shows_each_action_with_its_params_and_check_says_what_is_bad() {
        let dir = temp("list");
        let good = format!(
            "alias = \"x\"\n[actions.restart-service]\nprogram = '{ABS}'\n\
             args = [\"--no-ask-password\", \"restart\", \"{{unit}}\"]\n\
             description = \"Restart one of the web services\"\n\
             [actions.restart-service.params.unit]\nkind = \"choice\"\n\
             values = [\"nginx.service\", \"php-fpm.service\"]\nlabel = \"Service\"\n\
             [actions.tail-log]\nprogram = '{ABS}'\nargs = [\"-n\", \"{{lines}}\"]\nconfirm = false\n\
             [actions.tail-log.params.lines]\nkind = \"int\"\nmin = 1\nmax = 2000\ndefault = 100\n"
        );
        std::fs::write(dir.join("config.toml"), &good).unwrap();
        let (code, out) = cli(&["list"], &dir, &user());
        assert_eq!(code, 0, "{out}");
        for line in [
            "restart-service: ",
            "--no-ask-password restart {unit}",
            "  Restart one of the web services",
            "  time: 60 s, asks before it runs",
            "  {unit} Service: one of nginx.service, php-fpm.service",
            "  time: 60 s, runs at once (confirm = false)",
            "  {lines} lines: a whole number from 1 to 2000 (default 100)",
        ] {
            assert!(out.contains(line), "{line:?} in {out}");
        }
        assert!(!out.contains("Not valid"));
        let (code, out) = cli(&["check"], &dir, &user());
        assert_eq!(
            (code, out.as_str()),
            (0, "All 2 ready actions are valid.\n")
        );

        std::fs::write(
            dir.join("config.toml"),
            good + "[actions.Bad]\nprogram = \"x\"\n",
        )
        .unwrap();
        let (code, out) = cli(&["check"], &dir, &user());
        assert_eq!(code, 1);
        assert!(
            out.contains("Not valid, left out:\n  Bad: the name"),
            "{out}"
        );
        let (code, out) = cli(&["list"], &dir, &user());
        assert_eq!(code, 0);
        assert!(out.contains("restart-service") && out.contains("  Bad: the name"));
        assert_eq!(cli(&["nothing"], &dir, &user()).0, 2);
        assert_eq!(cli(&["list", "more"], &dir, &user()).0, 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_unreadable_config_says_who_may_read_it() {
        let dir = temp("none").join("missing");
        for cmd in ["list", "check"] {
            let (code, out) = cli(&[cmd], &dir, &user());
            assert_eq!(code, 2);
            assert!(
                out.contains("cannot read")
                    && out.contains("run as root or as _devicemesh (Windows: as an administrator)"),
                "{out}"
            );
        }
        #[cfg(unix)]
        {
            let (code, out) = cli(&["test", "a"], &dir, &user());
            assert_eq!(code, 2);
            assert!(
                out.contains("run it as the service account: sudo -u _devicemesh devicemesh-agent action test a …"),
                "{out}"
            );
        }
    }

    /// `list` and `check` read a regular file only, and do not follow a link.
    #[cfg(unix)]
    #[test]
    fn a_link_or_a_folder_is_not_read() {
        let dir = temp("link");
        let real = dir.join("real.toml");
        std::fs::write(&real, "alias = \"x\"\n").unwrap();
        std::os::unix::fs::symlink(&real, dir.join("config.toml")).unwrap();
        let (code, out) = cli(&["list"], &dir, &user());
        assert_eq!(code, 2, "{out}");
        std::fs::remove_file(dir.join("config.toml")).unwrap();
        std::fs::create_dir(dir.join("config.toml")).unwrap();
        let (code, out) = cli(&["check"], &dir, &user());
        assert_eq!(code, 2, "{out}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn test_runs_the_action_for_real_but_never_as_root() {
        let _one = crate::action::tests::serial();
        let dir = temp("test");
        crate::action::tests::echo_config(&dir);
        let root = Runner {
            root: true,
            user: "root".into(),
        };
        let (code, out) = cli(&["test", "echo-it", "word=hi"], &dir, &root);
        assert_eq!(code, 2);
        assert!(out.contains(
            "Run it as the service account: sudo -u _devicemesh devicemesh-agent action test"
        ));
        assert!(!out.contains("ARG:"));

        let (code, out) = cli(&["test", "echo-it", "word=hi there", "n=2"], &dir, &user());
        assert_eq!(code, 0, "{out}");
        assert!(out.starts_with(
            "This runs the program for real, as tester, but without the service's sandbox (NoNewPrivileges etc.).\n\
             The service runs it as _devicemesh, so results can differ.\nRunning: "
        ), "{out}");
        assert!(out.contains("\"word=hi there\" n=2\n"), "{out}");
        assert!(
            out.contains("ARG:word=hi there\nARG:n=2\n") && out.ends_with("exit 0\n"),
            "{out}"
        );

        let service = Runner {
            root: false,
            user: "_devicemesh".into(),
        };
        let (code, out) = cli(&["test", "echo-it", "word=ok"], &dir, &service);
        assert_eq!(code, 0);
        assert!(!out.contains("results can differ"));

        let (code, out) = cli(&["test", "echo-it", "word=BAD"], &dir, &user());
        assert_eq!(
            (code, out.as_str()),
            (
                1,
                "value for word: does not match the rule for this value\n"
            )
        );
        let (code, out) = cli(&["test", "echo-it"], &dir, &user());
        assert_eq!((code, out.trim()), (1, devicemesh_protocol::NEEDS_VALUES));
        let (code, out) = cli(&["test", "nope"], &dir, &user());
        assert_eq!(code, 1);
        assert!(out.contains(crate::action::UNKNOWN));
        assert_eq!(cli(&["test", "echo-it", "oops"], &dir, &user()).0, 2);
        assert_eq!(cli(&["test", "echo-it", "Word=x"], &dir, &user()).0, 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn test_is_not_available_on_windows() {
        let dir = temp("win");
        let (code, out) = cli(&["test", "a"], &dir, &user());
        assert_eq!(code, 2);
        assert!(out.contains("use /action in the chat or the Mini App"));
    }
}
