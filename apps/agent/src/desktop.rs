//! Remote desktop sessions in the agent (ADR 0026, step 3).
//!
//! A signed `DesktopGrant` command puts a grant here. The viewer then dials with its own key and
//! [`DESKTOP_ALPN`], opens one stream and sends `Hello`. The agent takes the grant (once), checks
//! it and sends the viewer the sessions and monitors it can pick (`Targets`, ADR 0027). Then it
//! opens a stream to the helper of the default session (the console, primary monitor), sends
//! `ToHelper::Consent` and `ToHelper::Start` and relays bodies both ways: input from the viewer only in `control` mode,
//! screen messages from the helper only after a check. `Select` switches the monitor, or the
//! session: then the agent opens the other session's helper first and drops the old stream after.
//! Grants live in memory only: an agent restart drops them.
//!
//! Consent (ADR 0026, Decision 6): the helper asks the person at the device unless the device's
//! own setting is `allow`. With `ask` the agent never opens a stream to the sign-in screen, where
//! nobody can answer (ADR 0027, Decision 8): the viewer gets `End(SignInNotAllowed)`.
//!
//! A `screenshot` command ([`Desktop::screenshot`]) opens the same kind of stream in view mode,
//! with the same consent and the same default target, keeps the first whole picture and closes
//! the stream. It counts as the one running session while it waits.

use devicemesh_framing::{Bodies, Limit, read_body, write_body};
use devicemesh_protocol::{
    Consent, DesktopGrant, DesktopMode, DisplayKind, DisplaySession, EndReason, MAX_TARGETS,
    Quality, SessionKind, TILE_SIZE, Target, TextReply, ToAgent, ToHelper, ToViewer, Uuid,
    ViewerKey,
};
use std::future::Future;
use std::ops::ControlFlow;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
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

/// A stream connection to one helper, or `None` when it cannot be had.
pub type HelperFuture = Pin<Box<dyn Future<Output = Option<Box<dyn HelperIo>>> + Send>>;

/// The helpers of the device's sessions (ADR 0027). The pipe server implements it; the session
/// relay uses it to list targets and to open a stream to one session's helper.
pub trait Helpers: Send + Sync {
    /// Sessions that have a checked helper now, with their monitors.
    fn targets(&self) -> Vec<Target>;
    /// A stream connection to the helper of `session`: the server has sent
    /// `ToHelper::Open` and got the matching `FromHelper::Stream`. The caller sends
    /// `ToHelper::Start` next. `None` when the session has no helper or it did not answer.
    fn open(&self, session: u32) -> HelperFuture;
    /// The display report of each session in [`Helpers::targets`]. The servers know the display
    /// system from the OS check; this default does not.
    fn displays(&self) -> Vec<DisplaySession> {
        self.targets()
            .iter()
            .map(|t| DisplaySession::new(DisplayKind::Unknown, &t.monitors).in_session(t.session))
            .collect()
    }
    /// `true` when the helper of `session` said it encodes video (ADR 0034).
    fn video(&self, _session: u32) -> bool {
        false
    }
    /// `true` when the helper of `session` said it saves files (`FromHelper::Files`).
    fn files(&self, _session: u32) -> bool {
        false
    }
    /// `true` when the helper of `session` said it types text and reads the clipboard
    /// (`FromHelper::Text`).
    fn text(&self, _session: u32) -> bool {
        false
    }
    /// A file stream to the helper of `session`: the server sent `ToHelper::Receive` and got the
    /// matching `FromHelper::Stream`. `None` when the helper does not save files or did not answer.
    fn receive(&self, _session: u32) -> HelperFuture {
        Box::pin(async { None })
    }
}

/// How often a running session looks for changed targets, to send them to the viewer again.
pub const TARGETS_POLL: Duration = Duration::from_secs(2);

/// The target a session starts on (ADR 0027, Decision 5): the console session, else the first
/// one, and its primary monitor, else its first. Sessions without monitors are skipped.
pub fn default_target(targets: &[Target]) -> Option<(u32, u32)> {
    let with_monitors = || targets.iter().filter(|t| !t.monitors.is_empty());
    let target = with_monitors()
        .find(|t| t.kind == SessionKind::Console)
        .or_else(|| with_monitors().next())?;
    let monitor = target
        .monitors
        .iter()
        .find(|m| m.primary)
        .or_else(|| target.monitors.first())?;
    Some((target.session, monitor.id))
}

/// `true` when `session` is the sign-in screen, which is shared only with [`Consent::Allow`].
fn needs_allow(targets: &[Target], session: u32, consent: Consent) -> bool {
    consent.is_ask()
        && targets
            .iter()
            .any(|t| t.session == session && t.kind == SessionKind::SignIn)
}

/// The targets a session may start on: without the sign-in screen unless the device allows
/// sessions without asking.
fn startable(targets: &[Target], consent: Consent) -> Vec<Target> {
    targets
        .iter()
        .filter(|t| !needs_allow(targets, t.session, consent))
        .cloned()
        .collect()
}

/// The helpers' targets, at most [`MAX_TARGETS`], as many as one `Targets` message carries.
fn list(helpers: &dyn Helpers) -> Vec<Target> {
    let mut targets = helpers.targets();
    targets.truncate(MAX_TARGETS);
    targets
}

/// `true` when `targets` has this session with this monitor.
fn has_target(targets: &[Target], session: u32, monitor: u32) -> bool {
    targets
        .iter()
        .any(|t| t.session == session && t.monitors.iter().any(|m| m.id == monitor))
}

struct Pending {
    grant: DesktopGrant,
    issued_at: u64,
}

/// Grants and the one running session of this device.
pub struct Desktop {
    /// From `config.toml` `remote_desktop`. Off by default (ADR 0026, Decision 1).
    enabled: bool,
    /// From `config.toml` `remote_desktop_consent`. Ask by default; never changed remotely.
    consent: Consent,
    /// From `config.toml` `extra_folders`: Desktop, Documents and Pictures too, not only
    /// Downloads. On by default; never changed remotely.
    extra_folders: bool,
    helpers: Option<Arc<dyn Helpers>>,
    grants: Mutex<Vec<Pending>>,
    running: Mutex<Option<Uuid>>,
    stop: watch::Sender<u64>,
    /// A file is being received (`file_put`): one at a time.
    receiving: std::sync::atomic::AtomicBool,
    /// Device-to-device file grants, each used once (`file_grant`).
    file_grants: Mutex<Vec<(devicemesh_protocol::FileGrant, u64)>>,
}

/// At most this many unused file grants wait at once; a new one drops the oldest.
const MAX_FILE_GRANTS: usize = 8;

/// What the viewer gets when the agent does not start a session.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    NoGrant,
    Busy,
}

impl Desktop {
    pub fn new(enabled: bool, helpers: Option<Arc<dyn Helpers>>) -> Self {
        Self {
            enabled,
            consent: Consent::Ask,
            extra_folders: true,
            helpers,
            grants: Mutex::new(Vec::new()),
            running: Mutex::new(None),
            stop: watch::channel(0).0,
            receiving: std::sync::atomic::AtomicBool::new(false),
            file_grants: Mutex::new(Vec::new()),
        }
    }

    /// Hold the one-file-at-a-time flag for a file that a person at this device sends
    /// ([`crate::send`]). None: another file is on its way.
    pub fn busy(&self) -> Option<Busy<'_>> {
        use std::sync::atomic::Ordering;
        (!self.receiving.swap(true, Ordering::SeqCst)).then_some(Busy(&self.receiving))
    }

    /// `file_put`: give the file to the helper of the signed-in user (see [`crate::file`]).
    /// Ok: the name the file got in its folder (Downloads unless the offer names another).
    pub async fn receive_file<R, F>(
        &self,
        offer: devicemesh_protocol::FileOffer,
        bytes: F,
    ) -> Result<String, String>
    where
        R: AsyncRead + Unpin,
        F: Future<Output = Result<R, String>>,
    {
        use std::sync::atomic::Ordering;
        self.folder_allowed(offer.folder)?;
        let helpers = match (&self.helpers, self.enabled) {
            (Some(h), true) => h.clone(),
            _ => {
                return Err(
                    "remote desktop is off; files go to the signed-in user through the desktop helper"
                        .into(),
                );
            }
        };
        if self.receiving.swap(true, Ordering::SeqCst) {
            return Err("another file is being received".into());
        }
        let outcome = crate::file::receive(helpers.as_ref(), self.consent, offer, bytes).await;
        self.receiving.store(false, Ordering::SeqCst);
        outcome
    }

    /// `file_list` through the signed-in user's helper.
    pub async fn list_files(&self) -> Result<Vec<devicemesh_protocol::FileEntry>, String> {
        let helpers = self.file_helpers()?;
        // Reading files asks nobody: the owner may be far from both devices. The helper shows a
        // notice for a copy.
        crate::file::list(helpers.as_ref(), Consent::Allow).await
    }

    /// `file_list_in`: one page of one folder, through the signed-in user's helper.
    pub async fn list_folder(
        &self,
        at: devicemesh_protocol::FolderPage,
    ) -> Result<devicemesh_protocol::FilePage, String> {
        self.folder_allowed(at.folder)?;
        let helpers = self.file_helpers()?;
        crate::file::list_page(helpers.as_ref(), Consent::Allow, at).await
    }

    /// `file_get` and `file_get_in` through the signed-in user's helper, one file at a time with
    /// `file_put`.
    pub async fn get_file<W: tokio::io::AsyncWrite + Unpin>(
        &self,
        folder: devicemesh_protocol::Folder,
        name: devicemesh_protocol::FileName,
        out: &mut W,
    ) -> Result<(u64, [u8; 32]), String> {
        use std::sync::atomic::Ordering;
        self.folder_allowed(folder)?;
        let helpers = self.file_helpers()?;
        if self.receiving.swap(true, Ordering::SeqCst) {
            return Err("another file is on its way".into());
        }
        let outcome = crate::file::get(helpers.as_ref(), Consent::Allow, folder, name, out).await;
        self.receiving.store(false, Ordering::SeqCst);
        outcome
    }

    /// `file_send_to`: copy one file from Downloads (or another folder) into the stream that
    /// `start(size)` opens to the other device. Nobody is asked; the helper shows a notice.
    pub async fn send_file<W, S, F>(
        &self,
        folder: devicemesh_protocol::Folder,
        name: devicemesh_protocol::FileName,
        start: S,
    ) -> Result<(u64, [u8; 32], W), String>
    where
        W: tokio::io::AsyncWrite + Unpin,
        S: FnOnce(u64) -> F,
        F: Future<Output = Result<W, String>>,
    {
        use std::sync::atomic::Ordering;
        self.folder_allowed(folder)?;
        let helpers = self.file_helpers()?;
        if self.receiving.swap(true, Ordering::SeqCst) {
            return Err("another file is on its way".into());
        }
        let outcome =
            crate::file::get_with(helpers.as_ref(), Consent::Allow, folder, name, start).await;
        self.receiving.store(false, Ordering::SeqCst);
        outcome
    }

    /// Store a device-to-device file grant from a verified command.
    pub fn file_grant(
        &self,
        grant: devicemesh_protocol::FileGrant,
        issued_at: u64,
    ) -> Result<&'static str, String> {
        // Refused now, so the owner learns it before the sender starts.
        self.folder_allowed(grant.folder)?;
        self.file_helpers()?;
        let mut grants = self
            .file_grants
            .lock()
            .map_err(|_| "lock poisoned".to_owned())?;
        grants.retain(|(g, _)| g.transfer_id != grant.transfer_id);
        if grants.len() >= MAX_FILE_GRANTS {
            grants.remove(0);
        }
        grants.push((grant, issued_at));
        Ok("file grant")
    }

    /// Take the grant for this sender and hello (single use) and check it. Ok: the folder that
    /// the grant names for the file.
    pub fn take_file_grant(
        &self,
        sender: &devicemesh_protocol::PeerKey,
        hello: &devicemesh_protocol::PeerHello,
        now_ms: u64,
    ) -> Result<devicemesh_protocol::Folder, String> {
        let mut grants = self
            .file_grants
            .lock()
            .map_err(|_| "lock poisoned".to_owned())?;
        let i = grants
            .iter()
            .position(|(g, _)| g.transfer_id == hello.transfer_id && g.sender == *sender)
            .ok_or("this device has no permission for that file")?;
        let (g, issued_at) = grants.remove(i);
        g.check(issued_at, sender, hello, now_ms)
            .map_err(|r| format!("the permission for that file does not fit: {r:?}"))?;
        self.folder_allowed(g.folder)?;
        Ok(g.folder)
    }

    /// A file from another device of the owner, after [`Desktop::take_file_grant`]: save it in
    /// `folder` through the helper. Nobody is asked; the helper shows a notice. Ok: the name.
    pub async fn receive_peer<R: AsyncRead + Unpin>(
        &self,
        hello: devicemesh_protocol::PeerHello,
        folder: devicemesh_protocol::Folder,
        src: R,
    ) -> Result<String, String> {
        use std::sync::atomic::Ordering;
        let helpers = self.file_helpers()?;
        if self.receiving.swap(true, Ordering::SeqCst) {
            return Err("another file is being received".into());
        }
        let outcome = crate::file::receive_peer(
            helpers.as_ref(),
            Consent::Allow,
            hello.name,
            hello.size,
            folder,
            src,
        )
        .await;
        self.receiving.store(false, Ordering::SeqCst);
        outcome
    }

    fn file_helpers(&self) -> Result<Arc<dyn Helpers>, String> {
        match (&self.helpers, self.enabled) {
            (Some(h), true) => Ok(h.clone()),
            _ => Err(
                "remote desktop is off; files go through the desktop helper of the signed-in user"
                    .into(),
            ),
        }
    }

    /// The device's consent setting, sent to the helper with every stream.
    pub fn with_consent(mut self, consent: Consent) -> Self {
        self.consent = consent;
        self
    }

    pub fn with_extra_folders(mut self, on: bool) -> Self {
        self.extra_folders = on;
        self
    }

    /// Downloads always; the other folders only with `extra_folders` on, for a listing, a copy
    /// and a file that comes.
    fn folder_allowed(&self, folder: devicemesh_protocol::Folder) -> Result<(), String> {
        if folder.is_downloads() || self.extra_folders {
            Ok(())
        } else {
            Err(format!(
                "this device uses only Downloads: extra_folders = false in its config.toml turns {} off",
                folder.title()
            ))
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// The sessions that have a helper now, for the display report. Empty with remote desktop
    /// off: no helper runs then.
    pub fn display_sessions(&self) -> Vec<DisplaySession> {
        match (&self.helpers, self.enabled) {
            (Some(h), true) => h.displays(),
            _ => Vec::new(),
        }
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

    /// `screenshot`: one picture of the default target (the console's primary monitor), taken
    /// like a view-only session: the device's consent setting goes to the helper, which asks the
    /// person at the device with `ask` and shows its indicator while it captures. The helper's
    /// `Screen` body and the `Frame` bodies that cover the whole monitor go to `out`, framed as
    /// on the desktop connection. Ok: (width, height, bytes written, their SHA-256).
    pub async fn screenshot<W: AsyncWrite + Unpin>(
        &self,
        out: &mut W,
    ) -> Result<(u16, u16, u64, [u8; 32]), String> {
        self.screenshot_of(None, out).await
    }

    /// `screenshot_of`: [`Desktop::screenshot`] of the screen that the owner picked, or of the
    /// default target with None. A pick of every monitor of a session (`monitor` None) takes
    /// each monitor in turn on one stream, so the person at the device is asked once, and sends
    /// one picture of them laid out as on the desktop.
    pub async fn screenshot_of<W: AsyncWrite + Unpin>(
        &self,
        pick: Option<devicemesh_protocol::ShotPick>,
        out: &mut W,
    ) -> Result<(u16, u16, u64, [u8; 32]), String> {
        let helpers = match (&self.helpers, self.enabled) {
            (Some(h), true) => h.clone(),
            _ => return Err(SHOT_OFF.into()),
        };
        let targets = list(helpers.as_ref());
        let (session, monitors, places) = match pick {
            None => {
                let Some((session, monitor)) = default_target(&startable(&targets, self.consent))
                else {
                    if default_target(&targets).is_some() {
                        return Err(SHOT_SIGN_IN.into());
                    }
                    return Err(SHOT_NO_SESSION.into());
                };
                (session, vec![monitor], None)
            }
            Some(p) => {
                let Some(t) = targets.iter().find(|t| t.session == p.session) else {
                    return Err(SHOT_GONE.into());
                };
                if needs_allow(&targets, p.session, self.consent) {
                    return Err(SHOT_SIGN_IN.into());
                }
                let sized: Vec<&devicemesh_protocol::Monitor> = t
                    .monitors
                    .iter()
                    .filter(|m| m.width > 0 && m.height > 0)
                    .collect();
                match p.monitor {
                    Some(id) if sized.iter().any(|m| m.id == id) => (p.session, vec![id], None),
                    Some(_) => return Err(SHOT_GONE.into()),
                    None if sized.is_empty() => return Err(SHOT_GONE.into()),
                    // One monitor: the same as a pick of it.
                    None if sized.len() == 1 => (p.session, vec![sized[0].id], None),
                    None => {
                        let places = layout(&sized)?;
                        let ids = sized.iter().map(|m| m.id).collect();
                        (p.session, ids, Some(places))
                    }
                }
            }
        };
        let session_id = Uuid::new_v4();
        {
            let mut running = self.running.lock().map_err(|_| "lock poisoned")?;
            if running.is_some() {
                return Err(SHOT_BUSY.into());
            }
            *running = Some(session_id);
        }
        let mut stop = self.stop.subscribe();
        stop.mark_unchanged();
        let taken = tokio::select! {
            r = tokio::time::timeout(SHOT_WAIT, async {
                let mut stream = Stream::start_as(
                    helpers.as_ref(),
                    session_id,
                    DesktopMode::View,
                    self.consent,
                    session,
                    monitors[0],
                )
                .await
                .ok_or(SHOT_HELPER_GONE)?;
                let mut pictures = Vec::new();
                let mut bytes = 0usize;
                for (i, id) in monitors.iter().enumerate() {
                    if i > 0 {
                        let switch = ToHelper::Monitor { id: *id };
                        write_body(&mut stream.to_helper, &switch.encode(), Limit::PIPE)
                            .await
                            .map_err(|_| SHOT_HELPER_GONE)?;
                    }
                    let p = one_picture(&mut stream).await?;
                    bytes += p.bodies.iter().map(Vec::len).sum::<usize>();
                    if bytes > MAX_SHOT_BYTES {
                        return Err(SHOT_TOO_LARGE.into());
                    }
                    pictures.push(p);
                }
                Ok::<_, String>(pictures)
            }) => r.unwrap_or_else(|_| Err(SHOT_TIMEOUT.into())),
            _ = stop.changed() => Err(end_reason_text(EndReason::StoppedByOwner).into()),
        };
        // The stream is closed here, so the helper's indicator goes away.
        if let Ok(mut running) = self.running.lock() {
            *running = None;
        }
        let mut pictures = taken?;
        let picture = match places {
            None => pictures.remove(0),
            Some(places) => join_pictures(pictures, &monitors, &places)?,
        };
        use sha2::Digest;
        let mut sha = sha2::Sha256::new();
        let mut size = 0u64;
        for body in &picture.bodies {
            write_body(out, body, Limit::DESKTOP)
                .await
                .map_err(|e| format!("the picture's stream: {e}"))?;
            let len = u32::try_from(body.len()).unwrap_or(u32::MAX).to_be_bytes();
            sha.update(len);
            sha.update(body);
            size += 4 + body.len() as u64;
        }
        Ok((picture.width, picture.height, size, sha.finalize().into()))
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
        // Any key may connect: the grant is checked only after the `Hello`.
        let hello =
            tokio::time::timeout(HELLO_WAIT, read_body(&mut from_viewer, Limit::FIRST)).await;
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
        let Some(helpers) = &self.helpers else {
            return Outcome::end(EndReason::HelperGone);
        };
        let consent = self.consent;
        let targets = list(helpers.as_ref());
        let Some((session, monitor)) = default_target(&startable(&targets, consent)) else {
            // Only the sign-in screen is there, and the device asks before each session.
            if default_target(&targets).is_some() {
                return Outcome::end(EndReason::SignInNotAllowed);
            }
            return Outcome::end(EndReason::HelperGone);
        };
        if send_targets(to_viewer, &targets).await.is_err() {
            return Outcome::default();
        }
        let Some(stream) = Stream::start(helpers.as_ref(), &grant, consent, session, monitor).await
        else {
            return Outcome::end(EndReason::HelperGone);
        };
        let mut relay = Relay {
            helpers: helpers.as_ref(),
            grant,
            consent,
            targets,
            stream,
            wants: None,
            text_asked: false,
        };
        let mut from_viewer = Bodies::new(from_viewer, Limit::DESKTOP);
        let mut stop = self.stop.subscribe();
        stop.mark_unchanged();
        let idle = tokio::time::sleep(IDLE);
        tokio::pin!(idle);
        let mut poll = tokio::time::interval(TARGETS_POLL);
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        poll.reset();
        loop {
            // Each branch only reads; the stream is replaced below, after the futures are gone.
            let event = tokio::select! {
                _ = stop.changed() => return Outcome::end(EndReason::StoppedByOwner),
                () = &mut idle => return Outcome::end(EndReason::Idle),
                _ = poll.tick() => Event::Poll,
                body = from_viewer.next() => Event::Viewer(body),
                body = relay.stream.from_helper.next() => Event::Helper(body),
            };
            let flow = match event {
                Event::Poll => relay.poll(to_viewer).await,
                Event::Viewer(body) => {
                    let body = match body {
                        Ok(Some(body)) => body,
                        // The viewer left.
                        Ok(None) | Err(_) => return Outcome::default(),
                    };
                    let Ok(msg) = ToAgent::decode(&body) else {
                        return Outcome::error("bad message from the viewer");
                    };
                    idle.as_mut().reset(tokio::time::Instant::now() + IDLE);
                    relay.viewer_message(msg, &body, to_viewer).await
                }
                Event::Helper(body) => relay.helper_message(body, to_viewer).await,
            };
            if let ControlFlow::Break(outcome) = flow {
                return outcome;
            }
        }
    }
}

/// One running session between a viewer and the helpers. Each method handles one event of the
/// relay loop; `Break` ends the session with its outcome.
struct Relay<'a> {
    helpers: &'a dyn Helpers,
    grant: DesktopGrant,
    consent: Consent,
    /// The targets the viewer got last.
    targets: Vec<Target>,
    stream: Stream,
    /// ADR 0034: the viewer's `Video` request, once it sent one. Only such a viewer gets
    /// `Video` and `InputBlocked`; the native viewer and older bots never ask.
    wants: Option<(u16, Quality)>,
    /// The viewer sent `Type` or `ReadClipboard`, so it reads `ToViewer::Text`.
    text_asked: bool,
}

impl Relay<'_> {
    /// The targets poll: send changed targets to the viewer.
    async fn poll(&mut self, to_viewer: &mut (impl AsyncWrite + Unpin)) -> ControlFlow<Outcome> {
        let now = list(self.helpers);
        // The streamed session turned into the sign-in screen (the user signed out).
        if needs_allow(&now, self.stream.session, self.consent) {
            return ControlFlow::Break(Outcome::end(EndReason::SignInNotAllowed));
        }
        if now != self.targets {
            self.targets = now;
            self.send_targets(to_viewer).await?;
        }
        ControlFlow::Continue(())
    }

    /// One message from the viewer, after `Hello`. `body` is its encoded form, passed on as is.
    async fn viewer_message(
        &mut self,
        msg: ToAgent,
        body: &[u8],
        to_viewer: &mut (impl AsyncWrite + Unpin),
    ) -> ControlFlow<Outcome> {
        match msg {
            ToAgent::Hello { .. } => {
                ControlFlow::Break(Outcome::error("second Hello from the viewer"))
            }
            // Not input: allowed in view mode too (ADR 0034).
            ToAgent::Video { width, quality } => {
                self.wants = Some((width, quality));
                // Width 0 too: a helper that encodes goes back to tiles.
                if self.helpers.video(self.stream.session) {
                    self.send_to_helper(body).await?;
                }
                ControlFlow::Continue(())
            }
            // Not input: allowed in view mode too (ADR 0027, Decision 6).
            ToAgent::Select { session, monitor } => self.select(session, monitor, to_viewer).await,
            _ if !self.grant.mode.allows_input() => ControlFlow::Continue(()),
            // Typing and reading the clipboard ride on the control mode of the session; a helper
            // that does not know them would end the stream, so the agent answers for it.
            ToAgent::Type { .. } | ToAgent::ReadClipboard => {
                self.text_asked = true;
                if self.helpers.text(self.stream.session) {
                    return self.send_to_helper(body).await;
                }
                let Ok(reply) = ToViewer::Text(TextReply::OldHelper).encode() else {
                    return ControlFlow::Continue(());
                };
                if write_body(to_viewer, &reply, Limit::DESKTOP).await.is_err() {
                    return ControlFlow::Break(Outcome::default());
                }
                ControlFlow::Continue(())
            }
            _ => self.send_to_helper(body).await,
        }
    }

    /// `Select`: another monitor of the streamed session, or another session. A target that is
    /// gone, or a helper that does not open, sends the viewer the targets again.
    async fn select(
        &mut self,
        session: u32,
        monitor: u32,
        to_viewer: &mut (impl AsyncWrite + Unpin),
    ) -> ControlFlow<Outcome> {
        self.targets = list(self.helpers);
        if !has_target(&self.targets, session, monitor) {
            return self.send_targets(to_viewer).await;
        }
        if needs_allow(&self.targets, session, self.consent) {
            return ControlFlow::Break(Outcome::end(EndReason::SignInNotAllowed));
        }
        if session == self.stream.session {
            return self
                .send_to_helper(&ToHelper::Monitor { id: monitor }.encode())
                .await;
        }
        let Some(mut next) =
            Stream::start(self.helpers, &self.grant, self.consent, session, monitor).await
        else {
            self.targets = list(self.helpers);
            return self.send_targets(to_viewer).await;
        };
        if let Some((width, quality)) = self.wants
            && self.helpers.video(next.session)
            && write_body(
                &mut next.to_helper,
                &ToAgent::Video { width, quality }.encode(),
                Limit::PIPE,
            )
            .await
            .is_err()
        {
            return ControlFlow::Break(Outcome::end(EndReason::HelperGone));
        }
        // The old stream closes here, after the new one started.
        self.stream = next;
        ControlFlow::Continue(())
    }

    /// One message from the helper: checked, then passed on to the viewer.
    async fn helper_message(
        &mut self,
        body: std::io::Result<Option<Vec<u8>>>,
        to_viewer: &mut (impl AsyncWrite + Unpin),
    ) -> ControlFlow<Outcome> {
        let Ok(Some(body)) = body else {
            return ControlFlow::Break(Outcome::end(EndReason::HelperGone));
        };
        match ToViewer::decode(&body) {
            // The person at the device pressed Stop, or denied the prompt.
            Ok(ToViewer::End(reason)) => return ControlFlow::Break(Outcome::end(reason)),
            // The agent alone says which targets there are.
            Ok(ToViewer::Targets(_)) => return ControlFlow::Continue(()),
            Ok(ToViewer::Screen { .. } | ToViewer::Frame { .. }) => {}
            // Only for a viewer that reads them (ADR 0034).
            Ok(ToViewer::Video { .. } | ToViewer::InputBlocked | ToViewer::ScreenBlocked) => {
                if self.wants.is_none() {
                    return ControlFlow::Continue(());
                }
            }
            // Only answers to the viewer's own requests: nothing of the device's clipboard goes
            // to a viewer that did not ask.
            Ok(ToViewer::Text(_)) => {
                if !self.text_asked {
                    return ControlFlow::Continue(());
                }
            }
            Err(_) => return ControlFlow::Break(Outcome::end(EndReason::HelperGone)),
        }
        if write_body(to_viewer, &body, Limit::DESKTOP).await.is_err() {
            return ControlFlow::Break(Outcome::default());
        }
        ControlFlow::Continue(())
    }

    /// Pass one body to the streamed helper. A failed write: the helper is gone.
    async fn send_to_helper(&mut self, body: &[u8]) -> ControlFlow<Outcome> {
        if write_body(&mut self.stream.to_helper, body, Limit::PIPE)
            .await
            .is_err()
        {
            return ControlFlow::Break(Outcome::end(EndReason::HelperGone));
        }
        ControlFlow::Continue(())
    }

    /// Send the viewer [`Relay::targets`]. A failed write: the viewer left. `&mut self`, so the
    /// future stays `Send`: a shared reference to the helper stream is not.
    async fn send_targets(
        &mut self,
        to_viewer: &mut (impl AsyncWrite + Unpin),
    ) -> ControlFlow<Outcome> {
        if send_targets(to_viewer, &self.targets).await.is_err() {
            return ControlFlow::Break(Outcome::default());
        }
        ControlFlow::Continue(())
    }
}

/// What woke the relay loop.
enum Event {
    Poll,
    Viewer(std::io::Result<Option<Vec<u8>>>),
    Helper(std::io::Result<Option<Vec<u8>>>),
}

/// One stream connection to the helper of one session. Dropping it closes the stream, which ends
/// the helper's stream (ADR 0027, Decision 6).
struct Stream {
    session: u32,
    from_helper: Bodies<ReadHalf<Box<dyn HelperIo>>>,
    to_helper: WriteHalf<Box<dyn HelperIo>>,
}

impl Stream {
    /// Open the helper of `session` and send it the consent setting and `Start`. `None` when
    /// either fails.
    async fn start(
        helpers: &dyn Helpers,
        grant: &DesktopGrant,
        consent: Consent,
        session: u32,
        monitor: u32,
    ) -> Option<Self> {
        Self::start_as(
            helpers,
            grant.session_id,
            grant.mode,
            consent,
            session,
            monitor,
        )
        .await
    }

    /// [`Stream::start`] for a stream without a viewer's grant (a screenshot).
    async fn start_as(
        helpers: &dyn Helpers,
        session_id: Uuid,
        mode: DesktopMode,
        consent: Consent,
        session: u32,
        monitor: u32,
    ) -> Option<Self> {
        let io = helpers.open(session).await?;
        let (from_helper, mut to_helper) = tokio::io::split(io);
        write_body(
            &mut to_helper,
            &ToHelper::Consent(consent).encode(),
            Limit::PIPE,
        )
        .await
        .ok()?;
        let start = ToHelper::Start {
            session_id,
            mode,
            monitor,
        };
        write_body(&mut to_helper, &start.encode(), Limit::PIPE)
            .await
            .ok()?;
        Some(Self {
            session,
            from_helper: Bodies::new(from_helper, Limit::PIPE),
            to_helper,
        })
    }
}

/// A screenshot takes at most this long: the consent dialog waits 30 seconds, and a Wayland
/// desktop may ask the person at the device to pick the screen first.
pub const SHOT_WAIT: Duration = Duration::from_secs(75);
/// The helper's bodies of one picture, at most: a 4K monitor of noisy pixels still fits, and
/// with their lengths they stay under what the bot takes from a stream (50 MB).
pub const MAX_SHOT_BYTES: usize = 40 * 1024 * 1024;

// The reasons of a failed screenshot, in English; the bot shows them in the chat's language.
pub const SHOT_OFF: &str = "remote desktop is off on this device";
pub const SHOT_NO_SESSION: &str =
    "no graphical session: nobody is signed in on a screen, or the desktop helper does not run";
pub const SHOT_SIGN_IN: &str =
    "only the sign-in screen is there, and this device asks before it shares the screen";
pub const SHOT_BUSY: &str = "a desktop session already runs";
pub const SHOT_HELPER_GONE: &str = "the desktop helper stopped before the picture was taken";
pub const SHOT_TIMEOUT: &str = "no picture came from the desktop helper in 75 seconds";
pub const SHOT_TOO_LARGE: &str = "the picture of the screen is too large";
pub const SHOT_GONE: &str = "that screen is not there now: the monitors or the sign-ins changed; ask for the screenshot again";
pub const SHOT_ALL_TOO_LARGE: &str = "all screens together are too large for one picture";

/// One picture of all monitors is at most this large on each side, and in all: what the bot's
/// web viewer takes (devicemesh-viewer-session `Limits::WEB`).
pub const MAX_JOINED_SIDE: u32 = 8192;
pub const MAX_JOINED_PIXELS: u64 = 6144 * 3456;

/// Where each monitor goes in one picture of all of them, by monitor id: its place on the
/// desktop, moved so that the leftmost and topmost start at 0. When the monitors' places
/// overlap (a desktop that scales its monitors reports places in other units than the pixels),
/// they go side by side from left to right instead. Err: the picture would be too large.
struct Layout {
    width: u16,
    height: u16,
    at: Vec<(u32, u16, u16)>,
}

fn layout(monitors: &[&devicemesh_protocol::Monitor]) -> Result<Layout, String> {
    let rect = |m: &devicemesh_protocol::Monitor| {
        (
            i64::from(m.x),
            i64::from(m.y),
            i64::from(m.x) + i64::from(m.width),
            i64::from(m.y) + i64::from(m.height),
        )
    };
    let overlap = monitors.iter().enumerate().any(|(i, a)| {
        monitors[i + 1..].iter().any(|b| {
            let (a, b) = (rect(a), rect(b));
            a.0 < b.2 && b.0 < a.2 && a.1 < b.3 && b.1 < a.3
        })
    });
    let mut at: Vec<(u32, i64, i64)> = Vec::new();
    if overlap {
        let mut order: Vec<&&devicemesh_protocol::Monitor> = monitors.iter().collect();
        order.sort_by_key(|m| (m.x, m.y));
        let mut x = 0i64;
        for m in order {
            at.push((m.id, x, 0));
            x += i64::from(m.width);
        }
    } else {
        let left = monitors.iter().map(|m| i64::from(m.x)).min().unwrap_or(0);
        let top = monitors.iter().map(|m| i64::from(m.y)).min().unwrap_or(0);
        at = monitors
            .iter()
            .map(|m| (m.id, i64::from(m.x) - left, i64::from(m.y) - top))
            .collect();
    }
    let size = |m: u32| {
        monitors
            .iter()
            .find(|x| x.id == m)
            .map(|m| (m.width, m.height))
    };
    let width = at
        .iter()
        .filter_map(|(id, x, _)| Some(x + i64::from(size(*id)?.0)))
        .max()
        .unwrap_or(0);
    let height = at
        .iter()
        .filter_map(|(id, _, y)| Some(y + i64::from(size(*id)?.1)))
        .max()
        .unwrap_or(0);
    let side = i64::from(MAX_JOINED_SIDE);
    if width <= 0 || height <= 0 {
        return Err(SHOT_GONE.into());
    }
    if width > side || height > side || (width * height) as u64 > MAX_JOINED_PIXELS {
        return Err(format!(
            "{SHOT_ALL_TOO_LARGE} ({width}x{height}); take one screen at a time"
        ));
    }
    let small = |v: i64| u16::try_from(v).unwrap_or(u16::MAX);
    Ok(Layout {
        width: small(width),
        height: small(height),
        at: at
            .into_iter()
            .map(|(id, x, y)| (id, small(x), small(y)))
            .collect(),
    })
}

/// One picture of several monitors: a `Screen` of the whole layout, then each monitor's tiles
/// moved to its place. A monitor whose picture came in another size than it said still fits:
/// tiles past the layout's edge are cut off by the viewer.
fn join_pictures(
    pictures: Vec<Picture>,
    monitors: &[u32],
    places: &Layout,
) -> Result<Picture, String> {
    let screen = ToViewer::Screen {
        width: places.width,
        height: places.height,
    }
    .encode()
    .map_err(|e| e.to_string())?;
    let mut bodies = vec![screen];
    for (picture, id) in pictures.into_iter().zip(monitors) {
        let Some((_, dx, dy)) = places.at.iter().find(|(m, _, _)| m == id) else {
            return Err(SHOT_GONE.into());
        };
        for body in picture.bodies.iter().skip(1) {
            let Ok(ToViewer::Frame { number, mut tiles }) = ToViewer::decode(body) else {
                continue;
            };
            tiles.retain_mut(|t| match (t.x.checked_add(*dx), t.y.checked_add(*dy)) {
                (Some(x), Some(y)) if x < places.width && y < places.height => {
                    t.x = x;
                    t.y = y;
                    true
                }
                _ => false,
            });
            let frame = ToViewer::Frame { number, tiles };
            bodies.push(frame.encode().map_err(|e| e.to_string())?);
        }
    }
    Ok(Picture {
        width: places.width,
        height: places.height,
        bodies,
    })
}

/// The picture of one monitor: the bodies to send and its size.
struct Picture {
    width: u16,
    height: u16,
    bodies: Vec<Vec<u8>>,
}

/// Read the helper's bodies until a `Screen` and the tiles that cover all of it have come. A
/// new `Screen` (the monitor changed size) starts over.
async fn one_picture(stream: &mut Stream) -> Result<Picture, String> {
    let mut picture: Option<(Picture, Vec<bool>, usize)> = None;
    let mut bytes = 0usize;
    loop {
        let body = match stream.from_helper.next().await {
            Ok(Some(body)) => body,
            Ok(None) | Err(_) => return Err(SHOT_HELPER_GONE.into()),
        };
        bytes += body.len();
        if bytes > MAX_SHOT_BYTES {
            return Err(SHOT_TOO_LARGE.into());
        }
        match ToViewer::decode(&body) {
            Ok(ToViewer::Screen { width, height }) => {
                let cells = |side: u16| usize::from(side.div_ceil(TILE_SIZE));
                let (cols, rows) = (cells(width), cells(height));
                if cols == 0 || rows == 0 {
                    return Err(SHOT_HELPER_GONE.into());
                }
                bytes = body.len();
                let p = Picture {
                    width,
                    height,
                    bodies: vec![body],
                };
                picture = Some((p, vec![false; cols * rows], cols));
            }
            Ok(ToViewer::Frame { tiles, .. }) => {
                let Some((p, covered, cols)) = picture.as_mut() else {
                    continue;
                };
                for t in &tiles {
                    let (x, y) = (usize::from(t.x / TILE_SIZE), usize::from(t.y / TILE_SIZE));
                    if x < *cols
                        && let Some(c) = covered.get_mut(y * *cols + x)
                    {
                        *c = true;
                    }
                }
                p.bodies.push(body);
                if covered.iter().all(|c| *c) {
                    let Some((p, _, _)) = picture.take() else {
                        unreachable!()
                    };
                    return Ok(p);
                }
            }
            Ok(ToViewer::End(reason)) => return Err(end_reason_text(reason).into()),
            // Video comes only after a request, which a screenshot never sends; the rest says
            // nothing about the picture.
            Ok(_) => {}
            Err(_) => return Err(SHOT_HELPER_GONE.into()),
        }
    }
}

/// Why the helper ended a screenshot, in English.
fn end_reason_text(reason: EndReason) -> &'static str {
    match reason {
        EndReason::DeniedAtDevice => "the person at the device said no",
        EndReason::NotAnswered => "nobody answered the question at the device in 30 seconds",
        EndReason::StoppedAtDevice => "the person at the device stopped it",
        EndReason::StoppedByOwner => "it was stopped from Telegram",
        EndReason::SignInNotAllowed => SHOT_SIGN_IN,
        EndReason::NoPortal => "this desktop has no screen sharing portal",
        EndReason::Denied | EndReason::Idle | EndReason::HelperGone => SHOT_HELPER_GONE,
    }
}

async fn send_targets(
    to_viewer: &mut (impl AsyncWrite + Unpin),
    targets: &[Target],
) -> std::io::Result<()> {
    let body = ToViewer::Targets(targets.to_vec())
        .encode()
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    write_body(to_viewer, &body, Limit::DESKTOP).await
}

/// Tell the viewer why the session ends. The viewer may be gone already.
async fn end(to_viewer: &mut (impl AsyncWrite + Unpin), reason: EndReason) {
    if let Ok(body) = ToViewer::End(reason).encode() {
        let _ = write_body(to_viewer, &body, Limit::DESKTOP).await;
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

/// A fake [`Helpers`] for tests in other crates.
#[doc(hidden)]
pub mod testing {
    use super::{HelperFuture, Helpers};
    use devicemesh_protocol::{Monitor, SessionKind, Target};

    /// One console session, `session` 1, with one primary 1280 × 720 monitor (id 0). `open` calls
    /// the closure for that session and answers `None` for any other.
    pub struct OneHelper<F> {
        target: Target,
        connect: F,
        video: bool,
    }

    impl<F: Fn() -> HelperFuture + Send + Sync> OneHelper<F> {
        pub fn new(connect: F) -> Self {
            Self {
                target: Target {
                    session: 1,
                    kind: SessionKind::Console,
                    user: "owner".into(),
                    monitors: vec![Monitor {
                        id: 0,
                        name: "Test".into(),
                        x: 0,
                        y: 0,
                        width: 1280,
                        height: 720,
                        primary: true,
                    }],
                },
                connect,
                video: false,
            }
        }

        /// The helper says it encodes video (ADR 0034).
        pub fn with_video(mut self) -> Self {
            self.video = true;
            self
        }
    }

    impl<F: Fn() -> HelperFuture + Send + Sync> Helpers for OneHelper<F> {
        fn targets(&self) -> Vec<Target> {
            vec![self.target.clone()]
        }

        fn open(&self, session: u32) -> HelperFuture {
            if session == self.target.session {
                (self.connect)()
            } else {
                Box::pin(async { None })
            }
        }

        fn video(&self, session: u32) -> bool {
            self.video && session == self.target.session
        }
    }
}

/// The one-file-at-a-time flag, held until dropped ([`Desktop::busy`]).
pub struct Busy<'a>(&'a std::sync::atomic::AtomicBool);

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use devicemesh_protocol::{Button, DesktopMode, GRANT_TTL_MS, Monitor};
    use std::collections::HashSet;
    use tokio::io::{AsyncReadExt, DuplexStream, duplex};
    use tokio::sync::mpsc;

    const NOW: u64 = 1_800_000_000_000;
    const VIEWER: ViewerKey = ViewerKey([7; 32]);
    /// The fake's console session, second in the list, and its primary monitor, second too.
    const CONSOLE: u32 = 2;
    const CONSOLE_PRIMARY: u32 = 21;
    const CONSOLE_OTHER: u32 = 20;
    /// The fake's other session, first in the list.
    const OTHER: u32 = 1;
    const OTHER_PRIMARY: u32 = 11;
    const OTHER_SECOND: u32 = 10;

    fn grant(mode: DesktopMode, id: u128) -> DesktopGrant {
        DesktopGrant {
            viewer_key: VIEWER,
            mode,
            expires_at: NOW + GRANT_TTL_MS,
            session_id: Uuid::from_u128(id),
        }
    }

    fn monitor(id: u32, primary: bool) -> Monitor {
        Monitor {
            id,
            name: format!("M{id}"),
            x: 0,
            y: 0,
            width: 800,
            height: 600,
            primary,
        }
    }

    /// Two sessions with two monitors each. The console is not first, and in each session the
    /// primary monitor is not first, so the default is chosen, not just taken.
    fn two_sessions() -> Vec<Target> {
        vec![
            Target {
                session: OTHER,
                kind: SessionKind::Other,
                user: "bob".into(),
                monitors: vec![monitor(OTHER_SECOND, false), monitor(OTHER_PRIMARY, true)],
            },
            Target {
                session: CONSOLE,
                kind: SessionKind::Console,
                user: "ann".into(),
                monitors: vec![
                    monitor(CONSOLE_OTHER, false),
                    monitor(CONSOLE_PRIMARY, true),
                ],
            },
        ]
    }

    /// A fake helper table: the test gets the other end of each stream opened, with its session.
    struct Fake {
        targets: Mutex<Vec<Target>>,
        /// Sessions whose helper does not answer `open`.
        dead: Mutex<HashSet<u32>>,
        opened: mpsc::UnboundedSender<(u32, DuplexStream)>,
        /// The helpers say they encode video (ADR 0034).
        video: Mutex<bool>,
        /// The helpers say they type text and read the clipboard.
        text: Mutex<bool>,
    }

    impl Helpers for Fake {
        fn targets(&self) -> Vec<Target> {
            self.targets.lock().unwrap().clone()
        }

        fn open(&self, session: u32) -> HelperFuture {
            let known = self.targets().iter().any(|t| t.session == session);
            if !known || self.dead.lock().unwrap().contains(&session) {
                return Box::pin(async { None });
            }
            let (ours, theirs) = duplex(1 << 20);
            let _ = self.opened.send((session, theirs));
            Box::pin(async move { Some(Box::new(ours) as Box<dyn HelperIo>) })
        }

        fn video(&self, _session: u32) -> bool {
            *self.video.lock().unwrap()
        }

        fn text(&self, _session: u32) -> bool {
            *self.text.lock().unwrap()
        }
    }

    type Opened = mpsc::UnboundedReceiver<(u32, DuplexStream)>;

    fn with_helpers() -> (Desktop, Arc<Fake>, Opened) {
        let (opened, rx) = mpsc::unbounded_channel();
        let fake = Arc::new(Fake {
            targets: Mutex::new(two_sessions()),
            dead: Mutex::new(HashSet::new()),
            opened,
            video: Mutex::new(false),
            text: Mutex::new(false),
        });
        let helpers: Arc<dyn Helpers> = fake.clone();
        (Desktop::new(true, Some(helpers)), fake, rx)
    }

    /// A helper table with `targets` and the consent setting `consent`.
    fn with_targets(targets: Vec<Target>, consent: Consent) -> (Desktop, Arc<Fake>, Opened) {
        let (opened, rx) = mpsc::unbounded_channel();
        let fake = Arc::new(Fake {
            targets: Mutex::new(targets),
            dead: Mutex::new(HashSet::new()),
            opened,
            video: Mutex::new(false),
            text: Mutex::new(false),
        });
        let helpers: Arc<dyn Helpers> = fake.clone();
        (
            Desktop::new(true, Some(helpers)).with_consent(consent),
            fake,
            rx,
        )
    }

    /// The sign-in screen of a Windows device, session 0, with one primary monitor.
    fn sign_in() -> Target {
        Target {
            session: 0,
            kind: SessionKind::SignIn,
            user: String::new(),
            monitors: vec![monitor(1, true)],
        }
    }

    fn with_helper() -> (Desktop, Opened) {
        let (d, _fake, rx) = with_helpers();
        (d, rx)
    }

    struct Viewer {
        to_agent: DuplexStream,
        from_agent: DuplexStream,
    }

    impl Viewer {
        async fn send(&mut self, m: ToAgent) {
            write_body(&mut self.to_agent, &m.encode(), Limit::DESKTOP)
                .await
                .unwrap();
        }

        async fn next(&mut self) -> Option<ToViewer> {
            read_body(&mut self.from_agent, Limit::DESKTOP)
                .await
                .unwrap()
                .map(|b| ToViewer::decode(&b).unwrap())
        }

        /// The first message of a granted session: the targets.
        async fn targets(&mut self) {
            assert_eq!(self.next().await, Some(ToViewer::Targets(two_sessions())));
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

    /// The next stream the agent opened: its session, the consent setting and the `Start` it
    /// got, in this order, and the stream.
    async fn next_stream_consent(rx: &mut Opened) -> (u32, Consent, ToHelper, DuplexStream) {
        let (session, mut h) = rx.recv().await.unwrap();
        let first = read_body(&mut h, Limit::PIPE).await.unwrap().unwrap();
        let ToHelper::Consent(consent) = ToHelper::decode(&first).unwrap() else {
            panic!("the first body is not the consent setting");
        };
        let start = read_body(&mut h, Limit::PIPE).await.unwrap().unwrap();
        (session, consent, ToHelper::decode(&start).unwrap(), h)
    }

    /// Like [`next_stream_consent`] for the default setting, which is to ask.
    async fn next_stream(rx: &mut Opened) -> (u32, ToHelper, DuplexStream) {
        let (session, consent, start, h) = next_stream_consent(rx).await;
        assert_eq!(consent, Consent::Ask);
        (session, start, h)
    }

    async fn helper_start(rx: &mut Opened) -> DuplexStream {
        next_stream(rx).await.2
    }

    async fn screen(h: &mut DuplexStream, width: u16) {
        let body = ToViewer::Screen { width, height: 600 }.encode().unwrap();
        write_body(h, &body, Limit::PIPE).await.unwrap();
    }

    #[tokio::test]
    async fn extra_folders_off_keeps_the_owner_to_downloads() {
        use devicemesh_protocol::{FileName, Folder, FolderPage};
        let off = Desktop::new(true, None).with_extra_folders(false);
        let name = FileName::new("a.txt").unwrap();
        for f in [Folder::Desktop, Folder::Documents, Folder::Pictures] {
            let at = FolderPage::new(f, 0).unwrap();
            let why = off.list_folder(at).await.unwrap_err();
            assert!(why.contains("extra_folders = false"), "{why}");
            let why = off.get_file(f, name, &mut Vec::new()).await.unwrap_err();
            assert!(why.contains(f.title()), "{why}");
            let start = |_| async { Ok::<Vec<u8>, String>(Vec::new()) };
            let why = off.send_file(f, name, start).await.unwrap_err();
            assert!(why.contains("extra_folders"), "{why}");
            // A file from the owner or from another device: Downloads only too.
            let offer = devicemesh_protocol::FileOffer::new(name, 1, [0; 32])
                .unwrap()
                .in_folder(f);
            let bytes = async { Ok::<_, String>(std::io::Cursor::new(vec![0u8])) };
            let why = off.receive_file(offer, bytes).await.unwrap_err();
            assert!(why.contains("extra_folders = false"), "{why}");
            let grant = devicemesh_protocol::FileGrant {
                sender: devicemesh_protocol::PeerKey([5; 32]),
                transfer_id: Uuid::new_v4(),
                name,
                expires_at: 10_000,
                folder: f,
            };
            let why = off.file_grant(grant, 1_000).unwrap_err();
            assert!(why.contains(f.title()), "{why}");
        }
        // Downloads stays: this fails later, for want of a helper, not for the folder.
        let at = FolderPage::new(Folder::Downloads, 1).unwrap();
        let why = off.list_folder(at).await.unwrap_err();
        assert!(!why.contains("extra_folders"), "{why}");
        // On by default.
        let on = Desktop::new(true, None);
        let at = FolderPage::new(Folder::Pictures, 0).unwrap();
        assert!(
            !on.list_folder(at)
                .await
                .unwrap_err()
                .contains("extra_folders")
        );
    }

    #[test]
    fn the_default_is_the_console_and_its_primary_monitor() {
        assert_eq!(
            default_target(&two_sessions()),
            Some((CONSOLE, CONSOLE_PRIMARY))
        );
        // No console: the first session; no primary: the first monitor.
        let mut t = two_sessions();
        t[1].kind = SessionKind::Remote;
        t[0].monitors[1].primary = false;
        assert_eq!(default_target(&t), Some((OTHER, OTHER_SECOND)));
        // A session without monitors cannot be shown.
        t[0].monitors.clear();
        t[1].monitors.clear();
        assert_eq!(default_target(&t), None);
        assert_eq!(default_target(&[]), None);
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
    async fn targets_come_first_and_the_stream_starts_on_the_console_primary_monitor() {
        let (d, mut rx) = with_helper();
        let d = Arc::new(d);
        d.grant(grant(DesktopMode::Control, 1), NOW).unwrap();
        let (mut v, task) = connect(&d, VIEWER, 1).await;
        v.targets().await;
        let (session, start, mut h) = next_stream(&mut rx).await;
        assert_eq!(session, CONSOLE);
        assert_eq!(
            start,
            ToHelper::Start {
                session_id: Uuid::from_u128(1),
                mode: DesktopMode::Control,
                monitor: CONSOLE_PRIMARY,
            }
        );
        screen(&mut h, 800).await;
        assert_eq!(
            v.next().await,
            Some(ToViewer::Screen {
                width: 800,
                height: 600
            })
        );
        drop(v);
        assert_eq!(task.await.unwrap(), Ok(()));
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
        v.targets().await;
        let mut h = helper_start(&mut rx).await;
        screen(&mut h, 800).await;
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
    async fn video_and_input_blocked_go_only_to_a_viewer_that_asked() {
        // ADR 0034: the native viewer never asks and must never get the new messages; the
        // request reaches only a helper that encodes video.
        for asks in [false, true] {
            for encodes in [false, true] {
                let (d, fake, mut rx) = with_helpers();
                *fake.video.lock().unwrap() = encodes;
                let d = Arc::new(d);
                d.grant(grant(DesktopMode::View, 1), NOW).unwrap();
                let (mut v, task) = connect(&d, VIEWER, 1).await;
                v.targets().await;
                let (_, _, mut h) = next_stream(&mut rx).await;
                let want = ToAgent::Video {
                    width: 1280,
                    quality: devicemesh_protocol::Quality::Balanced,
                };
                if asks {
                    v.send(want.clone()).await;
                    if encodes {
                        let body = read_body(&mut h, Limit::PIPE).await.unwrap().unwrap();
                        assert_eq!(ToAgent::decode(&body).unwrap(), want);
                    } else {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
                let video = ToViewer::Video {
                    width: 1280,
                    height: 720,
                    key: true,
                    data: vec![0, 0, 0, 1, 0x65],
                };
                let marker = ToViewer::Screen {
                    width: 800,
                    height: 600,
                };
                for m in [ToViewer::InputBlocked, video.clone(), marker.clone()] {
                    write_body(&mut h, &m.encode().unwrap(), Limit::PIPE)
                        .await
                        .unwrap();
                }
                let mut got = Vec::new();
                while got.last() != Some(&marker) {
                    got.push(v.next().await.unwrap());
                }
                let expected = if asks {
                    vec![ToViewer::InputBlocked, video, marker]
                } else {
                    vec![marker]
                };
                assert_eq!(got, expected, "asks {asks}, encodes {encodes}");
                drop(v);
                task.await.unwrap().unwrap();
                assert!(
                    read_body(&mut h, Limit::PIPE).await.unwrap().is_none(),
                    "nothing more reaches the helper"
                );
            }
        }
    }

    #[tokio::test]
    async fn text_requests_reach_only_a_helper_that_knows_them_in_control_mode() {
        let typed = ToAgent::Type {
            text: "Əli şəhərə gəldi\nПривет".into(),
        };
        for (mode, knows) in [
            (DesktopMode::Control, true),
            (DesktopMode::Control, false),
            (DesktopMode::View, true),
        ] {
            let (d, fake, mut rx) = with_helpers();
            *fake.text.lock().unwrap() = knows;
            let d = Arc::new(d);
            d.grant(grant(mode, 1), NOW).unwrap();
            let (mut v, task) = connect(&d, VIEWER, 1).await;
            v.targets().await;
            let (_, _, mut h) = next_stream(&mut rx).await;
            // A reply the viewer did not ask for stays on the device.
            let unasked = ToViewer::Text(TextReply::Clipboard {
                text: "secret".into(),
                cut: false,
            });
            let marker = ToViewer::Screen {
                width: 800,
                height: 600,
            };
            for m in [&unasked, &marker] {
                write_body(&mut h, &m.encode().unwrap(), Limit::PIPE)
                    .await
                    .unwrap();
            }
            assert_eq!(
                v.next().await,
                Some(marker.clone()),
                "the unasked text stays"
            );
            v.send(typed.clone()).await;
            v.send(ToAgent::ReadClipboard).await;
            match (mode, knows) {
                (DesktopMode::Control, true) => {
                    for want in [typed.clone(), ToAgent::ReadClipboard] {
                        let body = read_body(&mut h, Limit::PIPE).await.unwrap().unwrap();
                        assert_eq!(ToAgent::decode(&body).unwrap(), want);
                    }
                    let reply = ToViewer::Text(TextReply::Clipboard {
                        text: "ə".into(),
                        cut: false,
                    });
                    for m in [
                        ToViewer::Text(TextReply::Typed),
                        reply.clone(),
                        marker.clone(),
                    ] {
                        write_body(&mut h, &m.encode().unwrap(), Limit::PIPE)
                            .await
                            .unwrap();
                    }
                    let mut got = Vec::new();
                    while got.last() != Some(&marker) {
                        got.push(v.next().await.unwrap());
                    }
                    assert_eq!(got, vec![ToViewer::Text(TextReply::Typed), reply, marker]);
                }
                (DesktopMode::Control, false) => {
                    // The agent answers for a helper that does not know them.
                    for _ in 0..2 {
                        assert_eq!(v.next().await, Some(ToViewer::Text(TextReply::OldHelper)));
                    }
                }
                _ => {
                    write_body(&mut h, &marker.encode().unwrap(), Limit::PIPE)
                        .await
                        .unwrap();
                    assert_eq!(v.next().await, Some(marker));
                }
            }
            drop(v);
            task.await.unwrap().unwrap();
            assert!(
                read_body(&mut h, Limit::PIPE).await.unwrap().is_none(),
                "nothing more reaches the helper ({mode:?}, {knows})"
            );
        }
    }

    #[tokio::test]
    async fn view_mode_drops_input_and_control_mode_passes_it() {
        for (mode, passes) in [(DesktopMode::View, false), (DesktopMode::Control, true)] {
            let (d, mut rx) = with_helper();
            let d = Arc::new(d);
            d.grant(grant(mode, 1), NOW).unwrap();
            let (mut v, task) = connect(&d, VIEWER, 1).await;
            let (_, start, mut h) = next_stream(&mut rx).await;
            assert!(matches!(start, ToHelper::Start { mode: m, .. } if m == mode));
            let click = ToAgent::Button {
                button: Button::Left,
                down: true,
            };
            v.send(click.clone()).await;
            drop(v);
            task.await.unwrap().unwrap();
            let got = read_body(&mut h, Limit::PIPE).await.unwrap();
            assert_eq!(got.is_some(), passes, "{mode:?}");
            if let Some(body) = got {
                assert_eq!(ToAgent::decode(&body).unwrap(), click);
            }
        }
    }

    #[tokio::test]
    async fn a_select_of_another_monitor_goes_to_the_same_helper() {
        let (d, mut rx) = with_helper();
        let d = Arc::new(d);
        d.grant(grant(DesktopMode::Control, 1), NOW).unwrap();
        let (mut v, task) = connect(&d, VIEWER, 1).await;
        v.targets().await;
        let (_, _, mut h) = next_stream(&mut rx).await;
        v.send(ToAgent::Select {
            session: CONSOLE,
            monitor: CONSOLE_OTHER,
        })
        .await;
        let body = read_body(&mut h, Limit::PIPE).await.unwrap().unwrap();
        assert_eq!(
            ToHelper::decode(&body).unwrap(),
            ToHelper::Monitor { id: CONSOLE_OTHER }
        );
        // The helper answers with the new size, and the viewer gets it on the same stream.
        screen(&mut h, 1024).await;
        assert_eq!(
            v.next().await,
            Some(ToViewer::Screen {
                width: 1024,
                height: 600
            })
        );
        assert!(rx.try_recv().is_err(), "no second stream was opened");
        drop(v);
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_select_of_another_session_starts_its_helper_then_closes_the_old_stream() {
        let (d, mut rx) = with_helper();
        let d = Arc::new(d);
        d.grant(grant(DesktopMode::Control, 1), NOW).unwrap();
        let (mut v, task) = connect(&d, VIEWER, 1).await;
        v.targets().await;
        let (_, _, mut old) = next_stream(&mut rx).await;
        v.send(ToAgent::Select {
            session: OTHER,
            monitor: OTHER_SECOND,
        })
        .await;
        let (session, start, mut new) = next_stream(&mut rx).await;
        assert_eq!(session, OTHER);
        assert_eq!(
            start,
            ToHelper::Start {
                session_id: Uuid::from_u128(1),
                mode: DesktopMode::Control,
                monitor: OTHER_SECOND,
            }
        );
        // The old stream ends: the helper reads the end of it.
        assert_eq!(read_body(&mut old, Limit::PIPE).await.unwrap(), None);
        // The old helper's screen no longer reaches the viewer; the new one does.
        let _ = write_body(
            &mut old,
            &ToViewer::Screen {
                width: 1,
                height: 1,
            }
            .encode()
            .unwrap(),
            Limit::PIPE,
        )
        .await;
        screen(&mut new, 640).await;
        assert_eq!(
            v.next().await,
            Some(ToViewer::Screen {
                width: 640,
                height: 600
            })
        );
        // Input goes to the new session's helper.
        let key = ToAgent::Key {
            code: 4,
            down: true,
        };
        v.send(key.clone()).await;
        let body = read_body(&mut new, Limit::PIPE).await.unwrap().unwrap();
        assert_eq!(ToAgent::decode(&body).unwrap(), key);
        drop(v);
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn select_works_in_view_mode_and_input_is_still_dropped() {
        let (d, mut rx) = with_helper();
        let d = Arc::new(d);
        d.grant(grant(DesktopMode::View, 1), NOW).unwrap();
        let (mut v, task) = connect(&d, VIEWER, 1).await;
        v.targets().await;
        let (_, _, mut h) = next_stream(&mut rx).await;
        v.send(ToAgent::MouseMove { x: 1, y: 1 }).await;
        v.send(ToAgent::Select {
            session: CONSOLE,
            monitor: CONSOLE_OTHER,
        })
        .await;
        v.send(ToAgent::Key {
            code: 4,
            down: true,
        })
        .await;
        v.send(ToAgent::Select {
            session: OTHER,
            monitor: OTHER_PRIMARY,
        })
        .await;
        // The first helper got only the monitor switch, then its stream closed.
        let body = read_body(&mut h, Limit::PIPE).await.unwrap().unwrap();
        assert_eq!(
            ToHelper::decode(&body).unwrap(),
            ToHelper::Monitor { id: CONSOLE_OTHER }
        );
        assert_eq!(read_body(&mut h, Limit::PIPE).await.unwrap(), None);
        let (session, start, mut new) = next_stream(&mut rx).await;
        assert_eq!(session, OTHER);
        assert_eq!(
            start,
            ToHelper::Start {
                session_id: Uuid::from_u128(1),
                mode: DesktopMode::View,
                monitor: OTHER_PRIMARY,
            }
        );
        v.send(ToAgent::Button {
            button: Button::Left,
            down: true,
        })
        .await;
        drop(v);
        task.await.unwrap().unwrap();
        assert_eq!(read_body(&mut new, Limit::PIPE).await.unwrap(), None);
    }

    #[tokio::test]
    async fn an_unknown_target_or_a_failed_open_resends_targets_and_keeps_the_stream() {
        let (d, fake, mut rx) = with_helpers();
        let d = Arc::new(d);
        d.grant(grant(DesktopMode::Control, 1), NOW).unwrap();
        let (mut v, task) = connect(&d, VIEWER, 1).await;
        v.targets().await;
        let (_, _, mut h) = next_stream(&mut rx).await;
        for (session, monitor) in [(9, 0), (CONSOLE, OTHER_PRIMARY), (OTHER, CONSOLE_PRIMARY)] {
            v.send(ToAgent::Select { session, monitor }).await;
            v.targets().await;
        }
        // The other session's helper does not answer: the old stream stays.
        fake.dead.lock().unwrap().insert(OTHER);
        v.send(ToAgent::Select {
            session: OTHER,
            monitor: OTHER_PRIMARY,
        })
        .await;
        v.targets().await;
        assert!(rx.try_recv().is_err());
        let key = ToAgent::Key {
            code: 4,
            down: true,
        };
        v.send(key.clone()).await;
        let body = read_body(&mut h, Limit::PIPE).await.unwrap().unwrap();
        assert_eq!(ToAgent::decode(&body).unwrap(), key);
        drop(v);
        task.await.unwrap().unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn changed_targets_reach_the_viewer_again() {
        let (d, fake, mut rx) = with_helpers();
        let d = Arc::new(d);
        d.grant(grant(DesktopMode::View, 1), NOW).unwrap();
        let (mut v, task) = connect(&d, VIEWER, 1).await;
        v.targets().await;
        let _h = helper_start(&mut rx).await;
        let mut changed = two_sessions();
        changed[1].monitors.push(monitor(22, false));
        *fake.targets.lock().unwrap() = changed.clone();
        tokio::time::sleep(TARGETS_POLL * 2).await;
        assert_eq!(v.next().await, Some(ToViewer::Targets(changed)));
        drop(v);
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn targets_from_a_helper_are_not_passed_on() {
        let (d, mut rx) = with_helper();
        let d = Arc::new(d);
        d.grant(grant(DesktopMode::View, 1), NOW).unwrap();
        let (mut v, task) = connect(&d, VIEWER, 1).await;
        v.targets().await;
        let mut h = helper_start(&mut rx).await;
        let fake = ToViewer::Targets(Vec::new()).encode().unwrap();
        write_body(&mut h, &fake, Limit::PIPE).await.unwrap();
        screen(&mut h, 800).await;
        assert_eq!(
            v.next().await,
            Some(ToViewer::Screen {
                width: 800,
                height: 600
            })
        );
        drop(v);
        task.await.unwrap().unwrap();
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
        v.targets().await;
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
        v.targets().await;
        let mut h = helper_start(&mut rx).await;
        let stop = ToViewer::End(EndReason::StoppedAtDevice).encode().unwrap();
        write_body(&mut h, &stop, Limit::PIPE).await.unwrap();
        assert_eq!(
            v.next().await,
            Some(ToViewer::End(EndReason::StoppedAtDevice))
        );
        task.await.unwrap().unwrap();

        // No helper table, no targets, or the console's helper does not answer.
        let d = Arc::new(Desktop::new(true, None));
        d.grant(grant(DesktopMode::View, 1), NOW).unwrap();
        let (mut v, _task) = connect(&d, VIEWER, 1).await;
        assert_eq!(v.next().await, Some(ToViewer::End(EndReason::HelperGone)));

        let (d, fake, _rx) = with_helpers();
        let d = Arc::new(d);
        fake.targets.lock().unwrap().clear();
        d.grant(grant(DesktopMode::View, 1), NOW).unwrap();
        let (mut v, _task) = connect(&d, VIEWER, 1).await;
        assert_eq!(v.next().await, Some(ToViewer::End(EndReason::HelperGone)));

        let (d, fake, _rx) = with_helpers();
        let d = Arc::new(d);
        fake.dead.lock().unwrap().insert(CONSOLE);
        d.grant(grant(DesktopMode::View, 1), NOW).unwrap();
        let (mut v, _task) = connect(&d, VIEWER, 1).await;
        v.targets().await;
        assert_eq!(v.next().await, Some(ToViewer::End(EndReason::HelperGone)));
    }

    #[tokio::test(start_paused = true)]
    async fn thirty_minutes_without_input_ends_the_session() {
        let (d, mut rx) = with_helper();
        let d = Arc::new(d);
        d.grant(grant(DesktopMode::Control, 1), NOW).unwrap();
        let (mut v, task) = connect(&d, VIEWER, 1).await;
        v.targets().await;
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
        write_body(&mut v.to_agent, &[0xff], Limit::DESKTOP)
            .await
            .unwrap();
        assert!(task.await.unwrap().is_err());

        d.grant(grant(DesktopMode::View, 2), NOW).unwrap();
        let (mut v, task) = connect(&d, VIEWER, 2).await;
        v.targets().await;
        let mut h = helper_start(&mut rx).await;
        write_body(&mut h, &[0x02, 0], Limit::PIPE).await.unwrap();
        assert_eq!(v.next().await, Some(ToViewer::End(EndReason::HelperGone)));
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn an_unchecked_viewer_with_a_large_hello_gets_nothing() {
        let desktop = Desktop::new(true, None);
        let (viewer_end, agent_end) = duplex(64);
        let (from_viewer, to_viewer) = tokio::io::split(agent_end);
        let (mut v_read, mut v_write) = tokio::io::split(viewer_end);
        v_write
            .write_all(&(Limit::FIRST.max() as u32 + 1).to_be_bytes())
            .await
            .unwrap();
        // Refused at the length, not after waiting HELLO_WAIT for 4 KiB that never come.
        let out = tokio::time::timeout(
            Duration::from_secs(2),
            desktop.session(ViewerKey([9; 32]), to_viewer, from_viewer, || 0),
        )
        .await
        .expect("refused at once");
        assert_eq!(out, Err("no Hello from the viewer".into()));
        let mut rest = Vec::new();
        v_read.read_to_end(&mut rest).await.unwrap();
        assert!(rest.is_empty());
    }

    #[tokio::test]
    async fn input_during_a_large_frame_does_not_break_the_stream() {
        let (d, mut rx) = with_helper();
        let d = Arc::new(d);
        d.grant(grant(DesktopMode::Control, 1), NOW).unwrap();
        let (mut v, task) = connect(&d, VIEWER, 1).await;
        v.targets().await;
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
                write_body(
                    &mut to_agent,
                    &ToAgent::MouseMove { x, y: 0 }.encode(),
                    Limit::DESKTOP,
                )
                .await
                .unwrap();
                tokio::task::yield_now().await;
            }
            to_agent
        });
        let got = read_body(&mut v.from_agent, Limit::DESKTOP)
            .await
            .unwrap()
            .unwrap();
        let same = ToViewer::decode(&got).unwrap() == frame;
        assert!(same, "the frame reached the viewer broken");
        let _h = helper.await.unwrap();
        drop(mover.await.unwrap());
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn the_consent_setting_goes_to_the_helper_before_start() {
        for consent in [Consent::Ask, Consent::Allow] {
            let (d, _fake, mut rx) = with_targets(two_sessions(), consent);
            let d = Arc::new(d);
            d.grant(grant(DesktopMode::Control, 1), NOW).unwrap();
            let (mut v, task) = connect(&d, VIEWER, 1).await;
            v.targets().await;
            let (session, got, start, _h) = next_stream_consent(&mut rx).await;
            assert_eq!((session, got), (CONSOLE, consent));
            assert!(matches!(start, ToHelper::Start { .. }));
            // A switch to the other session sends the setting to that helper too.
            v.send(ToAgent::Select {
                session: OTHER,
                monitor: OTHER_PRIMARY,
            })
            .await;
            let (session, got, _, _h2) = next_stream_consent(&mut rx).await;
            assert_eq!((session, got), (OTHER, consent));
            drop(v);
            task.await.unwrap().unwrap();
        }
    }

    #[tokio::test]
    async fn with_ask_the_sign_in_screen_is_never_streamed() {
        // Nobody is signed in: only the sign-in screen is there.
        let (d, _fake, mut rx) = with_targets(vec![sign_in()], Consent::Ask);
        let d = Arc::new(d);
        d.grant(grant(DesktopMode::View, 1), NOW).unwrap();
        let (mut v, task) = connect(&d, VIEWER, 1).await;
        assert_eq!(
            v.next().await,
            Some(ToViewer::End(EndReason::SignInNotAllowed))
        );
        task.await.unwrap().unwrap();
        assert!(rx.try_recv().is_err(), "no stream to the sign-in screen");

        // The sign-in screen first in the list: the session starts on another one, and a
        // select of the sign-in screen ends the session with the reason.
        let mut targets = vec![sign_in()];
        targets.extend(two_sessions());
        let (d, _fake, mut rx) = with_targets(targets.clone(), Consent::Ask);
        let d = Arc::new(d);
        d.grant(grant(DesktopMode::Control, 1), NOW).unwrap();
        let (mut v, task) = connect(&d, VIEWER, 1).await;
        assert_eq!(v.next().await, Some(ToViewer::Targets(targets)));
        let (session, _, _h) = next_stream(&mut rx).await;
        assert_eq!(session, CONSOLE);
        v.send(ToAgent::Select {
            session: 0,
            monitor: 1,
        })
        .await;
        assert_eq!(
            v.next().await,
            Some(ToViewer::End(EndReason::SignInNotAllowed))
        );
        task.await.unwrap().unwrap();
        assert!(rx.try_recv().is_err(), "no stream to the sign-in screen");
    }

    #[tokio::test]
    async fn with_allow_the_sign_in_screen_is_streamed() {
        let (d, _fake, mut rx) = with_targets(vec![sign_in()], Consent::Allow);
        let d = Arc::new(d);
        d.grant(grant(DesktopMode::View, 1), NOW).unwrap();
        let (mut v, task) = connect(&d, VIEWER, 1).await;
        assert_eq!(v.next().await, Some(ToViewer::Targets(vec![sign_in()])));
        let (session, consent, _, _h) = next_stream_consent(&mut rx).await;
        assert_eq!((session, consent), (0, Consent::Allow));
        drop(v);
        task.await.unwrap().unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn with_ask_a_session_that_turns_into_the_sign_in_screen_ends() {
        let (d, fake, mut rx) = with_targets(two_sessions(), Consent::Ask);
        let d = Arc::new(d);
        d.grant(grant(DesktopMode::View, 1), NOW).unwrap();
        let (mut v, task) = connect(&d, VIEWER, 1).await;
        v.targets().await;
        let _h = helper_start(&mut rx).await;
        fake.targets.lock().unwrap()[1].kind = SessionKind::SignIn;
        tokio::time::sleep(TARGETS_POLL * 2).await;
        assert_eq!(
            v.next().await,
            Some(ToViewer::End(EndReason::SignInNotAllowed))
        );
        task.await.unwrap().unwrap();
    }

    #[test]
    fn a_file_grant_is_used_once_and_only_by_its_sender() {
        use devicemesh_protocol::{FileGrant, FileName, PeerHello, PeerKey};
        let (desktop, _, _) = with_helpers();
        let id = Uuid::new_v4();
        let name = FileName::new("a.pdf").unwrap();
        let grant = FileGrant {
            sender: PeerKey([5; 32]),
            transfer_id: id,
            name,
            expires_at: 10_000,
            folder: devicemesh_protocol::Folder::Downloads,
        };
        let hello = PeerHello {
            transfer_id: id,
            name,
            size: 3,
        };
        assert_eq!(desktop.file_grant(grant, 1_000), Ok("file grant"));
        assert!(
            desktop
                .take_file_grant(&PeerKey([6; 32]), &hello, 2_000)
                .is_err()
        );
        assert_eq!(
            desktop.take_file_grant(&PeerKey([5; 32]), &hello, 2_000),
            Ok(devicemesh_protocol::Folder::Downloads)
        );
        // A grant for another folder gives that folder back.
        let docs = FileGrant {
            folder: devicemesh_protocol::Folder::Documents,
            transfer_id: Uuid::new_v4(),
            ..grant
        };
        let docs_hello = PeerHello {
            transfer_id: docs.transfer_id,
            ..hello
        };
        desktop.file_grant(docs, 1_000).unwrap();
        assert_eq!(
            desktop.take_file_grant(&PeerKey([5; 32]), &docs_hello, 2_000),
            Ok(devicemesh_protocol::Folder::Documents)
        );
        assert!(
            desktop
                .take_file_grant(&PeerKey([5; 32]), &hello, 2_000)
                .is_err(),
            "once"
        );
        // Off: no grant is stored.
        let off = Desktop::new(false, None);
        assert!(off.file_grant(grant, 1_000).is_err());
    }

    /// The helper's side of a screenshot: one body.
    async fn helper_says(h: &mut DuplexStream, msg: &ToViewer) {
        write_body(h, &msg.encode().unwrap(), Limit::PIPE)
            .await
            .unwrap();
    }

    fn tiles(at: &[(u16, u16)]) -> ToViewer {
        use devicemesh_protocol::Tile;
        ToViewer::Frame {
            number: 1,
            tiles: at
                .iter()
                .map(|&(x, y)| Tile {
                    x,
                    y,
                    w: 64,
                    h: 64,
                    zstd: vec![1, 2, 3],
                })
                .collect(),
        }
    }

    /// The bodies the agent wrote for the bot, decoded.
    async fn written(mut bytes: &[u8]) -> Vec<ToViewer> {
        let mut out = Vec::new();
        while let Some(b) = read_body(&mut bytes, Limit::DESKTOP).await.unwrap() {
            out.push(ToViewer::decode(&b).unwrap());
        }
        out
    }

    #[tokio::test]
    async fn a_screenshot_takes_the_console_primary_monitor_once_its_tiles_cover_it() {
        let (desktop, mut rx) = with_helper();
        let desktop = Arc::new(desktop);
        let d = desktop.clone();
        let task = tokio::spawn(async move {
            let mut out = Vec::new();
            let r = d.screenshot(&mut out).await;
            (r, out)
        });
        let (session, consent, start, mut h) = next_stream_consent(&mut rx).await;
        assert_eq!((session, consent), (CONSOLE, Consent::Ask));
        let ToHelper::Start { mode, monitor, .. } = start else {
            panic!("no Start");
        };
        assert_eq!((mode, monitor), (DesktopMode::View, CONSOLE_PRIMARY));
        // 130 × 70: three columns and two rows of tiles, in two frames.
        helper_says(
            &mut h,
            &ToViewer::Screen {
                width: 130,
                height: 70,
            },
        )
        .await;
        helper_says(&mut h, &tiles(&[(0, 0), (64, 0), (128, 0), (0, 64)])).await;
        helper_says(&mut h, &tiles(&[(64, 64), (128, 64)])).await;
        let (r, out) = task.await.unwrap();
        let (w, hh, size, sha) = r.unwrap();
        assert_eq!((w, hh, size), (130, 70, out.len() as u64));
        use sha2::Digest;
        assert_eq!(<[u8; 32]>::from(sha2::Sha256::digest(&out)), sha);
        let got = written(&out).await;
        assert_eq!(got.len(), 3);
        assert_eq!(
            got[0],
            ToViewer::Screen {
                width: 130,
                height: 70
            }
        );
        // The stream to the helper is closed, and the next screenshot or session may run.
        let mut rest = Vec::new();
        assert_eq!(h.read_to_end(&mut rest).await.unwrap(), 0);
        assert!(desktop.running.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn a_picked_screenshot_takes_that_monitor_of_that_session() {
        use devicemesh_protocol::ShotPick;
        let (desktop, mut rx) = with_helper();
        let pick = ShotPick {
            session: OTHER,
            monitor: Some(OTHER_SECOND),
        };
        let task = tokio::spawn(async move {
            let mut out = Vec::new();
            let r = desktop.screenshot_of(Some(pick), &mut out).await;
            (r, out)
        });
        let (session, start, mut h) = next_stream(&mut rx).await;
        assert_eq!(session, OTHER);
        let ToHelper::Start { mode, monitor, .. } = start else {
            panic!("no Start");
        };
        assert_eq!((mode, monitor), (DesktopMode::View, OTHER_SECOND));
        let screen = ToViewer::Screen {
            width: 64,
            height: 64,
        };
        helper_says(&mut h, &screen).await;
        helper_says(&mut h, &tiles(&[(0, 0)])).await;
        let (r, out) = task.await.unwrap();
        assert_eq!(r.unwrap().0, 64);
        assert_eq!(written(&out).await, vec![screen, tiles(&[(0, 0)])]);
    }

    #[tokio::test]
    async fn a_pick_that_is_not_there_or_the_sign_in_screen_with_ask_is_refused() {
        use devicemesh_protocol::ShotPick;
        let (desktop, fake, _rx) = with_helpers();
        let mut out = Vec::new();
        for pick in [
            ShotPick {
                session: 99,
                monitor: None,
            },
            ShotPick {
                session: CONSOLE,
                monitor: Some(999),
            },
        ] {
            let r = desktop.screenshot_of(Some(pick), &mut out).await;
            assert_eq!(r, Err(SHOT_GONE.into()), "{pick:?}");
        }
        fake.targets.lock().unwrap().push(sign_in());
        let pick = ShotPick {
            session: 0,
            monitor: Some(1),
        };
        let r = desktop.screenshot_of(Some(pick), &mut out).await;
        assert_eq!(r, Err(SHOT_SIGN_IN.into()));
        assert!(out.is_empty());
        assert!(desktop.running.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn all_screens_come_as_one_picture_laid_out_as_on_the_desktop() {
        use devicemesh_protocol::ShotPick;
        let (desktop, fake, mut rx) = with_helpers();
        {
            let mut t = fake.targets.lock().unwrap();
            let console = &mut t[1].monitors;
            // The other monitor is left of the primary one, a little lower.
            console[0].x = -128;
            console[0].y = 10;
            console[0].width = 128;
            console[0].height = 64;
            console[1].width = 64;
            console[1].height = 64;
        }
        let pick = ShotPick {
            session: CONSOLE,
            monitor: None,
        };
        let task = tokio::spawn(async move {
            let mut out = Vec::new();
            let r = desktop.screenshot_of(Some(pick), &mut out).await;
            (r, out)
        });
        let (session, start, mut h) = next_stream(&mut rx).await;
        assert_eq!(session, CONSOLE);
        let ToHelper::Start { monitor, .. } = start else {
            panic!("no Start");
        };
        assert_eq!(monitor, CONSOLE_OTHER);
        let first = ToViewer::Screen {
            width: 128,
            height: 64,
        };
        helper_says(&mut h, &first).await;
        helper_says(&mut h, &tiles(&[(0, 0), (64, 0)])).await;
        // The agent asks for the next monitor on the same stream: one question at the device.
        let body = read_body(&mut h, Limit::PIPE).await.unwrap().unwrap();
        assert_eq!(
            ToHelper::decode(&body).unwrap(),
            ToHelper::Monitor {
                id: CONSOLE_PRIMARY
            }
        );
        // A late frame of the first monitor is not part of the second.
        helper_says(&mut h, &tiles(&[(64, 0)])).await;
        let second = ToViewer::Screen {
            width: 64,
            height: 64,
        };
        helper_says(&mut h, &second).await;
        helper_says(&mut h, &tiles(&[(0, 0)])).await;
        let (r, out) = task.await.unwrap();
        let (w, hh, size, _) = r.unwrap();
        assert_eq!((w, hh, size), (192, 74, out.len() as u64));
        assert_eq!(
            written(&out).await,
            vec![
                ToViewer::Screen {
                    width: 192,
                    height: 74
                },
                // The other monitor at (0, 10), the primary at (128, 0).
                tiles(&[(0, 10), (64, 10)]),
                tiles(&[(128, 0)]),
            ]
        );
    }

    #[test]
    fn screens_that_overlap_go_side_by_side_and_a_huge_desktop_is_refused() {
        let m = |id, x, width| Monitor {
            id,
            name: String::new(),
            x,
            y: 0,
            width,
            height: 1000,
            primary: false,
        };
        // Scaled places: the second starts inside the first.
        let (a, b) = (m(1, 0, 2880), m(2, 1440, 1920));
        let l = layout(&[&b, &a]).unwrap();
        assert_eq!((l.width, l.height), (4800, 1000));
        assert_eq!(l.at, vec![(1, 0, 0), (2, 2880, 0)]);
        // Side by side with a gap: the gap stays.
        let (a, b) = (m(1, -100, 100), m(2, 50, 100));
        let l = layout(&[&a, &b]).unwrap();
        assert_eq!((l.width, l.at.clone()), (250, vec![(1, 0, 0), (2, 150, 0)]));
        // Three 4K monitors: too large for one picture.
        let big: Vec<Monitor> = (0..3)
            .map(|i| m(i, i32::try_from(i).unwrap() * 3840, 3840))
            .collect();
        let refs: Vec<&Monitor> = big.iter().collect();
        let why = layout(&refs).err().unwrap();
        assert!(why.starts_with(SHOT_ALL_TOO_LARGE), "{why}");
    }

    #[tokio::test]
    async fn a_new_screen_size_starts_the_picture_again() {
        let (desktop, mut rx) = with_helper();
        let task = tokio::spawn(async move {
            let mut out = Vec::new();
            let r = desktop.screenshot(&mut out).await;
            (r, out)
        });
        let mut h = helper_start(&mut rx).await;
        helper_says(
            &mut h,
            &ToViewer::Screen {
                width: 128,
                height: 64,
            },
        )
        .await;
        helper_says(&mut h, &tiles(&[(0, 0)])).await;
        helper_says(
            &mut h,
            &ToViewer::Screen {
                width: 64,
                height: 64,
            },
        )
        .await;
        helper_says(&mut h, &tiles(&[(0, 0)])).await;
        let (r, out) = task.await.unwrap();
        assert_eq!(r.unwrap().0, 64);
        assert_eq!(
            written(&out).await,
            vec![
                ToViewer::Screen {
                    width: 64,
                    height: 64
                },
                tiles(&[(0, 0)])
            ]
        );
    }

    #[tokio::test]
    async fn a_screenshot_needs_remote_desktop_and_a_session_with_a_screen() {
        let mut out = Vec::new();
        let off = Desktop::new(false, None);
        assert_eq!(off.screenshot(&mut out).await, Err(SHOT_OFF.into()));
        let (d, _fake, mut rx) = with_targets(Vec::new(), Consent::Ask);
        assert_eq!(d.screenshot(&mut out).await, Err(SHOT_NO_SESSION.into()));
        // With `ask`, the sign-in screen is never captured: nobody there could answer.
        let (d, _fake, mut signin_rx) = with_targets(vec![sign_in()], Consent::Ask);
        assert_eq!(d.screenshot(&mut out).await, Err(SHOT_SIGN_IN.into()));
        assert!(rx.try_recv().is_err() && signin_rx.try_recv().is_err());
        assert!(out.is_empty());
    }

    #[tokio::test]
    async fn a_screenshot_waits_for_a_running_session_to_end() {
        let (desktop, _rx) = with_helper();
        *desktop.running.lock().unwrap() = Some(Uuid::from_u128(9));
        let mut out = Vec::new();
        assert_eq!(desktop.screenshot(&mut out).await, Err(SHOT_BUSY.into()));
        assert_eq!(*desktop.running.lock().unwrap(), Some(Uuid::from_u128(9)));
    }

    #[tokio::test]
    async fn a_no_at_the_device_or_a_helper_that_goes_away_fails_with_its_reason() {
        let (desktop, mut rx) = with_helper();
        let desktop = Arc::new(desktop);
        let d = desktop.clone();
        let task = tokio::spawn(async move { d.screenshot(&mut Vec::new()).await });
        let mut h = helper_start(&mut rx).await;
        helper_says(&mut h, &ToViewer::End(EndReason::DeniedAtDevice)).await;
        assert_eq!(
            task.await.unwrap(),
            Err("the person at the device said no".into())
        );
        let d = desktop.clone();
        let task = tokio::spawn(async move { d.screenshot(&mut Vec::new()).await });
        let mut h = helper_start(&mut rx).await;
        helper_says(
            &mut h,
            &ToViewer::Screen {
                width: 128,
                height: 64,
            },
        )
        .await;
        helper_says(&mut h, &tiles(&[(0, 0)])).await;
        drop(h);
        assert_eq!(task.await.unwrap(), Err(SHOT_HELPER_GONE.into()));
        assert!(desktop.running.lock().unwrap().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn a_screenshot_without_a_picture_ends_after_its_time_limit() {
        let (desktop, mut rx) = with_helper();
        let task = tokio::spawn(async move { desktop.screenshot(&mut Vec::new()).await });
        // The helper keeps the stream open and sends nothing (a dialog nobody answers).
        let _h = helper_start(&mut rx).await;
        assert_eq!(task.await.unwrap(), Err(SHOT_TIMEOUT.into()));
    }
}
