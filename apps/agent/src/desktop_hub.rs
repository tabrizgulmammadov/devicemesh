//! The helper table and the handshake of the helper pipe, the same on every OS (ADR 0027,
//! Decisions 3 and 7).
//!
//! An OS server accepts connections and asks the OS who the client is: the user id of a Unix
//! socket client, or the session and process id of a Windows pipe client. That is the `peer`.
//! The hub does the rest. The first body must come within [`FIRST_BODY_WAIT`]. A
//! `FromHelper::Hello` goes to the [`Gate`], which accepts or refuses the peer for the session it
//! names and gives the session kind and user from the OS; an accepted helper keeps its control
//! connection in the table. To stream, [`Hub::open`] sends `ToHelper::Open` with a random nonce;
//! the helper connects again and sends `FromHelper::Stream` with it, and the hub takes that
//! connection only from the same peer as the control connection.
//!
//! The hub works on any byte stream, so its tests run on every OS.

use crate::desktop::{HelperFuture, HelperIo};
use crate::desktop_pipe::{Checked, FIRST_BODY_WAIT, MAX_HANDSHAKES, STREAM_WAIT};
use devicemesh_framing::{Limit, read_body, write_body};
use devicemesh_protocol::{
    DisplaySession, FromHelper, MAX_TARGETS, Monitor, Target, ToHelper, Uuid,
};
use std::collections::HashMap;
use std::fmt::Display;
use std::sync::{Arc, Mutex};
use tokio::io::AsyncWrite;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot, watch};

/// Who a client is, from the OS. Two connections of the same helper have equal peers.
pub trait Peer: Clone + PartialEq + Display + Send + Sync + 'static {}
impl<T: Clone + PartialEq + Display + Send + Sync + 'static> Peer for T {}

/// The OS check of a control connection (ADR 0027, Decision 3).
pub trait Gate<P>: Send + Sync {
    /// Accept the helper `peer` for `os_session`, or say why not.
    fn check(&self, os_session: &str, peer: &P) -> Result<Checked, String>;

    /// The session to try for a send window whose named session failed (Linux: the user's
    /// active graphical session). None: no other try.
    fn fallback_session(&self, _peer: &P) -> Option<String> {
        None
    }
}

type Writer = Box<dyn AsyncWrite + Unpin + Send>;

struct Entry<P> {
    session: u32,
    os_session: String,
    peer: P,
    checked: Checked,
    monitors: Vec<Monitor>,
    /// The helper said it encodes video (ADR 0034).
    video: bool,
    /// The helper said it saves files (`FromHelper::Files`).
    files: bool,
    /// The helper said it types text and reads the clipboard (`FromHelper::Text`).
    text: bool,
    control: Arc<tokio::sync::Mutex<Writer>>,
}

struct Table<P> {
    next: u32,
    entries: Vec<Entry<P>>,
}

/// An `open()` that waits for its stream connection.
struct Waiting<P> {
    peer: P,
    tx: oneshot::Sender<Box<dyn HelperIo>>,
}

/// The table of checked helpers and the streams being opened.
pub struct Hub<P> {
    gate: Arc<dyn Gate<P>>,
    table: Mutex<Table<P>>,
    waiting: Mutex<HashMap<u64, Waiting<P>>>,
    handshakes: Arc<Semaphore>,
    /// Where checked send windows go ([`crate::send`]); None: they are refused.
    send: Option<crate::send::SendSink>,
}

/// 64 random bits from the OS generator (a v4 UUID's two halves, so the fixed bits mix).
fn nonce() -> u64 {
    let (a, b) = Uuid::new_v4().as_u64_pair();
    a ^ b
}

impl<P: Peer> Hub<P> {
    pub fn new(gate: Arc<dyn Gate<P>>) -> Arc<Self> {
        Self::with_send(gate, None)
    }

    /// A hub that also takes send windows (`FromSender::Hello`) and hands them to `send`.
    pub fn with_send(gate: Arc<dyn Gate<P>>, send: Option<crate::send::SendSink>) -> Arc<Self> {
        Arc::new(Self {
            gate,
            table: Mutex::new(Table {
                next: 1,
                entries: Vec::new(),
            }),
            waiting: Mutex::new(HashMap::new()),
            handshakes: Arc::new(Semaphore::new(MAX_HANDSHAKES)),
            send,
        })
    }

    /// Serve one new connection from `peer` on its own task until it closes or `stopped`
    /// changes. With [`MAX_HANDSHAKES`] connections still in their first seconds, it is closed
    /// at once. Needs a tokio runtime.
    pub fn serve<S: HelperIo + 'static>(
        self: &Arc<Self>,
        stream: S,
        peer: P,
        stopped: watch::Receiver<()>,
    ) {
        let Ok(permit) = self.handshakes.clone().try_acquire_owned() else {
            return;
        };
        let hub = self.clone();
        tokio::spawn(async move {
            if let Err(why) = hub.connection(stream, peer, permit, stopped).await {
                devicemesh_store::log_line!("Desktop helper connection closed: {why}");
            }
        });
    }

    /// Sessions with a checked helper, with the kind and user from the OS.
    pub fn targets(&self) -> Vec<Target> {
        let Ok(table) = self.table.lock() else {
            return Vec::new();
        };
        table
            .entries
            .iter()
            .map(|e| Target {
                session: e.session,
                kind: e.checked.kind,
                user: e.checked.user.clone(),
                monitors: e.monitors.clone(),
            })
            .collect()
    }

    /// The display report of each session with a checked helper: its display system from the
    /// OS check and the monitors the helper reported.
    pub fn displays(&self) -> Vec<DisplaySession> {
        let Ok(table) = self.table.lock() else {
            return Vec::new();
        };
        table
            .entries
            .iter()
            .map(|e| DisplaySession::new(e.checked.display, &e.monitors).in_session(e.session))
            .collect()
    }

    /// A stream to the helper of `session` (`Helpers::open`). Failures are logged.
    pub fn open(self: &Arc<Self>, session: u32) -> HelperFuture {
        self.stream(session, |nonce| ToHelper::Open { nonce })
    }

    /// A file stream to the helper of `session` (`Helpers::receive`), only when it said
    /// `Files`: an older helper ends its control connection on `Receive`.
    pub fn receive(self: &Arc<Self>, session: u32) -> HelperFuture {
        if !self.files(session) {
            return Box::pin(async { None });
        }
        self.stream(session, |nonce| ToHelper::Receive { nonce })
    }

    /// `true` when the helper of `session` said it saves files.
    pub fn files(&self, session: u32) -> bool {
        self.table
            .lock()
            .is_ok_and(|t| t.entries.iter().any(|e| e.session == session && e.files))
    }

    /// `true` when the helper of `session` said it types text and reads the clipboard.
    pub fn text(&self, session: u32) -> bool {
        self.table
            .lock()
            .is_ok_and(|t| t.entries.iter().any(|e| e.session == session && e.text))
    }

    fn set_text(&self, session: u32) {
        if let Ok(mut table) = self.table.lock()
            && let Some(e) = table.entries.iter_mut().find(|e| e.session == session)
        {
            e.text = true;
        }
    }

    fn set_files(&self, session: u32) {
        if let Ok(mut table) = self.table.lock()
            && let Some(e) = table.entries.iter_mut().find(|e| e.session == session)
        {
            e.files = true;
        }
    }

    fn stream(self: &Arc<Self>, session: u32, ask: fn(u64) -> ToHelper) -> HelperFuture {
        let hub = self.clone();
        Box::pin(async move {
            match hub.open_stream(session, ask).await {
                Ok(io) => Some(io),
                Err(e) => {
                    devicemesh_store::log_line!("Desktop helper stream not opened: {e}");
                    None
                }
            }
        })
    }

    /// The OS now says other things about `os_session` (for example, a user signed in on the
    /// sign-in screen). The helper's entry shows them from now on.
    pub fn update(&self, os_session: &str, checked: &Checked) {
        if let Ok(mut table) = self.table.lock() {
            for e in table
                .entries
                .iter_mut()
                .filter(|e| e.os_session == os_session)
            {
                e.checked = checked.clone();
            }
        }
    }

    /// How many `open()` calls wait for their stream now.
    #[cfg(test)]
    pub(crate) fn waiting_count(&self) -> usize {
        self.waiting.lock().map_or(0, |w| w.len())
    }

    async fn open_stream(
        &self,
        session: u32,
        ask: fn(u64) -> ToHelper,
    ) -> Result<Box<dyn HelperIo>, String> {
        let (peer, control) = {
            let table = self.table.lock().map_err(|_| "lock poisoned")?;
            let e = table
                .entries
                .iter()
                .find(|e| e.session == session)
                .ok_or_else(|| format!("no helper for session {session}"))?;
            (e.peer.clone(), e.control.clone())
        };
        let nonce = nonce();
        let (tx, rx) = oneshot::channel();
        self.waiting
            .lock()
            .map_err(|_| "lock poisoned")?
            .insert(nonce, Waiting { peer, tx });
        let opened = tokio::time::timeout(STREAM_WAIT, async {
            {
                let mut w = control.lock().await;
                write_body(&mut *w, &ask(nonce).encode(), Limit::PIPE)
                    .await
                    .map_err(|e| format!("Open to session {session}: {e}"))?;
            }
            rx.await
                .map_err(|_| format!("session {session} closed its stream"))
        })
        .await;
        if let Ok(mut waiting) = self.waiting.lock() {
            waiting.remove(&nonce);
        }
        match opened {
            Ok(Ok(stream)) => Ok(stream),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(format!("no stream from session {session} within 5 s")),
        }
    }

    /// Give a stream connection to the `open()` that waits for its nonce, if the client is the
    /// same peer as the helper's control connection. Another peer leaves the wait in place for
    /// the real helper.
    fn deliver(&self, nonce: u64, peer: &P, stream: Box<dyn HelperIo>) -> Result<(), String> {
        let mut waiting = self.waiting.lock().map_err(|_| "lock poisoned")?;
        match waiting.remove(&nonce) {
            Some(w) if w.peer == *peer => {
                w.tx.send(stream)
                    .map_err(|_| "the open request gave up".to_owned())
            }
            Some(w) => {
                let expected = w.peer.to_string();
                waiting.insert(nonce, w);
                Err(format!(
                    "stream from {peer}, the helper of the session is {expected}"
                ))
            }
            None => Err("stream with an unknown nonce".into()),
        }
    }

    /// Put a checked helper in the table. One helper per OS session: a second one is refused
    /// while the first one's connection is open (its entry goes when it closes).
    fn add(
        &self,
        os_session: &str,
        peer: P,
        checked: Checked,
        control: Writer,
    ) -> Result<u32, String> {
        let mut table = self.table.lock().map_err(|_| "lock poisoned")?;
        if table.entries.iter().any(|e| e.os_session == os_session) {
            return Err(format!("session {os_session} already has a helper"));
        }
        if table.entries.len() >= MAX_TARGETS {
            return Err(format!("already {MAX_TARGETS} helpers"));
        }
        let session = table.next;
        table.next = table.next.wrapping_add(1).max(1);
        table.entries.push(Entry {
            session,
            os_session: os_session.to_owned(),
            peer,
            checked,
            monitors: Vec::new(),
            video: false,
            files: false,
            text: false,
            control: Arc::new(tokio::sync::Mutex::new(control)),
        });
        Ok(session)
    }

    /// `true` when the helper of `session` said it encodes video (ADR 0034).
    pub fn video(&self, session: u32) -> bool {
        self.table
            .lock()
            .is_ok_and(|t| t.entries.iter().any(|e| e.session == session && e.video))
    }

    fn set_video(&self, session: u32, video: bool) {
        if let Ok(mut table) = self.table.lock()
            && let Some(e) = table.entries.iter_mut().find(|e| e.session == session)
        {
            e.video = video;
        }
    }

    fn set_monitors(&self, session: u32, monitors: Vec<Monitor>) {
        if let Ok(mut table) = self.table.lock()
            && let Some(e) = table.entries.iter_mut().find(|e| e.session == session)
        {
            e.monitors = monitors;
        }
    }

    fn remove(&self, session: u32) {
        if let Ok(mut table) = self.table.lock() {
            table.entries.retain(|e| e.session != session);
        }
    }

    /// One new connection: its first body says whether it is a control or a stream connection.
    async fn connection<S: HelperIo + 'static>(
        &self,
        mut stream: S,
        peer: P,
        permit: OwnedSemaphorePermit,
        stopped: watch::Receiver<()>,
    ) -> Result<(), String> {
        // Any local process may connect: the OS check comes after this body (ADR 0027).
        let first = read_body(&mut stream, Limit::FIRST);
        let body = match tokio::time::timeout(FIRST_BODY_WAIT, first).await {
            Ok(Ok(Some(body))) => body,
            Ok(Ok(None)) => return Err(format!("{peer} closed before its first message")),
            Ok(Err(e)) => return Err(format!("{peer}: {e}")),
            Err(_) => return Err(format!("{peer} sent no first message within 5 s")),
        };
        if body.first() == Some(&devicemesh_protocol::T_SEND) {
            drop(permit);
            return self.send_window(Box::new(stream), peer, &body).await;
        }
        match FromHelper::decode(&body) {
            Ok(FromHelper::Hello { os_session, .. }) => {
                let gate = self.gate.clone();
                let (s, p) = (os_session.clone(), peer.clone());
                let checked = tokio::task::spawn_blocking(move || gate.check(&s, &p))
                    .await
                    .map_err(|e| format!("session check: {e}"))?
                    .map_err(|e| format!("helper {peer} for session {os_session:?}: {e}"))?;
                drop(permit);
                self.control(stream, peer, &os_session, checked, stopped)
                    .await
            }
            Ok(FromHelper::Stream { nonce }) => {
                drop(permit);
                self.deliver(nonce, &peer, Box::new(stream))
            }
            Ok(
                FromHelper::Monitors(_)
                | FromHelper::Features { .. }
                | FromHelper::Files
                | FromHelper::Text
                | FromHelper::Ready
                | FromHelper::Saved { .. }
                | FromHelper::NotSaved { .. }
                | FromHelper::Listing(_)
                | FromHelper::Sending { .. }
                | FromHelper::Page { .. },
            ) => Err(format!("{peer} sent a control message before Hello")),
            Err(e) => Err(format!("bad first message from {peer}: {e}")),
        }
    }

    /// A send window ([`crate::send`]): the same OS check as a helper, for a person at a screen
    /// (console or remote), then [`crate::send::arrive`]. Every refusal says why.
    async fn send_window(
        &self,
        io: Box<dyn crate::desktop::HelperIo>,
        peer: P,
        body: &[u8],
    ) -> Result<(), String> {
        use devicemesh_protocol::{FromSender, SessionKind};
        let Ok(FromSender::Hello { os_session, .. }) = FromSender::decode(body) else {
            crate::send::refuse(io, "the first message must be Hello").await;
            return Err(format!("bad send hello from {peer}"));
        };
        let Some(sink) = self.send.clone() else {
            crate::send::refuse(io, "this device cannot send files").await;
            return Ok(());
        };
        let gate = self.gate.clone();
        let p = peer.clone();
        let named = os_session.clone();
        let checked = tokio::task::spawn_blocking(move || {
            let first =
                (!named.is_empty()).then(|| gate.check(&named, &p).map(|c| (named.clone(), c)));
            match first {
                Some(Ok(ok)) => Ok(ok),
                other => {
                    let why = match other {
                        Some(Err(e)) => e,
                        _ => "no session named".to_owned(),
                    };
                    match gate.fallback_session(&p) {
                        Some(s) => gate.check(&s, &p).map(|c| (s, c)),
                        None => Err(why),
                    }
                }
            }
        })
        .await
        .map_err(|e| format!("session check: {e}"))?;
        let (session, checked) = match checked {
            Ok(ok) => ok,
            Err(why) => {
                crate::send::refuse(io, &format!("this session cannot send files: {why}")).await;
                return Err(format!("send window {peer}: {why}"));
            }
        };
        if !matches!(checked.kind, SessionKind::Console | SessionKind::Remote) {
            crate::send::refuse(io, "only a person signed in at the screen can send files").await;
            return Ok(());
        }
        crate::send::arrive(&sink, &session, io).await
    }

    /// A checked control connection: keep it in the table until it closes.
    async fn control<S: HelperIo + 'static>(
        &self,
        stream: S,
        peer: P,
        os_session: &str,
        checked: Checked,
        mut stopped: watch::Receiver<()>,
    ) -> Result<(), String> {
        let (read, write) = tokio::io::split(stream);
        let mut read = read;
        let (kind, user) = (checked.kind, checked.user.clone());
        let session = self.add(os_session, peer, checked, Box::new(write))?;
        devicemesh_store::log_line!(
            "Desktop helper for session {os_session} ({kind:?}, {user:?}) connected as {session}."
        );
        let result = loop {
            let body = tokio::select! {
                _ = stopped.changed() => break Ok(()),
                body = read_body(&mut read, Limit::PIPE) => body,
            };
            match body {
                Ok(None) => break Ok(()),
                Err(e) => break Err(format!("session {os_session}: {e}")),
                Ok(Some(body)) => match FromHelper::decode(&body) {
                    Ok(FromHelper::Monitors(monitors)) => self.set_monitors(session, monitors),
                    Ok(FromHelper::Features { video }) => self.set_video(session, video),
                    Ok(FromHelper::Files) => self.set_files(session),
                    Ok(FromHelper::Text) => self.set_text(session),
                    Ok(_) => break Err(format!("session {os_session}: unexpected message")),
                    // A newer helper may say more (ADR 0034): skip what this agent does not know.
                    Err(_) => {}
                },
            }
        };
        self.remove(session);
        devicemesh_store::log_line!("Desktop helper for session {os_session} left.");
        result
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use devicemesh_protocol::{DisplayKind, SessionKind};
    use tokio::io::{DuplexStream, duplex};

    /// A test peer: one number.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Id(u32);

    impl Display for Id {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "client {}", self.0)
        }
    }

    /// Accepts peer N for session "N" only.
    struct SameNumber;

    impl Gate<Id> for SameNumber {
        fn check(&self, os_session: &str, peer: &Id) -> Result<Checked, String> {
            if os_session == peer.0.to_string() {
                Ok(Checked {
                    kind: SessionKind::Console,
                    user: "ann".into(),
                    display: DisplayKind::X11,
                })
            } else {
                Err("not this client's session".into())
            }
        }
    }

    fn pipe() -> (DuplexStream, DuplexStream) {
        duplex(1 << 16)
    }

    /// Session "c" is at the screen, "r" remote, "s" the sign-in screen, "o" not on the screen;
    /// peer 9 falls back to "c".
    struct Kinds;

    impl Gate<Id> for Kinds {
        fn check(&self, os_session: &str, _peer: &Id) -> Result<Checked, String> {
            let kind = match os_session {
                "c" => SessionKind::Console,
                "r" => SessionKind::Remote,
                "s" => SessionKind::SignIn,
                "o" => SessionKind::Other,
                _ => return Err("no such session".into()),
            };
            Ok(Checked {
                kind,
                user: "ann".into(),
                display: DisplayKind::X11,
            })
        }

        fn fallback_session(&self, peer: &Id) -> Option<String> {
            (peer.0 == 9).then(|| "c".to_owned())
        }
    }

    #[tokio::test]
    async fn a_send_window_comes_in_only_from_a_person_at_a_screen() {
        use devicemesh_protocol::{FromSender, ToSender};
        let (sink, mut leaders) = crate::send::channel();
        let hub = Hub::with_send(Arc::new(Kinds), Some(sink));
        let (_stop, stopped) = watch::channel(());
        let mut n = 0;
        for (session, peer, welcome) in [
            ("c", 1, true),
            ("r", 2, true),
            ("s", 3, false),
            ("o", 4, false),
            ("x", 5, false),
            ("", 6, false),
            // No session named, but the OS says which one this user is at.
            ("", 9, true),
        ] {
            let (mut ours, theirs) = pipe();
            hub.serve(theirs, Id(peer), stopped.clone());
            let hello = FromSender::Hello {
                os_session: session.into(),
                user: "ann".into(),
            };
            write_body(&mut ours, &hello.encode(), Limit::PIPE)
                .await
                .unwrap();
            let body = read_body(&mut ours, Limit::PIPE).await.unwrap().unwrap();
            let answer = ToSender::decode(&body).unwrap();
            if welcome {
                assert_eq!(answer, ToSender::Welcome, "{session:?}");
                n += 1;
                let conn = leaders.recv().await.unwrap();
                assert_eq!(conn.session, if session.is_empty() { "c" } else { session });
                // The leader's room ends with it, so the next window leads too.
                drop(conn);
            } else {
                assert!(
                    matches!(answer, ToSender::Refused { .. }),
                    "{session:?}: {answer:?}"
                );
            }
        }
        assert_eq!(n, 3);
        // A hub with no send sink refuses every send window.
        let hub = Hub::new(Arc::new(Kinds));
        let (mut ours, theirs) = pipe();
        hub.serve(theirs, Id(1), stopped);
        let hello = FromSender::Hello {
            os_session: "c".into(),
            user: "ann".into(),
        };
        write_body(&mut ours, &hello.encode(), Limit::PIPE)
            .await
            .unwrap();
        let body = read_body(&mut ours, Limit::PIPE).await.unwrap().unwrap();
        assert!(matches!(
            ToSender::decode(&body).unwrap(),
            ToSender::Refused { .. }
        ));
    }

    #[tokio::test]
    async fn a_stream_from_another_peer_is_refused_and_the_wait_stays() {
        let hub = Hub::new(Arc::new(SameNumber));
        let (tx, mut rx) = oneshot::channel();
        hub.waiting
            .lock()
            .unwrap()
            .insert(77, Waiting { peer: Id(1), tx });
        assert_eq!(hub.waiting_count(), 1);
        let err = hub.deliver(77, &Id(2), Box::new(pipe().0)).unwrap_err();
        assert!(err.contains("client 2"), "{err}");
        assert!(rx.try_recv().is_err());
        hub.deliver(77, &Id(1), Box::new(pipe().0)).unwrap();
        assert!(rx.await.is_ok());
        assert!(hub.deliver(78, &Id(1), Box::new(pipe().0)).is_err());
    }

    #[tokio::test]
    async fn a_helper_says_it_encodes_video_and_unknown_messages_are_skipped() {
        let hub = Hub::new(Arc::new(SameNumber));
        let (_stop, stopped) = watch::channel(());
        let (mut ours, theirs) = pipe();
        hub.serve(theirs, Id(4), stopped);
        let hello = FromHelper::Hello {
            os_session: "4".into(),
            kind: SessionKind::Console,
            user: "ann".into(),
        };
        write_body(&mut ours, &hello.encode().unwrap(), Limit::PIPE)
            .await
            .unwrap();
        // A tag from a later helper, then Features: the connection stays (ADR 0034).
        write_body(&mut ours, &[0x3f, 1, 2], Limit::PIPE)
            .await
            .unwrap();
        let features = FromHelper::Features { video: true };
        write_body(&mut ours, &features.encode().unwrap(), Limit::PIPE)
            .await
            .unwrap();
        let mut session = None;
        for _ in 0..500 {
            session = hub.targets().first().map(|t| t.session);
            if session.is_some_and(|s| hub.video(s)) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let session = session.expect("the helper is in the table");
        assert!(hub.video(session));
        assert!(!hub.video(session + 1));
        // Text comes later on the same connection; until then the agent answers for the helper.
        assert!(!hub.text(session));
        write_body(&mut ours, &FromHelper::Text.encode().unwrap(), Limit::PIPE)
            .await
            .unwrap();
        for _ in 0..500 {
            if hub.text(session) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(hub.text(session));
        assert!(!hub.text(session + 1));
    }

    #[tokio::test]
    async fn only_a_helper_that_said_files_gets_receive() {
        let hub = Hub::new(Arc::new(SameNumber));
        let (_stop, stopped) = watch::channel(());
        let (mut ours, theirs) = pipe();
        hub.serve(theirs, Id(5), stopped);
        let hello = FromHelper::Hello {
            os_session: "5".into(),
            kind: SessionKind::Console,
            user: "ann".into(),
        };
        write_body(&mut ours, &hello.encode().unwrap(), Limit::PIPE)
            .await
            .unwrap();
        let mut session = None;
        for _ in 0..500 {
            session = hub.targets().first().map(|t| t.session);
            if session.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let session = session.expect("the helper is in the table");
        // Without `Files`, no `Receive` goes out: an older helper would close the connection.
        assert!(!hub.files(session));
        assert!(hub.receive(session).await.is_none());
        assert_eq!(hub.waiting_count(), 0);
        write_body(&mut ours, &FromHelper::Files.encode().unwrap(), Limit::PIPE)
            .await
            .unwrap();
        for _ in 0..500 {
            if hub.files(session) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(hub.files(session));
        // Now `Receive` goes out on the control connection, with a nonce.
        let waiting = hub.receive(session);
        let opened = tokio::spawn(waiting);
        let mut bodies = devicemesh_framing::Bodies::new(&mut ours, Limit::PIPE);
        let body = bodies.next().await.unwrap().unwrap();
        assert!(matches!(
            ToHelper::decode(&body).unwrap(),
            ToHelper::Receive { .. }
        ));
        opened.abort();
    }

    #[tokio::test]
    async fn update_changes_the_kind_and_user_of_a_session() {
        let hub = Hub::new(Arc::new(SameNumber));
        let (_stop, stopped) = watch::channel(());
        let (mut ours, theirs) = pipe();
        hub.serve(theirs, Id(4), stopped);
        let hello = FromHelper::Hello {
            os_session: "4".into(),
            kind: SessionKind::Other,
            user: "mallory".into(),
        };
        write_body(&mut ours, &hello.encode().unwrap(), Limit::PIPE)
            .await
            .unwrap();
        for _ in 0..500 {
            if !hub.targets().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(hub.targets()[0].user, "ann");
        // The display system is the gate's, the monitors are the helper's.
        let monitors = FromHelper::Monitors(vec![Monitor {
            id: 0,
            name: "screen".into(),
            x: 0,
            y: 0,
            width: 1280,
            height: 800,
            primary: true,
        }]);
        write_body(&mut ours, &monitors.encode().unwrap(), Limit::PIPE)
            .await
            .unwrap();
        for _ in 0..500 {
            if hub.displays()[0].monitors == 1 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let shown = hub.displays();
        assert_eq!((shown[0].kind, shown[0].monitors), (DisplayKind::X11, 1));
        hub.update(
            "4",
            &Checked {
                kind: SessionKind::SignIn,
                user: String::new(),
                display: DisplayKind::X11,
            },
        );
        hub.update(
            "5",
            &Checked {
                kind: SessionKind::Remote,
                user: "bob".into(),
                display: DisplayKind::X11,
            },
        );
        let t = hub.targets();
        assert_eq!((t[0].kind, t[0].user.as_str()), (SessionKind::SignIn, ""));
    }
}
