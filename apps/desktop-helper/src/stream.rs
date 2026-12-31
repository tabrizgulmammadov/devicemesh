//! One stream connection (ADR 0027, Decision 7): the agent sends `ToHelper::Consent` and
//! `ToHelper::Start`, the helper sends `Screen` and `Frame` bodies of the chosen monitor, and the
//! agent sends input bodies in the `ToAgent` encoding and `ToHelper::Monitor` to switch the
//! monitor. The stream ends when the agent closes the connection, or with `End(HelperGone)` when
//! the screen cannot be captured.
//!
//! Consent (ADR 0026, Decision 6): with the setting `ask` the helper shows the dialog before the
//! first frame; Deny ends the stream with `End(DeniedAtDevice)`, no answer in 30 s with
//! `End(NotAnswered)`. Input that comes while the dialog is open is dropped. With either setting
//! the indicator is shown before the first frame and stays while the stream runs; Stop ends the
//! stream with `End(StoppedAtDevice)`.
//!
//! A screen that must ask the desktop first (Wayland, ADR 0028) opens after the consent dialog
//! ([`Capturer::open`]); if it refuses, the stream ends with the reason it gives.
//!
//! The input desktop (ADR 0027, Decisions 2 and 8, see [`crate::desktop`]): before the dialog,
//! before each capture and before each input event the stream thread follows the desktop that
//! takes input. With `ask`, a desktop other than the user's (the Windows secure desktop: lock
//! screen, UAC prompt, Ctrl+Alt+Del) ends the stream with `End(SignInNotAllowed)` before anything
//! is captured from it or sent to it, as the agent does for the sign-in screen.

use crate::capture::{Capturer, Changes};
use crate::consent::{ASK_WAIT, Answer, SHOW_WAIT, Showing, Ui};
use crate::desktop::{Desktop, may_share};
use crate::input::{InputSink, Shown, apply, text_reply};
use crate::log;
use crate::tiler::Tiler;
use crate::video::{VideoMaker, VideoState};
use devicemesh_framing::{Bodies, Limit, write_body};
use devicemesh_protocol::{
    Consent, DesktopMode, EndReason, MAX_FPS, Monitor, Quality, ToAgent, ToHelper, ToViewer,
};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;

/// The agent sends `Start` right after the stream connection; this is a generous limit.
pub const START_WAIT: Duration = Duration::from_secs(10);
/// Time between captures, so at most [`MAX_FPS`] frames a second.
pub const FRAME_INTERVAL: Duration = Duration::from_millis(1000 / MAX_FPS as u64);
/// Bodies from the agent that wait while a large frame is written.
const QUEUE: usize = 1024;
/// Tag of `ToHelper::Monitor`; every other body on the stream is in the `ToAgent` encoding.
const T_MONITOR: u8 = 0x42;
/// Captures may fail this long before the stream ends: macOS gives empty images while it
/// switches a Space, a full-screen window or the lock screen.
pub const CAPTURE_GRACE: Duration = Duration::from_secs(3);

type Incoming = std::io::Result<Option<Vec<u8>>>;

/// Run one stream until the agent closes it. `Err` says why it stopped otherwise.
/// `video`: the backend's encoders, when it has any (ADR 0034).
pub async fn run_stream<S: AsyncRead + AsyncWrite>(
    io: S,
    desktop: &mut dyn Desktop,
    capturer: &mut dyn Capturer,
    sink: &mut dyn InputSink,
    ui: &Ui,
    video: Option<Box<dyn VideoMaker>>,
) -> Result<(), String> {
    let (r, mut w) = tokio::io::split(io);
    let mut bodies = Bodies::new(r, Limit::PIPE);
    let consent = match first_body(&mut bodies).await? {
        ToHelper::Consent(consent) => consent,
        ToHelper::Start { .. } => {
            return Err(
                "Start came without the consent setting first: the agent is older than this \
                 helper; update the agent"
                    .into(),
            );
        }
        _ => return Err("the first stream body is not the consent setting".into()),
    };
    let (mode, mut monitor) = match first_body(&mut bodies).await? {
        ToHelper::Start { mode, monitor, .. } => (mode, monitor),
        _ => return Err("the second stream body is not Start".into()),
    };
    let mut follow = Follow::new(desktop, consent);
    // A locked screen or a UAC prompt now: with `ask` nobody there could see the dialog.
    if let Err(why) = follow.check() {
        let _ = send(&mut w, &ToViewer::End(EndReason::SignInNotAllowed)).await;
        return Err(why);
    }
    // The viewer's `Video` request can come while the dialog is open or the screen opens.
    let mut video_width = None;
    if consent == Consent::Ask {
        match ask(ui, mode, &mut bodies, &mut monitor, &mut video_width).await {
            Asked::Answer(Answer::Allow) => {}
            Asked::Answer(Answer::Deny) => {
                let _ = send(&mut w, &ToViewer::End(EndReason::DeniedAtDevice)).await;
                return Err("the person at the device pressed Deny".into());
            }
            Asked::NoAnswer(why) => {
                let _ = send(&mut w, &ToViewer::End(EndReason::NotAnswered)).await;
                return Err(why);
            }
            Asked::AgentLeft => return Ok(()),
        }
    }
    // A screen that asks the desktop (the Wayland portal dialog) opens now, after our dialog.
    match meanwhile(
        capturer.open(mode, consent),
        &mut bodies,
        &mut monitor,
        &mut video_width,
    )
    .await
    {
        Some(Ok(())) => {}
        Some(Err(refused)) => {
            let _ = send(&mut w, &ToViewer::End(refused.reason)).await;
            return Err(refused.why);
        }
        None => return Ok(()),
    }
    let monitor = match find(capturer, monitor) {
        Ok(Some(m)) => m,
        Ok(None) => {
            end(&mut w).await;
            return Err(format!("no monitor {monitor}"));
        }
        Err(e) => {
            end(&mut w).await;
            return Err(e);
        }
    };

    // The indicator is on the screen before the first frame, or there is no stream.
    let showing = match tokio::time::timeout(SHOW_WAIT, ui.indicator.show(mode)).await {
        Ok(Ok(showing)) => showing,
        Ok(Err(e)) => {
            end(&mut w).await;
            return Err(format!("indicator: {e}"));
        }
        Err(_) => {
            end(&mut w).await;
            return Err("the indicator did not show within 10 s".into());
        }
    };

    // Read in its own future, so input keeps coming while a large frame is written.
    let (tx, rx) = mpsc::channel::<Incoming>(QUEUE);
    let reader = async move {
        loop {
            let body = bodies.next().await;
            let last = !matches!(body, Ok(Some(_)));
            if tx.send(body).await.is_err() || last {
                break;
            }
        }
        std::future::pending::<()>().await;
    };
    let main = serve(
        &mut w,
        rx,
        follow,
        capturer,
        sink,
        mode,
        monitor,
        showing,
        video,
        video_width,
    );
    tokio::select! {
        () = reader => Ok(()),
        result = main => result,
    }
}

/// What woke the stream loop.
enum Wake {
    /// The person at the device pressed Stop on the indicator.
    Stop,
    Agent(Option<Incoming>),
    Tick,
}

#[allow(clippy::too_many_arguments)]
async fn serve<W: AsyncWrite + Unpin>(
    w: &mut W,
    mut rx: mpsc::Receiver<Incoming>,
    follow: Follow<'_>,
    capturer: &mut dyn Capturer,
    sink: &mut dyn InputSink,
    mode: DesktopMode,
    monitor: Monitor,
    mut showing: Showing,
    maker: Option<Box<dyn VideoMaker>>,
    video_width: Option<(u16, Quality)>,
) -> Result<(), String> {
    let mut tick = tokio::time::interval(FRAME_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut s = Streaming {
        w,
        follow,
        capturer,
        sink,
        mode,
        tiler: Tiler::new()?,
        video: None,
        maker,
        shown: Shown {
            frame: (u32::from(monitor.width), u32::from(monitor.height)),
            monitor,
        },
        need_screen: true,
        blocked_told: false,
        screen_told: false,
        failing_since: None,
        tick,
    };
    if let Some((width, quality)) = video_width {
        s.video_wanted(width, quality).await?;
    }
    loop {
        // Each branch only reads; the handlers below run after the futures are gone.
        let wake = tokio::select! {
            () = showing.stopped() => Wake::Stop,
            body = rx.recv() => Wake::Agent(body),
            _ = s.tick.tick() => Wake::Tick,
        };
        match wake {
            Wake::Stop => {
                let why = "the person at the device pressed Stop".into();
                return Err(s.ending(EndReason::StoppedAtDevice, why).await);
            }
            Wake::Agent(body) => {
                let body = match body {
                    Some(Ok(Some(body))) => body,
                    Some(Ok(None)) | None => return Ok(()),
                    Some(Err(e)) => return Err(format!("stream: {e}")),
                };
                s.agent_body(&body).await?;
            }
            Wake::Tick => s.capture().await?,
        }
    }
}

/// One running stream after the dialog and the indicator: the monitor and the picture the
/// viewer has, and how frames go to it, tiles or video. `Err` ends the stream.
struct Streaming<'a, 'f, W> {
    w: &'a mut W,
    follow: Follow<'f>,
    capturer: &'a mut dyn Capturer,
    sink: &'a mut dyn InputSink,
    mode: DesktopMode,
    tiler: Tiler,
    /// ADR 0034: H.264 instead of tiles while the viewer wants it and the encoder works.
    video: Option<VideoState>,
    /// The encoders while the stream sends tiles.
    maker: Option<Box<dyn VideoMaker>>,
    shown: Shown,
    /// A `Screen` goes before the next frame: after `Start` and after every monitor switch, also
    /// when the size stays the same, because the viewer starts a new picture on it.
    need_screen: bool,
    /// The viewer was told that the OS drops input, and no input worked since.
    blocked_told: bool,
    /// [`ToViewer::ScreenBlocked`] went to this stream's viewer.
    screen_told: bool,
    /// When captures started to fail, if the last one failed.
    failing_since: Option<tokio::time::Instant>,
    tick: tokio::time::Interval,
}

impl<W: AsyncWrite + Unpin> Streaming<'_, '_, W> {
    /// One body from the agent: a monitor switch, the viewer's video request, or input.
    async fn agent_body(&mut self, body: &[u8]) -> Result<(), String> {
        if body.first() == Some(&T_MONITOR) {
            let Ok(ToHelper::Monitor { id }) = ToHelper::decode(body) else {
                return Err("bad Monitor body from the agent".into());
            };
            return self.switch_monitor(id).await;
        }
        let Ok(msg) = ToAgent::decode(body) else {
            return Err("bad input body from the agent".into());
        };
        if let ToAgent::Video { width, quality } = msg {
            return self.video_wanted(width, quality).await;
        }
        self.follow_desktop().await?;
        if msg.is_text() {
            // Typed or read once; the viewer gets the answer, as it asked.
            if let Some(reply) = text_reply(self.sink, self.mode, &msg) {
                self.send(&ToViewer::Text(reply)).await?;
            }
        } else if let Err(e) = apply(self.sink, self.mode, &self.shown, &msg) {
            log(&format!("input: {e}"));
        }
        // Once, and again after input worked in between: the OS drops input (ADR 0034).
        // The agent passes it only to a viewer that reads it.
        if msg.is_input() && self.mode.allows_input() {
            let allowed = self.sink.allowed();
            if !allowed && !self.blocked_told {
                self.send(&ToViewer::InputBlocked).await?;
            }
            self.blocked_told = !allowed;
        }
        Ok(())
    }

    /// The viewer's `Video` request, and the screen notice it can read now.
    async fn video_wanted(&mut self, width: u16, quality: Quality) -> Result<(), String> {
        self.video_request(width, quality);
        // The viewer reads notices now. Once: the OS shows only the helper's own windows.
        if !self.screen_told && self.capturer.screen_blocked() {
            self.screen_told = true;
            self.send(&ToViewer::ScreenBlocked).await?;
        }
        Ok(())
    }

    /// `ToHelper::Monitor`: a new picture of that monitor. An unknown monitor keeps the stream.
    async fn switch_monitor(&mut self, id: u32) -> Result<(), String> {
        match find(self.capturer, id) {
            Ok(Some(m)) => {
                self.shown.monitor = m;
                self.need_screen = true;
                self.tiler.reset();
                if let Some(v) = self.video.as_mut() {
                    v.need_key();
                }
                self.tick.reset_immediately();
            }
            Ok(None) => log(&format!("no monitor {id}; the stream stays")),
            Err(e) => return Err(self.ending(EndReason::HelperGone, e).await),
        }
        Ok(())
    }

    /// The viewer's `Video` request (ADR 0034): width 0 goes back to tiles.
    fn video_request(&mut self, width: u16, quality: Quality) {
        match (width, self.video.as_mut()) {
            // Back to tiles: a whole new picture.
            (0, _) => {
                if let Some(v) = self.video.take() {
                    self.maker = Some(v.into_maker());
                    self.need_screen = true;
                    self.tiler.reset();
                }
            }
            (width, Some(v)) => v.ask(width, quality),
            (width, None) => {
                if let Some(m) = self.maker.take() {
                    self.video = Some(VideoState::new(m, width, quality));
                    self.need_screen = true;
                }
            }
        }
        self.tick.reset_immediately();
    }

    /// The frame tick: capture and send what changed, as video or as tiles.
    async fn capture(&mut self) -> Result<(), String> {
        self.follow_desktop().await?;
        if self.video.is_some() {
            return self.video_frame().await;
        }
        // The whole monitor for a new picture; otherwise what changed, which may be
        // nothing (X11 with DAMAGE), and then nothing is sent.
        let whole = self.need_screen || !self.tiler.has_frame();
        let frame = match self.capturer.changes(self.shown.monitor.id, whole) {
            Ok(Changes::Whole(frame)) => frame,
            Ok(Changes::Parts(parts)) => {
                self.failing_since = None;
                for msg in self.tiler.parts(parts)? {
                    self.send(&msg).await?;
                }
                return Ok(());
            }
            Err(e) => return self.capture_failed(e).await,
        };
        self.failing_since = None;
        let size = (frame.width, frame.height);
        if self.need_screen || size != self.shown.frame {
            self.send_screen(size).await?;
            self.tiler.reset();
        }
        for msg in self.tiler.frame(frame)? {
            self.send(&msg).await?;
        }
        Ok(())
    }

    /// A failed capture: the stream keeps its viewer through [`CAPTURE_GRACE`] and ends only when
    /// captures fail for longer.
    async fn capture_failed(&mut self, e: String) -> Result<(), String> {
        let since = *self
            .failing_since
            .get_or_insert_with(tokio::time::Instant::now);
        if since.elapsed() < CAPTURE_GRACE {
            return Ok(());
        }
        Err(self
            .ending(EndReason::HelperGone, format!("capture: {e}"))
            .await)
    }

    /// One video frame of the whole monitor. An encoder error goes back to tiles.
    async fn video_frame(&mut self) -> Result<(), String> {
        let max = self.video.as_ref().map_or(0, |v| u32::from(v.width));
        let frame = match self.capturer.capture_video(self.shown.monitor.id, max) {
            Ok(Changes::Whole(frame)) => frame,
            Ok(Changes::Parts(_)) => return Ok(()),
            Err(e) => return self.capture_failed(e).await,
        };
        self.failing_since = None;
        let size = (frame.width, frame.height);
        let new_picture = self.need_screen || size != self.shown.frame;
        let Some(v) = self.video.as_mut() else {
            return Ok(());
        };
        if new_picture {
            v.need_key();
        }
        let msg = match v.frame(&frame) {
            Ok(msg) => msg,
            Err(e) => {
                // Tiles from now on, for this stream: a new picture.
                log(&format!("video: {e}; tiles from now on"));
                self.video = None;
                self.need_screen = true;
                self.tiler.reset();
                self.tick.reset_immediately();
                return Ok(());
            }
        };
        // The `Screen` goes first, once the encoder took the picture.
        if new_picture {
            self.send_screen(size).await?;
        }
        if let Some(msg) = msg {
            self.send(&msg).await?;
        }
        Ok(())
    }

    /// `Screen` for frames of `size`: the viewer starts a new picture.
    async fn send_screen(&mut self, size: (u32, u32)) -> Result<(), String> {
        let (Ok(width), Ok(height)) = (u16::try_from(size.0), u16::try_from(size.1)) else {
            let why = format!("frame {}x{} is too large", size.0, size.1);
            return Err(self.ending(EndReason::HelperGone, why).await);
        };
        self.send(&ToViewer::Screen { width, height }).await?;
        self.shown.frame = size;
        self.need_screen = false;
        Ok(())
    }

    /// Follow the input desktop; with `ask`, the secure desktop ends the stream.
    async fn follow_desktop(&mut self) -> Result<(), String> {
        if let Err(why) = self.follow.check() {
            return Err(self.ending(EndReason::SignInNotAllowed, why).await);
        }
        Ok(())
    }

    async fn send(&mut self, msg: &ToViewer) -> Result<(), String> {
        send(self.w, msg).await
    }

    /// Tell the agent why the stream ends, if it is still there, and return `why` for the log.
    async fn ending(&mut self, reason: EndReason, why: String) -> String {
        let _ = send(self.w, &ToViewer::End(reason)).await;
        why
    }
}

/// Follows the input desktop for one stream and applies the consent rule to it.
struct Follow<'a> {
    desktop: &'a mut dyn Desktop,
    consent: Consent,
    /// The last follow failed; logged once until it works again.
    failing: bool,
}

impl<'a> Follow<'a> {
    fn new(desktop: &'a mut dyn Desktop, consent: Consent) -> Self {
        Self {
            desktop,
            consent,
            failing: false,
        }
    }

    /// Put the thread on the input desktop. `Err` says why the stream must end: the desktop is
    /// not shared with this consent setting. When the desktop cannot be followed the thread stays
    /// where it is, which never shows another desktop, so the stream goes on.
    fn check(&mut self) -> Result<(), String> {
        match self.desktop.follow() {
            Ok(kind) => {
                if self.failing {
                    log("the input desktop can be followed again");
                    self.failing = false;
                }
                if may_share(self.consent, kind) {
                    Ok(())
                } else {
                    Err(
                        "the secure desktop (lock screen, UAC prompt or sign-in) shows, and the \
                         device asks before each session"
                            .into(),
                    )
                }
            }
            Err(e) => {
                if !self.failing {
                    log(&format!(
                        "input desktop: {e}; capture and input stay on the current desktop"
                    ));
                    self.failing = true;
                }
                Ok(())
            }
        }
    }
}

/// One of the first two bodies of a stream, decoded.
async fn first_body<R: AsyncRead + Unpin>(bodies: &mut Bodies<R>) -> Result<ToHelper, String> {
    let body = match tokio::time::timeout(START_WAIT, bodies.next()).await {
        Ok(Ok(Some(body))) => body,
        Ok(Ok(None)) => return Err("the agent closed the stream before Start".into()),
        Ok(Err(e)) => return Err(format!("stream: {e}")),
        Err(_) => return Err("no Start within 10 s".into()),
    };
    ToHelper::decode(&body).map_err(|e| format!("first stream bodies: {e}"))
}

/// How the dialog ended.
enum Asked {
    Answer(Answer),
    /// Nobody answered in time, or the dialog could not be shown.
    NoAnswer(String),
    /// The agent closed the stream while the dialog was open.
    AgentLeft,
}

/// Show the dialog and wait for the answer, at most [`ASK_WAIT`]. Meanwhile input from the agent
/// is dropped, and a monitor switch and a `Video` request are kept for after the answer.
/// Dropping the dialog's future closes the dialog.
async fn ask<R: AsyncRead + Unpin>(
    ui: &Ui,
    mode: DesktopMode,
    bodies: &mut Bodies<R>,
    monitor: &mut u32,
    video_width: &mut Option<(u16, Quality)>,
) -> Asked {
    let answer = tokio::time::timeout(ASK_WAIT, ui.dialog.ask(mode));
    match meanwhile(answer, bodies, monitor, video_width).await {
        None => Asked::AgentLeft,
        Some(Ok(Ok(a))) => Asked::Answer(a),
        Some(Ok(Err(e))) => Asked::NoAnswer(format!("consent dialog: {e}")),
        Some(Err(_)) => Asked::NoAnswer("nobody answered the consent dialog within 30 s".into()),
    }
}

/// Wait for `work` while the agent's bodies keep coming: input is dropped, a monitor switch is
/// kept in `monitor` and the viewer's last `Video` request in `video_width`, for after. `None`
/// when the agent closed the stream first; `work` is dropped then.
async fn meanwhile<R: AsyncRead + Unpin, T>(
    work: impl Future<Output = T>,
    bodies: &mut Bodies<R>,
    monitor: &mut u32,
    video_width: &mut Option<(u16, Quality)>,
) -> Option<T> {
    tokio::pin!(work);
    loop {
        tokio::select! {
            done = &mut work => return Some(done),
            body = bodies.next() => match body {
                Ok(Some(body)) => {
                    if let Ok(ToHelper::Monitor { id }) = ToHelper::decode(&body) {
                        *monitor = id;
                    } else if let Ok(ToAgent::Video { width, quality }) = ToAgent::decode(&body) {
                        *video_width = Some((width, quality));
                    }
                }
                Ok(None) | Err(_) => return None,
            },
        }
    }
}

/// The monitor with this id, from a fresh list.
fn find(capturer: &mut dyn Capturer, id: u32) -> Result<Option<Monitor>, String> {
    let monitors = capturer.monitors().map_err(|e| format!("monitors: {e}"))?;
    Ok(monitors.into_iter().find(|m| m.id == id))
}

async fn send(w: &mut (impl AsyncWrite + Unpin), msg: &ToViewer) -> Result<(), String> {
    let body = msg.encode().map_err(|e| format!("encode: {e}"))?;
    write_body(w, &body, Limit::PIPE)
        .await
        .map_err(|e| format!("stream: {e}"))
}

/// Tell the agent the helper cannot go on. The agent may be gone already.
async fn end(w: &mut (impl AsyncWrite + Unpin)) {
    let _ = send(w, &ToViewer::End(EndReason::HelperGone)).await;
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::capture::testing::FakeScreen;
    use crate::consent::testing::{FakeIndicator, Script, ui};
    use crate::desktop::testing::FakeDesktop;
    use crate::desktop::{DesktopKind, Fixed};
    use crate::input::testing::{Call, FakeSink};
    use crate::keys::Key;
    use devicemesh_protocol::{Button, Uuid};
    use tokio::io::DuplexStream;

    struct Agent {
        bodies: Bodies<tokio::io::ReadHalf<DuplexStream>>,
        w: tokio::io::WriteHalf<DuplexStream>,
    }

    impl Agent {
        async fn send(&mut self, body: &[u8]) {
            write_body(&mut self.w, body, Limit::PIPE).await.unwrap();
        }

        /// `Consent` with the setting `allow`, then `Start`.
        async fn start(&mut self, mode: DesktopMode, monitor: u32) {
            self.start_with(Consent::Allow, mode, monitor).await;
        }

        async fn start_with(&mut self, consent: Consent, mode: DesktopMode, monitor: u32) {
            self.send(&ToHelper::Consent(consent).encode()).await;
            let start = ToHelper::Start {
                session_id: Uuid::new_v4(),
                mode,
                monitor,
            };
            self.send(&start.encode()).await;
        }

        async fn next(&mut self) -> ToViewer {
            let body = tokio::time::timeout(Duration::from_secs(5), self.bodies.next())
                .await
                .expect("a body within 5 s")
                .unwrap()
                .expect("not the end");
            ToViewer::decode(&body).unwrap()
        }
    }

    /// The helper side runs `run_stream` with the fakes; returns the agent side.
    fn pair() -> (Agent, DuplexStream) {
        let (agent, helper) = tokio::io::duplex(1 << 20);
        let (r, w) = tokio::io::split(agent);
        (
            Agent {
                bodies: Bodies::new(r, Limit::PIPE),
                w,
            },
            helper,
        )
    }

    /// One desktop, as on Linux and macOS.
    fn fixed() -> &'static mut Fixed {
        Box::leak(Box::new(Fixed))
    }

    /// A dialog that would deny, so a test sees when it is asked by mistake, and an indicator.
    fn allow_ui() -> &'static Ui {
        Box::leak(Box::new(ui(Script::Answer(Answer::Deny)).0))
    }

    fn tile_count(msg: &ToViewer) -> usize {
        match msg {
            ToViewer::Frame { tiles, .. } => tiles.len(),
            other => panic!("not a frame: {other:?}"),
        }
    }

    #[tokio::test]
    async fn video_replaces_tiles_while_the_viewer_wants_it() {
        // ADR 0034: a Video request switches to H.264 of that width, a change gives a delta, a
        // monitor switch a key frame, and width 0 goes back to tiles.
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let pixels = screen.pixels();
        let mut sink = FakeSink::default();
        let maker = crate::video::testing::FakeMaker::default();
        let test = async {
            agent.start(DesktopMode::View, 1).await;
            assert!(matches!(agent.next().await, ToViewer::Screen { .. }));
            assert!(tile_count(&agent.next().await) > 0);
            agent
                .send(
                    &ToAgent::Video {
                        width: 50,
                        quality: devicemesh_protocol::Quality::Balanced,
                    }
                    .encode(),
                )
                .await;
            assert_eq!(
                agent.next().await,
                ToViewer::Screen {
                    width: 100,
                    height: 70
                }
            );
            assert_eq!(
                agent.next().await,
                ToViewer::Video {
                    width: 50,
                    height: 34,
                    key: true,
                    data: vec![0, 0, 0, 1, 0x65]
                }
            );
            pixels.lock().unwrap()[0] = 0xff;
            assert!(matches!(
                agent.next().await,
                ToViewer::Video { key: false, .. }
            ));
            agent.send(&ToHelper::Monitor { id: 2 }.encode()).await;
            assert!(matches!(agent.next().await, ToViewer::Screen { .. }));
            assert!(matches!(
                agent.next().await,
                ToViewer::Video { key: true, .. }
            ));
            agent
                .send(
                    &ToAgent::Video {
                        width: 0,
                        quality: devicemesh_protocol::Quality::Balanced,
                    }
                    .encode(),
                )
                .await;
            assert!(matches!(agent.next().await, ToViewer::Screen { .. }));
            assert!(tile_count(&agent.next().await) > 0);
            drop(agent);
        };
        let (result, ()) = tokio::join!(
            run_stream(
                io,
                fixed(),
                &mut screen,
                &mut sink,
                allow_ui(),
                Some(Box::new(maker.clone()))
            ),
            test
        );
        assert_eq!(result, Ok(()));
        // Video frames are taken for the width the viewer asked, so a capturer may take fewer pixels.
        assert_eq!(screen.video_widths(), [50]);
    }

    #[tokio::test]
    async fn a_video_request_while_the_dialog_is_open_starts_video() {
        // The viewer asks for video as soon as it connects, often while the person at the device
        // still reads the dialog: the request is kept and the first picture is video, not tiles.
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let mut sink = FakeSink::default();
        let maker = crate::video::testing::FakeMaker::default();
        let (ui, _, _) = ui(Script::After(Duration::from_millis(200), Answer::Allow));
        let test = async {
            agent
                .start_with(Consent::Ask, DesktopMode::Control, 1)
                .await;
            agent
                .send(
                    &ToAgent::Video {
                        width: 50,
                        quality: devicemesh_protocol::Quality::Balanced,
                    }
                    .encode(),
                )
                .await;
            assert!(matches!(agent.next().await, ToViewer::Screen { .. }));
            assert!(matches!(
                agent.next().await,
                ToViewer::Video { key: true, .. }
            ));
            drop(agent);
        };
        let (result, ()) = tokio::join!(
            run_stream(
                io,
                fixed(),
                &mut screen,
                &mut sink,
                &ui,
                Some(Box::new(maker.clone()))
            ),
            test
        );
        assert_eq!(result, Ok(()));
    }

    #[tokio::test]
    async fn a_screen_the_os_hides_is_told_once_after_the_video_request() {
        // macOS without Screen Recording: the viewer hears it once, and the picture goes on.
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        screen.block_screen();
        let mut sink = FakeSink::default();
        let maker = crate::video::testing::FakeMaker::default();
        let test = async {
            agent.start(DesktopMode::View, 1).await;
            assert!(matches!(agent.next().await, ToViewer::Screen { .. }));
            assert!(tile_count(&agent.next().await) > 0);
            agent
                .send(
                    &ToAgent::Video {
                        width: 50,
                        quality: devicemesh_protocol::Quality::Balanced,
                    }
                    .encode(),
                )
                .await;
            assert_eq!(agent.next().await, ToViewer::ScreenBlocked);
            assert!(matches!(agent.next().await, ToViewer::Screen { .. }));
            assert!(matches!(
                agent.next().await,
                ToViewer::Video { key: true, .. }
            ));
            agent
                .send(
                    &ToAgent::Video {
                        width: 50,
                        quality: devicemesh_protocol::Quality::Balanced,
                    }
                    .encode(),
                )
                .await;
            assert!(matches!(
                agent.next().await,
                ToViewer::Video { key: true, .. }
            ));
            drop(agent);
        };
        let (result, ()) = tokio::join!(
            run_stream(
                io,
                fixed(),
                &mut screen,
                &mut sink,
                allow_ui(),
                Some(Box::new(maker))
            ),
            test
        );
        assert_eq!(result, Ok(()));
    }

    #[tokio::test]
    async fn a_failing_encoder_goes_back_to_tiles_and_no_maker_ignores_the_request() {
        for maker in [
            Some(crate::video::testing::FakeMaker {
                fail: true,
                ..Default::default()
            }),
            None,
        ] {
            let has = maker.is_some();
            let (mut agent, io) = pair();
            let mut screen = FakeScreen::two_monitors();
            let pixels = screen.pixels();
            let mut sink = FakeSink::default();
            let test = async {
                agent.start(DesktopMode::View, 1).await;
                assert!(matches!(agent.next().await, ToViewer::Screen { .. }));
                assert!(tile_count(&agent.next().await) > 0);
                agent
                    .send(
                        &ToAgent::Video {
                            width: 50,
                            quality: devicemesh_protocol::Quality::Balanced,
                        }
                        .encode(),
                    )
                    .await;
                if has {
                    // The encoder failed: a new picture in tiles.
                    assert!(matches!(agent.next().await, ToViewer::Screen { .. }));
                    assert!(tile_count(&agent.next().await) > 0);
                }
                pixels.lock().unwrap()[0] = 0xff;
                assert_eq!(tile_count(&agent.next().await), 1, "tiles go on");
                drop(agent);
            };
            let maker = maker.map(|m| Box::new(m) as Box<dyn VideoMaker>);
            let (result, ()) = tokio::join!(
                run_stream(io, fixed(), &mut screen, &mut sink, allow_ui(), maker),
                test
            );
            assert_eq!(result, Ok(()));
        }
    }

    #[tokio::test]
    async fn start_sends_screen_then_the_whole_frame() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let mut sink = FakeSink::default();
        let test = async {
            agent.start(DesktopMode::View, 1).await;
            assert_eq!(
                agent.next().await,
                ToViewer::Screen {
                    width: 100,
                    height: 70
                }
            );
            // 100x70: four tiles, two of them edge tiles.
            assert_eq!(tile_count(&agent.next().await), 4);
            drop(agent);
        };
        let (result, ()) = tokio::join!(
            run_stream(io, fixed(), &mut screen, &mut sink, allow_ui(), None),
            test
        );
        assert_eq!(result, Ok(()));
    }

    #[tokio::test]
    async fn a_monitor_switch_sends_screen_also_for_the_same_size() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let mut sink = FakeSink::default();
        let test = async {
            agent.start(DesktopMode::View, 1).await;
            agent.next().await;
            agent.next().await;
            agent.send(&ToHelper::Monitor { id: 2 }.encode()).await;
            // Monitor 2 has the same size as monitor 1.
            assert_eq!(
                agent.next().await,
                ToViewer::Screen {
                    width: 100,
                    height: 70
                }
            );
            assert_eq!(tile_count(&agent.next().await), 4);
            // An unknown monitor changes nothing; back to 1 gives Screen again.
            agent.send(&ToHelper::Monitor { id: 9 }.encode()).await;
            agent.send(&ToHelper::Monitor { id: 1 }.encode()).await;
            assert!(matches!(agent.next().await, ToViewer::Screen { .. }));
            assert_eq!(tile_count(&agent.next().await), 4);
            drop(agent);
        };
        let (result, ()) = tokio::join!(
            run_stream(io, fixed(), &mut screen, &mut sink, allow_ui(), None),
            test
        );
        assert_eq!(result, Ok(()));
        assert_eq!(screen.captured(), vec![1, 2, 1]);
    }

    #[tokio::test]
    async fn input_reaches_the_sink_in_control_mode_with_the_monitor_offset() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let sink = FakeSink::default();
        let mut helper_sink = sink.clone();
        let test = async {
            agent.start(DesktopMode::Control, 2).await;
            agent.next().await;
            agent.next().await;
            agent
                .send(&ToAgent::MouseMove { x: 5, y: 6 }.encode())
                .await;
            let click = ToAgent::Button {
                button: Button::Left,
                down: true,
            };
            agent.send(&click.encode()).await;
            agent
                .send(
                    &ToAgent::Key {
                        code: 0x28,
                        down: true,
                    }
                    .encode(),
                )
                .await;
            drop(agent);
        };
        let (result, ()) = tokio::join!(
            run_stream(io, fixed(), &mut screen, &mut helper_sink, allow_ui(), None),
            test
        );
        assert_eq!(result, Ok(()));
        // Monitor 2 is at (100, 0).
        assert_eq!(
            sink.calls(),
            vec![
                Call::Move(105, 6),
                Call::Button(Button::Left, true),
                Call::Key(Key::Enter, true)
            ]
        );
    }

    #[tokio::test]
    async fn a_typed_text_and_a_clipboard_read_answer_the_viewer_once_each() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let sink = FakeSink::default();
        *sink.1.lock().unwrap() = Some(Ok(Some("Əlifba: ə, ğ, ı, ö, ü, ş, ç".into())));
        let mut helper_sink = sink.clone();
        let test = async {
            agent.start(DesktopMode::Control, 1).await;
            // Input before the stream runs is dropped, as while a dialog shows.
            assert!(matches!(agent.next().await, ToViewer::Screen { .. }));
            assert!(matches!(agent.next().await, ToViewer::Frame { .. }));
            let typed = ToAgent::Type {
                text: "Salam\nдруг".into(),
            };
            agent.send(&typed.encode()).await;
            agent.send(&ToAgent::ReadClipboard.encode()).await;
            let mut replies = Vec::new();
            while replies.len() < 2 {
                if let ToViewer::Text(r) = agent.next().await {
                    replies.push(r);
                }
            }
            assert_eq!(
                replies,
                vec![
                    devicemesh_protocol::TextReply::Typed,
                    devicemesh_protocol::TextReply::Clipboard {
                        text: "Əlifba: ə, ğ, ı, ö, ü, ş, ç".into(),
                        cut: false
                    }
                ]
            );
            drop(agent);
        };
        let (result, ()) = tokio::join!(
            run_stream(io, fixed(), &mut screen, &mut helper_sink, allow_ui(), None),
            test
        );
        assert_eq!(result, Ok(()));
        use crate::input::TextStep;
        assert_eq!(
            sink.calls(),
            vec![
                Call::Text(vec![
                    TextStep::Chars("Salam".into()),
                    TextStep::Enter,
                    TextStep::Chars("друг".into())
                ]),
                Call::Clipboard
            ]
        );
    }

    #[tokio::test]
    async fn view_mode_drops_input_in_the_helper() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let sink = FakeSink::default();
        let mut helper_sink = sink.clone();
        let test = async {
            agent.start(DesktopMode::View, 1).await;
            agent.next().await;
            agent
                .send(&ToAgent::MouseMove { x: 5, y: 6 }.encode())
                .await;
            agent.send(&ToAgent::Wheel { dx: 0, dy: 1 }.encode()).await;
            drop(agent);
        };
        let (result, ()) = tokio::join!(
            run_stream(io, fixed(), &mut screen, &mut helper_sink, allow_ui(), None),
            test
        );
        assert_eq!(result, Ok(()));
        assert!(sink.calls().is_empty());
    }

    #[tokio::test]
    async fn captures_that_fail_for_a_moment_keep_the_stream() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        screen.fail_next(5);
        let mut sink = FakeSink::default();
        let test = async {
            agent.start(DesktopMode::View, 1).await;
            assert!(matches!(agent.next().await, ToViewer::Screen { .. }));
            assert!(matches!(agent.next().await, ToViewer::Frame { .. }));
            drop(agent);
        };
        let (result, ()) = tokio::join!(
            run_stream(io, fixed(), &mut screen, &mut sink, allow_ui(), None),
            test
        );
        assert_eq!(result, Ok(()));
    }

    #[tokio::test]
    async fn a_capture_failure_ends_with_helper_gone() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        screen.fail_after(1);
        let mut sink = FakeSink::default();
        let test = async {
            agent.start(DesktopMode::View, 1).await;
            assert!(matches!(agent.next().await, ToViewer::Screen { .. }));
            assert!(matches!(agent.next().await, ToViewer::Frame { .. }));
            assert_eq!(agent.next().await, ToViewer::End(EndReason::HelperGone));
        };
        let (result, ()) = tokio::join!(
            run_stream(io, fixed(), &mut screen, &mut sink, allow_ui(), None),
            test
        );
        assert!(result.unwrap_err().contains("capture"));
    }

    #[tokio::test]
    async fn an_unknown_start_monitor_ends_with_helper_gone() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let mut sink = FakeSink::default();
        let test = async {
            agent.start(DesktopMode::View, 7).await;
            assert_eq!(agent.next().await, ToViewer::End(EndReason::HelperGone));
        };
        let (result, ()) = tokio::join!(
            run_stream(io, fixed(), &mut screen, &mut sink, allow_ui(), None),
            test
        );
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn a_first_body_that_is_not_the_consent_setting_is_refused() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let mut sink = FakeSink::default();
        agent.send(&ToHelper::Monitor { id: 1 }.encode()).await;
        let result = run_stream(io, fixed(), &mut screen, &mut sink, allow_ui(), None).await;
        assert!(result.unwrap_err().contains("not the consent setting"));

        // An agent from before the consent setting sends Start first: a clear error.
        let (mut agent, io) = pair();
        let start = ToHelper::Start {
            session_id: Uuid::new_v4(),
            mode: DesktopMode::View,
            monitor: 1,
        };
        agent.send(&start.encode()).await;
        let result = run_stream(io, fixed(), &mut screen, &mut sink, allow_ui(), None).await;
        assert!(result.unwrap_err().contains("agent is older"));

        // The setting, then something else than Start.
        let (mut agent, io) = pair();
        agent.send(&ToHelper::Consent(Consent::Ask).encode()).await;
        agent.send(&ToHelper::Monitor { id: 1 }.encode()).await;
        let result = run_stream(io, fixed(), &mut screen, &mut sink, allow_ui(), None).await;
        assert!(result.unwrap_err().contains("not Start"));
    }

    #[tokio::test(start_paused = true)]
    async fn with_damage_only_damaged_parts_are_captured_and_compared() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let pixels = screen.pixels();
        let damage = screen.damage();
        let mut sink = FakeSink::default();
        let test = async {
            agent.start(DesktopMode::View, 1).await;
            assert!(matches!(agent.next().await, ToViewer::Screen { .. }));
            assert_eq!(tile_count(&agent.next().await), 4);
            // No damage: frame intervals pass, nothing is sent.
            let quiet = tokio::time::timeout(FRAME_INTERVAL * 5, agent.bodies.next()).await;
            assert!(quiet.is_err(), "nothing damaged, nothing sent");
            // Damage over pixels that did not change: compared, nothing sent.
            damage.lock().unwrap().push((0, 0, 100, 70));
            let quiet = tokio::time::timeout(FRAME_INTERVAL * 3, agent.bodies.next()).await;
            assert!(quiet.is_err(), "same pixels, nothing sent");
            // One changed pixel at (70, 66) with its damage: the one tile that holds it.
            pixels.lock().unwrap()[(66 * 100 + 70) * 4] = 0xFF;
            damage.lock().unwrap().push((70, 66, 1, 1));
            let msg = agent.next().await;
            let ToViewer::Frame { tiles, .. } = &msg else {
                panic!("{msg:?}");
            };
            let at: Vec<_> = tiles.iter().map(|t| (t.x, t.y, t.w, t.h)).collect();
            assert_eq!(at, vec![(64, 64, 36, 6)]);
            // A monitor switch captures the whole new monitor.
            agent.send(&ToHelper::Monitor { id: 2 }.encode()).await;
            assert!(matches!(agent.next().await, ToViewer::Screen { .. }));
            assert_eq!(tile_count(&agent.next().await), 4);
            drop(agent);
        };
        let (result, ()) = tokio::join!(
            run_stream(io, fixed(), &mut screen, &mut sink, allow_ui(), None),
            test
        );
        assert_eq!(result, Ok(()));
        assert_eq!(screen.wholes(), 2, "the start and the switch");
        // The whole first frame, the two damaged parts and the whole of monitor 2: no capture
        // while nothing was damaged.
        assert_eq!(screen.captures(), 4);
    }

    #[tokio::test(start_paused = true)]
    async fn an_unchanged_screen_sends_no_more_frames_and_a_change_sends_one_tile() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let pixels = screen.pixels();
        let mut sink = FakeSink::default();
        let test = async {
            agent.start(DesktopMode::View, 1).await;
            agent.next().await;
            agent.next().await;
            // Several frame intervals pass with nothing new.
            let quiet = tokio::time::timeout(FRAME_INTERVAL * 5, agent.bodies.next()).await;
            assert!(quiet.is_err(), "nothing changed, nothing sent");
            pixels.lock().unwrap()[0] ^= 0xFF;
            assert_eq!(tile_count(&agent.next().await), 1);
            drop(agent);
        };
        let (result, ()) = tokio::join!(
            run_stream(io, fixed(), &mut screen, &mut sink, allow_ui(), None),
            test
        );
        assert_eq!(result, Ok(()));
    }

    #[tokio::test]
    async fn ask_then_allow_streams_and_the_dialog_names_the_mode() {
        for mode in [DesktopMode::View, DesktopMode::Control] {
            let (mut agent, io) = pair();
            let mut screen = FakeScreen::two_monitors();
            let mut sink = FakeSink::default();
            let (ui, dialog, indicator) = ui(Script::Answer(Answer::Allow));
            let test = async {
                agent.start_with(Consent::Ask, mode, 1).await;
                assert!(matches!(agent.next().await, ToViewer::Screen { .. }));
                assert!(indicator.visible(), "the indicator shows before frames");
                drop(agent);
            };
            let (result, ()) = tokio::join!(
                run_stream(io, fixed(), &mut screen, &mut sink, &ui, None),
                test
            );
            assert_eq!(result, Ok(()));
            assert_eq!(dialog.asked(), vec![mode]);
            assert_eq!(indicator.shown(), vec![mode]);
            assert!(!indicator.visible(), "the indicator goes with the stream");
        }
    }

    #[tokio::test]
    async fn ask_then_deny_ends_with_denied_at_device_and_sends_no_frame() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let mut sink = FakeSink::default();
        let (ui, dialog, indicator) = ui(Script::Answer(Answer::Deny));
        let test = async {
            agent
                .start_with(Consent::Ask, DesktopMode::Control, 1)
                .await;
            assert_eq!(agent.next().await, ToViewer::End(EndReason::DeniedAtDevice));
        };
        let (result, ()) = tokio::join!(
            run_stream(io, fixed(), &mut screen, &mut sink, &ui, None),
            test
        );
        assert!(result.unwrap_err().contains("Deny"));
        assert_eq!(dialog.asked(), vec![DesktopMode::Control]);
        assert!(indicator.shown().is_empty());
        assert!(screen.captured().is_empty(), "nothing was captured");
    }

    #[tokio::test(start_paused = true)]
    async fn no_answer_in_30_seconds_ends_with_not_answered_and_closes_the_dialog() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let mut sink = FakeSink::default();
        let (ui, dialog, indicator) = ui(Script::Silent);
        let test = async {
            agent.start_with(Consent::Ask, DesktopMode::View, 1).await;
            let started = tokio::time::Instant::now();
            // Not `agent.next()`: its 5 s limit runs on the paused clock too.
            let body = agent.bodies.next().await.unwrap().unwrap();
            assert_eq!(
                ToViewer::decode(&body).unwrap(),
                ToViewer::End(EndReason::NotAnswered)
            );
            assert!(started.elapsed() >= ASK_WAIT);
        };
        let (result, ()) = tokio::join!(
            run_stream(io, fixed(), &mut screen, &mut sink, &ui, None),
            test
        );
        assert!(result.unwrap_err().contains("30 s"));
        assert_eq!(dialog.open(), 0, "the dialog closed");
        assert!(indicator.shown().is_empty());
    }

    #[tokio::test]
    async fn a_dialog_that_cannot_show_counts_as_not_answered() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let mut sink = FakeSink::default();
        let (ui, _, _) = ui(Script::Fail);
        let test = async {
            agent.start_with(Consent::Ask, DesktopMode::View, 1).await;
            assert_eq!(agent.next().await, ToViewer::End(EndReason::NotAnswered));
        };
        let (result, ()) = tokio::join!(
            run_stream(io, fixed(), &mut screen, &mut sink, &ui, None),
            test
        );
        assert!(result.unwrap_err().contains("no display"));
    }

    #[tokio::test]
    async fn input_while_asking_is_dropped_and_a_monitor_switch_is_kept() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let sink = FakeSink::default();
        let mut helper_sink = sink.clone();
        let (ui, dialog, _) = ui(Script::Silent);
        let test = async {
            agent
                .start_with(Consent::Ask, DesktopMode::Control, 1)
                .await;
            agent
                .send(&ToAgent::MouseMove { x: 5, y: 6 }.encode())
                .await;
            agent.send(&ToHelper::Monitor { id: 2 }.encode()).await;
            // The agent gives up (the viewer left): the dialog closes, nothing was applied.
            tokio::time::sleep(Duration::from_millis(50)).await;
            drop(agent);
        };
        let (result, ()) = tokio::join!(
            run_stream(io, fixed(), &mut screen, &mut helper_sink, &ui, None),
            test
        );
        assert_eq!(result, Ok(()));
        assert!(sink.calls().is_empty());
        assert_eq!(dialog.open(), 0);
        assert!(screen.captured().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_monitor_switch_while_asking_is_used_after_allow() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let mut sink = FakeSink::default();
        let (ui, _, _) = ui(Script::After(Duration::from_secs(5), Answer::Allow));
        let test = async {
            agent.start_with(Consent::Ask, DesktopMode::View, 1).await;
            agent.send(&ToHelper::Monitor { id: 2 }.encode()).await;
            assert!(matches!(agent.next().await, ToViewer::Screen { .. }));
            drop(agent);
        };
        let (result, ()) = tokio::join!(
            run_stream(io, fixed(), &mut screen, &mut sink, &ui, None),
            test
        );
        assert_eq!(result, Ok(()));
        assert_eq!(screen.captured().first(), Some(&2));
    }

    #[tokio::test]
    async fn allow_setting_skips_the_dialog_but_not_the_indicator() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let mut sink = FakeSink::default();
        let (ui, dialog, indicator) = ui(Script::Answer(Answer::Deny));
        let test = async {
            agent.start_with(Consent::Allow, DesktopMode::View, 1).await;
            assert!(matches!(agent.next().await, ToViewer::Screen { .. }));
            assert!(indicator.visible());
            drop(agent);
        };
        let (result, ()) = tokio::join!(
            run_stream(io, fixed(), &mut screen, &mut sink, &ui, None),
            test
        );
        assert_eq!(result, Ok(()));
        assert!(
            dialog.asked().is_empty(),
            "no dialog with the allow setting"
        );
        assert_eq!(indicator.shown(), vec![DesktopMode::View]);
    }

    #[tokio::test]
    async fn the_screen_opens_after_allow_with_the_mode_and_the_setting() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let mut sink = FakeSink::default();
        let (ui, dialog, _) = ui(Script::Answer(Answer::Allow));
        let test = async {
            agent
                .start_with(Consent::Ask, DesktopMode::Control, 1)
                .await;
            assert!(matches!(agent.next().await, ToViewer::Screen { .. }));
            drop(agent);
        };
        let (result, ()) = tokio::join!(
            run_stream(io, fixed(), &mut screen, &mut sink, &ui, None),
            test
        );
        assert_eq!(result, Ok(()));
        assert_eq!(dialog.asked(), vec![DesktopMode::Control]);
        assert_eq!(screen.opened(), vec![(DesktopMode::Control, Consent::Ask)]);
    }

    #[tokio::test]
    async fn a_screen_that_refuses_to_open_ends_with_its_reason_and_no_frame() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        screen.refuse_open(crate::capture::Refused {
            reason: EndReason::DeniedAtDevice,
            why: "the portal dialog was cancelled".into(),
        });
        let mut sink = FakeSink::default();
        let (ui, _, indicator) = ui(Script::Answer(Answer::Deny));
        let test = async {
            agent.start_with(Consent::Allow, DesktopMode::View, 1).await;
            assert_eq!(agent.next().await, ToViewer::End(EndReason::DeniedAtDevice));
        };
        let (result, ()) = tokio::join!(
            run_stream(io, fixed(), &mut screen, &mut sink, &ui, None),
            test
        );
        assert_eq!(result, Err("the portal dialog was cancelled".into()));
        assert!(
            indicator.shown().is_empty(),
            "no indicator without a screen"
        );
        assert!(screen.captured().is_empty());
    }

    #[tokio::test]
    async fn stop_on_the_indicator_ends_with_stopped_at_device() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let mut sink = FakeSink::default();
        let (ui, _, indicator) = ui(Script::Answer(Answer::Allow));
        let test = async {
            agent
                .start_with(Consent::Ask, DesktopMode::Control, 1)
                .await;
            assert!(matches!(agent.next().await, ToViewer::Screen { .. }));
            indicator.press_stop();
            loop {
                match agent.next().await {
                    ToViewer::Frame { .. } => continue,
                    other => {
                        assert_eq!(other, ToViewer::End(EndReason::StoppedAtDevice));
                        break;
                    }
                }
            }
        };
        let (result, ()) = tokio::join!(
            run_stream(io, fixed(), &mut screen, &mut sink, &ui, None),
            test
        );
        assert!(result.unwrap_err().contains("Stop"));
        assert!(!indicator.visible());
    }

    #[tokio::test]
    async fn an_indicator_that_cannot_show_ends_the_stream_before_any_frame() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let mut sink = FakeSink::default();
        let (_, dialog, _) = ui(Script::Answer(Answer::Allow));
        let ui = Ui {
            dialog,
            indicator: FakeIndicator::failing(),
        };
        let test = async {
            agent.start_with(Consent::Allow, DesktopMode::View, 1).await;
            assert_eq!(agent.next().await, ToViewer::End(EndReason::HelperGone));
        };
        let (result, ()) = tokio::join!(
            run_stream(io, fixed(), &mut screen, &mut sink, &ui, None),
            test
        );
        assert!(result.unwrap_err().contains("indicator"));
        assert!(screen.captured().is_empty());
    }

    #[tokio::test]
    async fn ask_on_the_secure_desktop_ends_before_the_dialog() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let mut sink = FakeSink::default();
        let mut desktop = FakeDesktop::new(Ok(DesktopKind::Other));
        let (ui, dialog, indicator) = ui(Script::Answer(Answer::Allow));
        let test = async {
            agent.start_with(Consent::Ask, DesktopMode::View, 1).await;
            assert_eq!(
                agent.next().await,
                ToViewer::End(EndReason::SignInNotAllowed)
            );
        };
        let (result, ()) = tokio::join!(
            run_stream(io, &mut desktop, &mut screen, &mut sink, &ui, None),
            test
        );
        assert!(result.unwrap_err().contains("secure desktop"));
        assert!(dialog.asked().is_empty(), "nobody there could answer");
        assert!(indicator.shown().is_empty());
        assert!(screen.captured().is_empty());
    }

    #[tokio::test]
    async fn ask_ends_when_the_screen_locks_during_the_stream() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let mut sink = FakeSink::default();
        let mut desktop = FakeDesktop::new(Ok(DesktopKind::User));
        let lock = desktop.clone();
        let (ui, _, indicator) = ui(Script::Answer(Answer::Allow));
        let test = async {
            agent.start_with(Consent::Ask, DesktopMode::View, 1).await;
            assert!(matches!(agent.next().await, ToViewer::Screen { .. }));
            assert!(matches!(agent.next().await, ToViewer::Frame { .. }));
            lock.set(Ok(DesktopKind::Other));
            assert_eq!(
                agent.next().await,
                ToViewer::End(EndReason::SignInNotAllowed)
            );
        };
        let (result, ()) = tokio::join!(
            run_stream(io, &mut desktop, &mut screen, &mut sink, &ui, None),
            test
        );
        assert!(result.unwrap_err().contains("secure desktop"));
        assert!(!indicator.visible());
    }

    #[tokio::test]
    async fn ask_sends_no_input_to_the_secure_desktop() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let sink = FakeSink::default();
        let mut helper_sink = sink.clone();
        let mut desktop = FakeDesktop::new(Ok(DesktopKind::User));
        let uac = desktop.clone();
        let (ui, _, _) = ui(Script::Answer(Answer::Allow));
        let test = async {
            agent
                .start_with(Consent::Ask, DesktopMode::Control, 1)
                .await;
            assert!(matches!(agent.next().await, ToViewer::Screen { .. }));
            assert!(matches!(agent.next().await, ToViewer::Frame { .. }));
            uac.set(Ok(DesktopKind::Other));
            agent
                .send(&ToAgent::MouseMove { x: 5, y: 6 }.encode())
                .await;
            assert_eq!(
                agent.next().await,
                ToViewer::End(EndReason::SignInNotAllowed)
            );
        };
        let (result, ()) = tokio::join!(
            run_stream(io, &mut desktop, &mut screen, &mut helper_sink, &ui, None),
            test
        );
        assert!(result.is_err());
        assert!(sink.calls().is_empty());
    }

    #[tokio::test]
    async fn allow_shares_the_secure_desktop_and_follows_it_before_each_capture() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let pixels = screen.pixels();
        let mut sink = FakeSink::default();
        let mut desktop = FakeDesktop::new(Ok(DesktopKind::Other));
        let seen = desktop.clone();
        let (ui, dialog, indicator) = ui(Script::Answer(Answer::Deny));
        let test = async {
            agent.start_with(Consent::Allow, DesktopMode::View, 1).await;
            assert!(matches!(agent.next().await, ToViewer::Screen { .. }));
            assert!(matches!(agent.next().await, ToViewer::Frame { .. }));
            // Back on the user's desktop, and a change there is sent.
            seen.set(Ok(DesktopKind::User));
            pixels.lock().unwrap()[0] ^= 0xFF;
            assert_eq!(tile_count(&agent.next().await), 1);
            drop(agent);
        };
        let (result, ()) = tokio::join!(
            run_stream(io, &mut desktop, &mut screen, &mut sink, &ui, None),
            test
        );
        assert_eq!(result, Ok(()));
        assert!(dialog.asked().is_empty());
        assert_eq!(indicator.shown(), vec![DesktopMode::View]);
        // Once before the stream and once before each of at least two captures.
        assert!(desktop.follows() >= 3, "{}", desktop.follows());
    }

    #[tokio::test]
    async fn a_desktop_that_cannot_be_followed_keeps_the_stream() {
        let (mut agent, io) = pair();
        let mut screen = FakeScreen::two_monitors();
        let mut sink = FakeSink::default();
        let mut desktop = FakeDesktop::new(Err("access denied".into()));
        let (ui, _, _) = ui(Script::Answer(Answer::Allow));
        let test = async {
            agent.start_with(Consent::Ask, DesktopMode::View, 1).await;
            assert!(matches!(agent.next().await, ToViewer::Screen { .. }));
            assert!(matches!(agent.next().await, ToViewer::Frame { .. }));
            drop(agent);
        };
        let (result, ()) = tokio::join!(
            run_stream(io, &mut desktop, &mut screen, &mut sink, &ui, None),
            test
        );
        assert_eq!(result, Ok(()));
    }
}
