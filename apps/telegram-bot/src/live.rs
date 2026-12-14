//! Live Mini App link (ADR 0021): a loopback HTTP endpoint that the owner publishes
//! with Tailscale Funnel. The page posts its Telegram `initData` and one action; the
//! bot checks the `initData` signature with its bot token and acts only for the owner.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hmac::{KeyInit, Mac};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::header::{self, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use serde::Deserialize;
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, mpsc, oneshot};

type HmacSha256 = hmac::Hmac<sha2::Sha256>;

/// Telegram's `initData` is a few hundred bytes; anything longer is not from Telegram.
pub const MAX_INIT_DATA: usize = 4096;
/// The page asks again after this; an `initData` copied from a log works no longer than this.
pub const MAX_AGE_SECS: u64 = 3600;
/// Request body limit: `initData` plus one action.
pub const MAX_BODY: usize = 8192;
/// Requests per minute for the whole endpoint. The page sends a few per action.
pub const RATE_PER_MINUTE: u32 = 60;
/// Connections served at the same time.
const MAX_CONNECTIONS: usize = 32;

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
}

impl Window {
    fn allow(&mut self, now: Instant) -> bool {
        if now.duration_since(self.start) >= Duration::from_secs(60) {
            self.start = now;
            self.count = 0;
        }
        self.count += 1;
        self.count <= RATE_PER_MINUTE
    }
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

/// Serve `POST /v1` until the process stops. Each request with valid `initData` goes to the
/// main loop as a [`Call`].
pub async fn serve(
    listener: TcpListener,
    origin: String,
    bot_token: String,
    calls: mpsc::Sender<Call>,
) {
    let Ok(origin) = HeaderValue::from_str(&origin) else {
        return;
    };
    let bot_token: Arc<str> = bot_token.into();
    let gate = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let window = Arc::new(Mutex::new(Window {
        start: Instant::now(),
        count: 0,
    }));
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
        let (origin, token, calls, window) = (
            origin.clone(),
            bot_token.clone(),
            calls.clone(),
            window.clone(),
        );
        tokio::spawn(async move {
            let service = hyper::service::service_fn(move |req| {
                handle(
                    req,
                    origin.clone(),
                    token.clone(),
                    calls.clone(),
                    window.clone(),
                )
            });
            let conn = hyper::server::conn::http1::Builder::new()
                .timer(hyper_util::rt::TokioTimer::new())
                .header_read_timeout(Duration::from_secs(10))
                .keep_alive(false)
                .serve_connection(hyper_util::rt::TokioIo::new(stream), service);
            let _ = tokio::time::timeout(Duration::from_secs(30), conn).await;
            drop(permit);
        });
    }
}

async fn handle(
    req: Request<Incoming>,
    origin: HeaderValue,
    bot_token: Arc<str>,
    calls: mpsc::Sender<Call>,
    window: Arc<Mutex<Window>>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let answer = |status: u16, body: String| {
        let mut r = Response::new(Full::new(Bytes::from(body)));
        *r.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST);
        let h = r.headers_mut();
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin.clone());
        h.insert(header::VARY, HeaderValue::from_static("Origin"));
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        Ok(r)
    };
    let error = |text: &str| serde_json::json!({ "ok": false, "error": text }).to_string();
    // A browser always sends Origin on a cross-origin POST. Other sites' pages get nothing.
    if req.headers().get(header::ORIGIN) != Some(&origin) {
        return answer(403, error("wrong origin"));
    }
    if req.method() != Method::POST || req.uri().path() != "/v1" {
        return answer(404, error("not found"));
    }
    let Ok(body) = Limited::new(req.into_body(), MAX_BODY).collect().await else {
        return answer(413, error("request too large"));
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
    if let Err(e) = verify_init_data(&wire.init_data, &bot_token, now_ms) {
        return answer(401, error(&e.to_string()));
    }
    // Count only requests that Telegram signed, so others cannot use up the owner's limit
    // (audit L5). Bad requests cost one HMAC; the connection cap bounds them.
    let allowed = window
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .allow(Instant::now());
    if !allowed {
        return answer(429, error("too many requests; wait a minute"));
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
    match rx.await {
        Ok((status, body)) => answer(status, body),
        Err(_) => answer(503, error("the bot stopped")),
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
        let mut w = Window { start: t, count: 0 };
        for _ in 0..RATE_PER_MINUTE {
            assert!(w.allow(t));
        }
        assert!(!w.allow(t));
        assert!(w.allow(t + Duration::from_secs(60)));
    }

    #[test]
    fn hex32_reads_lowercase_hex_only() {
        assert_eq!(hex32(&"0f".repeat(32)), Some([0x0f; 32]));
        assert_eq!(hex32(&"0F".repeat(32)), None);
        assert_eq!(hex32("00"), None);
    }
}
