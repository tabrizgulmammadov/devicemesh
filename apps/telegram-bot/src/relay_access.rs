//! Relay access check (ADR 0032). The relay on the bot host asks this loopback endpoint about
//! each endpoint that connects (`access.http` in the relay config). The answer is `true` only
//! for the keys the bot works with: its controller keys, the viewer keys the owner added, the
//! Mini App screen viewer and the authorized devices. Everyone else gets `false`, so the relay
//! carries no traffic of other people.

use std::collections::HashSet;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use http_body_util::Full;
use hyper::body::{Bytes, Incoming};
use hyper::header::{self, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;

/// The path of the check, as the relay config names it.
pub const PATH: &str = "/relay-access";
/// The header in which the relay sends the hex endpoint ID.
pub const HEADER: &str = "x-iroh-endpoint-id";
/// Checks served at the same time.
const MAX_CONNECTIONS: usize = 32;

/// The endpoint keys the relay serves. The main loop replaces the set; the server reads it.
#[derive(Clone, Default)]
pub struct Allowed(Arc<Mutex<HashSet<[u8; 32]>>>);

impl Allowed {
    pub fn set(&self, keys: HashSet<[u8; 32]>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = keys;
    }

    pub fn contains(&self, key: &[u8; 32]) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(key)
    }
}

/// Bind the endpoint. Only a loopback address: the relay runs on the same host.
pub async fn bind(addr: SocketAddr) -> std::io::Result<TcpListener> {
    if !addr.ip().is_loopback() {
        return Err(std::io::Error::other(
            "relay_access_listen must be a loopback address",
        ));
    }
    TcpListener::bind(addr).await
}

/// The answer to one check: `(status, body)`. Only a POST to [`PATH`] with a known key gets
/// `200 true`.
pub fn answer(
    allowed: &Allowed,
    method: &Method,
    path: &str,
    id: Option<&str>,
) -> (u16, &'static str) {
    if method != Method::POST || path != PATH {
        return (404, "not found");
    }
    match id.and_then(hex32) {
        Some(key) if allowed.contains(&key) => (200, "true"),
        Some(_) => (403, "false"),
        None => (400, "false"),
    }
}

/// Serve the check until the process stops.
pub async fn serve(listener: TcpListener, allowed: Allowed) {
    let gate = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        let stream = match listener.accept().await {
            Ok((s, _)) => s,
            Err(e) => {
                devicemesh_store::log_line!("Relay access endpoint: {e}");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        let Ok(permit) = gate.clone().try_acquire_owned() else {
            continue;
        };
        let allowed = allowed.clone();
        tokio::spawn(async move {
            let service = hyper::service::service_fn(move |req: Request<Incoming>| {
                let id = req
                    .headers()
                    .get(HEADER)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned);
                let (status, body) =
                    answer(&allowed, req.method(), req.uri().path(), id.as_deref());
                let mut r = Response::new(Full::new(Bytes::from_static(body.as_bytes())));
                *r.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST);
                r.headers_mut()
                    .insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));
                async move { Ok::<_, Infallible>(r) }
            });
            let conn = hyper::server::conn::http1::Builder::new()
                .timer(hyper_util::rt::TokioTimer::new())
                .header_read_timeout(Duration::from_secs(5))
                .serve_connection(hyper_util::rt::TokioIo::new(stream), service);
            let _ = tokio::time::timeout(Duration::from_secs(30), conn).await;
            drop(permit);
        });
    }
}

/// 64 hex digits, either case, as iroh writes an endpoint ID.
fn hex32(text: &str) -> Option<[u8; 32]> {
    let text = text.trim().as_bytes();
    if text.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    let digit = |c: u8| char::from(c).to_digit(16);
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::try_from(digit(text[2 * i])? * 16 + digit(text[2 * i + 1])?).ok()?;
    }
    Some(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn hex(key: &[u8; 32]) -> String {
        key.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn only_a_known_key_gets_true() {
        let allowed = Allowed::default();
        let known = [7u8; 32];
        allowed.set(HashSet::from([known]));
        let post = Method::POST;
        assert_eq!(
            answer(&allowed, &post, PATH, Some(&hex(&known))),
            (200, "true")
        );
        assert_eq!(
            answer(&allowed, &post, PATH, Some(&hex(&known).to_uppercase())),
            (200, "true")
        );
        assert_eq!(
            answer(&allowed, &post, PATH, Some(&hex(&[8; 32]))),
            (403, "false")
        );
        assert_eq!(answer(&allowed, &post, PATH, None), (400, "false"));
        assert_eq!(answer(&allowed, &post, PATH, Some("zz")), (400, "false"));
        assert_eq!(
            answer(&allowed, &Method::GET, PATH, Some(&hex(&known))),
            (404, "not found")
        );
        assert_eq!(
            answer(&allowed, &post, "/other", Some(&hex(&known))),
            (404, "not found")
        );
        // A deleted device leaves the set at the next main loop turn.
        allowed.set(HashSet::new());
        assert_eq!(
            answer(&allowed, &post, PATH, Some(&hex(&known))),
            (403, "false")
        );
    }

    #[tokio::test]
    async fn only_loopback_binds() {
        assert!(bind("0.0.0.0:0".parse().unwrap()).await.is_err());
        assert!(bind("127.0.0.1:0".parse().unwrap()).await.is_ok());
    }
}
