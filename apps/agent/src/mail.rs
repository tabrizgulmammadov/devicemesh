//! SMTP send of outbox events (ADR 0005, docs/EMAIL_INTEGRATION.md).
//! The agent only sends. It never reads the mailbox.

use crate::{AgentError, Config, OutboxItem, OutboxRecord, Paths, now_ms, read_outbox, record};
use devicemesh_protocol::{EventData, Kind, SCHEMA_VERSION, key_from_text, random_bytes};
use lettre::message::header::{ContentType, HeaderName, HeaderValue};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{Message, SmtpTransport, Transport};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// The send budget counts the emails of the last 24 hours (ADR 0005).
pub const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// The email for one outbox item. Subject and headers are hints only;
/// the bot trusts only the signed envelope in the body, which is encrypted to the
/// pinned controller key (ADR 0023).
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
    let body = item
        .envelope
        .to_sealed_armor(&key_from_text(&config.controller_key)?)?;
    builder
        .body(body)
        .map_err(|e| AgentError::Mail(e.to_string()))
}

/// The SMTP server for a mailbox whose provider is known, so pairing need not ask for it.
pub fn default_smtp(mail: &str) -> Option<&'static str> {
    let (_, domain) = mail.trim().rsplit_once('@')?;
    match domain.to_ascii_lowercase().as_str() {
        "gmail.com" | "googlemail.com" => Some("smtp.gmail.com:465"),
        _ => None,
    }
}

/// An app password as typed: Google shows one in groups of four with spaces, and a mailbox
/// refuses it with the spaces in it. App passwords hold no spaces of their own.
pub fn app_password(typed: &str) -> String {
    typed.chars().filter(|c| !c.is_whitespace()).collect()
}

/// TLS only: port 465 is implicit TLS, any other port must offer STARTTLS.
pub fn smtp_transport(
    server: &str,
    user: &str,
    password: &str,
) -> Result<SmtpTransport, AgentError> {
    // A pasted value often carries a space, and " smtp.gmail.com" fails as "No such host is known".
    let server = server.trim();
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

/// Result of one `flush`.
#[derive(Debug, PartialEq, Eq)]
pub struct Flushed {
    pub sent: usize,
    pub waiting: usize,
    /// The budget is used up: the next email may go at this time. `None` with
    /// `waiting > 0` means a budget of 0.
    pub budget_free_at: Option<u64>,
    /// Items that `scope` left for the direct path for now; mail may take them later.
    pub later: usize,
}

/// Which outbox items mail carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MailScope {
    /// Every item: the device has no relay, so mail is its only path to the bot.
    All,
    /// With a relay, events go straight to the bot (crate::direct). Mail carries the pairing
    /// request, which the bot takes only by mail, and an item the bot has not taken directly
    /// within [`DIRECT_FIRST`], while the device still has its mail password.
    PairAndLate,
}

/// How long an item waits for the direct path before mail carries it too.
pub const DIRECT_FIRST: u64 = 10 * 60 * 1000;

impl MailScope {
    pub fn for_relay(relay: bool) -> Self {
        if relay { Self::PairAndLate } else { Self::All }
    }

    fn takes(self, item: &OutboxItem, now_ms: u64) -> bool {
        match self {
            Self::All => true,
            Self::PairAndLate => {
                item.envelope.kind == Kind::Pair
                    || now_ms.saturating_sub(item.queued_at) >= DIRECT_FIRST
            }
        }
    }
}

/// The items to send, oldest first. A replaceable event with a newer unsent one of the same type
/// is replaced (recorded), not sent. Shared by mail and the direct path.
pub fn due_items(paths: &Paths) -> Result<(Vec<OutboxItem>, Vec<u64>), AgentError> {
    let outbox = read_outbox(paths)?;
    let newest: HashMap<String, _> = outbox
        .pending
        .iter()
        .filter(|i| EventData::is_replaceable_type(&i.event_type))
        .map(|i| (i.event_type.clone(), i.id))
        .collect();
    let mut send = Vec::new();
    for item in outbox.pending {
        if newest
            .get(item.event_type.as_str())
            .is_some_and(|id| *id != item.id)
        {
            record(paths, &OutboxRecord::Replaced { id: item.id })?;
        } else {
            send.push(item);
        }
    }
    Ok((send, outbox.sent_at))
}

/// Send the items of `scope` oldest first, within the send budget.
/// Stops at the first failure so the order stays the same; unsent items stay in the outbox.
pub fn flush<T: Transport>(
    paths: &Paths,
    config: &Config,
    transport: &T,
    now_ms: u64,
    scope: MailScope,
) -> Result<Flushed, AgentError>
where
    T::Error: std::fmt::Display,
{
    let (all, sent_at) = due_items(paths)?;
    let mut sent_at: Vec<u64> = sent_at
        .into_iter()
        .filter(|&at| at.saturating_add(DAY_MS) > now_ms)
        .collect();
    sent_at.sort_unstable();
    let send: Vec<&OutboxItem> = all.iter().filter(|i| scope.takes(i, now_ms)).collect();
    let later = all.len() - send.len();
    let budget = config.send_budget_per_day as usize;
    for (n, item) in send.iter().enumerate() {
        if sent_at.len() >= budget {
            // The window frees one place when its oldest counted send is 24 h old.
            let free_at = sent_at.get(sent_at.len() - budget).map(|at| at + DAY_MS);
            return Ok(Flushed {
                sent: n,
                waiting: send.len() - n,
                budget_free_at: free_at,
                later,
            });
        }
        transport
            .send(&message(item, config)?)
            .map_err(|e| AgentError::Mail(e.to_string()))?;
        record(
            paths,
            &OutboxRecord::Sent {
                id: item.id,
                at: now_ms,
            },
        )?;
        sent_at.push(now_ms);
    }
    Ok(Flushed {
        sent: send.len(),
        waiting: 0,
        budget_free_at: None,
        later,
    })
}

/// Wait after the `failures`-th failed send in a row: 30 s doubling to 1 h,
/// with `jitter` (0..=255) mapped to -20 %..+20 % (docs/EMAIL_INTEGRATION.md).
pub fn backoff(failures: u32, jitter: u8) -> Duration {
    let base = (30_000u64 << failures.saturating_sub(1).min(7)).min(3_600_000);
    Duration::from_millis(base * (800 + u64::from(jitter) * 400 / 255) / 1000)
}

/// How often mail looks again at items it left for the direct path.
const LATER_CHECK: Duration = Duration::from_secs(60);

/// Send the outbox: wait for the budget, back off after a failure, and when it is empty wait for `wake`.
/// `relay` says each time whether the device has a relay now ([`MailScope::for_relay`]). Ends
/// when `mail_off` is set: events go straight to the bot and the password is gone.
pub async fn send_loop(
    paths: Arc<Paths>,
    config: Arc<Config>,
    transport: SmtpTransport,
    wake: Arc<tokio::sync::Notify>,
    relay: impl Fn() -> bool,
    mail_off: Arc<std::sync::atomic::AtomicBool>,
) {
    use std::sync::atomic::Ordering;
    let mut failures = 0;
    loop {
        if mail_off.load(Ordering::Relaxed) {
            devicemesh_store::log_line!("Mail stopped: events go straight to the bot.");
            return;
        }
        let scope = MailScope::for_relay(relay());
        let (p, c, t) = (paths.clone(), config.clone(), transport.clone());
        let flushed = tokio::task::spawn_blocking(move || flush(&p, &c, &t, now_ms(), scope));
        let wait = match flushed.await {
            Ok(Ok(f)) => {
                failures = 0;
                if f.sent > 0 || f.waiting > 0 {
                    devicemesh_store::log_line!("Mail sent: {}. Waiting: {}.", f.sent, f.waiting);
                }
                match f.budget_free_at {
                    Some(at) => Duration::from_millis(at.saturating_sub(now_ms())),
                    None if f.later > 0 => LATER_CHECK,
                    None => {
                        wake.notified().await;
                        continue;
                    }
                }
            }
            Ok(Err(e)) => {
                failures += 1;
                let wait = backoff(failures, random_bytes::<1>().map_or(128, |b| b[0]));
                devicemesh_store::log_line!(
                    "Mail not sent: {e}. Next try in {} s.",
                    wait.as_secs()
                );
                wait
            }
            Err(e) => {
                devicemesh_store::log_line!("Mail task: {e}");
                return;
            }
        };
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = wake.notified(), if scope == MailScope::PairAndLate => {}
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn an_app_password_loses_the_spaces_that_google_shows() {
        assert_eq!(app_password(" abcd efgh\tijkl mnop\n"), "abcdefghijklmnop");
        assert_eq!(app_password("abcdefghijklmnop"), "abcdefghijklmnop");
    }
    use crate::{pending, queue};
    use devicemesh_protocol::{
        DeviceId, Envelope, EventId, Kind, OwnerId, generate_signing_key, key_to_text,
    };
    use lettre::transport::stub::StubTransport;

    const NOW: u64 = 1_800_000_000_000;

    fn setup(budget: u32, types: &[&str]) -> (Paths, Config, Vec<EventId>) {
        let dir =
            std::env::temp_dir().join(format!("dm-mail-{}-{}", std::process::id(), EventId::new()));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::new(dir);
        let key = generate_signing_key().unwrap();
        let config = Config {
            owner_id: OwnerId::new(),
            controller_key: key_to_text(&generate_signing_key().unwrap().verifying_key()),
            alias: "PC".into(),
            mail_address: "a@example.com".into(),
            smtp_server: "127.0.0.1:1".into(),
            send_budget_per_day: budget,
            listen_port: 0,
            stun_servers: Vec::new(),
            relay_url: None,
            remote_desktop: false,
            remote_desktop_consent: devicemesh_protocol::Consent::Ask,
        };
        let device_id = DeviceId::new();
        let ids = types
            .iter()
            .map(|t| {
                let id = EventId::new();
                let envelope = Envelope::seal(Kind::Event, &t, &key).unwrap();
                let item = OutboxItem {
                    id,
                    queued_at: NOW,
                    event_type: (*t).into(),
                    device_id,
                    envelope,
                };
                queue(&paths, item).unwrap();
                id
            })
            .collect();
        (paths, config, ids)
    }

    fn sent_ids(stub: &StubTransport) -> Vec<String> {
        stub.messages()
            .iter()
            .filter_map(|(_, raw)| {
                raw.lines()
                    .find_map(|l| l.strip_prefix("X-DeviceMesh-Event-ID: ").map(str::to_owned))
            })
            .collect()
    }

    #[test]
    fn budget_stops_sending_until_the_oldest_send_is_a_day_old() {
        let (paths, config, ids) = setup(2, &["OPERATION_RESULT"; 3]);
        let stub = StubTransport::new_ok();
        let first = flush(&paths, &config, &stub, NOW, MailScope::All).unwrap();
        assert_eq!(
            first,
            Flushed {
                sent: 2,
                waiting: 1,
                budget_free_at: Some(NOW + DAY_MS),
                later: 0
            }
        );
        // Order is kept: the third event waits, it is not skipped.
        assert_eq!(pending(&paths).unwrap()[0].id, ids[2]);
        let later = flush(&paths, &config, &stub, NOW + DAY_MS - 1, MailScope::All).unwrap();
        assert_eq!(later.sent, 0);
        let next_day = flush(&paths, &config, &stub, NOW + DAY_MS, MailScope::All).unwrap();
        assert_eq!(
            next_day,
            Flushed {
                sent: 1,
                waiting: 0,
                budget_free_at: None,
                later: 0
            }
        );
        assert_eq!(
            sent_ids(&stub),
            ids.iter().map(ToString::to_string).collect::<Vec<_>>()
        );
    }

    #[test]
    fn newer_unsent_ip_changed_replaces_the_older_one() {
        let (paths, config, ids) = setup(
            20,
            &["IP_CHANGED", "BOOT", "IP_CHANGED", "OPERATION_RESULT"],
        );
        let stub = StubTransport::new_ok();
        assert_eq!(
            flush(&paths, &config, &stub, NOW, MailScope::All)
                .unwrap()
                .sent,
            3
        );
        assert_eq!(
            sent_ids(&stub),
            [ids[1], ids[2], ids[3]].map(|i| i.to_string())
        );
        assert!(pending(&paths).unwrap().is_empty());
    }

    #[test]
    fn smtp_down_for_two_hours_keeps_the_events_and_sends_them_later_in_order() {
        let types = ["BOOT", "SECURITY", "OPERATION_RESULT"];
        let (paths, config, ids) = setup(3, &types);
        // Tries at the backoff times: 30 s doubling, 1 h at most, so one try within each hour.
        let mut at = NOW;
        let mut failures = 0;
        while at < NOW + 2 * 3_600_000 {
            assert!(
                flush(
                    &paths,
                    &config,
                    &StubTransport::new_error(),
                    at,
                    MailScope::All
                )
                .is_err()
            );
            assert_eq!(pending(&paths).unwrap().len(), 3, "kept after a failure");
            failures += 1;
            at += backoff(failures, 255).as_millis() as u64;
        }
        assert!(
            at - NOW <= 3 * 3_600_000,
            "back within 1 h of the end of the outage"
        );
        // A failure does not count against the budget: all 3 fit in a budget of 3.
        let stub = StubTransport::new_ok();
        assert_eq!(
            flush(&paths, &config, &stub, at, MailScope::All)
                .unwrap()
                .sent,
            3
        );
        let expected: Vec<String> = ids.iter().map(ToString::to_string).collect();
        assert_eq!(sent_ids(&stub), expected);
        assert!(pending(&paths).unwrap().is_empty());
    }

    #[test]
    fn zero_budget_never_sends_and_never_panics() {
        let (paths, config, _) = setup(0, &["BOOT"]);
        let f = flush(
            &paths,
            &config,
            &StubTransport::new_ok(),
            NOW,
            MailScope::All,
        )
        .unwrap();
        assert_eq!(
            f,
            Flushed {
                sent: 0,
                waiting: 1,
                budget_free_at: None,
                later: 0
            }
        );
    }

    #[test]
    fn backoff_doubles_from_30_s_to_1_h_with_20_percent_jitter() {
        assert_eq!(backoff(1, 0), Duration::from_secs(24));
        assert_eq!(backoff(1, 255), Duration::from_secs(36));
        assert_eq!(backoff(2, 0), Duration::from_secs(48));
        assert_eq!(backoff(8, 255), Duration::from_secs(4320));
        assert_eq!(backoff(u32::MAX, 0), Duration::from_secs(2880));
        assert!(
            (0..=255).all(|j| backoff(3, j) >= backoff(3, 0) && backoff(3, j) <= backoff(3, 255))
        );
    }

    #[test]
    fn with_a_relay_mail_takes_the_pairing_request_and_late_items_only() {
        let (paths, config, ids) = setup(20, &["BOOT", "VPN_CHANGED"]);
        let key = generate_signing_key().unwrap();
        let pair = EventId::new();
        queue(
            &paths,
            OutboxItem {
                id: pair,
                queued_at: NOW,
                event_type: "PAIR_REQUEST".into(),
                device_id: DeviceId::new(),
                envelope: Envelope::seal(Kind::Pair, &"p", &key).unwrap(),
            },
        )
        .unwrap();
        let stub = StubTransport::new_ok();
        let f = flush(&paths, &config, &stub, NOW + 1, MailScope::PairAndLate).unwrap();
        assert_eq!(
            (f.sent, f.later),
            (1, 2),
            "only the pairing request, at once"
        );
        let left: Vec<EventId> = pending(&paths).unwrap().iter().map(|i| i.id).collect();
        assert_eq!(left, ids);
        let f = flush(
            &paths,
            &config,
            &stub,
            NOW + DIRECT_FIRST,
            MailScope::PairAndLate,
        )
        .unwrap();
        assert_eq!(
            (f.sent, f.later),
            (2, 0),
            "after 10 minutes mail takes them too"
        );
        assert!(pending(&paths).unwrap().is_empty());
    }
}
