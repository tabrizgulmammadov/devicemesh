//! IMAP read of signed events (ADR 0005, docs/EMAIL_INTEGRATION.md).
//! The bot reads and adds device labels; it never sends or deletes mail.
//! Subject and headers are hints; only the verified envelope counts.

use crate::registry::{Outcome, Registry};
use async_imap::types::NameAttribute;
use devicemesh_protocol::{DeviceId, Envelope, Kind, SigningKey};
use futures_util::TryStreamExt;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

/// Bytes read per message. An envelope is at most 64 KiB (96 KiB as base64), so this holds it with headers.
pub const MAX_MAIL_BYTES: u32 = 128 * 1024;
/// Messages read per poll. Bounds memory to about 25 MiB; the rest come in the next poll.
pub const MAX_BATCH: usize = 200;
const TIMEOUT: Duration = Duration::from_secs(120);

pub type Session = async_imap::Session<TlsStream<TcpStream>>;

/// Read position in the mailbox. A new `uid_validity` means the UIDs changed: read all again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailPos {
    pub uid_validity: u32,
    pub last_uid: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum MailOutcome {
    Event(Outcome),
    /// Pairing request. Checked against an open pairing code (Phase 1 step 6).
    Pair(Box<Envelope>),
    /// No valid envelope. Counted, not trusted.
    Rejected(String),
}

/// Error text never contains the password: login errors carry only the server text.
#[derive(Debug)]
pub struct MailError(pub String);

impl std::fmt::Display for MailError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "mail: {}", self.0)
    }
}

impl std::error::Error for MailError {}

fn err(e: impl std::fmt::Display) -> MailError {
    MailError(e.to_string())
}

/// Value of one header of a raw message. A hint only.
fn header<'a>(raw: &'a str, name: &str) -> Option<&'a str> {
    let end = raw.find("\r\n\r\n").or_else(|| raw.find("\n\n"))?;
    raw[..end].lines().find_map(|line| {
        let (n, v) = line.split_once(':')?;
        n.eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

/// Open, verify and apply one raw message to the registry. `controllers` are the bot's
/// controller keys; a sealed body names the one it is for (ADR 0023).
pub fn apply(registry: &mut Registry, raw: &[u8], controllers: &[&SigningKey]) -> MailOutcome {
    let text = String::from_utf8_lossy(raw);
    let env = match Envelope::from_mail(&text, controllers) {
        Ok(env) => env,
        Err(e) => return MailOutcome::Rejected(e.to_string()),
    };
    if env.kind == Kind::Pair {
        return MailOutcome::Pair(Box::new(env));
    }
    let outcome = registry.accept_event(&env);
    if let Outcome::Applied { device, .. } = outcome
        && header(&text, "X-DeviceMesh-Device-ID").is_some_and(|h| h != device.to_string())
    {
        // Only the device's own key signed it, so the event stands; the owner hears about the mismatch.
        return MailOutcome::Event(Outcome::Security {
            device,
            reason: "mail header names another device than the signed event".into(),
        });
    }
    MailOutcome::Event(outcome)
}

/// UIDs to read, oldest first. `UID n:*` also returns the last message when it
/// is below `n` (RFC 3501), so the filter is needed.
pub fn next_uids(
    pos: Option<MailPos>,
    uid_validity: u32,
    found: impl IntoIterator<Item = u32>,
) -> Vec<u32> {
    let after = pos
        .filter(|p| p.uid_validity == uid_validity)
        .map_or(0, |p| p.last_uid);
    let mut uids: Vec<u32> = found.into_iter().filter(|u| *u > after).collect();
    uids.sort_unstable();
    uids.truncate(MAX_BATCH);
    uids
}

/// Messages read in one poll, oldest first.
pub struct Batch {
    pub uid_validity: u32,
    pub messages: Vec<(u32, Vec<u8>)>,
}

impl Batch {
    /// Position after this batch. `None` if it is empty.
    pub fn position(&self) -> Option<MailPos> {
        self.messages.last().map(|(uid, _)| MailPos {
            uid_validity: self.uid_validity,
            last_uid: *uid,
        })
    }
}

/// Mail UIDs of applied events, grouped by device, for the owner's label view.
pub type Labels = BTreeMap<DeviceId, Vec<u32>>;

/// Labels not added yet. They are tried again at each poll while the UIDs stay valid.
/// In memory only: a bot restart drops them, and the events stay applied.
#[derive(Default)]
pub struct PendingLabels {
    pub uid_validity: u32,
    pub labels: Labels,
}

impl PendingLabels {
    /// Labels of another `uid_validity` are dropped: their UIDs now name other mail.
    pub fn add(&mut self, uid_validity: u32, new: Labels) {
        if self.uid_validity != uid_validity {
            self.labels.clear();
            self.uid_validity = uid_validity;
        }
        for (device, mut uids) in new {
            let all = self.labels.entry(device).or_default();
            all.append(&mut uids);
            all.sort_unstable();
            all.dedup();
        }
    }
}

/// Gmail label of one device. A view only: routing uses the verified Device ID (ADR 0005).
pub fn label(device: DeviceId) -> String {
    format!("DeviceMesh/Devices/{device}")
}

/// The IMAP search for new DeviceMesh mail. Agents send from the mailbox to itself, so mail
/// from any other sender is noise. `From` can be forged: the envelope signature stays the control (audit M3).
fn search(after: u32, from: &str) -> String {
    let from = from.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        "UID {}:* SUBJECT \"[DeviceMesh]\" FROM \"{from}\"",
        after + 1
    )
}

fn uid_set(uids: &[u32]) -> String {
    uids.iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

/// Open an IMAP session over TLS (implicit TLS, port 993). Certificates are checked by the OS verifier.
pub async fn connect(server: &str, user: &str, password: &str) -> Result<Session, MailError> {
    use rustls_platform_verifier::ConfigVerifierExt;
    let bad = || MailError(format!("imap server must be HOST:PORT, got {server:?}"));
    let (host, port) = server.rsplit_once(':').ok_or_else(bad)?;
    let port: u16 = port.parse().map_err(|_| bad())?;
    crate::install_crypto();
    let tls = TlsConnector::from(Arc::new(
        rustls::ClientConfig::with_platform_verifier().map_err(err)?,
    ));
    let name = rustls::pki_types::ServerName::try_from(host.to_owned()).map_err(err)?;
    let tcp = TcpStream::connect((host, port)).await.map_err(err)?;
    let mut client = async_imap::Client::new(tls.connect(name, tcp).await.map_err(err)?);
    client
        .read_response()
        .await
        .map_err(err)?
        .ok_or_else(|| MailError("server closed before the greeting".into()))?;
    client.login(user, password).await.map_err(|(e, _)| err(e))
}

/// Folder name of one device on a server that is not Gmail, with the server's hierarchy delimiter.
pub fn folder(device: DeviceId, delimiter: &str) -> String {
    format!("DeviceMesh{delimiter}Devices{delimiter}{device}")
}

/// The folders of the account, the folder that holds all mail (RFC 6154 `\All`, on Gmail
/// `[Gmail]/All Mail` in the account language, else `INBOX`; self-sent mail can skip the Inbox,
/// ADR 0005), and the hierarchy delimiter (`None`: a flat namespace).
struct Folders {
    names: Vec<String>,
    all_mail: String,
    delimiter: Option<String>,
}

async fn folders<T: Stream>(session: &mut async_imap::Session<T>) -> Result<Folders, MailError> {
    let list: Vec<_> = session
        .list(Some(""), Some("*"))
        .await
        .map_err(err)?
        .try_collect()
        .await
        .map_err(err)?;
    Ok(Folders {
        names: list.iter().map(|n| n.name().to_owned()).collect(),
        all_mail: list
            .iter()
            .find(|n| n.attributes().contains(&NameAttribute::All))
            .map_or_else(|| "INBOX".to_owned(), |n| n.name().to_owned()),
        delimiter: list.iter().find_map(|n| n.delimiter().map(str::to_owned)),
    })
}

/// The folder that holds all mail (RFC 6154 `\All`), else `INBOX`.
pub async fn all_mail_folder<T: Stream>(
    session: &mut async_imap::Session<T>,
) -> Result<String, MailError> {
    Ok(folders(session).await?.all_mail)
}

/// A stream an IMAP session runs on: TLS in the bot, plain TCP in tests.
pub trait Stream:
    tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + std::fmt::Debug + Send
{
}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + std::fmt::Debug + Send> Stream
    for T
{
}

/// One IDLE runs this long, then it is renewed: RFC 2177 asks clients to renew before 29 minutes.
pub const IDLE_RENEW: Duration = Duration::from_secs(25 * 60);

/// Watch the folder that holds all mail with IMAP IDLE (RFC 2177) and call `on_mail` when the
/// server reports a new message (`EXISTS`). Other changes, such as flags, are ignored.
/// Ok: the server has no IDLE, and the caller keeps the timed reads. An error ends the session.
pub async fn watch<T: Stream>(
    mut session: async_imap::Session<T>,
    renew: Duration,
    on_mail: impl Fn(),
) -> Result<(), MailError> {
    use async_imap::extensions::idle::IdleResponse;
    use async_imap::imap_proto::{MailboxDatum, Response};
    if !session.capabilities().await.map_err(err)?.has_str("IDLE") {
        let _ = session.logout().await;
        return Ok(());
    }
    let folder = all_mail_folder(&mut session).await?;
    session.examine(&folder).await.map_err(err)?;
    loop {
        let mut idle = session.idle();
        idle.init().await.map_err(err)?;
        loop {
            let (wait, _stop) = idle.wait_with_timeout(renew);
            match wait.await.map_err(err)? {
                IdleResponse::NewData(d) => {
                    if matches!(d.parsed(), Response::MailboxData(MailboxDatum::Exists(_))) {
                        on_mail();
                    }
                }
                IdleResponse::Timeout => break,
                IdleResponse::ManualInterrupt => {
                    return Err(MailError("IDLE: connection closed".into()));
                }
            }
        }
        session = idle.done().await.map_err(err)?;
    }
}

/// Read DeviceMesh messages after `pos`. Read-only: `EXAMINE` and `BODY.PEEK` change no flags.
/// Sign in and find the folder that holds all mail, as each read does, then sign out. For a
/// new setup: the address and app password must work before they are saved.
pub async fn check_login(server: &str, user: &str, password: &str) -> Result<(), MailError> {
    // The page waits for the answer, up to 30 s.
    tokio::time::timeout(Duration::from_secs(20), async {
        let mut session = connect(server, user, password).await?;
        all_mail_folder(&mut session).await?;
        let _ = session.logout().await;
        Ok(())
    })
    .await
    .map_err(|_| MailError("timed out".into()))?
}

pub async fn fetch_new(
    server: &str,
    user: &str,
    password: &str,
    pos: Option<MailPos>,
) -> Result<Batch, MailError> {
    tokio::time::timeout(TIMEOUT, async {
        let mut session = connect(server, user, password).await?;
        let folder = all_mail_folder(&mut session).await?;
        let mailbox = session.examine(&folder).await.map_err(err)?;
        let uid_validity = mailbox
            .uid_validity
            .ok_or_else(|| MailError("server sent no UIDVALIDITY".into()))?;
        let after = pos
            .filter(|p| p.uid_validity == uid_validity)
            .map_or(0, |p| p.last_uid);
        let found = session.uid_search(search(after, user)).await.map_err(err)?;
        let uids = next_uids(pos, uid_validity, found);
        let mut messages = Vec::with_capacity(uids.len());
        if !uids.is_empty() {
            let fetches: Vec<_> = session
                .uid_fetch(uid_set(&uids), format!("BODY.PEEK[]<0.{MAX_MAIL_BYTES}>"))
                .await
                .map_err(err)?
                .try_collect()
                .await
                .map_err(err)?;
            for f in &fetches {
                if let (Some(uid), Some(body)) = (f.uid, f.body()) {
                    messages.push((uid, body.to_vec()));
                }
            }
            messages.sort_unstable_by_key(|(uid, _)| *uid);
        }
        let _ = session.logout().await;
        Ok(Batch {
            uid_validity,
            messages,
        })
    })
    .await
    .map_err(|_| MailError("timed out".into()))?
}

/// Add the device view to each applied event mail (docs/EMAIL_INTEGRATION.md, "Channel per device").
pub async fn add_labels(
    server: &str,
    user: &str,
    password: &str,
    uid_validity: u32,
    labels: &Labels,
) -> Result<(), MailError> {
    if labels.is_empty() {
        return Ok(());
    }
    tokio::time::timeout(TIMEOUT, async {
        let mut session = connect(server, user, password).await?;
        add_views(&mut session, uid_validity, labels).await?;
        let _ = session.logout().await;
        Ok(())
    })
    .await
    .map_err(|_| MailError("timed out".into()))?
}

/// Gmail (`X-GM-EXT-1`): add the label `DeviceMesh/Devices/<DeviceId>` with `STORE +X-GM-LABELS`.
/// Another server: create the folder `DeviceMesh<d>Devices<d><DeviceId>` and `UID COPY` the mail
/// into it; the mail also stays where it is. A server that refuses to create a folder, or has a
/// flat namespace, gets no view: routing uses only the verified Device ID (ADR 0005).
/// `SELECT` is needed for `STORE`; no flag changes.
pub async fn add_views<T: Stream>(
    session: &mut async_imap::Session<T>,
    uid_validity: u32,
    labels: &Labels,
) -> Result<(), MailError> {
    if labels.is_empty() {
        return Ok(());
    }
    let gmail = session
        .capabilities()
        .await
        .map_err(err)?
        .has_str("X-GM-EXT-1");
    let found = folders(session).await?;
    let mailbox = session.select(&found.all_mail).await.map_err(err)?;
    if mailbox.uid_validity != Some(uid_validity) {
        return Err(MailError("UIDVALIDITY changed; labels skipped".into()));
    }
    for (device, uids) in labels {
        if gmail {
            let name = label(*device);
            // Fails when the label exists; a real failure shows in the STORE below.
            let _ = session.create(&name).await;
            session
                .uid_store(uid_set(uids), format!("+X-GM-LABELS (\"{name}\")"))
                .await
                .map_err(err)?
                .try_collect::<Vec<_>>()
                .await
                .map_err(err)?;
            continue;
        }
        let Some(delimiter) = &found.delimiter else {
            return Ok(());
        };
        let name = folder(*device, delimiter);
        if session.create(&name).await.is_err() && !found.names.contains(&name) {
            return Ok(());
        }
        session.uid_copy(uid_set(uids), &name).await.map_err(err)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_search_keeps_only_mail_from_the_mailbox_and_quotes_the_address() {
        assert_eq!(
            search(41, "owner@example.com"),
            r#"UID 42:* SUBJECT "[DeviceMesh]" FROM "owner@example.com""#
        );
        assert_eq!(
            search(0, r#"a"b\c"#),
            r#"UID 1:* SUBJECT "[DeviceMesh]" FROM "a\"b\\c""#
        );
    }

    #[test]
    fn header_is_read_from_the_header_section_only() {
        let raw =
            "Subject: x\r\nX-DeviceMesh-Device-ID: abc\r\n\r\nX-DeviceMesh-Device-ID: body\r\n";
        assert_eq!(header(raw, "x-devicemesh-device-id"), Some("abc"));
        assert_eq!(header("Subject: x\r\n\r\nX-Other: 1", "X-Other"), None);
    }

    #[test]
    fn label_and_uid_set_are_plain_imap_atoms() {
        let id: DeviceId =
            serde_json::from_str("\"00000000-0000-0000-0000-000000000000\"").unwrap_or_default();
        assert_eq!(
            label(id),
            "DeviceMesh/Devices/00000000-0000-0000-0000-000000000000"
        );
        assert_eq!(uid_set(&[3, 7, 9]), "3,7,9");
    }
}
