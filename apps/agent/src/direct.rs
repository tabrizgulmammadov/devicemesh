//! Events straight to the bot, in place of mail: each outbox item goes as `Ask::Event` on the
//! request path that the right-click send uses (controller key through the relay, crate::send).
//!
//! The bot answers `Noted` once the event is on its disk, `Refused` for an event it will never
//! take, `No` for "not now". The first `Noted` proves the path: the agent then removes the mailbox
//! password and mail stops (crate::mail::send_loop). The pairing request still goes by mail.

use crate::mail::{backoff, due_items};
use crate::node::Agent;
use crate::send::{ask_bot, bot_addr};
use crate::{AgentError, OutboxRecord, Paths, record};
use devicemesh_protocol::{Ask, AskReply, Envelope, Kind, random_bytes};
use iroh::Endpoint;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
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
    /// A pairing request waits for mail.
    pub pair_waiting: bool,
}

/// Send the due items in order with `send`, until one is not taken. Pairing requests are left for
/// mail. An item the bot took or refused leaves the outbox (recorded with `at` 0, so it does not
/// count against the mail budget).
pub async fn pass<S, F>(paths: &Paths, mut send: S) -> Result<Pass, AgentError>
where
    S: FnMut(Envelope) -> F,
    F: Future<Output = Result<AskReply, String>>,
{
    let (items, _) = due_items(paths)?;
    let mut out = Pass {
        noted: 0,
        refused: 0,
        stopped: None,
        pair_waiting: false,
    };
    for item in items {
        if item.envelope.kind == Kind::Pair {
            out.pair_waiting = true;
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

/// What the direct loop shares with the rest of the agent: the wake for a queued event, and the
/// flag that stops the mail loop.
#[derive(Default)]
pub struct Wake {
    pub wake: Arc<Notify>,
    pub mail_off: Arc<AtomicBool>,
}

/// Send the outbox to the bot while the device has a relay. `endpoint` is the agent's endpoint
/// now (None while it binds again). `wake`: an event was queued or the endpoint changed.
/// `mail_off` is set when the mailbox password was removed, which ends the mail loop.
pub async fn send_loop(
    agent: Arc<Agent>,
    mut endpoint: watch::Receiver<Option<Endpoint>>,
    wake: Arc<Notify>,
    mail_off: Arc<AtomicBool>,
) {
    let mut failures = 0u32;
    let mut proven = false;
    loop {
        // No relay: the bot cannot be reached this way, and mail carries everything.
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
        if p.noted > 0 && !proven && !p.pair_waiting {
            proven = true;
            match agent.drop_mail_password() {
                Ok(true) => {
                    mail_off.store(true, Ordering::Relaxed);
                    wake.notify_one();
                    devicemesh_store::log_line!(
                        "Events go straight to the bot; the mailbox password was removed from this device."
                    );
                }
                Ok(false) => mail_off.store(true, Ordering::Relaxed),
                Err(e) => devicemesh_store::log_line!("Mailbox password not removed: {e}"),
            }
        }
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
        // Direct sends do not count against the mail budget.
        assert!(
            crate::read_outbox(&paths)
                .unwrap()
                .sent_at
                .iter()
                .all(|&at| at == 0)
        );
        let (_, send) = answers(vec![Err("Cannot reach the bot".into())]);
        let p = pass(&paths, send).await.unwrap();
        assert_eq!(p.noted, 0);
        assert_eq!(pending(&paths).unwrap().len(), 2);
    }

    #[tokio::test]
    async fn a_pairing_request_stays_for_mail() {
        let (paths, ids) = outbox(&[("PAIR_REQUEST", Kind::Pair), ("BOOT", Kind::Event)]);
        let (seen, send) = answers(Vec::new());
        let p = pass(&paths, send).await.unwrap();
        assert!(p.pair_waiting);
        assert_eq!(p.noted, 1);
        assert_eq!(*seen.lock().unwrap(), vec![Kind::Event]);
        let left: Vec<EventId> = pending(&paths).unwrap().iter().map(|i| i.id).collect();
        assert_eq!(left, vec![ids[0]]);
    }
}
