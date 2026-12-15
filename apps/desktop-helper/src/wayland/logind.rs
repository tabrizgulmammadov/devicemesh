//! logind's `LockedHint` of this session over D-Bus, for the lock rule of the Wayland program
//! ([`crate::wayland_consent::SessionLock`], ADR 0028 Decision 6).
//!
//! The stream loop checks the lock before every capture and input event, so the value is read on
//! a thread of its own every [`POLL`] and the check only takes the latest read. The first read is
//! waited for (at most [`FIRST_READ`]) when a stream starts, so that an `ask` stream on a locked
//! session ends before the dialog. A value that cannot be read counts as locked (the consent
//! rules decide what that means).
//!
//! The session is logind's `GetSession(XDG_SESSION_ID)`, the session the helper names in its
//! `Hello`; without `XDG_SESSION_ID`, logind's `auto` session of the caller.

use crate::wayland_consent::LockedHint;
use ashpd::zbus;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use tokio::sync::oneshot;

/// Time between two reads.
pub const POLL: Duration = Duration::from_millis(500);
/// Longest wait for the first read when a stream starts.
pub const FIRST_READ: Duration = Duration::from_secs(2);

type Latest = Arc<Mutex<Result<bool, String>>>;

/// Reads `LockedHint` on its own thread until dropped.
pub struct Logind {
    latest: Latest,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Logind {
    /// Start reading the session `id` (`None`: logind's `auto` session) and wait for the first
    /// read, at most [`FIRST_READ`].
    pub fn start(id: Option<String>) -> Self {
        let latest: Latest = Arc::new(Mutex::new(Err("LockedHint not read yet".into())));
        let (stop, stopped) = oneshot::channel();
        let (first, first_read) = mpsc::channel();
        let shared = latest.clone();
        let thread = std::thread::Builder::new()
            .name("logind".into())
            .spawn(move || {
                match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt.block_on(poll(id, &shared, first, stopped)),
                    Err(e) => set(&shared, Err(format!("logind runtime: {e}"))),
                }
            });
        let thread = match thread {
            Ok(t) => {
                let _ = first_read.recv_timeout(FIRST_READ);
                Some(t)
            }
            Err(e) => {
                set(&latest, Err(format!("logind thread: {e}")));
                None
            }
        };
        Self {
            latest,
            stop: Some(stop),
            thread,
        }
    }
}

impl LockedHint for Logind {
    fn locked(&mut self) -> Result<bool, String> {
        self.latest
            .lock()
            .map_err(|_| "the LockedHint reader panicked".to_owned())?
            .clone()
    }
}

impl Drop for Logind {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn set(latest: &Latest, value: Result<bool, String>) {
    if let Ok(mut l) = latest.lock() {
        *l = value;
    }
}

async fn poll(
    id: Option<String>,
    latest: &Latest,
    first: mpsc::Sender<()>,
    mut stop: oneshot::Receiver<()>,
) {
    let mut session = None;
    loop {
        if session.is_none() {
            match proxy(id.as_deref()).await {
                Ok(p) => session = Some(p),
                Err(e) => set(latest, Err(format!("logind: {e}"))),
            }
        }
        if let Some(p) = &session {
            let read = p
                .get_property::<bool>("LockedHint")
                .await
                .map_err(|e| format!("logind LockedHint: {e}"));
            if read.is_err() {
                // Made again on the next round: the bus or logind may have restarted.
                session = None;
            }
            set(latest, read);
        }
        let _ = first.send(());
        tokio::select! {
            () = tokio::time::sleep(POLL) => {}
            _ = &mut stop => return,
        }
    }
}

/// The logind session object, with no property cache, so every read asks logind.
async fn proxy(id: Option<&str>) -> zbus::Result<zbus::Proxy<'static>> {
    let conn = zbus::Connection::system().await?;
    let path: zbus::OwnedObjectPath = match id {
        Some(id) => {
            let manager = zbus::Proxy::new(
                &conn,
                "org.freedesktop.login1",
                "/org/freedesktop/login1",
                "org.freedesktop.login1.Manager",
            )
            .await?;
            manager.call("GetSession", &(id,)).await?
        }
        None => zbus::OwnedObjectPath::try_from("/org/freedesktop/login1/session/auto")?,
    };
    zbus::proxy::Builder::<zbus::Proxy<'static>>::new(&conn)
        .destination("org.freedesktop.login1")
        .path(path)
        .interface("org.freedesktop.login1.Session")
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
}
