//! One remote desktop session, without a window (ADR 0026, Decisions 5 and 7).
//!
//! The viewer binds an iroh endpoint with its own key, dials the device key from the
//! [`ViewerLink`] with [`DESKTOP_ALPN`], opens one bidirectional stream and sends `Hello`. Then it
//! reads `Screen`, `Frame` and `End` from the agent and keeps the screen as RGBA pixels. Input goes
//! the other way, and only in `control` mode: in `view` mode the viewer drops it before the network.
//! Each body on the stream has a `u32` big-endian length in front.
//!
//! The agent first sends the sessions and monitors of the device (`Targets`, ADR 0027). The
//! viewer keeps the latest list, and [`Session::select`] asks for another one (also in `view`
//! mode). The agent answers a switch with a new `Screen`, which starts a new black screen.

use devicemesh_protocol::{
    DESKTOP_ALPN, DesktopMode, EndReason, MAX_DESKTOP_MESSAGE, Monitor, SessionKind,
    SignedViewerLink, SigningKey, TILE_SIZE, Target, Tile, ToAgent, ToViewer, ViewerLink,
};
use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, PublicKey, RelayMap, RelayMode, RelayUrl, SecretKey};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, watch};

/// The device must answer the dial this soon.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Largest screen width or height the viewer accepts: 8192 × 8192 RGBA is 256 MiB.
pub const MAX_SIDE: u16 = 8192;

/// Read a link the owner pasted or the OS passed. The error is a sentence for the owner.
/// This checks the form only; `devicemesh_view::trust::check_link` also checks the signature.
pub fn parse_link(text: &str) -> Result<SignedViewerLink, String> {
    let link = SignedViewerLink::parse(text).map_err(|e| {
        format!("This is not a DeviceMesh viewer link ({e}). Copy the whole link from the bot.")
    })?;
    target(&link.link)?;
    Ok(link)
}

/// The device key, its addresses and the relay of a link, as iroh takes them.
fn target(link: &ViewerLink) -> Result<(EndpointAddr, Option<RelayUrl>), String> {
    let key = PublicKey::from_bytes(link.device_key.as_bytes())
        .map_err(|_| "The device key in the link is not valid.".to_owned())?;
    let relay = match &link.relay {
        Some(text) => Some(
            text.parse::<RelayUrl>()
                .map_err(|_| "The relay address in the link is not valid.".to_owned())?,
        ),
        None => None,
    };
    let mut addr = link
        .addrs
        .iter()
        .fold(EndpointAddr::new(key), |a, s| a.with_ip_addr(*s));
    if let Some(url) = &relay {
        addr = addr.with_relay_url(url.clone());
    }
    Ok((addr, relay))
}

/// The target the agent starts on (ADR 0027, Decision 5), the same rule as the agent's: the
/// console session, else the first, and its primary monitor, else its first. Sessions without
/// monitors are skipped.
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

/// A session as the picker shows it: "ann (console)", or "sign-in screen" with nobody signed in.
pub fn target_label(t: &Target) -> String {
    let kind = match t.kind {
        SessionKind::Console => "console",
        SessionKind::Remote => "remote",
        SessionKind::Other => "other",
        SessionKind::SignIn => "sign-in screen",
    };
    if t.user.is_empty() {
        kind.to_owned()
    } else {
        format!("{} ({kind})", t.user)
    }
}

/// A monitor as the picker shows it: "DP-1 2560×1440 (primary)". A monitor of size 0×0 has no
/// known size and shows none: the Wayland helper's "Chosen at the device" (ADR 0028, Decision 4).
pub fn monitor_label(m: &Monitor) -> String {
    let name = if m.name.is_empty() {
        format!("Monitor {}", m.id)
    } else {
        m.name.clone()
    };
    let primary = if m.primary { " (primary)" } else { "" };
    if m.width == 0 || m.height == 0 {
        format!("{name}{primary}")
    } else {
        format!("{name} {}×{}{primary}", m.width, m.height)
    }
}

/// The shared monitor as RGBA rows, top to bottom. Starts black.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screen {
    width: u16,
    height: u16,
    rgba: Vec<u8>,
}

/// A tile after zstd, still BGRA.
pub struct Decoded {
    x: u16,
    y: u16,
    w: u16,
    h: u16,
    bgra: Vec<u8>,
}

/// Unpack one tile. The output size is fixed by `w × h × 4`, so a bad tile cannot use more memory.
pub fn decode_tile(tile: &Tile) -> Result<Decoded, String> {
    if tile.w == 0 || tile.h == 0 || tile.w > TILE_SIZE || tile.h > TILE_SIZE {
        return Err("The device sent a screen tile of a bad size.".into());
    }
    let len = usize::from(tile.w) * usize::from(tile.h) * 4;
    let bgra = zstd::bulk::decompress(&tile.zstd, len)
        .map_err(|_| "A screen tile from the device does not unpack.".to_owned())?;
    if bgra.len() != len {
        return Err("A screen tile from the device has the wrong length.".into());
    }
    Ok(Decoded {
        x: tile.x,
        y: tile.y,
        w: tile.w,
        h: tile.h,
        bgra,
    })
}

impl Screen {
    pub fn new(width: u16, height: u16) -> Result<Self, String> {
        if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
            return Err(format!(
                "The device sent a screen size of {width} × {height}, which the viewer cannot show."
            ));
        }
        let rgba = [0, 0, 0, 255].repeat(usize::from(width) * usize::from(height));
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    pub fn width(&self) -> u16 {
        self.width
    }

    pub fn height(&self) -> u16 {
        self.height
    }

    /// `width × height × 4` bytes, RGBA, alpha always 255.
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    /// The RGBA value at one point, `None` outside the screen.
    pub fn pixel(&self, x: u16, y: u16) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let i = (usize::from(y) * usize::from(self.width) + usize::from(x)) * 4;
        let p = self.rgba.get(i..i + 4)?;
        Some([p[0], p[1], p[2], p[3]])
    }

    /// Copy a tile into the screen, BGRA to RGBA. The part outside the screen is cut off.
    /// Alpha is set to 255: captured BGRA often has 0 there.
    pub fn put(&mut self, tile: &Decoded) {
        let (sw, sh) = (usize::from(self.width), usize::from(self.height));
        let (x, y, w, h) = (
            usize::from(tile.x),
            usize::from(tile.y),
            usize::from(tile.w),
            usize::from(tile.h),
        );
        if x >= sw || y >= sh {
            return;
        }
        let cols = w.min(sw - x);
        let rows = h.min(sh - y);
        for row in 0..rows {
            let src = &tile.bgra[row * w * 4..(row * w + cols) * 4];
            let start = ((y + row) * sw + x) * 4;
            let dst = &mut self.rgba[start..start + cols * 4];
            for (d, s) in dst
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(src.as_chunks::<4>().0)
            {
                *d = [s[2], s[1], s[0], 255];
            }
        }
    }

    /// [`decode_tile`] and [`Screen::put`].
    pub fn blit(&mut self, tile: &Tile) -> Result<(), String> {
        self.put(&decode_tile(tile)?);
        Ok(())
    }
}

/// Where a session is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Connecting,
    /// Dialed and `Hello` sent. The agent has not refused yet.
    Connected,
    Ended(Ended),
}

/// Why a session is over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ended {
    /// The agent sent `End`.
    Device(EndReason),
    /// The stream ended without `End`.
    Closed,
    /// The owner pressed Disconnect.
    Disconnected,
    /// The viewer could not connect, or the device sent something wrong.
    Failed(String),
}

impl Ended {
    /// A sentence for the owner.
    pub fn message(&self) -> String {
        match self {
            Ended::Device(EndReason::Denied) => "The device refused the session. A link works once and for 10 minutes, and only one session runs at a time.".into(),
            Ended::Device(EndReason::Idle) => "The session ended after 30 minutes without input.".into(),
            Ended::Device(EndReason::StoppedByOwner) => "The session was stopped from Telegram.".into(),
            Ended::Device(EndReason::StoppedAtDevice) => "The person at the device stopped the session.".into(),
            Ended::Device(EndReason::HelperGone) => "Remote desktop is not running for the user signed in on the device.".into(),
            Ended::Device(EndReason::DeniedAtDevice) => "The person at the device pressed Deny.".into(),
            Ended::Device(EndReason::NotAnswered) => "Nobody at the device answered within 30 seconds, so the session was denied.".into(),
            Ended::Device(EndReason::SignInNotAllowed) => "The sign-in screen, the lock screen and UAC prompts can be shared only when the device allows sessions without asking (remote_desktop_consent = \"allow\" on the device).".into(),
            Ended::Device(EndReason::NoPortal) => "The Wayland desktop on the device offers no screen sharing portal for this mode, or it did not start. Control needs the RemoteDesktop portal (GNOME, KDE Plasma); sway and other wlroots desktops allow view only.".into(),
            Ended::Closed => "The connection to the device closed.".into(),
            Ended::Disconnected => "You disconnected.".into(),
            Ended::Failed(text) => text.clone(),
        }
    }
}

/// A changed part of the screen, in screen pixels: `[x, y, w, h]`.
pub type Area = [u16; 4];

/// Damage entries kept, a few full screens of tiles: a reader further behind redraws all.
const MAX_DAMAGE: usize = 8192;

/// The tiles of the last frames, so a reader redraws only what changed since it last looked.
#[derive(Clone, Debug, Default)]
pub struct Damage {
    /// `(screen_version, area)`, oldest first.
    areas: VecDeque<(u64, Area)>,
    /// A reader at an older version than this must redraw the whole screen.
    from: u64,
}

impl Damage {
    /// A new screen: everything before `version` is gone.
    fn reset(&mut self, version: u64) {
        self.areas.clear();
        self.from = version;
    }

    fn add(&mut self, version: u64, area: Area) {
        if self.areas.len() == MAX_DAMAGE
            && let Some((old, _)) = self.areas.pop_front()
        {
            self.from = self.from.max(old);
        }
        self.areas.push_back((version, area));
    }
}

/// Video frames kept for a reader that is behind (ADR 0034): about 4 seconds at 30 frames a
/// second, at most [`MAX_VIDEO_BYTES`].
const MAX_VIDEO_FRAMES: usize = 120;
const MAX_VIDEO_BYTES: usize = 16 * 1024 * 1024;

/// One H.264 frame from the device, in Annex B (ADR 0034).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoFrame {
    /// Goes up by one with each frame of the session.
    pub seq: u64,
    pub width: u16,
    pub height: u16,
    pub key: bool,
    pub data: Arc<[u8]>,
}

/// The last video frames, so a reader sends on what came since it last looked.
#[derive(Clone, Debug, Default)]
pub struct VideoLog {
    frames: VecDeque<VideoFrame>,
    bytes: usize,
    next: u64,
}

impl VideoLog {
    fn add(&mut self, width: u16, height: u16, key: bool, data: Vec<u8>) {
        self.next += 1;
        self.bytes += data.len();
        self.frames.push_back(VideoFrame {
            seq: self.next,
            width,
            height,
            key,
            data: data.into(),
        });
        while self.frames.len() > MAX_VIDEO_FRAMES || self.bytes > MAX_VIDEO_BYTES {
            match self.frames.pop_front() {
                Some(f) => self.bytes -= f.data.len(),
                None => break,
            }
        }
    }

    /// The number of the newest frame, 0 before the first.
    pub fn last(&self) -> u64 {
        self.next
    }

    /// The frames after `seq`, oldest first. When some of them are gone already, it starts at
    /// the oldest key frame kept, so a decoder never gets a frame without its reference; `None`
    /// when no such key frame is kept.
    pub fn since(&self, seq: u64) -> Option<Vec<VideoFrame>> {
        let gone = self.frames.front().is_some_and(|f| f.seq > seq + 1);
        let start = if gone {
            self.frames.iter().position(|f| f.key)?
        } else {
            self.frames
                .iter()
                .position(|f| f.seq > seq)
                .unwrap_or(self.frames.len())
        };
        Some(self.frames.iter().skip(start).cloned().collect())
    }
}

/// What the window reads.
#[derive(Clone, Debug)]
pub struct View {
    pub status: Status,
    /// `None` until the first `Screen`.
    pub screen: Option<Screen>,
    /// Number of the last `Frame` drawn.
    pub frame: Option<u32>,
    /// Goes up each time the screen changes, so the window uploads its texture only then.
    pub screen_version: u64,
    damage: Damage,
    /// The latest sessions and monitors from the agent; empty until the first `Targets`.
    pub targets: Vec<Target>,
    /// The session and monitor shown: the last pick, or the agent's default.
    pub selected: Option<(u32, u32)>,
    /// While a pick waits for its `Screen`: what was shown before. `Targets` in its place means
    /// the agent could not switch, so the pickers go back.
    switching_from: Option<Option<(u32, u32)>>,
    /// H.264 frames, after [`Session::ask_video`] (ADR 0034).
    pub video: VideoLog,
    /// The device said it dropped input: its OS does not let the helper send it (ADR 0034).
    pub input_blocked: bool,
}

impl View {
    /// What changed since the reader saw `version`. `None`: redraw the whole screen.
    pub fn changed_since(&self, version: u64) -> Option<Vec<Area>> {
        if version < self.damage.from || version > self.screen_version {
            return None;
        }
        Some(
            self.damage
                .areas
                .iter()
                .filter(|(v, _)| *v > version)
                .map(|(_, a)| *a)
                .collect(),
        )
    }

    fn pick(&mut self, session: u32, monitor: u32) {
        if self.switching_from.is_none() {
            self.switching_from = Some(self.selected);
        }
        self.selected = Some((session, monitor));
    }

    fn set_targets(&mut self, targets: Vec<Target>) {
        if let Some(before) = self.switching_from.take() {
            self.selected = before;
        }
        // Keep the pick while it still exists; else the agent shows its default.
        let kept = self.selected.filter(|&(s, m)| {
            targets
                .iter()
                .any(|t| t.session == s && t.monitors.iter().any(|x| x.id == m))
        });
        self.selected = kept.or_else(|| default_target(&targets));
        self.targets = targets;
    }
}

struct Shared {
    view: Mutex<View>,
    changed: watch::Sender<u64>,
    on_change: Box<dyn Fn() + Send + Sync>,
    inputs_sent: AtomicU64,
}

impl Shared {
    fn update(&self, f: impl FnOnce(&mut View)) {
        f(&mut self.view.lock().unwrap_or_else(PoisonError::into_inner));
        self.changed.send_modify(|n| *n += 1);
        (self.on_change)();
    }

    fn end(&self, ended: Ended) {
        self.update(|v| {
            if !matches!(v.status, Status::Ended(_)) {
                v.status = Status::Ended(ended);
            }
        });
    }
}

/// A running session. Dropping it disconnects.
pub struct Session {
    mode: DesktopMode,
    shared: Arc<Shared>,
    input: mpsc::UnboundedSender<ToAgent>,
    close: watch::Sender<bool>,
}

impl Session {
    /// Start a session on `rt`. `on_change` runs after each change, for example to repaint.
    pub fn start(
        rt: &tokio::runtime::Handle,
        key: &SigningKey,
        link: &ViewerLink,
        on_change: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let shared = Arc::new(Shared {
            view: Mutex::new(View {
                status: Status::Connecting,
                screen: None,
                frame: None,
                screen_version: 0,
                damage: Damage::default(),
                targets: Vec::new(),
                selected: None,
                switching_from: None,
                video: VideoLog::default(),
                input_blocked: false,
            }),
            changed: watch::channel(0).0,
            on_change: Box::new(on_change),
            inputs_sent: AtomicU64::new(0),
        });
        let (input, input_rx) = mpsc::unbounded_channel();
        let (close, close_rx) = watch::channel(false);
        rt.spawn(run(
            key.clone(),
            link.clone(),
            shared.clone(),
            input_rx,
            close_rx,
        ));
        Self {
            mode: link.mode,
            shared,
            input,
            close,
        }
    }

    pub fn mode(&self) -> DesktopMode {
        self.mode
    }

    /// Queue an input event. `false`: dropped, because the mode is `view`, the message is not
    /// input, or the session is over.
    pub fn send(&self, msg: ToAgent) -> bool {
        if !self.mode.allows_input() || !msg.is_input() {
            return false;
        }
        if matches!(self.status(), Status::Ended(_)) {
            return false;
        }
        self.input.send(msg).is_ok()
    }

    /// Say that this viewer reads `Video` and `InputBlocked`, and ask for H.264 at most `width`
    /// pixels across (0: tiles). Sent again, it asks for a key frame. Only for an agent that
    /// knows it (ADR 0034): an older one ends the session. `false`: the session is over.
    pub fn ask_video(&self, width: u16) -> bool {
        !matches!(self.status(), Status::Ended(_))
            && self.input.send(ToAgent::Video { width }).is_ok()
    }

    /// Ask the agent to show this monitor of this session. Works in `view` mode too: it is not
    /// input. `false`: not one of the latest targets, or the session is over. The agent answers
    /// with a new `Screen`, or with `Targets` again when it cannot switch.
    pub fn select(&self, session: u32, monitor: u32) -> bool {
        let known = self.shared.view.lock().is_ok_and(|v| {
            v.targets
                .iter()
                .any(|t| t.session == session && t.monitors.iter().any(|m| m.id == monitor))
        });
        if !known || matches!(self.status(), Status::Ended(_)) {
            return false;
        }
        if self
            .input
            .send(ToAgent::Select { session, monitor })
            .is_err()
        {
            return false;
        }
        self.shared.update(|v| v.pick(session, monitor));
        true
    }

    /// Read the view under its lock. Keep `f` short: the network task waits meanwhile.
    pub fn view<R>(&self, f: impl FnOnce(&View) -> R) -> R {
        f(&self
            .shared
            .view
            .lock()
            .unwrap_or_else(PoisonError::into_inner))
    }

    pub fn status(&self) -> Status {
        self.view(|v| v.status.clone())
    }

    /// Input bodies written to the stream so far.
    pub fn inputs_sent(&self) -> u64 {
        self.shared.inputs_sent.load(Ordering::Relaxed)
    }

    /// Wait until `done` is true for the view, or `limit` passes. Returns whether it became true.
    pub async fn wait_until(&self, limit: Duration, done: impl Fn(&View) -> bool) -> bool {
        let mut changes = self.shared.changed.subscribe();
        tokio::time::timeout(limit, async {
            loop {
                if self.view(&done) {
                    return;
                }
                if changes.changed().await.is_err() {
                    return;
                }
            }
        })
        .await
        .is_ok()
            && self.view(&done)
    }

    /// Close the connection. The status becomes `Ended(Disconnected)` unless it ended already.
    pub fn disconnect(&self) {
        self.close.send_replace(true);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.disconnect();
    }
}

async fn run(
    key: SigningKey,
    link: ViewerLink,
    shared: Arc<Shared>,
    mut input: mpsc::UnboundedReceiver<ToAgent>,
    mut close: watch::Receiver<bool>,
) {
    let (addr, relay) = match target(&link) {
        Ok(t) => t,
        Err(e) => return shared.end(Ended::Failed(e)),
    };
    let endpoint = match bind(&key, relay.as_ref()).await {
        Ok(ep) => ep,
        Err(e) => return shared.end(Ended::Failed(e)),
    };
    let ended = tokio::select! {
        ended = session(&endpoint, addr, &link, &shared, &mut input) => ended,
        _ = close.wait_for(|c| *c) => Ended::Disconnected,
    };
    shared.end(ended);
    endpoint.close().await;
}

/// The viewer endpoint: its own key, no address lookup, accepts nothing (like the bot's dialer).
async fn bind(key: &SigningKey, relay: Option<&RelayUrl>) -> Result<Endpoint, String> {
    let mode = relay.map_or(RelayMode::Disabled, |url| {
        RelayMode::Custom(RelayMap::from(url.clone()))
    });
    Endpoint::builder(presets::Minimal)
        .relay_mode(mode)
        .secret_key(SecretKey::from_bytes(&key.to_bytes()))
        .bind()
        .await
        .map_err(|e| format!("The viewer could not open a network socket: {e}"))
}

async fn session(
    endpoint: &Endpoint,
    addr: EndpointAddr,
    link: &ViewerLink,
    shared: &Shared,
    input: &mut mpsc::UnboundedReceiver<ToAgent>,
) -> Ended {
    let conn = match tokio::time::timeout(CONNECT_TIMEOUT, endpoint.connect(addr, DESKTOP_ALPN))
        .await
    {
        Ok(Ok(conn)) => conn,
        Ok(Err(e)) => return Ended::Failed(format!("The viewer could not reach the device: {e}")),
        Err(_) => {
            return Ended::Failed(
                "The device did not answer in 30 seconds. Check that it is on and online.".into(),
            );
        }
    };
    let (mut send, mut recv) = match conn.open_bi().await {
        Ok(streams) => streams,
        Err(e) => return Ended::Failed(format!("The device closed the connection: {e}")),
    };
    let hello = ToAgent::Hello {
        session_id: link.session_id,
    };
    if write_body(&mut send, &hello.encode()).await.is_err() {
        return Ended::Closed;
    }
    shared.update(|v| v.status = Status::Connected);

    // Reads and writes run side by side, never cancelled halfway through a body.
    let writer = async {
        while let Some(msg) = input.recv().await {
            if write_body(&mut send, &msg.encode()).await.is_err() {
                break;
            }
            if msg.is_input() {
                shared.inputs_sent.fetch_add(1, Ordering::Relaxed);
            }
        }
        std::future::pending::<()>().await;
    };
    let reader = async {
        loop {
            let body = match read_body(&mut recv).await {
                Ok(Some(body)) => body,
                Ok(None) | Err(_) => return Ended::Closed,
            };
            let msg = match ToViewer::decode(&body) {
                Ok(msg) => msg,
                Err(_) => return Ended::Failed("The device sent a message the viewer does not understand. Update the agent and the viewer.".into()),
            };
            if let Err(ended) = apply(shared, msg) {
                return ended;
            }
        }
    };
    tokio::select! {
        ended = reader => ended,
        () = writer => Ended::Closed,
    }
}

/// Apply one message from the agent. `Err`: the session is over.
fn apply(shared: &Shared, msg: ToViewer) -> Result<(), Ended> {
    match msg {
        ToViewer::Screen { width, height } => {
            let screen = Screen::new(width, height).map_err(Ended::Failed)?;
            shared.update(|v| {
                v.screen = Some(screen);
                v.screen_version += 1;
                v.damage.reset(v.screen_version);
                v.switching_from = None;
            });
        }
        ToViewer::Frame { number, tiles } => {
            // Unpack outside the lock, so the window does not wait for zstd.
            let tiles = tiles
                .iter()
                .map(decode_tile)
                .collect::<Result<Vec<_>, _>>()
                .map_err(Ended::Failed)?;
            shared.update(|v| {
                // Tiles before the first `Screen` have nowhere to go.
                if let Some(screen) = &mut v.screen {
                    v.screen_version += 1;
                    for t in &tiles {
                        screen.put(t);
                        v.damage.add(v.screen_version, [t.x, t.y, t.w, t.h]);
                    }
                }
                v.frame = Some(number);
            });
        }
        ToViewer::End(reason) => return Err(Ended::Device(reason)),
        ToViewer::Targets(targets) => shared.update(|v| v.set_targets(targets)),
        ToViewer::Video {
            width,
            height,
            key,
            data,
        } => shared.update(|v| v.video.add(width, height, key, data)),
        ToViewer::InputBlocked => shared.update(|v| v.input_blocked = true),
    }
    Ok(())
}

/// Read one length-prefixed body. `None` at a clean end of the stream.
async fn read_body(r: &mut (impl AsyncRead + Unpin)) -> std::io::Result<Option<Vec<u8>>> {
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

async fn write_body(w: &mut (impl AsyncWrite + Unpin), body: &[u8]) -> std::io::Result<()> {
    // The same limit as the reader, so a body the other side would refuse is never sent.
    if body.len() > MAX_DESKTOP_MESSAGE {
        return Err(std::io::Error::other("desktop message too large"));
    }
    let len = body.len() as u32;
    w.write_all(&len.to_be_bytes()).await?;
    w.write_all(body).await?;
    w.flush().await
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    /// A tile of `w × h` BGRA pixels where pixel (i, j) is `[i, j, 200, 0]` (B, G, R, X).
    fn tile(x: u16, y: u16, w: u16, h: u16) -> Tile {
        let mut raw = Vec::new();
        for j in 0..h {
            for i in 0..w {
                raw.extend([i as u8, j as u8, 200, 0]);
            }
        }
        Tile {
            x,
            y,
            w,
            h,
            zstd: zstd::bulk::compress(&raw, 1).unwrap(),
        }
    }

    #[test]
    fn a_reader_behind_the_video_log_starts_at_a_key_frame() {
        let mut log = VideoLog::default();
        assert_eq!(log.since(0), Some(Vec::new()));
        log.add(64, 32, true, vec![1]);
        log.add(64, 32, false, vec![2]);
        let seqs =
            |f: Option<Vec<VideoFrame>>| f.map(|f| f.iter().map(|f| f.seq).collect::<Vec<_>>());
        assert_eq!(seqs(log.since(0)), Some(vec![1, 2]));
        assert_eq!(seqs(log.since(1)), Some(vec![2]));
        assert_eq!(seqs(log.since(2)), Some(vec![]));
        // Push the first key frame out: a reader at 0 waits for the next key frame.
        for i in 0..MAX_VIDEO_FRAMES {
            log.add(64, 32, i == 50, vec![3]);
        }
        let from_zero = seqs(log.since(0)).unwrap();
        assert_eq!(from_zero.first(), Some(&(2 + 50 + 1)));
        assert_eq!(log.last(), 2 + MAX_VIDEO_FRAMES as u64);
        // A reader still in the kept frames gets them all, key frame or not.
        assert_eq!(seqs(log.since(log.last() - 1)), Some(vec![log.last()]));
        // No key frame kept: nothing a decoder could use.
        let mut deltas = VideoLog::default();
        for _ in 0..MAX_VIDEO_FRAMES + 5 {
            deltas.add(64, 32, false, vec![4]);
        }
        assert_eq!(deltas.since(0), None);
        // A big frame pushes older ones out by bytes.
        let mut big = VideoLog::default();
        big.add(64, 32, true, vec![0; MAX_VIDEO_BYTES]);
        big.add(64, 32, true, vec![0; 10]);
        assert_eq!(seqs(big.since(0)), Some(vec![2]));
    }

    #[test]
    fn a_full_tile_lands_at_its_place_as_rgba() {
        let mut s = Screen::new(200, 100).unwrap();
        s.blit(&tile(64, 0, 64, 64)).unwrap();
        // BGRA [i, j, 200, 0] becomes RGBA [200, j, i, 255].
        assert_eq!(s.pixel(64, 0), Some([200, 0, 0, 255]));
        assert_eq!(s.pixel(64 + 10, 5), Some([200, 5, 10, 255]));
        assert_eq!(s.pixel(127, 63), Some([200, 63, 63, 255]));
        // Around it, the screen is still black.
        assert_eq!(s.pixel(63, 0), Some([0, 0, 0, 255]));
        assert_eq!(s.pixel(128, 0), Some([0, 0, 0, 255]));
        assert_eq!(s.pixel(64, 64), Some([0, 0, 0, 255]));
    }

    #[test]
    fn edge_tiles_smaller_than_64_fill_the_right_and_bottom_edges() {
        // 100 × 70: the last column of tiles is 36 wide, the last row 6 high.
        let mut s = Screen::new(100, 70).unwrap();
        s.blit(&tile(64, 64, 36, 6)).unwrap();
        assert_eq!(s.pixel(64, 64), Some([200, 0, 0, 255]));
        assert_eq!(s.pixel(99, 69), Some([200, 5, 35, 255]));
        assert_eq!(s.pixel(63, 69), Some([0, 0, 0, 255]));
        s.blit(&tile(0, 0, 1, 1)).unwrap();
        assert_eq!(s.pixel(0, 0), Some([200, 0, 0, 255]));
        assert_eq!(s.pixel(1, 0), Some([0, 0, 0, 255]));
    }

    #[test]
    fn a_tile_past_the_screen_is_cut_off() {
        let mut s = Screen::new(10, 10).unwrap();
        s.blit(&tile(4, 6, 64, 64)).unwrap();
        assert_eq!(s.pixel(9, 9), Some([200, 3, 5, 255]));
        assert_eq!(s.rgba().len(), 10 * 10 * 4);
        // Fully outside: nothing changes.
        let before = s.clone();
        s.blit(&tile(10, 0, 8, 8)).unwrap();
        assert_eq!(s, before);
    }

    #[test]
    fn bad_tiles_and_screens_are_refused() {
        let mut s = Screen::new(64, 64).unwrap();
        let mut t = tile(0, 0, 8, 8);
        t.w = 4; // Holds 8 × 8 pixels, says 4 × 8.
        assert!(s.blit(&t).is_err());
        let mut t = tile(0, 0, 8, 8);
        t.zstd = vec![1, 2, 3];
        assert!(s.blit(&t).is_err());
        // More bytes than w × h × 4 after unpacking.
        let mut t = tile(0, 0, 8, 8);
        t.zstd = zstd::bulk::compress(&[0u8; 8 * 8 * 4 + 4], 1).unwrap();
        assert!(s.blit(&t).is_err());
        assert!(Screen::new(0, 10).is_err());
        assert!(Screen::new(MAX_SIDE + 1, 10).is_err());
        assert!(Screen::new(MAX_SIDE, 1).is_ok());
    }

    #[test]
    fn every_end_reason_has_a_sentence() {
        for r in [
            EndReason::Denied,
            EndReason::Idle,
            EndReason::StoppedByOwner,
            EndReason::StoppedAtDevice,
            EndReason::HelperGone,
            EndReason::DeniedAtDevice,
            EndReason::NotAnswered,
            EndReason::SignInNotAllowed,
            EndReason::NoPortal,
        ] {
            let text = Ended::Device(r).message();
            assert!(text.ends_with('.'), "{text}");
        }
    }

    fn target(session: u32, kind: SessionKind, user: &str, primary: Option<u32>) -> Target {
        Target {
            session,
            kind,
            user: user.into(),
            monitors: (0..2)
                .map(|id| Monitor {
                    id,
                    name: format!("DP-{id}"),
                    x: 0,
                    y: 0,
                    width: 1920,
                    height: 1080,
                    primary: primary == Some(id),
                })
                .collect(),
        }
    }

    #[test]
    fn the_picker_labels_and_the_default_target() {
        let t = vec![
            target(5, SessionKind::Remote, "bob", None),
            target(7, SessionKind::Console, "ann", Some(1)),
        ];
        assert_eq!(default_target(&t), Some((7, 1)));
        assert_eq!(default_target(&t[..1]), Some((5, 0)));
        assert_eq!(default_target(&[]), None);
        assert_eq!(target_label(&t[0]), "bob (remote)");
        assert_eq!(target_label(&t[1]), "ann (console)");
        let sign_in = target(1, SessionKind::SignIn, "", None);
        assert_eq!(target_label(&sign_in), "sign-in screen");
        assert_eq!(
            target_label(&target(2, SessionKind::Other, "eve", None)),
            "eve (other)"
        );
        assert_eq!(monitor_label(&t[1].monitors[1]), "DP-1 1920×1080 (primary)");
        assert_eq!(monitor_label(&t[1].monitors[0]), "DP-0 1920×1080");
        let chosen = Monitor {
            id: 0,
            name: "Chosen at the device".into(),
            x: 0,
            y: 0,
            width: 0,
            height: 0,
            primary: true,
        };
        assert_eq!(monitor_label(&chosen), "Chosen at the device (primary)");
    }

    #[test]
    fn a_pick_stays_after_its_screen_and_goes_back_when_the_agent_answers_targets() {
        let t = vec![
            target(5, SessionKind::Remote, "bob", None),
            target(7, SessionKind::Console, "ann", Some(1)),
        ];
        let mut v = View {
            status: Status::Connected,
            screen: None,
            frame: None,
            screen_version: 0,
            damage: Damage::default(),
            targets: Vec::new(),
            selected: None,
            switching_from: None,
            video: VideoLog::default(),
            input_blocked: false,
        };
        v.set_targets(t.clone());
        assert_eq!(v.selected, Some((7, 1)));
        // Refused: the agent sends `Targets` again, and the pickers show what is shown.
        v.pick(5, 0);
        assert_eq!(v.selected, Some((5, 0)));
        v.set_targets(t.clone());
        assert_eq!(v.selected, Some((7, 1)));
        // Done: the `Screen` came, so later `Targets` keep the pick.
        v.pick(5, 1);
        v.switching_from = None;
        v.set_targets(t.clone());
        assert_eq!(v.selected, Some((5, 1)));
        // The picked session is gone: back to the default.
        v.set_targets(t[1..].to_vec());
        assert_eq!(v.selected, Some((7, 1)));
    }

    #[test]
    fn a_reader_gets_the_tiles_since_its_version_or_redraws_all() {
        let mut v = View {
            status: Status::Connected,
            screen: None,
            frame: None,
            screen_version: 1,
            damage: Damage::default(),
            targets: Vec::new(),
            selected: None,
            switching_from: None,
            video: VideoLog::default(),
            input_blocked: false,
        };
        v.damage.reset(1);
        v.screen_version = 2;
        v.damage.add(2, [0, 0, 64, 64]);
        v.damage.add(2, [64, 0, 64, 64]);
        v.screen_version = 3;
        v.damage.add(3, [0, 64, 64, 64]);
        assert_eq!(v.changed_since(1).map(|a| a.len()), Some(3));
        assert_eq!(v.changed_since(2), Some(vec![[0, 64, 64, 64]]));
        assert_eq!(v.changed_since(3), Some(vec![]));
        // Before the screen began, or from the future: all.
        assert_eq!(v.changed_since(0), None);
        assert_eq!(v.changed_since(4), None);
        // Too far behind: the log dropped what it needs.
        for n in 0..MAX_DAMAGE {
            v.damage.add(4 + n as u64, [0, 0, 1, 1]);
        }
        v.screen_version = 4 + MAX_DAMAGE as u64;
        assert_eq!(v.changed_since(1), None);
        assert!(v.changed_since(v.screen_version - 1).is_some());
    }

    #[test]
    fn links_are_checked_before_dialing() {
        assert!(parse_link("https://example.com").is_err());
        assert!(parse_link("devicemesh-view://connect?d=1").is_err());
    }

    #[tokio::test]
    async fn bodies_over_the_limit_are_neither_written_nor_read() {
        use tokio::io::AsyncWriteExt;
        let (mut a, mut b) = tokio::io::duplex(64);
        assert!(
            write_body(&mut a, &vec![0; MAX_DESKTOP_MESSAGE + 1])
                .await
                .is_err()
        );
        a.write_all(&(MAX_DESKTOP_MESSAGE as u32 + 1).to_be_bytes())
            .await
            .unwrap();
        assert!(read_body(&mut b).await.is_err());
    }
}
