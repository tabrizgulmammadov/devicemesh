//! The Mini App screen (ADR 0031): the bot is the viewer, and the page shows the device's screen
//! through the live endpoint (ADR 0021).
//!
//! The bot holds one viewer key in memory, new at each start, and grants a session to it like to
//! any viewer (ADR 0026). It dials the device over iroh with [`devicemesh_viewer_session`], keeps
//! the screen scaled to the page's width, and streams the parts that changed as JPEG patches on
//! one open HTTP response. Input comes back as small posts. Only one session runs at a time.
//!
//! The page gets a random token from the owner's open request (checked in the main loop: Telegram
//! `initData`, owner); the stream and the input posts must carry it. A new open ends the old
//! session, so an old token stops working.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::i18n::Lang;
use devicemesh_protocol::{
    Button, DesktopMode, DeviceId, EndReason, Quality, SigningKey, TextReply, ToAgent, ViewerLink,
    clean_text, generate_signing_key, key_to_text,
};
use devicemesh_viewer_session::{
    Area, Ended, Limits, Session, Status, VideoFrame, View, monitor_label, target_label,
};
use hyper::body::Bytes;
use tokio::sync::{mpsc, watch};

/// Side of the squares compared to find the changed parts.
const BLOCK: usize = 32;
/// At most this many pictures a second go to the page.
const MAX_FPS: u64 = 30;
/// Sent when nothing changed for this long, so proxies keep the stream open.
const KEEPALIVE: Duration = Duration::from_secs(10);
/// JPEG quality of the patches.
const QUALITY: u8 = 72;
/// Width limits of the picture the page asks for.
pub const MIN_WIDTH: u16 = 320;
pub const MAX_WIDTH: u16 = 2560;
/// Largest input post: this many events.
pub const MAX_EVENTS: usize = 200;

const M_STATUS: u8 = 1;
const M_SIZE: u8 = 2;
const M_PATCH: u8 = 3;
/// The monitors the page can switch to, as JSON (see [`targets_json`]).
const M_TARGETS: u8 = 4;
/// One H.264 frame from the device (ADR 0034): width and height (`u16`), key (`u8`), then the
/// frame in Annex B.
const M_VIDEO: u8 = 5;
/// The device's answer to a text request, as JSON (see [`text_json`]).
const M_TEXT: u8 = 6;
/// Longest monitor label sent to the page, in characters.
const MAX_LABEL: usize = 80;

/// Status codes in a status message.
const S_CONNECTING: u8 = 0;
const S_CONNECTED: u8 = 1;
const S_ENDED: u8 = 2;
/// A notice for the page while the session goes on (ADR 0034): shown once, the picture stays.
const S_NOTICE: u8 = 3;

/// The page's notice when the device drops input (ADR 0034).
pub const INPUT_BLOCKED_TEXT: &str = "The device does not take the clicks and keys: its system does not let devicemesh-desktop control it. On a Mac, turn on devicemesh-desktop in System Settings > Privacy & Security > Accessibility; it works within a second, without opening the screen again.";

/// The page's notice when the device shows only its own windows (macOS without Screen Recording).
pub const SCREEN_BLOCKED_TEXT: &str = "The Mac shows only the desktop picture and DeviceMesh's own window: Screen Recording is off for devicemesh-desktop. On the Mac, turn it on in System Settings > Privacy & Security > Screen Recording (add /Library/Application Support/DeviceMesh/bin/devicemesh-desktop with + if it is missing), then open the screen again.";

/// Added to the text of an ended session on a Mac when the end can come from a missing
/// permission: without Screen Recording the helper cannot capture, and the session ends with
/// `HelperGone`. Not for an end the person chose, such as Deny or Stop.
pub const MAC_PERMISSION_HINT: &str = " On a Mac, turn on devicemesh-desktop under Screen Recording and Accessibility in System Settings > Privacy & Security.";

pub struct WebScreen {
    key: SigningKey,
    rt: tokio::runtime::Handle,
    inner: Mutex<Inner>,
    /// Goes up on every change of the session or its screen.
    changed: watch::Sender<u64>,
}

#[derive(Default)]
struct Inner {
    token: Option<String>,
    device: Option<DeviceId>,
    /// The language of the texts for the page: the owner's.
    lang: Lang,
    /// Shared with the stream, which scales the picture without holding [`WebScreen::inner`],
    /// so input never waits for it.
    session: Option<Arc<Session>>,
    /// A sentence for the page when no session runs: why it failed.
    note: Option<String>,
    /// The device's agent knows `ToAgent::Video` (ADR 0034).
    knows_video: bool,
    /// The device's agent knows a video quality other than Balanced ([`QUALITY_AGENT_VERSION`]).
    knows_quality: bool,
    /// The quality the page asked for; an older agent gets Balanced ([`Inner::sent_quality`]).
    quality: Quality,
    /// The page's video width, 0 for JPEG patches (ADR 0034).
    video_width: u16,
    /// The width the page asked for last: more while it shows the picture zoomed in.
    width: u16,
    /// The device is a Mac: an end for a capture reason gets [`MAC_PERMISSION_HINT`].
    mac: bool,
    /// The device's agent types text and reads its clipboard ([`crate::FEATURES_1_9_AGENT`]).
    knows_text: bool,
}

/// What the device's agent reads, from its version, when the grant finished.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Knows {
    /// `ToAgent::Video` (ADR 0034): [`crate::MIN_AGENT`] or later.
    pub video: bool,
    /// A video quality other than Balanced: [`QUALITY_AGENT_VERSION`] or later.
    pub quality: bool,
    /// `ToAgent::Type` and `ToAgent::ReadClipboard`: [`crate::FEATURES_1_9_AGENT`] or later.
    pub text: bool,
}

/// A text request from the page, in control mode only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextRequest {
    /// Type this text on the device: at most [`devicemesh_protocol::MAX_TEXT_CHARS`] characters.
    Type(String),
    /// Send the device's clipboard text once.
    ReadClipboard,
}

/// The first agent version that reads a video quality other than Balanced: an older one ends
/// the session on the byte it does not expect, so it gets Balanced.
pub const QUALITY_AGENT_VERSION: &str = "1.6.0";

impl Inner {
    /// The quality to ask the device for: the page's, where its agent reads it.
    fn sent_quality(&self) -> Quality {
        if self.knows_quality {
            self.quality
        } else {
            Quality::Balanced
        }
    }
}

fn bump(tx: &watch::Sender<u64>) {
    tx.send_modify(|v| *v = v.wrapping_add(1));
}

impl WebScreen {
    pub fn new(rt: tokio::runtime::Handle) -> Result<Arc<Self>, devicemesh_protocol::Error> {
        Ok(Arc::new(Self {
            key: generate_signing_key()?,
            rt,
            inner: Mutex::new(Inner::default()),
            changed: watch::channel(0).0,
        }))
    }

    /// The viewer key that the grants name, as the bot stores viewer keys.
    pub fn viewer_key(&self) -> String {
        key_to_text(&self.key.verifying_key())
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The owner asked for the screen of `device`; the grant is on its way. Ends a running
    /// session and gives the page a new token. `mac`: the device reports macOS.
    pub fn begin(
        &self,
        device: DeviceId,
        mac: bool,
        lang: Lang,
    ) -> Result<String, devicemesh_protocol::Error> {
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).map_err(|_| devicemesh_protocol::Error::Rng)?;
        let token: String = seed.iter().map(|b| format!("{b:02x}")).collect();
        let mut inner = self.inner();
        if let Some(s) = inner.session.take() {
            s.disconnect();
        }
        *inner = Inner {
            token: Some(token.clone()),
            device: Some(device),
            mac,
            lang,
            ..Inner::default()
        };
        drop(inner);
        bump(&self.changed);
        Ok(token)
    }

    /// The device took the grant: dial it. Ignored when the page asked for another device since.
    /// `knows`: what the device's agent reads.
    pub fn granted(&self, link: &ViewerLink, knows: Knows) {
        let Knows {
            video: knows_video,
            quality: knows_quality,
            text: knows_text,
        } = knows;
        let mut inner = self.inner();
        if inner.device != Some(link.device_id) || inner.session.is_some() {
            return;
        }
        let tx = self.changed.clone();
        let session = Arc::new(Session::start_with(
            &self.rt,
            &self.key,
            link,
            Limits::WEB,
            move || bump(&tx),
        ));
        inner.knows_quality = knows_quality;
        inner.knows_text = knows_text;
        if knows_video {
            // Width 0 keeps tiles; either way this viewer reads `Video` and `InputBlocked`.
            session.ask_video(inner.video_width, inner.sent_quality());
        }
        inner.knows_video = knows_video;
        inner.session = Some(session);
        drop(inner);
        bump(&self.changed);
    }

    /// The device refused the grant or could not be reached.
    pub fn failed(&self, device: DeviceId, why: String) {
        let mut inner = self.inner();
        if inner.device != Some(device) || inner.session.is_some() {
            return;
        }
        inner.note = Some(why);
        drop(inner);
        bump(&self.changed);
    }

    fn token_ok(&self, token: &str) -> bool {
        let inner = self.inner();
        inner.token.as_deref().is_some_and(|t| {
            t.len() == token.len()
                && t.bytes()
                    .zip(token.bytes())
                    .fold(0u8, |a, (x, y)| a | (x ^ y))
                    == 0
        })
    }

    /// End the session of this token.
    pub fn stop(&self, token: &str) -> bool {
        if !self.token_ok(token) {
            return false;
        }
        self.end();
        true
    }

    /// The device whose screen the page asked for last, if any.
    pub fn device(&self) -> Option<DeviceId> {
        self.inner().device
    }

    /// End any session, for example when its account's setup is deleted.
    pub fn end(&self) {
        let mut inner = self.inner();
        if let Some(s) = inner.session.take() {
            s.disconnect();
        }
        *inner = Inner::default();
        drop(inner);
        bump(&self.changed);
    }

    /// Input from the page, already in screen pixels. A monitor pick works in both modes; the
    /// rest only in control mode.
    pub fn input(&self, token: &str, events: &[Event]) -> Result<(), &'static str> {
        if !self.token_ok(token) {
            return Err("this screen session ended; open it again");
        }
        let session = self.inner().session.clone();
        let Some(s) = session else {
            return Err("the screen is not connected yet");
        };
        let control = s.mode() == DesktopMode::Control;
        let (w, h) = s.view(|v| {
            v.screen
                .as_ref()
                .map_or((0, 0), |sc| (sc.width(), sc.height()))
        });
        let mut refused = false;
        for e in events {
            let msg = match *e {
                Event::Pick(session, monitor) => {
                    if !s.select(session, monitor) {
                        return Err("that screen is not on the device now");
                    }
                    continue;
                }
                _ if !control => {
                    refused = true;
                    continue;
                }
                Event::Move(x, y) if x < w && y < h => ToAgent::MouseMove { x, y },
                Event::Move(..) => continue,
                Event::Button(b, down) => ToAgent::Button { button: b, down },
                Event::Wheel(dx, dy) => ToAgent::Wheel { dx, dy },
                Event::Key(code, down) => ToAgent::Key { code, down },
            };
            s.send(msg);
        }
        if refused {
            return Err("this session is view only");
        }
        Ok(())
    }

    /// A text request from the page: typed on the device or its clipboard read, once, in control
    /// mode only. The answer comes on the stream ([`M_TEXT`]). `Err`: why not, for the page.
    pub fn text(&self, token: &str, request: TextRequest) -> Result<(), String> {
        let (session, knows, l) = {
            let inner = self.inner();
            (inner.session.clone(), inner.knows_text, inner.lang)
        };
        if !self.token_ok(token) {
            return Err(ts!(
                l,
                "this screen session ended; open it again",
                "bu ekran sessiyası bitib; ekranı yenidən açın",
                "этот сеанс экрана завершён; откройте его снова",
            )
            .into());
        }
        let Some(s) = session else {
            return Err(ts!(
                l,
                "the screen is not connected yet",
                "ekran hələ qoşulmayıb",
                "экран ещё не подключён",
            )
            .into());
        };
        if s.mode() != DesktopMode::Control {
            return Err(ts!(
                l,
                "this session is view only; open the screen in control mode",
                "bu sessiya yalnız baxış üçündür; ekranı idarəetmə rejimində açın",
                "этот сеанс только для просмотра; откройте экран в режиме управления",
            )
            .into());
        }
        if !knows {
            let first = crate::FEATURES_1_9_AGENT;
            return Err(crate::t!(
                l,
                "the device's agent is older than {first}; send /update to the device first",
                "cihazın agenti {first} versiyasından köhnədir; əvvəlcə cihaza /update göndərin",
                "агент устройства старее {first}; сначала отправьте устройству /update",
            ));
        }
        let msg = match request {
            TextRequest::Type(text) => match clean_text(&text) {
                (text, false) if !text.is_empty() => ToAgent::Type { text },
                _ => return Err("bad text".into()),
            },
            TextRequest::ReadClipboard => ToAgent::ReadClipboard,
        };
        if s.send(msg) {
            Ok(())
        } else {
            Err(ts!(
                l,
                "the screen session ended",
                "ekran sessiyası bitdi",
                "сеанс экрана завершён",
            )
            .into())
        }
    }

    /// The picture stream for the page, `width` pixels wide at most. None: wrong token.
    /// Each message is a `u32` big-endian length and a body that starts with its kind.
    /// `video`: H.264 from the device where it can (ADR 0034); the page falls back by asking
    /// again without it. `quality`: the bits for the video, where the device's agent reads it.
    pub fn stream(
        self: &Arc<Self>,
        token: &str,
        width: u16,
        video: bool,
        quality: Quality,
    ) -> Option<mpsc::Receiver<Bytes>> {
        if !self.token_ok(token) {
            return None;
        }
        let (tx, rx) = mpsc::channel(4);
        let me = self.clone();
        let token = token.to_owned();
        let width = width.clamp(MIN_WIDTH, MAX_WIDTH);
        // Frames from before this stream are not sent: its request asks for a key frame.
        let video_from = {
            let mut inner = self.inner();
            inner.width = width;
            inner.video_width = if video { width } else { 0 };
            inner.quality = quality;
            if inner.knows_video
                && let Some(s) = &inner.session
            {
                s.ask_video(inner.video_width, inner.sent_quality());
            }
            inner.session.as_ref().map_or((0, 0), |s| {
                s.view(|v| (v.video.last(), v.text.as_ref().map_or(0, |t| t.0)))
            })
        };
        let (video_from, text_from) = video_from;
        self.rt.spawn(async move {
            me.feed(&token, width, video.then_some(video_from), text_from, tx)
                .await;
        });
        Some(rx)
    }

    /// The page zoomed: send the picture `width` pixels wide at most from now on, so a zoomed
    /// picture has the device's own pixels. `false`: wrong token.
    pub fn resize(&self, token: &str, width: u16) -> bool {
        if !self.token_ok(token) {
            return false;
        }
        let width = width.clamp(MIN_WIDTH, MAX_WIDTH);
        {
            let mut inner = self.inner();
            if inner.width == width {
                return true;
            }
            inner.width = width;
            if inner.video_width != 0 {
                inner.video_width = width;
                if inner.knows_video
                    && let Some(s) = &inner.session
                {
                    s.ask_video(width, inner.sent_quality());
                }
            }
        }
        bump(&self.changed);
        true
    }

    /// The page picked another video quality: the device is asked again, where its agent reads
    /// it ([`QUALITY_AGENT_VERSION`]). `false`: wrong token.
    pub fn set_quality(&self, token: &str, quality: Quality) -> bool {
        if !self.token_ok(token) {
            return false;
        }
        {
            let mut inner = self.inner();
            if inner.quality == quality {
                return true;
            }
            inner.quality = quality;
            if inner.knows_quality
                && inner.video_width != 0
                && let Some(s) = &inner.session
            {
                s.ask_video(inner.video_width, quality);
            }
        }
        bump(&self.changed);
        true
    }

    /// `video`: send H.264 frames after this number (ADR 0034); `None`: JPEG patches only.
    /// `text_from`: the answers to text requests up to this number went to an earlier stream.
    async fn feed(
        self: Arc<Self>,
        token: &str,
        width: u16,
        video: Option<u64>,
        text_from: u64,
        tx: mpsc::Sender<Bytes>,
    ) {
        let mut changed = self.changed.subscribe();
        let mut feed = Feed::new(tx, width, video);
        feed.text_seq = text_from;
        let min_gap = Duration::from_millis(1000 / MAX_FPS);
        loop {
            if !self.token_ok(token) {
                let l = self.inner().lang;
                let ended = ts!(
                    l,
                    "The screen session ended.",
                    "Ekran sessiyası bitdi.",
                    "Сеанс экрана завершён.",
                );
                let _ = feed.send(status(S_ENDED, ended)).await;
                return;
            }
            // Only the session is taken under the lock; scaling and JPEG happen after it.
            let (note, session, mac, lang) = {
                let inner = self.inner();
                feed.set_width(inner.width);
                feed.quality = inner.sent_quality();
                (
                    inner.note.clone(),
                    inner.session.clone(),
                    inner.mac,
                    inner.lang,
                )
            };
            match feed.step(note, session.as_deref(), mac, lang).await {
                // The page keeps the last picture and offers to open the screen again.
                Ok(Step::Ended) | Err(Gone) => break,
                Ok(Step::Goes) => {}
            }
            if feed.wait(&mut changed).await.is_err() {
                break;
            }
            tokio::time::sleep(min_gap).await;
        }
        // The page went away: end the session it watched, so the device's indicator goes too.
        if feed.tx.is_closed() {
            self.stop(token);
        }
    }
}

/// The page went away: a send to it failed.
struct Gone;

/// After one step of the feed: the session goes on, or it ended and the stream stops.
enum Step {
    Goes,
    Ended,
}

/// What one look at the session's view gives, taken under its lock.
struct Look {
    targets: String,
    /// JPEG patches to send; `None` while video runs or when nothing changed.
    patches: Option<Patches>,
    blocked: bool,
    screen_blocked: bool,
    /// `None` when there is no new frame or no video asked.
    video: Option<NewVideo>,
    /// The device's answer to a text request that the page has not had yet.
    text: Option<TextReply>,
}

/// Video frames the page has not had yet.
struct NewVideo {
    /// `None`: the page fell behind past every kept key frame.
    frames: Option<Vec<VideoFrame>>,
    /// The device's screen size, for the page's size message.
    screen: Option<(u16, u16)>,
}

/// One page's picture stream, and what the page has already, so each step sends only what is new.
struct Feed {
    tx: mpsc::Sender<Bytes>,
    width: u16,
    /// The quality to ask for again with a key frame.
    quality: Quality,
    /// The page asked for H.264 (ADR 0034).
    video: bool,
    out: Scaler,
    last_status: Option<(u8, String)>,
    last_version: Option<u64>,
    last_targets: String,
    told_blocked: bool,
    told_screen_blocked: bool,
    /// ADR 0034: the last video frame sent, the size the page has, and whether a key frame was
    /// asked for because the frames the page needs are gone.
    video_seq: u64,
    video_size: Option<(u16, u16)>,
    asked_key: bool,
    /// The number of the last tile frame: tiles after video mean the device went back to tiles
    /// (its encoder failed), so the page gets JPEG patches of a new picture again.
    tiles_seen: Option<u32>,
    /// The number of the last answer to a text request sent to the page.
    text_seq: u64,
}

impl Feed {
    fn new(tx: mpsc::Sender<Bytes>, width: u16, video: Option<u64>) -> Self {
        Self {
            tx,
            width,
            quality: Quality::Balanced,
            video: video.is_some(),
            out: Scaler::default(),
            last_status: None,
            last_version: None,
            last_targets: String::new(),
            told_blocked: false,
            told_screen_blocked: false,
            video_seq: video.unwrap_or(0),
            video_size: None,
            asked_key: false,
            tiles_seen: None,
            text_seq: 0,
        }
    }

    async fn send(&self, body: Bytes) -> Result<(), Gone> {
        self.tx.send(body).await.map_err(|_| Gone)
    }

    /// A new width from [`WebScreen::resize`]: the JPEG picture is scaled again, whole.
    fn set_width(&mut self, width: u16) {
        if width != 0 && width != self.width {
            self.width = width;
            self.last_version = None;
        }
    }

    /// Send what changed since the last step, in this order: video, the input notice, the
    /// status, the monitors, the JPEG patches. `mac`: the device is a Mac.
    async fn step(
        &mut self,
        note: Option<String>,
        session: Option<&Session>,
        mac: bool,
        l: Lang,
    ) -> Result<Step, Gone> {
        let (st, patches, targets_changed) = match (session, note) {
            (None, Some(note)) => ((S_ENDED, note), None, false),
            (None, None) => {
                let asking = ts!(
                    l,
                    "Asking the device.",
                    "Cihaza sorğu göndərilir.",
                    "Запрос к устройству."
                );
                ((S_CONNECTING, asking.into()), None, false)
            }
            (Some(s), _) => {
                let st = session_status(s, mac, l);
                let look = self.look(s);
                if let Some(new) = look.video {
                    self.send_video(s, new).await?;
                }
                if look.blocked && !self.told_blocked {
                    self.told_blocked = true;
                    self.send(status(S_NOTICE, input_blocked_text(l))).await?;
                }
                if look.screen_blocked && !self.told_screen_blocked {
                    self.told_screen_blocked = true;
                    self.send(status(S_NOTICE, screen_blocked_text(l))).await?;
                }
                if let Some(reply) = &look.text {
                    self.send(frame_of(M_TEXT, text_json(reply).as_bytes()))
                        .await?;
                }
                let targets_changed = look.targets != self.last_targets;
                if targets_changed {
                    self.last_targets = look.targets;
                }
                (st, look.patches.map(|p| (p, s.mode())), targets_changed)
            }
        };
        if self.last_status.as_ref() != Some(&st) {
            self.send(status(st.0, &st.1)).await?;
            self.last_status = Some(st.clone());
        }
        if targets_changed {
            self.send(frame_of(M_TARGETS, self.last_targets.as_bytes()))
                .await?;
        }
        if let Some((patches, mode)) = patches {
            self.send_patches(patches, mode).await?;
        }
        Ok(if st.0 == S_ENDED {
            Step::Ended
        } else {
            Step::Goes
        })
    }

    /// Read the view: the monitors, the input notice, new video frames, and the changed part of
    /// the screen scaled for the page.
    fn look(&mut self, s: &Session) -> Look {
        s.view(|v| {
            if v.frame != self.tiles_seen {
                self.tiles_seen = v.frame;
                if self.video_size.take().is_some() {
                    self.out = Scaler::default();
                    self.last_version = None;
                }
            }
            let screen = v.screen.as_ref().map(|sc| (sc.width(), sc.height()));
            let video = (self.video && v.video.last() > self.video_seq).then(|| NewVideo {
                frames: v.video.since(self.video_seq),
                screen,
            });
            // Once video runs, the tiles are not scaled or sent.
            let patches = if self.video_size.is_none()
                && video.is_none()
                && self.last_version != Some(v.screen_version)
            {
                let damage = self.last_version.and_then(|seen| v.changed_since(seen));
                self.last_version = Some(v.screen_version);
                v.screen.as_ref().map(|sc| {
                    self.out.take(
                        sc.width(),
                        sc.height(),
                        sc.rgba(),
                        self.width,
                        damage.as_deref(),
                    )
                })
            } else {
                None
            };
            let text = match &v.text {
                Some((n, reply)) if *n > self.text_seq => {
                    self.text_seq = *n;
                    Some(reply.clone())
                }
                _ => None,
            };
            Look {
                targets: targets_json(v),
                patches,
                blocked: v.input_blocked,
                screen_blocked: v.screen_blocked,
                video,
                text,
            }
        })
    }

    /// New H.264 frames, each new size first; `None`: ask the device for a key frame, once.
    async fn send_video(
        &mut self,
        s: &Session,
        NewVideo { frames, screen }: NewVideo,
    ) -> Result<(), Gone> {
        let Some(frames) = frames else {
            // The page fell behind past every kept key frame: ask for one.
            if !self.asked_key {
                self.asked_key = true;
                s.ask_video(self.width, self.quality);
            }
            return Ok(());
        };
        let mode = s.mode();
        for f in frames {
            self.asked_key &= !f.key;
            if self.video_size != Some((f.width, f.height)) {
                self.video_size = Some((f.width, f.height));
                let (sw, sh) = screen.unwrap_or((f.width, f.height));
                self.send(size_of(f.width, f.height, sw, sh, mode)).await?;
            }
            self.video_seq = f.seq;
            self.send(video_frame(&f)).await?;
        }
        Ok(())
    }

    /// The JPEG patches, after the new size when the picture was resized.
    async fn send_patches(&mut self, patches: Patches, mode: DesktopMode) -> Result<(), Gone> {
        if patches.resized {
            self.send(size(&self.out, mode)).await?;
        }
        for p in patches.rects {
            if let Some(body) = self.out.patch(p) {
                self.send(body).await?;
            }
        }
        Ok(())
    }

    /// Until the session or its screen changes. A keep-alive goes out when nothing changed for
    /// [`KEEPALIVE`], so proxies keep the stream open. `Err`: the page went away or the screen
    /// object is gone.
    async fn wait(&self, changed: &mut watch::Receiver<u64>) -> Result<(), Gone> {
        tokio::select! {
            r = changed.changed() => r.map_err(|_| Gone),
            // The page went away while nothing changed.
            () = self.tx.closed() => Err(Gone),
            () = tokio::time::sleep(KEEPALIVE) => {
                self.send(Bytes::from_static(&[0, 0, 0, 0])).await
            }
        }
    }
}

/// The status line for the page while a session object exists.
fn session_status(s: &Session, mac: bool, l: Lang) -> (u8, String) {
    match s.status() {
        Status::Connecting => (
            S_CONNECTING,
            ts!(
                l,
                "Connecting to the device.",
                "Cihaza qoşulur.",
                "Подключение к устройству.",
            )
            .into(),
        ),
        Status::Connected => (S_CONNECTED, String::new()),
        Status::Ended(e) => (S_ENDED, ended_text(&e, mac, l)),
    }
}

fn input_blocked_text(l: Lang) -> &'static str {
    ts!(
        l,
        INPUT_BLOCKED_TEXT,
        "Cihaz klikləri və düymə basışlarını qəbul etmir: onun sistemi devicemesh-desktop-a cihazı \
         idarə etməyə icazə vermir. Mac-də System Settings > Privacy & Security > Accessibility \
         bölməsində devicemesh-desktop-u yandırın; ekranı yenidən açmağa ehtiyac yoxdur, bir \
         saniyəyə işləyəcək.",
        "Устройство не принимает клики и клавиши: система не даёт devicemesh-desktop управлять \
         им. На Mac включите devicemesh-desktop в System Settings > Privacy & Security > \
         Accessibility; это заработает через секунду, без повторного открытия экрана.",
    )
}

fn screen_blocked_text(l: Lang) -> &'static str {
    ts!(
        l,
        SCREEN_BLOCKED_TEXT,
        "Mac yalnız masaüstünün fon şəklini və DeviceMesh-in öz pəncərəsini göstərir: \
         devicemesh-desktop üçün Screen Recording bağlıdır. Mac-də onu System Settings > Privacy & \
         Security > Screen Recording bölməsində yandırın (siyahıda yoxdursa, + ilə \
         /Library/Application Support/DeviceMesh/bin/devicemesh-desktop faylını əlavə edin), sonra \
         ekranı yenidən açın.",
        "Mac показывает только картинку рабочего стола и окно DeviceMesh: для devicemesh-desktop \
         выключен Screen Recording. На Mac включите его в System Settings > Privacy & Security > \
         Screen Recording (если его нет, добавьте через + /Library/Application Support/DeviceMesh/bin/devicemesh-desktop), \
         затем откройте экран снова.",
    )
}

/// Why a session ended, in the page's language. English is the viewer's own text.
fn ended_message(e: &Ended, l: Lang) -> String {
    let (az, ru) = match e {
        Ended::Device(EndReason::Denied) => (
            "Cihaz sessiyanı rədd etdi. Keçid yalnız bir dəfə və 10 dəqiqə ərzində işləyir; eyni \
                anda yalnız bir sessiya ola bilər.",
            "Устройство отклонило сеанс. Ссылка работает один раз и 10 минут, одновременно идёт только один сеанс.",
        ),
        Ended::Device(EndReason::Idle) => (
            "Sessiya 30 dəqiqə heç bir hərəkət olmadığı üçün bitdi.",
            "Сеанс завершён после 30 минут без ввода.",
        ),
        Ended::Device(EndReason::StoppedByOwner) => (
            "Sessiya Telegram-dan dayandırıldı.",
            "Сеанс остановлен из Telegram.",
        ),
        Ended::Device(EndReason::StoppedAtDevice) => (
            "Cihazın yanındakı şəxs sessiyanı dayandırdı.",
            "Человек у устройства остановил сеанс.",
        ),
        Ended::Device(EndReason::HelperGone) => (
            "Cihazda daxil olmuş istifadəçi üçün uzaq masaüstü işləmir və ya o, ekranı oxuya \
                bilmədi.",
            "Удалённый рабочий стол не запущен для пользователя на устройстве или не смог прочитать экран.",
        ),
        Ended::Device(EndReason::DeniedAtDevice) => (
            "Cihazın yanındakı şəxs Deny düyməsinə basdı.",
            "Человек у устройства нажал Deny.",
        ),
        Ended::Device(EndReason::NotAnswered) => (
            "Cihazda 30 saniyə ərzində heç kim cavab vermədi, ona görə sessiya rədd edildi.",
            "На устройстве никто не ответил за 30 секунд, поэтому сеанс отклонён.",
        ),
        Ended::Device(EndReason::SignInNotAllowed) => (
            "Giriş ekranı, kilid ekranı və UAC sorğuları yalnız cihaz sessiyalara soruşmadan icazə \
             verirsə göstərilə bilər (cihazda remote_desktop_consent = \"allow\").",
            "Экран входа, экран блокировки и запросы UAC можно показать, только если устройство разрешает \
             сеансы без вопроса (remote_desktop_consent = \"allow\" на устройстве).",
        ),
        Ended::Device(EndReason::NoPortal) => (
            "Cihazdakı Wayland masaüstü bu rejim üçün ekran paylaşma portalı təqdim etmir və ya \
             portal başlamadı. İdarəetmə üçün RemoteDesktop portalı lazımdır (GNOME, KDE Plasma); \
             sway və digər wlroots masaüstüləri yalnız baxışa icazə verir.",
            "Рабочий стол Wayland на устройстве не даёт портал показа экрана для этого режима, или он не \
             запустился. Для управления нужен портал RemoteDesktop (GNOME, KDE Plasma); sway и другие \
             рабочие столы wlroots позволяют только просмотр.",
        ),
        Ended::Closed => (
            "Cihazla bağlantı kəsildi.",
            "Соединение с устройством закрылось.",
        ),
        Ended::Disconnected => ("Bağlantını siz kəsdiniz.", "Вы отключились."),
        _ => return e.message(),
    };
    match l {
        Lang::En => e.message(),
        Lang::Az => az.into(),
        Lang::Ru => ru.into(),
    }
}

fn mac_permission_hint(l: Lang) -> &'static str {
    ts!(
        l,
        MAC_PERMISSION_HINT,
        " Mac-də System Settings > Privacy & Security bölməsində Screen Recording və Accessibility \
         altında devicemesh-desktop-u yandırın.",
        " На Mac включите devicemesh-desktop в разделах Screen Recording и Accessibility в \
         System Settings > Privacy & Security.",
    )
}

/// One input event from the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Move(u16, u16),
    Button(Button, bool),
    Wheel(i16, i16),
    Key(u16, bool),
    /// Show this monitor of this session (ADR 0027 `Select`).
    Pick(u32, u32),
}

/// `{"r":"typed"}`, `{"r":"clip","t":"text","c":false}` (`c`: the clipboard held more), or `r`
/// one of `empty`, `unsupported`, `old` (the device's helper is older), `failed`: the device's
/// answer to a text request. The page words each one itself.
pub fn text_json(reply: &TextReply) -> String {
    let j = match reply {
        TextReply::Typed => serde_json::json!({ "r": "typed" }),
        TextReply::Clipboard { text, cut } => {
            serde_json::json!({ "r": "clip", "t": text, "c": cut })
        }
        TextReply::Empty => serde_json::json!({ "r": "empty" }),
        TextReply::Unsupported => serde_json::json!({ "r": "unsupported" }),
        TextReply::OldHelper => serde_json::json!({ "r": "old" }),
        TextReply::Failed => serde_json::json!({ "r": "failed" }),
    };
    j.to_string()
}

/// `[{"s":session,"m":monitor,"l":"label","w":width,"h":height,"p":primary,"g":session|null,
/// "on":true|false}]`: every monitor of every session with monitors, the one shown marked `on`.
/// `l` is the English label; the page words its own from `w`, `h` and `p`. The session's name
/// goes in `g`, and in front of `l`, when the device has more than one session to show.
pub fn targets_json(v: &View) -> String {
    let with: Vec<_> = v
        .targets
        .iter()
        .filter(|t| !t.monitors.is_empty())
        .collect();
    let several = with.len() > 1;
    let list: Vec<serde_json::Value> = with
        .iter()
        .flat_map(|t| {
            t.monitors.iter().map(move |m| {
                let mut label = monitor_label(m);
                if several {
                    label = format!("{} · {label}", target_label(t));
                }
                let label: String = label.chars().take(MAX_LABEL).collect();
                let group: Option<String> =
                    several.then(|| target_label(t).chars().take(MAX_LABEL).collect());
                serde_json::json!({
                    "s": t.session,
                    "m": m.id,
                    "l": label,
                    "w": m.width,
                    "h": m.height,
                    "p": m.primary,
                    "g": group,
                    "on": v.selected == Some((t.session, m.id)),
                })
            })
        })
        .collect();
    serde_json::Value::Array(list).to_string()
}

/// `[["m",x,y],["b",0|1|2,1|0],["w",dx,dy],["k",code,1|0],["t",session,monitor]]`. None:
/// anything else.
pub fn parse_events(v: &serde_json::Value) -> Option<Vec<Event>> {
    let list = v.as_array()?;
    if list.len() > MAX_EVENTS {
        return None;
    }
    list.iter()
        .map(|e| {
            let e = e.as_array()?;
            let n = |i: usize| e.get(i).and_then(serde_json::Value::as_i64);
            let kind = e.first()?.as_str()?;
            let want = if matches!(kind, "b" | "k" | "m" | "w" | "t") {
                3
            } else {
                0
            };
            if e.len() != want {
                return None;
            }
            Some(match kind {
                "m" => Event::Move(u16::try_from(n(1)?).ok()?, u16::try_from(n(2)?).ok()?),
                "b" => Event::Button(
                    match n(1)? {
                        0 => Button::Left,
                        1 => Button::Middle,
                        2 => Button::Right,
                        _ => return None,
                    },
                    flag(n(2)?)?,
                ),
                "w" => Event::Wheel(i16::try_from(n(1)?).ok()?, i16::try_from(n(2)?).ok()?),
                "k" => Event::Key(u16::try_from(n(1)?).ok()?, flag(n(2)?)?),
                "t" => Event::Pick(u32::try_from(n(1)?).ok()?, u32::try_from(n(2)?).ok()?),
                _ => return None,
            })
        })
        .collect()
}

fn flag(n: i64) -> Option<bool> {
    match n {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

/// Why the session ended, for the page. On a Mac, an end that a missing Screen Recording or
/// Accessibility permission can cause gets [`MAC_PERMISSION_HINT`]; an end the person chose
/// (Deny, Stop, no answer) or a network end does not.
fn ended_text(e: &Ended, mac: bool, l: Lang) -> String {
    let mut text = ended_message(e, l);
    if mac && matches!(e, Ended::Device(EndReason::HelperGone)) {
        text.push_str(mac_permission_hint(l));
    }
    text
}

fn frame_of(kind: u8, body: &[u8]) -> Bytes {
    let len = u32::try_from(body.len() + 1).unwrap_or(u32::MAX);
    let mut b = Vec::with_capacity(body.len() + 5);
    b.extend(len.to_be_bytes());
    b.push(kind);
    b.extend(body);
    Bytes::from(b)
}

fn status(code: u8, text: &str) -> Bytes {
    let mut body = vec![code];
    body.extend(text.as_bytes());
    frame_of(M_STATUS, &body)
}

fn size(s: &Scaler, mode: DesktopMode) -> Bytes {
    size_of(s.dw, s.dh, s.sw, s.sh, mode)
}

/// The picture's size on the page, the screen's size on the device, and the mode.
fn size_of(dw: u16, dh: u16, sw: u16, sh: u16, mode: DesktopMode) -> Bytes {
    let mut body = Vec::with_capacity(9);
    for v in [dw, dh, sw, sh] {
        body.extend(v.to_be_bytes());
    }
    body.push(u8::from(mode == DesktopMode::Control));
    frame_of(M_SIZE, &body)
}

/// One H.264 frame for the page (ADR 0034).
fn video_frame(f: &devicemesh_viewer_session::VideoFrame) -> Bytes {
    let mut body = Vec::with_capacity(f.data.len() + 5);
    body.extend(f.width.to_be_bytes());
    body.extend(f.height.to_be_bytes());
    body.push(u8::from(f.key));
    body.extend_from_slice(&f.data);
    frame_of(M_VIDEO, &body)
}

/// A rectangle of the scaled picture, in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

pub struct Patches {
    /// The scaled size changed: the page starts a new picture.
    pub resized: bool,
    pub rects: Vec<Rect>,
}

/// The screen scaled to the page's width, and what the page has already.
#[derive(Default)]
pub struct Scaler {
    sw: u16,
    sh: u16,
    dw: u16,
    dh: u16,
    /// RGB, `dw × dh × 3`.
    now: Vec<u8>,
    /// What the page has.
    sent: Vec<u8>,
}

impl Scaler {
    /// Scale `rgba` (`sw × sh`) to at most `width` wide and list the changed rectangles.
    /// `damage` is what changed on the screen since the last call; `None` rescales all of it.
    pub fn take(
        &mut self,
        sw: u16,
        sh: u16,
        rgba: &[u8],
        width: u16,
        damage: Option<&[Area]>,
    ) -> Patches {
        let (sw_, sh_) = (usize::from(sw), usize::from(sh));
        let dw = sw.min(width).max(1);
        let dh = u16::try_from((sh_ * usize::from(dw)).div_ceil(sw_.max(1)))
            .unwrap_or(sh)
            .max(1);
        let resized = (sw, sh, dw, dh) != (self.sw, self.sh, self.dw, self.dh);
        let (dw_, dh_) = (usize::from(dw), usize::from(dh));
        if resized {
            *self = Self {
                sw,
                sh,
                dw,
                dh,
                now: vec![0; dw_ * dh_ * 3],
                sent: Vec::new(),
            };
        }
        if rgba.len() < sw_ * sh_ * 4 {
            return Patches {
                resized,
                rects: Vec::new(),
            };
        }
        let (cols, rows) = (dw_.div_ceil(BLOCK), dh_.div_ceil(BLOCK));
        let mut dirty = vec![false; cols * rows];
        match damage.filter(|_| !resized && self.sent.len() == self.now.len()) {
            None => dirty.fill(true),
            Some(areas) => {
                for a in areas {
                    let (x0, y0) = (usize::from(a[0]), usize::from(a[1]));
                    let (x1, y1) = (
                        (x0 + usize::from(a[2])).min(sw_),
                        (y0 + usize::from(a[3])).min(sh_),
                    );
                    if x0 >= x1 || y0 >= y1 {
                        continue;
                    }
                    // The target pixels whose source box touches the area.
                    let (tx0, ty0) = (x0 * dw_ / sw_, y0 * dh_ / sh_);
                    let tx1 = (x1 * dw_).div_ceil(sw_).min(dw_);
                    let ty1 = (y1 * dh_).div_ceil(sh_).min(dh_);
                    for by in ty0 / BLOCK..ty1.div_ceil(BLOCK) {
                        for bx in tx0 / BLOCK..tx1.div_ceil(BLOCK) {
                            dirty[by * cols + bx] = true;
                        }
                    }
                }
            }
        }
        for by in 0..rows {
            for bx in 0..cols {
                if dirty[by * cols + bx] {
                    let (x0, y0) = (bx * BLOCK, by * BLOCK);
                    self.scale(rgba, x0..(x0 + BLOCK).min(dw_), y0..(y0 + BLOCK).min(dh_));
                }
            }
        }
        let rects = self.changed(&dirty);
        Patches { resized, rects }
    }

    /// The scaled picture: its width, height and `width × height × 3` RGB bytes.
    pub fn rgb(&self) -> (u16, u16, &[u8]) {
        (self.dw, self.dh, &self.now)
    }

    /// Area average over the source pixels under each target pixel (box filter): text stays
    /// readable when a large screen shrinks to a phone.
    fn scale(&mut self, rgba: &[u8], xs: std::ops::Range<usize>, ys: std::ops::Range<usize>) {
        let (sw, sh) = (usize::from(self.sw), usize::from(self.sh));
        let (dw, dh) = (usize::from(self.dw), usize::from(self.dh));
        for y in ys {
            let y0 = y * sh / dh;
            let y1 = ((y + 1) * sh / dh).max(y0 + 1).min(sh);
            for x in xs.clone() {
                let x0 = x * sw / dw;
                let x1 = ((x + 1) * sw / dw).max(x0 + 1).min(sw);
                let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
                for sy in y0..y1 {
                    let row = &rgba[(sy * sw + x0) * 4..(sy * sw + x1) * 4];
                    for p in row.as_chunks::<4>().0 {
                        r += u32::from(p[0]);
                        g += u32::from(p[1]);
                        b += u32::from(p[2]);
                    }
                }
                let n = u32::try_from((y1 - y0) * (x1 - x0)).unwrap_or(1).max(1);
                let o = (y * dw + x) * 3;
                self.now[o] = u8::try_from(r / n).unwrap_or(255);
                self.now[o + 1] = u8::try_from(g / n).unwrap_or(255);
                self.now[o + 2] = u8::try_from(b / n).unwrap_or(255);
            }
        }
    }

    /// Runs of changed blocks on each row of blocks, among the `dirty` ones. Everything when the
    /// page has nothing.
    fn changed(&self, dirty: &[bool]) -> Vec<Rect> {
        let (dw, dh) = (usize::from(self.dw), usize::from(self.dh));
        let fresh = self.sent.len() != self.now.len();
        let cols = dw.div_ceil(BLOCK);
        let mut rects = Vec::new();
        for by in (0..dh).step_by(BLOCK) {
            let h = BLOCK.min(dh - by);
            let mut run: Option<usize> = None;
            // One step past the last block closes a run that reaches the right edge.
            for bx in (0..=dw.div_ceil(BLOCK)).map(|i| i * BLOCK) {
                let dirty = bx < dw && dirty[(by / BLOCK) * cols + bx / BLOCK] && {
                    let w = BLOCK.min(dw - bx);
                    fresh
                        || (by..by + h).any(|y| {
                            let a = (y * dw + bx) * 3;
                            self.now[a..a + w * 3] != self.sent[a..a + w * 3]
                        })
                };
                match (dirty, run) {
                    (true, None) => run = Some(bx),
                    (false, Some(start)) => {
                        rects.push(Rect {
                            x: u16::try_from(start).unwrap_or(0),
                            y: u16::try_from(by).unwrap_or(0),
                            w: u16::try_from(bx.min(dw) - start).unwrap_or(0),
                            h: u16::try_from(h).unwrap_or(0),
                        });
                        run = None;
                    }
                    _ => {}
                }
            }
        }
        rects
    }

    /// One patch as a message, and mark it sent. None: JPEG failed.
    fn patch(&mut self, r: Rect) -> Option<Bytes> {
        let dw = usize::from(self.dw);
        let (x, y, w, h) = (
            usize::from(r.x),
            usize::from(r.y),
            usize::from(r.w),
            usize::from(r.h),
        );
        let mut rgb = Vec::with_capacity(w * h * 3);
        for row in y..y + h {
            let a = (row * dw + x) * 3;
            rgb.extend_from_slice(self.now.get(a..a + w * 3)?);
        }
        let mut jpeg = Vec::new();
        // ADR 0033: about 3.5 times faster than the `image` encoder at the same size.
        jpeg_encoder::Encoder::new(&mut jpeg, QUALITY)
            .encode(&rgb, r.w, r.h, jpeg_encoder::ColorType::Rgb)
            .ok()?;
        if self.sent.len() != self.now.len() {
            self.sent = vec![0; self.now.len()];
        }
        for row in y..y + h {
            let a = (row * dw + x) * 3;
            self.sent[a..a + w * 3].copy_from_slice(&self.now[a..a + w * 3]);
        }
        let mut body = Vec::with_capacity(8 + jpeg.len());
        for v in [r.x, r.y, r.w, r.h] {
            body.extend(v.to_be_bytes());
        }
        body.extend(jpeg);
        Some(frame_of(M_PATCH, &body))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn solid(w: u16, h: u16, c: u8) -> Vec<u8> {
        vec![c; usize::from(w) * usize::from(h) * 4]
    }

    #[test]
    fn the_mac_hint_comes_only_with_an_end_a_permission_can_cause() {
        let gone = Ended::Device(EndReason::HelperGone);
        assert!(ended_text(&gone, true, Lang::En).ends_with(MAC_PERMISSION_HINT));
        assert_eq!(ended_text(&gone, false, Lang::En), gone.message());
        for chosen in [
            Ended::Device(EndReason::DeniedAtDevice),
            Ended::Device(EndReason::StoppedAtDevice),
            Ended::Device(EndReason::NotAnswered),
            Ended::Device(EndReason::StoppedByOwner),
            Ended::Device(EndReason::Idle),
            Ended::Device(EndReason::Denied),
            Ended::Closed,
            Ended::Disconnected,
            Ended::Failed("x".into()),
        ] {
            assert_eq!(
                ended_text(&chosen, true, Lang::En),
                chosen.message(),
                "{chosen:?}"
            );
        }
    }

    #[test]
    fn a_new_screen_is_sent_whole_and_a_still_one_not_again() {
        let mut s = Scaler::default();
        let p = s.take(200, 100, &solid(200, 100, 9), 100, None);
        assert!(p.resized);
        assert_eq!((s.dw, s.dh), (100, 50));
        // Two rows of blocks, each one run over the whole width.
        assert_eq!(
            p.rects,
            vec![
                Rect {
                    x: 0,
                    y: 0,
                    w: 100,
                    h: 32
                },
                Rect {
                    x: 0,
                    y: 32,
                    w: 100,
                    h: 18
                }
            ]
        );
        for r in p.rects {
            assert!(s.patch(r).is_some());
        }
        let p = s.take(200, 100, &solid(200, 100, 9), 100, None);
        assert!(!p.resized);
        assert!(p.rects.is_empty());
    }

    #[test]
    fn only_the_changed_block_is_sent() {
        let mut s = Scaler::default();
        let mut px = solid(128, 64, 0);
        for r in s.take(128, 64, &px, 128, None).rects {
            s.patch(r).unwrap();
        }
        // One pixel in the block at (64, 32).
        let o = (40 * 128 + 70) * 4;
        px[o..o + 3].copy_from_slice(&[255, 255, 255]);
        assert_eq!(
            s.take(128, 64, &px, 128, None).rects,
            vec![Rect {
                x: 64,
                y: 32,
                w: 32,
                h: 32
            }]
        );
    }

    #[test]
    fn only_the_damaged_part_is_rescaled_and_it_matches_a_full_rescale() {
        let (sw, sh) = (300u16, 200u16);
        let mut px: Vec<u8> = (0..usize::from(sw) * usize::from(sh) * 4)
            .map(|i| u8::try_from(i * 7 % 251).unwrap())
            .collect();
        let mut s = Scaler::default();
        for r in s.take(sw, sh, &px, 110, None).rects {
            s.patch(r).unwrap();
        }
        // A tile at (130, 70), 64 × 64, changes.
        for y in 70..134 {
            for x in 130..194 {
                let o = (y * usize::from(sw) + x) * 4;
                px[o..o + 3].copy_from_slice(&[255, 0, 0]);
            }
        }
        let p = s.take(sw, sh, &px, 110, Some(&[[130, 70, 64, 64]]));
        assert!(!p.resized);
        assert!(!p.rects.is_empty());
        // Every changed part lies around the tile: 130..194 / 300 * 110 is about 47..72.
        for r in &p.rects {
            assert!(r.x < 72 + 1 && r.x + r.w > 47, "{r:?}");
        }
        let mut full = Scaler::default();
        full.take(sw, sh, &px, 110, None);
        assert!(s.now == full.now);
        // Nothing changed: nothing to scale or send.
        for r in p.rects {
            s.patch(r).unwrap();
        }
        assert!(s.take(sw, sh, &px, 110, Some(&[])).rects.is_empty());
    }

    #[test]
    fn a_small_screen_is_not_enlarged() {
        let mut s = Scaler::default();
        s.take(300, 200, &solid(300, 200, 1), 2000, None);
        assert_eq!((s.dw, s.dh), (300, 200));
    }

    #[test]
    fn events_parse_and_anything_else_is_refused() {
        let v = serde_json::json!([
            ["m", 10, 20],
            ["b", 0, 1],
            ["b", 2, 0],
            ["w", 0, -3],
            ["k", 4, 1],
            ["t", 3, 2]
        ]);
        assert_eq!(
            parse_events(&v).unwrap(),
            vec![
                Event::Move(10, 20),
                Event::Button(Button::Left, true),
                Event::Button(Button::Right, false),
                Event::Wheel(0, -3),
                Event::Key(4, true),
                Event::Pick(3, 2),
            ]
        );
        for bad in [
            serde_json::json!([["m", -1, 0]]),
            serde_json::json!([["b", 3, 1]]),
            serde_json::json!([["k", 4, 2]]),
            serde_json::json!([["x", 1, 1]]),
            serde_json::json!([["m", 1]]),
            serde_json::json!({"m": 1}),
        ] {
            assert_eq!(parse_events(&bad), None, "{bad}");
        }
    }

    #[test]
    fn text_answers_go_to_the_page_as_small_json() {
        let j = |r: &TextReply| serde_json::from_str::<serde_json::Value>(&text_json(r)).unwrap();
        assert_eq!(j(&TextReply::Typed), serde_json::json!({ "r": "typed" }));
        assert_eq!(
            j(&TextReply::Clipboard {
                text: "Cihazdan kopyala: ə ş\nЖ".into(),
                cut: true
            }),
            serde_json::json!({ "r": "clip", "t": "Cihazdan kopyala: ə ş\nЖ", "c": true })
        );
        for (r, word) in [
            (TextReply::Empty, "empty"),
            (TextReply::Unsupported, "unsupported"),
            (TextReply::OldHelper, "old"),
            (TextReply::Failed, "failed"),
        ] {
            assert_eq!(j(&r), serde_json::json!({ "r": word }));
        }
    }
}
