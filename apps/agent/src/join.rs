//! QR pairing on the device: `devicemesh-agent join` (docs: QR pairing design).
//!
//! The device asks the bot's live API for a join, shows a QR code of the Telegram link, and polls
//! until the link is opened. The person then types the 6-digit code that Telegram shows them; with
//! the right code the bot answers with the settings, and the device writes its identity.
//!
//! The key and the device ID live in `<data>/join-key` for the whole join, so a new run after
//! Ctrl+C or a crash goes on with the same identity. The file goes once the identity is written.
//!
//! The HTTP calls and the terminal are behind [`JoinApi`] and [`Console`], so the loop is tested
//! without a server or a terminal.

use crate::{AGENT_VERSION, AgentError, Config, Identity, Paths, Secret, write_identity};
use devicemesh_protocol::{
    DEFAULT_BOT_URL, DeviceId, JoinConfig, JoinHello, JoinState, JoinTicket, JoinWait, MAX_ALIAS,
    RelayText, SigningKey, generate_signing_key, join_app_link, join_link, key_from_text,
    normalize_code, secret_key_from_text, secret_key_to_text, token_valid, valid_api_url,
};
use devicemesh_store::{Loaded, load_json, save_secret_json};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// How often the device asks about its join while nobody typed a code.
pub const POLL: Duration = Duration::from_secs(2);
/// The first wait after a 429 answer; each next one doubles, up to [`MAX_BUSY_WAIT`]. The bot
/// keeps a few unscanned QR codes for each network, and one lives 2 minutes, so a device that
/// waits 5 minutes ([`BUSY_GIVE_UP_MS`]) gets a QR once another device of the same network is
/// scanned or its QR expires.
pub const BUSY_WAIT: Duration = Duration::from_secs(10);
pub const MAX_BUSY_WAIT: Duration = Duration::from_secs(60);
pub const BUSY_GIVE_UP_MS: u64 = 5 * 60 * 1000;
/// The longest wait between two tries after a network error, and how long errors may go on.
pub const MAX_BACKOFF: Duration = Duration::from_secs(30);
pub const NET_GIVE_UP_MS: u64 = 10 * 60 * 1000;
/// The longest answer body that the device reads.
const MAX_ANSWER: usize = 16 * 1024;

const BUSY: &str = "The bot stayed busy for 5 minutes. Scan the QR codes that other devices \
                    show, or try again in a few minutes.";
/// A join answer without a relay, from a bot before 1.5.0 that ran without one: this agent
/// reports to the bot only through a relay.
pub const NO_RELAY: &str = "This bot has no relay, and this agent needs one to reach the bot. \
                            Nothing was saved.";
const PROMPT: &str = "Code: ";

/// How a join ends without a pairing: the exit code (1 failed or refused, 2 usage) and why.
#[derive(Debug, PartialEq, Eq)]
pub struct Failed {
    pub code: u8,
    pub message: String,
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Failed {}

impl From<AgentError> for Failed {
    fn from(e: AgentError) -> Self {
        fail(e.to_string())
    }
}

fn fail(message: impl Into<String>) -> Failed {
    Failed {
        code: 1,
        message: message.into(),
    }
}

/// A usage error: exit code 2.
/// Exit code when no bot address is known: the pair scripts then pair with a /pair code.
pub const NO_BOT: u8 = 3;

pub fn usage(message: impl Into<String>) -> Failed {
    Failed {
        code: 2,
        message: message.into(),
    }
}

/// The bot's answer to one call, as far as the join cares.
#[derive(Debug, PartialEq, Eq)]
pub enum Reply<T> {
    Ok(T),
    /// 404: the join is gone (expired, or the bot restarted). On a hello: the bot has no join API.
    NotFound,
    /// 400 "known device key": the bot knows this key from something other than a join.
    KnownKey,
    /// 429: too many joins at the bot now.
    Busy,
    /// Another 4xx, with the bot's error text, or an answer the device does not understand.
    Error(String),
}

/// The two calls of a join. `Err`: no answer (network, timeout, 5xx); the caller tries again.
pub trait JoinApi {
    fn hello(&mut self, hello: &JoinHello) -> Result<Reply<JoinTicket>, String>;
    fn wait(&mut self, wait: &JoinWait) -> Result<Reply<JoinState>, String>;
}

/// A line that the person typed, or none yet.
#[derive(Debug, PartialEq, Eq)]
pub enum Input {
    Line(String),
    Nothing,
    /// The input ended (Ctrl+D, or no terminal): no code can come.
    Closed,
}

/// The terminal and the clock of a join.
pub trait Console {
    /// Print one line.
    fn say(&mut self, text: &str);
    /// Print a prompt with no line break.
    fn prompt(&mut self, text: &str);
    /// The next typed line, waiting at most `wait`.
    fn line(&mut self, wait: Duration) -> Input;
    fn sleep(&mut self, time: Duration);
    fn now_ms(&self) -> u64;
}

pub struct Options {
    /// The device name; trimmed, 1..=64 bytes.
    pub alias: String,
    /// Print the QR code with block characters; false: `##` and spaces.
    pub unicode: bool,
}

/// A paired device.
pub struct Joined {
    pub config: Config,
    pub owner_name: String,
}

/// The `join-key` file: the device key and ID of a join that is not done yet. Same rights as
/// `secret`.
#[derive(Serialize, Deserialize)]
struct JoinKey {
    device_id: DeviceId,
    device_key: String,
}

impl Drop for JoinKey {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.device_key);
    }
}

/// True when the directory holds a device identity (or a damaged one).
pub fn already_paired(paths: &Paths) -> Result<bool, Failed> {
    Ok(!matches!(
        load_json::<Secret>(&paths.secret()).map_err(AgentError::from)?,
        Loaded::Missing
    ))
}

/// The bot address: `--bot`, else `DEVICEMESH_BOT_URL`, else the compiled default. It must be the
/// bot's `api_url` form (`https://NAME.TAILNET.ts.net`).
pub fn choose_bot(flag: Option<String>, env: Option<String>) -> Result<String, Failed> {
    let url = flag
        .or(env.filter(|v| !v.trim().is_empty()))
        .or(DEFAULT_BOT_URL.map(Into::into))
        .ok_or_else(|| Failed {
            // 3: the pair scripts fall back to code pairing.
            code: NO_BOT,
            message: "No bot address. Pass --bot with the address that the bot shows \
                      (https://NAME.TAILNET.ts.net), or set DEVICEMESH_BOT_URL."
                .into(),
        })?;
    let url = url.trim().trim_end_matches('/');
    if !valid_api_url(url) {
        return Err(usage(format!(
            "{url} is not a bot address. It must look like https://NAME.TAILNET.ts.net, \
             the address that the bot shows."
        )));
    }
    Ok(url.to_owned())
}

/// The host name without its domain, cut to the longest alias: the default device name.
pub fn host_alias() -> String {
    let host = sysinfo::System::host_name().unwrap_or_default();
    let host = host.split('.').next().unwrap_or_default().trim();
    let mut alias = String::new();
    for c in host.chars().filter(|c| !c.is_control()) {
        if alias.len() + c.len_utf8() > MAX_ALIAS {
            break;
        }
        alias.push(c);
    }
    if alias.is_empty() {
        "device".into()
    } else {
        alias
    }
}

/// Text from the bot, safe for the terminal: no control characters (no escape sequences), at
/// most `max` characters.
fn shown(text: &str, max: usize) -> String {
    text.chars().filter(|c| !c.is_control()).take(max).collect()
}

/// A Telegram bot user name: 5 to 32 letters, digits and underscores.
fn valid_bot_username(name: &str) -> bool {
    (5..=32).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// The QR code of `link` for a terminal. Light modules are drawn and dark ones left empty, so the
/// code reads as dark on light on the usual dark terminal; the quiet zone is on.
pub fn qr_text(link: &str, unicode: bool) -> Result<String, Failed> {
    use qrcode::render::unicode::Dense1x2;
    let code = qrcode::QrCode::new(link.as_bytes()).map_err(|e| fail(format!("QR code: {e}")))?;
    Ok(if unicode {
        code.render::<Dense1x2>()
            .dark_color(Dense1x2::Light)
            .light_color(Dense1x2::Dark)
            .quiet_zone(true)
            .build()
    } else {
        code.render::<&str>()
            .dark_color("  ")
            .light_color("##")
            .quiet_zone(true)
            .module_dimensions(1, 1)
            .build()
    })
}

fn load_or_new_key(paths: &Paths) -> Result<(SigningKey, DeviceId), Failed> {
    match load_json::<JoinKey>(&paths.join_key()).map_err(AgentError::from)? {
        Loaded::Primary(k) | Loaded::Backup(k) => {
            if let Ok(key) = secret_key_from_text(&k.device_key) {
                return Ok((key, k.device_id));
            }
        }
        // A damaged join-key is no identity yet: a new one replaces it.
        Loaded::Missing | Loaded::Corrupt => {}
    }
    new_key(paths)
}

fn new_key(paths: &Paths) -> Result<(SigningKey, DeviceId), Failed> {
    std::fs::create_dir_all(&paths.dir)
        .map_err(|e| fail(format!("{}: {e}", paths.dir.display())))?;
    let key = generate_signing_key().map_err(AgentError::from)?;
    let device_id = DeviceId::new();
    save_secret_json(
        &paths.join_key(),
        &JoinKey {
            device_id,
            device_key: secret_key_to_text(&key),
        },
    )
    .map_err(AgentError::from)?;
    Ok((key, device_id))
}

fn remove_key(paths: &Paths) -> Result<(), Failed> {
    let main = paths.join_key();
    let mut backup = main.clone().into_os_string();
    backup.push(".bak");
    for path in [main, backup.into()] {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(fail(format!("{}: {e}", path.display()))),
        }
    }
    Ok(())
}

/// Why one try of a call ended without an answer.
enum TryError {
    /// No answer: try again.
    Net(String),
    /// Stop the join.
    Stop(Failed),
}

/// Send one call until the bot answers: after a network error again in 1, 2, 4 … 30 s, for at
/// most 10 minutes; after a 429 again in 10, 20, 40, 60, 60 … s, for at most 5 minutes.
fn call<T>(
    console: &mut dyn Console,
    mut send: impl FnMut(u64) -> Result<Reply<T>, TryError>,
) -> Result<Reply<T>, Failed> {
    let mut busy_since = None;
    let mut busy_wait = BUSY_WAIT;
    let mut failing_since = None;
    let mut backoff = Duration::from_secs(1);
    loop {
        match send(console.now_ms()) {
            Ok(Reply::Busy) => {
                let now = console.now_ms();
                let since = *busy_since.get_or_insert_with(|| {
                    console.say(
                        "The bot is busy: it may be pairing other devices of this network. \
                         Trying again for up to 5 minutes.",
                    );
                    now
                });
                if now.saturating_sub(since) >= BUSY_GIVE_UP_MS {
                    return Err(fail(BUSY));
                }
                console.sleep(busy_wait);
                busy_wait = (busy_wait * 2).min(MAX_BUSY_WAIT);
            }
            Ok(reply) => return Ok(reply),
            Err(TryError::Stop(f)) => return Err(f),
            Err(TryError::Net(e)) => {
                let now = console.now_ms();
                let since = *failing_since.get_or_insert_with(|| {
                    console.say(&format!("The bot did not answer ({e}). Trying again."));
                    now
                });
                if now.saturating_sub(since) >= NET_GIVE_UP_MS {
                    return Err(fail(format!(
                        "The bot did not answer for 10 minutes ({e}). Check the network and the \
                         bot address, then run devicemesh-pair again."
                    )));
                }
                console.sleep(backoff);
                backoff = (backoff * 2).min(MAX_BACKOFF);
            }
        }
    }
}

enum Waited {
    /// The join is gone: hello again with the same key.
    Again,
    Done(JoinConfig, String),
}

/// Pair with QR codes: hello, show the QR code, wait for the code, write the identity.
pub fn run(
    paths: &Paths,
    options: &Options,
    api: &mut dyn JoinApi,
    console: &mut dyn Console,
) -> Result<Joined, Failed> {
    let os_version = sysinfo::System::long_os_version().unwrap_or_default();
    let (mut key, mut device_id) = load_or_new_key(paths)?;
    let sign_hello = |key: &SigningKey, device_id: DeviceId, now: u64| {
        JoinHello::sign(
            key,
            device_id,
            &options.alias,
            std::env::consts::OS,
            &os_version,
            AGENT_VERSION,
            now,
        )
    };
    // A bad alias is a usage error, found before any call.
    sign_hello(&key, device_id, console.now_ms())
        .map_err(|e| usage(format!("--alias {:?}: {e}", options.alias)))?;
    let mut new_identity_tried = false;
    let mut shown_before = false;
    // Each unscanned QR lives 2 minutes (JOIN_UNCLAIMED_MS); after 10 unused ones nobody is at
    // the phone.
    let mut expired = 0u8;
    loop {
        let answer = call(console, |now| {
            let hello = sign_hello(&key, device_id, now)
                .map_err(|e| TryError::Stop(fail(e.to_string())))?;
            api.hello(&hello).map_err(TryError::Net)
        })?;
        let ticket = match answer {
            Reply::Ok(t) => t,
            Reply::KnownKey if !new_identity_tried => {
                new_identity_tried = true;
                remove_key(paths)?;
                console.say("Starting over with a new device identity.");
                (key, device_id) = new_key(paths)?;
                continue;
            }
            Reply::KnownKey => {
                return Err(fail(
                    "The bot already knows this device key. Pair again with devicemesh-pair --reset.",
                ));
            }
            Reply::NotFound => {
                return Err(fail("This bot has no QR pairing. Check the bot address."));
            }
            Reply::Busy => return Err(fail(BUSY)),
            Reply::Error(e) => {
                return Err(fail(format!(
                    "The bot refused the pairing: {}",
                    shown(&e, 200)
                )));
            }
        };
        if !token_valid(&ticket.token) || !valid_bot_username(&ticket.bot_username) {
            return Err(fail("The bot's answer was not understood."));
        }
        if shown_before {
            expired += 1;
            if expired >= 10 {
                return Err(fail(
                    "Nobody scanned the QR code for 20 minutes. Run devicemesh-pair again when \
                     your phone is at hand.",
                ));
            }
            console.say("The QR code expired. Scan this new one.");
        }
        shown_before = true;
        // A bot whose Main Mini App is its own page opens that page: the code and then "paired"
        // show there. The chat link stays as a fallback for a Telegram app that opens no page.
        let chat = join_link(&ticket.bot_username, &ticket.token);
        if ticket.app {
            let link = join_app_link(&ticket.bot_username, &ticket.token);
            console.say(&qr_text(&link, options.unicode)?);
            console.say(&link);
            console.say(
                "Scan it with your phone camera. Telegram opens DeviceMesh and shows a 6-digit code.",
            );
            console.say(&format!(
                "If Telegram shows no code, open this link instead: {chat}"
            ));
        } else {
            console.say(&qr_text(&chat, options.unicode)?);
            console.say(&chat);
            console.say("Scan it with your phone camera. Telegram opens and shows a 6-digit code.");
        }
        match wait(&key, &ticket.token, api, console)? {
            Waited::Again => continue,
            Waited::Done(config, owner) => {
                return finish(paths, options, &key, device_id, config, &owner, console);
            }
        }
    }
}

/// Poll the join and send the typed code, until it is done or gone.
fn wait(
    key: &SigningKey,
    token: &str,
    api: &mut dyn JoinApi,
    console: &mut dyn Console,
) -> Result<Waited, Failed> {
    let mut typed: Option<String> = None;
    let mut claimed = false;
    // The bot took the right code and is pairing: only poll.
    let mut approving = false;
    loop {
        let code = typed.take();
        let answer = call(console, |now| {
            let w = JoinWait::sign(key, token, code.as_deref(), now)
                .map_err(|e| TryError::Stop(fail(e.to_string())))?;
            api.wait(&w).map_err(TryError::Net)
        })?;
        match answer {
            Reply::Ok(JoinState::Pending { claimed: c, by }) => {
                if code.is_some() {
                    if c {
                        approving = true;
                        console.say("Code accepted. Pairing...");
                    } else {
                        console.say("Nobody opened the link yet. Scan the QR code first.");
                    }
                }
                if c && !claimed {
                    claimed = true;
                    console.say(&match by {
                        Some(by) => format!(
                            "Opened in Telegram by {}. Type the code shown there.",
                            shown(&by, 100)
                        ),
                        None => "Opened in Telegram. Type the code shown there.".into(),
                    });
                    if !approving {
                        console.prompt(PROMPT);
                    }
                }
            }
            Reply::Ok(JoinState::WrongCode { left }) => {
                approving = false;
                console.say(&format!("Wrong code. {left} tries left."));
                console.prompt(PROMPT);
            }
            Reply::Ok(JoinState::Done { config, owner_name }) => {
                return Ok(Waited::Done(config, owner_name));
            }
            Reply::Ok(JoinState::Refused { reason }) => {
                return Err(fail(format!("Pairing refused: {}", shown(&reason, 300))));
            }
            Reply::NotFound => return Ok(Waited::Again),
            Reply::Busy => return Err(fail(BUSY)),
            Reply::KnownKey => return Err(fail("The bot refused the pairing: known device key")),
            Reply::Error(e) => {
                return Err(fail(format!(
                    "The bot refused the pairing: {}",
                    shown(&e, 200)
                )));
            }
        }
        if approving {
            console.sleep(POLL);
            continue;
        }
        match console.line(POLL) {
            Input::Line(line) => match normalize_code(&line) {
                Ok(c) => typed = Some(c),
                Err(_) => {
                    if !line.trim().is_empty() {
                        console.say("The code has 6 digits.");
                    }
                    if claimed {
                        console.prompt(PROMPT);
                    }
                }
            },
            Input::Nothing => {}
            Input::Closed => {
                return Err(fail(
                    "The input ended before the code was typed. Run devicemesh-pair in a terminal.",
                ));
            }
        }
    }
}

/// Check the settings and write the identity; the join-key goes.
fn finish(
    paths: &Paths,
    options: &Options,
    key: &SigningKey,
    device_id: DeviceId,
    config: JoinConfig,
    owner_name: &str,
    console: &mut dyn Console,
) -> Result<Joined, Failed> {
    if config.device_id != device_id {
        return Err(fail(
            "The bot sent the settings of another device. Nothing was saved.",
        ));
    }
    let bad = |what: &str| fail(format!("The bot sent a bad {what}. Nothing was saved."));
    let controller_key =
        key_from_text(&config.controller_key).map_err(|_| bad("controller key"))?;
    let relay_url = match config.relay_url.as_deref() {
        None => None,
        Some(text) => Some(
            RelayText::new(text)
                .ok()
                .and_then(|r| r.as_str().parse::<iroh::RelayUrl>().ok())
                .ok_or_else(|| bad("relay address"))?,
        ),
    };
    // A relay line written before pairing counts (it wins over the bot's, ADR 0032).
    if relay_url.is_none() && crate::preset_relay(paths)?.is_none() {
        return Err(fail(NO_RELAY));
    }
    let written = write_identity(
        paths,
        key,
        device_id,
        Identity {
            owner_id: config.owner_id,
            controller_key,
            alias: &options.alias,
            relay_url,
        },
    )?;
    remove_key(paths)?;
    let owner_name = shown(owner_name, 100);
    console.say(&format!(
        "Paired with DeviceMesh. Device: {}. Owner: {owner_name}.",
        written.alias
    ));
    Ok(Joined {
        config: written,
        owner_name,
    })
}

/// What an HTTP answer means for a join.
pub fn classify<T: serde::de::DeserializeOwned>(
    status: u16,
    body: &[u8],
) -> Result<Reply<T>, String> {
    #[derive(Deserialize)]
    struct ErrorBody {
        error: String,
    }
    let error_text = || {
        serde_json::from_slice::<ErrorBody>(body)
            .map(|b| b.error)
            .unwrap_or_else(|_| format!("HTTP {status}"))
    };
    Ok(match status {
        200 => match serde_json::from_slice(body) {
            Ok(v) => Reply::Ok(v),
            Err(e) => Reply::Error(format!(
                "an answer that this agent does not understand ({e})"
            )),
        },
        404 => Reply::NotFound,
        429 => Reply::Busy,
        400 => {
            let e = error_text();
            if e == "known device key" {
                Reply::KnownKey
            } else {
                Reply::Error(e)
            }
        }
        500..=599 => return Err(format!("HTTP {status}")),
        _ => Reply::Error(error_text()),
    })
}

/// An error with its causes: reqwest's own text alone does not say what failed.
fn with_causes(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut cause = e.source();
    while let Some(c) = cause {
        text.push_str(": ");
        text.push_str(&c.to_string());
        cause = c.source();
    }
    text
}

/// The bot's live API over HTTPS.
pub struct HttpApi {
    base: String,
    client: reqwest::Client,
    runtime: tokio::runtime::Runtime,
}

impl HttpApi {
    /// `base`: a checked bot address ([`choose_bot`]).
    pub fn new(base: &str) -> Result<Self, Failed> {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let client = reqwest::Client::builder()
            .https_only(true)
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .user_agent(concat!("devicemesh-agent/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| fail(e.to_string()))?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| fail(e.to_string()))?;
        Ok(Self {
            base: base.to_owned(),
            client,
            runtime,
        })
    }

    fn post<T: serde::de::DeserializeOwned>(
        &mut self,
        path: &str,
        body: &impl Serialize,
    ) -> Result<Reply<T>, String> {
        let body = serde_json::to_vec(body).map_err(|e| e.to_string())?;
        let url = format!("{}{path}", self.base);
        let client = &self.client;
        self.runtime.block_on(async {
            let mut response = client
                .post(&url)
                .header("content-type", "application/json")
                .body(body)
                .send()
                .await
                .map_err(|e| with_causes(&e))?;
            let status = response.status().as_u16();
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|e| with_causes(&e))? {
                if bytes.len() + chunk.len() > MAX_ANSWER {
                    return Err("the answer is too large".to_owned());
                }
                bytes.extend_from_slice(&chunk);
            }
            classify(status, &bytes)
        })
    }
}

impl JoinApi for HttpApi {
    fn hello(&mut self, hello: &JoinHello) -> Result<Reply<JoinTicket>, String> {
        self.post("/v1/join", hello)
    }

    fn wait(&mut self, wait: &JoinWait) -> Result<Reply<JoinState>, String> {
        self.post("/v1/join/wait", wait)
    }
}

/// The real terminal: stdout, and stdin lines from a thread, so polling goes on while the
/// person types.
pub struct Terminal {
    lines: std::sync::mpsc::Receiver<String>,
}

impl Terminal {
    pub fn new() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::stdin().lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Self { lines: rx }
    }
}

impl Default for Terminal {
    fn default() -> Self {
        Self::new()
    }
}

impl Console for Terminal {
    fn say(&mut self, text: &str) {
        println!("{text}");
    }

    fn prompt(&mut self, text: &str) {
        use std::io::Write;
        print!("{text}");
        let _ = std::io::stdout().flush();
    }

    fn line(&mut self, wait: Duration) -> Input {
        use std::sync::mpsc::RecvTimeoutError;
        match self.lines.recv_timeout(wait) {
            Ok(line) => Input::Line(line),
            Err(RecvTimeoutError::Timeout) => Input::Nothing,
            Err(RecvTimeoutError::Disconnected) => Input::Closed,
        }
    }

    fn sleep(&mut self, time: Duration) {
        std::thread::sleep(time);
    }

    fn now_ms(&self) -> u64 {
        crate::now_ms()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use devicemesh_protocol::{OwnerId, key_to_text};
    use std::collections::VecDeque;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    const NOW: u64 = 1_800_000_000_000;
    const TOKEN_A: &str = "AAAAAAAAAAAAAAAAAAAAAA";
    const TOKEN_B: &str = "BBBBBBBBBBBBBBBBBBBBBB";

    fn temp_dir() -> PathBuf {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "dm-join-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn controller() -> SigningKey {
        SigningKey::from_bytes(&[5u8; 32])
    }

    /// One scripted answer of the fake bot.
    enum Step {
        Ticket(&'static str),
        /// A ticket of a bot whose Main Mini App is its own page.
        AppTicket(&'static str),
        HelloKnownKey,
        Net,
        Busy,
        Pending(bool, Option<&'static str>),
        Wrong(u8),
        /// Done with the device ID of the last hello.
        Done,
        /// Done with another device ID.
        DoneOther,
        Gone,
        Refused(&'static str),
    }

    struct FakeApi {
        script: VecDeque<Step>,
        hellos: Vec<JoinHello>,
        waits: Vec<JoinWait>,
        owner_id: OwnerId,
        relay: Option<String>,
    }

    impl FakeApi {
        fn new(script: Vec<Step>) -> Self {
            Self {
                script: script.into(),
                hellos: Vec::new(),
                waits: Vec::new(),
                owner_id: OwnerId::new(),
                relay: Some("https://relay.example.com/".into()),
            }
        }

        fn config(&self, device_id: DeviceId) -> JoinConfig {
            JoinConfig {
                device_id,
                owner_id: self.owner_id,
                controller_key: key_to_text(&controller().verifying_key()),
                relay_url: self.relay.clone(),
                // What a bot before 1.5.0 sent: not stored.
                mail_address: "devicemesh.app@gmail.com".into(),
                smtp_server: "smtp.gmail.com:465".into(),
                mail_password: "abcd efgh ijkl mnop".into(),
            }
        }
    }

    impl JoinApi for FakeApi {
        fn hello(&mut self, hello: &JoinHello) -> Result<Reply<JoinTicket>, String> {
            hello.verify(hello.created_at).unwrap();
            self.hellos.push(hello.clone());
            let step = self.script.pop_front().expect("script ended at a hello");
            match step {
                Step::Ticket(token) | Step::AppTicket(token) => Ok(Reply::Ok(JoinTicket {
                    token: token.into(),
                    bot_username: "devicemesh_dev_bot".into(),
                    expires_at: NOW + 600_000,
                    app: matches!(step, Step::AppTicket(_)),
                })),
                Step::HelloKnownKey => Ok(Reply::KnownKey),
                Step::Net => Err("connection refused".into()),
                Step::Busy => Ok(Reply::Busy),
                _ => panic!("a wait answer at a hello"),
            }
        }

        fn wait(&mut self, wait: &JoinWait) -> Result<Reply<JoinState>, String> {
            let hello = self.hellos.last().expect("wait before hello");
            wait.verify(&hello.verify(hello.created_at).unwrap(), wait.at)
                .unwrap();
            let device_id = hello.device_id;
            self.waits.push(wait.clone());
            Ok(Reply::Ok(
                match self.script.pop_front().expect("script ended at a wait") {
                    Step::Net => return Err("timed out".into()),
                    Step::Busy => return Ok(Reply::Busy),
                    Step::Gone => return Ok(Reply::NotFound),
                    Step::Pending(claimed, by) => JoinState::Pending {
                        claimed,
                        by: by.map(Into::into),
                    },
                    Step::Wrong(left) => JoinState::WrongCode { left },
                    Step::Done => JoinState::Done {
                        config: self.config(device_id),
                        owner_name: "Tabriz\u{1b}[31m".into(),
                    },
                    Step::DoneOther => JoinState::Done {
                        config: self.config(DeviceId::new()),
                        owner_name: "Mallory".into(),
                    },
                    Step::Refused(reason) => JoinState::Refused {
                        reason: reason.into(),
                    },
                    _ => panic!("a hello answer at a wait"),
                },
            ))
        }
    }

    /// A person who types each scripted line once a prompt shows, and a clock that sleeps at once.
    struct FakeConsole {
        out: Vec<String>,
        lines: VecDeque<&'static str>,
        prompt_open: bool,
        now: u64,
        slept: Vec<Duration>,
        closed: bool,
    }

    impl FakeConsole {
        fn new(lines: Vec<&'static str>) -> Self {
            Self {
                out: Vec::new(),
                lines: lines.into(),
                prompt_open: false,
                now: NOW,
                slept: Vec::new(),
                closed: false,
            }
        }

        fn said(&self, text: &str) -> usize {
            self.out.iter().filter(|l| l.contains(text)).count()
        }
    }

    impl Console for FakeConsole {
        fn say(&mut self, text: &str) {
            self.out.push(text.to_owned());
        }

        fn prompt(&mut self, text: &str) {
            self.out.push(format!("PROMPT {text}"));
            self.prompt_open = true;
        }

        fn line(&mut self, wait: Duration) -> Input {
            if self.prompt_open {
                if let Some(line) = self.lines.pop_front() {
                    self.prompt_open = false;
                    return Input::Line(line.into());
                }
                if self.closed {
                    return Input::Closed;
                }
            }
            self.now += wait.as_millis() as u64;
            Input::Nothing
        }

        fn sleep(&mut self, time: Duration) {
            self.slept.push(time);
            self.now += time.as_millis() as u64;
        }

        fn now_ms(&self) -> u64 {
            self.now
        }
    }

    fn options() -> Options {
        Options {
            alias: " OFFICE-PC ".into(),
            unicode: true,
        }
    }

    fn join(
        paths: &Paths,
        script: Vec<Step>,
        lines: Vec<&'static str>,
    ) -> (Result<Joined, Failed>, FakeApi, FakeConsole) {
        let mut api = FakeApi::new(script);
        let mut console = FakeConsole::new(lines);
        let result = run(paths, &options(), &mut api, &mut console);
        (result, api, console)
    }

    fn codes(api: &FakeApi) -> Vec<Option<&str>> {
        api.waits.iter().map(|w| w.code.as_deref()).collect()
    }

    #[test]
    fn qr_renders_a_join_start_link() {
        let link = join_link("devicemesh_dev_bot", TOKEN_A);
        assert_eq!(link.len() - link.find("start=").unwrap() - 6, 23);
        let code = qrcode::QrCode::new(link.as_bytes()).unwrap();
        let side = code.width() + 8;

        let ascii = qr_text(&link, false).unwrap();
        let rows: Vec<&str> = ascii.lines().collect();
        assert_eq!(rows.len(), side);
        assert!(rows.iter().all(|r| r.len() == 2 * side));
        // The quiet zone is light, drawn as `##`; a dark module is two spaces.
        assert!(rows[0].chars().all(|c| c == '#'));
        let colors = code.to_colors();
        for (y, row) in rows[4..side - 4].iter().enumerate() {
            for x in 0..code.width() {
                let cell = &row[2 * (x + 4)..2 * (x + 5)];
                let dark = colors[y * code.width() + x] == qrcode::Color::Dark;
                assert_eq!(cell, if dark { "  " } else { "##" }, "module {x},{y}");
            }
        }

        let blocks = qr_text(&link, true).unwrap();
        let rows: Vec<&str> = blocks.lines().collect();
        assert_eq!(rows.len(), side.div_ceil(2));
        assert!(rows.iter().all(|r| r.chars().count() == side));
        assert!(rows[0].chars().all(|c| c == '█'));
        assert!(
            blocks
                .chars()
                .all(|c| matches!(c, '█' | '▀' | '▄' | ' ' | '\n'))
        );
    }

    #[test]
    fn done_writes_the_identity_and_removes_the_join_key() {
        let paths = Paths::new(temp_dir());
        let (result, api, console) = join(
            &paths,
            vec![
                Step::Ticket(TOKEN_A),
                Step::Pending(false, None),
                Step::Pending(true, Some("Tabriz (@tabriz)")),
                Step::Done,
            ],
            vec!["482 913"],
        );
        let joined = result.unwrap();
        assert_eq!(codes(&api), [None, None, Some("482913")]);
        let (secret, config) = crate::load(&paths).unwrap();
        assert_eq!(secret.device_id, api.hellos[0].device_id);
        assert_eq!(
            key_to_text(&secret.signing_key().unwrap().verifying_key()),
            api.hellos[0].device_public_key
        );
        // The bot's mail fields are not stored (no mail since 1.5.0).
        assert!(secret.mail_password.is_empty());
        assert_eq!(config, joined.config);
        assert_eq!(config.owner_id, api.owner_id);
        assert_eq!(config.alias, "OFFICE-PC");
        assert!(config.smtp_server.is_empty());
        assert_eq!(
            config.relay_url.as_ref().map(|u| u.as_str()),
            Some("https://relay.example.com/")
        );
        // No config.toml before: remote desktop on, as code pairing does (ADR 0031).
        assert!(config.remote_desktop);
        assert!(!paths.join_key().exists());
        // Join queues no PAIR_REQUEST.
        assert!(crate::pending(&paths).unwrap().is_empty());
        assert_eq!(
            console.said("Opened in Telegram by Tabriz (@tabriz). Type the code shown there."),
            1
        );
        // The owner name loses the escape character.
        assert_eq!(
            console.out.last().unwrap(),
            "Paired with DeviceMesh. Device: OFFICE-PC. Owner: Tabriz[31m."
        );
        assert_eq!(
            console.said("https://t.me/devicemesh_dev_bot?start=jAAAA"),
            1
        );
    }

    #[test]
    fn an_app_ticket_shows_the_mini_app_link_and_the_chat_link_as_fallback() {
        let paths = Paths::new(temp_dir());
        let (result, _, console) = join(
            &paths,
            vec![
                Step::AppTicket(TOKEN_A),
                Step::Pending(true, None),
                Step::Done,
            ],
            vec!["482913"],
        );
        result.unwrap();
        assert_eq!(
            console.said("https://t.me/devicemesh_dev_bot?startapp=jAAAA"),
            1
        );
        assert_eq!(
            console.said("If Telegram shows no code, open this link instead: https://t.me/devicemesh_dev_bot?start=jAAAA"),
            1
        );
        assert_eq!(
            console.said("Telegram opens DeviceMesh and shows a 6-digit code."),
            1
        );
    }

    #[test]
    fn a_relay_line_written_before_pairing_wins_over_the_bots() {
        let paths = Paths::new(temp_dir());
        std::fs::create_dir_all(&paths.dir).unwrap();
        std::fs::write(
            paths.config(),
            "relay_url = \"https://mine.example.com/\"\nremote_desktop = false\n",
        )
        .unwrap();
        let (result, _, _) = join(
            &paths,
            vec![Step::Ticket(TOKEN_A), Step::Pending(true, None), Step::Done],
            vec!["482913"],
        );
        let config = result.unwrap().config;
        assert_eq!(
            config.relay_url.as_ref().map(|u| u.as_str()),
            Some("https://mine.example.com/")
        );
        assert!(!config.remote_desktop);
    }

    /// A bot without a relay (before 1.5.0): the device could never report, so nothing is saved,
    /// unless a relay line was written before pairing.
    #[test]
    fn an_answer_without_a_relay_is_refused_unless_one_was_set_before() {
        let script = || vec![Step::Ticket(TOKEN_A), Step::Pending(true, None), Step::Done];
        let paths = Paths::new(temp_dir());
        let mut api = FakeApi::new(script());
        api.relay = None;
        let mut console = FakeConsole::new(vec!["482913"]);
        let Err(e) = run(&paths, &options(), &mut api, &mut console) else {
            panic!("a join without a relay must fail");
        };
        assert!(e.to_string().contains(NO_RELAY), "{e}");
        assert!(!paths.secret().exists());

        let paths = Paths::new(temp_dir());
        std::fs::create_dir_all(&paths.dir).unwrap();
        std::fs::write(
            paths.config(),
            "relay_url = \"https://mine.example.com/\"\n",
        )
        .unwrap();
        let mut api = FakeApi::new(script());
        api.relay = None;
        let mut console = FakeConsole::new(vec!["482913"]);
        let joined = run(&paths, &options(), &mut api, &mut console).unwrap();
        assert_eq!(
            joined.config.relay_url.as_ref().map(|u| u.as_str()),
            Some("https://mine.example.com/")
        );
    }

    #[test]
    fn a_gone_join_hellos_again_with_the_same_key() {
        let paths = Paths::new(temp_dir());
        let (result, api, console) = join(
            &paths,
            vec![
                Step::Ticket(TOKEN_A),
                Step::Pending(false, None),
                Step::Gone,
                Step::Ticket(TOKEN_B),
                Step::Pending(true, None),
                Step::Done,
            ],
            vec!["111111"],
        );
        result.unwrap();
        assert_eq!(api.hellos.len(), 2);
        assert_eq!(api.hellos[0].device_id, api.hellos[1].device_id);
        assert_eq!(
            api.hellos[0].device_public_key,
            api.hellos[1].device_public_key
        );
        assert_eq!(api.waits.last().unwrap().token, TOKEN_B);
        assert_eq!(console.said("The QR code expired. Scan this new one."), 1);
        assert_eq!(console.said("start=jBBBB"), 1);
    }

    #[test]
    fn a_saved_join_key_is_used_again() {
        let paths = Paths::new(temp_dir());
        let (key, device_id) = new_key(&paths).unwrap();
        let (result, api, _) = join(&paths, vec![Step::Ticket(TOKEN_A), Step::Done], vec![]);
        result.unwrap();
        assert_eq!(api.hellos[0].device_id, device_id);
        assert_eq!(
            api.hellos[0].device_public_key,
            key_to_text(&key.verifying_key())
        );
        assert!(!paths.join_key().exists());
    }

    #[test]
    fn a_known_key_starts_over_once_with_a_new_identity() {
        let paths = Paths::new(temp_dir());
        let (_, old_id) = new_key(&paths).unwrap();
        let (result, api, console) = join(
            &paths,
            vec![
                Step::HelloKnownKey,
                Step::Ticket(TOKEN_A),
                Step::Pending(true, None),
                Step::Done,
            ],
            vec!["123456"],
        );
        let (secret, _) = crate::load(&paths).unwrap();
        result.unwrap();
        assert_eq!(api.hellos[0].device_id, old_id);
        assert_ne!(api.hellos[1].device_id, old_id);
        assert_ne!(
            api.hellos[0].device_public_key,
            api.hellos[1].device_public_key
        );
        assert_eq!(secret.device_id, api.hellos[1].device_id);
        assert_eq!(console.said("Starting over with a new device identity."), 1);

        let paths = Paths::new(temp_dir());
        let (result, api, _) = join(
            &paths,
            vec![Step::HelloKnownKey, Step::HelloKnownKey],
            vec![],
        );
        assert_eq!(result.err().unwrap().code, 1);
        assert_eq!(api.hellos.len(), 2);
        assert!(!paths.secret().exists());
    }

    #[test]
    fn busy_backs_off_from_10_seconds_to_a_minute_for_5_minutes() {
        let secs = Duration::from_secs;
        let paths = Paths::new(temp_dir());
        let mut script: Vec<Step> = (0..6).map(|_| Step::Busy).collect();
        script.extend([Step::Ticket(TOKEN_A), Step::Done]);
        let (result, _, console) = join(&paths, script, vec![]);
        result.unwrap();
        assert_eq!(
            console.slept[..6],
            [secs(10), secs(20), secs(40), secs(60), secs(60), secs(60)]
        );
        assert_eq!(console.said("Trying again for up to 5 minutes"), 1);

        // 10 + 20 + 40 + 60 + 60 + 60 + 60 s: the eighth 429 comes after 5 minutes and ends it.
        let paths = Paths::new(temp_dir());
        let script = (0..20).map(|_| Step::Busy).collect();
        let (result, api, console) = join(&paths, script, vec![]);
        let failed = result.err().unwrap();
        assert_eq!(failed, fail(BUSY));
        assert_eq!(api.hellos.len(), 8);
        assert_eq!(console.slept.iter().sum::<Duration>(), secs(310));
        // A real device sends far fewer hellos than the bot takes from one network a minute.
        assert!(api.hellos.len() < 20);
    }

    #[test]
    fn network_errors_back_off_and_give_up_after_10_minutes() {
        let paths = Paths::new(temp_dir());
        let (result, _, console) = join(
            &paths,
            vec![
                Step::Net,
                Step::Net,
                Step::Net,
                Step::Ticket(TOKEN_A),
                Step::Net,
                Step::Done,
            ],
            vec![],
        );
        result.unwrap();
        let secs: Vec<u64> = console.slept.iter().map(Duration::as_secs).collect();
        // A new streak starts at 1 s again.
        assert_eq!(secs, [1, 2, 4, 1]);

        let paths = Paths::new(temp_dir());
        let script = (0..60).map(|_| Step::Net).collect();
        let (result, api, console) = join(&paths, script, vec![]);
        let failed = result.err().unwrap();
        assert_eq!(failed.code, 1);
        assert!(failed.message.contains("10 minutes"), "{}", failed.message);
        assert!(console.now - NOW >= NET_GIVE_UP_MS);
        assert!(api.hellos.len() < 40);
        assert!(console.slept.iter().all(|s| *s <= MAX_BACKOFF));
        assert_eq!(
            console.said("did not answer (connection refused). Trying again."),
            1
        );
    }

    #[test]
    fn a_wrong_code_asks_again() {
        let paths = Paths::new(temp_dir());
        let (result, api, console) = join(
            &paths,
            vec![
                Step::Ticket(TOKEN_A),
                Step::Pending(true, Some("Tabriz")),
                Step::Wrong(4),
                Step::Pending(true, Some("Tabriz")),
                Step::Done,
            ],
            vec!["111111", "12", "222 222"],
        );
        result.unwrap();
        assert_eq!(codes(&api), [None, Some("111111"), None, Some("222222")]);
        assert_eq!(console.said("Wrong code. 4 tries left."), 1);
        assert_eq!(console.said("The code has 6 digits."), 1);
        assert_eq!(console.said("PROMPT Code: "), 3);
        assert_eq!(console.said("Opened in Telegram by Tabriz."), 1);
    }

    #[test]
    fn a_right_code_being_approved_is_polled_without_asking_again() {
        let paths = Paths::new(temp_dir());
        let (result, api, console) = join(
            &paths,
            vec![
                Step::Ticket(TOKEN_A),
                Step::Pending(true, None),
                Step::Pending(true, None),
                Step::Pending(true, None),
                Step::Done,
            ],
            vec!["482913"],
        );
        result.unwrap();
        assert_eq!(codes(&api), [None, Some("482913"), None, None]);
        assert_eq!(console.said("PROMPT Code: "), 1);
        assert_eq!(console.said("Code accepted. Pairing..."), 1);
    }

    #[test]
    fn settings_for_another_device_are_refused() {
        let paths = Paths::new(temp_dir());
        let (result, _, _) = join(
            &paths,
            vec![
                Step::Ticket(TOKEN_A),
                Step::Pending(true, None),
                Step::DoneOther,
            ],
            vec!["482913"],
        );
        let failed = result.err().unwrap();
        assert_eq!(failed.code, 1);
        assert!(failed.message.contains("another device"));
        assert!(!paths.secret().exists());
        assert!(!paths.config().exists());
    }

    #[test]
    fn refused_and_closed_input_end_with_exit_1() {
        let paths = Paths::new(temp_dir());
        let (result, _, _) = join(
            &paths,
            vec![Step::Ticket(TOKEN_A), Step::Refused("5 wrong codes\u{7}")],
            vec![],
        );
        assert_eq!(
            result.err().unwrap(),
            fail("Pairing refused: 5 wrong codes")
        );

        let paths = Paths::new(temp_dir());
        let mut api = FakeApi::new(vec![Step::Ticket(TOKEN_A), Step::Pending(true, None)]);
        let mut console = FakeConsole::new(vec![]);
        console.closed = true;
        let failed = run(&paths, &options(), &mut api, &mut console)
            .err()
            .unwrap();
        assert_eq!(failed.code, 1);
        assert!(failed.message.contains("in a terminal"));
    }

    #[test]
    fn a_bad_alias_is_a_usage_error_before_any_call() {
        let paths = Paths::new(temp_dir());
        let mut api = FakeApi::new(vec![]);
        let mut console = FakeConsole::new(vec![]);
        let options = Options {
            alias: "a".repeat(65),
            unicode: true,
        };
        let failed = run(&paths, &options, &mut api, &mut console).err().unwrap();
        assert_eq!(failed.code, 2);
        assert!(api.hellos.is_empty());
    }

    #[test]
    fn http_answers() {
        let r: Reply<JoinState> = classify(200, br#"{"state":"wrong_code","left":2}"#).unwrap();
        assert_eq!(r, Reply::Ok(JoinState::WrongCode { left: 2 }));
        let r: Reply<JoinState> =
            classify(404, br#"{"ok":false,"error":"unknown token"}"#).unwrap();
        assert_eq!(r, Reply::NotFound);
        let r: Reply<JoinTicket> =
            classify(400, br#"{"ok":false,"error":"known device key"}"#).unwrap();
        assert_eq!(r, Reply::KnownKey);
        let r: Reply<JoinTicket> = classify(400, br#"{"ok":false,"error":"clock"}"#).unwrap();
        assert_eq!(r, Reply::Error("clock".into()));
        let r: Reply<JoinTicket> = classify(429, br#"{"ok":false,"error":"busy"}"#).unwrap();
        assert_eq!(r, Reply::Busy);
        assert!(classify::<JoinTicket>(502, b"").is_err());
        assert!(matches!(
            classify::<JoinTicket>(200, b"<html>"),
            Ok(Reply::Error(_))
        ));
    }

    #[test]
    fn bot_addresses() {
        let ok = "https://home-pc.tail1234.ts.net";
        assert_eq!(choose_bot(Some(format!("{ok}/")), None).unwrap(), ok);
        assert_eq!(choose_bot(None, Some(ok.into())).unwrap(), ok);
        assert_eq!(
            choose_bot(Some(ok.into()), Some("https://x.y.ts.net".into())).unwrap(),
            ok
        );
        assert_eq!(
            choose_bot(Some("http://home-pc.tail1234.ts.net".into()), None)
                .err()
                .unwrap()
                .code,
            2
        );
        if DEFAULT_BOT_URL.is_none() {
            assert_eq!(
                choose_bot(None, Some(" ".into())).err().unwrap().code,
                NO_BOT
            );
        }
    }

    #[test]
    fn a_host_alias_fits() {
        let alias = host_alias();
        assert!(!alias.is_empty() && alias.len() <= MAX_ALIAS);
        assert!(!alias.contains('.'));
    }
}
