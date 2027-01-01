//! Live Mini App (ADR 0021): the initData check, the owner check and the loopback endpoint.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{OWNER, msg};
use devicemesh_bot::live::{self, InitDataError};
use devicemesh_bot::*;
use hmac::{KeyInit, Mac};
use std::sync::atomic::{AtomicU32, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

type HmacSha256 = hmac::Hmac<sha2::Sha256>;

const NOW: u64 = 1_800_000_000_000;
const TOKEN: &str = "123:token";

/// initData as Telegram builds it: the fields, then `hash` over the sorted `key=value` lines.
fn init_data(token: &str, fields: &[(&str, &str)]) -> String {
    let mut sorted = fields.to_vec();
    sorted.sort();
    let check = sorted
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut key = <HmacSha256 as KeyInit>::new_from_slice(b"WebAppData").unwrap();
    key.update(token.as_bytes());
    let key = key.finalize().into_bytes();
    let mut mac = <HmacSha256 as KeyInit>::new_from_slice(&key).unwrap();
    mac.update(check.as_bytes());
    let hash: String = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let mut s = form_urlencoded::Serializer::new(String::new());
    for (k, v) in fields {
        s.append_pair(k, v);
    }
    s.append_pair("hash", &hash);
    s.finish()
}

fn user(id: i64) -> String {
    format!(r#"{{"id":{id},"first_name":"Tabriz","language_code":"az"}}"#)
}

fn fields(user: &str, auth_secs: u64) -> Vec<(&'static str, String)> {
    vec![
        ("query_id", "AAH".into()),
        ("user", user.into()),
        ("auth_date", auth_secs.to_string()),
        ("signature", "c2lnbmF0dXJl".into()),
    ]
}

fn signed(token: &str, f: &[(&'static str, String)]) -> String {
    let pairs: Vec<(&str, &str)> = f.iter().map(|(k, v)| (*k, v.as_str())).collect();
    init_data(token, &pairs)
}

#[test]
fn init_data_signed_with_the_bot_token_names_its_user() {
    let data = signed(TOKEN, &fields(&user(OWNER), NOW / 1000 - 30));
    assert_eq!(live::verify_init_data(&data, TOKEN, NOW), Ok(OWNER));
}

#[test]
fn init_data_with_another_token_or_a_changed_field_is_refused() {
    let data = signed("999:other", &fields(&user(OWNER), NOW / 1000));
    assert_eq!(
        live::verify_init_data(&data, TOKEN, NOW),
        Err(InitDataError::BadSignature)
    );
    // Same signature, another user ID.
    let good = signed(TOKEN, &fields(&user(OWNER), NOW / 1000));
    let forged = good.replace("%3A111%2C", "%3A222%2C");
    assert_ne!(forged, good);
    assert_eq!(
        live::verify_init_data(&forged, TOKEN, NOW),
        Err(InitDataError::BadSignature)
    );
}

#[test]
fn old_future_and_malformed_init_data_is_refused() {
    let old = signed(
        TOKEN,
        &fields(&user(OWNER), NOW / 1000 - live::MAX_AGE_SECS - 1),
    );
    assert_eq!(
        live::verify_init_data(&old, TOKEN, NOW),
        Err(InitDataError::Expired)
    );
    let future = signed(TOKEN, &fields(&user(OWNER), NOW / 1000 + 120));
    assert_eq!(
        live::verify_init_data(&future, TOKEN, NOW),
        Err(InitDataError::Expired)
    );
    let good = signed(TOKEN, &fields(&user(OWNER), NOW / 1000));
    let no_hash = good.split("&hash=").next().unwrap();
    assert_eq!(
        live::verify_init_data(no_hash, TOKEN, NOW),
        Err(InitDataError::Malformed)
    );
    let twice = format!("auth_date=1&{good}");
    assert_eq!(
        live::verify_init_data(&twice, TOKEN, NOW),
        Err(InitDataError::Malformed)
    );
    assert_eq!(
        live::verify_init_data(&"a".repeat(live::MAX_INIT_DATA + 1), TOKEN, NOW),
        Err(InitDataError::TooLong)
    );
    let no_user = signed(TOKEN, &[("auth_date", (NOW / 1000).to_string())]);
    assert_eq!(
        live::verify_init_data(&no_user, TOKEN, NOW),
        Err(InitDataError::NoUser)
    );
}

fn bot_with_owner() -> Bot {
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "dm-live-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let paths = Paths::new(dir);
    let out = init(
        &paths,
        InitInput {
            bot_username: "devicemesh_test_bot",
            bot_token: TOKEN.into(),
            now_ms: NOW,
        },
    )
    .unwrap();
    let token = out.start_link.rsplit_once("?start=").unwrap().1.to_owned();
    let mut bot = Bot::open(&paths).unwrap();
    bot.handle(&msg(1, &format!("/start {token}")), NOW)
        .unwrap();
    bot
}

#[test]
fn the_owner_gets_a_fresh_list_and_a_pairing_code_from_the_live_page() {
    let mut bot = bot_with_owner();
    let data = signed(TOKEN, &fields(&user(OWNER), NOW / 1000));
    let Live::Done {
        text,
        chat,
        snapshot,
        ..
    } = bot
        .live(TOKEN, &data, r#"{"v":2,"op":"devices"}"#, NOW)
        .unwrap()
    else {
        panic!("the owner was refused");
    };
    // The list refresh stays in the page.
    assert!(chat.is_none());
    assert!(text.is_some());
    assert_eq!(snapshot["d"], serde_json::json!([]));
    // No mail since 1.5.0: no mail check time and no pairing code expiry.
    assert!(snapshot.get("m").is_none() && snapshot.get("p").is_none());

    let Live::Done { text, chat, .. } = bot
        .live(TOKEN, &data, r#"{"v":2,"op":"pair"}"#, NOW)
        .unwrap()
    else {
        panic!("the owner was refused");
    };
    // This bot has no relay: the chat says what it lacks, the page points there.
    let (to, steps) = chat.unwrap();
    assert_eq!(to, OWNER);
    assert_eq!(
        steps,
        pairing_gap_text(PairingGap::NoRelay, devicemesh_bot::i18n::Lang::En)
    );
    assert_eq!(text.unwrap(), "The pairing steps are in the chat.");
}

/// ADR 0035: in live mode page data from a keyboard button (another copy of the page) does
/// nothing; only the bot's own page acts, through the endpoint.
#[test]
fn page_data_from_a_keyboard_button_does_nothing_in_live_mode() {
    let mut bot = bot_with_owner();
    bot.live_page = Some(live::page_url(
        "https://home.tail1.ts.net",
        &live::page_key(TOKEN),
    ));
    let update: telegram::Update = serde_json::from_value(serde_json::json!({
        "update_id": 2,
        "message": {
            "message_id": 2,
            "from": { "id": OWNER },
            "chat": { "id": OWNER, "type": "private" },
            "web_app_data": { "data": r#"{"v":2,"op":"pair"}"#, "button_text": "Open DeviceMesh" }
        }
    }))
    .unwrap();
    let (chat, text) = bot.handle(&update, NOW).unwrap().unwrap();
    assert_eq!(chat, OWNER);
    assert_eq!(text, live_only(devicemesh_bot::i18n::Lang::En));
}

/// ADR 0035: the menu button opens the page that the bot serves, with its key.
#[test]
fn the_live_menu_button_opens_the_bots_own_page() {
    use devicemesh_bot::telegram::{MenuButton, chat_menu};
    let page = live::page_url("https://home.tail1.ts.net", &live::page_key(TOKEN));
    assert!(page.starts_with("https://home.tail1.ts.net/app/?api=https://home.tail1.ts.net&k="));
    assert!(!page.contains("github.io"));
    assert_eq!(
        chat_menu(true, Some(&page)),
        (MenuButton::App(&page), false)
    );
}

#[test]
fn another_telegram_user_and_a_bad_signature_are_refused() {
    let mut bot = bot_with_owner();
    let other = signed(TOKEN, &fields(&user(222), NOW / 1000));
    assert!(matches!(
        bot.live(TOKEN, &other, r#"{"v":2,"op":"pair"}"#, NOW)
            .unwrap(),
        Live::Denied(403, _)
    ));
    let forged = signed("999:other", &fields(&user(OWNER), NOW / 1000));
    assert!(matches!(
        bot.live(TOKEN, &forged, r#"{"v":2,"op":"pair"}"#, NOW)
            .unwrap(),
        Live::Denied(401, _)
    ));
}

/// The endpoint's own origin (`api_url`): the bot serves the page there (ADR 0035).
const ORIGIN: &str = "https://home.tail1.ts.net";
/// The GitHub Pages copy, opened from the chat list: it must not be able to act.
const PAGES: &str = "https://owner.github.io";

/// One raw HTTP/1.1 request; the endpoint closes the connection after the answer.
async fn http(addr: std::net::SocketAddr, request: String) -> String {
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(request.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    out
}

fn post(origin: &str, path: &str, body: &str) -> String {
    format!(
        "POST {path} HTTP/1.1\r\nHost: localhost\r\nOrigin: {origin}\r\n\
         Content-Type: text/plain\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

/// An endpoint whose main loop answers each call with its action.
async fn endpoint() -> std::net::SocketAddr {
    endpoint_with_screen().await.0
}

async fn endpoint_with_screen() -> (
    std::net::SocketAddr,
    std::sync::Arc<devicemesh_bot::screen::WebScreen>,
) {
    let listener = live::bind("127.0.0.1:0".parse().unwrap()).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel::<live::Call>(4);
    let screen = devicemesh_bot::screen::WebScreen::new(tokio::runtime::Handle::current()).unwrap();
    let users = std::sync::Arc::new(live::Users::default());
    users.insert(OWNER, screen.clone());
    for guest in [GUEST, GUEST_2] {
        users.insert(
            guest,
            devicemesh_bot::screen::WebScreen::new(tokio::runtime::Handle::current()).unwrap(),
        );
    }
    let slots = std::sync::Arc::new(devicemesh_bot::upload::Slots::default());
    slots.set_owner(Some(OWNER));
    // No main loop for joins here: a right code waits as pending.
    let (join_tx, _) = tokio::sync::mpsc::channel(1);
    let join = live::JoinApi {
        joins: devicemesh_bot::join::JoinStore::shared("devicemesh_test_bot"),
        calls: join_tx,
    };
    tokio::spawn(live::serve(
        listener,
        ORIGIN.into(),
        TOKEN.into(),
        users,
        tx,
        join,
        uploads_dir(addr),
        slots,
        live::Downloads::default(),
    ));
    tokio::spawn(async move {
        while let Some(call) = rx.recv().await {
            let mut body = serde_json::json!({
                "ok": true, "seen": call.action, "n": call.init_data.len(), "user": call.user
            });
            if let Some(f) = &call.file {
                body["file"] = serde_json::json!({
                    "dev": f.device.to_string(),
                    "name": f.offer.name.to_string(),
                    "size": f.offer.size,
                    "sha": serde_json::to_value(f.offer.sha256).unwrap(),
                    "stored": std::fs::read(f.upload.path()).ok().map(|b| b.len()),
                });
            }
            let _ = call.answer.send((200, body.to_string()));
        }
    });
    (addr, screen)
}

/// The uploads folder of one test endpoint.
fn uploads_dir(addr: std::net::SocketAddr) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("dm-live-uploads-{}", addr.port()))
}

fn files_in(dir: &std::path::Path) -> usize {
    std::fs::read_dir(dir).map_or(0, |d| d.count())
}

/// A file upload request; `length` None leaves out Content-Length.
fn upload(key: &str, init: &str, query: &str, length: Option<usize>, body: &[u8]) -> Vec<u8> {
    let mut head = format!(
        "POST /v1/file?{query} HTTP/1.1\r\nHost: localhost\r\nOrigin: {ORIGIN}\r\n\
         x-dm-key: {key}\r\nx-dm-init: {init}\r\n"
    );
    if let Some(n) = length {
        head.push_str(&format!("Content-Length: {n}\r\n"));
    }
    head.push_str("\r\n");
    let mut out = head.into_bytes();
    out.extend(body);
    out
}

async fn http_bytes(addr: std::net::SocketAddr, request: Vec<u8>) -> String {
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(&request).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    out
}

fn owner_init() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    signed(TOKEN, &fields(&user(OWNER), now))
}

#[tokio::test]
async fn a_file_upload_is_checked_before_its_body_and_reaches_the_main_loop() {
    use sha2::Digest;
    let addr = endpoint().await;
    let dir = uploads_dir(addr);
    let dev = "6f9619ff-8b86-4d01-b42d-00c04fc964ff";
    let query = format!("dev={dev}&name=..%2F..%2Fhesabat%3A1.pdf&lang=az");
    let key = live::page_key(TOKEN);
    // A wrong key: refused before any byte of the body, and no file.
    let out = http_bytes(
        addr,
        upload("wrong", &owner_init(), &query, Some(3), b"abc"),
    )
    .await;
    assert!(out.starts_with("HTTP/1.1 403"), "{out}");
    assert_eq!(files_in(&dir), 0);
    // initData of another bot.
    let other = signed("999:other", &fields(&user(OWNER), NOW / 1000));
    let out = http_bytes(addr, upload(&key, &other, &query, Some(3), b"abc")).await;
    assert!(out.starts_with("HTTP/1.1 401"), "{out}");
    // An account without a setup.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let stranger = signed(TOKEN, &fields(&user(4444), now));
    let out = http_bytes(addr, upload(&key, &stranger, &query, Some(3), b"abc")).await;
    assert!(out.starts_with("HTTP/1.1 403"), "{out}");
    // No size, an empty file, a file too large: refused before the body.
    let out = http_bytes(addr, upload(&key, &owner_init(), &query, None, b"")).await;
    assert!(out.starts_with("HTTP/1.1 411"), "{out}");
    let out = http_bytes(addr, upload(&key, &owner_init(), &query, Some(0), b"")).await;
    assert!(out.starts_with("HTTP/1.1 413"), "{out}");
    let big = 500 * 1024 * 1024 + 1;
    let out = http_bytes(addr, upload(&key, &owner_init(), &query, Some(big), b"")).await;
    assert!(out.starts_with("HTTP/1.1 413"), "{out}");
    // A bad device.
    let out = http_bytes(
        addr,
        upload(&key, &owner_init(), "dev=x&name=a", Some(3), b"abc"),
    )
    .await;
    assert!(out.starts_with("HTTP/1.1 400"), "{out}");
    assert_eq!(files_in(&dir), 0);
    // The owner's file: stored, hashed, named safely, then deleted with the call.
    let data: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    let out = http_bytes(
        addr,
        upload(&key, &owner_init(), &query, Some(data.len()), &data),
    )
    .await;
    assert!(out.starts_with("HTTP/1.1 200"), "{out}");
    let json: serde_json::Value =
        serde_json::from_str(out.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    let f = &json["file"];
    assert_eq!(f["dev"], dev);
    assert_eq!(f["name"], "hesabat_1.pdf");
    assert_eq!(f["size"], data.len());
    assert_eq!(f["stored"], data.len());
    let sha: [u8; 32] = sha2::Sha256::digest(&data).into();
    assert_eq!(
        f["sha"],
        serde_json::to_value(devicemesh_protocol::Sha256Text(sha)).unwrap()
    );
    assert_eq!(json["seen"], "");
    assert_eq!(files_in(&dir), 0, "the file goes with the call");
    // A body shorter than its size.
    let mut short = upload(&key, &owner_init(), &query, Some(10), b"abc");
    short.truncate(short.len());
    let out = {
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(&short).await.unwrap();
        s.shutdown().await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        out
    };
    assert!(out.starts_with("HTTP/1.1 400"), "{out}");
    assert_eq!(files_in(&dir), 0);
}

/// Read until the endpoint closes the connection: what came, and how long after `start`.
async fn until_closed(
    mut s: tokio::net::TcpStream,
    start: std::time::Instant,
) -> (String, std::time::Duration) {
    let mut out = Vec::new();
    // A reset counts as closed too.
    let _ = tokio::time::timeout(std::time::Duration::from_secs(30), s.read_to_end(&mut out))
        .await
        .expect("the endpoint kept a slow connection open");
    (String::from_utf8_lossy(&out).into_owned(), start.elapsed())
}

#[tokio::test]
async fn slow_or_silent_clients_lose_their_connection_within_a_few_seconds() {
    let addr = endpoint().await;
    let connect = || tokio::net::TcpStream::connect(addr);
    let start = std::time::Instant::now();
    // Nothing at all.
    let silent = connect().await.unwrap();
    // Half a request: the line and one header.
    let mut head = connect().await.unwrap();
    head.write_all(b"POST /v1 HTTP/1.1\r\nHost: localhost\r\n")
        .await
        .unwrap();
    // All headers, half the body of a page request.
    let mut body = connect().await.unwrap();
    let request = post(ORIGIN, "/v1", &"x".repeat(100));
    body.write_all(&request.as_bytes()[..request.len() - 50])
        .await
        .unwrap();
    // An upload of the owner that stops after 3 of its 1000 bytes.
    let mut upload_conn = connect().await.unwrap();
    let query = "dev=6f9619ff-8b86-4d01-b42d-00c04fc964ff&name=a.txt";
    upload_conn
        .write_all(&upload(
            &live::page_key(TOKEN),
            &owner_init(),
            query,
            Some(1000),
            b"abc",
        ))
        .await
        .unwrap();
    let (silent, head, body, up) = tokio::join!(
        until_closed(silent, start),
        until_closed(head, start),
        until_closed(body, start),
        until_closed(upload_conn, start),
    );
    let secs = std::time::Duration::from_secs;
    // Headers: 5 s (was 10 s).
    for (what, (_, took)) in [("silent", &silent), ("half headers", &head)] {
        assert!(*took >= secs(4) && *took < secs(8), "{what}: {took:?}");
    }
    // A page body: 5 s (was 10 s).
    assert!(body.0.starts_with("HTTP/1.1 413"), "{}", body.0);
    assert!(body.1 >= secs(4) && body.1 < secs(8), "{:?}", body.1);
    // An upload that sends nothing: 15 s (was 60 s).
    assert!(up.0.starts_with("HTTP/1.1 408"), "{}", up.0);
    assert!(up.0.contains("the upload stopped"), "{}", up.0);
    assert!(up.1 >= secs(14) && up.1 < secs(20), "{:?}", up.1);
    assert_eq!(files_in(&uploads_dir(addr)), 0);
}

/// Another account with its own setup on the bot.
const GUEST: i64 = 333;
/// A third account with its own setup.
const GUEST_2: i64 = 3333;

#[tokio::test]
async fn a_slow_guest_upload_never_keeps_the_owner_waiting() {
    let addr = endpoint().await;
    let key = live::page_key(TOKEN);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let init_of = |id: i64| signed(TOKEN, &fields(&user(id), now));
    let query = "dev=6f9619ff-8b86-4d01-b42d-00c04fc964ff&name=a.txt";
    // A guest starts a large upload and sends 3 bytes: it holds the one slot that guests share.
    let mut slow = tokio::net::TcpStream::connect(addr).await.unwrap();
    slow.write_all(&upload(&key, &init_of(GUEST), query, Some(100_000), b"abc"))
        .await
        .unwrap();
    // Let the endpoint take its slot.
    let mut held = false;
    for _ in 0..50 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        if files_in(&uploads_dir(addr)) > 0 {
            held = true;
            break;
        }
    }
    assert!(held, "the slow upload took no slot");
    // The same guest may not start a second one, nor may another guest.
    let again = http_bytes(addr, upload(&key, &init_of(GUEST), query, Some(3), b"abc")).await;
    assert!(again.starts_with("HTTP/1.1 429"), "{again}");
    assert!(again.contains("one file at a time"), "{again}");
    let other = http_bytes(
        addr,
        upload(&key, &init_of(GUEST_2), query, Some(3), b"abc"),
    )
    .await;
    assert!(other.starts_with("HTTP/1.1 429"), "{other}");
    assert!(other.contains("receiving other files"), "{other}");
    // The owner's file goes through at once.
    let owner = http_bytes(addr, upload(&key, &init_of(OWNER), query, Some(3), b"abc")).await;
    assert!(owner.starts_with("HTTP/1.1 200"), "{owner}");
    assert!(owner.contains(r#""stored":3"#), "{owner}");
    drop(slow);
}

/// A page request body with initData that Telegram signed just now.
fn page_body(token: &str, action: &str) -> String {
    page_body_of(OWNER, token, action)
}

/// The same for another Telegram account that opened the page.
fn page_body_of(id: i64, token: &str, action: &str) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let data = signed(token, &fields(&user(id), now));
    serde_json::json!({ "init_data": data, "key": live::page_key(TOKEN), "action": action })
        .to_string()
}

#[tokio::test]
async fn the_endpoint_passes_page_requests_to_the_bot_and_refuses_the_rest() {
    let addr = endpoint().await;
    let ok = http(addr, post(ORIGIN, "/v1", &page_body(TOKEN, "x"))).await;
    assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
    // Same origin only: no CORS header for any origin.
    assert!(!ok.contains("access-control-allow-origin"), "{ok}");
    assert!(ok.contains(r#""seen":"x""#), "{ok}");

    let other = http(addr, post("https://evil.example", "/v1", "{}")).await;
    assert!(other.starts_with("HTTP/1.1 403"), "{other}");
    let path = http(addr, post(ORIGIN, "/admin", "{}")).await;
    assert!(path.starts_with("HTTP/1.1 404"), "{path}");
    let get = http(
        addr,
        format!("GET /v1 HTTP/1.1\r\nHost: localhost\r\nOrigin: {ORIGIN}\r\n\r\n"),
    )
    .await;
    assert!(get.starts_with("HTTP/1.1 404"), "{get}");
    let bad = http(
        addr,
        post(ORIGIN, "/v1", r#"{"init_data":"a","action":"b","x":1}"#),
    )
    .await;
    assert!(bad.starts_with("HTTP/1.1 400"), "{bad}");
    let big = format!(
        r#"{{"init_data":"{}","action":"x"}}"#,
        "a".repeat(live::MAX_BODY)
    );
    let too_big = http(addr, post(ORIGIN, "/v1", &big)).await;
    assert!(too_big.starts_with("HTTP/1.1 413"), "{too_big}");
    let unsigned =
        serde_json::json!({ "init_data": "abc", "key": live::page_key(TOKEN), "action": "x" });
    let unsigned = http(addr, post(ORIGIN, "/v1", &unsigned.to_string())).await;
    assert!(unsigned.starts_with("HTTP/1.1 401"), "{unsigned}");
    let forged = http(addr, post(ORIGIN, "/v1", &page_body("999:other", "x"))).await;
    assert!(forged.starts_with("HTTP/1.1 401"), "{forged}");
}

#[tokio::test]
async fn the_github_pages_copy_and_a_page_without_the_key_cannot_act() {
    let addr = endpoint().await;
    // The GitHub Pages copy, with the owner's valid initData and even the key: wrong origin.
    let pages = http(addr, post(PAGES, "/v1", &page_body(TOKEN, "x"))).await;
    assert!(pages.starts_with("HTTP/1.1 403"), "{pages}");
    assert!(!pages.contains("access-control-allow-origin"), "{pages}");
    // A program that forges Origin with an initData captured by another page: no key.
    let mut body: serde_json::Value = serde_json::from_str(&page_body(TOKEN, "x")).unwrap();
    body.as_object_mut().unwrap().remove("key");
    let no_key = http(addr, post(ORIGIN, "/v1", &body.to_string())).await;
    assert!(no_key.starts_with("HTTP/1.1 403"), "{no_key}");
    assert!(no_key.contains("menu button"), "{no_key}");
    body["key"] = live::page_key("999:other").into();
    let wrong = http(addr, post(ORIGIN, "/v1", &body.to_string())).await;
    assert!(wrong.starts_with("HTTP/1.1 403"), "{wrong}");
    // A screen request without the key is refused the same way.
    body["action"] = format!(r#"{{"v":2,"op":"screenstop","tk":"{}"}}"#, "ab".repeat(32)).into();
    body.as_object_mut().unwrap().remove("key");
    let screen = http(addr, post(ORIGIN, "/v1", &body.to_string())).await;
    assert!(screen.starts_with("HTTP/1.1 403"), "{screen}");
}

#[tokio::test]
async fn the_bot_serves_its_page_with_strict_headers() {
    let addr = endpoint().await;
    let get = |path: &str| format!("GET {path} HTTP/1.1\r\nHost: home.tail1.ts.net\r\n\r\n");
    let index = http(addr, get("/app/")).await;
    assert!(index.starts_with("HTTP/1.1 200"), "{index}");
    let (head, body) = index.split_once("\r\n\r\n").unwrap();
    let head = head.to_lowercase();
    assert!(
        head.contains("content-type: text/html; charset=utf-8"),
        "{head}"
    );
    assert!(
        head.contains(&format!(
            "content-security-policy: {}",
            live::PAGE_CSP.to_lowercase()
        )),
        "{head}"
    );
    assert!(head.contains("x-content-type-options: nosniff"), "{head}");
    assert!(head.contains("referrer-policy: no-referrer"), "{head}");
    assert!(!head.contains("access-control-allow-origin"), "{head}");
    let disk = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("miniapp/index.html"),
    )
    .unwrap();
    assert_eq!(body, disk);
    let js = http(addr, get("/app/app.js")).await;
    assert!(js.starts_with("HTTP/1.1 200"), "{js}");
    assert!(
        js.to_lowercase().contains("content-type: text/javascript"),
        "{js}"
    );
    for missing in ["/app/README.md", "/app/.nojekyll", "/", "/app/x/../app.js"] {
        let r = http(addr, get(missing)).await;
        assert!(r.starts_with("HTTP/1.1 404"), "{missing}: {r}");
    }
    // Only GET serves files: a POST to the page path is not an API call.
    let post_page = http(addr, post(ORIGIN, "/app/", "{}")).await;
    assert!(post_page.starts_with("HTTP/1.1 404"), "{post_page}");
}

#[tokio::test]
async fn requests_without_valid_init_data_do_not_use_up_the_rate_limit() {
    let addr = endpoint().await;
    for _ in 0..live::RATE_PER_MINUTE + 5 {
        let bad = http(addr, post(ORIGIN, "/v1", &page_body("999:other", "x"))).await;
        assert!(bad.starts_with("HTTP/1.1 401"), "{bad}");
    }
    let ok = http(addr, post(ORIGIN, "/v1", &page_body(TOKEN, "x"))).await;
    assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
    for _ in 1..live::RATE_PER_MINUTE {
        http(addr, post(ORIGIN, "/v1", &page_body(TOKEN, "x"))).await;
    }
    let over = http(addr, post(ORIGIN, "/v1", &page_body(TOKEN, "x"))).await;
    assert!(over.starts_with("HTTP/1.1 429"), "{over}");
}

#[tokio::test]
async fn the_screen_streams_only_with_the_token_of_the_owner_request() {
    let (addr, screen) = endpoint_with_screen().await;
    let device = devicemesh_protocol::DeviceId::new();
    let token = screen
        .begin(device, false, devicemesh_bot::i18n::Lang::En)
        .unwrap();
    let wrong = "cd".repeat(32);
    let stream = |tk: &str| {
        page_body(
            TOKEN,
            &format!(r#"{{"v":2,"op":"screenstream","tk":"{tk}","w":1280}}"#),
        )
    };
    let gone = http(addr, post(ORIGIN, "/v1", &stream(&wrong))).await;
    assert!(gone.starts_with("HTTP/1.1 410"), "{gone}");
    let bad = http(
        addr,
        post(
            ORIGIN,
            "/v1",
            &page_body(TOKEN, r#"{"v":2,"op":"screenstop","tk":"x"}"#),
        ),
    )
    .await;
    assert!(bad.starts_with("HTTP/1.1 400"), "{bad}");
    // Not connected yet: input is refused, the stream says it asks the device.
    let input = http(
        addr,
        post(
            ORIGIN,
            "/v1",
            &page_body(
                TOKEN,
                &format!(r#"{{"v":2,"op":"screeninput","tk":"{token}","e":[["m",1,1]]}}"#),
            ),
        ),
    )
    .await;
    assert!(input.starts_with("HTTP/1.1 409"), "{input}");

    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(post(ORIGIN, "/v1", &stream(&token)).as_bytes())
        .await
        .unwrap();
    let mut buf = vec![0u8; 4096];
    let mut got = Vec::new();
    while !String::from_utf8_lossy(&got).contains("Asking the device") {
        let n = tokio::time::timeout(std::time::Duration::from_secs(5), s.read(&mut buf))
            .await
            .expect("the stream sends its status at once")
            .unwrap();
        assert!(n > 0, "{}", String::from_utf8_lossy(&got));
        got.extend_from_slice(&buf[..n]);
    }
    let head = String::from_utf8_lossy(&got);
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert!(head.contains("application/octet-stream"), "{head}");

    // Stop ends the stream: the page gets the end and the connection closes.
    let stop = http(
        addr,
        post(
            ORIGIN,
            "/v1",
            &page_body(
                TOKEN,
                &format!(r#"{{"v":2,"op":"screenstop","tk":"{token}"}}"#),
            ),
        ),
    )
    .await;
    assert!(stop.starts_with("HTTP/1.1 200"), "{stop}");
    let rest = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut rest = Vec::new();
        s.read_to_end(&mut rest).await.unwrap();
        rest
    })
    .await
    .expect("the stream ends after stop");
    assert!(String::from_utf8_lossy(&rest).contains("ended"));
}

#[tokio::test]
async fn another_account_gets_no_screen_and_does_not_use_up_the_limit() {
    let (addr, screen) = endpoint_with_screen().await;
    let token = screen
        .begin(
            devicemesh_protocol::DeviceId::new(),
            false,
            devicemesh_bot::i18n::Lang::En,
        )
        .unwrap();
    // Any account that opens the Mini App has initData signed with the bot token, and a
    // screen request does not go through the main loop: the endpoint checks the owner itself.
    for op in [
        format!(r#"{{"v":2,"op":"screenstream","tk":"{token}","w":1280}}"#),
        format!(r#"{{"v":2,"op":"screeninput","tk":"{token}","e":[["m",1,1]]}}"#),
        format!(r#"{{"v":2,"op":"screenstop","tk":"{token}"}}"#),
        "x".to_string(),
    ] {
        let r = http(addr, post(ORIGIN, "/v1", &page_body_of(222, TOKEN, &op))).await;
        assert!(r.starts_with("HTTP/1.1 403"), "{op}: {r}");
    }
    for _ in 0..live::RATE_PER_MINUTE + 5 {
        let r = http(addr, post(ORIGIN, "/v1", &page_body_of(222, TOKEN, "x"))).await;
        assert!(r.starts_with("HTTP/1.1 403"), "{r}");
    }
    let ok = http(addr, post(ORIGIN, "/v1", &page_body(TOKEN, "x"))).await;
    assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
    // The stop above was refused: the owner's session still runs.
    let input = http(
        addr,
        post(
            ORIGIN,
            "/v1",
            &page_body(
                TOKEN,
                &format!(r#"{{"v":2,"op":"screeninput","tk":"{token}","e":[["m",1,1]]}}"#),
            ),
        ),
    )
    .await;
    assert!(input.contains("not connected yet"), "{input}");
}

#[tokio::test]
async fn the_endpoint_binds_only_loopback() {
    let err = live::bind("0.0.0.0:0".parse().unwrap()).await.unwrap_err();
    assert!(err.to_string().contains("loopback"));
}

#[test]
fn load_checks_the_live_settings() {
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "dm-live-cfg-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let paths = Paths::new(dir);
    init(
        &paths,
        InitInput {
            bot_username: "devicemesh_test_bot",
            bot_token: TOKEN.into(),
            now_ms: NOW,
        },
    )
    .unwrap();
    let base = std::fs::read_to_string(paths.config()).unwrap();
    let with = |extra: &str| {
        // Top-level keys go before any table.
        std::fs::write(paths.config(), format!("{extra}\n{base}")).unwrap();
        load(&paths).map(|(_, c)| c)
    };
    let page = r#"miniapp_url = "https://owner.github.io/devicemesh-miniapp/""#;
    let c = with(&format!(
        "{page}\napi_listen = \"127.0.0.1:8787\"\napi_url = \"https://home.tail1.ts.net\""
    ))
    .unwrap();
    assert_eq!(c.api_listen, Some("127.0.0.1:8787".parse().unwrap()));
    assert!(with(&format!("{page}\napi_listen = \"127.0.0.1:8787\"")).is_err());
    assert!(
        with(&format!(
            "{page}\napi_listen = \"0.0.0.0:8787\"\napi_url = \"https://home.tail1.ts.net\""
        ))
        .is_err()
    );
    assert!(
        with(&format!(
            "{page}\napi_listen = \"127.0.0.1:8787\"\napi_url = \"https://evil.example\""
        ))
        .is_err()
    );
    assert!(
        with("api_listen = \"127.0.0.1:8787\"\napi_url = \"https://home.tail1.ts.net\"").is_err()
    );
}

#[tokio::test]
async fn an_account_without_a_setup_may_only_look_and_send_the_form_in_a_small_window() {
    let addr = endpoint().await;
    for op in [
        r#"{"v":2,"op":"devices"}"#,
        r#"{"v":2,"op":"setup","mail":"a@b.c","pw":"abcdefghij"}"#,
    ] {
        let r = http(addr, post(ORIGIN, "/v1", &page_body_of(222, TOKEN, op))).await;
        assert!(r.starts_with("HTTP/1.1 200"), "{op}: {r}");
        assert!(r.contains(r#""user":222"#), "{r}");
    }
    let pair = http(
        addr,
        post(
            ORIGIN,
            "/v1",
            &page_body_of(222, TOKEN, r#"{"v":2,"op":"pair"}"#),
        ),
    )
    .await;
    assert!(pair.starts_with("HTTP/1.1 403"), "{pair}");
    // All such accounts share one small window; the owner's is their own.
    for _ in 2..live::STRANGER_RATE_PER_MINUTE {
        http(
            addr,
            post(
                ORIGIN,
                "/v1",
                &page_body_of(444, TOKEN, r#"{"v":2,"op":"ping"}"#),
            ),
        )
        .await;
    }
    let over = http(
        addr,
        post(
            ORIGIN,
            "/v1",
            &page_body_of(555, TOKEN, r#"{"v":2,"op":"ping"}"#),
        ),
    )
    .await;
    assert!(over.starts_with("HTTP/1.1 429"), "{over}");
    let ok = http(addr, post(ORIGIN, "/v1", &page_body(TOKEN, "x"))).await;
    assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
}

#[tokio::test]
async fn the_page_of_a_pairing_qr_reaches_the_bot_for_any_account_in_its_own_window() {
    let addr = endpoint().await;
    // The shared window of accounts without a setup is full.
    for _ in 0..live::STRANGER_RATE_PER_MINUTE {
        http(
            addr,
            post(
                ORIGIN,
                "/v1",
                &page_body_of(444, TOKEN, r#"{"v":2,"op":"ping"}"#),
            ),
        )
        .await;
    }
    // A page that asks every 2 seconds for a minute still gets through, with or without a setup.
    for id in [222, OWNER] {
        for _ in 0..30 {
            let r = http(
                addr,
                post(
                    ORIGIN,
                    "/v1",
                    &page_body_of(id, TOKEN, r#"{"v":2,"op":"join"}"#),
                ),
            )
            .await;
            assert!(r.starts_with("HTTP/1.1 200"), "{id}: {r}");
            assert!(r.contains(&format!(r#""user":{id}"#)), "{r}");
        }
    }
}

#[test]
fn a_launch_names_its_start_parameter_and_the_account() {
    let data = signed(
        TOKEN,
        &[
            (
                "user",
                r#"{"id":7,"first_name":"Tabriz","username":"tabriz"}"#.into(),
            ),
            ("auth_date", "1".into()),
            ("start_param", "jAAAAAAAAAAAAAAAAAAAAAA".into()),
        ],
    );
    let l = live::launch(&data);
    assert_eq!(l.start_param.as_deref(), Some("jAAAAAAAAAAAAAAAAAAAAAA"));
    assert_eq!(l.name, "Tabriz @tabriz");
    assert_eq!(live::launch("user=%7B%22id%22%3A7%7D").name, "7");
    assert_eq!(live::launch("").start_param, None);
}

#[tokio::test]
async fn each_account_has_its_own_screen() {
    let (addr, screen) = endpoint_with_screen().await;
    let token = screen
        .begin(
            devicemesh_protocol::DeviceId::new(),
            false,
            devicemesh_bot::i18n::Lang::En,
        )
        .unwrap();
    // The owner's session token means nothing on another account's screen.
    let stop = format!(r#"{{"v":2,"op":"screenstream","tk":"{token}","w":1280}}"#);
    let r = http(
        addr,
        post(ORIGIN, "/v1", &page_body_of(GUEST, TOKEN, &stop)),
    )
    .await;
    assert!(r.starts_with("HTTP/1.1 410"), "{r}");
    let r = http(addr, post(ORIGIN, "/v1", &page_body_of(GUEST, TOKEN, "x"))).await;
    assert!(
        r.starts_with("HTTP/1.1 200") && r.contains(r#""user":333"#),
        "{r}"
    );
}

/// An endpoint whose join main loop answers every right code with `done`.
async fn join_endpoint() -> (std::net::SocketAddr, devicemesh_bot::join::Joins) {
    use devicemesh_bot::join::{JoinCall, JoinStore};
    let listener = live::bind("127.0.0.1:0".parse().unwrap()).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, _rx) = tokio::sync::mpsc::channel::<live::Call>(4);
    let joins = JoinStore::shared("devicemesh_test_bot");
    let (join_tx, mut join_rx) = tokio::sync::mpsc::channel::<JoinCall>(4);
    let api = live::JoinApi {
        joins: joins.clone(),
        calls: join_tx,
    };
    tokio::spawn(live::serve(
        listener,
        ORIGIN.into(),
        TOKEN.into(),
        std::sync::Arc::new(live::Users::default()),
        tx,
        api,
        std::env::temp_dir().join("dm-live-uploads-join"),
        std::sync::Arc::default(),
        live::Downloads::default(),
    ));
    tokio::spawn(async move {
        // Keep the page channel open for the endpoint.
        let _rx = _rx;
        while let Some(JoinCall::Code { reply, .. }) = join_rx.recv().await {
            let _ = reply.send(devicemesh_protocol::JoinState::Refused {
                reason: "paired in the test".into(),
            });
        }
    });
    (addr, joins)
}

fn wall_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

/// A device POST without Origin, as `devicemesh-agent join` sends it.
fn device_post(path: &str, body: &str) -> String {
    format!(
        "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

fn body_of(answer: &str) -> &str {
    answer.split_once("\r\n\r\n").map_or("", |(_, b)| b)
}

#[tokio::test]
async fn join_calls_skip_origin_and_init_data_but_keep_their_body_limit() {
    use devicemesh_protocol::*;
    let (addr, joins) = join_endpoint().await;
    let key = generate_signing_key().unwrap();
    let id = DeviceId::new();
    let hello =
        JoinHello::sign(&key, id, "OFFICE-PC", "windows", "11", "1.2.0", wall_ms()).unwrap();
    let hello = serde_json::to_string(&hello).unwrap();
    // No Origin, and another site's Origin: both reach the join API.
    let first = http(addr, device_post("/v1/join", &hello)).await;
    assert!(first.starts_with("HTTP/1.1 200"), "{first}");
    let ticket: JoinTicket = serde_json::from_str(body_of(&first)).unwrap();
    assert_eq!(ticket.bot_username, "devicemesh_test_bot");
    let other = http(addr, post("https://evil.example", "/v1/join", &hello)).await;
    assert!(other.starts_with("HTTP/1.1 200"), "{other}");
    // The same key: the same join.
    let again: JoinTicket = serde_json::from_str(body_of(&other)).unwrap();
    assert_eq!(again.token, ticket.token);

    // The body limit of join calls is 4 KB, less than the page's.
    let big = format!(
        r#"{{"x":"{}"}}"#,
        "a".repeat(devicemesh_bot::join::MAX_JOIN_BODY)
    );
    let too_big = http(addr, device_post("/v1/join", &big)).await;
    assert!(too_big.starts_with("HTTP/1.1 413"), "{too_big}");
    let bad = http(addr, device_post("/v1/join", "{}")).await;
    assert!(bad.starts_with("HTTP/1.1 400"), "{bad}");
    // Other paths still need the page's Origin.
    let page = http(addr, device_post("/v1", "{}")).await;
    assert!(page.starts_with("HTTP/1.1 403"), "{page}");

    // Nobody opened the link yet.
    let w = JoinWait::sign(&key, &ticket.token, None, wall_ms()).unwrap();
    let pending = http(
        addr,
        device_post("/v1/join/wait", &serde_json::to_string(&w).unwrap()),
    )
    .await;
    assert!(pending.starts_with("HTTP/1.1 200"), "{pending}");
    assert_eq!(body_of(&pending), r#"{"state":"pending","claimed":false}"#);

    // The owner opens the link; the device sends the code from the card.
    let code = match devicemesh_bot::join::lock(&joins)
        .claim(&ticket.token, OWNER, Some(0), "Tabriz", wall_ms())
        .unwrap()
    {
        devicemesh_bot::join::Claimed::Card { code, .. } => code,
        other => panic!("{other:?}"),
    };
    let w = JoinWait::sign(&key, &ticket.token, Some(&code), wall_ms()).unwrap();
    let done = http(
        addr,
        device_post("/v1/join/wait", &serde_json::to_string(&w).unwrap()),
    )
    .await;
    assert_eq!(
        body_of(&done),
        r#"{"state":"refused","reason":"paired in the test"}"#
    );

    let unknown = JoinWait::sign(&key, &new_join_token().unwrap(), None, wall_ms()).unwrap();
    let unknown = http(
        addr,
        device_post("/v1/join/wait", &serde_json::to_string(&unknown).unwrap()),
    )
    .await;
    assert!(unknown.starts_with("HTTP/1.1 404"), "{unknown}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(body_of(&unknown)).unwrap(),
        serde_json::json!({ "ok": false, "error": "unknown token" })
    );
}

#[tokio::test]
async fn a_hello_from_a_key_that_a_setup_knows_is_refused() {
    use devicemesh_bot::join::KnownKey;
    use devicemesh_protocol::*;
    let (addr, joins) = join_endpoint().await;
    let key = generate_signing_key().unwrap();
    let id = DeviceId::new();
    devicemesh_bot::join::lock(&joins).set_known(
        [(
            key_to_text(&key.verifying_key()),
            KnownKey {
                tenant: 0,
                device_id: id,
                rejoin: false,
            },
        )]
        .into(),
    );
    let hello = JoinHello::sign(&key, id, "PC", "linux", "", "1.2.0", wall_ms()).unwrap();
    let r = http(
        addr,
        device_post("/v1/join", &serde_json::to_string(&hello).unwrap()),
    )
    .await;
    assert!(r.starts_with("HTTP/1.1 400"), "{r}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(body_of(&r)).unwrap(),
        serde_json::json!({ "ok": false, "error": "known device key" })
    );
}

fn ticket(token: &str, size: u64, expires_at: u64) -> devicemesh_bot::bigfile::DownloadTicket {
    devicemesh_bot::bigfile::DownloadTicket {
        token: token.into(),
        device: devicemesh_protocol::DeviceId::new(),
        folder: devicemesh_protocol::Folder::Downloads,
        name: devicemesh_protocol::FileName::new("hesabat ə.pdf").unwrap(),
        size,
        expires_at,
    }
}

#[tokio::test]
async fn a_download_address_streams_the_device_bytes_once() {
    let listener = live::bind("127.0.0.1:0".parse().unwrap()).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel::<live::Call>(4);
    let (join_tx, _) = tokio::sync::mpsc::channel(1);
    let join = live::JoinApi {
        joins: devicemesh_bot::join::JoinStore::shared("devicemesh_test_bot"),
        calls: join_tx,
    };
    let downloads = live::Downloads::default();
    tokio::spawn(live::serve(
        listener,
        ORIGIN.into(),
        TOKEN.into(),
        std::sync::Arc::new(live::Users::default()),
        tx,
        join,
        std::env::temp_dir().join("dm-live-uploads-dl"),
        std::sync::Arc::default(),
        downloads.clone(),
    ));
    // The main loop: the first download gets its bytes, the second a broken stream.
    tokio::spawn(async move {
        let mut n = 0;
        while let Some(call) = rx.recv().await {
            let dl = call.download.expect("a download call");
            assert_eq!(call.user, OWNER);
            let _ = call.answer.send((200, "{}".into()));
            n += 1;
            if n == 1 {
                dl.sink.send(Ok(b"hello ".to_vec())).await.unwrap();
                dl.sink.send(Ok(b"world".to_vec())).await.unwrap();
            } else {
                dl.sink.send(Ok(b"half".to_vec())).await.unwrap();
                // The device fails a moment later, as a real one does.
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                dl.sink.send(Err("the file changed".into())).await.unwrap();
            }
        }
    });
    let good = "a".repeat(64);
    downloads.add(OWNER, ticket(&good, 11, wall_ms() + 60_000), wall_ms());
    let get = |path: String, origin: &str| {
        format!("GET {path} HTTP/1.1\r\nHost: x\r\nOrigin: {origin}\r\nConnection: close\r\n\r\n")
    };
    let out = http(
        addr,
        get(format!("/v1/dl/{good}"), "https://web.telegram.org"),
    )
    .await;
    assert!(out.starts_with("HTTP/1.1 200"), "{out}");
    let lower = out.to_ascii_lowercase();
    assert!(lower.contains("content-length: 11"), "{out}");
    assert!(
        lower.contains("access-control-allow-origin: https://web.telegram.org"),
        "{out}"
    );
    assert!(
        out.contains("filename*=UTF-8''hesabat%20%C9%99.pdf"),
        "{out}"
    );
    assert!(lower.contains("cache-control: no-store"), "{out}");
    assert!(out.ends_with("hello world"), "{out}");
    // Used once.
    let again = http(
        addr,
        get(format!("/v1/dl/{good}"), "https://web.telegram.org"),
    )
    .await;
    assert!(again.starts_with("HTTP/1.1 404"), "{again}");
    // A wrong method, a malformed token, an expired ticket.
    let head = http(
        addr,
        format!("HEAD /v1/dl/{good} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert!(head.starts_with("HTTP/1.1 405"), "{head}");
    let bad = http(addr, get("/v1/dl/../x".into(), "https://evil.example")).await;
    assert!(bad.starts_with("HTTP/1.1 404"), "{bad}");
    let old = "b".repeat(64);
    downloads.add(OWNER, ticket(&old, 4, wall_ms() + 60_000), wall_ms());
    // Expire it by hand: tickets are checked against the clock when the phone comes.
    downloads.add(OWNER, ticket(&old, 4, 1), 0);
    let expired = http(
        addr,
        get(format!("/v1/dl/{old}"), "https://web.telegram.org"),
    )
    .await;
    assert!(expired.starts_with("HTTP/1.1 410"), "{expired}");
    // A stream that breaks does not end as a whole file.
    let broken = "c".repeat(64);
    downloads.add(OWNER, ticket(&broken, 10, wall_ms() + 60_000), wall_ms());
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(get(format!("/v1/dl/{broken}"), "https://evil.example").as_bytes())
        .await
        .unwrap();
    // The response breaks off; keep what came before it.
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    while let Ok(n) = s.read(&mut buf).await {
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    let out = String::from_utf8_lossy(&out);
    assert!(out.starts_with("HTTP/1.1 200"), "{out}");
    // Another origin gets the first Telegram origin, which a browser then refuses.
    assert!(
        out.to_ascii_lowercase()
            .contains("access-control-allow-origin: https://web.telegram.org"),
        "{out}"
    );
    let body = out.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
    assert_eq!(body, "half", "a broken download stops short of its length");
}
