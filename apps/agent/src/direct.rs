//! Events to the bot: each outbox item goes as `Ask::Event` on the request path that the
//! right-click send uses (controller key through the relay, crate::send). This is the only way a
//! device reports to the bot: the relay is required.
//!
//! The bot answers `Noted` once the event is on its disk, `Refused` for an event it will never
//! take, `No` for "not now".

use crate::node::Agent;
use crate::send::{ask_bot, bot_addr};
use crate::{AgentError, OutboxItem, OutboxRecord, Paths, read_outbox, record};
use devicemesh_protocol::{Ask, AskReply, Envelope, EventData, Kind, random_bytes};
use iroh::Endpoint;
use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Notify, watch};

/// The bot answers within 65 s (its wait for the main loop); this waits a little longer.
pub const ITEM_WAIT: Duration = Duration::from_secs(70);
/// The longest wait between two tries: the bot is often back within minutes.
pub const MAX_WAIT: Duration = Duration::from_secs(5 * 60);

/// How one pass over the outbox ended.
#[derive(Debug, PartialEq, Eq)]
pub struct Pass {
    /// Items the bot took (`Noted`).
    pub noted: usize,
    /// Items the bot refused for good; dropped.
    pub refused: usize,
    /// Why the pass stopped early: the item and everything after it wait.
    pub stopped: Option<String>,
}

/// The items to send, oldest first. A replaceable event with a newer unsent one of the same type
/// is replaced (recorded), not sent.
pub fn due_items(paths: &Paths) -> Result<Vec<OutboxItem>, AgentError> {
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
    Ok(send)
}

/// Wait after the `failures`-th failed send in a row: 30 s doubling to 1 h,
/// with `jitter` (0..=255) mapped to -20 %..+20 %.
pub fn backoff(failures: u32, jitter: u8) -> Duration {
    let base = (30_000u64 << failures.saturating_sub(1).min(7)).min(3_600_000);
    Duration::from_millis(base * (800 + u64::from(jitter) * 400 / 255) / 1000)
}

/// Send the due items in order with `send`, until one is not taken. An item the bot took or
/// refused leaves the outbox (`Sent` with `at` 0). A pairing request from a release before 1.5.0
/// only went by mail: it leaves the outbox unsent, with a log line.
pub async fn pass<S, F>(paths: &Paths, mut send: S) -> Result<Pass, AgentError>
where
    S: FnMut(Envelope) -> F,
    F: Future<Output = Result<AskReply, String>>,
{
    let items = due_items(paths)?;
    let mut out = Pass {
        noted: 0,
        refused: 0,
        stopped: None,
    };
    for item in items {
        if item.envelope.kind == Kind::Pair {
            devicemesh_store::log_line!(
                "An old pairing request never reached the bot; if this device is not in the \
                 bot, run devicemesh-pair --reset."
            );
            record(paths, &OutboxRecord::Sent { id: item.id, at: 0 })?;
            continue;
        }
        match send(item.envelope.clone()).await {
            Ok(AskReply::Noted) => {
                out.noted += 1;
                devicemesh_store::log_line!("Event {} sent to the bot.", item.event_type);
            }
            Ok(AskReply::Refused { reason }) => {
                out.refused += 1;
                devicemesh_store::log_line!("The bot refused {}: {reason}", item.event_type);
            }
            Ok(AskReply::No { reason }) => {
                out.stopped = Some(reason);
                break;
            }
            Ok(other) => {
                out.stopped = Some(format!("unexpected answer {other:?}"));
                break;
            }
            Err(e) => {
                out.stopped = Some(e);
                break;
            }
        }
        record(paths, &OutboxRecord::Sent { id: item.id, at: 0 })?;
    }
    Ok(out)
}

/// Send the outbox to the bot while the device has a relay. `endpoint` is the agent's endpoint
/// now (None while it binds again). `wake`: an event was queued or the endpoint changed.
pub async fn send_loop(
    agent: Arc<Agent>,
    mut endpoint: watch::Receiver<Option<Endpoint>>,
    wake: Arc<Notify>,
) {
    let mut failures = 0u32;
    loop {
        // No relay: the bot cannot be reached; the events wait in the outbox.
        let ep = endpoint.borrow().clone();
        let (Some(ep), Ok(addr)) = (ep, bot_addr(&agent)) else {
            tokio::select! {
                () = wake.notified() => {}
                r = endpoint.changed() => if r.is_err() { return },
            }
            continue;
        };
        let sent = pass(agent.paths(), |envelope| {
            let (ep, addr) = (ep.clone(), addr.clone());
            async move { ask_bot(&ep, addr, &Ask::Event { envelope }, ITEM_WAIT).await }
        })
        .await;
        let p = match sent {
            Ok(p) => p,
            Err(e) => {
                devicemesh_store::log_line!("Events to the bot: {e}");
                return;
            }
        };
        let Some(why) = p.stopped else {
            failures = 0;
            tokio::select! {
                () = wake.notified() => {}
                r = endpoint.changed() => if r.is_err() { return },
            }
            continue;
        };
        if p.noted + p.refused > 0 {
            failures = 0;
        }
        failures += 1;
        let wait = backoff(failures, random_bytes::<1>().map_or(128, |b| b[0])).min(MAX_WAIT);
        devicemesh_store::log_line!(
            "Events not sent to the bot: {why}. Next try in {} s.",
            wait.as_secs()
        );
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = wake.notified() => {}
            r = endpoint.changed() => if r.is_err() { return },
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::{OutboxItem, pending, queue};
    use devicemesh_protocol::{DeviceId, EventId, generate_signing_key};
    use std::sync::Mutex;

    fn outbox(kinds: &[(&str, Kind)]) -> (Paths, Vec<EventId>) {
        let dir = std::env::temp_dir().join(format!("dm-direct-{}", EventId::new()));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::new(dir);
        let key = generate_signing_key().unwrap();
        let mut ids = Vec::new();
        for (t, kind) in kinds {
            let id = EventId::new();
            queue(
                &paths,
                OutboxItem {
                    id,
                    queued_at: 1,
                    event_type: (*t).into(),
                    device_id: DeviceId::new(),
                    envelope: Envelope::seal(*kind, &t, &key).unwrap(),
                },
            )
            .unwrap();
            ids.push(id);
        }
        (paths, ids)
    }

    type Seen = Arc<Mutex<Vec<Kind>>>;

    fn answers(
        list: Vec<Result<AskReply, String>>,
    ) -> (
        Seen,
        impl FnMut(Envelope) -> std::future::Ready<Result<AskReply, String>>,
    ) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (s, mut list) = (seen.clone(), list.into_iter());
        let f = move |e: Envelope| {
            s.lock().unwrap().push(e.kind);
            std::future::ready(list.next().unwrap_or(Ok(AskReply::Noted)))
        };
        (seen, f)
    }

    #[tokio::test]
    async fn taken_and_refused_items_leave_the_outbox_and_a_no_stops_the_pass() {
        let (paths, ids) = outbox(&[
            ("BOOT", Kind::Event),
            ("VPN_CHANGED", Kind::Event),
            ("AGENT_UPDATED", Kind::Event),
            ("SECURITY", Kind::Event),
        ]);
        let (_, send) = answers(vec![
            Ok(AskReply::Noted),
            Ok(AskReply::Refused {
                reason: "bad".into(),
            }),
            Ok(AskReply::No {
                reason: "busy".into(),
            }),
        ]);
        let p = pass(&paths, send).await.unwrap();
        assert_eq!((p.noted, p.refused), (1, 1));
        assert_eq!(p.stopped.as_deref(), Some("busy"));
        let left: Vec<EventId> = pending(&paths).unwrap().iter().map(|i| i.id).collect();
        assert_eq!(
            left,
            ids[2..].to_vec(),
            "the item that got No and the rest wait, in order"
        );
        let (_, send) = answers(vec![Err("Cannot reach the bot".into())]);
        let p = pass(&paths, send).await.unwrap();
        assert_eq!(p.noted, 0);
        assert_eq!(pending(&paths).unwrap().len(), 2);
    }

    #[tokio::test]
    async fn an_old_pairing_request_leaves_the_outbox_unsent() {
        let (paths, _) = outbox(&[("PAIR_REQUEST", Kind::Pair), ("BOOT", Kind::Event)]);
        let (seen, send) = answers(Vec::new());
        let p = pass(&paths, send).await.unwrap();
        assert_eq!(p.noted, 1);
        assert_eq!(*seen.lock().unwrap(), vec![Kind::Event]);
        assert!(pending(&paths).unwrap().is_empty());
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
}
