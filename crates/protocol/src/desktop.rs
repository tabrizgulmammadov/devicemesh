//! Remote desktop wire types (ADR 0026).
//!
//! The grant travels as a signed [`crate::Command`] on the normal channel. The screen and the
//! input travel on their own iroh connection with [`DESKTOP_ALPN`], dialed by the viewer with its
//! own key. Messages there are small binary bodies: one tag byte, then fixed big-endian fields.
//! The transport puts each body on the wire with a `u32` big-endian length in front.

use crate::Error;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// iroh ALPN of the viewer-to-agent desktop connection.
pub const DESKTOP_ALPN: &[u8] = b"devicemesh/desktop/1";

/// Longest life of a grant, from the command's `issued_at`.
pub const GRANT_TTL_MS: u64 = 10 * 60_000;

/// Width and height of a full tile in pixels. Edge tiles can be smaller.
pub const TILE_SIZE: u16 = 64;

/// Most frames a second the helper sends.
pub const MAX_FPS: u32 = 30;

/// Largest body on the desktop connection, length prefix not counted.
pub const MAX_DESKTOP_MESSAGE: usize = 4 * 1024 * 1024;

/// Largest compressed tile: raw BGRA plus the zstd worst-case overhead, rounded up.
pub const MAX_TILE_BYTES: usize = TILE_SIZE as usize * TILE_SIZE as usize * 4 + 1024;

/// How the viewer wants the video: bits for sharpness against bandwidth (ADR 0034). The page
/// also picks the width for it. [`Quality::Balanced`] is what agents before 1.6.0 do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quality {
    /// Fewer bits, for a slow network.
    Fast,
    #[default]
    Balanced,
    /// More bits, for sharp text.
    Sharp,
}

impl Quality {
    fn byte(self) -> u8 {
        match self {
            Quality::Fast => 0,
            Quality::Balanced => 1,
            Quality::Sharp => 2,
        }
    }

    fn from_byte(b: u8) -> Result<Self, Error> {
        match b {
            0 => Ok(Quality::Fast),
            1 => Ok(Quality::Balanced),
            2 => Ok(Quality::Sharp),
            _ => Err(malformed("quality")),
        }
    }
}

/// What the viewer may do in a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopMode {
    View,
    Control,
}

impl DesktopMode {
    pub fn allows_input(self) -> bool {
        self == DesktopMode::Control
    }
}

/// The viewer's public key (its iroh endpoint key). Base64url in JSON.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ViewerKey(pub [u8; 32]);

impl Serialize for ViewerKey {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&crate::b64::encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for ViewerKey {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        crate::b64::decode_array::<32>(&text)
            .map(ViewerKey)
            .map_err(serde::de::Error::custom)
    }
}

/// Permission for one viewer to open one session (ADR 0026, Decision 4).
/// The agent uses a grant once and runs one session at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopGrant {
    pub viewer_key: ViewerKey,
    pub mode: DesktopMode,
    pub expires_at: u64,
    pub session_id: Uuid,
}

/// Why the agent refused a viewer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GrantRefusal {
    /// `expires_at` is not after `issued_at`, or more than [`GRANT_TTL_MS`] after it.
    BadLifetime,
    Expired,
    WrongViewer,
    WrongSession,
}

impl DesktopGrant {
    /// Check a grant when a viewer connects. `issued_at` is from the command that carried the
    /// grant; `dialer` is the key iroh authenticated; `session_id` is from the viewer's `Hello`.
    /// Single use is the agent's state, not checked here.
    pub fn check(
        &self,
        issued_at: u64,
        dialer: &ViewerKey,
        session_id: Uuid,
        now_ms: u64,
    ) -> Result<(), GrantRefusal> {
        if self.expires_at <= issued_at || self.expires_at - issued_at > GRANT_TTL_MS {
            return Err(GrantRefusal::BadLifetime);
        }
        if now_ms > self.expires_at {
            return Err(GrantRefusal::Expired);
        }
        if *dialer != self.viewer_key {
            return Err(GrantRefusal::WrongViewer);
        }
        if session_id != self.session_id {
            return Err(GrantRefusal::WrongSession);
        }
        Ok(())
    }
}

/// One changed rectangle: raw BGRA rows, compressed with zstd.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tile {
    pub x: u16,
    pub y: u16,
    /// 1 to [`TILE_SIZE`].
    pub w: u16,
    /// 1 to [`TILE_SIZE`].
    pub h: u16,
    pub zstd: Vec<u8>,
}

/// Why a session ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    /// The agent refused the viewer: no valid grant, or a session already runs.
    Denied,
    Idle,
    StoppedByOwner,
    /// The person at the device pressed Stop on the indicator (ADR 0026, Decision 5).
    StoppedAtDevice,
    HelperGone,
    /// The person at the device pressed Deny in the consent dialog (ADR 0026, Decision 6).
    DeniedAtDevice,
    /// Nobody answered the consent dialog within 30 seconds.
    NotAnswered,
    /// The sign-in screen, and on Windows the secure desktop (lock screen, UAC prompts,
    /// Ctrl+Alt+Del), is shared only when the device allows sessions without asking (ADR 0027,
    /// Decision 8).
    SignInNotAllowed,
    /// The desktop has no portal for this mode (ADR 0028): a Wayland session without
    /// xdg-desktop-portal, `control` where the backend has no RemoteDesktop portal (wlroots,
    /// sway), or a portal session that could not start.
    NoPortal,
}

/// Most sessions in [`ToViewer::Targets`].
pub const MAX_TARGETS: usize = 32;

/// Most monitors of one session.
pub const MAX_MONITORS: usize = 16;

/// Longest user or monitor name in bytes.
pub const MAX_NAME: usize = 256;

/// What kind of session a target is (ADR 0027).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionKind {
    /// The session on the device's own screen.
    Console,
    /// A Windows Remote Desktop session or another remote session.
    Remote,
    /// Another signed-in session that is not on the screen now.
    Other,
    /// The sign-in screen, with nobody signed in.
    SignIn,
}

/// One monitor of a session. Position and size are in the session's desktop pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Monitor {
    pub id: u32,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: u16,
    pub height: u16,
    pub primary: bool,
}

/// One session the viewer can pick, with its monitors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// The agent's number for the session, stable while the session lives.
    pub session: u32,
    pub kind: SessionKind,
    /// The signed-in user, empty for [`SessionKind::SignIn`].
    pub user: String,
    pub monitors: Vec<Monitor>,
}

/// Agent to viewer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToViewer {
    /// Size of the shared monitor. Sent first, and again when it changes.
    Screen {
        width: u16,
        height: u16,
    },
    /// Tiles that changed in one frame.
    Frame {
        number: u32,
        tiles: Vec<Tile>,
    },
    End(EndReason),
    /// The sessions and monitors the viewer can pick. Sent before the first `Screen`, and again
    /// when they change.
    Targets(Vec<Target>),
    /// One H.264 frame of the shared monitor, scaled to `width` × `height` (ADR 0034), in Annex B
    /// with the parameter sets in front of a key frame. Only after the viewer sent
    /// [`ToAgent::Video`]; a `Screen` with the monitor's own size comes first.
    Video {
        width: u16,
        height: u16,
        key: bool,
        data: Vec<u8>,
    },
    /// The device dropped input because its OS does not let the helper send it (macOS without
    /// Accessibility). Once per stream, and again after input worked in between. Only after
    /// [`ToAgent::Video`].
    InputBlocked,
    /// The device's OS shows the helper only its own windows and the desktop picture (macOS
    /// without Screen Recording): the picture goes on, but other windows are missing. Once per
    /// stream. Only after [`ToAgent::Video`].
    ScreenBlocked,
    /// The answer to [`ToAgent::Type`] or [`ToAgent::ReadClipboard`], once per request. Only to a
    /// viewer that sent one of them, so an older viewer never gets it.
    Text(TextReply),
}

/// Longest text of [`ToAgent::Type`] and of a [`TextReply::Clipboard`], in characters.
pub const MAX_TEXT_CHARS: usize = 4000;

/// What the device answers to a text request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextReply {
    /// [`ToAgent::Type`]: the text was typed.
    Typed,
    /// [`ToAgent::ReadClipboard`]: the clipboard's text, at most [`MAX_TEXT_CHARS`]
    /// characters; `cut` when the clipboard held more.
    Clipboard { text: String, cut: bool },
    /// The clipboard holds no text.
    Empty,
    /// This device's desktop cannot do it (reading the clipboard on Wayland, for example).
    Unsupported,
    /// The device's desktop helper is older than this request: the agent answers for it.
    OldHelper,
    /// The OS refused or failed.
    Failed,
}

impl TextReply {
    fn byte(&self) -> u8 {
        match self {
            TextReply::Typed => 0,
            TextReply::Clipboard { .. } => 1,
            TextReply::Empty => 2,
            TextReply::Unsupported => 3,
            TextReply::OldHelper => 4,
            TextReply::Failed => 5,
        }
    }
}

/// `text` without the characters a text request cannot carry, at most [`MAX_TEXT_CHARS`]
/// characters: line ends become `\n`, and control characters other than `\n` and `\t` go.
/// The second value is `true` when the text was longer.
pub fn clean_text(text: &str) -> (String, bool) {
    let mut out = String::new();
    let mut count = 0;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let c = match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                '\n'
            }
            '\n' | '\t' => c,
            c if c.is_control() => continue,
            c => c,
        };
        if count == MAX_TEXT_CHARS {
            return (out, true);
        }
        out.push(c);
        count += 1;
    }
    (out, false)
}

/// A text that [`clean_text`] keeps as it is and that is not empty.
fn check_text(text: &str) -> Result<(), Error> {
    if text.is_empty() {
        return Err(malformed("empty text"));
    }
    match clean_text(text) {
        (clean, false) if clean == text => Ok(()),
        (_, true) => Err(Error::TooLarge),
        _ => Err(malformed("text")),
    }
}

/// Mouse buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

/// Viewer to agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToAgent {
    /// First message: the session of the grant.
    Hello {
        session_id: Uuid,
    },
    MouseMove {
        x: u16,
        y: u16,
    },
    Button {
        button: Button,
        down: bool,
    },
    Wheel {
        dx: i16,
        dy: i16,
    },
    /// `code` is a USB HID usage ID on the keyboard page (0x07), the same on every OS.
    Key {
        code: u16,
        down: bool,
    },
    /// Show this monitor of this session. Not input: it works in view mode too.
    Select {
        session: u32,
        monitor: u32,
    },
    /// Send H.264 video at most `width` pixels across instead of tiles, where the device can
    /// (ADR 0034); `width` 0 keeps tiles. Either way it says that this viewer reads
    /// [`ToViewer::Video`] and [`ToViewer::InputBlocked`]; without it the agent sends neither.
    /// Sent again, it asks for a key frame. Not input: it works in view mode too. Only to an agent
    /// that knows it: an older agent ends the session on an unknown tag.
    /// `quality` other than [`Quality::Balanced`] adds a byte, which agents before 1.6.0 refuse
    /// as trailing bytes, so a viewer sends it only to 1.6.0 or later.
    Video {
        width: u16,
        quality: Quality,
    },
    /// Type this text on the device as characters, whatever its keyboard layout: at most
    /// [`MAX_TEXT_CHARS`], as [`clean_text`] leaves it, not empty. Input: control mode only.
    /// Only to an agent from 1.9.0: an older one ends the session on an unknown tag. The agent
    /// answers with [`ToViewer::Text`].
    Type {
        text: String,
    },
    /// Send the text on the device's clipboard once, with [`ToViewer::Text`]. Input: control mode
    /// only, the same as typing. Only to an agent from 1.9.0.
    ReadClipboard,
}

impl ToAgent {
    /// `true` for input events, which the agent drops in [`DesktopMode::View`].
    pub fn is_input(&self) -> bool {
        !matches!(
            self,
            ToAgent::Hello { .. } | ToAgent::Select { .. } | ToAgent::Video { .. }
        )
    }

    /// `true` for [`ToAgent::Type`] and [`ToAgent::ReadClipboard`], which the agent answers with
    /// [`ToViewer::Text`].
    pub fn is_text(&self) -> bool {
        matches!(self, ToAgent::Type { .. } | ToAgent::ReadClipboard)
    }
}

const T_SCREEN: u8 = 0x01;
const T_FRAME: u8 = 0x02;
const T_END: u8 = 0x03;
const T_TARGETS: u8 = 0x04;
const T_VIDEO: u8 = 0x05;
const T_INPUT_BLOCKED: u8 = 0x06;
const T_SCREEN_BLOCKED: u8 = 0x07;
const T_TEXT_REPLY: u8 = 0x08;
const T_HELLO: u8 = 0x10;
const T_MOVE: u8 = 0x11;
const T_BUTTON: u8 = 0x12;
const T_WHEEL: u8 = 0x13;
const T_KEY: u8 = 0x14;
const T_SELECT: u8 = 0x15;
const T_WANT_VIDEO: u8 = 0x16;
const T_TYPE: u8 = 0x17;
const T_READ_CLIPBOARD: u8 = 0x18;
/// Tag of [`ToAgent::Video`], for a reader that peeks.
pub const TAG_WANT_VIDEO: u8 = T_WANT_VIDEO;

impl ToViewer {
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        match self {
            ToViewer::Screen { width, height } => {
                out.push(T_SCREEN);
                out.extend(width.to_be_bytes());
                out.extend(height.to_be_bytes());
            }
            ToViewer::Frame { number, tiles } => {
                out.push(T_FRAME);
                out.extend(number.to_be_bytes());
                let count = u16::try_from(tiles.len()).map_err(|_| Error::TooLarge)?;
                out.extend(count.to_be_bytes());
                for t in tiles {
                    check_tile(t)?;
                    out.extend(t.x.to_be_bytes());
                    out.extend(t.y.to_be_bytes());
                    out.push(t.w as u8);
                    out.push(t.h as u8);
                    out.extend((t.zstd.len() as u32).to_be_bytes());
                    out.extend(&t.zstd);
                }
            }
            ToViewer::End(reason) => {
                out.push(T_END);
                out.push(match reason {
                    EndReason::Denied => 0,
                    EndReason::Idle => 1,
                    EndReason::StoppedByOwner => 2,
                    EndReason::StoppedAtDevice => 3,
                    EndReason::HelperGone => 4,
                    EndReason::DeniedAtDevice => 5,
                    EndReason::NotAnswered => 6,
                    EndReason::SignInNotAllowed => 7,
                    EndReason::NoPortal => 8,
                });
            }
            ToViewer::Targets(targets) => {
                out.push(T_TARGETS);
                if targets.len() > MAX_TARGETS {
                    return Err(Error::TooLarge);
                }
                out.push(targets.len() as u8);
                for t in targets {
                    out.extend(t.session.to_be_bytes());
                    out.push(kind_byte(t.kind));
                    put_name(&mut out, &t.user)?;
                    put_monitors(&mut out, &t.monitors)?;
                }
            }
            ToViewer::Video {
                width,
                height,
                key,
                data,
            } => {
                if *width == 0 || *height == 0 || data.is_empty() {
                    return Err(malformed("video frame"));
                }
                out.push(T_VIDEO);
                out.extend(width.to_be_bytes());
                out.extend(height.to_be_bytes());
                out.push(u8::from(*key));
                out.extend(data);
            }
            ToViewer::InputBlocked => out.push(T_INPUT_BLOCKED),
            ToViewer::ScreenBlocked => out.push(T_SCREEN_BLOCKED),
            ToViewer::Text(reply) => {
                out.push(T_TEXT_REPLY);
                out.push(reply.byte());
                if let TextReply::Clipboard { text, cut } = reply {
                    if !text.is_empty() {
                        check_text(text)?;
                    }
                    out.push(u8::from(*cut));
                    out.extend(text.as_bytes());
                }
            }
        }
        if out.len() > MAX_DESKTOP_MESSAGE {
            return Err(Error::TooLarge);
        }
        Ok(out)
    }

    pub fn decode(body: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(body)?;
        let msg = match r.u8()? {
            T_SCREEN => ToViewer::Screen {
                width: r.u16()?,
                height: r.u16()?,
            },
            T_FRAME => {
                let number = r.u32()?;
                let count = r.u16()?;
                let mut tiles = Vec::new();
                for _ in 0..count {
                    let tile = Tile {
                        x: r.u16()?,
                        y: r.u16()?,
                        w: u16::from(r.u8()?),
                        h: u16::from(r.u8()?),
                        zstd: {
                            let len = r.u32()? as usize;
                            r.bytes(len)?.to_vec()
                        },
                    };
                    check_tile(&tile)?;
                    tiles.push(tile);
                }
                ToViewer::Frame { number, tiles }
            }
            T_END => ToViewer::End(match r.u8()? {
                0 => EndReason::Denied,
                1 => EndReason::Idle,
                2 => EndReason::StoppedByOwner,
                3 => EndReason::StoppedAtDevice,
                4 => EndReason::HelperGone,
                5 => EndReason::DeniedAtDevice,
                6 => EndReason::NotAnswered,
                7 => EndReason::SignInNotAllowed,
                8 => EndReason::NoPortal,
                _ => return Err(malformed("end reason")),
            }),
            T_TARGETS => {
                let count = usize::from(r.u8()?);
                if count > MAX_TARGETS {
                    return Err(Error::TooLarge);
                }
                let mut targets = Vec::with_capacity(count);
                for _ in 0..count {
                    targets.push(Target {
                        session: r.u32()?,
                        kind: kind_from(r.u8()?)?,
                        user: r.name()?,
                        monitors: r.monitors()?,
                    });
                }
                ToViewer::Targets(targets)
            }
            T_VIDEO => {
                let (width, height, key) = (r.u16()?, r.u16()?, r.bool()?);
                let data = r.rest().to_vec();
                if width == 0 || height == 0 || data.is_empty() {
                    return Err(malformed("video frame"));
                }
                ToViewer::Video {
                    width,
                    height,
                    key,
                    data,
                }
            }
            T_INPUT_BLOCKED => ToViewer::InputBlocked,
            T_SCREEN_BLOCKED => ToViewer::ScreenBlocked,
            T_TEXT_REPLY => ToViewer::Text(match r.u8()? {
                0 => TextReply::Typed,
                1 => {
                    let cut = r.bool()?;
                    let text = String::from_utf8(r.rest().to_vec())
                        .map_err(|_| malformed("clipboard text"))?;
                    if !text.is_empty() {
                        check_text(&text)?;
                    }
                    TextReply::Clipboard { text, cut }
                }
                2 => TextReply::Empty,
                3 => TextReply::Unsupported,
                4 => TextReply::OldHelper,
                5 => TextReply::Failed,
                _ => return Err(malformed("text reply")),
            }),
            _ => return Err(malformed("message tag")),
        };
        r.finish()?;
        Ok(msg)
    }
}

impl ToAgent {
    /// A [`ToAgent::Type`] text that [`clean_text`] would change, or an empty one, does not
    /// decode: send what [`clean_text`] gives.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match *self {
            ToAgent::Type { ref text } => {
                out.push(T_TYPE);
                out.extend(text.as_bytes());
            }
            ToAgent::ReadClipboard => out.push(T_READ_CLIPBOARD),
            ToAgent::Hello { session_id } => {
                out.push(T_HELLO);
                out.extend(session_id.as_bytes());
            }
            ToAgent::MouseMove { x, y } => {
                out.push(T_MOVE);
                out.extend(x.to_be_bytes());
                out.extend(y.to_be_bytes());
            }
            ToAgent::Button { button, down } => {
                out.push(T_BUTTON);
                out.push(match button {
                    Button::Left => 0,
                    Button::Right => 1,
                    Button::Middle => 2,
                });
                out.push(u8::from(down));
            }
            ToAgent::Wheel { dx, dy } => {
                out.push(T_WHEEL);
                out.extend(dx.to_be_bytes());
                out.extend(dy.to_be_bytes());
            }
            ToAgent::Key { code, down } => {
                out.push(T_KEY);
                out.extend(code.to_be_bytes());
                out.push(u8::from(down));
            }
            ToAgent::Select { session, monitor } => {
                out.push(T_SELECT);
                out.extend(session.to_be_bytes());
                out.extend(monitor.to_be_bytes());
            }
            ToAgent::Video { width, quality } => {
                out.push(T_WANT_VIDEO);
                out.extend(width.to_be_bytes());
                if quality != Quality::Balanced {
                    out.push(quality.byte());
                }
            }
        }
        out
    }

    pub fn decode(body: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(body)?;
        let msg = match r.u8()? {
            T_HELLO => {
                let bytes = r.bytes(16)?;
                let mut id = [0u8; 16];
                id.copy_from_slice(bytes);
                ToAgent::Hello {
                    session_id: Uuid::from_bytes(id),
                }
            }
            T_MOVE => ToAgent::MouseMove {
                x: r.u16()?,
                y: r.u16()?,
            },
            T_BUTTON => ToAgent::Button {
                button: match r.u8()? {
                    0 => Button::Left,
                    1 => Button::Right,
                    2 => Button::Middle,
                    _ => return Err(malformed("button")),
                },
                down: r.bool()?,
            },
            T_WHEEL => ToAgent::Wheel {
                dx: r.u16()? as i16,
                dy: r.u16()? as i16,
            },
            T_KEY => ToAgent::Key {
                code: r.u16()?,
                down: r.bool()?,
            },
            T_SELECT => ToAgent::Select {
                session: r.u32()?,
                monitor: r.u32()?,
            },
            T_WANT_VIDEO => {
                let width = r.u16()?;
                let quality = match r.rest() {
                    [] => Quality::Balanced,
                    [b] => Quality::from_byte(*b)?,
                    _ => return Err(malformed("trailing bytes")),
                };
                ToAgent::Video { width, quality }
            }
            T_TYPE => {
                let text =
                    String::from_utf8(r.rest().to_vec()).map_err(|_| malformed("typed text"))?;
                check_text(&text)?;
                ToAgent::Type { text }
            }
            T_READ_CLIPBOARD => ToAgent::ReadClipboard,
            _ => return Err(malformed("message tag")),
        };
        r.finish()?;
        Ok(msg)
    }
}

fn check_tile(t: &Tile) -> Result<(), Error> {
    if t.w == 0 || t.h == 0 || t.w > TILE_SIZE || t.h > TILE_SIZE {
        return Err(malformed("tile size"));
    }
    if t.zstd.len() > MAX_TILE_BYTES {
        return Err(Error::TooLarge);
    }
    Ok(())
}

pub(crate) fn kind_byte(kind: SessionKind) -> u8 {
    match kind {
        SessionKind::Console => 0,
        SessionKind::Remote => 1,
        SessionKind::Other => 2,
        SessionKind::SignIn => 3,
    }
}

pub(crate) fn kind_from(byte: u8) -> Result<SessionKind, Error> {
    Ok(match byte {
        0 => SessionKind::Console,
        1 => SessionKind::Remote,
        2 => SessionKind::Other,
        3 => SessionKind::SignIn,
        _ => return Err(malformed("session kind")),
    })
}

pub(crate) fn put_name(out: &mut Vec<u8>, name: &str) -> Result<(), Error> {
    if name.len() > MAX_NAME {
        return Err(Error::TooLarge);
    }
    out.extend((name.len() as u16).to_be_bytes());
    out.extend(name.as_bytes());
    Ok(())
}

pub(crate) fn put_monitors(out: &mut Vec<u8>, monitors: &[Monitor]) -> Result<(), Error> {
    if monitors.len() > MAX_MONITORS {
        return Err(Error::TooLarge);
    }
    out.push(monitors.len() as u8);
    for m in monitors {
        out.extend(m.id.to_be_bytes());
        put_name(out, &m.name)?;
        out.extend(m.x.to_be_bytes());
        out.extend(m.y.to_be_bytes());
        out.extend(m.width.to_be_bytes());
        out.extend(m.height.to_be_bytes());
        out.push(u8::from(m.primary));
    }
    Ok(())
}

pub(crate) fn malformed(what: &str) -> Error {
    Error::Malformed(format!("desktop: {what}"))
}

pub(crate) struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    pub(crate) fn new(body: &'a [u8]) -> Result<Self, Error> {
        if body.len() > MAX_DESKTOP_MESSAGE {
            return Err(Error::TooLarge);
        }
        Ok(Reader { rest: body })
    }

    pub(crate) fn bytes(&mut self, n: usize) -> Result<&'a [u8], Error> {
        if n > self.rest.len() {
            return Err(malformed("truncated"));
        }
        let (head, tail) = self.rest.split_at(n);
        self.rest = tail;
        Ok(head)
    }

    pub(crate) fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.bytes(1)?[0])
    }

    pub(crate) fn u16(&mut self) -> Result<u16, Error> {
        let b = self.bytes(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    pub(crate) fn u32(&mut self) -> Result<u32, Error> {
        let b = self.bytes(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub(crate) fn bool(&mut self) -> Result<bool, Error> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(malformed("bool")),
        }
    }

    pub(crate) fn i32(&mut self) -> Result<i32, Error> {
        Ok(self.u32()? as i32)
    }

    pub(crate) fn u64(&mut self) -> Result<u64, Error> {
        let b = self.bytes(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Ok(u64::from_be_bytes(a))
    }

    pub(crate) fn name(&mut self) -> Result<String, Error> {
        let len = usize::from(self.u16()?);
        if len > MAX_NAME {
            return Err(Error::TooLarge);
        }
        String::from_utf8(self.bytes(len)?.to_vec()).map_err(|_| malformed("name"))
    }

    pub(crate) fn monitors(&mut self) -> Result<Vec<Monitor>, Error> {
        let count = usize::from(self.u8()?);
        if count > MAX_MONITORS {
            return Err(Error::TooLarge);
        }
        let mut monitors = Vec::with_capacity(count);
        for _ in 0..count {
            monitors.push(Monitor {
                id: self.u32()?,
                name: self.name()?,
                x: self.i32()?,
                y: self.i32()?,
                width: self.u16()?,
                height: self.u16()?,
                primary: self.bool()?,
            });
        }
        Ok(monitors)
    }

    /// No byte is left.
    pub(crate) fn at_end(&self) -> bool {
        self.rest.is_empty()
    }

    /// All bytes that are left.
    pub(crate) fn rest(&mut self) -> &'a [u8] {
        std::mem::take(&mut self.rest)
    }

    pub(crate) fn finish(self) -> Result<(), Error> {
        if self.rest.is_empty() {
            Ok(())
        } else {
            Err(malformed("trailing bytes"))
        }
    }
}
