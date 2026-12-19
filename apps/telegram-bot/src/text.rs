//! Texts for the owner: names and output from devices made safe to show, and result replies.

use crate::dial;
use crate::registry::DeviceRecord;
use devicemesh_protocol::{Op, OpResult, OpState, Reject};

/// Alias and OS come from the device: keep plain characters only, so they cannot
/// add a line (a fake fingerprint) or reorder text in a Telegram message. A slash is kept
/// inside a name ("tabriz/macbook") but not first, where Telegram would show a command.
pub(crate) fn shown(text: &str) -> String {
    text.chars()
        .take(32)
        .enumerate()
        .map(|(i, c)| {
            if c.is_alphanumeric() || " -_.()".contains(c) || (c == '/' && i > 0) {
                c
            } else {
                '?'
            }
        })
        .collect()
}

/// Command output from the device: printable characters and line breaks only, at most 2000 characters.
pub(crate) fn shown_text(text: &str) -> String {
    text.chars()
        .take(2000)
        .map(|c| {
            // Bidi and zero-width marks are not control characters but can reorder or hide text.
            let hidden = matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}');
            if c == '\n' || !(c.is_control() || hidden) {
                c
            } else {
                '?'
            }
        })
        .collect()
}

/// The `/connect` reply: where the connection went and how long a round trip took.
pub(crate) fn describe_path(name: &str, path: dial::Path, rtt_ms: u64) -> String {
    match path {
        dial::Path::Direct(addr) => {
            format!("{name}: connected directly to {addr}. Round trip: {rtt_ms} ms.")
        }
        dial::Path::Relay => format!(
            "{name}: connected through the relay. Round trip: {rtt_ms} ms. \
             No direct path was found during this connection."
        ),
        dial::Path::Unknown => format!("{name}: connected. Round trip: {rtt_ms} ms."),
    }
}

pub(crate) fn describe_no_answer(
    name: &str,
    op: Op,
    e: &dial::DialError,
) -> (&'static str, String) {
    match e {
        dial::DialError::Unreachable(e) => ("unreachable", format!("{name} is unreachable: {e}")),
        dial::DialError::NoResult(e) => {
            let next = if op.is_power() {
                "If the device acts on it, I report the result after it starts again."
            } else if matches!(op, Op::Update(_)) {
                "If it installs, the next answer of the device shows the new version. \
                 An agent older than this bot cannot update itself: install the package by hand."
            } else if op == Op::RotateKey {
                "If the device changed its key, its email brings the new key. \
                 An agent older than this bot cannot rotate keys: update it, then try again."
            } else {
                "Send it again to see the result."
            };
            (
                "uncertain",
                format!(
                    "{name} {}: result uncertain. The command was sent, then no result came \
                     ({e}). {next}",
                    op_name(op)
                ),
            )
        }
    }
}

pub(crate) fn reject_text(reason: Reject) -> &'static str {
    match reason {
        Reject::Expired | Reject::ClockSkew => {
            "its clock and the clock of this computer differ by more than 30 seconds. \
             Check the clock on both devices"
        }
        Reject::BadNonce => "the connection changed before the command arrived. Send it again",
        Reject::WrongTarget => "the command names another device or owner",
        Reject::Malformed => "the command is not valid",
    }
}

/// The outcome word for the Mini App and the reply text for one result (ADR 0006, "One state table").
pub(crate) fn describe(name: &str, r: &OpResult) -> (&'static str, String) {
    let op = op_name(r.op);
    match &r.state {
        OpState::Completed { output: Some(out) } => {
            ("ok", format!("{name} {op}:\n{}", shown_text(out)))
        }
        OpState::Completed { output: None } => ("ok", format!("{name} {op}: completed.")),
        OpState::Failed { reason } => (
            "failed",
            format!("{name} {op} failed: {}", shown_text(reason)),
        ),
        OpState::Rejected { reason } => (
            "rejected",
            format!("{name} rejected {op}: {}.", reject_text(*reason)),
        ),
        OpState::Executing if r.op == Op::Shutdown => (
            "executing",
            format!("{name} shutdown: started. The device goes offline, as expected."),
        ),
        OpState::Executing => (
            "executing",
            format!("{name} {op}: started. I report the result after the device starts again."),
        ),
        OpState::Accepted => ("executing", format!("{name} {op}: accepted.")),
        OpState::KeyRotated { .. } => ("ok", format!("{name} {op}: done.")),
        OpState::Interrupted => (
            "failed",
            format!("{name} {op} failed: the agent restarted, the machine did not."),
        ),
        OpState::Uncertain if r.op.is_power() => (
            "uncertain",
            format!(
                "{name} {op}: result uncertain. The device started again, \
                 maybe not because of this command."
            ),
        ),
        OpState::Uncertain => (
            "uncertain",
            format!("{name} {op}: result uncertain. The agent stopped while it ran the command."),
        ),
    }
}

pub(crate) const UPDATE_USAGE: &str = "Send /update NAME X.Y.Z, for example /update laptop 0.3.0. \
The version is a release in devicemesh-releases.";

/// `NAME X.Y.Z [confirm]` as the update operation and `NAME [confirm]`, the form of the other
/// commands that ask first.
pub(crate) fn update_arg(arg: &str) -> Option<(Op, String)> {
    let arg = arg.trim();
    let (rest, confirm) = match arg.strip_suffix(" confirm") {
        Some(rest) => (rest.trim_end(), " confirm"),
        None => (arg, ""),
    };
    let (name, version) = rest.rsplit_once(char::is_whitespace)?;
    let version = devicemesh_release::Version::parse(version)?;
    Some((Op::Update(version), format!("{}{confirm}", name.trim_end())))
}

pub(crate) fn op_name(op: Op) -> &'static str {
    match op {
        Op::Status => "status",
        Op::Uptime => "uptime",
        Op::NetDiag => "netdiag",
        Op::PublicIp => "publicip",
        Op::Restart => "restart",
        Op::Shutdown => "shutdown",
        Op::RotateKey => "rotatekey",
        Op::Update(_) => "update",
        Op::DesktopGrant(_) => "desktop",
        Op::DesktopStop => "desktop stop",
        Op::SetRelay(_) => "setrelay",
    }
}

pub(crate) fn alias(d: &DeviceRecord) -> String {
    d.alias.as_ref().map_or("?".into(), |f| shown(&f.value))
}

#[cfg(test)]
mod tests {
    use super::shown;

    #[test]
    fn a_slash_inside_a_name_is_kept_but_not_first() {
        assert_eq!(shown("tabriz/macbook"), "tabriz/macbook");
        assert_eq!(shown("/start"), "?start");
        assert_eq!(shown("a\nb\u{202e}c"), "a?b?c");
    }
}
