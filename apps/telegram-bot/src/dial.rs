//! Controller side of the bot-to-agent connection (ADR 0003, ADR 0006).
//! The bot dials the device key; iroh proves the peer holds it. Relay off unless the owner set one.

use devicemesh_protocol::{
    ALPN, Ack, Addresses, Command, CommandId, ControllerKeyChange, DeviceId, DisplayInfo, Envelope,
    Hello, Kind, MAX_COMMAND_TTL_MS, MAX_ENVELOPE_BYTES, Op, OpResult, OwnerId, SigningKey,
    VerifyingKey,
};
use iroh::endpoint::presets;
use iroh::{
    Endpoint, EndpointAddr, PublicKey, RelayMap, RelayMode, RelayUrl, SecretKey, TransportAddr,
};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Connect, read `Hello`, send the command and read the result.
pub const TIMEOUT: Duration = Duration::from_secs(30);
/// An update answers after the device downloaded and checked the release: the agent allows
/// 15 minutes for the download (ADR 0024). iroh keeps the connection alive meanwhile.
pub const UPDATE_TIMEOUT: Duration = Duration::from_secs(16 * 60);
/// A screenshot: the agent's own limit and time to send the picture.
pub const SCREENSHOT_TIMEOUT: Duration = Duration::from_secs(150);
/// A ready action: the agent stops it after at most 10 minutes, then sends the result.
pub const ACTION_TIMEOUT: Duration = Duration::from_secs(11 * 60);
/// A `file_put` may take this long: longer than the agent's own 30 minutes.
pub const FILE_TIMEOUT: Duration = Duration::from_secs(35 * 60);

/// Why a command did not get a result.
#[derive(Debug, PartialEq, Eq)]
pub enum DialError {
    /// The command did not leave the bot. Shown as "unreachable".
    Unreachable(String),
    /// The command was sent, then no result came: the device may have run it. Shown as "result uncertain".
    NoResult(String),
}

impl std::fmt::Display for DialError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Self::Unreachable(text) | Self::NoResult(text)) = self;
        f.write_str(text)
    }
}

impl std::error::Error for DialError {}

fn err(what: &str) -> impl Fn(&dyn std::fmt::Display) -> String + '_ {
    move |e| format!("{what}: {e}")
}

/// The answer to one command, and the final results the device kept for the controller (ADR 0006).
#[derive(Debug)]
pub struct Answer {
    pub result: OpResult,
    /// From `Hello`: results of earlier power operations. Only those of this device.
    pub unacked: Vec<OpResult>,
    /// From `Hello`: the agent `seq` and version, for the registry (newer `seq` wins).
    pub seq: u64,
    pub agent_version: String,
    /// From `Hello`: the device's display report. None from an agent before it.
    pub display: Option<DisplayInfo>,
    /// From `Hello`: the relay the device uses. None: none, or an agent before it (ADR 0032).
    pub relay_url: Option<devicemesh_protocol::RelayText>,
    /// From `Hello`: the device's network cards, for Wake-on-LAN. Empty from an agent before it.
    pub nics: Vec<devicemesh_protocol::Nic>,
    /// The path iroh had selected when the result came, and its round-trip time.
    pub path: Path,
    pub rtt_ms: u64,
}

/// Where the connection to the device went (ADR 0003 point 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Path {
    Direct(SocketAddr),
    Relay,
    Unknown,
}

/// One device to dial, from the registry.
pub struct Target {
    pub device_id: DeviceId,
    pub key: VerifyingKey,
    pub addrs: Vec<SocketAddr>,
    /// The owner's opt-in relay, the same URL the agents use. None: direct only.
    pub relay: Option<RelayUrl>,
}

/// Socket addresses to try, in the order of docs/NETWORKING.md: VPN, local, public IPv6, public IPv4.
pub fn socket_addrs(a: &Addresses) -> Vec<SocketAddr> {
    let Some(port) = a.port else {
        return Vec::new();
    };
    let mut out: Vec<SocketAddr> = a
        .vpn
        .iter()
        .chain(&a.local)
        .copied()
        .chain(a.public_ipv6.map(Into::into))
        .chain(a.public_ipv4.map(Into::into))
        .map(|ip| SocketAddr::new(ip, port))
        .collect();
    let mut seen = std::collections::HashSet::new();
    out.retain(|s| seen.insert(*s));
    out
}

/// The controller endpoint: controller key, no address lookup, accepts nothing.
/// `relay`: the owner's opt-in relay (ADR 0003 point 4). None: relay off.
pub async fn bind(
    controller: &SigningKey,
    relay: Option<&RelayUrl>,
) -> Result<Endpoint, DialError> {
    let mode = relay.map_or(RelayMode::Disabled, |url| {
        RelayMode::Custom(RelayMap::from(url.clone()))
    });
    // It dials devices and takes their requests (`ASK_ALPN`, crate::ask).
    Endpoint::builder(presets::Minimal)
        .relay_mode(mode)
        .alpns(vec![devicemesh_protocol::ASK_ALPN.to_vec()])
        .secret_key(SecretKey::from_bytes(&controller.to_bytes()))
        .bind()
        .await
        .map_err(|e| DialError::Unreachable(err("bind")(&e)))
}

fn endpoint_addr(target: &Target) -> Result<EndpointAddr, DialError> {
    if target.addrs.is_empty() && target.relay.is_none() {
        return Err(DialError::Unreachable(
            "no address known yet; the device reports it when its agent starts".into(),
        ));
    }
    let id = PublicKey::from_bytes(target.key.as_bytes())
        .map_err(|e| DialError::Unreachable(err("device key")(&e)))?;
    let mut addr = target
        .addrs
        .iter()
        .fold(EndpointAddr::new(id), |a, s| a.with_ip_addr(*s));
    if let Some(url) = &target.relay {
        addr = addr.with_relay_url(url.clone());
    }
    Ok(addr)
}

/// Move one device to a new controller key (ADR 0019). `endpoint` and `controller` are the old
/// key, which the device pins now. Ok: the device stored the new key and accepts only it.
pub async fn switch_controller(
    endpoint: &Endpoint,
    controller: &SigningKey,
    target: &Target,
    new: &SigningKey,
    now_ms: impl Fn() -> u64,
) -> Result<(), DialError> {
    let addr = endpoint_addr(target)?;
    let outcome = tokio::time::timeout(TIMEOUT, async {
        let conn = endpoint
            .connect(addr, ALPN)
            .await
            .map_err(|e| err("connect")(&e))?;
        let mut uni = conn.accept_uni().await.map_err(|e| err("hello")(&e))?;
        let bytes = uni
            .read_to_end(MAX_ENVELOPE_BYTES)
            .await
            .map_err(|e| err("hello")(&e))?;
        let hello = Envelope::from_bytes(&bytes)
            .and_then(|e| e.open_from_device::<Hello>(Kind::Hello, target.device_id, &target.key))
            .map_err(|e| err("hello")(&e))?;
        // For this session and one minute only, like a command (audit N5).
        let change = ControllerKeyChange::new(
            target.device_id,
            &controller.verifying_key(),
            new,
            &hello.session_nonce,
            now_ms(),
        );
        let env = Envelope::seal(Kind::ControllerKey, &change, controller)
            .map_err(|e| err("sign")(&e))?;
        let (mut send, mut recv) = conn.open_bi().await.map_err(|e| err("send")(&e))?;
        send.write_all(&env.to_bytes())
            .await
            .map_err(|e| err("send")(&e))?;
        send.finish().map_err(|e| err("send")(&e))?;
        // The device finishes the stream only after the new key is on its disk.
        let done = recv.read_to_end(0).await.map_err(|e| err("answer")(&e));
        conn.close(0u32.into(), b"done");
        done.map(drop)
    })
    .await;
    match outcome {
        Ok(Ok(())) => Ok(()),
        Ok(Err(text)) => Err(DialError::NoResult(text)),
        Err(_) => Err(DialError::NoResult(format!(
            "no answer in {} s",
            TIMEOUT.as_secs()
        ))),
    }
}

/// Run one command on one device (ADR 0006, "Command flow"). `ack`: results the bot journal
/// already holds, so the device drops them from `Hello`.
#[allow(clippy::too_many_arguments)]
pub async fn run(
    endpoint: &Endpoint,
    controller: &SigningKey,
    owner_id: OwnerId,
    target: &Target,
    op: Op,
    command_id: CommandId,
    ack: &[CommandId],
    now_ms: impl Fn() -> u64,
) -> Result<Answer, DialError> {
    run_with(
        endpoint, controller, owner_id, target, op, command_id, ack, now_ms, None,
    )
    .await
}

/// [`run`] for `run_action` with values for the action's parameters (agents from 1.11.0),
/// signed with the command.
#[allow(clippy::too_many_arguments)]
pub async fn run_values(
    endpoint: &Endpoint,
    controller: &SigningKey,
    owner_id: OwnerId,
    target: &Target,
    op: Op,
    command_id: CommandId,
    ack: &[CommandId],
    now_ms: impl Fn() -> u64,
    values: &[devicemesh_protocol::ActionValue],
) -> Result<Answer, DialError> {
    run_inner(
        endpoint, controller, owner_id, target, op, command_id, ack, now_ms, None, None, values,
    )
    .await
}

/// [`run`] for `file_put`: after the command, the file's bytes go on a stream of the same
/// connection while the bot waits for the result.
#[allow(clippy::too_many_arguments)]
pub async fn run_file(
    endpoint: &Endpoint,
    controller: &SigningKey,
    owner_id: OwnerId,
    target: &Target,
    op: Op,
    command_id: CommandId,
    ack: &[CommandId],
    now_ms: impl Fn() -> u64,
    file: &std::path::Path,
) -> Result<Answer, DialError> {
    run_with(
        endpoint,
        controller,
        owner_id,
        target,
        op,
        command_id,
        ack,
        now_ms,
        Some(file),
    )
    .await
}

/// [`run`] for `file_get`: the file comes on a stream from the agent while the bot waits for the
/// result. Returns the answer and the bytes, at most [`devicemesh_protocol::MAX_GET_BYTES`].
#[allow(clippy::too_many_arguments)]
pub async fn run_fetch(
    endpoint: &Endpoint,
    controller: &SigningKey,
    owner_id: OwnerId,
    target: &Target,
    op: Op,
    command_id: CommandId,
    ack: &[CommandId],
    now_ms: impl Fn() -> u64,
) -> (Result<Answer, DialError>, Option<Vec<u8>>) {
    let got = std::sync::Mutex::new(None);
    let r = run_inner(
        endpoint,
        controller,
        owner_id,
        target,
        op,
        command_id,
        ack,
        now_ms,
        None,
        Some(Fetch::Keep(&got)),
        &[],
    )
    .await;
    (r, got.into_inner().ok().flatten())
}

/// The last piece of a download, the count of bytes and their SHA-256, until the result is in.
type Tail = std::sync::Mutex<Option<(Vec<u8>, u64, [u8; 32])>>;

/// What a `file_get` does with the agent's bytes.
#[derive(Clone, Copy)]
enum Fetch<'a> {
    /// Keep them all, at most [`crate::bigfile::TELEGRAM_SEND_MAX`] (for the chat).
    Keep(&'a std::sync::Mutex<Option<Vec<u8>>>),
    /// Pass them on to `sink` as they come, all but the last piece, which waits in `tail` with
    /// the count and SHA-256 until the result says they are right.
    Stream {
        sink: &'a crate::bigfile::Sink,
        size: u64,
        tail: &'a Tail,
    },
}

/// [`run`] for a `file_get` to the phone: the bytes go to `sink` while they come. The last piece
/// goes only when the result's size and SHA-256 match what came and `size` (the listing's);
/// otherwise the sink gets an `Err`, so a broken download never looks complete.
#[allow(clippy::too_many_arguments)]
pub async fn run_stream(
    endpoint: &Endpoint,
    controller: &SigningKey,
    owner_id: OwnerId,
    target: &Target,
    op: Op,
    command_id: CommandId,
    ack: &[CommandId],
    now_ms: impl Fn() -> u64,
    sink: crate::bigfile::Sink,
    size: u64,
) -> Result<Answer, DialError> {
    let tail = std::sync::Mutex::new(None);
    let r = run_inner(
        endpoint,
        controller,
        owner_id,
        target,
        op,
        command_id,
        ack,
        now_ms,
        None,
        Some(Fetch::Stream {
            sink: &sink,
            size,
            tail: &tail,
        }),
        &[],
    )
    .await;
    let came = tail.into_inner().ok().flatten();
    let verdict = match (&r, came) {
        (Ok(a), Some((last, count, sha))) => match &a.result.state {
            devicemesh_protocol::OpState::Completed { output: Some(out) } => {
                let hex: String = sha.iter().map(|b| format!("{b:02x}")).collect();
                if count == size && *out == format!("sent {size} {hex}") {
                    Ok(last)
                } else {
                    Err("the file changed on the way".to_owned())
                }
            }
            devicemesh_protocol::OpState::Failed { reason } => Err(reason.clone()),
            other => Err(format!("{other:?}")),
        },
        (Ok(_), None) => Err("the file did not come from the device".to_owned()),
        (Err(e), _) => Err(e.to_string()),
    };
    let _ = sink.send(verdict).await;
    r
}

/// Copy `path` into `send`; the agent may stop the stream when it refuses the file.
async fn send_file(
    mut send: iroh::endpoint::SendStream,
    path: std::path::PathBuf,
) -> Result<(), String> {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<std::io::Result<Vec<u8>>>(4);
    // The bot's tokio has no file support: a plain thread reads.
    std::thread::Builder::new()
        .name("file read".into())
        .spawn(move || {
            let mut f = match std::fs::File::open(&path) {
                Ok(f) => f,
                Err(e) => {
                    let _ = tx.blocking_send(Err(e));
                    return;
                }
            };
            loop {
                let mut buf = vec![0u8; 64 * 1024];
                match std::io::Read::read(&mut f, &mut buf) {
                    Ok(0) => return,
                    Ok(n) => {
                        buf.truncate(n);
                        if tx.blocking_send(Ok(buf)).is_err() {
                            return;
                        }
                    }
                    Err(e) => {
                        let _ = tx.blocking_send(Err(e));
                        return;
                    }
                }
            }
        })
        .map_err(|e| format!("file read: {e}"))?;
    while let Some(chunk) = rx.recv().await {
        let chunk = chunk.map_err(|e| format!("file read: {e}"))?;
        send.write_all(&chunk)
            .await
            .map_err(|e| format!("file send: {e}"))?;
    }
    send.finish().map_err(|e| format!("file send: {e}"))
}

#[allow(clippy::too_many_arguments)]
async fn run_with(
    endpoint: &Endpoint,
    controller: &SigningKey,
    owner_id: OwnerId,
    target: &Target,
    op: Op,
    command_id: CommandId,
    ack: &[CommandId],
    now_ms: impl Fn() -> u64,
    file: Option<&std::path::Path>,
) -> Result<Answer, DialError> {
    run_inner(
        endpoint,
        controller,
        owner_id,
        target,
        op,
        command_id,
        ack,
        now_ms,
        file,
        None,
        &[],
    )
    .await
}

/// Pass the agent's bytes to `sink`, holding the last piece back (see [`Fetch::Stream`]).
async fn stream_to(
    uni: &mut iroh::endpoint::RecvStream,
    sink: &crate::bigfile::Sink,
    size: u64,
    tail: &Tail,
) -> Result<Vec<u8>, String> {
    use sha2::Digest;
    let mut hash = sha2::Sha256::new();
    let mut count: u64 = 0;
    let mut held: Vec<u8> = Vec::new();
    loop {
        let mut buf = vec![0u8; 64 * 1024];
        let Some(n) = uni.read(&mut buf).await.map_err(|e| e.to_string())? else {
            break;
        };
        buf.truncate(n);
        count += n as u64;
        if count > size {
            return Err("more bytes than the listing said".into());
        }
        hash.update(&buf);
        let ready = std::mem::replace(&mut held, buf);
        if !ready.is_empty() && sink.send(Ok(ready)).await.is_err() {
            return Err("the phone stopped the download".into());
        }
    }
    if let Ok(mut t) = tail.lock() {
        *t = Some((held, count, hash.finalize().into()));
    }
    Ok(Vec::new())
}

/// How long the bot waits for one command's answer.
pub fn time_limit(op: Op) -> Duration {
    match op {
        Op::Update(_) => UPDATE_TIMEOUT,
        // The whole output of a run comes like a file.
        Op::FilePut(_)
        | Op::FileGet(_)
        | Op::FileGetIn(_)
        | Op::FileSendTo(_)
        | Op::ActionOutput(..) => FILE_TIMEOUT,
        // The agent waits up to 75 s for the picture (a question at the device), then sends it.
        Op::Screenshot | Op::ScreenshotOf(_) => SCREENSHOT_TIMEOUT,
        Op::RunAction(_) => ACTION_TIMEOUT,
        // The person at the screen may be asked first.
        Op::FileList | Op::FileListIn(_) => Duration::from_secs(90),
        _ => TIMEOUT,
    }
}

/// `fetch`: for `file_get`, where the bytes from the agent go.
#[allow(clippy::too_many_arguments)]
async fn run_inner(
    endpoint: &Endpoint,
    controller: &SigningKey,
    owner_id: OwnerId,
    target: &Target,
    op: Op,
    command_id: CommandId,
    ack: &[CommandId],
    now_ms: impl Fn() -> u64,
    file: Option<&std::path::Path>,
    fetch: Option<Fetch<'_>>,
    values: &[devicemesh_protocol::ActionValue],
) -> Result<Answer, DialError> {
    let addr = endpoint_addr(target)?;
    let sent = AtomicBool::new(false);
    let limit = time_limit(op);
    let outcome = tokio::time::timeout(limit, async {
        let conn = endpoint
            .connect(addr, ALPN)
            .await
            .map_err(|e| err("connect")(&e))?;
        let mut uni = conn.accept_uni().await.map_err(|e| err("hello")(&e))?;
        let bytes = uni
            .read_to_end(MAX_ENVELOPE_BYTES)
            .await
            .map_err(|e| err("hello")(&e))?;
        let mut hello: Hello = Envelope::from_bytes(&bytes)
            .and_then(|env| env.open_from_device(Kind::Hello, target.device_id, &target.key))
            .map_err(|e| err("hello")(&e))?;
        if !ack.is_empty() {
            let body = Ack {
                target: target.device_id,
                command_ids: ack.to_vec(),
            };
            let env = Envelope::seal(Kind::Ack, &body, controller).map_err(|e| err("sign")(&e))?;
            let (mut send, mut recv) = conn.open_bi().await.map_err(|e| err("ack")(&e))?;
            send.write_all(&env.to_bytes())
                .await
                .map_err(|e| err("ack")(&e))?;
            send.finish().map_err(|e| err("ack")(&e))?;
            recv.read_to_end(0).await.map_err(|e| err("ack")(&e))?;
        }
        let issued_at = now_ms();
        let cmd = Command {
            command_id,
            owner_id,
            target: target.device_id,
            op,
            issued_at,
            expires_at: issued_at + MAX_COMMAND_TTL_MS,
            session_nonce: hello.session_nonce,
            values: values.to_vec(),
        };
        let env = Envelope::seal(Kind::Command, &cmd, controller).map_err(|e| err("sign")(&e))?;
        let (mut send, mut recv) = conn.open_bi().await.map_err(|e| err("send")(&e))?;
        sent.store(true, Ordering::Relaxed);
        send.write_all(&env.to_bytes())
            .await
            .map_err(|e| err("send")(&e))?;
        send.finish().map_err(|e| err("send")(&e))?;
        let read = recv.read_to_end(MAX_ENVELOPE_BYTES);
        let bytes = match (file, fetch) {
            (None, Some(fetch)) => {
                let take = async {
                    let mut uni = conn.accept_uni().await.map_err(|e| e.to_string())?;
                    match fetch {
                        Fetch::Keep(_) => {
                            let max = usize::try_from(crate::bigfile::TELEGRAM_SEND_MAX)
                                .unwrap_or(usize::MAX);
                            uni.read_to_end(max).await.map_err(|e| e.to_string())
                        }
                        Fetch::Stream { sink, size, tail } => {
                            stream_to(&mut uni, sink, size, tail).await
                        }
                    }
                };
                tokio::pin!(read, take);
                let keep = |t: Result<Vec<u8>, String>| match (t, fetch) {
                    (Ok(bytes), Fetch::Keep(slot)) => {
                        if let Ok(mut s) = slot.lock() {
                            *s = Some(bytes);
                        }
                    }
                    (Ok(_), Fetch::Stream { .. }) => {}
                    (Err(e), _) => {
                        devicemesh_store::log_line!("file from {}: {e}", target.device_id);
                    }
                };
                // Both at once: the agent writes the result after the last byte, and the result
                // can come first; a failed copy has its reason there.
                let mut taking = true;
                let r = loop {
                    tokio::select! {
                        r = &mut read => break r,
                        t = &mut take, if taking => {
                            taking = false;
                            keep(t);
                        }
                    }
                };
                let sent = matches!(&r, Ok(b) if !b.is_empty());
                if taking && sent {
                    match tokio::time::timeout(Duration::from_secs(30), &mut take).await {
                        Ok(t) => keep(t),
                        Err(_) => devicemesh_store::log_line!(
                            "file from {}: the stream stopped",
                            target.device_id
                        ),
                    }
                }
                r
            }
            (None, None) => read.await,
            (Some(path), _) => {
                let uni = conn.open_uni().await.map_err(|e| err("file")(&e))?;
                let copy = send_file(uni, path.to_path_buf());
                tokio::pin!(read, copy);
                // A copy error never ends the dial: the agent stops the stream when it refuses
                // the file, and its result says why.
                let mut copying = true;
                loop {
                    tokio::select! {
                        r = &mut read => break r,
                        c = &mut copy, if copying => {
                            copying = false;
                            if let Err(e) = c {
                                devicemesh_store::log_line!("file to {}: {e}", target.device_id);
                            }
                        }
                    }
                }
            }
        }
        .map_err(|e| err("result")(&e))?;
        let result: OpResult = Envelope::from_bytes(&bytes)
            .and_then(|env| env.open_from_device(Kind::Result, target.device_id, &target.key))
            .map_err(|e| err("result")(&e))?;
        let (path, rtt_ms) =
            conn.paths()
                .iter()
                .find(|p| p.is_selected())
                .map_or((Path::Unknown, 0), |p| {
                    let path = match p.remote_addr() {
                        TransportAddr::Ip(a) => Path::Direct(*a),
                        TransportAddr::Relay(_) => Path::Relay,
                        _ => Path::Unknown,
                    };
                    (path, u64::try_from(p.rtt().as_millis()).unwrap_or(u64::MAX))
                });
        conn.close(0u32.into(), b"done");
        if result.command_id != command_id || result.op != op {
            return Err("result: answers another command".to_owned());
        }
        let mut unacked = std::mem::take(&mut hello.unacked);
        unacked.retain(|r| r.device_id == target.device_id);
        Ok(Answer {
            result,
            unacked,
            seq: hello.seq,
            agent_version: hello.agent_version,
            display: hello.display,
            relay_url: hello.relay_url,
            nics: hello.nics,
            path,
            rtt_ms,
        })
    })
    .await;
    let text = match outcome {
        Ok(Ok(answer)) => return Ok(answer),
        Ok(Err(text)) => text,
        Err(_) => format!("no answer in {} s", limit.as_secs()),
    };
    Err(if sent.load(Ordering::Relaxed) {
        DialError::NoResult(text)
    } else {
        DialError::Unreachable(text)
    })
}
