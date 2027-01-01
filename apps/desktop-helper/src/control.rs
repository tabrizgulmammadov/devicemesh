//! The control connection to the agent (ADR 0027, Decisions 3 and 5).
//!
//! The helper connects to the agent's pipe, sends `FromHelper::Hello` with its session and
//! `FromHelper::Monitors`, and sends the monitors again when they change (checked every 2 s). For
//! each `ToHelper::Open { nonce }` it opens a stream connection on its own thread, sends
//! `FromHelper::Stream { nonce }` and runs the stream loop there. When the agent goes away the
//! helper connects again, waiting longer after each failure. When an upgrade replaced its
//! program file, it returns once no stream runs ([`crate::upgrade`]).

use crate::capture::Capturer;
use crate::consent::Ui;
use crate::desktop::{Desktop, Fixed};
use crate::input::InputSink;
use crate::keys::Key;
use crate::log;
use crate::stream::run_stream;
use crate::upgrade::{Program, StreamGuard, Streams};
use crate::video::VideoMaker;
use devicemesh_framing::{Bodies, Limit, write_body};
use devicemesh_protocol::{
    Button, EndReason, FromHelper, MAX_MONITORS, MAX_NAME, Monitor, SessionKind, ToHelper, ToViewer,
};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};

/// How often the helper checks its monitors.
pub const MONITOR_POLL: Duration = Duration::from_secs(2);
/// First wait before connecting again; it doubles after each failure.
pub const BACKOFF_FIRST: Duration = Duration::from_secs(1);
/// Longest wait before connecting again.
pub const BACKOFF_MAX: Duration = Duration::from_secs(30);
/// A connection that lasted this long resets the wait.
const STABLE: Duration = Duration::from_secs(10);

/// A connection to the agent.
pub trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

/// A screen or input object, or why it could not be made.
pub type Made<T> = Result<Box<T>, String>;

/// Makes the screen and input objects of a stream, on the stream's own thread.
pub trait Backend: Send + Sync {
    fn capturer(&self) -> Result<Box<dyn Capturer>, String>;
    fn input(&self) -> Result<Box<dyn InputSink>, String>;
    /// The screen and the input of one stream, made together on the stream's thread. A backend
    /// whose input needs the screen's session overrides it (Wayland: one portal session serves
    /// both); the default makes them apart.
    fn screen_and_input(&self) -> (Made<dyn Capturer>, Made<dyn InputSink>) {
        (self.capturer(), self.input())
    }
    /// Keeps the stream thread on the desktop that takes input (Windows); one fixed desktop
    /// elsewhere.
    fn desktop(&self) -> Result<Box<dyn Desktop>, String> {
        Ok(Box::new(Fixed))
    }
    /// H.264 encoders for a stream, where the OS has one (ADR 0034). Made on the stream's
    /// thread. `None`: tiles only.
    fn video(&self) -> Option<Box<dyn VideoMaker>> {
        None
    }
    /// `true` when [`Backend::video`] can give encoders; said once to the agent.
    fn encodes_video(&self) -> bool {
        false
    }
}

/// Where the agent listens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Endpoint {
    /// A Unix socket (Linux and macOS).
    Unix(std::path::PathBuf),
    /// A Windows named pipe.
    Pipe(String),
}

impl Endpoint {
    /// The agent's pipe on this OS (ADR 0027, Decision 3).
    pub fn default_for_os() -> Self {
        if cfg!(windows) {
            Endpoint::Pipe(r"\\.\pipe\devicemesh-desktop".into())
        } else if cfg!(target_os = "macos") {
            Endpoint::Unix("/var/run/devicemesh/desktop.sock".into())
        } else {
            Endpoint::Unix("/run/devicemesh/desktop.sock".into())
        }
    }

    /// `--socket PATH`: a socket path, or a pipe name on Windows.
    pub fn from_arg(arg: &str) -> Self {
        if cfg!(windows) {
            Endpoint::Pipe(arg.into())
        } else {
            Endpoint::Unix(arg.into())
        }
    }

    pub async fn connect(&self) -> std::io::Result<Box<dyn Io>> {
        match self {
            #[cfg(unix)]
            Endpoint::Unix(path) => Ok(Box::new(tokio::net::UnixStream::connect(path).await?)),
            #[cfg(windows)]
            Endpoint::Pipe(name) => Ok(Box::new(open_pipe(name).await?)),
            #[allow(unreachable_patterns)]
            other => Err(std::io::Error::other(format!(
                "{other:?} is not available on this OS"
            ))),
        }
    }
}

/// Open the agent's named pipe, waiting a little while all its instances are busy.
#[cfg(windows)]
pub(crate) async fn open_pipe(
    name: &str,
) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    use tokio::net::windows::named_pipe::ClientOptions;
    /// `ERROR_PIPE_BUSY`.
    const PIPE_BUSY: i32 = 231;
    let mut tries = 0;
    loop {
        match ClientOptions::new().open(name) {
            Err(e) if e.raw_os_error() == Some(PIPE_BUSY) && tries < 40 => {
                tries += 1;
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            other => return other,
        }
    }
}

/// The helper's `Hello`: its claims, which the agent checks against the OS.
///
/// - Linux: the logind session from `XDG_SESSION_ID`, else the audit session of the process
///   (`/proc/self/sessionid`, which logind uses as its id when it exists).
/// - macOS: `console`; the agent checks the user, macOS has no session name to check.
/// - Windows: the session number from `--session N`, which the agent passes when it starts the
///   helper.
pub fn hello(session_arg: Option<&str>) -> Result<FromHelper, String> {
    let user = std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).unwrap_or_default();
    let os_session = if cfg!(windows) {
        let n = session_arg.ok_or("give the Windows session with --session N")?;
        n.parse::<u32>()
            .map_err(|_| format!("--session {n:?} is not a number"))?
            .to_string()
    } else if cfg!(target_os = "macos") {
        session_arg.unwrap_or("console").to_owned()
    } else {
        session_arg
            .map(str::to_owned)
            .or_else(|| std::env::var("XDG_SESSION_ID").ok())
            .or_else(|| {
                std::fs::read_to_string("/proc/self/sessionid")
                    .ok()
                    .map(|s| s.trim().to_owned())
                    // 4294967295 means no audit session.
                    .filter(|s| !s.is_empty() && s != "4294967295")
            })
            .ok_or("no session: XDG_SESSION_ID is not set; give --session ID")?
    };
    Ok(FromHelper::Hello {
        os_session: cut(&os_session),
        kind: SessionKind::Console,
        user: cut(&user),
    })
}

/// A name within [`MAX_NAME`] bytes, cut at a character boundary.
fn cut(name: &str) -> String {
    let mut end = name.len().min(MAX_NAME);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name[..end].to_owned()
}

/// The monitor list as the protocol takes it: at most [`MAX_MONITORS`], names cut.
pub fn fit(monitors: Vec<Monitor>) -> Vec<Monitor> {
    monitors
        .into_iter()
        .take(MAX_MONITORS)
        .map(|m| Monitor {
            name: cut(&m.name),
            ..m
        })
        .collect()
}

/// The program file was replaced and no stream runs: exit with
/// [`crate::upgrade::REPLACED`] so that the starter runs the new program.
#[derive(Debug, PartialEq, Eq)]
pub struct Replaced;

/// Connect, serve, and connect again, until `program` is replaced while no stream runs.
pub async fn run(
    endpoint: Endpoint,
    hello: FromHelper,
    backend: Arc<dyn Backend>,
    ui: Ui,
    program: Program,
) -> Replaced {
    let streams = Streams::default();
    if cfg!(not(windows))
        && let Some(dir) = crate::file::downloads()
    {
        crate::file::clean(&dir);
    }
    tokio::select! {
        () = serve(&endpoint, &hello, &backend, &ui, &streams) => {}
        () = program.replaced(&streams) => {}
    }
    log("the program file was replaced by an upgrade; exiting so that the new program starts");
    Replaced
}

/// Connect, serve, and connect again, forever.
async fn serve(
    endpoint: &Endpoint,
    hello: &FromHelper,
    backend: &Arc<dyn Backend>,
    ui: &Ui,
    streams: &Streams,
) {
    let mut wait = BACKOFF_FIRST;
    loop {
        let started = tokio::time::Instant::now();
        let result = match endpoint.connect().await {
            Ok(io) => match backend.capturer() {
                Ok(mut lister) => {
                    control(io, hello, lister.as_mut(), endpoint, backend, ui, streams).await
                }
                Err(e) => Err(format!("screen: {e}")),
            },
            Err(e) => Err(format!("connect to the agent: {e}")),
        };
        match result {
            Ok(()) => log("the agent closed the connection"),
            Err(e) => log(&e),
        }
        if started.elapsed() >= STABLE {
            wait = BACKOFF_FIRST;
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(BACKOFF_MAX);
    }
}

/// One control connection, until the agent closes it.
pub async fn control(
    io: Box<dyn Io>,
    hello: &FromHelper,
    lister: &mut dyn Capturer,
    endpoint: &Endpoint,
    backend: &Arc<dyn Backend>,
    ui: &Ui,
    streams: &Streams,
) -> Result<(), String> {
    let (r, mut w) = tokio::io::split(io);
    let mut bodies = Bodies::new(r, Limit::PIPE);
    send(&mut w, hello).await?;
    if backend.encodes_video() {
        send(&mut w, &FromHelper::Features { video: true }).await?;
    }
    // Files go to the user's Downloads. Not on Windows: there the helper runs as LocalSystem,
    // not as the user, and has no Downloads of the user's own.
    if cfg!(not(windows)) {
        send(&mut w, &FromHelper::Files).await?;
    }
    // Typing text and reading the clipboard in control mode; where the desktop cannot, the
    // stream answers that it is not supported here.
    send(&mut w, &FromHelper::Text).await?;
    let mut sent: Option<Vec<Monitor>> = None;
    let mut poll = tokio::time::interval(MONITOR_POLL);
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = poll.tick() => {
                match lister.monitors() {
                    Ok(now) => {
                        let now = fit(now);
                        if sent.as_ref() != Some(&now) {
                            send(&mut w, &FromHelper::Monitors(now.clone())).await?;
                            sent = Some(now);
                        }
                    }
                    Err(e) => log(&format!("monitors: {e}")),
                }
            }
            body = bodies.next() => {
                let body = match body {
                    Ok(Some(body)) => body,
                    Ok(None) => return Ok(()),
                    Err(e) => return Err(format!("control: {e}")),
                };
                match ToHelper::decode(&body) {
                    Ok(ToHelper::Open { nonce }) => {
                        // Counted before the thread starts, so an upgrade check in between
                        // already sees it.
                        let guard = streams.start();
                        open_stream(endpoint.clone(), nonce, backend.clone(), ui.clone(), guard);
                    }
                    Ok(ToHelper::Receive { nonce }) if cfg!(not(windows)) => {
                        // Counted like a stream: an upgrade waits until the file is saved.
                        let guard = streams.start();
                        open_file(endpoint.clone(), nonce, ui.clone(), guard);
                    }
                    Ok(other) => log(&format!("unexpected {other:?} on the control connection")),
                    Err(e) => return Err(format!("control: bad body: {e}")),
                }
            }
        }
    }
}

async fn send(w: &mut (impl AsyncWrite + Unpin), msg: &FromHelper) -> Result<(), String> {
    let body = msg.encode().map_err(|e| format!("encode: {e}"))?;
    write_body(w, &body, Limit::PIPE)
        .await
        .map_err(|e| format!("control: {e}"))
}

/// Start a stream on its own thread with its own runtime: the screen and input objects of the
/// OS are made there and stay there. The guard counts the stream until the thread ends.
fn open_stream(
    endpoint: Endpoint,
    nonce: u64,
    backend: Arc<dyn Backend>,
    ui: Ui,
    guard: StreamGuard,
) {
    let spawned = std::thread::Builder::new()
        .name("stream".into())
        .spawn(move || {
            let _counted = guard;
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => return log(&format!("stream runtime: {e}")),
            };
            match runtime.block_on(stream(&endpoint, nonce, backend.as_ref(), &ui)) {
                Ok(()) => log("stream ended"),
                Err(e) => log(&format!("stream ended: {e}")),
            }
        });
    if let Err(e) = spawned {
        log(&format!("stream thread: {e}"));
    }
}

/// A test points the file thread at its own folder instead of the user's Downloads.
#[cfg(test)]
static TEST_DOWNLOADS: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

fn places() -> crate::file::Places {
    #[cfg(test)]
    if let Some(dir) = TEST_DOWNLOADS.get() {
        return crate::file::Places::downloads_only(Some(dir.clone()));
    }
    crate::file::Places::user()
}

/// Receive a file on its own thread, so writing it never holds up the control connection.
fn open_file(endpoint: Endpoint, nonce: u64, ui: Ui, guard: StreamGuard) {
    let spawned = std::thread::Builder::new()
        .name("file".into())
        .spawn(move || {
            let _counted = guard;
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => return log(&format!("file runtime: {e}")),
            };
            let done = runtime.block_on(async {
                let mut io = endpoint
                    .connect()
                    .await
                    .map_err(|e| format!("connect: {e}"))?;
                let body = FromHelper::Stream { nonce }
                    .encode()
                    .map_err(|e| format!("encode: {e}"))?;
                write_body(&mut io, &body, Limit::FIRST)
                    .await
                    .map_err(|e| format!("file stream: {e}"))?;
                crate::file::receive(io, places(), &ui).await
            });
            match done {
                Ok(name) => log(&format!("file saved as {name}")),
                Err(e) => log(&format!("file not saved: {e}")),
            }
        });
    if let Err(e) = spawned {
        log(&format!("file thread: {e}"));
    }
}

async fn stream(
    endpoint: &Endpoint,
    nonce: u64,
    backend: &dyn Backend,
    ui: &Ui,
) -> Result<(), String> {
    let mut io = endpoint
        .connect()
        .await
        .map_err(|e| format!("connect: {e}"))?;
    let body = FromHelper::Stream { nonce }
        .encode()
        .map_err(|e| format!("encode: {e}"))?;
    write_body(&mut io, &body, Limit::FIRST)
        .await
        .map_err(|e| format!("stream: {e}"))?;
    // Without it the thread stays on its first desktop (Windows `Default`): the secure desktop
    // then shows as a black or old screen, and is never captured.
    let mut desktop = backend.desktop().unwrap_or_else(|e| {
        log(&format!("desktop: {e}"));
        Box::new(Fixed)
    });
    let (capturer, sink) = backend.screen_and_input();
    let mut capturer = match capturer {
        Ok(c) => c,
        Err(e) => {
            // The agent ends the session at once instead of waiting.
            if let Ok(end) = ToViewer::End(EndReason::HelperGone).encode() {
                let _ = write_body(&mut io, &end, Limit::PIPE).await;
            }
            return Err(format!("screen: {e}"));
        }
    };
    // Without input (for example macOS before Accessibility is granted) the screen still
    // streams; each input event logs why it was dropped.
    let mut sink = sink.unwrap_or_else(|e| {
        log(&format!("input: {e}"));
        Box::new(NoInput(e))
    });
    let video = backend.video();
    run_stream(
        io,
        desktop.as_mut(),
        capturer.as_mut(),
        sink.as_mut(),
        ui,
        video,
    )
    .await
}

/// Input that cannot be applied, with the reason.
struct NoInput(String);

impl InputSink for NoInput {
    fn mouse_move(&mut self, _x: i32, _y: i32) -> Result<(), String> {
        Err(self.0.clone())
    }
    fn button(&mut self, _button: Button, _down: bool) -> Result<(), String> {
        Err(self.0.clone())
    }
    fn wheel(&mut self, _dx: i32, _dy: i32) -> Result<(), String> {
        Err(self.0.clone())
    }
    fn key(&mut self, _key: Key, _down: bool) -> Result<(), String> {
        Err(self.0.clone())
    }
    fn allowed(&mut self) -> bool {
        false
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn names_and_monitor_lists_fit_the_protocol() {
        let long = "é".repeat(200);
        assert!(cut(&long).len() <= MAX_NAME);
        assert!(cut(&long).chars().all(|c| c == 'é'));
        let many = (0..20)
            .map(|i| Monitor {
                id: i,
                name: long.clone(),
                x: 0,
                y: 0,
                width: 1,
                height: 1,
                primary: false,
            })
            .collect();
        let fitted = fit(many);
        assert_eq!(fitted.len(), MAX_MONITORS);
        assert!(FromHelper::Monitors(fitted).encode().is_ok());
    }

    #[test]
    fn the_endpoint_of_each_os() {
        let e = Endpoint::default_for_os();
        if cfg!(windows) {
            assert_eq!(e, Endpoint::Pipe(r"\\.\pipe\devicemesh-desktop".into()));
        } else if cfg!(target_os = "macos") {
            assert_eq!(e, Endpoint::Unix("/var/run/devicemesh/desktop.sock".into()));
        } else {
            assert_eq!(e, Endpoint::Unix("/run/devicemesh/desktop.sock".into()));
        }
    }

    #[test]
    fn hello_takes_the_session_argument() {
        let Ok(FromHelper::Hello { os_session, .. }) = hello(Some("7")) else {
            panic!("no hello");
        };
        assert_eq!(os_session, "7");
        if cfg!(windows) {
            assert!(hello(None).is_err());
            assert!(hello(Some("x")).is_err());
        }
    }

    #[cfg(unix)]
    mod unix {
        use super::*;
        use crate::capture::testing::FakeScreen;
        use crate::consent::Answer;
        use crate::consent::testing::{Script, ui};
        use crate::input::testing::FakeSink;
        use crate::upgrade::Program;
        use devicemesh_protocol::{Consent, DesktopMode, Uuid};
        use std::path::PathBuf;
        use tokio::net::{UnixListener, UnixStream};

        struct Fake;

        impl Backend for Fake {
            fn capturer(&self) -> Result<Box<dyn Capturer>, String> {
                Ok(Box::new(FakeScreen::two_monitors()))
            }
            fn input(&self) -> Result<Box<dyn InputSink>, String> {
                Ok(Box::new(FakeSink::default()))
            }
        }

        /// A short socket path: macOS allows about 104 bytes.
        struct TempSocket(PathBuf);

        impl TempSocket {
            fn new() -> Self {
                let dir = PathBuf::from(format!(
                    "/tmp/dmh-{}",
                    &Uuid::new_v4().simple().to_string()[..8]
                ));
                std::fs::create_dir_all(&dir).unwrap();
                Self(dir)
            }
            fn path(&self) -> PathBuf {
                self.0.join("s")
            }
        }

        impl Drop for TempSocket {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        async fn next(bodies: &mut Bodies<impl AsyncRead + Unpin>) -> Vec<u8> {
            tokio::time::timeout(Duration::from_secs(5), bodies.next())
                .await
                .expect("a body within 5 s")
                .unwrap()
                .expect("not the end")
        }

        #[tokio::test]
        async fn hello_monitors_and_an_open_reach_a_fake_agent() {
            let dir = TempSocket::new();
            let path = dir.path();
            let listener = UnixListener::bind(&path).unwrap();
            let endpoint = Endpoint::Unix(path.clone());
            let backend: Arc<dyn Backend> = Arc::new(Fake);
            // The person allows the stream, which runs on its own thread with this dialog.
            let (dialog_ui, dialog, indicator) = ui(Script::Answer(Answer::Allow));
            let hello = FromHelper::Hello {
                os_session: "4".into(),
                kind: SessionKind::Console,
                user: "alice".into(),
            };

            let agent = async {
                let (control, _) = listener.accept().await.unwrap();
                let (r, mut w) = tokio::io::split(control);
                let mut bodies = Bodies::new(r, Limit::PIPE);
                assert_eq!(
                    FromHelper::decode(&next(&mut bodies).await).unwrap(),
                    FromHelper::Hello {
                        os_session: "4".into(),
                        kind: SessionKind::Console,
                        user: "alice".into(),
                    }
                );
                // A helper on Linux and macOS says it saves files, before its monitors.
                assert_eq!(
                    FromHelper::decode(&next(&mut bodies).await).unwrap(),
                    FromHelper::Files
                );
                // Every helper types text and reads the clipboard, or says it cannot.
                assert_eq!(
                    FromHelper::decode(&next(&mut bodies).await).unwrap(),
                    FromHelper::Text
                );
                let FromHelper::Monitors(monitors) =
                    FromHelper::decode(&next(&mut bodies).await).unwrap()
                else {
                    panic!("no Monitors");
                };
                let ids: Vec<_> = monitors.iter().map(|m| (m.id, m.x, m.primary)).collect();
                assert_eq!(ids, vec![(1, 0, true), (2, 100, false)]);

                write_body(
                    &mut w,
                    &ToHelper::Open { nonce: 0xABCD }.encode(),
                    Limit::PIPE,
                )
                .await
                .unwrap();
                let (stream, _) = listener.accept().await.unwrap();
                let (sr, mut sw) = tokio::io::split(stream);
                let mut stream_bodies = Bodies::new(sr, Limit::PIPE);
                assert_eq!(
                    FromHelper::decode(&next(&mut stream_bodies).await).unwrap(),
                    FromHelper::Stream { nonce: 0xABCD }
                );
                let consent = ToHelper::Consent(Consent::Ask);
                write_body(&mut sw, &consent.encode(), Limit::PIPE)
                    .await
                    .unwrap();
                let start = ToHelper::Start {
                    session_id: Uuid::new_v4(),
                    mode: DesktopMode::View,
                    monitor: 2,
                };
                write_body(&mut sw, &start.encode(), Limit::PIPE)
                    .await
                    .unwrap();
                assert_eq!(
                    ToViewer::decode(&next(&mut stream_bodies).await).unwrap(),
                    ToViewer::Screen {
                        width: 100,
                        height: 70
                    }
                );
                assert!(matches!(
                    ToViewer::decode(&next(&mut stream_bodies).await).unwrap(),
                    ToViewer::Frame { .. }
                ));
                // Closing the control connection ends the helper's control loop.
            };

            let helper = async {
                let io: Box<dyn Io> = Box::new(UnixStream::connect(&path).await.unwrap());
                let mut lister = FakeScreen::two_monitors();
                let streams = Streams::default();
                control(
                    io,
                    &hello,
                    &mut lister,
                    &endpoint,
                    &backend,
                    &dialog_ui,
                    &streams,
                )
                .await
            };
            let (result, ()) = tokio::join!(helper, agent);
            assert_eq!(result, Ok(()));
            assert_eq!(dialog.asked(), vec![DesktopMode::View]);
            assert_eq!(indicator.shown(), vec![DesktopMode::View]);
        }

        /// The whole helper side of `file_put` on Linux and macOS: the agent asks on the control
        /// connection, the helper opens a stream of its own, takes the file and saves it.
        #[tokio::test]
        async fn a_file_from_the_agent_lands_in_downloads() {
            let dir = TempSocket::new();
            let path = dir.path();
            let downloads = dir.0.join("Downloads");
            TEST_DOWNLOADS.set(downloads.clone()).unwrap();
            let listener = UnixListener::bind(&path).unwrap();
            let endpoint = Endpoint::Unix(path.clone());
            let backend: Arc<dyn Backend> = Arc::new(Fake);
            let (dialog_ui, dialog, _) = ui(Script::Answer(Answer::Allow));
            let hello = FromHelper::Hello {
                os_session: "4".into(),
                kind: SessionKind::Console,
                user: "alice".into(),
            };
            let data: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();

            let agent = async {
                let (control, _) = listener.accept().await.unwrap();
                let (r, mut w) = tokio::io::split(control);
                let mut bodies = Bodies::new(r, Limit::PIPE);
                for _ in 0..4 {
                    // Hello, Files, Text, Monitors.
                    next(&mut bodies).await;
                }
                write_body(
                    &mut w,
                    &ToHelper::Receive { nonce: 7 }.encode(),
                    Limit::PIPE,
                )
                .await
                .unwrap();
                let (stream, _) = listener.accept().await.unwrap();
                let (sr, mut sw) = tokio::io::split(stream);
                let mut sb = Bodies::new(sr, Limit::PIPE);
                assert_eq!(
                    FromHelper::decode(&next(&mut sb).await).unwrap(),
                    FromHelper::Stream { nonce: 7 }
                );
                let file = ToHelper::File {
                    name: devicemesh_protocol::FileName::new("hesabat.pdf").unwrap(),
                    size: data.len() as u64,
                    folder: devicemesh_protocol::Folder::Downloads,
                };
                for msg in [ToHelper::Consent(Consent::Allow), file] {
                    write_body(&mut sw, &msg.encode(), Limit::PIPE)
                        .await
                        .unwrap();
                }
                assert_eq!(
                    FromHelper::decode(&next(&mut sb).await).unwrap(),
                    FromHelper::Ready
                );
                for chunk in data.chunks(devicemesh_protocol::FILE_CHUNK) {
                    let body = devicemesh_protocol::encode_file_data(chunk).unwrap();
                    write_body(&mut sw, &body, Limit::PIPE).await.unwrap();
                }
                write_body(
                    &mut sw,
                    &ToHelper::FileEnd { ok: true }.encode(),
                    Limit::PIPE,
                )
                .await
                .unwrap();
                assert_eq!(
                    FromHelper::decode(&next(&mut sb).await).unwrap(),
                    FromHelper::Saved {
                        name: "hesabat.pdf".into()
                    }
                );
                // Closing the control connection ends the helper's control loop.
            };

            let helper = async {
                let io: Box<dyn Io> = Box::new(UnixStream::connect(&path).await.unwrap());
                let mut lister = FakeScreen::two_monitors();
                let streams = Streams::default();
                control(
                    io,
                    &hello,
                    &mut lister,
                    &endpoint,
                    &backend,
                    &dialog_ui,
                    &streams,
                )
                .await
            };
            let (result, ()) = tokio::join!(helper, agent);
            assert_eq!(result, Ok(()));
            assert_eq!(std::fs::read(downloads.join("hesabat.pdf")).unwrap(), data);
            assert_eq!(
                dialog.notes(),
                vec![crate::file::notice(
                    "hesabat.pdf",
                    devicemesh_protocol::Folder::Downloads
                )],
                "allow mode says that the file came"
            );
        }

        #[tokio::test]
        async fn run_connects_again_after_the_agent_left() {
            let dir = TempSocket::new();
            let path = dir.path();
            let listener = UnixListener::bind(&path).unwrap();
            let backend: Arc<dyn Backend> = Arc::new(Fake);
            let hello = FromHelper::Hello {
                os_session: "4".into(),
                kind: SessionKind::Console,
                user: String::new(),
            };
            let helper = run(
                Endpoint::Unix(path.clone()),
                hello,
                backend,
                ui(Script::Silent).0,
                Program::unwatched(),
            );
            let agent = async {
                for _ in 0..2 {
                    let (control, _) = listener.accept().await.unwrap();
                    let mut bodies = Bodies::new(control, Limit::PIPE);
                    assert!(matches!(
                        FromHelper::decode(&next(&mut bodies).await).unwrap(),
                        FromHelper::Hello { .. }
                    ));
                    // Dropping the connection: the helper comes back after its wait.
                }
            };
            tokio::select! {
                _ = helper => panic!("run returns only after an upgrade"),
                () = agent => {}
            }
        }

        /// What a package manager does: a new file renamed over the old one.
        fn replace(path: &std::path::Path) {
            let new = path.with_extension("new");
            std::fs::write(&new, b"new program").unwrap();
            std::fs::rename(&new, path).unwrap();
        }

        #[tokio::test]
        async fn run_returns_after_an_upgrade_once_the_stream_ended() {
            let dir = TempSocket::new();
            let path = dir.path();
            let program_file = dir.0.join("helper");
            std::fs::write(&program_file, b"old program").unwrap();
            let program = Program::at(program_file.clone(), Duration::from_millis(20));
            let listener = UnixListener::bind(&path).unwrap();
            let backend: Arc<dyn Backend> = Arc::new(Fake);
            let hello = FromHelper::Hello {
                os_session: "4".into(),
                kind: SessionKind::Console,
                user: String::new(),
            };
            // The helper's future is not `Send` (its screen lister lives across awaits).
            let local = tokio::task::LocalSet::new();
            local
                .run_until(async {
                    let mut helper = tokio::task::spawn_local(run(
                        Endpoint::Unix(path.clone()),
                        hello,
                        backend,
                        ui(Script::Silent).0,
                        program,
                    ));

                    let (control, _) = listener.accept().await.unwrap();
                    let (r, mut w) = tokio::io::split(control);
                    let mut bodies = Bodies::new(r, Limit::PIPE);
                    assert!(matches!(
                        FromHelper::decode(&next(&mut bodies).await).unwrap(),
                        FromHelper::Hello { .. }
                    ));
                    write_body(&mut w, &ToHelper::Open { nonce: 7 }.encode(), Limit::PIPE)
                        .await
                        .unwrap();
                    // The stream connection: the helper waits for the consent setting.
                    let (stream, _) = listener.accept().await.unwrap();
                    assert!(!helper.is_finished(), "returned without an upgrade");

                    // Replaced while the stream runs: the helper stays.
                    replace(&program_file);
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    assert!(
                        !helper.is_finished(),
                        "a running stream was cut for the upgrade"
                    );
                    // The stream ends: the helper returns.
                    drop(stream);
                    let replaced = tokio::time::timeout(Duration::from_secs(5), &mut helper)
                        .await
                        .expect("run returns after the stream ended")
                        .unwrap();
                    assert_eq!(replaced, Replaced);
                    drop((w, bodies));
                })
                .await;
        }
    }
}
