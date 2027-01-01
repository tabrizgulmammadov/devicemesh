//! Live Mini App link (ADR 0021): a loopback HTTP endpoint that the owner publishes
//! with Tailscale Funnel. The page posts its Telegram `initData` and one action; the
//! bot checks the `initData` signature with its bot token and acts only for the owner.

use std::convert::Infallible;
use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::i18n::Lang;
use devicemesh_protocol::Quality;
use hmac::{KeyInit, Mac};
use http_body_util::{BodyExt, Full, Limited, combinators::BoxBody};
use hyper::body::{Body, Bytes, Frame, Incoming};
use hyper::header::{self, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use serde::Deserialize;
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, mpsc, oneshot};

use crate::join;
use crate::screen::{self, WebScreen};

type HmacSha256 = hmac::Hmac<sha2::Sha256>;

/// Telegram's `initData` is a few hundred bytes; anything longer is not from Telegram.
pub const MAX_INIT_DATA: usize = 4096;
/// The page asks again after this; an `initData` copied from a log works no longer than this.
pub const MAX_AGE_SECS: u64 = 3600;
/// Request body limit: `initData` plus one action. The largest action is a text for the screen
/// (`screentype`): [`devicemesh_protocol::MAX_TEXT_CHARS`] characters, at most 4 bytes each
/// in the page's JSON.
pub const MAX_BODY: usize = 24 * 1024;
/// Requests per minute for each account. The page sends a few per action.
pub const RATE_PER_MINUTE: u32 = 60;
/// Requests per minute from all accounts without a setup together: they can only look and set up.
pub const STRANGER_RATE_PER_MINUTE: u32 = 30;
/// Screen requests per minute (ADR 0031): the page posts input about 30 times a second.
pub const SCREEN_RATE_PER_MINUTE: u32 = 2400;
/// Connections served at the same time. The join paths need no Telegram account, so anyone can
/// hold a slot until a limit below ends it. One connection costs a task, a socket and hyper's
/// buffers, a few tens of KB, so 128 stay a few MB; disk, CPU and the main loop keep their own
/// limits ([`crate::upload::MAX_UPLOADS`], the request windows, `CALL_TIMEOUT`). With
/// [`HEADER_TIMEOUT`] a stranger must open about 25 new connections a second to keep it full.
const MAX_CONNECTIONS: usize = 128;
/// The request line and headers must arrive within this after the connection opens, or it
/// closes; a connection that sends nothing closes too. Tailscale Funnel passes headers on whole.
const HEADER_TIMEOUT: Duration = Duration::from_secs(5);
/// The body of a page or join request (a few KB at most) must arrive within this.
const BODY_TIMEOUT: Duration = Duration::from_secs(5);
/// A request that streams no screen ends after this.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// A screen stream ends after this; the grant behind it lasts 10 minutes.
const STREAM_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// A connection ends after this: one request each, and a file upload may take this long.
const CONN_TIMEOUT: Duration = Duration::from_secs(60 * 60);
/// An upload that sends no byte for this long ends.
const UPLOAD_IDLE: Duration = Duration::from_secs(15);
/// After [`UPLOAD_GRACE`], an upload must have averaged at least this many bytes a second
/// (64 kbit/s), so a client that sends a byte now and then cannot keep an upload slot for
/// [`CONN_TIMEOUT`]. A 500 MB file needs about 140 KB/s to finish within that anyway.
const MIN_UPLOAD_RATE: u64 = 8 * 1024;
/// The start of an upload that [`MIN_UPLOAD_RATE`] does not judge yet (a phone link warms up).
const UPLOAD_GRACE: Duration = Duration::from_secs(30);
/// The path of a file upload (`POST /v1/file?dev=<Device ID>&name=<name>&lang=<en|az|ru>`).
pub const FILE_PATH: &str = "/v1/file";

/// Where the bot serves the Mini App page in live mode (ADR 0035).
pub const PAGE_PATH: &str = "/app/";

/// One file of the Mini App page, built into the program so a release signs it (ADR 0035).
pub struct PageFile {
    pub name: &'static str,
    pub body: &'static [u8],
    pub kind: &'static str,
}

/// The files of `apps/telegram-bot/miniapp`, the same bytes as the GitHub Pages copy.
pub const PAGE_FILES: [PageFile; 6] = [
    PageFile {
        name: "index.html",
        body: include_bytes!("../miniapp/index.html"),
        kind: "text/html; charset=utf-8",
    },
    PageFile {
        name: "i18n.js",
        body: include_bytes!("../miniapp/i18n.js"),
        kind: "text/javascript; charset=utf-8",
    },
    PageFile {
        name: "app.js",
        body: include_bytes!("../miniapp/app.js"),
        kind: "text/javascript; charset=utf-8",
    },
    PageFile {
        name: "screen.js",
        body: include_bytes!("../miniapp/screen.js"),
        kind: "text/javascript; charset=utf-8",
    },
    PageFile {
        name: "app.css",
        body: include_bytes!("../miniapp/app.css"),
        kind: "text/css; charset=utf-8",
    },
    PageFile {
        name: "icon.svg",
        body: include_bytes!("../miniapp/icon.svg"),
        kind: "image/svg+xml",
    },
];

/// The page's own policy (its `<meta>` one) with calls to this origin only, and framing only by
/// Telegram Web; a `<meta>` policy cannot set `frame-ancestors`. Both policies apply.
pub const PAGE_CSP: &str = "default-src 'none'; script-src 'self' https://telegram.org; \
style-src 'self'; img-src 'self' data:; connect-src 'self'; base-uri 'none'; form-action 'none'; \
frame-ancestors https://web.telegram.org https://webk.telegram.org https://webz.telegram.org";

/// The key that the bot puts in its own page's address (`k=`) and that every API request must
/// carry (ADR 0035). A page on another host that the owner opens, the GitHub Pages copy from the
/// chat list included, gets the owner's signed `initData` but not this key, so it cannot act
/// even from a program that forges `Origin`. HMAC-SHA256 of a fixed label under the bot token:
/// it needs no file and changes with the token.
pub fn page_key(bot_token: &str) -> String {
    let mut mac = HmacSha256::new_from_slice(bot_token.as_bytes())
        .unwrap_or_else(|_| unreachable!("HMAC accepts any key length"));
    mac.update(b"devicemesh/v1/miniapp-page-key");
    mac.finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The address of the bot's own page (ADR 0035): the chat menu button opens it.
pub fn page_url(api_url: &str, key: &str) -> String {
    format!("{api_url}{PAGE_PATH}?api={api_url}&k={key}")
}

/// Compare two byte strings in time that depends only on their lengths.
pub(crate) fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[derive(Debug, PartialEq, Eq)]
pub enum InitDataError {
    TooLong,
    Malformed,
    BadSignature,
    Expired,
    NoUser,
}

impl InitDataError {
    /// The reason for the page. Only an old `initData` is the person's to fix.
    pub fn text(&self, l: Lang) -> String {
        match self {
            Self::Expired => ts!(
                l,
                "Telegram data is too old; close the page and open it again",
                "Telegram məlumatı köhnədir; səhifəni bağlayıb yenidən açın",
                "Данные Telegram устарели; закройте страницу и откройте снова",
            )
            .into(),
            e => e.to_string(),
        }
    }
}

impl std::fmt::Display for InitDataError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::TooLong => "Telegram data is too long",
            Self::Malformed => "Telegram data is malformed",
            Self::BadSignature => "Telegram data has a wrong signature",
            Self::Expired => "Telegram data is too old; close the page and open it again",
            Self::NoUser => "Telegram data names no user",
        })
    }
}

/// The Telegram user ID in `initData`, after the bot-token check from the Telegram
/// Mini Apps documentation: the data-check string is every field except `hash`, as
/// `key=value` lines sorted by key; the key is HMAC-SHA256 of the bot token under
/// "WebAppData"; `hash` is HMAC-SHA256 of the data-check string under that key.
pub fn verify_init_data(
    init_data: &str,
    bot_token: &str,
    now_ms: u64,
) -> Result<i64, InitDataError> {
    if init_data.len() > MAX_INIT_DATA {
        return Err(InitDataError::TooLong);
    }
    let mut fields: Vec<(String, String)> = form_urlencoded::parse(init_data.as_bytes())
        .into_owned()
        .collect();
    fields.sort();
    if fields.windows(2).any(|w| w[0].0 == w[1].0) {
        return Err(InitDataError::Malformed);
    }
    let at = fields
        .iter()
        .position(|(k, _)| k == "hash")
        .ok_or(InitDataError::Malformed)?;
    let (_, hash) = fields.remove(at);
    let tag = hex32(&hash).ok_or(InitDataError::Malformed)?;
    let check = fields
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut mac = HmacSha256::new_from_slice(&data_key(bot_token))
        .unwrap_or_else(|_| unreachable!("HMAC accepts any key length"));
    mac.update(check.as_bytes());
    // Constant-time compare.
    mac.verify_slice(&tag)
        .map_err(|_| InitDataError::BadSignature)?;
    let field = |name: &str| {
        fields
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    };
    let auth_date: u64 = field("auth_date")
        .and_then(|v| v.parse().ok())
        .ok_or(InitDataError::Malformed)?;
    let now = now_ms / 1000;
    if auth_date > now + 60 || now.saturating_sub(auth_date) > MAX_AGE_SECS {
        return Err(InitDataError::Expired);
    }
    #[derive(Deserialize)]
    struct User {
        id: i64,
    }
    let user: User = field("user")
        .and_then(|v| serde_json::from_str(v).ok())
        .ok_or(InitDataError::NoUser)?;
    Ok(user.id)
}

/// Fields of an `initData` that [`verify_init_data`] already checked: the launch's
/// `start_param` and the account's name as a device shows it (plain characters only).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Launch {
    pub start_param: Option<String>,
    pub name: String,
}

/// Read the [`Launch`] of a checked `initData`.
pub fn launch(init_data: &str) -> Launch {
    #[derive(Deserialize)]
    struct User {
        id: i64,
        first_name: Option<String>,
        username: Option<String>,
    }
    let mut out = Launch::default();
    for (k, v) in form_urlencoded::parse(init_data.as_bytes()) {
        match k.as_ref() {
            "start_param" => out.start_param = Some(v.into_owned()),
            "user" => {
                if let Ok(u) = serde_json::from_str::<User>(&v) {
                    let first = u.first_name.as_deref().map(crate::text::shown);
                    let user = u
                        .username
                        .as_deref()
                        .map(|n| format!("@{}", crate::text::shown(n)));
                    out.name = match (first, user) {
                        (Some(f), Some(u)) => format!("{f} {u}"),
                        (Some(n), None) | (None, Some(n)) => n,
                        (None, None) => u.id.to_string(),
                    };
                }
            }
            _ => {}
        }
    }
    out
}

/// HMAC-SHA256 of the bot token under the key "WebAppData".
pub fn data_key(bot_token: &str) -> [u8; 32] {
    let mut mac = HmacSha256::new_from_slice(b"WebAppData")
        .unwrap_or_else(|_| unreachable!("HMAC accepts any key length"));
    mac.update(bot_token.as_bytes());
    mac.finalize().into_bytes().into()
}

fn hex32(text: &str) -> Option<[u8; 32]> {
    let b = text.as_bytes();
    if b.len() != 64 {
        return None;
    }
    let digit = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    let mut out = [0u8; 32];
    for (o, [hi, lo]) in out.iter_mut().zip(b.as_chunks::<2>().0) {
        *o = digit(*hi)? << 4 | digit(*lo)?;
    }
    Some(out)
}

/// `scheme://host[:port]` of an https address: the Origin header that the page sends.
pub fn origin_of(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    (!host.is_empty() && !host.contains('@')).then(|| format!("https://{}", host.to_lowercase()))
}

/// A public Tailscale Funnel address; the device's `--bot` takes the same form.
pub use devicemesh_protocol::valid_api_url;

/// The Telegram accounts that have a setup on this bot, each with its own Mini App screen
/// (ADR 0031): the owner and each account that set up its own DeviceMesh here. Shared with the
/// endpoint, so it can refuse other accounts before it counts or serves a request: screen
/// requests do not go through the main loop (threat T35).
#[derive(Default)]
pub struct Users(std::sync::RwLock<std::collections::HashMap<i64, Arc<WebScreen>>>);

impl Users {
    fn map(
        &self,
    ) -> std::sync::RwLockReadGuard<'_, std::collections::HashMap<i64, Arc<WebScreen>>> {
        self.0
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn map_mut(
        &self,
    ) -> std::sync::RwLockWriteGuard<'_, std::collections::HashMap<i64, Arc<WebScreen>>> {
        self.0
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Serve `user` with this screen. Telegram user IDs are positive; anything else is ignored.
    pub fn insert(&self, user: i64, screen: Arc<WebScreen>) {
        if user > 0 {
            self.map_mut().insert(user, screen);
        }
    }

    /// Stop serving `user`, and end their screen session.
    pub fn remove(&self, user: i64) {
        if let Some(screen) = self.map_mut().remove(&user) {
            screen.end();
        }
    }

    pub fn is(&self, user: i64) -> bool {
        user > 0 && self.map().contains_key(&user)
    }

    pub fn screen(&self, user: i64) -> Option<Arc<WebScreen>> {
        self.map().get(&user).cloned()
    }
}

/// The join store and the way to the main loop, for the join calls of devices.
#[derive(Clone)]
pub struct JoinApi {
    pub joins: join::Joins,
    pub calls: mpsc::Sender<join::JoinCall>,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// One page request for the main loop. The answer is the HTTP status and a JSON body.
pub struct Call {
    /// The Telegram account, from `initData` that the endpoint checked.
    pub user: i64,
    pub init_data: String,
    pub action: String,
    /// The page's language, for an account without a setup (a setup has its own).
    pub lang: Lang,
    pub answer: oneshot::Sender<(u16, String)>,
    /// A file from `POST /v1/file`: the endpoint checked the account and stored the bytes.
    /// `action` is empty then.
    pub file: Option<FileCall>,
    /// `GET /v1/dl/<token>`: the phone came for a download that the page asked for. `action` is
    /// empty then; the bytes go to `sink`.
    pub download: Option<DownloadCall>,
}

/// A download that the phone started, for the main loop.
pub struct DownloadCall {
    pub ticket: crate::bigfile::DownloadTicket,
    pub sink: crate::bigfile::Sink,
}

/// Download addresses that the page asked for, by token, with the account. Each works once.
#[derive(Clone, Default)]
pub struct Downloads(
    Arc<Mutex<std::collections::HashMap<String, (i64, crate::bigfile::DownloadTicket)>>>,
);

impl Downloads {
    /// Keep a new address; old ones that expired go.
    pub fn add(&self, user: i64, ticket: crate::bigfile::DownloadTicket, now_ms: u64) {
        if let Ok(mut m) = self.0.lock() {
            m.retain(|_, (_, t)| t.expires_at > now_ms);
            m.insert(ticket.token.clone(), (user, ticket));
        }
    }

    /// Take an address (once).
    fn take(&self, token: &str) -> Option<(i64, crate::bigfile::DownloadTicket)> {
        self.0.lock().ok()?.remove(token)
    }
}

/// The path prefix of a download (`GET /v1/dl/<token>`).
pub const DOWNLOAD_PATH: &str = "/v1/dl/";

/// An uploaded file for one device, from the endpoint to the main loop.
pub struct FileCall {
    pub device: devicemesh_protocol::DeviceId,
    pub offer: devicemesh_protocol::FileOffer,
    /// Dropped: the file is deleted.
    pub upload: crate::upload::Upload,
}

/// A fixed one-minute window for the whole endpoint.
struct Window {
    start: Instant,
    count: u32,
    limit: u32,
}

impl Window {
    fn new(limit: u32) -> Self {
        Self {
            start: Instant::now(),
            count: 0,
            limit,
        }
    }

    fn allow(&mut self, now: Instant) -> bool {
        if now.duration_since(self.start) >= Duration::from_secs(60) {
            self.start = now;
            self.count = 0;
        }
        self.count += 1;
        self.count <= self.limit
    }
}

/// The windows of each account: one for chat actions, one for screen requests, so one account
/// cannot use up another's. Accounts without a setup share one small window (user 0).
#[derive(Default)]
struct Windows(Mutex<std::collections::HashMap<(i64, bool), Window>>);

impl Windows {
    fn allow(&self, user: i64, screen: bool) -> bool {
        let limit = match (user, screen) {
            (0, _) => STRANGER_RATE_PER_MINUTE,
            (_, true) => SCREEN_RATE_PER_MINUTE,
            (_, false) => RATE_PER_MINUTE,
        };
        let mut windows = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Accounts without a setup get a window of their own for a QR pairing: drop the old
        // ones before the map grows.
        if windows.len() > 1000 {
            let now = Instant::now();
            windows.retain(|_, w| now.duration_since(w.start) < Duration::from_secs(60));
        }
        windows
            .entry((user, screen))
            .or_insert_with(|| Window::new(limit))
            .allow(Instant::now())
    }
}

/// A screen request from the page (ADR 0031). The token is the one that the `screen`
/// action returned; it is the only way to the session.
#[derive(Debug, PartialEq, Eq)]
enum ScreenCall {
    /// `{"v":2,"op":"screenstream","tk":"...","w":1280,"vc":1,"q":2}`: the picture stream; `vc` 1
    /// asks for H.264 where the device can (ADR 0034); `q` the video quality: 0 fast, 1 (or
    /// none) balanced, 2 sharp.
    Stream(String, u16, bool, Quality),
    /// `{"v":2,"op":"screeninput","tk":"...","e":[...]}`: input events.
    Input(String, Vec<screen::Event>),
    /// `{"v":2,"op":"screenstop","tk":"..."}`: end the session.
    Stop(String),
    /// `{"v":2,"op":"screenwidth","tk":"...","w":2560}`: the page zoomed; the stream sends the
    /// picture this wide at most from now on.
    Width(String, u16),
    /// `{"v":2,"op":"screenquality","tk":"...","q":2}`: the page picked another video quality.
    Quality(String, Quality),
    /// `{"v":2,"op":"screentype","tk":"...","s":"text"}`: type the text on the device;
    /// `{"v":2,"op":"screenclip","tk":"..."}`: send the device's clipboard text once. Control
    /// mode only; the answer comes on the stream.
    Text(String, screen::TextRequest),
}

impl ScreenCall {
    /// None: not a screen request; the main loop answers it.
    fn parse(action: &str) -> Option<Result<Self, ()>> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            v: u32,
            op: String,
            tk: String,
            w: Option<u16>,
            vc: Option<u8>,
            q: Option<u8>,
            e: Option<serde_json::Value>,
            s: Option<String>,
        }
        let head: serde_json::Value = serde_json::from_str(action).ok()?;
        let op = head.get("op")?.as_str()?;
        if !matches!(
            op,
            "screenstream"
                | "screeninput"
                | "screenstop"
                | "screenwidth"
                | "screenquality"
                | "screentype"
                | "screenclip"
        ) {
            return None;
        }
        let Ok(w) = serde_json::from_value::<Wire>(head) else {
            return Some(Err(()));
        };
        let token_ok = w.tk.len() == 64 && w.tk.bytes().all(|c| c.is_ascii_hexdigit());
        if w.v != 2 || !token_ok {
            return Some(Err(()));
        }
        let video = match w.vc {
            None | Some(0) => false,
            Some(1) if w.op == "screenstream" => true,
            Some(_) => return Some(Err(())),
        };
        let takes_q = matches!(w.op.as_str(), "screenstream" | "screenquality");
        let quality = match w.q {
            None | Some(1) => Quality::Balanced,
            Some(0) if takes_q => Quality::Fast,
            Some(2) if takes_q => Quality::Sharp,
            Some(_) => return Some(Err(())),
        };
        if w.s.is_some() && w.op != "screentype" {
            return Some(Err(()));
        }
        Some(match (w.op.as_str(), w.w, w.e) {
            ("screentype", None, None) if w.q.is_none() => match w.s {
                // At most the limit, and something to type once cleaned.
                Some(s) => match devicemesh_protocol::clean_text(&s) {
                    (clean, false) if !clean.is_empty() => {
                        Ok(Self::Text(w.tk, screen::TextRequest::Type(clean)))
                    }
                    _ => Err(()),
                },
                None => Err(()),
            },
            ("screenclip", None, None) if w.q.is_none() => {
                Ok(Self::Text(w.tk, screen::TextRequest::ReadClipboard))
            }
            ("screenstream", Some(width), None) => Ok(Self::Stream(w.tk, width, video, quality)),
            ("screeninput", None, Some(e)) => screen::parse_events(&e)
                .map(|e| Self::Input(w.tk, e))
                .ok_or(()),
            ("screenstop", None, None) => Ok(Self::Stop(w.tk)),
            ("screenwidth", Some(width), None) => Ok(Self::Width(w.tk, width)),
            ("screenquality", None, None) if w.q.is_some() => Ok(Self::Quality(w.tk, quality)),
            _ => Err(()),
        })
    }
}

/// The picture stream as a response body. It ends after [`STREAM_TIMEOUT`].
struct StreamBody(
    mpsc::Receiver<Bytes>,
    std::pin::Pin<Box<tokio::time::Sleep>>,
);

impl StreamBody {
    fn new(rx: mpsc::Receiver<Bytes>) -> Self {
        Self(rx, Box::pin(tokio::time::sleep(STREAM_TIMEOUT)))
    }
}

impl Body for StreamBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        if self.1.as_mut().poll(cx).is_ready() {
            return std::task::Poll::Ready(None);
        }
        self.0.poll_recv(cx).map(|b| b.map(|b| Ok(Frame::data(b))))
    }
}

type Answer = Response<BoxBody<Bytes, std::io::Error>>;

/// A download as a response body: the pieces as they come from the device. An `Err` ends the
/// response with an error, so the phone does not keep a broken file.
struct DownloadBody(mpsc::Receiver<crate::bigfile::Chunk>);

impl Body for DownloadBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<Frame<Bytes>, std::io::Error>>> {
        self.0.poll_recv(cx).map(|c| {
            c.map(|c| match c {
                Ok(bytes) => Ok(Frame::data(Bytes::from(bytes))),
                Err(why) => Err(std::io::Error::other(why)),
            })
        })
    }
}

/// `Full` and the screen stream never fail; the answer type allows a failing download.
fn never(e: Infallible) -> std::io::Error {
    match e {}
}

/// Bind the endpoint. Only a loopback address: Tailscale Funnel proxies to 127.0.0.1.
pub async fn bind(addr: SocketAddr) -> std::io::Result<TcpListener> {
    if !addr.ip().is_loopback() {
        return Err(std::io::Error::other(
            "api_listen must be a loopback address",
        ));
    }
    TcpListener::bind(addr).await
}

/// Serve the page (`GET /app/...`) and `POST /v1` until the process stops. Each request with
/// valid `initData` goes to the main loop as a [`Call`]. `origin` is the endpoint's own
/// (`api_url`): only the page that the bot serves may call it (ADR 0035). File uploads take
/// `slots`, whose owner the main loop keeps up to date.
#[allow(clippy::too_many_arguments)]
pub async fn serve(
    listener: TcpListener,
    origin: String,
    bot_token: String,
    users: Arc<Users>,
    calls: mpsc::Sender<Call>,
    join: JoinApi,
    uploads: PathBuf,
    slots: Arc<crate::upload::Slots>,
    downloads: Downloads,
) {
    let Ok(origin) = HeaderValue::from_str(&origin) else {
        return;
    };
    crate::upload::clean(&uploads);
    let files = Files {
        dir: uploads.into(),
        slots,
    };
    let key: Arc<str> = page_key(&bot_token).into();
    let bot_token: Arc<str> = bot_token.into();
    let gate = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let window = Arc::new(Windows::default());
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(s) => s,
            Err(e) => {
                devicemesh_store::log_line!("Mini App endpoint: {e}");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        // Too many open connections: close this one at once.
        let Ok(permit) = gate.clone().try_acquire_owned() else {
            continue;
        };
        let (origin, token, key, users, calls, window, join, files, downloads) = (
            origin.clone(),
            bot_token.clone(),
            key.clone(),
            users.clone(),
            calls.clone(),
            window.clone(),
            join.clone(),
            files.clone(),
            downloads.clone(),
        );
        tokio::spawn(async move {
            let service = hyper::service::service_fn(move |req| {
                handle(
                    req,
                    peer,
                    origin.clone(),
                    token.clone(),
                    key.clone(),
                    users.clone(),
                    calls.clone(),
                    window.clone(),
                    join.clone(),
                    files.clone(),
                    downloads.clone(),
                )
            });
            let conn = hyper::server::conn::http1::Builder::new()
                .timer(hyper_util::rt::TokioTimer::new())
                .header_read_timeout(HEADER_TIMEOUT)
                .keep_alive(false)
                .serve_connection(hyper_util::rt::TokioIo::new(stream), service);
            // Each request bounds its own wait (CALL_TIMEOUT); a screen stream ends after
            // STREAM_TIMEOUT by itself, an upload at the latest here.
            let _ = tokio::time::timeout(CONN_TIMEOUT, conn).await;
            drop(permit);
        });
    }
}

/// The client of a join call, for the join limits of each client.
///
/// The endpoint listens on loopback only, so the peer address is Tailscale's own. Tailscale
/// Serve and Funnel proxy with Go's `httputil.ReverseProxy` in its `Rewrite` mode, which drops
/// any `X-Forwarded-For` that the client sent, and then set the header to exactly one address:
/// the client's, which for Funnel the Funnel ingress reports. So the one address in a single
/// `X-Forwarded-For` header is the real client. Anything else (no header, several headers, a
/// list, a value that is no address) did not come from Tailscale: then the peer address counts,
/// and every such caller shares it.
///
/// Limits: behind another proxy that passes a client's own header on, a client can name any
/// address and so escape its own limit (the limits for all clients together still hold); a
/// proxy that appends to the header makes a list, and all its clients share one limit. A
/// program on the bot's computer can reach the loopback port and send any header too.
fn join_client(headers: &hyper::HeaderMap, peer: SocketAddr) -> join::Client {
    let mut forwarded = headers.get_all("x-forwarded-for").iter();
    let ip = match (forwarded.next(), forwarded.next()) {
        (Some(one), None) => one
            .to_str()
            .ok()
            .and_then(|v| v.trim().parse::<std::net::IpAddr>().ok()),
        _ => None,
    };
    join::Client::of(ip.unwrap_or(peer.ip()))
}

/// One file of the page, with the headers that keep it to Telegram and this origin.
fn page_file(path: &str) -> Option<Answer> {
    let name = path.strip_prefix(PAGE_PATH)?;
    let name = if name.is_empty() { "index.html" } else { name };
    let file = PAGE_FILES.iter().find(|f| f.name == name)?;
    let mut r = Response::new(
        Full::new(Bytes::from_static(file.body))
            .map_err(never)
            .boxed(),
    );
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(file.kind));
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(PAGE_CSP),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    // The address holds the page key: no Referer to telegram.org or anywhere else.
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("same-origin"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    Some(r)
}

#[allow(clippy::too_many_arguments)]
async fn handle(
    req: Request<Incoming>,
    peer: SocketAddr,
    origin: HeaderValue,
    bot_token: Arc<str>,
    key: Arc<str>,
    users: Arc<Users>,
    calls: mpsc::Sender<Call>,
    window: Arc<Windows>,
    join: JoinApi,
    files: Files,
    downloads: Downloads,
) -> Result<Answer, Infallible> {
    let reply = |status: u16, body: BoxBody<Bytes, std::io::Error>, kind: &'static str| {
        let mut r = Response::new(body);
        *r.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST);
        let h = r.headers_mut();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
        // Same origin only: no CORS header, so no other site's page may read an answer.
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        h.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        h.insert(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        );
        Ok(r)
    };
    let answer = |status: u16, body: String| {
        reply(
            status,
            Full::new(Bytes::from(body)).map_err(never).boxed(),
            "application/json",
        )
    };
    let error = |text: &str| serde_json::json!({ "ok": false, "error": text }).to_string();
    // A download (`GET /v1/dl/<token>`): Telegram's client fetches it, with no Origin and no
    // initData; the one-time token is the key.
    if let Some(token) = req.uri().path().strip_prefix(DOWNLOAD_PATH) {
        if req.method() != Method::GET {
            return answer(405, error("GET only"));
        }
        let token = token.to_owned();
        let origin = req.headers().get(header::ORIGIN).cloned();
        return Ok(download(&token, origin, &downloads, &calls, &window).await);
    }
    // The page itself (ADR 0035). A top-level load sends no Origin; the files hold no data.
    if req.method() == Method::GET {
        return match page_file(req.uri().path()) {
            Some(file) => Ok(file),
            None => answer(404, error("not found")),
        };
    }
    // QR pairing (join): a device calls, not the page, so it has no Origin and no initData. Each
    // call is signed by the device key and answers at once.
    let path = req.uri().path();
    if req.method() == Method::POST && matches!(path, join::HELLO_PATH | join::WAIT_PATH) {
        let path = path.to_owned();
        let client = join_client(req.headers(), peer);
        let body = Limited::new(req.into_body(), join::MAX_JOIN_BODY).collect();
        let Ok(Ok(body)) = tokio::time::timeout(BODY_TIMEOUT, body).await else {
            return answer(413, error("request too large or too slow"));
        };
        let (status, body) = join::answer(
            &join.joins,
            &join.calls,
            client,
            &path,
            &body.to_bytes(),
            now_ms(),
        )
        .await;
        return answer(status, body);
    }
    // A browser sends Origin on every POST. Only the bot's own page may call: the GitHub Pages
    // copy and other sites' pages get nothing (ADR 0035).
    if req.headers().get(header::ORIGIN) != Some(&origin) {
        return answer(403, error("wrong origin"));
    }
    if req.method() == Method::POST && req.uri().path() == FILE_PATH {
        let (status, body) =
            file_upload(req, &bot_token, &key, &users, &calls, &window, &files).await;
        return answer(status, body);
    }
    if req.method() != Method::POST || req.uri().path() != "/v1" {
        return answer(404, error("not found"));
    }
    let body = Limited::new(req.into_body(), MAX_BODY).collect();
    let Ok(Ok(body)) = tokio::time::timeout(BODY_TIMEOUT, body).await else {
        return answer(413, error("request too large or too slow"));
    };
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Wire {
        init_data: String,
        /// The page key from the page's own address (ADR 0035).
        #[serde(default)]
        key: String,
        action: String,
        /// The page's language: "en", "az" or "ru".
        #[serde(default)]
        lang: String,
    }
    let Ok(wire) = serde_json::from_slice::<Wire>(&body.to_bytes()) else {
        return answer(400, error("bad request"));
    };
    let l = Lang::from_code(&wire.lang);
    // Origin can be forged outside a browser, with an initData that another page of this bot
    // captured; the key is only in the address that the bot gave its own menu button.
    if !same_bytes(wire.key.as_bytes(), key.as_bytes()) {
        return answer(
            403,
            error(ts!(
                l,
                "open DeviceMesh from the menu button of the bot chat",
                "DeviceMesh-i bot söhbətindəki menyu düyməsi ilə açın",
                "откройте DeviceMesh кнопкой меню в чате бота",
            )),
        );
    }
    let user = match verify_init_data(&wire.init_data, &bot_token, now_ms()) {
        Ok(user) => user,
        Err(e) => return answer(401, error(&e.text(l))),
    };
    // Any Telegram account that opens the page gets initData signed with the bot token. An
    // account with a setup here is served with its own screen and limits; screen requests
    // skip the main loop's check (threat T35), and no account may use up another's (audit L5).
    // An account without a setup may only look and send the setup form, in a small window
    // that all such accounts share.
    let screen_call = ScreenCall::parse(&wire.action);
    let screen = users.screen(user);
    let op = crate::signup::op(&wire.action);
    let counted = match (&screen, &screen_call) {
        (Some(_), _) => user,
        // The page of a QR pairing asks every 2 seconds: each account has its own window
        // for it, so one person setting up does not use up the others' (the store keeps at
        // most MAX_OPEN_JOINS joins).
        (None, None) if op.as_deref() == Some("join") => user,
        (None, None)
            if op
                .as_deref()
                .is_some_and(|op| matches!(op, "devices" | "ping" | "setup")) =>
        {
            0
        }
        (None, _) => return answer(403, error(no_setup(l))),
    };
    // Count only signed requests (audit L5). Bad requests cost one HMAC; the connection cap
    // bounds them.
    if !window.allow(counted, screen_call.is_some()) {
        return answer(
            429,
            error(ts!(
                l,
                "too many requests; wait a minute",
                "sorğular həddən çoxdur; bir dəqiqə gözləyin",
                "слишком много запросов; подождите минуту",
            )),
        );
    }
    // Screen requests skip the main loop: the token came from this account's request (ADR 0031).
    match (screen_call, screen) {
        (None, _) => {}
        (Some(_), None) => {
            return answer(403, error(no_setup(l)));
        }
        (Some(Err(())), _) => return answer(400, error("bad screen request")),
        (Some(Ok(ScreenCall::Stream(token, width, video, quality))), Some(screen)) => {
            let Some(rx) = screen.stream(&token, width, video, quality) else {
                return answer(
                    410,
                    error(ts!(
                        l,
                        "this screen session ended; open it again",
                        "bu ekran sessiyası bitib; ekranı yenidən açın",
                        "этот сеанс экрана завершён; откройте его снова",
                    )),
                );
            };
            return reply(
                200,
                BodyExt::boxed(StreamBody::new(rx).map_err(never)),
                "application/octet-stream",
            );
        }
        (Some(Ok(ScreenCall::Input(token, events))), Some(screen)) => {
            return match screen.input(&token, &events) {
                Ok(()) => answer(200, serde_json::json!({ "ok": true }).to_string()),
                Err(why) => answer(409, error(why)),
            };
        }
        (Some(Ok(ScreenCall::Width(token, width))), Some(screen)) => {
            return if screen.resize(&token, width) {
                answer(200, serde_json::json!({ "ok": true }).to_string())
            } else {
                answer(409, error("this screen session ended"))
            };
        }
        (Some(Ok(ScreenCall::Quality(token, quality))), Some(screen)) => {
            return if screen.set_quality(&token, quality) {
                answer(200, serde_json::json!({ "ok": true }).to_string())
            } else {
                answer(409, error("this screen session ended"))
            };
        }
        (Some(Ok(ScreenCall::Text(token, request))), Some(screen)) => {
            return match screen.text(&token, request) {
                Ok(()) => answer(200, serde_json::json!({ "ok": true }).to_string()),
                Err(why) => answer(409, error(&why)),
            };
        }
        (Some(Ok(ScreenCall::Stop(token))), Some(screen)) => {
            screen.stop(&token);
            return answer(200, serde_json::json!({ "ok": true }).to_string());
        }
    }
    let (tx, rx) = oneshot::channel();
    let call = Call {
        user,
        init_data: wire.init_data,
        action: wire.action,
        lang: l,
        answer: tx,
        file: None,
        download: None,
    };
    if calls.try_send(call).is_err() {
        return answer(
            503,
            error(ts!(
                l,
                "the bot is busy; try again",
                "bot məşğuldur; yenidən cəhd edin",
                "бот занят; попробуйте ещё раз",
            )),
        );
    }
    match tokio::time::timeout(CALL_TIMEOUT, rx).await {
        Ok(Ok((status, body))) => answer(status, body),
        Ok(Err(_)) => answer(
            503,
            error(ts!(l, "the bot stopped", "bot dayandı", "бот остановился")),
        ),
        Err(_) => answer(
            504,
            error(ts!(
                l,
                "the bot took too long; try again",
                "bot çox gec cavab verdi; yenidən cəhd edin",
                "бот отвечал слишком долго; попробуйте ещё раз",
            )),
        ),
    }
}

/// Telegram's web clients may fetch a download from another origin.
const DOWNLOAD_ORIGINS: [&str; 3] = [
    "https://web.telegram.org",
    "https://webk.telegram.org",
    "https://webz.telegram.org",
];

/// `GET /v1/dl/<token>`: take the address (once), hand the download to the main loop, and
/// stream the device's bytes as they come.
async fn download(
    token: &str,
    origin: Option<HeaderValue>,
    downloads: &Downloads,
    calls: &mpsc::Sender<Call>,
    window: &Windows,
) -> Answer {
    let plain = |status: u16, text: &str| {
        let mut r = Response::new(
            Full::new(Bytes::from(text.to_owned()))
                .map_err(never)
                .boxed(),
        );
        *r.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST);
        r.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; charset=utf-8"),
        );
        r
    };
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return plain(404, "not found");
    }
    let Some((user, ticket)) = downloads.take(token) else {
        return plain(404, "this download address was used or is unknown");
    };
    if ticket.expires_at <= now_ms() {
        return plain(410, "this download address expired; press To phone again");
    }
    if !window.allow(user, false) {
        return plain(429, "too many requests; wait a minute");
    }
    let (sink, rx) = mpsc::channel(8);
    let (tx, answer) = oneshot::channel();
    let call = Call {
        user,
        init_data: String::new(),
        action: String::new(),
        lang: Lang::default(),
        answer: tx,
        file: None,
        download: Some(DownloadCall {
            ticket: ticket.clone(),
            sink,
        }),
    };
    if calls.try_send(call).is_err() {
        return plain(503, "the bot is busy; try again");
    }
    match tokio::time::timeout(CALL_TIMEOUT, answer).await {
        Ok(Ok((200, _))) => {}
        Ok(Ok((status, body))) => return plain(status, &body),
        _ => return plain(503, "the bot did not start the download"),
    }
    let mut r = Response::new(BodyExt::boxed(DownloadBody(rx)));
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(ticket.size));
    if let Ok(v) = HeaderValue::from_str(&attachment(ticket.name.as_str())) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    let allowed = origin
        .filter(|o| {
            DOWNLOAD_ORIGINS
                .iter()
                .any(|a| o.as_bytes() == a.as_bytes())
        })
        .unwrap_or_else(|| HeaderValue::from_static(DOWNLOAD_ORIGINS[0]));
    h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, allowed);
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    r
}

/// `Content-Disposition` for a download: an ASCII fallback name and the UTF-8 name (RFC 6266).
fn attachment(name: &str) -> String {
    let ascii: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let encoded: String = name
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

/// Where uploads go and who uploads now.
#[derive(Clone)]
struct Files {
    dir: Arc<Path>,
    slots: Arc<crate::upload::Slots>,
}

/// `POST /v1/file`: every check runs before the first byte of the body is read; then the
/// bytes go to a file in `uploads/`, and the main loop gets a [`Call`] with it.
async fn file_upload(
    req: Request<Incoming>,
    bot_token: &str,
    key: &str,
    users: &Users,
    calls: &mpsc::Sender<Call>,
    window: &Windows,
    files: &Files,
) -> (u16, String) {
    let error = |text: &str| serde_json::json!({ "ok": false, "error": text }).to_string();
    let query: std::collections::HashMap<String, String> =
        form_urlencoded::parse(req.uri().query().unwrap_or_default().as_bytes())
            .into_owned()
            .collect();
    let l = Lang::from_code(query.get("lang").map_or("", String::as_str));
    let header = |name: &str| req.headers().get(name).and_then(|v| v.to_str().ok());
    let page_key = header("x-dm-key").unwrap_or_default();
    if !same_bytes(page_key.as_bytes(), key.as_bytes()) {
        return (
            403,
            error(ts!(
                l,
                "open DeviceMesh from the menu button of the bot chat",
                "DeviceMesh-i bot söhbətindəki menyu düyməsi ilə açın",
                "откройте DeviceMesh кнопкой меню в чате бота",
            )),
        );
    }
    let init = header("x-dm-init").unwrap_or_default();
    if init.len() > MAX_INIT_DATA {
        return (400, error("bad request"));
    }
    let user = match verify_init_data(init, bot_token, now_ms()) {
        Ok(user) => user,
        Err(e) => return (401, error(&e.text(l))),
    };
    if users.screen(user).is_none() {
        return (403, error(no_setup(l)));
    }
    if !window.allow(user, false) {
        return (
            429,
            error(ts!(
                l,
                "too many requests; wait a minute",
                "sorğular həddən çoxdur; bir dəqiqə gözləyin",
                "слишком много запросов; подождите минуту",
            )),
        );
    }
    let Some(device) = query
        .get("dev")
        .and_then(|d| devicemesh_protocol::Uuid::parse_str(d).ok())
        .map(devicemesh_protocol::DeviceId)
    else {
        return (400, error("bad request"));
    };
    let name =
        devicemesh_protocol::FileName::sanitize(query.get("name").map_or("", String::as_str));
    // One folder of the fixed set by its wire name, Downloads when the page names none.
    let folder = match query.get("folder") {
        None => devicemesh_protocol::Folder::Downloads,
        Some(code) => match devicemesh_protocol::Folder::ALL
            .into_iter()
            .find(|f| f.code() == code)
        {
            Some(f) => f,
            None => return (400, error("bad request")),
        },
    };
    let size = match header("content-length").map(str::parse::<u64>) {
        None => return (411, error("the file's size is missing")),
        Some(Ok(n)) if (1..=devicemesh_protocol::MAX_FILE_BYTES).contains(&n) => n,
        Some(_) => {
            return (
                413,
                error(ts!(
                    l,
                    "the file must be 1 byte to 500 MB",
                    "fayl 1 baytdan 500 MB-a qədər olmalıdır",
                    "файл должен быть от 1 байта до 500 МБ",
                )),
            );
        }
    };
    let slot = match files.slots.take(user) {
        Ok(slot) => slot,
        Err(why) => return (429, error(why.text(l))),
    };
    let (upload, file) = match crate::upload::Upload::create(&files.dir, slot) {
        Ok(pair) => pair,
        Err(e) => {
            devicemesh_store::log_line!("upload file: {e}");
            return (507, error("the bot could not store the file"));
        }
    };
    let sha = match store_body(req.into_body(), file, size).await {
        Ok(sha) => sha,
        Err((status, why)) => return (status, error(&why)),
    };
    let Ok(offer) = devicemesh_protocol::FileOffer::new(name, size, sha) else {
        return (400, error("bad request"));
    };
    let offer = offer.in_folder(folder);
    let (tx, rx) = oneshot::channel();
    let call = Call {
        user,
        init_data: String::new(),
        action: String::new(),
        lang: l,
        answer: tx,
        file: Some(FileCall {
            device,
            offer,
            upload,
        }),
        download: None,
    };
    // Dropped with the call when the main loop is busy: the file goes too.
    if calls.try_send(call).is_err() {
        return (
            503,
            error(ts!(
                l,
                "the bot is busy; try again",
                "bot məşğuldur; yenidən cəhd edin",
                "бот занят; попробуйте ещё раз",
            )),
        );
    }
    match tokio::time::timeout(CALL_TIMEOUT, rx).await {
        Ok(Ok(answer)) => answer,
        Ok(Err(_)) => (
            503,
            error(ts!(l, "the bot stopped", "bot dayandı", "бот остановился")),
        ),
        // The main loop has the file now and may still send it.
        Err(_) => (
            504,
            error(ts!(
                l,
                "the bot is still working; the result comes in the chat",
                "bot hələ işləyir; nəticə söhbətə gələcək",
                "бот ещё работает; результат придёт в чат",
            )),
        ),
    }
}

/// Whether an upload that got `got` bytes in `elapsed` is slower than [`MIN_UPLOAD_RATE`] on
/// average, once [`UPLOAD_GRACE`] is over.
fn too_slow(got: u64, elapsed: Duration) -> bool {
    elapsed > UPLOAD_GRACE && got < MIN_UPLOAD_RATE.saturating_mul(elapsed.as_secs())
}

/// Write exactly `size` bytes of `body` to `file`, with their SHA-256. A body that stops for
/// [`UPLOAD_IDLE`], is [`too_slow`], ends early or goes on past `size` is refused.
async fn store_body(
    mut body: Incoming,
    file: std::fs::File,
    size: u64,
) -> Result<[u8; 32], (u16, String)> {
    use sha2::Digest;
    let mut hash = sha2::Sha256::new();
    let mut got: u64 = 0;
    let mut file = Some(file);
    let start = Instant::now();
    loop {
        let frame = match tokio::time::timeout(UPLOAD_IDLE, body.frame()).await {
            Err(_) => return Err((408, "the upload stopped".into())),
            Ok(None) => break,
            Ok(Some(Err(e))) => return Err((400, format!("the upload broke off: {e}"))),
            Ok(Some(Ok(frame))) => frame,
        };
        let Ok(data) = frame.into_data() else {
            continue;
        };
        got += data.len() as u64;
        if got > size {
            return Err((400, "more bytes than the size said".into()));
        }
        if too_slow(got, start.elapsed()) {
            return Err((408, "the upload is too slow".into()));
        }
        hash.update(&data);
        let f = file.take().ok_or((500, "no file".to_owned()))?;
        let written = tokio::task::spawn_blocking(move || {
            let mut f = f;
            std::io::Write::write_all(&mut f, &data).map(|()| f)
        })
        .await;
        match written {
            Ok(Ok(f)) => file = Some(f),
            _ => return Err((507, "the bot could not store the file".into())),
        }
    }
    if got != size {
        return Err((400, format!("the upload ended after {got} of {size} bytes")));
    }
    Ok(hash.finalize().into())
}

fn no_setup(l: Lang) -> &'static str {
    ts!(
        l,
        "this Telegram account has no setup on this bot",
        "bu Telegram hesabının bu botda quraşdırması yoxdur",
        "у этого аккаунта Telegram нет настройки в этом боте",
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn a_join_client_is_the_one_address_that_tailscale_forwards() {
        let peer: SocketAddr = "127.0.0.1:50000".parse().unwrap();
        let local = join::Client::of(peer.ip());
        let with = |values: &[&str]| {
            let mut h = hyper::HeaderMap::new();
            for v in values {
                h.append("x-forwarded-for", HeaderValue::from_str(v).unwrap());
            }
            join_client(&h, peer)
        };
        let ip = |s: &str| join::Client::of(s.parse().unwrap());
        assert_eq!(with(&["203.0.113.7"]), ip("203.0.113.7"));
        assert_eq!(with(&[" 2001:db8::1 "]), ip("2001:db8::1"));
        // Not what Tailscale sets: the peer address counts.
        assert_eq!(with(&[]), local);
        assert_eq!(with(&["203.0.113.7, 198.51.100.1"]), local);
        assert_eq!(with(&["203.0.113.7", "198.51.100.1"]), local);
        assert_eq!(with(&["unknown"]), local);
        assert_eq!(with(&["203.0.113.7:443"]), local);
    }

    #[test]
    fn an_upload_below_the_minimum_rate_is_too_slow_after_the_grace() {
        let secs = Duration::from_secs;
        // In the grace, even nothing is fine.
        assert!(!too_slow(0, UPLOAD_GRACE));
        // After it, the average counts from the start.
        assert!(too_slow(0, UPLOAD_GRACE + secs(1)));
        assert!(too_slow(MIN_UPLOAD_RATE * 40 - 1, secs(40)));
        assert!(!too_slow(MIN_UPLOAD_RATE * 40, secs(40)));
        // A burst in the grace carries a slower rest for a while.
        assert!(!too_slow(MIN_UPLOAD_RATE * 60, secs(59)));
        assert!(too_slow(MIN_UPLOAD_RATE * 60, secs(61)));
    }

    #[test]
    fn origin_is_the_scheme_and_host_of_the_page() {
        assert_eq!(
            origin_of("https://Owner.github.io/devicemesh-miniapp/").as_deref(),
            Some("https://owner.github.io")
        );
        assert_eq!(
            origin_of("https://a.example:8443?x=1").as_deref(),
            Some("https://a.example:8443")
        );
        assert_eq!(origin_of("http://a.example/"), None);
        assert_eq!(origin_of("https://u@a.example/"), None);
    }

    #[test]
    fn only_a_funnel_address_is_an_api_url() {
        assert!(valid_api_url("https://home-pc.tail1234.ts.net"));
        assert!(valid_api_url("https://home-pc.tail1234.ts.net:8443"));
        assert!(!valid_api_url("https://home-pc.tail1234.ts.net/"));
        assert!(!valid_api_url("https://home-pc.tail1234.ts.net:8080"));
        assert!(!valid_api_url("http://home-pc.tail1234.ts.net"));
        assert!(!valid_api_url("https://evil.example"));
        assert!(!valid_api_url("https://a.b.c.ts.net"));
        assert!(!valid_api_url("https://Home.tail1234.ts.net"));
    }

    #[test]
    fn the_page_url_is_on_the_endpoint_with_its_key() {
        let key = page_key("123:abc");
        assert_eq!(key.len(), 64);
        assert!(
            key.bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        assert_ne!(key, page_key("123:abd"));
        assert_eq!(
            page_url("https://pc.tail1.ts.net", &key),
            format!("https://pc.tail1.ts.net/app/?api=https://pc.tail1.ts.net&k={key}")
        );
        assert_eq!(
            origin_of(&page_url("https://pc.tail1.ts.net:8443", &key)).as_deref(),
            Some("https://pc.tail1.ts.net:8443")
        );
    }

    #[test]
    fn same_bytes_compares_whole_strings() {
        assert!(same_bytes(b"abc", b"abc"));
        assert!(!same_bytes(b"abc", b"abd"));
        assert!(!same_bytes(b"abc", b"ab"));
        assert!(!same_bytes(b"", b"a"));
    }

    #[test]
    fn the_served_files_are_the_repository_files() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("miniapp");
        for f in &PAGE_FILES {
            let disk = std::fs::read(dir.join(f.name)).expect(f.name);
            assert_eq!(f.body, disk.as_slice(), "{}", f.name);
        }
        // Every file that index.html loads is served.
        let html = std::str::from_utf8(PAGE_FILES[0].body).expect("utf-8");
        for name in ["i18n.js", "app.js", "screen.js", "app.css", "icon.svg"] {
            assert!(html.contains(&format!("\"{name}\"")), "{name}");
        }
    }

    #[test]
    fn page_files_carry_the_security_headers() {
        let r = page_file("/app/").expect("index");
        let h = r.headers();
        assert_eq!(h[header::CONTENT_TYPE], "text/html; charset=utf-8");
        assert_eq!(h[header::CONTENT_SECURITY_POLICY], PAGE_CSP);
        assert_eq!(h[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(h[header::REFERRER_POLICY], "no-referrer");
        assert!(h.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());
        assert!(PAGE_CSP.contains("connect-src 'self';"));
        assert!(PAGE_CSP.contains("frame-ancestors https://web.telegram.org"));
        assert!(page_file("/app/app.js").is_some());
        assert!(page_file("/app/README.md").is_none());
        assert!(page_file("/app/../src/live.rs").is_none());
        assert!(page_file("/v1").is_none());
    }

    #[test]
    fn window_allows_the_rate_and_resets_after_a_minute() {
        let t = Instant::now();
        let mut w = Window::new(RATE_PER_MINUTE);
        w.start = t;
        for _ in 0..RATE_PER_MINUTE {
            assert!(w.allow(t));
        }
        assert!(!w.allow(t));
        assert!(w.allow(t + Duration::from_secs(60)));
    }

    #[test]
    fn screen_requests_are_parsed_and_others_go_to_the_main_loop() {
        let tk = "ab".repeat(32);
        assert_eq!(ScreenCall::parse(r#"{"v":2,"op":"devices"}"#), None);
        assert_eq!(ScreenCall::parse("not json"), None);
        assert_eq!(
            ScreenCall::parse(&format!(
                r#"{{"v":2,"op":"screenstream","tk":"{tk}","w":1280}}"#
            )),
            Some(Ok(ScreenCall::Stream(
                tk.clone(),
                1280,
                false,
                Quality::Balanced
            )))
        );
        // `q` picks the video quality, only on the stream.
        for (q, quality) in [
            (0, Quality::Fast),
            (1, Quality::Balanced),
            (2, Quality::Sharp),
        ] {
            assert_eq!(
                ScreenCall::parse(&format!(
                    r#"{{"v":2,"op":"screenstream","tk":"{tk}","w":1600,"vc":1,"q":{q}}}"#
                )),
                Some(Ok(ScreenCall::Stream(tk.clone(), 1600, true, quality)))
            );
        }
        assert_eq!(
            ScreenCall::parse(&format!(
                r#"{{"v":2,"op":"screenquality","tk":"{tk}","q":0}}"#
            )),
            Some(Ok(ScreenCall::Quality(tk.clone(), Quality::Fast)))
        );
        for bad in [
            format!(r#"{{"v":2,"op":"screenstream","tk":"{tk}","w":1600,"q":3}}"#),
            format!(r#"{{"v":2,"op":"screenwidth","tk":"{tk}","w":1600,"q":2}}"#),
            format!(r#"{{"v":2,"op":"screenquality","tk":"{tk}"}}"#),
            format!(r#"{{"v":2,"op":"screenquality","tk":"{tk}","q":2,"w":1600}}"#),
        ] {
            assert_eq!(ScreenCall::parse(&bad), Some(Err(())), "{bad}");
        }
        // Text for the device: typed as cleaned, at most the protocol's limit; the clipboard once.
        let typed = |s: &str| {
            ScreenCall::parse(
                &serde_json::json!({ "v": 2, "op": "screentype", "tk": tk, "s": s }).to_string(),
            )
        };
        assert_eq!(
            typed("Mətni yapışdır\r\nşəkər, ğ, ı, ö, ü, ç; Привет"),
            Some(Ok(ScreenCall::Text(
                tk.clone(),
                screen::TextRequest::Type("Mətni yapışdır\nşəkər, ğ, ı, ö, ü, ç; Привет".into())
            )))
        );
        let most = "ə".repeat(devicemesh_protocol::MAX_TEXT_CHARS);
        assert_eq!(
            typed(&most),
            Some(Ok(ScreenCall::Text(
                tk.clone(),
                screen::TextRequest::Type(most.clone())
            )))
        );
        assert_eq!(typed(&format!("{most}a")), Some(Err(())));
        assert_eq!(typed(""), Some(Err(())));
        assert_eq!(typed("\u{0}\u{7}"), Some(Err(())));
        assert_eq!(
            ScreenCall::parse(&format!(r#"{{"v":2,"op":"screenclip","tk":"{tk}"}}"#)),
            Some(Ok(ScreenCall::Text(
                tk.clone(),
                screen::TextRequest::ReadClipboard
            )))
        );
        for bad in [
            format!(r#"{{"v":2,"op":"screentype","tk":"{tk}"}}"#),
            format!(r#"{{"v":2,"op":"screentype","tk":"{tk}","s":"a","w":100}}"#),
            format!(r#"{{"v":2,"op":"screentype","tk":"{tk}","s":"a","q":1}}"#),
            format!(r#"{{"v":2,"op":"screenclip","tk":"{tk}","s":"a"}}"#),
            format!(r#"{{"v":2,"op":"screeninput","tk":"{tk}","e":[],"s":"a"}}"#),
            r#"{"v":2,"op":"screentype","tk":"abc","s":"a"}"#.to_string(),
        ] {
            assert_eq!(ScreenCall::parse(&bad), Some(Err(())), "{bad}");
        }
        // The largest text still fits in one request, with the page's escaping and initData.
        let action = serde_json::json!({ "v": 2, "op": "screentype", "tk": tk,
            "s": "\"".repeat(devicemesh_protocol::MAX_TEXT_CHARS) })
        .to_string();
        let body = serde_json::json!({ "init_data": "x".repeat(MAX_INIT_DATA), "key": "k",
            "action": action })
        .to_string();
        assert!(body.len() <= MAX_BODY, "{}", body.len());
        // ADR 0034: `vc` 1 asks for video, only on the stream.
        assert_eq!(
            ScreenCall::parse(&format!(
                r#"{{"v":2,"op":"screenstream","tk":"{tk}","w":1280,"vc":1}}"#
            )),
            Some(Ok(ScreenCall::Stream(
                tk.clone(),
                1280,
                true,
                Quality::Balanced
            )))
        );
        for bad in [
            format!(r#"{{"v":2,"op":"screenstream","tk":"{tk}","w":1280,"vc":2}}"#),
            format!(r#"{{"v":2,"op":"screenstop","tk":"{tk}","vc":1}}"#),
        ] {
            assert_eq!(ScreenCall::parse(&bad), Some(Err(())), "{bad}");
        }
        assert_eq!(
            ScreenCall::parse(&format!(r#"{{"v":2,"op":"screenstop","tk":"{tk}"}}"#)),
            Some(Ok(ScreenCall::Stop(tk.clone())))
        );
        // A zoomed page asks for more pixels; the width is needed.
        assert_eq!(
            ScreenCall::parse(&format!(
                r#"{{"v":2,"op":"screenwidth","tk":"{tk}","w":2560}}"#
            )),
            Some(Ok(ScreenCall::Width(tk.clone(), 2560)))
        );
        assert_eq!(
            ScreenCall::parse(&format!(r#"{{"v":2,"op":"screenwidth","tk":"{tk}"}}"#)),
            Some(Err(()))
        );
        assert_eq!(
            ScreenCall::parse(&format!(
                r#"{{"v":2,"op":"screeninput","tk":"{tk}","e":[["m",3,4]]}}"#
            )),
            Some(Ok(ScreenCall::Input(
                tk.clone(),
                vec![screen::Event::Move(3, 4)]
            )))
        );
        // A short token, an extra field, a missing width: refused, not passed on.
        assert_eq!(
            ScreenCall::parse(r#"{"v":2,"op":"screenstop","tk":"ab"}"#),
            Some(Err(()))
        );
        assert_eq!(
            ScreenCall::parse(&format!(r#"{{"v":2,"op":"screenstop","tk":"{tk}","x":1}}"#)),
            Some(Err(()))
        );
        assert_eq!(
            ScreenCall::parse(&format!(r#"{{"v":2,"op":"screenstream","tk":"{tk}"}}"#)),
            Some(Err(()))
        );
    }

    #[test]
    fn users_match_only_their_positive_ids() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let users = Users::default();
        let screen = WebScreen::new(rt.handle().clone()).unwrap();
        users.insert(111, screen.clone());
        users.insert(-5, screen.clone());
        users.insert(0, screen);
        assert!(users.is(111) && users.screen(111).is_some());
        assert!(!users.is(222) && !users.is(0) && !users.is(-5));
        users.remove(111);
        assert!(!users.is(111) && users.screen(111).is_none());
    }

    #[test]
    fn hex32_reads_lowercase_hex_only() {
        assert_eq!(hex32(&"0f".repeat(32)), Some([0x0f; 32]));
        assert_eq!(hex32(&"0F".repeat(32)), None);
        assert_eq!(hex32("00"), None);
    }
}
