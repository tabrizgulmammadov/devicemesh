//! A file that the person at this device sends from the right-click menu
//! (`devicemesh-desktop --send`).
//!
//! The window connects to the helper socket (or the Windows send pipe), and the OS check of
//! [`crate::desktop_hub`] runs on its `FromSender::Hello`. Then [`arrive`] decides its role: the
//! first window of an OS session leads; a window that comes while the leader is still picking
//! only hands over its paths (Explorer starts one process per selected file). The leader goes to
//! [`run`], which asks the bot for the devices and a grant per file, and copies each file
//! straight to the other device on the peer path of `file_send_to`.

use crate::desktop::HelperIo;
use crate::node::Agent;
use devicemesh_framing::{Limit, read_body, write_body};
use devicemesh_protocol::{
    Ask, AskReply, FileSendTo, FromSender, MAX_FILE_BYTES, MAX_SEND_FILES, ToSender,
    decode_file_data,
};
use iroh::{Endpoint, EndpointAddr};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::sync::{mpsc, watch};

/// A joining window must send its paths this soon.
pub const PATHS_WAIT: Duration = Duration::from_secs(5);
/// Each data body of a file must come this soon.
pub const BODY_WAIT: Duration = Duration::from_secs(60);
/// One file may take this long.
pub const FILE_DEADLINE: Duration = Duration::from_secs(30 * 60);
/// Waits for the bot: the connection, the list, a grant (the bot dials the other device first),
/// and the note of how a file ended.
pub const CONNECT_WAIT: Duration = Duration::from_secs(20);
pub const LIST_WAIT: Duration = Duration::from_secs(15);
pub const GRANT_WAIT: Duration = Duration::from_secs(60);
pub const NOTE_WAIT: Duration = Duration::from_secs(10);

/// The leader windows of the OS sessions, by session name.
#[derive(Default)]
struct Rooms {
    next: u64,
    by_session: HashMap<String, Room>,
}

struct Room {
    id: u64,
    /// The leader sent its first file: joiners are refused from now on.
    started: bool,
    more: mpsc::Sender<Vec<String>>,
}

/// Where checked send connections go. Cloned into the helper socket or pipe server.
#[derive(Clone)]
pub struct SendSink {
    rooms: Arc<Mutex<Rooms>>,
    tx: mpsc::Sender<SendConn>,
}

/// A leader window for [`run`].
pub struct SendConn {
    pub session: String,
    io: Box<dyn HelperIo>,
    more: mpsc::Receiver<Vec<String>>,
    room: RoomGuard,
}

/// Removes the leader's room when the send ends.
struct RoomGuard {
    rooms: Arc<Mutex<Rooms>>,
    session: String,
    id: u64,
}

impl RoomGuard {
    fn start(&self) {
        if let Ok(mut rooms) = self.rooms.lock()
            && let Some(r) = rooms.by_session.get_mut(&self.session)
            && r.id == self.id
        {
            r.started = true;
        }
    }
}

impl Drop for RoomGuard {
    fn drop(&mut self) {
        if let Ok(mut rooms) = self.rooms.lock()
            && rooms
                .by_session
                .get(&self.session)
                .is_some_and(|r| r.id == self.id)
        {
            rooms.by_session.remove(&self.session);
        }
    }
}

/// The sink and the receiver that [`run`] reads.
pub fn channel() -> (SendSink, mpsc::Receiver<SendConn>) {
    let (tx, rx) = mpsc::channel(4);
    (
        SendSink {
            rooms: Arc::default(),
            tx,
        },
        rx,
    )
}

enum Role {
    Lead(SendConn),
    Join,
    Busy,
}

impl SendSink {
    fn role(&self, session: &str, io: Box<dyn HelperIo>) -> (Role, Option<Box<dyn HelperIo>>) {
        let Ok(mut rooms) = self.rooms.lock() else {
            return (Role::Busy, Some(io));
        };
        if let Some(room) = rooms.by_session.get(session) {
            let role = if room.started { Role::Busy } else { Role::Join };
            return (role, Some(io));
        }
        rooms.next += 1;
        let id = rooms.next;
        let (more, more_rx) = mpsc::channel(MAX_SEND_FILES);
        rooms.by_session.insert(
            session.to_owned(),
            Room {
                id,
                started: false,
                more,
            },
        );
        let conn = SendConn {
            session: session.to_owned(),
            io,
            more: more_rx,
            room: RoomGuard {
                rooms: self.rooms.clone(),
                session: session.to_owned(),
                id,
            },
        };
        (Role::Lead(conn), None)
    }

    /// Hand `paths` to the leader of `session` if it is still picking.
    fn forward(&self, session: &str, paths: Vec<String>) -> bool {
        let Ok(rooms) = self.rooms.lock() else {
            return false;
        };
        rooms
            .by_session
            .get(session)
            .is_some_and(|r| !r.started && r.more.try_send(paths).is_ok())
    }
}

async fn write<W: tokio::io::AsyncWrite + Unpin>(io: &mut W, m: &ToSender) -> Result<(), String> {
    write_body(io, &m.encode(), Limit::PIPE)
        .await
        .map_err(|e| format!("send window: {e}"))
}

/// Refuse a send connection with `reason`, then close it.
pub async fn refuse(mut io: Box<dyn HelperIo>, reason: &str) {
    let _ = write(
        &mut io,
        &ToSender::Refused {
            reason: reason.into(),
        },
    )
    .await;
    let _ = io.shutdown().await;
}

/// A send connection that passed the OS check for `session`: lead, join or refuse.
pub async fn arrive(sink: &SendSink, session: &str, io: Box<dyn HelperIo>) -> Result<(), String> {
    match sink.role(session, io) {
        (Role::Lead(mut conn), _) => {
            write(&mut conn.io, &ToSender::Welcome).await?;
            if let Err(
                mpsc::error::TrySendError::Full(conn) | mpsc::error::TrySendError::Closed(conn),
            ) = sink.tx.try_send(conn)
            {
                refuse(conn.io, "this device cannot send files now; try again").await;
            }
            Ok(())
        }
        (Role::Busy, Some(io)) => {
            refuse(io, "another send is running on this device").await;
            Ok(())
        }
        (Role::Join, Some(mut io)) => {
            write(&mut io, &ToSender::Join).await?;
            let body = tokio::time::timeout(PATHS_WAIT, read_body(&mut io, Limit::PIPE))
                .await
                .map_err(|_| "the joining window sent no paths".to_owned())?
                .map_err(|e| format!("send window: {e}"))?
                .ok_or("the joining window closed")?;
            let paths = match FromSender::decode(&body) {
                Ok(FromSender::Paths { paths }) => paths,
                _ => return Err("the joining window sent no paths".into()),
            };
            if sink.forward(session, paths) {
                write(&mut io, &ToSender::Joined).await?;
                let _ = io.shutdown().await;
            } else {
                refuse(io, "another send is running on this device").await;
            }
            Ok(())
        }
        (_, None) => Ok(()),
    }
}

/// The bot's address for this agent's requests: its controller key through the relay.
pub(crate) fn bot_addr(agent: &Agent) -> Result<EndpointAddr, String> {
    if let Some(addr) = agent.bot_addr_override() {
        return Ok(addr);
    }
    let key = agent.controller().map_err(|e| e.to_string())?;
    let relay = agent
        .relay()
        .map_err(|e| e.to_string())?
        .ok_or("This device has no relay set, so it cannot reach the bot.")?;
    let id = iroh::PublicKey::from_bytes(key.as_bytes()).map_err(|e| e.to_string())?;
    Ok(EndpointAddr::new(id).with_relay_url(relay))
}

/// One request to the bot (`ASK_ALPN`), one connection.
pub async fn ask_bot(
    endpoint: &Endpoint,
    addr: EndpointAddr,
    ask: &Ask,
    wait: Duration,
) -> Result<AskReply, String> {
    let conn = tokio::time::timeout(
        CONNECT_WAIT,
        endpoint.connect(addr, devicemesh_protocol::ASK_ALPN),
    )
    .await
    .map_err(|_| "Cannot reach the bot: no answer within 20 s".to_owned())?
    .map_err(|e| {
        let text = e.to_string();
        if text.contains("no_application_protocol") || text.contains("application protocol") {
            "Update the DeviceMesh bot: it does not take requests from devices yet.".to_owned()
        } else {
            format!("Cannot reach the bot: {text}")
        }
    })?;
    let (mut send, mut recv) = conn
        .open_bi()
        .await
        .map_err(|e| format!("Cannot reach the bot: {e}"))?;
    write_body(&mut send, &ask.encode(), Limit::PIPE)
        .await
        .map_err(|e| format!("Cannot reach the bot: {e}"))?;
    send.finish()
        .map_err(|e| format!("Cannot reach the bot: {e}"))?;
    let body = tokio::time::timeout(wait, read_body(&mut recv, Limit::PIPE))
        .await
        .map_err(|_| "The bot did not answer in time".to_owned())?
        .map_err(|e| format!("The bot: {e}"))?
        .ok_or("The bot closed without an answer")?;
    conn.close(0u32.into(), b"done");
    AskReply::decode(&body).map_err(|e| format!("The bot: {e}"))
}

/// While the agent binds again (a new key or relay), it holds no endpoint.
const REBINDING: &str = "DeviceMesh is reconnecting on this device; try again in a moment.";

/// Serve the leaders that the sink hands over, one at a time, until the sink is gone. Each
/// request reads the endpoint as it is now (a key rotation or relay change binds a new one).
pub async fn run(
    agent: Arc<Agent>,
    mut conns: mpsc::Receiver<SendConn>,
    endpoint: watch::Receiver<Option<Endpoint>>,
) {
    while let Some(conn) = conns.recv().await {
        let session = conn.session.clone();
        if let Err(e) = serve(&agent, conn, &endpoint).await {
            devicemesh_store::log_line!("Send from session {session}: {e}");
        }
    }
}

/// One leader window until it closes.
pub async fn serve(
    agent: &Agent,
    conn: SendConn,
    endpoint: &watch::Receiver<Option<Endpoint>>,
) -> Result<(), String> {
    let SendConn {
        session,
        io,
        mut more,
        room,
    } = conn;
    let (mut read, mut write_half) = tokio::io::split(io);
    devicemesh_store::log_line!("Send window in session {session} opened.");
    loop {
        let body = tokio::select! {
            Some(paths) = more.recv() => {
                write(&mut write_half, &ToSender::MorePaths { paths }).await?;
                continue;
            }
            body = read_body(&mut read, Limit::PIPE) => body,
        };
        let Some(body) = body.map_err(|e| format!("send window: {e}"))? else {
            return Ok(());
        };
        match FromSender::decode(&body) {
            Ok(FromSender::AskPeers) => {
                let ep = endpoint.borrow().clone();
                let reply = match (ep, bot_addr(agent)) {
                    (Some(ep), Ok(addr)) => ask_bot(&ep, addr, &Ask::Devices, LIST_WAIT).await,
                    (None, _) => Err(REBINDING.into()),
                    (_, Err(e)) => Err(e),
                };
                let m = match reply {
                    Ok(AskReply::Devices { devices }) => ToSender::Peers { devices },
                    Ok(AskReply::No { reason }) => ToSender::PeersFailed { reason },
                    Ok(other) => ToSender::PeersFailed {
                        reason: format!("the bot answered {other:?}"),
                    },
                    Err(reason) => ToSender::PeersFailed { reason },
                };
                write(&mut write_half, &m).await?;
            }
            Ok(FromSender::File { to, name, size }) => {
                room.start();
                let ep = endpoint.borrow().clone();
                let outcome = match ep {
                    None => Err(Fail::Refused(REBINDING.into())),
                    Some(ep) => tokio::time::timeout(
                        FILE_DEADLINE,
                        one_file(agent, &ep, &mut read, &mut write_half, to, name, size),
                    )
                    .await
                    .unwrap_or_else(|_| {
                        Err(Fail::Broken("the file took longer than 30 minutes".into()))
                    }),
                };
                let (ok, text, broken) = match outcome {
                    Ok(text) => (true, text, false),
                    Err(Fail::Refused(text)) => (false, text, false),
                    Err(Fail::Broken(text)) => (false, text, true),
                };
                // The window may be gone after a broken file; the bot hears it either way.
                let _ = write(&mut write_half, &ToSender::Result { ok, text }).await;
                if broken {
                    return Err("the file stopped".into());
                }
            }
            Ok(FromSender::Hello { .. } | FromSender::Paths { .. }) => {
                return Err("unexpected message".into());
            }
            Err(e) => return Err(format!("bad message: {e}")),
        }
    }
}

/// How a file failed: `Refused` before any byte was read (the window goes on with the next
/// file), `Broken` after (the connection is not in step any more).
enum Fail {
    Refused(String),
    Broken(String),
}

async fn one_file(
    agent: &Agent,
    endpoint: &Endpoint,
    read: &mut ReadHalf<Box<dyn HelperIo>>,
    write_half: &mut WriteHalf<Box<dyn HelperIo>>,
    to: devicemesh_protocol::DeviceId,
    name: devicemesh_protocol::FileName,
    size: u64,
) -> Result<String, Fail> {
    if size == 0 || size > MAX_FILE_BYTES {
        return Err(Fail::Refused("a file can be 1 byte to 500 MB".into()));
    }
    let addr = bot_addr(agent).map_err(Fail::Refused)?;
    let reply = ask_bot(
        endpoint,
        addr.clone(),
        &Ask::Send { to, name, size },
        GRANT_WAIT,
    )
    .await
    .map_err(Fail::Refused)?;
    let send: FileSendTo = match reply {
        AskReply::Go { to: send } if send.to == to && send.name == name => send,
        AskReply::Go { .. } => {
            return Err(Fail::Refused("the bot answered for another file".into()));
        }
        AskReply::No { reason } => return Err(Fail::Refused(reason)),
        other => return Err(Fail::Refused(format!("the bot answered {other:?}"))),
    };
    let note = |ok: bool, text: String| {
        let (endpoint, addr) = (endpoint.clone(), addr.clone());
        async move {
            let sent = Ask::Sent {
                transfer_id: send.transfer_id,
                ok,
                text,
            };
            if let Err(e) = ask_bot(&endpoint, addr, &sent, NOTE_WAIT).await {
                devicemesh_store::log_line!("Send note to the bot: {e}");
            }
        }
    };
    let Some(_busy) = agent.desktop.busy() else {
        let why = "another file is on its way".to_owned();
        note(false, why.clone()).await;
        return Err(Fail::Refused(why));
    };
    let relay = agent.relay().map_err(|e| Fail::Refused(e.to_string()))?;
    let mut out = match crate::node::peer_connect(endpoint, relay, send, size).await {
        Ok(out) => out,
        Err(why) => {
            note(false, why.clone()).await;
            return Err(Fail::Refused(why));
        }
    };
    if let Err(e) = write(write_half, &ToSender::Go).await {
        note(false, "the sender stopped".into()).await;
        return Err(Fail::Broken(e));
    }
    let mut hash = Sha256::new();
    let mut total = 0u64;
    while total < size {
        let body = match tokio::time::timeout(BODY_WAIT, read_body(read, Limit::PIPE)).await {
            Ok(Ok(Some(body))) => body,
            _ => {
                note(false, "the sender stopped".into()).await;
                return Err(Fail::Broken("the window stopped sending".into()));
            }
        };
        let Ok(bytes) = decode_file_data(&body) else {
            note(false, "the sender stopped".into()).await;
            return Err(Fail::Broken("the window sent something else".into()));
        };
        total += bytes.len() as u64;
        if total > size {
            note(false, "the sender sent too many bytes".into()).await;
            return Err(Fail::Broken("more bytes than the file's size".into()));
        }
        hash.update(bytes);
        if let Err(e) = out.write_all(bytes).await {
            let why = format!("the other device stopped the file: {e}");
            note(false, why.clone()).await;
            return Err(Fail::Broken(why));
        }
    }
    match crate::node::peer_finish(out, hash.finalize().into()).await {
        Ok(text) => {
            note(true, text.clone()).await;
            Ok(text)
        }
        Err(why) => {
            note(false, why.clone()).await;
            Err(Fail::Refused(why))
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    async fn next(io: &mut tokio::io::DuplexStream) -> ToSender {
        let body = read_body(io, Limit::PIPE).await.unwrap().unwrap();
        ToSender::decode(&body).unwrap()
    }

    #[tokio::test]
    async fn the_first_window_leads_and_later_ones_hand_over_their_paths() {
        let (sink, mut conns) = channel();
        let (a, mut a_far) = duplex(1 << 16);
        arrive(&sink, "3", Box::new(a)).await.unwrap();
        assert_eq!(next(&mut a_far).await, ToSender::Welcome);
        let mut lead = conns.try_recv().unwrap();
        assert_eq!(lead.session, "3");

        // A second window of the same session joins.
        let (b, mut b_far) = duplex(1 << 16);
        let paths = FromSender::Paths {
            paths: vec!["/home/t/b.txt".into()],
        };
        write_body(&mut b_far, &paths.encode(), Limit::PIPE)
            .await
            .unwrap();
        arrive(&sink, "3", Box::new(b)).await.unwrap();
        assert_eq!(next(&mut b_far).await, ToSender::Join);
        assert_eq!(next(&mut b_far).await, ToSender::Joined);
        assert_eq!(
            lead.more.try_recv().unwrap(),
            vec!["/home/t/b.txt".to_owned()]
        );

        // Another session leads on its own.
        let (c, mut c_far) = duplex(1 << 16);
        arrive(&sink, "4", Box::new(c)).await.unwrap();
        assert_eq!(next(&mut c_far).await, ToSender::Welcome);

        // After the leader's first file, a new window is refused.
        lead.room.start();
        let (d, mut d_far) = duplex(1 << 16);
        arrive(&sink, "3", Box::new(d)).await.unwrap();
        assert!(matches!(next(&mut d_far).await, ToSender::Refused { .. }));

        // When the leader is gone, the next window leads.
        drop(lead);
        let (e, mut e_far) = duplex(1 << 16);
        arrive(&sink, "3", Box::new(e)).await.unwrap();
        assert_eq!(next(&mut e_far).await, ToSender::Welcome);
    }
}
