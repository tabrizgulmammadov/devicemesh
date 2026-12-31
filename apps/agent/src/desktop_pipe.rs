//! The desktop helper pipe on Linux and macOS (ADR 0027, Decisions 2, 3 and 7).
//!
//! The agent listens on a Unix socket. Each helper keeps a control connection: it sends
//! `FromHelper::Hello` with its OS session, the agent checks the client's user id
//! (`peer_cred`) against the OS (`loginctl` on Linux, `who` and `/dev/console` on macOS) and
//! keeps the helper in a table. The session kind and user name in the table come from the OS,
//! not from the helper. To stream, the agent sends `ToHelper::Open` with a random nonce, and the
//! helper connects again and sends `FromHelper::Stream` with that nonce.
//!
//! The parse functions take the command output as text, so they are tested on every OS. The
//! server itself is Unix only.

use devicemesh_protocol::{DisplayKind, MAX_NAME, SessionKind};
use std::sync::Arc;
use std::time::Duration;

/// A new connection must send its first body this soon.
pub const FIRST_BODY_WAIT: Duration = Duration::from_secs(5);
/// After `ToHelper::Open`, the helper must connect its stream this soon.
pub const STREAM_WAIT: Duration = Duration::from_secs(5);
/// Connections that have not passed their first body and check yet. More are closed at once.
pub const MAX_HANDSHAKES: usize = 32;

/// Runs a program with arguments and returns its standard output. Tests give a fake.
pub type Run = Arc<dyn Fn(&str, &[&str]) -> Result<String, String> + Send + Sync>;

/// Where each OS command that the agent runs here may be, in order (audit O5): never a `PATH`
/// lookup. `loginctl` is `/usr/bin` on merged-`/usr` systems (Debian 12, Ubuntu, Fedora, Arch,
/// openSUSE) and `/bin` on older Debian; NixOS has it under `/run/current-system/sw/bin`.
/// macOS has `stat`, `id` and `who` in `/usr/bin`.
pub fn program_candidates(name: &str) -> &'static [&'static str] {
    match name {
        "loginctl" => &[
            "/usr/bin/loginctl",
            "/bin/loginctl",
            "/run/current-system/sw/bin/loginctl",
        ],
        "stat" => &["/usr/bin/stat"],
        "id" => &["/usr/bin/id"],
        "who" => &["/usr/bin/who"],
        _ => &[],
    }
}

/// The first candidate of `name` that `trusted` accepts. `None`: the command is not run.
pub fn pick_program(name: &str, trusted: impl Fn(&str) -> bool) -> Option<&'static str> {
    program_candidates(name)
        .iter()
        .copied()
        .find(|p| trusted(p))
}

/// A regular file owned by root that only root may change.
#[cfg(unix)]
fn root_owned_program(path: &str) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.uid() == 0 && m.mode() & 0o022 == 0)
}

#[cfg(not(unix))]
fn root_owned_program(_path: &str) -> bool {
    false
}

/// Run an OS command (like `shutdown.exe` in ADR 0015) by its absolute path from
/// [`program_candidates`]. Fails when it is not found there or does not exit with 0.
pub fn run_command(program: &str, args: &[&str]) -> Result<String, String> {
    let path = pick_program(program, root_owned_program)
        .ok_or_else(|| format!("{program}: not found in {:?}", program_candidates(program)))?;
    let out = std::process::Command::new(path)
        .args(args)
        .env_clear()
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| format!("{program}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "{program} failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// What the OS says about an accepted helper.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checked {
    pub kind: SessionKind,
    /// Empty for [`SessionKind::SignIn`].
    pub user: String,
    /// The session's display system, for the display report in `Hello` and `status`.
    pub display: DisplayKind,
}

/// The OS check of a control connection (ADR 0027, Decision 3).
pub trait SessionCheck: Send + Sync {
    /// Accept the helper of `os_session` whose process runs as `uid`, or say why not.
    fn check(&self, os_session: &str, uid: u32) -> Result<Checked, String>;

    /// The session to check for a send window of `uid` that names none, or whose own name failed
    /// (a file manager may not pass the session on). None: no other try.
    fn active_session_of(&self, _uid: u32) -> Option<String> {
        None
    }
}

/// A session name the agent passes to a command: letters and digits only, so it is never an
/// option or a special name like `self`.
pub fn valid_session_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 32 && name.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn valid_user_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= MAX_NAME && !name.chars().any(char::is_whitespace)
}

// ---- Linux: logind ----

/// Session ids from `loginctl list-sessions --no-legend`: the first column of each line.
pub fn parse_list_sessions(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|id| valid_session_name(id))
        .map(str::to_owned)
        .collect()
}

/// The properties of one session from `loginctl show-session ID -p ...`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoginSession {
    pub name: String,
    pub user: Option<u32>,
    pub remote: bool,
    pub session_type: String,
    pub active: bool,
    pub class: String,
}

/// Parse `KEY=value` lines of `loginctl show-session`. Unknown keys are skipped.
pub fn parse_show_session(text: &str) -> LoginSession {
    let mut s = LoginSession::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "Name" => s.name = value.to_owned(),
            "User" => s.user = value.parse().ok(),
            "Remote" => s.remote = value == "yes",
            "Type" => s.session_type = value.to_owned(),
            "Active" => s.active = value == "yes",
            "Class" => s.class = value.to_owned(),
            _ => {}
        }
    }
    s
}

/// Accept a logind session for a client running as `uid`: a graphical session (x11 or wayland)
/// of class `user` or `greeter` whose user is `uid`.
pub fn judge_login_session(s: &LoginSession, uid: u32) -> Result<Checked, String> {
    if !matches!(s.session_type.as_str(), "x11" | "wayland") {
        return Err(format!(
            "not a graphical session (type {:?})",
            s.session_type
        ));
    }
    if !matches!(s.class.as_str(), "user" | "greeter") {
        return Err(format!("session class {:?} is not shared", s.class));
    }
    let display = if s.session_type == "x11" {
        DisplayKind::X11
    } else {
        DisplayKind::Wayland
    };
    match s.user {
        Some(user) if user == uid => {}
        Some(user) => return Err(format!("the session is of uid {user}, the client is {uid}")),
        None => return Err("the session has no user".into()),
    }
    if s.class == "greeter" {
        return Ok(Checked {
            kind: SessionKind::SignIn,
            user: String::new(),
            display,
        });
    }
    if !valid_user_name(&s.name) {
        return Err(format!("bad user name {:?}", s.name));
    }
    let kind = if s.remote {
        SessionKind::Remote
    } else if s.active {
        SessionKind::Console
    } else {
        SessionKind::Other
    };
    Ok(Checked {
        kind,
        user: s.name.clone(),
        display,
    })
}

/// The Linux check: the session is listed by logind and belongs to the client's user.
pub struct Loginctl {
    run: Run,
}

impl Loginctl {
    pub fn new(run: Run) -> Self {
        Self { run }
    }
}

impl SessionCheck for Loginctl {
    fn check(&self, os_session: &str, uid: u32) -> Result<Checked, String> {
        if !valid_session_name(os_session) {
            return Err(format!("bad session name {os_session:?}"));
        }
        let list = (self.run)("loginctl", &["list-sessions", "--no-legend"])?;
        if !parse_list_sessions(&list).iter().any(|s| s == os_session) {
            return Err(format!("logind has no session {os_session}"));
        }
        let args = [
            "show-session",
            os_session,
            "-p",
            "User",
            "-p",
            "Remote",
            "-p",
            "Type",
            "-p",
            "Active",
            "-p",
            "Class",
            "-p",
            "Name",
        ];
        let text = (self.run)("loginctl", &args)?;
        judge_login_session(&parse_show_session(&text), uid)
    }

    /// The first session of `uid` that passes [`SessionCheck::check`] as a local, active,
    /// graphical session.
    fn active_session_of(&self, uid: u32) -> Option<String> {
        let list = (self.run)("loginctl", &["list-sessions", "--no-legend"]).ok()?;
        parse_list_sessions(&list).into_iter().find(|s| {
            self.check(s, uid)
                .is_ok_and(|c| c.kind == SessionKind::Console)
        })
    }
}

// ---- macOS ----

/// User names from `who`: the first column of each line.
pub fn parse_who(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_owned)
        .collect()
}

/// A user id printed alone on a line, as `stat -f %u /dev/console` prints it.
pub fn parse_uid(text: &str) -> Option<u32> {
    text.trim().parse().ok()
}

/// A user name printed alone on a line, as `id -un UID` prints it.
pub fn parse_user_name(text: &str) -> Option<String> {
    let name = text.trim();
    valid_user_name(name).then(|| name.to_owned())
}

/// Accept a macOS client running as `uid`: root is the sign-in window helper, the owner of
/// `/dev/console` is on the screen, another user must be signed in (`who`).
pub fn judge_mac(
    uid: u32,
    console_uid: Option<u32>,
    name: Option<&str>,
    signed_in: &[String],
) -> Result<Checked, String> {
    if uid == 0 {
        return Ok(Checked {
            kind: SessionKind::SignIn,
            user: String::new(),
            display: DisplayKind::Macos,
        });
    }
    let Some(name) = name else {
        return Err(format!("no user name for uid {uid}"));
    };
    let kind = if console_uid == Some(uid) {
        SessionKind::Console
    } else if signed_in.iter().any(|n| n == name) {
        SessionKind::Other
    } else {
        return Err(format!("{name} (uid {uid}) is not signed in"));
    };
    Ok(Checked {
        kind,
        user: name.to_owned(),
        display: DisplayKind::Macos,
    })
}

/// The macOS check. The helper's `os_session` is only checked for its form: macOS gives no
/// command that maps a session id to a user.
pub struct MacUsers {
    run: Run,
}

impl MacUsers {
    pub fn new(run: Run) -> Self {
        Self { run }
    }
}

impl SessionCheck for MacUsers {
    fn check(&self, os_session: &str, uid: u32) -> Result<Checked, String> {
        if !valid_session_name(os_session) {
            return Err(format!("bad session name {os_session:?}"));
        }
        if uid == 0 {
            return judge_mac(0, None, None, &[]);
        }
        let console = parse_uid(&(self.run)("stat", &["-f", "%u", "/dev/console"])?);
        let name = parse_user_name(&(self.run)("id", &["-un", &uid.to_string()])?);
        let who = parse_who(&(self.run)("who", &[])?);
        judge_mac(uid, console, name.as_deref(), &who)
    }
}

#[cfg(unix)]
pub use server::{PipeServer, Uid, bind_or_retry, default_check, default_path};

/// A failed bind of the helper socket is tried again this often...
#[cfg(unix)]
pub const BIND_RETRY: Duration = Duration::from_secs(2);
/// ...until this long after the first try. At boot the agent can start before its socket
/// folder exists: macOS empties `/var/run` and the LaunchDaemon `devicemesh.rundir` makes
/// `/var/run/devicemesh` again, at the same time as the agent starts.
#[cfg(unix)]
pub const BIND_WAIT: Duration = Duration::from_secs(60);

/// The helpers for the session relay when `remote_desktop` is on: the pipe server on Linux and
/// macOS. When the socket cannot be made yet, it is tried again for [`BIND_WAIT`]; until then,
/// and after a final error, the relay has no helper and a viewer gets `HelperGone`.
#[cfg(unix)]
pub fn start(
    enabled: bool,
    send: crate::send::SendSink,
) -> Option<Arc<dyn crate::desktop::Helpers>> {
    if !enabled {
        return None;
    }
    if tokio::runtime::Handle::try_current().is_err() {
        devicemesh_store::log_line!("Desktop helper socket not started: no async runtime");
        return None;
    }
    Some(bind_or_retry(
        default_path(),
        default_check(),
        BIND_RETRY,
        BIND_WAIT,
        Some(send),
    ))
}

/// Windows: the named pipe and the helpers the agent starts (ADR 0027, Decisions 2 and 4).
#[cfg(windows)]
pub fn start(
    enabled: bool,
    send: crate::send::SendSink,
) -> Option<Arc<dyn crate::desktop::Helpers>> {
    crate::desktop_win::start(enabled, send)
}

#[cfg(not(any(unix, windows)))]
pub fn start(
    _enabled: bool,
    _send: crate::send::SendSink,
) -> Option<Arc<dyn crate::desktop::Helpers>> {
    None
}

#[cfg(unix)]
mod server {
    use super::*;
    use crate::desktop::{HelperFuture, Helpers};
    use crate::desktop_hub::{Gate, Hub};
    use devicemesh_protocol::{DisplaySession, Target};
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    use std::path::Path;
    use std::sync::OnceLock;
    use tokio::net::UnixListener;
    use tokio::sync::watch;

    /// The socket path of ADR 0027, Decision 3.
    pub fn default_path() -> &'static Path {
        if cfg!(target_os = "macos") {
            Path::new("/var/run/devicemesh/desktop.sock")
        } else {
            Path::new("/run/devicemesh/desktop.sock")
        }
    }

    /// The OS check of this OS, with real commands.
    pub fn default_check() -> Arc<dyn SessionCheck> {
        let run: Run = Arc::new(run_command);
        if cfg!(target_os = "macos") {
            Arc::new(MacUsers::new(run))
        } else {
            Arc::new(Loginctl::new(run))
        }
    }

    /// A socket client's user id (`peer_cred`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Uid(pub u32);

    impl std::fmt::Display for Uid {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "uid {}", self.0)
        }
    }

    struct ByUid(Arc<dyn SessionCheck>);

    impl Gate<Uid> for ByUid {
        fn check(&self, os_session: &str, peer: &Uid) -> Result<Checked, String> {
            self.0.check(os_session, peer.0)
        }

        fn fallback_session(&self, peer: &Uid) -> Option<String> {
            self.0.active_session_of(peer.0)
        }
    }

    /// The pipe server. Dropping it stops accepting and closes every helper connection.
    pub struct PipeServer {
        hub: Arc<Hub<Uid>>,
        /// Its tasks end when this sender is dropped.
        _stop: watch::Sender<()>,
    }

    impl PipeServer {
        /// Listen on `path`: make its directory (0755), remove a stale socket, make the socket
        /// (0666, so the OS check is the gate). Needs a tokio runtime.
        pub fn bind(
            path: &Path,
            check: Arc<dyn SessionCheck>,
            send: Option<crate::send::SendSink>,
        ) -> std::io::Result<Self> {
            let dir = path
                .parent()
                .ok_or_else(|| std::io::Error::other("socket path has no directory"))?;
            std::fs::create_dir_all(dir)?;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755))?;
            match std::fs::symlink_metadata(path) {
                Ok(m) if m.file_type().is_socket() => std::fs::remove_file(path)?,
                Ok(_) => {
                    return Err(std::io::Error::other(format!(
                        "{} exists and is not a socket",
                        path.display()
                    )));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            let listener = UnixListener::bind(path)?;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666))?;
            let hub = Hub::with_send(Arc::new(ByUid(check)), send);
            let (stop, stopped) = watch::channel(());
            tokio::spawn(accept(listener, hub.clone(), stopped));
            Ok(Self { hub, _stop: stop })
        }
    }

    impl Helpers for PipeServer {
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

        fn files(&self, session: u32) -> bool {
            self.hub.files(session)
        }

        fn receive(&self, session: u32) -> HelperFuture {
            self.hub.receive(session)
        }
    }

    /// Bind `path` now; if that fails, log once and try again every `every` in the background
    /// until `wait` has passed. The helpers are empty until a bind succeeds. Needs a tokio
    /// runtime.
    pub fn bind_or_retry(
        path: &Path,
        check: Arc<dyn SessionCheck>,
        every: Duration,
        wait: Duration,
        send: Option<crate::send::SendSink>,
    ) -> Arc<dyn Helpers> {
        let first = match PipeServer::bind(path, check.clone(), send.clone()) {
            Ok(server) => return Arc::new(server),
            Err(e) => e,
        };
        devicemesh_store::log_line!(
            "Desktop helper socket {}: {first}; trying again every {} s for {} s",
            path.display(),
            every.as_secs(),
            wait.as_secs()
        );
        let late = Arc::new(LateServer(OnceLock::new()));
        let cell = Arc::downgrade(&late);
        let path = path.to_path_buf();
        tokio::spawn(async move {
            let started = tokio::time::Instant::now();
            loop {
                tokio::time::sleep(every).await;
                // The agent dropped the helpers: nothing to bind for.
                let Some(late) = cell.upgrade() else { return };
                match PipeServer::bind(&path, check.clone(), send.clone()) {
                    Ok(server) => {
                        devicemesh_store::log_line!(
                            "Desktop helper socket {}: ready",
                            path.display()
                        );
                        let _ = late.0.set(server);
                        return;
                    }
                    Err(e) if started.elapsed() >= wait => {
                        devicemesh_store::log_line!(
                            "Desktop helper socket {}: {e}; not tried again",
                            path.display()
                        );
                        return;
                    }
                    Err(_) => {}
                }
            }
        });
        late
    }

    /// The pipe server once a late bind succeeds; no helpers before that.
    struct LateServer(OnceLock<PipeServer>);

    impl Helpers for LateServer {
        fn targets(&self) -> Vec<Target> {
            self.0.get().map(PipeServer::targets).unwrap_or_default()
        }

        fn displays(&self) -> Vec<DisplaySession> {
            self.0.get().map(PipeServer::displays).unwrap_or_default()
        }

        fn video(&self, session: u32) -> bool {
            self.0.get().is_some_and(|s| s.video(session))
        }

        fn text(&self, session: u32) -> bool {
            self.0.get().is_some_and(|s| s.text(session))
        }

        fn open(&self, session: u32) -> HelperFuture {
            match self.0.get() {
                Some(server) => server.open(session),
                None => Box::pin(async { None }),
            }
        }

        fn files(&self, session: u32) -> bool {
            self.0.get().is_some_and(|s| s.files(session))
        }

        fn receive(&self, session: u32) -> HelperFuture {
            match self.0.get() {
                Some(server) => server.receive(session),
                None => Box::pin(async { None }),
            }
        }
    }

    async fn accept(listener: UnixListener, hub: Arc<Hub<Uid>>, mut stopped: watch::Receiver<()>) {
        loop {
            let stream = tokio::select! {
                _ = stopped.changed() => return,
                r = listener.accept() => match r {
                    Ok((stream, _)) => stream,
                    Err(e) => {
                        devicemesh_store::log_line!("Desktop helper socket: {e}");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                },
            };
            match stream.peer_cred() {
                Ok(cred) => hub.serve(stream, Uid(cred.uid()), stopped.clone()),
                Err(e) => {
                    devicemesh_store::log_line!("Desktop helper socket: no peer credentials: {e}")
                }
            }
        }
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    mod tests {
        use super::*;
        use devicemesh_framing::{Limit, read_body, write_body};
        use devicemesh_protocol::{FromHelper, Monitor, ToHelper, Uuid};
        use std::path::PathBuf;
        use tokio::net::UnixStream;

        /// The uid of this test process, from a socket pair.
        fn my_uid() -> u32 {
            let (a, _b) = UnixStream::pair().unwrap();
            a.peer_cred().unwrap().uid()
        }

        /// A fake logind: session 2 is the console of this process's user, 3 is a remote
        /// session of the same user, 7 is another user's, 9 is a text console.
        fn fake_loginctl(uid: u32) -> Arc<dyn SessionCheck> {
            let run: Run = Arc::new(move |program, args| {
                assert_eq!(program, "loginctl");
                match args {
                    ["list-sessions", "--no-legend"] => Ok(format!(
                        "      2 {uid} alice seat0 tty2 active no  -\n\
                         \x20     3 {uid} alice -     -    active yes -\n\
                         \x20     7 4242 bob   -     -    active no  -\n\
                         \x20     9 {uid} alice seat0 tty3 online no -\n"
                    )),
                    ["show-session", id, ..] => Ok(match *id {
                        "2" => format!(
                            "Name=alice\nUser={uid}\nRemote=no\nType=wayland\nClass=user\nActive=yes\n"
                        ),
                        "3" => format!(
                            "Name=alice\nUser={uid}\nRemote=yes\nType=x11\nClass=user\nActive=yes\n"
                        ),
                        "7" => "Name=bob\nUser=4242\nRemote=no\nType=x11\nClass=user\nActive=yes\n"
                            .into(),
                        _ => format!(
                            "Name=alice\nUser={uid}\nRemote=no\nType=tty\nClass=user\nActive=no\n"
                        ),
                    }),
                    _ => Err("unexpected command".into()),
                }
            });
            Arc::new(Loginctl::new(run))
        }

        struct Fixture {
            server: Arc<PipeServer>,
            path: PathBuf,
            dir: PathBuf,
        }

        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.dir);
            }
        }

        fn fixture() -> Fixture {
            // Not temp_dir(): on macOS it is a long path under /var/folders, and a
            // socket path must fit in sun_path (104 bytes there).
            let id = Uuid::new_v4().simple().to_string();
            let dir = std::path::Path::new("/tmp").join(format!("dmp-{}", &id[..12]));
            let path = dir.join("run").join("desktop.sock");
            let server = Arc::new(PipeServer::bind(&path, fake_loginctl(my_uid()), None).unwrap());
            Fixture { server, path, dir }
        }

        async fn send(stream: &mut UnixStream, msg: FromHelper) {
            write_body(stream, &msg.encode().unwrap(), Limit::PIPE)
                .await
                .unwrap();
        }

        fn hello(os_session: &str) -> FromHelper {
            // The claims are wrong on purpose: the table must show what logind says.
            FromHelper::Hello {
                os_session: os_session.into(),
                kind: SessionKind::Other,
                user: "mallory".into(),
            }
        }

        fn monitor(id: u32, primary: bool) -> Monitor {
            Monitor {
                id,
                name: format!("DP-{id}"),
                x: i32::try_from(id).unwrap() * 1920,
                y: 0,
                width: 1920,
                height: 1080,
                primary,
            }
        }

        async fn helper(path: &Path, os_session: &str) -> UnixStream {
            let mut s = UnixStream::connect(path).await.unwrap();
            send(&mut s, hello(os_session)).await;
            s
        }

        /// Wait until `targets()` meets `ok`, at most 5 s.
        async fn until(server: &PipeServer, ok: impl Fn(&[Target]) -> bool) -> Vec<Target> {
            for _ in 0..500 {
                let t = server.targets();
                if ok(&t) {
                    return t;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("targets never matched: {:?}", server.targets());
        }

        /// The agent closed this connection.
        async fn closed(s: &mut UnixStream) -> bool {
            match tokio::time::timeout(Duration::from_secs(5), read_body(s, Limit::PIPE)).await {
                Ok(Ok(None) | Err(_)) => true,
                Ok(Ok(Some(_))) | Err(_) => false,
            }
        }

        #[tokio::test]
        async fn bind_makes_the_modes_and_replaces_a_stale_socket() {
            let f = fixture();
            let dir_mode = std::fs::metadata(f.path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode();
            let sock_mode = std::fs::metadata(&f.path).unwrap().permissions().mode();
            assert_eq!(dir_mode & 0o777, 0o755);
            assert_eq!(sock_mode & 0o777, 0o666);
            // A second server (an agent restart) removes the stale socket file and listens.
            let again = PipeServer::bind(&f.path, fake_loginctl(my_uid()), None).unwrap();
            let mut s = helper(&f.path, "2").await;
            send(&mut s, FromHelper::Monitors(vec![monitor(1, true)])).await;
            until(&again, |t| t.len() == 1).await;
            // A plain file in the way is not removed.
            let file = f.dir.join("run").join("file.sock");
            std::fs::write(&file, b"x").unwrap();
            assert!(PipeServer::bind(&file, fake_loginctl(my_uid()), None).is_err());
            assert!(file.exists());
        }

        #[tokio::test]
        async fn a_socket_folder_that_comes_later_is_bound_by_the_retry() {
            let id = Uuid::new_v4().simple().to_string();
            let dir = Path::new("/tmp").join(format!("dmr-{}", &id[..12]));
            std::fs::create_dir(&dir).unwrap();
            // A file where the socket folder's parent should be: the folder cannot be made.
            let blocker = dir.join("var");
            std::fs::write(&blocker, b"x").unwrap();
            let path = blocker.join("run").join("desktop.sock");
            let helpers = bind_or_retry(
                &path,
                fake_loginctl(my_uid()),
                Duration::from_millis(20),
                Duration::from_secs(5),
                None,
            );
            assert!(helpers.targets().is_empty());
            assert!(helpers.open(2).await.is_none());
            // The folder appears (the LaunchDaemon ran): the next try listens.
            tokio::time::sleep(Duration::from_millis(50)).await;
            std::fs::remove_file(&blocker).unwrap();
            std::fs::create_dir(&blocker).unwrap();
            let mut s = None;
            for _ in 0..250 {
                if let Ok(c) = UnixStream::connect(&path).await {
                    s = Some(c);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            let mut s = s.expect("the retry never bound the socket");
            send(&mut s, hello("2")).await;
            send(&mut s, FromHelper::Monitors(vec![monitor(1, true)])).await;
            let mut listed = false;
            for _ in 0..250 {
                if helpers.targets().len() == 1 {
                    listed = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(listed, "the late server never listed the helper");
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[tokio::test]
        async fn the_retry_ends_after_the_wait() {
            let id = Uuid::new_v4().simple().to_string();
            let dir = Path::new("/tmp").join(format!("dmr-{}", &id[..12]));
            std::fs::create_dir(&dir).unwrap();
            let blocker = dir.join("var");
            std::fs::write(&blocker, b"x").unwrap();
            let path = blocker.join("run").join("desktop.sock");
            let helpers = bind_or_retry(
                &path,
                fake_loginctl(my_uid()),
                Duration::from_millis(10),
                Duration::from_millis(50),
                None,
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
            // Too late: the folder appears after the wait, and nothing binds any more.
            std::fs::remove_file(&blocker).unwrap();
            std::fs::create_dir(&blocker).unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert!(!path.exists());
            assert!(helpers.targets().is_empty());
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[tokio::test]
        async fn a_checked_helper_is_listed_with_the_os_kind_and_its_monitors() {
            let f = fixture();
            let mut console = helper(&f.path, "2").await;
            send(
                &mut console,
                FromHelper::Monitors(vec![monitor(1, true), monitor(2, false)]),
            )
            .await;
            let t = until(&f.server, |t| t.len() == 1 && t[0].monitors.len() == 2).await;
            assert_eq!(t[0].kind, SessionKind::Console);
            assert_eq!(t[0].user, "alice");
            assert_eq!(t[0].session, 1);
            let _remote = helper(&f.path, "3").await;
            let t = until(&f.server, |t| t.len() == 2).await;
            assert_eq!(t[1].kind, SessionKind::Remote);
            assert_eq!(t[1].session, 2);
            assert!(t[1].monitors.is_empty());
            // New monitors replace the old list.
            send(&mut console, FromHelper::Monitors(vec![monitor(3, true)])).await;
            until(&f.server, |t| t[0].monitors == vec![monitor(3, true)]).await;
        }

        #[tokio::test]
        async fn open_gets_the_stream_with_the_nonce_and_bodies_pass_both_ways() {
            let f = fixture();
            let mut control = helper(&f.path, "2").await;
            let t = until(&f.server, |t| t.len() == 1).await;
            let opening = tokio::spawn(f.server.open(t[0].session));
            let body = read_body(&mut control, Limit::PIPE).await.unwrap().unwrap();
            let ToHelper::Open { nonce } = ToHelper::decode(&body).unwrap() else {
                panic!("not Open");
            };
            // A stream with another nonce is closed, and the real one still gets through.
            let mut wrong = UnixStream::connect(&f.path).await.unwrap();
            send(&mut wrong, FromHelper::Stream { nonce: nonce ^ 1 }).await;
            assert!(closed(&mut wrong).await);
            let mut stream = UnixStream::connect(&f.path).await.unwrap();
            send(&mut stream, FromHelper::Stream { nonce }).await;
            let mut agent_end = opening.await.unwrap().expect("a stream");
            let start = ToHelper::Start {
                session_id: Uuid::from_u128(5),
                mode: devicemesh_protocol::DesktopMode::Control,
                monitor: 1,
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
            // The nonce is used up.
            let mut late = UnixStream::connect(&f.path).await.unwrap();
            send(&mut late, FromHelper::Stream { nonce }).await;
            assert!(closed(&mut late).await);
        }

        #[tokio::test]
        async fn open_without_an_answer_gives_none() {
            let f = fixture();
            let mut control = helper(&f.path, "2").await;
            let t = until(&f.server, |t| t.len() == 1).await;
            assert!(f.server.open(t[0].session + 100).await.is_none());
            // The helper reads Open but never connects its stream.
            let opening = tokio::spawn(f.server.open(t[0].session));
            assert!(
                read_body(&mut control, Limit::PIPE)
                    .await
                    .unwrap()
                    .is_some()
            );
            assert!(opening.await.unwrap().is_none());
            assert_eq!(f.server.hub.waiting_count(), 0);
        }

        #[tokio::test]
        async fn helpers_of_another_users_session_or_a_text_session_are_refused() {
            let f = fixture();
            for os_session in ["7", "9", "42", "self", "-h"] {
                let mut s = helper(&f.path, os_session).await;
                assert!(closed(&mut s).await, "{os_session}");
            }
            assert!(f.server.targets().is_empty());
        }

        #[tokio::test]
        async fn a_second_helper_for_a_live_session_is_refused() {
            let f = fixture();
            let first = helper(&f.path, "2").await;
            until(&f.server, |t| t.len() == 1).await;
            let mut second = helper(&f.path, "2").await;
            assert!(closed(&mut second).await);
            let t = f.server.targets();
            assert_eq!(t.len(), 1);
            assert_eq!(t[0].session, 1);
            // Once the first is gone, a new helper for the session is accepted with a new number.
            drop(first);
            until(&f.server, <[Target]>::is_empty).await;
            let _third = helper(&f.path, "2").await;
            let t = until(&f.server, |t| t.len() == 1).await;
            assert_eq!(t[0].session, 2);
        }

        #[tokio::test]
        async fn closing_the_control_connection_removes_the_target() {
            let f = fixture();
            let console = helper(&f.path, "2").await;
            let _remote = helper(&f.path, "3").await;
            until(&f.server, |t| t.len() == 2).await;
            drop(console);
            let t = until(&f.server, |t| t.len() == 1).await;
            assert_eq!(t[0].kind, SessionKind::Remote);
        }

        #[tokio::test]
        async fn a_bad_first_body_is_closed() {
            let f = fixture();
            let mut monitors = UnixStream::connect(&f.path).await.unwrap();
            send(&mut monitors, FromHelper::Monitors(vec![monitor(1, true)])).await;
            assert!(closed(&mut monitors).await);
            let mut junk = UnixStream::connect(&f.path).await.unwrap();
            write_body(&mut junk, &[0xff, 1, 2, 3], Limit::PIPE)
                .await
                .unwrap();
            assert!(closed(&mut junk).await);
            let mut huge = UnixStream::connect(&f.path).await.unwrap();
            tokio::io::AsyncWriteExt::write_all(&mut huge, &u32::MAX.to_be_bytes())
                .await
                .unwrap();
            assert!(closed(&mut huge).await);
            // A second Hello on a control connection closes it too.
            let mut twice = helper(&f.path, "2").await;
            until(&f.server, |t| t.len() == 1).await;
            send(&mut twice, hello("2")).await;
            assert!(closed(&mut twice).await);
            until(&f.server, <[Target]>::is_empty).await;
        }

        #[tokio::test]
        async fn the_relay_default_opens_the_console_session() {
            let f = fixture();
            let screen = |id| {
                FromHelper::Monitors(vec![Monitor {
                    id,
                    name: "M".into(),
                    x: 0,
                    y: 0,
                    width: 800,
                    height: 600,
                    primary: true,
                }])
            };
            let mut remote = helper(&f.path, "3").await;
            send(&mut remote, screen(1)).await;
            until(&f.server, |t| t.len() == 1 && !t[0].monitors.is_empty()).await;
            let mut console = helper(&f.path, "2").await;
            send(&mut console, screen(2)).await;
            let targets = until(&f.server, |t| {
                t.len() == 2 && t.iter().all(|x| !x.monitors.is_empty())
            })
            .await;
            let (session, monitor) = crate::desktop::default_target(&targets).unwrap();
            assert_eq!(monitor, 2);
            let opening = tokio::spawn(f.server.open(session));
            let body = read_body(&mut console, Limit::PIPE).await.unwrap().unwrap();
            let ToHelper::Open { nonce } = ToHelper::decode(&body).unwrap() else {
                panic!("not Open");
            };
            let mut stream = UnixStream::connect(&f.path).await.unwrap();
            send(&mut stream, FromHelper::Stream { nonce }).await;
            assert!(opening.await.unwrap().is_some());
            // The remote helper got nothing.
            assert!(
                tokio::time::timeout(
                    Duration::from_millis(200),
                    read_body(&mut remote, Limit::PIPE)
                )
                .await
                .is_err()
            );
        }

        #[tokio::test]
        async fn dropping_the_server_closes_the_helpers() {
            let f = fixture();
            let mut control = helper(&f.path, "2").await;
            until(&f.server, |t| t.len() == 1).await;
            let Fixture { server, .. } = &f;
            assert_eq!(Arc::strong_count(server), 1);
            let path = f.path.clone();
            drop(f);
            assert!(closed(&mut control).await);
            assert!(UnixStream::connect(&path).await.is_err());
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    /// Audit O5: commands come from fixed absolute paths, never from `PATH`.
    #[test]
    fn commands_run_from_fixed_absolute_paths_only() {
        for name in ["loginctl", "stat", "id", "who"] {
            let all = program_candidates(name);
            assert!(!all.is_empty(), "{name}");
            assert!(all.iter().all(|p| p.starts_with('/') && p.ends_with(name)));
        }
        assert!(program_candidates("sh").is_empty());
        assert_eq!(pick_program("sh", |_| true), None);
        // The first trusted candidate wins; none trusted: nothing runs.
        assert_eq!(
            pick_program("loginctl", |_| true),
            Some("/usr/bin/loginctl")
        );
        assert_eq!(
            pick_program("loginctl", |p| p == "/bin/loginctl"),
            Some("/bin/loginctl")
        );
        assert_eq!(pick_program("loginctl", |_| false), None);
        assert!(run_command("definitely-not-a-devicemesh-tool", &[]).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_program_must_be_roots_and_not_writable_by_others() {
        // On every Unix test host `/usr/bin/id` or `/bin/sh` is root's and 0755.
        assert!(root_owned_program("/bin/sh") || root_owned_program("/usr/bin/id"));
        assert!(!root_owned_program("/nonexistent/loginctl"));
        assert!(!root_owned_program("/tmp"));
        let dir = std::env::temp_dir().join(format!("dm-o5-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mine = dir.join("loginctl");
        std::fs::write(&mine, "#!/bin/sh\n").unwrap();
        let owned_by_root = {
            use std::os::unix::fs::MetadataExt;
            std::fs::metadata(&mine).unwrap().uid() == 0
        };
        if owned_by_root {
            // Root in CI: a group-writable file is still refused.
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&mine, std::fs::Permissions::from_mode(0o775)).unwrap();
        }
        assert!(!root_owned_program(mine.to_str().unwrap()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `loginctl list-sessions --no-legend` of systemd 256 (with STATE, IDLE columns).
    const LIST_256: &str = "      2 1000 tabriz seat0 tty2 active no  -
     c1  120 gdm    seat0 tty1 active no  -
     14 1001 bob    -     -    active no  -
";
    /// The same command on systemd 249 (Ubuntu 22.04).
    const LIST_249: &str = "         2 1000 tabriz seat0
        c1  120 gdm    seat0
";

    #[test]
    fn loginctl_list_sessions_gives_the_first_column() {
        assert_eq!(parse_list_sessions(LIST_256), ["2", "c1", "14"]);
        assert_eq!(parse_list_sessions(LIST_249), ["2", "c1"]);
        assert!(parse_list_sessions("").is_empty());
        assert!(parse_list_sessions("\n  \n").is_empty());
        assert!(parse_list_sessions("-h x\nself 1000\n").len() == 1);
    }

    #[test]
    fn loginctl_show_session_parses_and_judges() {
        let text =
            "Name=tabriz\nUser=1000\nRemote=no\nType=wayland\nClass=user\nActive=yes\nId=2\n";
        let s = parse_show_session(text);
        assert_eq!(
            s,
            LoginSession {
                name: "tabriz".into(),
                user: Some(1000),
                remote: false,
                session_type: "wayland".into(),
                active: true,
                class: "user".into(),
            }
        );
        let console = judge_login_session(&s, 1000).unwrap();
        assert_eq!(console.kind, SessionKind::Console);
        assert_eq!(console.user, "tabriz");
        assert!(judge_login_session(&s, 1001).is_err());

        let remote = LoginSession {
            remote: true,
            session_type: "x11".into(),
            ..s.clone()
        };
        assert_eq!(
            judge_login_session(&remote, 1000).unwrap().kind,
            SessionKind::Remote
        );
        let other = LoginSession {
            active: false,
            ..s.clone()
        };
        assert_eq!(
            judge_login_session(&other, 1000).unwrap().kind,
            SessionKind::Other
        );
        let greeter = parse_show_session(
            "Name=gdm\nUser=120\nRemote=no\nType=wayland\nClass=greeter\nActive=yes\n",
        );
        assert_eq!(
            judge_login_session(&greeter, 120).unwrap(),
            Checked {
                kind: SessionKind::SignIn,
                user: String::new(),
                display: DisplayKind::Wayland,
            }
        );
        for bad in [
            LoginSession {
                session_type: "tty".into(),
                ..s.clone()
            },
            LoginSession {
                class: "background".into(),
                ..s.clone()
            },
            LoginSession {
                user: None,
                ..s.clone()
            },
            LoginSession {
                name: String::new(),
                ..s.clone()
            },
        ] {
            assert!(judge_login_session(&bad, 1000).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn session_names_are_plain() {
        assert!(valid_session_name("2"));
        assert!(valid_session_name("c1"));
        for bad in ["", "-h", "1 2", "a/b", &"9".repeat(33)] {
            assert!(!valid_session_name(bad), "{bad}");
        }
    }

    #[test]
    fn loginctl_check_runs_list_then_show() {
        let run: Run = Arc::new(|_, args| match args {
            ["list-sessions", "--no-legend"] => Ok(LIST_256.into()),
            ["show-session", "2", rest @ ..] => {
                assert!(rest.contains(&"Name") && rest.contains(&"Class"));
                Ok("Name=tabriz\nUser=1000\nRemote=no\nType=x11\nClass=user\nActive=yes\n".into())
            }
            _ => Err(format!("unexpected {args:?}")),
        });
        let check = Loginctl::new(run);
        assert_eq!(check.check("2", 1000).unwrap().kind, SessionKind::Console);
        assert!(check.check("3", 1000).unwrap_err().contains("no session"));
        assert!(check.check("self", 1000).is_err());
    }

    #[test]
    fn loginctl_finds_the_session_a_user_is_at_for_a_send_window() {
        let run: Run = Arc::new(|_, args| match args {
            ["list-sessions", "--no-legend"] => {
                Ok("5 1000 tabriz - pts/1\n2 1000 tabriz seat0 tty2\n".into())
            }
            ["show-session", "5", ..] => {
                Ok("Name=tabriz\nUser=1000\nRemote=yes\nType=x11\nClass=user\nActive=yes\n".into())
            }
            ["show-session", "2", ..] => Ok(
                "Name=tabriz\nUser=1000\nRemote=no\nType=wayland\nClass=user\nActive=yes\n".into(),
            ),
            _ => Err(format!("unexpected {args:?}")),
        });
        let check = Loginctl::new(run);
        // Not the remote one: the one at the screen.
        assert_eq!(check.active_session_of(1000).as_deref(), Some("2"));
        assert_eq!(check.active_session_of(4242), None);
        let broken = Loginctl::new(Arc::new(|_, _| Err("no loginctl".into())));
        assert_eq!(broken.active_session_of(1000), None);
    }

    const WHO: &str = "tabriz   console  Dec 14 09:12
tabriz   ttys000  Dec 14 09:13
bob      ttys001  Dec 14 10:02 \t(192.168.1.5)
";

    #[test]
    fn who_stat_and_id_output_parse() {
        assert_eq!(parse_who(WHO), ["tabriz", "tabriz", "bob"]);
        assert!(parse_who("").is_empty());
        assert_eq!(parse_uid("501\n"), Some(501));
        assert_eq!(parse_uid("root\n"), None);
        assert_eq!(parse_user_name("tabriz\n").as_deref(), Some("tabriz"));
        assert_eq!(parse_user_name("\n"), None);
    }

    #[test]
    fn the_logind_type_gives_the_display_system() {
        let x11 = parse_show_session(
            "Name=ann\nUser=1000\nRemote=no\nType=x11\nClass=user\nActive=yes\n",
        );
        assert_eq!(
            judge_login_session(&x11, 1000).unwrap().display,
            DisplayKind::X11
        );
        let wayland = LoginSession {
            session_type: "wayland".into(),
            ..x11
        };
        assert_eq!(
            judge_login_session(&wayland, 1000).unwrap().display,
            DisplayKind::Wayland
        );
        assert_eq!(
            judge_mac(0, None, None, &[]).unwrap().display,
            DisplayKind::Macos
        );
    }

    #[test]
    fn mac_users_are_judged_by_console_and_who() {
        let who = parse_who(WHO);
        assert_eq!(
            judge_mac(501, Some(501), Some("tabriz"), &who).unwrap(),
            Checked {
                kind: SessionKind::Console,
                user: "tabriz".into(),
                display: DisplayKind::Macos,
            }
        );
        assert_eq!(
            judge_mac(502, Some(501), Some("bob"), &who).unwrap().kind,
            SessionKind::Other
        );
        assert_eq!(
            judge_mac(0, Some(0), None, &[]).unwrap().kind,
            SessionKind::SignIn
        );
        assert!(judge_mac(503, Some(501), Some("eve"), &who).is_err());
        assert!(judge_mac(503, Some(501), None, &who).is_err());
    }

    #[test]
    fn mac_check_runs_stat_id_and_who() {
        let run: Run = Arc::new(|program, args| match (program, args) {
            ("stat", ["-f", "%u", "/dev/console"]) => Ok("501\n".into()),
            ("id", ["-un", "501"]) => Ok("tabriz\n".into()),
            ("id", ["-un", "502"]) => Ok("bob\n".into()),
            ("id", ["-un", _]) => Ok("eve\n".into()),
            ("who", []) => Ok(WHO.into()),
            _ => Err(format!("unexpected {program} {args:?}")),
        });
        let check = MacUsers::new(run);
        assert_eq!(check.check("100", 501).unwrap().kind, SessionKind::Console);
        assert_eq!(check.check("101", 502).unwrap().kind, SessionKind::Other);
        assert_eq!(check.check("102", 0).unwrap().kind, SessionKind::SignIn);
        assert!(check.check("103", 503).is_err());
        assert!(check.check("-x", 501).is_err());
    }
}
