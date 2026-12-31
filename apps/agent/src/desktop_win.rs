//! The Windows side of the desktop helper pipe (ADR 0027, Decisions 2, 3 and 4).
//!
//! The agent, as LocalSystem, starts one helper (`devicemesh-desktop.exe --session N`) in each
//! session that can show a desktop, and keeps its process. Every [`POLL`] it lists the sessions
//! again: it starts a helper for a new session, starts it again with a growing wait when it
//! exits, and ends it when its session goes. A pipe client is accepted only when it is a process
//! the agent holds for the client's own session and its `Hello` names that session. The session
//! kind and user come from Windows, not from the helper.
//!
//! The rules ([`Supervisor`]) work on traits, so their tests run on every OS with fakes. The
//! Windows calls are in `crates/winsession`; the glue at the end of this file is Windows only.

use crate::desktop_hub::{Gate, Hub};
use crate::desktop_pipe::{Checked, valid_session_name};
use devicemesh_protocol::{DisplayKind, SessionKind};
use std::collections::BTreeMap;
use std::fmt::Display;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;

/// The pipe name of ADR 0027, Decision 3.
pub const PIPE_NAME: &str = r"\\.\pipe\devicemesh-desktop";
/// The helper program, next to the agent's program.
pub const HELPER_EXE: &str = "devicemesh-desktop.exe";
/// How often the sessions are listed again.
pub const POLL: Duration = Duration::from_secs(2);
/// The wait before the next start after a helper exits or fails to start; it doubles each time,
/// up to [`BACKOFF_MAX`].
pub const BACKOFF_FIRST: Duration = Duration::from_secs(1);
/// The longest wait before a helper is started again.
pub const BACKOFF_MAX: Duration = Duration::from_secs(60);
/// A helper that ran this long before it exited starts again after [`BACKOFF_FIRST`].
pub const STABLE: Duration = Duration::from_secs(60);

/// A pipe client as Windows names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WinPeer {
    pub session: u32,
    pub pid: u32,
}

impl Display for WinPeer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "pid {} in session {}", self.pid, self.session)
    }
}

/// A session that can be shared, as Windows lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OsSession {
    pub id: u32,
    pub kind: SessionKind,
    /// Empty on the sign-in screen.
    pub user: String,
}

/// Lists the sessions that should have a helper (`winsession::sessions`).
pub trait SessionList: Send + Sync {
    fn sessions(&self) -> Result<Vec<OsSession>, String>;
}

/// A helper process the agent started.
pub trait Proc: Send + Sync {
    fn pid(&self) -> u32;
    /// The exit code once it has ended, without waiting.
    fn exited(&self) -> Result<Option<u32>, String>;
    fn kill(&self) -> Result<(), String>;
}

/// Starts the helper in a session (`winsession::spawn_in_session`).
pub trait Spawn: Send + Sync {
    fn spawn(&self, session: u32) -> Result<Box<dyn Proc>, String>;
}

/// The wait before the next start after `failures` exits or failed starts in a row.
pub fn backoff(failures: u32) -> Duration {
    let doublings = failures.saturating_sub(1).min(16);
    BACKOFF_FIRST
        .saturating_mul(1 << doublings)
        .min(BACKOFF_MAX)
}

struct Running {
    proc: Box<dyn Proc>,
    since: Instant,
}

struct Slot {
    info: OsSession,
    child: Option<Running>,
    failures: u32,
    not_before: Instant,
}

#[derive(Default)]
struct State {
    stopped: bool,
    slots: BTreeMap<u32, Slot>,
    /// The last listing error, so a lasting one is logged once.
    list_error: Option<String>,
}

/// Starts and watches one helper per session, and checks pipe clients against them.
pub struct Supervisor {
    list: Box<dyn SessionList>,
    spawn: Box<dyn Spawn>,
    state: Mutex<State>,
}

impl Supervisor {
    pub fn new(list: Box<dyn SessionList>, spawn: Box<dyn Spawn>) -> Self {
        Self {
            list,
            spawn,
            state: Mutex::new(State::default()),
        }
    }

    /// One round: list the sessions, end the helpers of gone sessions, start the missing ones
    /// whose wait is over. Returns the sessions whose kind or user changed, for the table.
    pub fn tick(&self, now: Instant) -> Vec<(u32, Checked)> {
        let Ok(mut state) = self.state.lock() else {
            return Vec::new();
        };
        if state.stopped {
            return Vec::new();
        }
        let mut changed = Vec::new();
        match self.list.sessions() {
            Ok(listed) => {
                state.list_error = None;
                let gone: Vec<u32> = state
                    .slots
                    .keys()
                    .filter(|id| !listed.iter().any(|s| s.id == **id))
                    .copied()
                    .collect();
                for id in gone {
                    if let Some(slot) = state.slots.remove(&id) {
                        devicemesh_store::log_line!("Desktop session {id} ended.");
                        end(id, slot.child);
                    }
                }
                for info in listed {
                    if let Some(slot) = state.slots.get_mut(&info.id) {
                        if slot.info != info {
                            changed.push((info.id, checked(&info)));
                            slot.info = info;
                        }
                    } else {
                        let slot = Slot {
                            info,
                            child: None,
                            failures: 0,
                            not_before: now,
                        };
                        state.slots.insert(slot.info.id, slot);
                    }
                }
            }
            Err(e) => {
                if state.list_error.as_ref() != Some(&e) {
                    devicemesh_store::log_line!("Desktop sessions not listed: {e}");
                    state.list_error = Some(e);
                }
            }
        }
        for (&id, slot) in &mut state.slots {
            self.watch(id, slot, now);
        }
        changed
    }

    /// Note an exited helper, and start one when the slot has none and its wait is over.
    fn watch(&self, id: u32, slot: &mut Slot, now: Instant) {
        if let Some(running) = &slot.child {
            match running.proc.exited() {
                Ok(Some(code)) => {
                    if now.saturating_duration_since(running.since) >= STABLE {
                        slot.failures = 0;
                    }
                    slot.failures = slot.failures.saturating_add(1);
                    slot.not_before = now + backoff(slot.failures);
                    slot.child = None;
                    devicemesh_store::log_line!(
                        "Desktop helper of session {id} exited with {code}; it starts again in {} s.",
                        backoff(slot.failures).as_secs()
                    );
                }
                Ok(None) => {}
                Err(e) => {
                    devicemesh_store::log_line!(
                        "Desktop helper of session {id}: state not read: {e}"
                    );
                }
            }
        }
        if slot.child.is_some() || now < slot.not_before {
            return;
        }
        match self.spawn.spawn(id) {
            Ok(proc) => {
                devicemesh_store::log_line!(
                    "Desktop helper started in session {id} (pid {}).",
                    proc.pid()
                );
                slot.child = Some(Running { proc, since: now });
            }
            Err(e) => {
                slot.failures = slot.failures.saturating_add(1);
                slot.not_before = now + backoff(slot.failures);
                devicemesh_store::log_line!(
                    "Desktop helper not started in session {id}: {e}; next try in {} s.",
                    backoff(slot.failures).as_secs()
                );
            }
        }
    }

    /// End every helper; later rounds start none. For the agent's stop.
    pub fn stop(&self) {
        let slots = match self.state.lock() {
            Ok(mut state) => {
                state.stopped = true;
                std::mem::take(&mut state.slots)
            }
            Err(_) => return,
        };
        for (id, slot) in slots {
            end(id, slot.child);
        }
    }

    /// The process ids of the running helpers, by session.
    pub fn running(&self) -> BTreeMap<u32, u32> {
        self.state.lock().map_or_else(
            |_| BTreeMap::new(),
            |state| {
                state
                    .slots
                    .iter()
                    .filter_map(|(&id, s)| s.child.as_ref().map(|r| (id, r.proc.pid())))
                    .collect()
            },
        )
    }
}

fn end(id: u32, child: Option<Running>) {
    if let Some(running) = child
        && let Err(e) = running.proc.kill()
    {
        devicemesh_store::log_line!("Desktop helper of session {id} not ended: {e}");
    }
}

fn checked(info: &OsSession) -> Checked {
    Checked {
        kind: info.kind,
        user: info.user.clone(),
        display: DisplayKind::Windows,
    }
}

/// A session number as the agent writes it in `--session N`: plain decimal, no sign, no zeros
/// in front.
fn parse_session(os_session: &str) -> Option<u32> {
    if !valid_session_name(os_session) {
        return None;
    }
    let n: u32 = os_session.parse().ok()?;
    (n.to_string() == os_session).then_some(n)
}

impl Gate<WinPeer> for Supervisor {
    /// Accept a client only when its `Hello` names its own session and it is the helper
    /// process the agent runs there.
    fn check(&self, os_session: &str, peer: &WinPeer) -> Result<Checked, String> {
        let session =
            parse_session(os_session).ok_or_else(|| format!("bad session name {os_session:?}"))?;
        if session != peer.session {
            return Err(format!(
                "the helper says session {session}, Windows says {}",
                peer.session
            ));
        }
        let state = self.state.lock().map_err(|_| "lock poisoned")?;
        let slot = state
            .slots
            .get(&session)
            .ok_or_else(|| format!("session {session} has no helper"))?;
        match &slot.child {
            Some(running) if running.proc.pid() == peer.pid => Ok(checked(&slot.info)),
            Some(running) => Err(format!(
                "pid {} is not the helper of session {session} (pid {})",
                peer.pid,
                running.proc.pid()
            )),
            None => Err(format!("session {session} has no running helper")),
        }
    }
}

/// Lists the sessions every [`POLL`] until `stopped` changes, and passes kind and user changes
/// to the table. The Windows calls run on the blocking pool.
pub async fn supervise(
    supervisor: Arc<Supervisor>,
    hub: Arc<Hub<WinPeer>>,
    mut stopped: watch::Receiver<()>,
) {
    let mut ticks = tokio::time::interval(POLL);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = stopped.changed() => return,
            _ = ticks.tick() => {}
        }
        let s = supervisor.clone();
        let changed = match tokio::task::spawn_blocking(move || s.tick(Instant::now())).await {
            Ok(changed) => changed,
            Err(e) => {
                devicemesh_store::log_line!("Desktop session round failed: {e}");
                continue;
            }
        };
        for (id, checked) in changed {
            hub.update(&id.to_string(), &checked);
        }
    }
}

#[cfg(windows)]
pub use windows::start;

/// Not Windows: nothing to start.
#[cfg(not(windows))]
pub fn start(
    _enabled: bool,
    _send: crate::send::SendSink,
) -> Option<Arc<dyn crate::desktop::Helpers>> {
    None
}

/// The send pipe of a session (`\\.\pipe\devicemesh-send-<session>`).
pub fn send_pipe_name(session: u32) -> String {
    format!(r"\\.\pipe\devicemesh-send-{session}")
}

/// Which send pipes to make and to drop: a pipe for each session where a person is signed in at
/// a screen (console or remote), for that user only. A session whose user or kind changed is
/// dropped and made again. `have`: the sessions with a pipe now, and its user.
pub fn send_pipes_wanted(
    sessions: &[OsSession],
    have: &BTreeMap<u32, String>,
) -> (Vec<(u32, String)>, Vec<u32>) {
    let want: BTreeMap<u32, &str> = sessions
        .iter()
        .filter(|s| {
            !s.user.is_empty() && matches!(s.kind, SessionKind::Console | SessionKind::Remote)
        })
        .map(|s| (s.id, s.user.as_str()))
        .collect();
    let close = have
        .iter()
        .filter(|(id, user)| want.get(id) != Some(&user.as_str()))
        .map(|(id, _)| *id)
        .collect();
    let open = want
        .iter()
        .filter(|(id, user)| have.get(id).map(String::as_str) != Some(**user))
        .map(|(id, user)| (*id, (*user).to_owned()))
        .collect();
    (open, close)
}

#[cfg(windows)]
mod windows {
    use super::*;
    use crate::desktop::{HelperFuture, Helpers};
    use devicemesh_protocol::{DisplaySession, Target};
    use devicemesh_winsession::{
        Child, Job, UserToken, client_session_and_pid, pipe_server, sessions, spawn_as_user,
        spawn_in_session, user_pipe_next, user_pipe_server,
    };
    use std::path::PathBuf;
    use tokio::net::windows::named_pipe::NamedPipeServer;

    struct WtsSessions;

    impl SessionList for WtsSessions {
        fn sessions(&self) -> Result<Vec<OsSession>, String> {
            Ok(sessions()
                .map_err(|e| e.to_string())?
                .into_iter()
                .map(|s| OsSession {
                    id: s.id,
                    kind: s.kind,
                    user: s.user,
                })
                .collect())
        }
    }

    impl Proc for Child {
        fn pid(&self) -> u32 {
            Child::pid(self)
        }

        fn exited(&self) -> Result<Option<u32>, String> {
            self.try_wait().map_err(|e| e.to_string())
        }

        fn kill(&self) -> Result<(), String> {
            Child::kill(self).map_err(|e| e.to_string())
        }
    }

    /// Starts the helper as LocalSystem in a session, inside a job that ends it with the agent.
    struct HelperSpawn {
        exe: PathBuf,
        job: Job,
    }

    impl Spawn for HelperSpawn {
        fn spawn(&self, session: u32) -> Result<Box<dyn Proc>, String> {
            let n = session.to_string();
            let child = spawn_in_session(session, &self.exe, &["--session", &n], Some(&self.job))
                .map_err(|e| format!("{}: {e}", self.exe.display()))?;
            Ok(Box::new(child))
        }
    }

    /// The Windows server. Dropping it stops accepting, closes every helper connection and ends
    /// every helper.
    struct WinServer {
        hub: Arc<Hub<WinPeer>>,
        supervisor: Arc<Supervisor>,
        /// The helper program, which also saves files as the user (`--file-pipe`).
        exe: PathBuf,
        /// The processes that save files; they end with the agent.
        file_job: Arc<Job>,
        _stop: watch::Sender<()>,
    }

    impl Drop for WinServer {
        fn drop(&mut self) {
            self.supervisor.stop();
        }
    }

    impl Helpers for WinServer {
        fn targets(&self) -> Vec<Target> {
            self.hub.targets()
        }

        fn video(&self, session: u32) -> bool {
            self.hub.video(session)
        }

        fn text(&self, session: u32) -> bool {
            self.hub.text(session)
        }

        fn displays(&self) -> Vec<DisplaySession> {
            self.hub.displays()
        }

        fn open(&self, session: u32) -> HelperFuture {
            self.hub.open(session)
        }

        /// A signed-in user's session takes files: they are written by a helper process that
        /// runs as that user, not by the LocalSystem helper.
        fn files(&self, session: u32) -> bool {
            self.hub.targets().iter().any(|t| {
                t.session == session && t.kind != SessionKind::SignIn && !t.user.is_empty()
            })
        }

        fn receive(&self, session: u32) -> HelperFuture {
            let (exe, job) = (self.exe.clone(), self.file_job.clone());
            Box::pin(async move {
                match file_process(session, &exe, &job).await {
                    Ok(io) => Some(io),
                    Err(e) => {
                        devicemesh_store::log_line!("File helper in session {session}: {e}");
                        None
                    }
                }
            })
        }
    }

    /// Start `devicemesh-desktop.exe --file-pipe NAME` as the session's user and connect to it
    /// through a pipe that only LocalSystem and that user may open. The process speaks the
    /// helper's file stream (Consent, File, Ready, data, FileEnd, Saved) and then exits.
    async fn file_process(
        session: u32,
        exe: &std::path::Path,
        job: &Job,
    ) -> Result<Box<dyn crate::desktop::HelperIo>, String> {
        let token = UserToken::of_session(session).map_err(|e| format!("user token: {e}"))?;
        let sid = token.sid().map_err(|e| format!("user SID: {e}"))?;
        let id: [u8; 8] = devicemesh_protocol::random_bytes().map_err(|e| e.to_string())?;
        let hex: String = id.iter().map(|b| format!("{b:02x}")).collect();
        let name = format!(r"\\.\pipe\devicemesh-file-{hex}");
        let pipe = user_pipe_server(&name, &sid).map_err(|e| format!("file pipe: {e}"))?;
        let child = spawn_as_user(&token, exe, &["--file-pipe", &name], Some(job))
            .map_err(|e| format!("{}: {e}", exe.display()))?;
        match tokio::time::timeout(FILE_CONNECT, pipe.connect()).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(format!("file pipe: {e}")),
            Err(_) => {
                let _ = child.kill();
                return Err("the file helper did not connect".into());
            }
        }
        // Only the process that was started may hold the other end.
        let (_, pid) = client_session_and_pid(&pipe).map_err(|e| format!("file pipe: {e}"))?;
        if pid != child.pid() {
            let _ = child.kill();
            return Err(format!(
                "file pipe: client {pid} is not the helper {}",
                child.pid()
            ));
        }
        Ok(Box::new(FileIo {
            pipe,
            _child: child,
        }))
    }

    /// How long the file helper has to start and connect.
    const FILE_CONNECT: Duration = Duration::from_secs(30);

    /// The pipe to one file helper; the process handle stays open while the stream lives.
    struct FileIo {
        pipe: NamedPipeServer,
        _child: Child,
    }

    impl tokio::io::AsyncRead for FileIo {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.pipe).poll_read(cx, buf)
        }
    }

    impl tokio::io::AsyncWrite for FileIo {
        fn poll_write(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            std::pin::Pin::new(&mut self.pipe).poll_write(cx, buf)
        }

        fn poll_flush(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.pipe).poll_flush(cx)
        }

        fn poll_shutdown(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.pipe).poll_shutdown(cx)
        }
    }

    /// The helpers for the session relay when `remote_desktop` is on. Errors are logged; then
    /// the relay has no helper and a viewer gets `HelperGone`.
    pub fn start(enabled: bool, send: crate::send::SendSink) -> Option<Arc<dyn Helpers>> {
        if !enabled {
            return None;
        }
        if tokio::runtime::Handle::try_current().is_err() {
            devicemesh_store::log_line!("Desktop helper pipe not started: no async runtime");
            return None;
        }
        match server(send) {
            Ok(server) => Some(Arc::new(server)),
            Err(e) => {
                devicemesh_store::log_line!("Desktop helper pipe {PIPE_NAME}: {e}");
                None
            }
        }
    }

    fn server(send: crate::send::SendSink) -> Result<WinServer, String> {
        let exe = std::env::current_exe()
            .map_err(|e| format!("own program path: {e}"))?
            .with_file_name(HELPER_EXE);
        if !exe.is_file() {
            return Err(format!("no helper program at {}", exe.display()));
        }
        // First instance: fails when another process already holds the name.
        let pipe = pipe_server(PIPE_NAME, true).map_err(|e| e.to_string())?;
        let job = Job::kill_on_close().map_err(|e| format!("job object: {e}"))?;
        let file_job = Arc::new(Job::kill_on_close().map_err(|e| format!("job object: {e}"))?);
        let supervisor = Arc::new(Supervisor::new(
            Box::new(WtsSessions),
            Box::new(HelperSpawn {
                exe: exe.clone(),
                job,
            }),
        ));
        let hub = Hub::new(supervisor.clone());
        let (stop, stopped) = watch::channel(());
        tokio::spawn(accept(pipe, hub.clone(), stopped.clone()));
        tokio::spawn(supervise(supervisor.clone(), hub.clone(), stopped.clone()));
        tokio::spawn(send_pipes(send, stopped));
        Ok(WinServer {
            hub,
            supervisor,
            exe,
            file_job,
            _stop: stop,
        })
    }

    /// Keep a send pipe for each session where a person is signed in ([`send_pipes_wanted`]),
    /// until the agent stops.
    async fn send_pipes(send: crate::send::SendSink, mut stopped: watch::Receiver<()>) {
        let mut have: BTreeMap<u32, (String, watch::Sender<()>)> = BTreeMap::new();
        loop {
            if let Ok(list) = WtsSessions.sessions() {
                let users = have.iter().map(|(id, (u, _))| (*id, u.clone())).collect();
                let (open, close) = send_pipes_wanted(&list, &users);
                for id in close {
                    have.remove(&id);
                }
                for (id, user) in open {
                    match open_send_pipe(id) {
                        Ok((pipe, sid)) => {
                            let (stop, stop_rx) = watch::channel(());
                            tokio::spawn(accept_send(id, sid, pipe, send.clone(), stop_rx));
                            have.insert(id, (user, stop));
                        }
                        Err(e) => devicemesh_store::log_line!("Send pipe of session {id}: {e}"),
                    }
                }
            }
            tokio::select! {
                _ = stopped.changed() => return,
                () = tokio::time::sleep(POLL) => {}
            }
        }
    }

    /// The first instance of the session's send pipe, for its user only. It fails when another
    /// process holds the name: then the next poll tries again.
    fn open_send_pipe(session: u32) -> Result<(NamedPipeServer, String), String> {
        let sid = UserToken::of_session(session)
            .and_then(|t| t.sid())
            .map_err(|e| format!("user: {e}"))?;
        let pipe = user_pipe_server(&send_pipe_name(session), &sid)
            .map_err(|e| format!("the name is taken or refused: {e}"))?;
        Ok((pipe, sid))
    }

    /// Serve one session's send pipe until its sender drops.
    async fn accept_send(
        session: u32,
        sid: String,
        mut pipe: NamedPipeServer,
        send: crate::send::SendSink,
        mut stopped: watch::Receiver<()>,
    ) {
        let name = send_pipe_name(session);
        loop {
            let connected = tokio::select! {
                _ = stopped.changed() => return,
                r = pipe.connect() => r,
            };
            // The next instance first, so the name is never free for another process.
            let next = loop {
                match user_pipe_next(&name, &sid) {
                    Ok(next) => break next,
                    Err(e) => devicemesh_store::log_line!("Send pipe of session {session}: {e}"),
                }
                tokio::select! {
                    _ = stopped.changed() => return,
                    () = tokio::time::sleep(Duration::from_secs(1)) => {}
                }
            };
            let client = std::mem::replace(&mut pipe, next);
            if connected.is_err() {
                continue;
            }
            match client_session_and_pid(&client) {
                Ok((s, _)) if s == session => {
                    let send = send.clone();
                    tokio::spawn(async move {
                        if let Err(e) = send_hello(session, Box::new(client), &send).await {
                            devicemesh_store::log_line!("Send window in session {session}: {e}");
                        }
                    });
                }
                Ok((s, pid)) => devicemesh_store::log_line!(
                    "Send pipe of session {session}: refused pid {pid} of session {s}"
                ),
                Err(e) => devicemesh_store::log_line!("Send pipe: no client id: {e}"),
            }
        }
    }

    /// The window's `Hello` must name the pipe's session; then [`crate::send::arrive`].
    async fn send_hello(
        session: u32,
        mut io: Box<dyn crate::desktop::HelperIo>,
        send: &crate::send::SendSink,
    ) -> Result<(), String> {
        use devicemesh_framing::{Limit, read_body};
        use devicemesh_protocol::FromSender;
        let body = tokio::time::timeout(
            crate::desktop_pipe::FIRST_BODY_WAIT,
            read_body(&mut io, Limit::FIRST),
        )
        .await
        .map_err(|_| "no first message".to_owned())?
        .map_err(|e| e.to_string())?
        .ok_or("closed before its first message")?;
        match FromSender::decode(&body) {
            Ok(FromSender::Hello { os_session, .. }) if os_session == session.to_string() => {
                crate::send::arrive(send, &os_session, io).await
            }
            _ => {
                crate::send::refuse(io, "the first message must be Hello for this session").await;
                Err("bad first message".into())
            }
        }
    }

    /// A new pipe instance, tried again every second until it is made. The old instance stays
    /// open meanwhile, so the name is never free for another process.
    async fn next_instance(stopped: &mut watch::Receiver<()>) -> Option<NamedPipeServer> {
        loop {
            match pipe_server(PIPE_NAME, false) {
                Ok(pipe) => return Some(pipe),
                Err(e) => devicemesh_store::log_line!("Desktop helper pipe instance: {e}"),
            }
            tokio::select! {
                _ = stopped.changed() => return None,
                () = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
        }
    }

    async fn accept(
        mut pipe: NamedPipeServer,
        hub: Arc<Hub<WinPeer>>,
        mut stopped: watch::Receiver<()>,
    ) {
        loop {
            let connected = tokio::select! {
                _ = stopped.changed() => return,
                r = pipe.connect() => r,
            };
            // Make the next instance before this one is handed on or dropped.
            let Some(next) = next_instance(&mut stopped).await else {
                return;
            };
            let client = std::mem::replace(&mut pipe, next);
            if let Err(e) = connected {
                devicemesh_store::log_line!("Desktop helper pipe: {e}");
                continue;
            }
            match client_session_and_pid(&client) {
                Ok((session, pid)) => hub.serve(client, WinPeer { session, pid }, stopped.clone()),
                Err(e) => devicemesh_store::log_line!("Desktop helper pipe: no client id: {e}"),
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn a_send_pipe_follows_each_person_at_a_screen() {
        let s = |id, kind, user: &str| OsSession {
            id,
            kind,
            user: user.into(),
        };
        let list = [
            s(1, SessionKind::Console, "tabriz"),
            s(2, SessionKind::Remote, "ali"),
            s(3, SessionKind::SignIn, ""),
            s(4, SessionKind::Other, "gone"),
        ];
        let (open, close) = send_pipes_wanted(&list, &BTreeMap::new());
        assert_eq!(open, vec![(1, "tabriz".into()), (2, "ali".into())]);
        assert!(close.is_empty());
        // The user of session 2 changed, session 1 ended.
        let have = BTreeMap::from([(1, "tabriz".to_owned()), (2, "ali".to_owned())]);
        let (open, close) = send_pipes_wanted(&[s(2, SessionKind::Console, "vali")], &have);
        assert_eq!(open, vec![(2, "vali".into())]);
        assert_eq!(close, vec![1, 2]);
        assert_eq!(send_pipe_name(7), r"\\.\pipe\devicemesh-send-7");
    }
    use crate::desktop_pipe::FIRST_BODY_WAIT;
    use devicemesh_framing::{Limit, read_body, write_body};
    use devicemesh_protocol::{FromHelper, Monitor, ToHelper};
    use std::sync::atomic::{AtomicU32, Ordering};
    use tokio::io::{DuplexStream, duplex};

    /// Sessions the test sets.
    #[derive(Clone)]
    struct FakeList(Arc<Mutex<Result<Vec<OsSession>, String>>>);

    impl FakeList {
        fn set(&self, sessions: &[(u32, SessionKind, &str)]) {
            *self.0.lock().unwrap() = Ok(sessions
                .iter()
                .map(|&(id, kind, user)| OsSession {
                    id,
                    kind,
                    user: user.into(),
                })
                .collect());
        }
    }

    impl SessionList for FakeList {
        fn sessions(&self) -> Result<Vec<OsSession>, String> {
            self.0.lock().unwrap().clone()
        }
    }

    /// The state of one fake helper process: the test ends it or reads whether it was killed.
    #[derive(Default)]
    struct FakeState {
        exit: Option<u32>,
        killed: bool,
    }

    struct FakeProc {
        pid: u32,
        state: Arc<Mutex<FakeState>>,
    }

    impl Proc for FakeProc {
        fn pid(&self) -> u32 {
            self.pid
        }
        fn exited(&self) -> Result<Option<u32>, String> {
            let s = self.state.lock().unwrap();
            Ok(if s.killed { Some(1) } else { s.exit })
        }
        fn kill(&self) -> Result<(), String> {
            self.state.lock().unwrap().killed = true;
            Ok(())
        }
    }

    type Made = Vec<(u32, u32, Arc<Mutex<FakeState>>)>;

    /// Gives pids 100, 101, ... and keeps every process it made: (session, pid, state).
    #[derive(Clone, Default)]
    struct FakeSpawn {
        next: Arc<AtomicU32>,
        made: Arc<Mutex<Made>>,
        fail: Arc<Mutex<bool>>,
    }

    impl FakeSpawn {
        fn starts(&self, session: u32) -> usize {
            let made = self.made.lock().unwrap();
            made.iter().filter(|(s, _, _)| *s == session).count()
        }
        fn process(&self, pid: u32) -> Arc<Mutex<FakeState>> {
            let made = self.made.lock().unwrap();
            made.iter().find(|(_, p, _)| *p == pid).unwrap().2.clone()
        }
    }

    impl Spawn for FakeSpawn {
        fn spawn(&self, session: u32) -> Result<Box<dyn Proc>, String> {
            if *self.fail.lock().unwrap() {
                return Err("access denied".into());
            }
            let pid = 100 + self.next.fetch_add(1, Ordering::SeqCst);
            let state = Arc::new(Mutex::new(FakeState::default()));
            self.made
                .lock()
                .unwrap()
                .push((session, pid, state.clone()));
            Ok(Box::new(FakeProc { pid, state }))
        }
    }

    /// Session 1 is the console of ann, session 2 a Remote Desktop session of bob.
    fn setup() -> (FakeList, FakeSpawn, Arc<Supervisor>) {
        let list = FakeList(Arc::new(Mutex::new(Ok(Vec::new()))));
        let spawn = FakeSpawn::default();
        list.set(&[
            (1, SessionKind::Console, "ann"),
            (2, SessionKind::Remote, "bob"),
        ]);
        let sup = Arc::new(Supervisor::new(
            Box::new(list.clone()),
            Box::new(spawn.clone()),
        ));
        (list, spawn, sup)
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    fn peer(session: u32, pid: u32) -> WinPeer {
        WinPeer { session, pid }
    }

    #[test]
    fn backoff_doubles_up_to_the_limit() {
        assert_eq!(backoff(1), secs(1));
        assert_eq!(backoff(2), secs(2));
        assert_eq!(backoff(5), secs(16));
        assert_eq!(backoff(7), secs(60));
        assert_eq!(backoff(u32::MAX), secs(60));
    }

    #[test]
    fn one_helper_is_started_per_session() {
        let (_list, spawn, sup) = setup();
        let t0 = Instant::now();
        assert!(sup.tick(t0).is_empty());
        assert_eq!(sup.running(), BTreeMap::from([(1, 100), (2, 101)]));
        // Later rounds start no second helper.
        sup.tick(t0 + secs(2));
        sup.tick(t0 + secs(4));
        assert_eq!((spawn.starts(1), spawn.starts(2)), (1, 1));
    }

    #[test]
    fn an_exited_helper_starts_again_after_a_growing_wait() {
        let (_list, spawn, sup) = setup();
        let t0 = Instant::now();
        sup.tick(t0);
        // The helper of session 1 exits at once: 1 s wait.
        spawn.process(100).lock().unwrap().exit = Some(3);
        sup.tick(t0 + secs(2));
        assert_eq!(sup.running().get(&1), None);
        sup.tick(t0 + secs(3));
        assert_eq!(sup.running().get(&1), Some(&102));
        // It exits again soon: 2 s wait.
        spawn.process(102).lock().unwrap().exit = Some(3);
        sup.tick(t0 + secs(4));
        sup.tick(t0 + secs(5));
        assert_eq!(sup.running().get(&1), None);
        sup.tick(t0 + secs(6));
        assert_eq!(sup.running().get(&1), Some(&103));
        // And again: 4 s wait.
        spawn.process(103).lock().unwrap().exit = Some(3);
        sup.tick(t0 + secs(7));
        sup.tick(t0 + secs(10));
        assert_eq!(sup.running().get(&1), None);
        sup.tick(t0 + secs(11));
        assert_eq!(sup.running().get(&1), Some(&104));
        // One that ran a minute starts again after 1 s.
        spawn.process(104).lock().unwrap().exit = Some(0);
        sup.tick(t0 + secs(80));
        sup.tick(t0 + secs(81));
        assert_eq!(sup.running().get(&1), Some(&105));
        // Session 2 was never touched.
        assert_eq!(spawn.starts(2), 1);
    }

    #[test]
    fn a_failed_start_is_tried_again_later() {
        let (_list, spawn, sup) = setup();
        *spawn.fail.lock().unwrap() = true;
        let t0 = Instant::now();
        sup.tick(t0);
        assert!(sup.running().is_empty());
        *spawn.fail.lock().unwrap() = false;
        sup.tick(t0 + Duration::from_millis(500));
        assert!(sup.running().is_empty());
        sup.tick(t0 + secs(1));
        assert_eq!(sup.running().len(), 2);
    }

    #[test]
    fn the_helper_of_a_gone_session_is_ended_and_stop_ends_all() {
        let (list, spawn, sup) = setup();
        let t0 = Instant::now();
        sup.tick(t0);
        list.set(&[(1, SessionKind::Console, "ann")]);
        sup.tick(t0 + secs(2));
        assert!(spawn.process(101).lock().unwrap().killed);
        assert_eq!(sup.running(), BTreeMap::from([(1, 100)]));
        // A listing error keeps the helpers.
        *list.0.lock().unwrap() = Err("RPC server unavailable".into());
        sup.tick(t0 + secs(4));
        assert_eq!(sup.running(), BTreeMap::from([(1, 100)]));
        // A new session gets its helper.
        list.set(&[
            (1, SessionKind::Console, "ann"),
            (3, SessionKind::Other, "eve"),
        ]);
        sup.tick(t0 + secs(6));
        assert_eq!(sup.running(), BTreeMap::from([(1, 100), (3, 102)]));
        sup.stop();
        assert!(spawn.process(100).lock().unwrap().killed);
        assert!(spawn.process(102).lock().unwrap().killed);
        sup.tick(t0 + secs(8));
        assert!(sup.running().is_empty());
        assert_eq!(spawn.made.lock().unwrap().len(), 3);
    }

    #[test]
    fn a_kind_or_user_change_is_reported() {
        let (list, _spawn, sup) = setup();
        let t0 = Instant::now();
        list.set(&[(1, SessionKind::SignIn, "")]);
        sup.tick(t0);
        list.set(&[(1, SessionKind::Console, "ann")]);
        let changed = sup.tick(t0 + secs(2));
        assert_eq!(
            changed,
            vec![(
                1,
                Checked {
                    kind: SessionKind::Console,
                    user: "ann".into(),
                    display: DisplayKind::Windows,
                }
            )]
        );
        assert!(sup.tick(t0 + secs(4)).is_empty());
        // The same helper keeps running.
        assert_eq!(sup.running(), BTreeMap::from([(1, 100)]));
    }

    #[test]
    fn the_gate_accepts_only_our_process_for_its_own_session() {
        let (_list, _spawn, sup) = setup();
        sup.tick(Instant::now());
        assert_eq!(
            sup.check("1", &peer(1, 100)).unwrap(),
            Checked {
                kind: SessionKind::Console,
                user: "ann".into(),
                display: DisplayKind::Windows,
            }
        );
        assert_eq!(sup.check("2", &peer(2, 101)).unwrap().user, "bob");
        let refused = [
            // Not a process the agent started.
            ("1", peer(1, 999)),
            // Our helper of session 2 names session 1.
            ("1", peer(2, 101)),
            // Our helper of session 1 names session 2.
            ("2", peer(1, 100)),
            // The helper of session 2 in session 1 (a pid that does not fit the session).
            ("1", peer(1, 101)),
            // Not the plain number the agent passes.
            ("01", peer(1, 100)),
            ("+1", peer(1, 100)),
            ("", peer(1, 100)),
            // A session without a helper.
            ("5", peer(5, 100)),
        ];
        for (os_session, p) in refused {
            assert!(sup.check(os_session, &p).is_err(), "{os_session:?} {p}");
        }
    }

    // ---- The whole path through the hub, with in-memory pipes. ----

    struct Fixture {
        sup: Arc<Supervisor>,
        spawn: FakeSpawn,
        hub: Arc<Hub<WinPeer>>,
        _stop: watch::Sender<()>,
        stopped: watch::Receiver<()>,
    }

    fn fixture() -> Fixture {
        let (_list, spawn, sup) = setup();
        sup.tick(Instant::now());
        let hub = Hub::new(sup.clone());
        let (stop, stopped) = watch::channel(());
        Fixture {
            sup,
            spawn,
            hub,
            _stop: stop,
            stopped,
        }
    }

    impl Fixture {
        /// A client connection from `peer`; the other end goes to the hub.
        fn connect(&self, peer: WinPeer) -> DuplexStream {
            let (ours, theirs) = duplex(1 << 16);
            self.hub.serve(theirs, peer, self.stopped.clone());
            ours
        }

        async fn helper(&self, peer: WinPeer, os_session: &str) -> DuplexStream {
            let mut s = self.connect(peer);
            // The claims are wrong on purpose: the table must show what Windows says.
            let hello = FromHelper::Hello {
                os_session: os_session.into(),
                kind: SessionKind::Other,
                user: "mallory".into(),
            };
            write_body(&mut s, &hello.encode().unwrap(), Limit::PIPE)
                .await
                .unwrap();
            s
        }

        async fn until(&self, n: usize) {
            for _ in 0..500 {
                if self.hub.targets().len() == n {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("targets never reached {n}: {:?}", self.hub.targets());
        }
    }

    /// The agent closed this connection.
    async fn closed(s: &mut DuplexStream) -> bool {
        match tokio::time::timeout(FIRST_BODY_WAIT + secs(1), read_body(s, Limit::PIPE)).await {
            Ok(Ok(None) | Err(_)) => true,
            Ok(Ok(Some(_))) | Err(_) => false,
        }
    }

    #[tokio::test]
    async fn clients_that_are_not_our_helper_are_closed() {
        let f = fixture();
        for (p, os_session) in [
            (peer(1, 999), "1"),
            (peer(2, 101), "1"),
            (peer(1, 100), "2"),
        ] {
            let mut s = f.helper(p, os_session).await;
            assert!(closed(&mut s).await, "{p} {os_session}");
        }
        assert!(f.hub.targets().is_empty());
    }

    #[tokio::test]
    async fn our_helper_is_listed_with_the_os_kind_and_opens_a_stream() {
        let f = fixture();
        let mut control = f.helper(peer(1, 100), "1").await;
        let monitors = FromHelper::Monitors(vec![Monitor {
            id: 7,
            name: "DISPLAY1".into(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            primary: true,
        }]);
        write_body(&mut control, &monitors.encode().unwrap(), Limit::PIPE)
            .await
            .unwrap();
        for _ in 0..500 {
            if f.hub
                .targets()
                .first()
                .is_some_and(|t| !t.monitors.is_empty())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let t = f.hub.targets();
        assert_eq!(
            (t[0].kind, t[0].user.as_str(), t[0].monitors.len()),
            (SessionKind::Console, "ann", 1)
        );
        let opening = tokio::spawn(f.hub.open(t[0].session));
        let body = read_body(&mut control, Limit::PIPE).await.unwrap().unwrap();
        let ToHelper::Open { nonce } = ToHelper::decode(&body).unwrap() else {
            panic!("not Open");
        };
        // A stream with the nonce from another process is refused; ours is taken.
        let mut thief = f.connect(peer(1, 999));
        write_body(
            &mut thief,
            &FromHelper::Stream { nonce }.encode().unwrap(),
            Limit::PIPE,
        )
        .await
        .unwrap();
        assert!(closed(&mut thief).await);
        let mut stream = f.connect(peer(1, 100));
        write_body(
            &mut stream,
            &FromHelper::Stream { nonce }.encode().unwrap(),
            Limit::PIPE,
        )
        .await
        .unwrap();
        let mut agent_end = opening.await.unwrap().unwrap();
        let start = ToHelper::Start {
            session_id: devicemesh_protocol::Uuid::from_u128(9),
            mode: devicemesh_protocol::DesktopMode::View,
            monitor: 7,
        };
        write_body(&mut agent_end, &start.encode(), Limit::PIPE)
            .await
            .unwrap();
        let got = read_body(&mut stream, Limit::PIPE).await.unwrap().unwrap();
        assert_eq!(ToHelper::decode(&got).unwrap(), start);
        write_body(&mut stream, b"frame", Limit::PIPE)
            .await
            .unwrap();
        assert_eq!(
            read_body(&mut agent_end, Limit::PIPE)
                .await
                .unwrap()
                .unwrap(),
            b"frame"
        );
    }

    #[tokio::test]
    async fn a_restarted_helper_is_accepted_and_the_old_pid_is_not() {
        let f = fixture();
        let control = f.helper(peer(1, 100), "1").await;
        f.until(1).await;
        // The helper exits: its pipe closes and its entry goes.
        f.spawn.process(100).lock().unwrap().exit = Some(1);
        drop(control);
        f.until(0).await;
        let now = Instant::now();
        f.sup.tick(now);
        f.sup.tick(now + secs(1));
        assert_eq!(f.sup.running().get(&1), Some(&102));
        let mut old = f.helper(peer(1, 100), "1").await;
        assert!(closed(&mut old).await);
        let _new = f.helper(peer(1, 102), "1").await;
        f.until(1).await;
    }
}
