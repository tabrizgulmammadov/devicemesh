//! Requests from the owner's devices ([`devicemesh_protocol::ASK_ALPN`]): the device list, a
//! grant for a file that someone sends from the device's own right-click menu, and the device's
//! events (crate::events).
//!
//! [`serve`] accepts on one controller endpoint. A connection from a key that is not an
//! authorized device of this bot is closed before anything is read. The request goes to the main
//! loop as an [`AskCall`]; the answer comes back on its oneshot.

use devicemesh_framing::{Limit, read_body, write_body};
use devicemesh_protocol::{Ask, AskReply, VerifyingKey};
use std::collections::HashSet;
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::sync::{Semaphore, mpsc, oneshot};

/// Connections served at once; more are closed at once.
pub const MAX_ASKS: usize = 16;
/// The request must come this soon.
pub const READ_WAIT: Duration = Duration::from_secs(10);
/// The main loop's answer must come this soon (a send waits for the receiver's grant).
pub const ANSWER_WAIT: Duration = Duration::from_secs(65);
/// Requests waiting for the main loop, at most.
pub const QUEUE: usize = 32;

/// One request for the main loop.
pub struct AskCall {
    /// The controller key whose endpoint took the connection: it names the account.
    pub controller: VerifyingKey,
    /// The asking device's key, from the connection.
    pub device_key: [u8; 32],
    pub ask: Ask,
    pub reply: oneshot::Sender<AskReply>,
}

/// Device keys that may ask, for every account of this bot.
pub type Allowed = Arc<RwLock<HashSet<[u8; 32]>>>;

/// Serve requests on `endpoint` until it closes.
pub async fn serve(
    endpoint: iroh::Endpoint,
    controller: VerifyingKey,
    allowed: Allowed,
    calls: mpsc::Sender<AskCall>,
) {
    let slots = Arc::new(Semaphore::new(MAX_ASKS));
    while let Some(incoming) = endpoint.accept().await {
        let Ok(slot) = slots.clone().try_acquire_owned() else {
            incoming.refuse();
            continue;
        };
        let (allowed, calls) = (allowed.clone(), calls.clone());
        tokio::spawn(async move {
            if let Ok(conn) = incoming.await
                && let Err(e) = one(conn, controller, &allowed, &calls).await
            {
                devicemesh_store::log_line!("device request: {e}");
            }
            drop(slot);
        });
    }
}

async fn one(
    conn: iroh::endpoint::Connection,
    controller: VerifyingKey,
    allowed: &Allowed,
    calls: &mpsc::Sender<AskCall>,
) -> Result<(), String> {
    let key = *conn.remote_id().as_bytes();
    let known = allowed.read().map(|a| a.contains(&key)).unwrap_or(false);
    if !known || conn.alpn() != devicemesh_protocol::ASK_ALPN {
        conn.close(1u32.into(), b"not a device of this bot");
        return Ok(());
    }
    let (mut send, mut recv) = tokio::time::timeout(READ_WAIT, conn.accept_bi())
        .await
        .map_err(|_| "no request".to_owned())?
        .map_err(|e| e.to_string())?;
    let body = tokio::time::timeout(READ_WAIT, read_body(&mut recv, Limit::PIPE))
        .await
        .map_err(|_| "no request".to_owned())?
        .map_err(|e| e.to_string())?
        .ok_or("no request")?;
    let reply = match Ask::decode(&body) {
        // An event this bot cannot read never becomes readable: the device drops it.
        Err(_) if Ask::names_event(&body) => AskReply::Refused {
            reason: "bad event".into(),
        },
        Err(_) => AskReply::No {
            reason: "bad request".into(),
        },
        Ok(ask) => {
            let (tx, rx) = oneshot::channel();
            let call = AskCall {
                controller,
                device_key: key,
                ask,
                reply: tx,
            };
            if calls.try_send(call).is_err() {
                AskReply::No {
                    reason: "the bot is busy; try again".into(),
                }
            } else {
                match tokio::time::timeout(ANSWER_WAIT, rx).await {
                    Ok(Ok(r)) => r,
                    _ => AskReply::No {
                        reason: "the bot did not answer in time".into(),
                    },
                }
            }
        }
    };
    write_body(&mut send, &reply.encode(), Limit::PIPE)
        .await
        .map_err(|e| e.to_string())?;
    send.finish().map_err(|e| e.to_string())?;
    let _ = tokio::time::timeout(Duration::from_secs(5), conn.closed()).await;
    Ok(())
}
