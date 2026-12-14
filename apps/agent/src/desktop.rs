//! Remote desktop sessions in the agent (ADR 0026, step 3).
//!
//! A signed `DesktopGrant` command puts a grant here. The viewer then dials with its own key and
//! [`DESKTOP_ALPN`], opens one stream and sends `Hello`. The agent takes the grant (once), checks
//! it, connects to the desktop helper in the user's session and relays bodies both ways: input from
//! the viewer only in `control` mode, screen messages from the helper only after a check.
//! Grants live in memory only: an agent restart drops them.

use devicemesh_protocol::{
    DesktopGrant, DesktopMode, EndReason, MAX_DESKTOP_MESSAGE, ToAgent, ToViewer, Uuid, ViewerKey,
};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::watch;

/// A session ends after this long without input from the viewer (ADR 0026, Decision 5).
pub const IDLE: Duration = Duration::from_secs(30 * 60);
/// The viewer must send `Hello` this soon after it connects.
pub const HELLO_WAIT: Duration = Duration::from_secs(10);
/// At most this many unused grants wait at once; a new one drops the oldest.
pub const MAX_GRANTS: usize = 4;

/// Bytes to and from the desktop helper: a local pipe in production, an in-memory pipe in tests.
pub trait HelperIo: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> HelperIo for T {}

pub type HelperFuture = Pin<Box<dyn Future<Output = Option<Box<dyn HelperIo>>> + Send>>;
/// Connect to the helper of the signed-in user. `None`: no helper runs.
pub type ConnectHelper = Arc<dyn Fn() -> HelperFuture + Send + Sync>;

/// The helpers of the device's sessions (ADR 0027). The pipe server implements it; the session
/// relay uses it to list targets and to open a stream to one session's helper.
pub trait Helpers: Send + Sync {
    /// Sessions that have a checked helper now, with their monitors.
    fn targets(&self) -> Vec<devicemesh_protocol::Target>;
    /// A stream connection to the helper of `session`: the server has sent
    /// `ToHelper::Open` and got the matching `FromHelper::Stream`. The caller sends
    /// `ToHelper::Start` next. `None` when the session has no helper or it did not answer.
    fn open(&self, session: u32) -> HelperFuture;
}

/// First body from the agent to the helper: which session, and whether input may come.
/// Agent-local: the helper ships in the agent package (ADR 0026, Decision 1).
const T_START: u8 = 0x20;

pub fn start_body(session_id: Uuid, mode: DesktopMode) -> Vec<u8> {
    let mut out = vec![T_START];
    out.extend(session_id.as_bytes());
    out.push(u8::from(mode.allows_input()));
    out
}

/// Read one length-prefixed body. `None` at a clean end of the stream.
pub async fn read_body(r: &mut (impl AsyncRead + Unpin)) -> std::io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_DESKTOP_MESSAGE {
        return Err(std::io::Error::other("desktop message too large"));
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).await?;
    Ok(Some(body))
}

/// Reads length-prefixed bodies like [`read_body`], but keeps bytes read so
/// far in its own buffer. So it is safe in `tokio::select!`: a cancelled read
/// loses nothing.
struct Bodies<R> {
    r: R,
    buf: Vec<u8>,
}

impl<R: AsyncRead + Unpin> Bodies<R> {
    fn new(r: R) -> Self {
        Self { r, buf: Vec::new() }
    }

    async fn next(&mut self) -> std::io::Result<Option<Vec<u8>>> {
        loop {
            let mut want = 4;
            if let Some(len) = self.buf.get(..4) {
                let len = u32::from_be_bytes([len[0], len[1], len[2], len[3]]) as usize;
                if len > MAX_DESKTOP_MESSAGE {
                    return Err(std::io::Error::other("desktop message too large"));
                }
                want = 4 + len;
                if self.buf.len() >= want {
                    let body = self.buf[4..want].to_vec();
                    self.buf.drain(..want);
                    return Ok(Some(body));
                }
            }
            self.buf.reserve(want - self.buf.len());
            if self.r.read_buf(&mut self.buf).await? == 0 {
                return if self.buf.is_empty() {
                    Ok(None)
                } else {
                    Err(std::io::ErrorKind::UnexpectedEof.into())
                };
            }
        }
    }
}

pub async fn write_body(w: &mut (impl AsyncWrite + Unpin), body: &[u8]) -> std::io::Result<()> {
    let len = u32::try_from(body.len()).map_err(|_| std::io::Error::other("too large"))?;
    w.write_all(&len.to_be_bytes()).await?;
    w.write_all(body).await?;
    w.flush().await
}

struct Pending {
    grant: DesktopGrant,
    issued_at: u64,
}

/// Grants and the one running session of this device.
pub struct Desktop {
    /// From `config.toml` `remote_desktop`. Off by default (ADR 0026, Decision 1).
    enabled: bool,
    connect: Option<ConnectHelper>,
    grants: Mutex<Vec<Pending>>,
    running: Mutex<Option<Uuid>>,
    stop: watch::Sender<u64>,
}

/// What the viewer gets when the agent does not start a session.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    NoGrant,
    Busy,
}

impl Desktop {
    pub fn new(enabled: bool, connect: Option<ConnectHelper>) -> Self {
        Self {
            enabled,
            connect,
            grants: Mutex::new(Vec::new()),
            running: Mutex::new(None),
            stop: watch::channel(0).0,
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Store a grant from a verified command. Returns the text for the command result.
    pub fn grant(&self, grant: DesktopGrant, issued_at: u64) -> Result<&'static str, String> {
        if !self.enabled {
            return Err("remote desktop is off on this device".into());
        }
        let mut grants = self.grants.lock().map_err(|_| "lock poisoned".to_owned())?;
        grants.retain(|p| p.grant.session_id != grant.session_id);
        if grants.len() >= MAX_GRANTS {
            grants.remove(0);
        }
        grants.push(Pending { grant, issued_at });
        Ok("granted")
    }

    /// End the running session and drop every unused grant.
    pub fn stop(&self) -> Result<&'static str, String> {
        self.grants
            .lock()
            .map_err(|_| "lock poisoned".to_owned())?
            .clear();
        let running = self
            .running
            .lock()
            .map_err(|_| "lock poisoned".to_owned())?
            .is_some();
        self.stop.send_modify(|n| *n += 1);
        Ok(if running { "stopped" } else { "no session" })
    }

    /// Take the grant of `session_id` (single use) and check it for this viewer.
    fn take(&self, viewer: &ViewerKey, session_id: Uuid, now_ms: u64) -> Option<DesktopGrant> {
        let mut grants = self.grants.lock().ok()?;
        let i = grants
            .iter()
            .position(|p| p.grant.session_id == session_id)?;
        let p = &grants[i];
        // A key that is not the grant's does not use it up: the right viewer can still come.
        if p.grant.viewer_key != *viewer {
            return None;
        }
        let p = grants.remove(i);
        p.grant
            .check(p.issued_at, viewer, session_id, now_ms)
            .ok()
            .map(|()| p.grant)
    }

    /// Run one viewer connection on its first bidirectional stream.
    pub async fn session<S, R>(
        &self,
        viewer: ViewerKey,
        mut to_viewer: S,
        mut from_viewer: R,
        now_ms: impl Fn() -> u64,
    ) -> Result<(), String>
    where
        S: AsyncWrite + Unpin,
        R: AsyncRead + Unpin,
    {
        let hello = tokio::time::timeout(HELLO_WAIT, read_body(&mut from_viewer)).await;
        let session_id = match hello {
            Ok(Ok(Some(body))) => match ToAgent::decode(&body) {
                Ok(ToAgent::Hello { session_id }) => session_id,
                _ => return Err("first desktop message is not Hello".into()),
            },
            _ => return Err("no Hello from the viewer".into()),
        };
        let Some(grant) = self.take(&viewer, session_id, now_ms()) else {
            end(&mut to_viewer, EndReason::Denied).await;
            return Err(Refused::NoGrant.to_string());
        };
        let busy = {
            let mut running = self.running.lock().map_err(|_| "lock poisoned")?;
            let busy = running.is_some();
            if !busy {
                *running = Some(session_id);
            }
            busy
        };
        if busy {
            end(&mut to_viewer, EndReason::Denied).await;
            return Err(Refused::Busy.to_string());
        }
        let outcome = self.relay(grant, &mut to_viewer, &mut from_viewer).await;
        if let Ok(mut running) = self.running.lock() {
            *running = None;
        }
        if let Some(reason) = outcome.end {
            end(&mut to_viewer, reason).await;
        }
        let _ = to_viewer.shutdown().await;
        outcome.error.map_or(Ok(()), Err)
    }

    async fn relay(
        &self,
        grant: DesktopGrant,
        to_viewer: &mut (impl AsyncWrite + Unpin),
        from_viewer: &mut (impl AsyncRead + Unpin),
    ) -> Outcome {
        let helper = match &self.connect {
            Some(connect) => connect().await,
            None => None,
        };
        let Some(helper) = helper else {
            return Outcome::end(EndReason::HelperGone);
        };
        let (from_helper, mut to_helper) = tokio::io::split(helper);
        let mut from_helper = Bodies::new(from_helper);
        let mut from_viewer = Bodies::new(from_viewer);
        if write_body(&mut to_helper, &start_body(grant.session_id, grant.mode))
            .await
            .is_err()
        {
            return Outcome::end(EndReason::HelperGone);
        }
        let mut stop = self.stop.subscribe();
        stop.mark_unchanged();
        let idle = tokio::time::sleep(IDLE);
        tokio::pin!(idle);
        loop {
            tokio::select! {
                _ = stop.changed() => return Outcome::end(EndReason::StoppedByOwner),
                () = &mut idle => return Outcome::end(EndReason::Idle),
                body = from_viewer.next() => {
                    let body = match body {
                        Ok(Some(body)) => body,
                        // The viewer left.
                        Ok(None) | Err(_) => return Outcome::default(),
                    };
                    let Ok(msg) = ToAgent::decode(&body) else {
                        return Outcome::error("bad message from the viewer");
                    };
                    if !msg.is_input() {
                        return Outcome::error("second Hello from the viewer");
                    }
                    idle.as_mut().reset(tokio::time::Instant::now() + IDLE);
                    if !grant.mode.allows_input() {
                        continue;
                    }
                    if write_body(&mut to_helper, &body).await.is_err() {
                        return Outcome::end(EndReason::HelperGone);
                    }
                }
                body = from_helper.next() => {
                    let body = match body {
                        Ok(Some(body)) => body,
                        Ok(None) | Err(_) => return Outcome::end(EndReason::HelperGone),
                    };
                    match ToViewer::decode(&body) {
                        // The person at the device pressed Stop, or denied the prompt.
                        Ok(ToViewer::End(reason)) => return Outcome::end(reason),
                        Ok(_) => {}
                        Err(_) => return Outcome::end(EndReason::HelperGone),
                    }
                    if write_body(to_viewer, &body).await.is_err() {
                        return Outcome::default();
                    }
                }
            }
        }
    }
}

/// Tell the viewer why the session ends. The viewer may be gone already.
async fn end(to_viewer: &mut (impl AsyncWrite + Unpin), reason: EndReason) {
    if let Ok(body) = ToViewer::End(reason).encode() {
        let _ = write_body(to_viewer, &body).await;
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Refused::NoGrant => "desktop viewer without a valid grant",
            Refused::Busy => "a desktop session already runs",
        })
    }
}

#[derive(Default)]
struct Outcome {
    end: Option<EndReason>,
    error: Option<String>,
}

impl Outcome {
    fn end(reason: EndReason) -> Self {
        Self {
            end: Some(reason),
            error: None,
        }
    }

    fn error(text: &str) -> Self {
        Self {
            end: None,
            error: Some(text.into()),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use devicemesh_protocol::{Button, GRANT_TTL_MS};
    use tokio::io::{DuplexStream, duplex};

    const NOW: u64 = 1_800_000_000_000;
    const VIEWER: ViewerKey = ViewerKey([7; 32]);

    fn grant(mode: DesktopMode, id: u128) -> DesktopGrant {
        DesktopGrant {
            viewer_key: VIEWER,
            mode,
            expires_at: NOW + GRANT_TTL_MS,
            session_id: Uuid::from_u128(id),
        }
    }

    /// A fake helper: the test holds the other end of the pipe.
    fn with_helper() -> (Desktop, tokio::sync::mpsc::Receiver<DuplexStream>) {
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        let connect: ConnectHelper = Arc::new(move || {
            let tx = tx.clone();
            Box::pin(async move {
                let (ours, theirs) = duplex(1 << 20);
                tx.send(theirs).await.ok()?;
                Some(Box::new(ours) as Box<dyn HelperIo>)
            })
        });
        (Desktop::new(true, Some(connect)), rx)
    }

    struct Viewer {
        to_agent: DuplexStream,
        from_agent: DuplexStream,
    }

    impl Viewer {
        async fn send(&mut self, m: ToAgent) {
            write_body(&mut self.to_agent, &m.encode()).await.unwrap();
        }

        async fn next(&mut self) -> Option<ToViewer> {
            read_body(&mut self.from_agent)
                .await
                .unwrap()
                .map(|b| ToViewer::decode(&b).unwrap())
        }
    }

    /// Start a session task for `key`; the viewer sends `Hello` for session `id`.
    async fn connect(
        desktop: &Arc<Desktop>,
        key: ViewerKey,
        id: u128,
    ) -> (Viewer, tokio::task::JoinHandle<Result<(), String>>) {
        let (to_agent, agent_in) = duplex(1 << 20);
        let (agent_out, from_agent) = duplex(1 << 20);
        let d = desktop.clone();
        let task = tokio::spawn(async move { d.session(key, agent_out, agent_in, || NOW).await });
        let mut v = Viewer {
            to_agent,
            from_agent,
        };
        v.send(ToAgent::Hello {
            session_id: Uuid::from_u128(id),
        })
        .await;
        (v, task)
    }

    async fn helper_start(rx: &mut tokio::sync::mpsc::Receiver<DuplexStream>) -> DuplexStream {
        let mut h = rx.recv().await.unwrap();
        let start = read_body(&mut h).await.unwrap().unwrap();
        assert_eq!(start[0], T_START);
        h
    }

    #[tokio::test]
    async fn a_grant_is_refused_while_remote_desktop_is_off() {
        let d = Desktop::new(false, None);
        assert!(d.grant(grant(DesktopMode::View, 1), NOW).is_err());
        assert_eq!(d.stop(), Ok("no session"));
    }

    #[tokio::test]
    async fn a_viewer_without_a_grant_is_denied() {
        let (d, _rx) = with_helper();
        let d = Arc::new(d);
        let (mut v, task) = connect(&d, VIEWER, 1).await;
        assert_eq!(v.next().await, Some(ToViewer::End(EndReason::Denied)));
        assert!(task.await.unwrap().is_err());
    }

    #[tokio::test]
    async fn another_key_does_not_use_up_the_grant_and_the_grant_works_once() {
        let (d, mut rx) = with_helper();
        let d = Arc::new(d);
        d.grant(grant(DesktopMode::View, 1), NOW).unwrap();

        let (mut thief, task) = connect(&d, ViewerKey([8; 32]), 1).await;
        assert_eq!(thief.next().await, Some(ToViewer::End(EndReason::Denied)));
        assert!(task.await.unwrap().is_err());

        let (mut v, task) = connect(&d, VIEWER, 1).await;
        let mut h = helper_start(&mut rx).await;
        write_body(
            &mut h,
            &ToViewer::Screen {
                width: 800,
                height: 600,
            }
            .encode()
            .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(
            v.next().await,
            Some(ToViewer::Screen {
                width: 800,
                height: 600
            })
        );
        drop(v);
        assert_eq!(task.await.unwrap(), Ok(()));

        let (mut again, task) = connect(&d, VIEWER, 1).await;
        assert_eq!(again.next().await, Some(ToViewer::End(EndReason::Denied)));
        assert!(task.await.unwrap().is_err());
    }

    #[tokio::test]
    async fn an_expired_grant_is_denied() {
        let (d, _rx) = with_helper();
        let d = Arc::new(d);
        // Issued 11 minutes ago with a 10-minute life.
        let mut g = grant(DesktopMode::View, 1);
        g.expires_at = NOW - 60_000;
        d.grant(g, NOW - 11 * 60_000).unwrap();
        let (mut v, _task) = connect(&d, VIEWER, 1).await;
        assert_eq!(v.next().await, Some(ToViewer::End(EndReason::Denied)));
    }

    #[tokio::test]
    async fn view_mode_drops_input_and_control_mode_passes_it() {
        for (mode, passes) in [(DesktopMode::View, false), (DesktopMode::Control, true)] {
            let (d, mut rx) = with_helper();
            let d = Arc::new(d);
            d.grant(grant(mode, 1), NOW).unwrap();
            let (mut v, task) = connect(&d, VIEWER, 1).await;
            let mut h = rx.recv().await.unwrap();
            let start = read_body(&mut h).await.unwrap().unwrap();
            assert_eq!(start, start_body(Uuid::from_u128(1), mode));
            let click = ToAgent::Button {
                button: Button::Left,
                down: true,
            };
            v.send(click).await;
            drop(v);
            task.await.unwrap().unwrap();
            let got = read_body(&mut h).await.unwrap();
            assert_eq!(got.is_some(), passes, "{mode:?}");
            if let Some(body) = got {
                assert_eq!(ToAgent::decode(&body).unwrap(), click);
            }
        }
    }

    #[tokio::test]
    async fn one_session_at_a_time() {
        let (d, mut rx) = with_helper();
        let d = Arc::new(d);
        d.grant(grant(DesktopMode::View, 1), NOW).unwrap();
        d.grant(grant(DesktopMode::View, 2), NOW).unwrap();
        let (_first, _task) = connect(&d, VIEWER, 1).await;
        let _h = helper_start(&mut rx).await;
        let (mut second, task) = connect(&d, VIEWER, 2).await;
        assert_eq!(second.next().await, Some(ToViewer::End(EndReason::Denied)));
        assert_eq!(task.await.unwrap(), Err(Refused::Busy.to_string()));
    }

    #[tokio::test]
    async fn stop_ends_the_session_and_drops_unused_grants() {
        let (d, mut rx) = with_helper();
        let d = Arc::new(d);
        d.grant(grant(DesktopMode::Control, 1), NOW).unwrap();
        d.grant(grant(DesktopMode::Control, 2), NOW).unwrap();
        let (mut v, task) = connect(&d, VIEWER, 1).await;
        let _h = helper_start(&mut rx).await;
        assert_eq!(d.stop(), Ok("stopped"));
        assert_eq!(
            v.next().await,
            Some(ToViewer::End(EndReason::StoppedByOwner))
        );
        task.await.unwrap().unwrap();
        let (mut later, _task) = connect(&d, VIEWER, 2).await;
        assert_eq!(later.next().await, Some(ToViewer::End(EndReason::Denied)));
    }

    #[tokio::test]
    async fn stop_at_the_device_and_a_missing_helper_reach_the_viewer() {
        let (d, mut rx) = with_helper();
        let d = Arc::new(d);
        d.grant(grant(DesktopMode::View, 1), NOW).unwrap();
        let (mut v, task) = connect(&d, VIEWER, 1).await;
        let mut h = helper_start(&mut rx).await;
        let stop = ToViewer::End(EndReason::StoppedAtDevice).encode().unwrap();
        write_body(&mut h, &stop).await.unwrap();
        assert_eq!(
            v.next().await,
            Some(ToViewer::End(EndReason::StoppedAtDevice))
        );
        task.await.unwrap().unwrap();

        let d = Arc::new(Desktop::new(true, None));
        d.grant(grant(DesktopMode::View, 1), NOW).unwrap();
        let (mut v, _task) = connect(&d, VIEWER, 1).await;
        assert_eq!(v.next().await, Some(ToViewer::End(EndReason::HelperGone)));
    }

    #[tokio::test(start_paused = true)]
    async fn thirty_minutes_without_input_ends_the_session() {
        let (d, mut rx) = with_helper();
        let d = Arc::new(d);
        d.grant(grant(DesktopMode::Control, 1), NOW).unwrap();
        let (mut v, task) = connect(&d, VIEWER, 1).await;
        let _h = helper_start(&mut rx).await;
        tokio::time::sleep(IDLE - Duration::from_secs(60)).await;
        v.send(ToAgent::MouseMove { x: 1, y: 1 }).await;
        tokio::time::sleep(IDLE - Duration::from_secs(60)).await;
        assert!(!task.is_finished());
        assert_eq!(v.next().await, Some(ToViewer::End(EndReason::Idle)));
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn bad_bodies_from_either_side_end_the_session() {
        let (d, mut rx) = with_helper();
        let d = Arc::new(d);
        d.grant(grant(DesktopMode::Control, 1), NOW).unwrap();
        let (mut v, task) = connect(&d, VIEWER, 1).await;
        let _h = helper_start(&mut rx).await;
        write_body(&mut v.to_agent, &[0xff]).await.unwrap();
        assert!(task.await.unwrap().is_err());

        d.grant(grant(DesktopMode::View, 2), NOW).unwrap();
        let (mut v, task) = connect(&d, VIEWER, 2).await;
        let mut h = helper_start(&mut rx).await;
        write_body(&mut h, &[0x02, 0]).await.unwrap();
        assert_eq!(v.next().await, Some(ToViewer::End(EndReason::HelperGone)));
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_length_over_the_limit_is_refused_before_reading() {
        let (mut a, mut b) = duplex(64);
        a.write_all(&(MAX_DESKTOP_MESSAGE as u32 + 1).to_be_bytes())
            .await
            .unwrap();
        assert!(read_body(&mut b).await.is_err());
    }

    #[tokio::test]
    async fn input_during_a_large_frame_does_not_break_the_stream() {
        let (d, mut rx) = with_helper();
        let d = Arc::new(d);
        d.grant(grant(DesktopMode::Control, 1), NOW).unwrap();
        let (mut v, task) = connect(&d, VIEWER, 1).await;
        let mut h = helper_start(&mut rx).await;
        let tiles = (0..200)
            .map(|i| devicemesh_protocol::Tile {
                x: i,
                y: 0,
                w: 64,
                h: 64,
                zstd: vec![u8::try_from(i % 251).unwrap(); 16_000],
            })
            .collect();
        let frame = ToViewer::Frame { number: 1, tiles };
        let body = frame.encode().unwrap();
        let mut bytes = u32::try_from(body.len()).unwrap().to_be_bytes().to_vec();
        bytes.extend(&body);
        let helper = tokio::spawn(async move {
            for chunk in bytes.chunks(4096) {
                h.write_all(chunk).await.unwrap();
                tokio::task::yield_now().await;
            }
            h
        });
        let mut to_agent = v.to_agent;
        let mover = tokio::spawn(async move {
            for x in 0..300 {
                write_body(&mut to_agent, &ToAgent::MouseMove { x, y: 0 }.encode())
                    .await
                    .unwrap();
                tokio::task::yield_now().await;
            }
            to_agent
        });
        let got = read_body(&mut v.from_agent).await.unwrap().unwrap();
        let same = ToViewer::decode(&got).unwrap() == frame;
        assert!(same, "the frame reached the viewer broken");
        let _h = helper.await.unwrap();
        drop(mover.await.unwrap());
        task.await.unwrap().unwrap();
    }
}
