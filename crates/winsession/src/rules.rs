//! Rules without system calls: the session mapping and the command line.

use std::io;

use devicemesh_protocol::SessionKind;

/// `WTSActive` of `WTS_CONNECTSTATE_CLASS`: a user is signed in and the session shows.
pub(crate) const STATE_ACTIVE: i32 = 0;
/// `WTSConnected`: the session is connected but nobody is signed in yet.
pub(crate) const STATE_CONNECTED: i32 = 1;
/// `WTSClientProtocolType` value for Remote Desktop (RDP).
pub(crate) const PROTOCOL_RDP: u16 = 2;

/// Whether a session can show a desktop at all.
///
/// Session 0 holds services and never has a desktop. Listener, down, reset,
/// init and disconnected sessions show nothing.
pub(crate) fn can_show(id: u32, state: i32) -> bool {
    id != 0 && matches!(state, STATE_ACTIVE | STATE_CONNECTED)
}

/// Which kind of session this is, or `None` when it cannot be shared.
pub(crate) fn session_kind(
    id: u32,
    console: u32,
    state: i32,
    protocol: u16,
    user: &str,
) -> Option<SessionKind> {
    if !can_show(id, state) {
        return None;
    }
    if id == console {
        return Some(if user.is_empty() {
            SessionKind::SignIn
        } else {
            SessionKind::Console
        });
    }
    if protocol == PROTOCOL_RDP {
        return Some(SessionKind::Remote);
    }
    Some(SessionKind::Other)
}

/// The command line for `CreateProcessAsUserW`, quoted by the rules of
/// `CommandLineToArgvW` and the Microsoft C runtime.
///
/// The program name is always quoted and must not hold a quote. An argument is
/// quoted when it is empty or holds a space, tab, newline or quote. Inside quotes,
/// backslashes are doubled only before a quote and at the end.
pub(crate) fn command_line(exe: &str, args: &[&str]) -> io::Result<String> {
    if exe.contains(['"', '\0']) || args.iter().any(|a| a.contains('\0')) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a quote in the program path or a NUL in the command line",
        ));
    }
    let mut out = format!("\"{exe}\"");
    for arg in args {
        out.push(' ');
        push_arg(&mut out, arg);
    }
    Ok(out)
}

fn push_arg(out: &mut String, arg: &str) {
    if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\x0b', '"']) {
        out.push_str(arg);
        return;
    }
    out.push('"');
    let mut backslashes = 0;
    for c in arg.chars() {
        if c == '\\' {
            backslashes += 1;
        } else {
            if c == '"' {
                // The backslashes already written stand for themselves only
                // when doubled; one more backslash escapes the quote.
                out.extend(std::iter::repeat_n('\\', backslashes + 1));
            }
            backslashes = 0;
        }
        out.push(c);
    }
    // Backslashes before the closing quote are doubled.
    out.extend(std::iter::repeat_n('\\', backslashes));
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_zero_and_idle_states_are_skipped() {
        assert_eq!(session_kind(0, 1, STATE_ACTIVE, 0, "SYSTEM"), None);
        // WTSDisconnected (4), WTSListen (6), WTSDown (8).
        for state in [4, 6, 8] {
            assert_eq!(session_kind(2, 1, state, 0, "ann"), None);
        }
    }

    #[test]
    fn console_session_with_and_without_user() {
        assert_eq!(
            session_kind(1, 1, STATE_ACTIVE, 0, "ann"),
            Some(SessionKind::Console)
        );
        assert_eq!(
            session_kind(1, 1, STATE_CONNECTED, 0, ""),
            Some(SessionKind::SignIn)
        );
    }

    #[test]
    fn rdp_and_other_sessions() {
        assert_eq!(
            session_kind(3, 1, STATE_ACTIVE, PROTOCOL_RDP, "bob"),
            Some(SessionKind::Remote)
        );
        assert_eq!(
            session_kind(4, 1, STATE_ACTIVE, 0, "eve"),
            Some(SessionKind::Other)
        );
        // A console session reached over RDP is still the console.
        assert_eq!(
            session_kind(1, 1, STATE_ACTIVE, PROTOCOL_RDP, "ann"),
            Some(SessionKind::Console)
        );
    }

    fn line(args: &[&str]) -> String {
        match command_line(r"C:\Program Files\DeviceMesh\helper.exe", args) {
            Ok(line) => line,
            Err(e) => panic!("{e}"),
        }
    }

    #[test]
    fn program_is_quoted() {
        assert_eq!(line(&[]), r#""C:\Program Files\DeviceMesh\helper.exe""#);
    }

    #[test]
    fn plain_arguments_stay_as_they_are() {
        assert_eq!(
            line(&["--session", "3", r"C:\dir\file"]),
            r#""C:\Program Files\DeviceMesh\helper.exe" --session 3 C:\dir\file"#
        );
    }

    #[test]
    fn arguments_with_spaces_quotes_and_backslashes() {
        let cases = [
            ("", r#""""#),
            ("a b", r#""a b""#),
            ("tab\there", "\"tab\there\""),
            (r#"say "hi""#, r#""say \"hi\"""#),
            (r"C:\my dir\", r#""C:\my dir\\""#),
            (r#"a\"b"#, r#""a\\\"b""#),
            (r#"a\\"b"#, r#""a\\\\\"b""#),
            (r"a\\b c", r#""a\\b c""#),
        ];
        for (arg, want) in cases {
            let got = line(&[arg]);
            let tail = got.rsplit_once(".exe\" ").map(|(_, t)| t);
            assert_eq!(tail, Some(want), "argument {arg:?}");
        }
    }

    #[test]
    fn bad_input_is_refused() {
        assert!(command_line(r#"C:\a"b.exe"#, &[]).is_err());
        assert!(command_line(r"C:\a.exe", &["x\0y"]).is_err());
    }
}
