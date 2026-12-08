//! SMTP send of outbox events (ADR 0005, docs/EMAIL_INTEGRATION.md).
//! The agent only sends. It never reads the mailbox.

use crate::{AgentError, Config, OutboxItem, Paths, mark_sent, pending};
use devicemesh_protocol::SCHEMA_VERSION;
use lettre::message::header::{ContentType, HeaderName, HeaderValue};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{Message, SmtpTransport, Transport};
use std::time::Duration;

/// The email for one outbox item. Subject and headers are hints only;
/// the bot trusts only the signed envelope in the body.
pub fn message(item: &OutboxItem, config: &Config) -> Result<Message, AgentError> {
    let mailbox = config
        .mail_address
        .parse::<lettre::message::Mailbox>()
        .map_err(|e| AgentError::Usage(format!("mail address in config.toml: {e}")))?;
    let mut builder = Message::builder()
        .from(mailbox.clone())
        .to(mailbox)
        .subject(format!(
            "[DeviceMesh][{}][{}] {}",
            item.device_id, item.event_type, config.alias
        ))
        .header(ContentType::TEXT_PLAIN);
    for (name, value) in [
        ("X-DeviceMesh-User-ID", config.owner_id.to_string()),
        ("X-DeviceMesh-Device-ID", item.device_id.to_string()),
        ("X-DeviceMesh-Event-ID", item.id.to_string()),
        ("X-DeviceMesh-Event-Type", item.event_type.clone()),
        ("X-DeviceMesh-Schema-Version", SCHEMA_VERSION.to_string()),
    ] {
        builder = builder.raw_header(HeaderValue::new(
            HeaderName::new_from_ascii_str(name),
            value,
        ));
    }
    builder
        .body(item.envelope.to_armor())
        .map_err(|e| AgentError::Mail(e.to_string()))
}

/// TLS only: port 465 is implicit TLS, any other port must offer STARTTLS.
pub fn smtp_transport(
    server: &str,
    user: &str,
    password: &str,
) -> Result<SmtpTransport, AgentError> {
    let bad = || AgentError::Usage(format!("smtp server must be HOST:PORT, got {server:?}"));
    let (host, port) = server.rsplit_once(':').ok_or_else(bad)?;
    let port: u16 = port.parse().map_err(|_| bad())?;
    let builder = if port == 465 {
        SmtpTransport::relay(host)
    } else {
        SmtpTransport::starttls_relay(host)
    }
    .map_err(|e| AgentError::Mail(e.to_string()))?;
    Ok(builder
        .port(port)
        .credentials(Credentials::new(user.to_owned(), password.to_owned()))
        .timeout(Some(Duration::from_secs(30)))
        .build())
}

/// Send every pending item, oldest first. Stops at the first failure so the
/// order stays the same; unsent items stay in the outbox.
// shortcut: no send budget and no backoff yet; the service loop (not written) owns both.
pub fn flush<T: Transport>(
    paths: &Paths,
    config: &Config,
    transport: &T,
) -> Result<usize, AgentError>
where
    T::Error: std::fmt::Display,
{
    let mut sent = 0;
    for item in pending(paths)? {
        transport
            .send(&message(&item, config)?)
            .map_err(|e| AgentError::Mail(e.to_string()))?;
        mark_sent(paths, item.id)?;
        sent += 1;
    }
    Ok(sent)
}
