//! Live Mini App link (ADR 0021): a loopback HTTP endpoint that the owner publishes
//! with Tailscale Funnel. The page posts its Telegram `initData` and one action; the
//! bot checks the `initData` signature with its bot token and acts only for the owner.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hmac::{KeyInit, Mac};
use http_body_util::{BodyExt, Full, Limited, combinators::BoxBody};
use hyper::body::{Body, Bytes, Frame, Incoming};
use hyper::header::{self, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use serde::Deserialize;
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, mpsc, oneshot};

use crate::screen::{self, WebScreen};

type HmacSha256 = hmac::Hmac<sha2::Sha256>;

/// Telegram's `initData` is a few hundred bytes; anything longer is not from Telegram.
pub const MAX_INIT_DATA: usize = 4096;
/// The page asks again after this; an `initData` copied from a log works no longer than this.
pub const MAX_AGE_SECS: u64 = 3600;
/// Request body limit: `initData` plus one action.
pub const MAX_BODY: usize = 8192;
/// Requests per minute for the whole endpoint. The page sends a few per action.
pub const RATE_PER_MINUTE: u32 = 60;
/// Screen requests per minute (ADR 0031): the page posts input about 30 times a second.
pub const SCREEN_RATE_PER_MINUTE: u32 = 2400;
/// Connections served at the same time.
const MAX_CONNECTIONS: usize = 32;
/// A request that streams no screen ends after this.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// A screen stream ends after this; the grant behind it lasts 10 minutes.
const STREAM_TIMEOUT: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, PartialEq, Eq)]
pub enum InitDataError {
    TooLong,
    Malformed,
    BadSignature,
    Expired,
    NoUser,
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

/// A public Tailscale Funnel address: `https://NAME.TAILNET.ts.net`, with port 443,
/// 8443 or 10000 or none. The page accepts the same form only.
pub fn valid_api_url(url: &str) -> bool {
    let Some(host) = url.strip_prefix("https://") else {
        return false;
    };
    let (host, port) = host.split_once(':').unwrap_or((host, ""));
    if !matches!(port, "" | "443" | "8443" | "10000") {
        return false;
    }
    let Some(name) = host.strip_suffix(".ts.net") else {
        return false;
    };
    let labels: Vec<&str> = name.split('.').collect();
    labels.len() == 2
        && labels.iter().all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && l.bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        })
}

/// The Mini App address with the live endpoint in the query, so the page knows where to post.
pub fn app_base(miniapp_url: &str, api_url: Option<&str>) -> String {
    match api_url {
        Some(api) if miniapp_url.contains('?') => format!("{miniapp_url}&api={api}"),
        Some(api) => format!("{miniapp_url}?api={api}"),
        None => miniapp_url.to_string(),
    }
}

/// The bound owner's Telegram user ID, shared with the endpoint. The main loop sets it at start
/// and after each `/start` link, so the endpoint can refuse other accounts before it counts or
/// serves a request: screen requests do not go through the main loop (threat T35).
#[derive(Debug, Default)]
pub struct Owner(AtomicI64);

impl Owner {
    pub fn new(user: Option<i64>) -> Self {
        let owner = Self::default();
        owner.set(user);
        owner
    }

    /// `None`: no owner, every request is refused. Telegram user IDs are positive, so 0 is free.
    pub fn set(&self, user: Option<i64>) {
        self.0
            .store(user.filter(|u| *u > 0).unwrap_or(0), Ordering::Relaxed);
    }

    pub fn is(&self, user: i64) -> bool {
        user > 0 && self.0.load(Ordering::Relaxed) == user
    }
}

/// One page request for the main loop. The answer is the HTTP status and a JSON body.
pub struct Call {
    pub init_data: String,
    pub action: String,
    pub answer: oneshot::Sender<(u16, String)>,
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

/// The two windows: one for chat actions, one for screen requests.
struct Windows {
    calls: Mutex<Window>,
    screen: Mutex<Window>,
}

impl Windows {
    fn allow(&self, screen: bool) -> bool {
        let w = if screen { &self.screen } else { &self.calls };
        w.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .allow(Instant::now())
    }
}

/// A screen request from the page (ADR 0031). The token is the one that the `screen`
/// action returned; it is the only way to the session.
#[derive(Debug, PartialEq, Eq)]
enum ScreenCall {
    /// `{"v":2,"op":"screenstream","tk":"...","w":1280,"vc":1}`: the picture stream; `vc` 1
    /// asks for H.264 where the device can (ADR 0034).
    Stream(String, u16, bool),
    /// `{"v":2,"op":"screeninput","tk":"...","e":[...]}`: input events.
    Input(String, Vec<screen::Event>),
    /// `{"v":2,"op":"screenstop","tk":"..."}`: end the session.
    Stop(String),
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
            e: Option<serde_json::Value>,
        }
        let head: serde_json::Value = serde_json::from_str(action).ok()?;
        let op = head.get("op")?.as_str()?;
        if !matches!(op, "screenstream" | "screeninput" | "screenstop") {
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
        Some(match (w.op.as_str(), w.w, w.e) {
            ("screenstream", Some(width), None) => Ok(Self::Stream(w.tk, width, video)),
            ("screeninput", None, Some(e)) => screen::parse_events(&e)
                .map(|e| Self::Input(w.tk, e))
                .ok_or(()),
            ("screenstop", None, None) => Ok(Self::Stop(w.tk)),
            _ => Err(()),
        })
    }
}

/// The picture stream as a response body.
struct StreamBody(mpsc::Receiver<Bytes>);

impl Body for StreamBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        self.0.poll_recv(cx).map(|b| b.map(|b| Ok(Frame::data(b))))
    }
}

type Answer = Response<BoxBody<Bytes, Infallible>>;

/// Bind the endpoint. Only a loopback address: Tailscale Funnel proxies to 127.0.0.1.
pub async fn bind(addr: SocketAddr) -> std::io::Result<TcpListener> {
    if !addr.ip().is_loopback() {
        return Err(std::io::Error::other(
            "api_listen must be a loopback address",
        ));
    }
    TcpListener::bind(addr).await
}

/// Serve `POST /v1` until the process stops. Each request with valid `initData` goes to the
/// main loop as a [`Call`].
pub async fn serve(
    listener: TcpListener,
    origin: String,
    bot_token: String,
    owner: Arc<Owner>,
    calls: mpsc::Sender<Call>,
    screen: Arc<WebScreen>,
) {
    let Ok(origin) = HeaderValue::from_str(&origin) else {
        return;
    };
    let bot_token: Arc<str> = bot_token.into();
    let gate = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let window = Arc::new(Windows {
        calls: Mutex::new(Window::new(RATE_PER_MINUTE)),
        screen: Mutex::new(Window::new(SCREEN_RATE_PER_MINUTE)),
    });
    loop {
        let stream = match listener.accept().await {
            Ok((s, _)) => s,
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
        let (origin, token, owner, calls, window, screen) = (
            origin.clone(),
            bot_token.clone(),
            owner.clone(),
            calls.clone(),
            window.clone(),
            screen.clone(),
        );
        tokio::spawn(async move {
            let service = hyper::service::service_fn(move |req| {
                handle(
                    req,
                    origin.clone(),
                    token.clone(),
                    owner.clone(),
                    calls.clone(),
                    window.clone(),
                    screen.clone(),
                )
            });
            let conn = hyper::server::conn::http1::Builder::new()
                .timer(hyper_util::rt::TokioTimer::new())
                .header_read_timeout(Duration::from_secs(10))
                .keep_alive(false)
                .serve_connection(hyper_util::rt::TokioIo::new(stream), service);
            // Each request bounds its own wait (CALL_TIMEOUT); a screen stream ends by itself.
            let _ = tokio::time::timeout(STREAM_TIMEOUT, conn).await;
            drop(permit);
        });
    }
}

async fn handle(
    req: Request<Incoming>,
    origin: HeaderValue,
    bot_token: Arc<str>,
    owner: Arc<Owner>,
    calls: mpsc::Sender<Call>,
    window: Arc<Windows>,
    screen: Arc<WebScreen>,
) -> Result<Answer, Infallible> {
    let reply = |status: u16, body: BoxBody<Bytes, Infallible>, kind: &'static str| {
        let mut r = Response::new(body);
        *r.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST);
        let h = r.headers_mut();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
        h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin.clone());
        h.insert(header::VARY, HeaderValue::from_static("Origin"));
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        Ok(r)
    };
    let answer = |status: u16, body: String| {
        reply(
            status,
            Full::new(Bytes::from(body)).boxed(),
            "application/json",
        )
    };
    let error = |text: &str| serde_json::json!({ "ok": false, "error": text }).to_string();
    // A browser always sends Origin on a cross-origin POST. Other sites' pages get nothing.
    if req.headers().get(header::ORIGIN) != Some(&origin) {
        return answer(403, error("wrong origin"));
    }
    if req.method() != Method::POST || req.uri().path() != "/v1" {
        return answer(404, error("not found"));
    }
    let body = Limited::new(req.into_body(), MAX_BODY).collect();
    let Ok(Ok(body)) = tokio::time::timeout(Duration::from_secs(10), body).await else {
        return answer(413, error("request too large or too slow"));
    };
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Wire {
        init_data: String,
        action: String,
    }
    let Ok(wire) = serde_json::from_slice::<Wire>(&body.to_bytes()) else {
        return answer(400, error("bad request"));
    };
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    let user = match verify_init_data(&wire.init_data, &bot_token, now_ms) {
        Ok(user) => user,
        Err(e) => return answer(401, error(&e.to_string())),
    };
    // Any Telegram account that opens the page gets initData signed with the bot token. Only
    // the owner's requests are counted or served: screen requests skip the main loop's owner
    // check (threat T35), and others must not use up the owner's limit (audit L5).
    if !owner.is(user) {
        return answer(403, error("this Telegram account is not the owner"));
    }
    let screen_call = ScreenCall::parse(&wire.action);
    // Count only the owner's signed requests (audit L5). Bad requests cost one HMAC; the
    // connection cap bounds them.
    if !window.allow(screen_call.is_some()) {
        return answer(429, error("too many requests; wait a minute"));
    }
    // Screen requests skip the main loop: the token came from an owner request (ADR 0031).
    match screen_call {
        None => {}
        Some(Err(())) => return answer(400, error("bad screen request")),
        Some(Ok(ScreenCall::Stream(token, width, video))) => {
            let Some(rx) = screen.stream(&token, width, video) else {
                return answer(410, error("this screen session ended; open it again"));
            };
            return reply(
                200,
                BodyExt::boxed(StreamBody(rx)),
                "application/octet-stream",
            );
        }
        Some(Ok(ScreenCall::Input(token, events))) => {
            return match screen.input(&token, &events) {
                Ok(()) => answer(200, serde_json::json!({ "ok": true }).to_string()),
                Err(why) => answer(409, error(why)),
            };
        }
        Some(Ok(ScreenCall::Stop(token))) => {
            screen.stop(&token);
            return answer(200, serde_json::json!({ "ok": true }).to_string());
        }
    }
    let (tx, rx) = oneshot::channel();
    let call = Call {
        init_data: wire.init_data,
        action: wire.action,
        answer: tx,
    };
    if calls.try_send(call).is_err() {
        return answer(503, error("the bot is busy; try again"));
    }
    match tokio::time::timeout(CALL_TIMEOUT, rx).await {
        Ok(Ok((status, body))) => answer(status, body),
        Ok(Err(_)) => answer(503, error("the bot stopped")),
        Err(_) => answer(504, error("the bot took too long; try again")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn app_base_adds_the_api_query() {
        let api = "https://pc.tail1.ts.net";
        assert_eq!(
            app_base("https://o.github.io/m/", None),
            "https://o.github.io/m/"
        );
        assert_eq!(
            app_base("https://o.github.io/m/", Some(api)),
            "https://o.github.io/m/?api=https://pc.tail1.ts.net"
        );
        assert_eq!(
            app_base("https://o.github.io/m/?a=1", Some(api)),
            "https://o.github.io/m/?a=1&api=https://pc.tail1.ts.net"
        );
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
            Some(Ok(ScreenCall::Stream(tk.clone(), 1280, false)))
        );
        // ADR 0034: `vc` 1 asks for video, only on the stream.
        assert_eq!(
            ScreenCall::parse(&format!(
                r#"{{"v":2,"op":"screenstream","tk":"{tk}","w":1280,"vc":1}}"#
            )),
            Some(Ok(ScreenCall::Stream(tk.clone(), 1280, true)))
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
    fn owner_matches_only_the_bound_positive_id() {
        let owner = Owner::new(Some(111));
        assert!(owner.is(111));
        assert!(!owner.is(222));
        owner.set(Some(222));
        assert!(owner.is(222) && !owner.is(111));
        owner.set(None);
        assert!(!owner.is(0) && !owner.is(222));
        assert!(!Owner::new(Some(0)).is(0));
        assert!(!Owner::new(Some(-5)).is(-5));
    }

    #[test]
    fn hex32_reads_lowercase_hex_only() {
        assert_eq!(hex32(&"0f".repeat(32)), Some([0x0f; 32]));
        assert_eq!(hex32(&"0F".repeat(32)), None);
        assert_eq!(hex32("00"), None);
    }
}
