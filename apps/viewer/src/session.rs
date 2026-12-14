//! One remote desktop session, without a window (ADR 0026, Decisions 5 and 7).
//!
//! The viewer binds an iroh endpoint with its own key, dials the device key from the
//! [`ViewerLink`] with [`DESKTOP_ALPN`], opens one bidirectional stream and sends `Hello`. Then it
//! reads `Screen`, `Frame` and `End` from the agent and keeps the screen as RGBA pixels. Input goes
//! the other way, and only in `control` mode: in `view` mode the viewer drops it before the network.
//! Each body on the stream has a `u32` big-endian length in front.

use devicemesh_protocol::{
    DESKTOP_ALPN, DesktopMode, EndReason, MAX_DESKTOP_MESSAGE, SigningKey, TILE_SIZE, Tile,
    ToAgent, ToViewer, ViewerLink,
};
use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, PublicKey, RelayMap, RelayMode, RelayUrl, SecretKey};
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
pub fn parse_link(text: &str) -> Result<ViewerLink, String> {
    let link = ViewerLink::parse(text).map_err(|e| {
        format!("This is not a DeviceMesh viewer link ({e}). Copy the whole link from the bot.")
    })?;
    target(&link)?;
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
            Ended::Device(EndReason::Denied) => "The device refused the session. A link works once and for 10 minutes, and the person at the device can say no.".into(),
            Ended::Device(EndReason::Idle) => "The session ended after 30 minutes without input.".into(),
            Ended::Device(EndReason::StoppedByOwner) => "The session was stopped from Telegram.".into(),
            Ended::Device(EndReason::StoppedAtDevice) => "The person at the device stopped the session.".into(),
            Ended::Device(EndReason::HelperGone) => "Remote desktop is not running for the user signed in on the device.".into(),
            Ended::Closed => "The connection to the device closed.".into(),
            Ended::Disconnected => "You disconnected.".into(),
            Ended::Failed(text) => text.clone(),
        }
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
            shared.inputs_sent.fetch_add(1, Ordering::Relaxed);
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
                    for t in &tiles {
                        screen.put(t);
                    }
                    v.screen_version += 1;
                }
                v.frame = Some(number);
            });
        }
        ToViewer::End(reason) => return Err(Ended::Device(reason)),
        // Picking a session and a monitor comes with ADR 0027; until then the agent's default
        // is shown.
        ToViewer::Targets(_) => {}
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
    let len = u32::try_from(body.len()).map_err(|_| std::io::Error::other("too large"))?;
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
        ] {
            let text = Ended::Device(r).message();
            assert!(text.ends_with('.'), "{text}");
        }
    }

    #[test]
    fn links_are_checked_before_dialing() {
        assert!(parse_link("https://example.com").is_err());
        assert!(parse_link("devicemesh-view://connect?d=1").is_err());
    }
}
