//! Setups for other Telegram accounts: anyone who opens the bot can set up their own DeviceMesh
//! on it, with their own mailbox, devices and controller key. The mailbox address and its app
//! password come from the bot's own page through the live endpoint, so the password is never
//! a chat message.

use serde::Deserialize;
use zeroize::Zeroizing;

/// The reply to someone without a setup, above a Set up button that opens the page.
pub const WELCOME: &str = "DeviceMesh lets you manage your own Windows, macOS and Linux \
computers from this chat: status, network checks, restart, updates and the screen.

To start, tap Set up and enter a Gmail address and an app password for it. Google makes \
app passwords at myaccount.google.com/apppasswords, for accounts with 2-Step Verification on. \
Your computers send their mail through that mailbox, and this bot reads only DeviceMesh mail \
in it.

The password is kept on the server that runs this bot, and the person who runs that server can \
see what the bot sees. To delete your setup later, send /leave.";

/// The reply when the bot has no room for another setup.
pub const FULL: &str = "This bot has no room for another setup right now.";

/// The page's notice for an action that needs a setup first.
pub const SET_UP_FIRST: &str = "Set up DeviceMesh first.";

/// The chat message when a setup is ready.
pub fn ready(mail: &str) -> String {
    format!(
        "Your DeviceMesh is ready. It reads {mail} for mail from your computers.\n\n\
         To add a computer, open DeviceMesh and tap Pair a device. To delete this setup and \
         its password from the bot, send /leave."
    )
}

/// The question before `/leave yes`.
pub const LEAVE_ASK: &str = "This deletes your DeviceMesh setup on this bot: the mailbox \
password, your devices and their keys. Your devices stop taking commands until you pair them \
again. Tap /leave yes to go on.";

/// The command that deletes a setup.
pub const LEAVE_YES: &str = "/leave yes";

/// The reply after a setup was deleted.
pub const LEFT: &str = "Your DeviceMesh setup is deleted from this bot. To set it up again, \
send /start.";

/// The IMAP server when the page names none.
pub const GMAIL_IMAP: &str = "imap.gmail.com:993";

/// The actions of a page opened by someone without a setup.
#[derive(Debug, PartialEq, Eq)]
pub enum PageCall {
    /// The page asks for its state: it shows the setup form.
    Look,
    /// The form, checked.
    Setup(Form),
    /// A form with a field that is wrong, and why.
    Bad(&'static str),
    /// Anything else: it needs a setup first.
    Other,
}

/// The setup form. The password is zeroed when the value goes away.
#[derive(Debug, PartialEq, Eq)]
pub struct Form {
    pub mail: String,
    pub password: Zeroizing<String>,
    pub imap: String,
}

/// The `op` of a page action, without reading the rest.
pub fn op(action: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(action).ok()?;
    Some(v.get("op")?.as_str()?.to_owned())
}

/// Read a page action from someone without a setup:
/// `{"v":2,"op":"setup","mail":"...","pw":"...","imap":"host:port"}`, `imap` optional.
pub fn parse(action: &str) -> PageCall {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Wire {
        v: u32,
        op: String,
        mail: Option<String>,
        pw: Option<String>,
        imap: Option<String>,
    }
    if action.len() > 2048 {
        return PageCall::Other;
    }
    let Ok(w) = serde_json::from_str::<Wire>(action) else {
        return PageCall::Other;
    };
    if w.v != 2 {
        return PageCall::Other;
    }
    match w.op.as_str() {
        "devices" | "ping" if w.mail.is_none() && w.pw.is_none() && w.imap.is_none() => {
            PageCall::Look
        }
        "setup" => {
            let pw = w.pw.map(Zeroizing::new);
            let (Some(mail), Some(pw)) = (w.mail, pw) else {
                return PageCall::Bad("enter the mail address and its app password");
            };
            let Some(mail) = mail_address(&mail) else {
                return PageCall::Bad("this is not a mail address");
            };
            // Google shows an app password in groups of four letters with spaces.
            let password: Zeroizing<String> =
                Zeroizing::new(pw.chars().filter(|c| !c.is_whitespace()).collect());
            let n = password.chars().count();
            if !(8..=64).contains(&n) || password.chars().any(char::is_control) {
                return PageCall::Bad("an app password has 16 letters; paste it again");
            }
            let imap = match w.imap.as_deref().map(str::trim) {
                None | Some("") => GMAIL_IMAP.to_owned(),
                Some(s) => match imap_server(s) {
                    Some(s) => s,
                    None => return PageCall::Bad("the IMAP server must be HOST:PORT"),
                },
            };
            PageCall::Setup(Form {
                mail,
                password,
                imap,
            })
        }
        _ => PageCall::Other,
    }
}

/// A plain address, in lower case: one `@`, a dot in the domain, no spaces.
fn mail_address(s: &str) -> Option<String> {
    let s = s.trim().to_ascii_lowercase();
    let (local, domain) = s.split_once('@')?;
    let ok = (3..=254).contains(&s.len())
        && !local.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains('@')
        && s.bytes().all(|b| b.is_ascii_graphic());
    ok.then_some(s)
}

/// `host:port` with a DNS name and a port.
fn imap_server(s: &str) -> Option<String> {
    let s = s.to_ascii_lowercase();
    let (host, port) = s.rsplit_once(':')?;
    let host_ok = (1..=253).contains(&host.len())
        && host.contains('.')
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    let port_ok = port.parse::<u16>().is_ok_and(|p| p > 0);
    (host_ok && port_ok).then_some(s)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn setup(fields: &str) -> PageCall {
        parse(&format!(r#"{{"v":2,"op":"setup",{fields}}}"#))
    }

    #[test]
    fn the_form_is_checked_and_the_password_loses_its_spaces() {
        let PageCall::Setup(f) = setup(r#""mail":" Ana@Gmail.com ","pw":"abcd efgh ijkl mnop""#)
        else {
            panic!("not a form");
        };
        assert_eq!(f.mail, "ana@gmail.com");
        assert_eq!(f.password.as_str(), "abcdefghijklmnop");
        assert_eq!(f.imap, GMAIL_IMAP);
        let PageCall::Setup(f) =
            setup(r#""mail":"a@b.example","pw":"abcdefghij","imap":"Mail.B.Example:993""#)
        else {
            panic!("not a form");
        };
        assert_eq!(f.imap, "mail.b.example:993");
    }

    #[test]
    fn a_wrong_field_says_which() {
        for (fields, why) in [
            (
                r#""mail":"nobody","pw":"abcdefghij""#,
                "this is not a mail address",
            ),
            (
                r#""mail":"a@b","pw":"abcdefghij""#,
                "this is not a mail address",
            ),
            (
                r#""mail":"a b@c.d","pw":"abcdefghij""#,
                "this is not a mail address",
            ),
            (
                r#""mail":"a@b.c","pw":"abc""#,
                "an app password has 16 letters; paste it again",
            ),
            (
                r#""mail":"a@b.c""#,
                "enter the mail address and its app password",
            ),
            (
                r#""mail":"a@b.c","pw":"abcdefghij","imap":"localhost""#,
                "the IMAP server must be HOST:PORT",
            ),
            (
                r#""mail":"a@b.c","pw":"abcdefghij","imap":"a.b:x""#,
                "the IMAP server must be HOST:PORT",
            ),
        ] {
            assert_eq!(setup(fields), PageCall::Bad(why), "{fields}");
        }
    }

    #[test]
    fn only_a_look_and_the_form_are_open_to_someone_without_a_setup() {
        assert_eq!(parse(r#"{"v":2,"op":"devices"}"#), PageCall::Look);
        assert_eq!(parse(r#"{"v":2,"op":"ping"}"#), PageCall::Look);
        for a in [
            r#"{"v":2,"op":"pair"}"#,
            r#"{"v":2,"op":"devices","mail":"a@b.c"}"#,
            r#"{"v":1,"op":"devices"}"#,
            r#"{"v":2,"op":"setup","mail":"a@b.c","pw":"abcdefghij","x":1}"#,
            "x",
        ] {
            assert_eq!(parse(a), PageCall::Other, "{a}");
        }
        assert_eq!(op(r#"{"v":2,"op":"setup"}"#).as_deref(), Some("setup"));
        assert_eq!(op("x"), None);
    }
}
