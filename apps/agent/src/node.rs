//! iroh listener of the agent (ADR 0003, ADR 0006). Relay off, no address lookup.
//! Only the pinned controller key may connect. One signed message per QUIC stream.

use crate::{
    AGENT_VERSION, AgentError, Config, OutboxItem, Paths, Rotating, Secret, load_secret, ops,
    power, queue, stun,
};
use devicemesh_protocol::{
    ALPN, Ack, Addresses, Command, CommandId, ControllerKeyChange, DeviceId, Envelope, Event,
    EventData, EventId, Hello, KeyRotation, Kind, MAX_ENVELOPE_BYTES, Op, OpResult, OpState,
    OwnerId, RECOVERED_AGENT_CRASH, RECOVERED_NETWORK_OUTAGE, SECURITY_STATE_RESET, SigningKey,
    VerifyingKey, bytes_to_text, check_command, fingerprint, generate_signing_key, key_from_text,
    key_to_text, next_seq, random_bytes, secret_key_from_text,
};
use devicemesh_store::{Journal, Loaded, StoreError, load_json, save_json, write_atomic};
use iroh::endpoint::{BindOpts, Connection, IncomingAddr, presets};
use iroh::{Endpoint, RelayMap, RelayMode, RelayUrl, SecretKey, Watcher};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::Notify;

/// Default UDP port of the agent endpoint. Fixed, so the address in an email stays valid.
pub const DEFAULT_PORT: u16 = 47100;

/// Connections in handshake or open at one time. The controller needs one.
pub const MAX_CONNECTIONS: usize = 8;

/// Slots that one source can hold, so a single address cannot take them all (T10).
pub const MAX_PER_SOURCE: usize = 4;

/// Unacknowledged results in one `Hello`, newest first, so the envelope stays small.
const MAX_UNACKED: usize = 20;

/// `state.json` of the agent (ADR 0008). Lost state is safe: `seq` follows the clock.
#[derive(Default, Serialize, Deserialize)]
pub struct State {
    pub last_seq: u64,
    /// Endpoint addresses in the last queued `BOOT` or `IP_CHANGED` event.
    pub sent_addrs: Vec<SocketAddr>,
    /// Public IPv4 in the last queued `BOOT` or `IP_CHANGED` event.
    #[serde(default)]
    pub sent_public_ipv4: Option<Ipv4Addr>,
    /// Boot marker at the last start: a different one means the device booted.
    pub boot_id: Option<String>,
    /// Set at start, cleared by a clean stop. Still set at the next start on the same boot: the agent crashed.
    #[serde(default)]
    pub running: bool,
}

/// One line of `ops.jsonl`. `Accepted` is on disk before the operation runs.
#[derive(Serialize, Deserialize)]
#[serde(tag = "rec", rename_all = "snake_case")]
enum OpRecord {
    Accepted {
        command: Box<Command>,
        at: u64,
    },
    /// On disk before a power operation goes to the OS (ADR 0006). `result` is the `executing` answer.
    Executing {
        result: Box<OpResult>,
        boot_before: String,
        deadline: u64,
    },
    Done {
        result: Box<OpResult>,
    },
    /// The controller stored these results: they leave `Hello.unacked`.
    Acked {
        command_ids: Vec<CommandId>,
    },
    /// First record after a rotation (ADR 0008): the commands of the last 7 days and the unacked results.
    Snapshot {
        known: Vec<(CommandId, Option<OpResult>)>,
        unacked: Vec<CommandId>,
    },
}

/// A command ID older than this cannot come again: commands expire after 60 s (ADR 0006).
const KEEP_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// Bind the endpoint on `port` (IPv4 required, IPv6 if the host has it). Port 0 picks a free port.
/// `relay`: the owner's opt-in relay (ADR 0003 point 4). None: relay off.
pub async fn bind(
    key: &SigningKey,
    port: u16,
    relay: Option<&RelayUrl>,
) -> Result<Endpoint, AgentError> {
    let net = |e: &dyn std::fmt::Display| AgentError::Net(e.to_string());
    Endpoint::builder(presets::Minimal)
        .relay_mode(relay_mode(relay))
        .secret_key(SecretKey::from_bytes(&key.to_bytes()))
        .alpns(vec![ALPN.to_vec()])
        .bind_addr((Ipv4Addr::UNSPECIFIED, port))
        .map_err(|e| net(&e))?
        .bind_addr_with_opts(
            (Ipv6Addr::UNSPECIFIED, port),
            BindOpts::default().set_is_required(false),
        )
        .map_err(|e| net(&e))?
        .bind()
        .await
        .map_err(|e| net(&e))
}

/// One relay the owner chose, or none (ADR 0003 point 4).
pub fn relay_mode(relay: Option<&RelayUrl>) -> RelayMode {
    relay.map_or(RelayMode::Disabled, |url| {
        RelayMode::Custom(RelayMap::from(url.clone()))
    })
}

/// The address set for an event: endpoint addresses without loopback, and the port.
pub fn addresses(endpoint: &Endpoint, now_ms: u64) -> (Addresses, Vec<SocketAddr>) {
    let mut addrs: Vec<SocketAddr> = endpoint
        .addr()
        .ip_addrs()
        .copied()
        .filter(|a| !a.ip().is_loopback())
        .collect();
    addrs.sort_unstable();
    addrs.dedup();
    let port = endpoint
        .bound_sockets()
        .iter()
        .find(|s| s.is_ipv4())
        .map(SocketAddr::port);
    let public_ipv6 = addrs.iter().find_map(|a| match a.ip() {
        // Global unicast 2000::/3 (RFC 4291).
        IpAddr::V6(ip) if ip.segments()[0] & 0xe000 == 0x2000 => Some(ip),
        _ => None,
    });
    let (vpn, local) = split_vpn(&addrs, &vpn_ips());
    let found = Addresses {
        public_ipv4: None,
        public_ipv6,
        local,
        vpn,
        port,
        discovered_at: now_ms,
    };
    (found, addrs)
}

/// True when a label of an interface (name, Windows friendly name or description) marks a VPN.
/// The address range alone never does: carrier-grade NAT uses `100.64.0.0/10` too (docs/NETWORKING.md).
pub fn is_vpn_interface(labels: &[&str]) -> bool {
    labels.iter().any(|label| {
        let l = label.to_ascii_lowercase();
        let zerotier_linux =
            l.len() > 2 && l.starts_with("zt") && l[2..].chars().all(|c| c.is_ascii_alphanumeric());
        ["tun", "utun", "wg", "tailscale"]
            .iter()
            .any(|p| l.starts_with(p))
            || ["wireguard", "tailscale", "zerotier", "wintun"]
                .iter()
                .any(|w| l.contains(w))
            || zerotier_linux
    })
}

/// The addresses of the host interfaces that `is_vpn_interface` marks.
fn vpn_ips() -> HashSet<IpAddr> {
    netdev::get_interfaces()
        .into_iter()
        .filter(|i| {
            let mut labels = vec![i.name.as_str()];
            labels.extend(i.friendly_name.as_deref());
            labels.extend(i.description.as_deref());
            is_vpn_interface(&labels)
        })
        .flat_map(|i| {
            let v4 = i.ipv4.iter().map(|n| IpAddr::V4(n.addr()));
            let v6 = i.ipv6.iter().map(|n| IpAddr::V6(n.addr()));
            v4.chain(v6).collect::<Vec<_>>()
        })
        .collect()
}

/// Split endpoint addresses into (VPN, local). An address is VPN only if a VPN interface holds it.
fn split_vpn(addrs: &[SocketAddr], vpn_ips: &HashSet<IpAddr>) -> (Vec<IpAddr>, Vec<IpAddr>) {
    addrs
        .iter()
        .map(SocketAddr::ip)
        .partition(|ip| vpn_ips.contains(ip))
}

/// An address set must stay the same this long before it goes out in `IP_CHANGED` (docs/NETWORKING.md).
pub const ADDR_QUIET: Duration = Duration::from_secs(60);

/// Wait for a change, then until no change came for `quiet`. False when the source is gone.
pub async fn settle<W: Watcher>(watcher: &mut W, quiet: Duration) -> bool {
    if watcher.updated().await.is_err() {
        return false;
    }
    loop {
        match tokio::time::timeout(quiet, watcher.updated()).await {
            Err(_) => return true,
            Ok(Err(_)) => return false,
            Ok(Ok(_)) => {}
        }
    }
}

/// The public IPv4 is asked again this often: a NAT address can change without a local change.
pub const PUBLIC_IPV4_EVERY: Duration = Duration::from_secs(30 * 60);
/// While no STUN server answers, the agent asks this often, so a recovery is seen soon.
pub const PUBLIC_IPV4_RETRY: Duration = Duration::from_secs(60);
/// An outage at least this long gives `RECOVERED` when the network returns (docs/ARCHITECTURE.md).
pub const OUTAGE_MIN: Duration = Duration::from_secs(30 * 60);

/// Everything one agent process shares between connections.
pub struct Agent {
    paths: Paths,
    device_id: DeviceId,
    owner_id: OwnerId,
    alias: String,
    stun_servers: Vec<String>,
    /// The OS call for restart and shutdown. Tests replace it.
    pub power: fn(Op) -> Result<(), String>,
    /// Time the OS gets before the agent reports `not_executed`.
    pub power_window_ms: u64,
    inner: Mutex<Inner>,
    /// A key rotation sent its result: [`serve_keys`] binds the endpoint again (ADR 0019).
    rotated: Notify,
}

struct Inner {
    /// The pinned controller key. A `ControllerKey` message replaces it (ADR 0019).
    controller: VerifyingKey,
    /// The device key. A rotation replaces it after the result went out.
    key: SigningKey,
    /// The new key of a rotation whose result is still on the way. A second rotation waits for it.
    next_key: Option<SigningKey>,
    state: State,
    ops: Journal,
    /// Commands seen in the journal, with the result if one was written.
    known: HashMap<CommandId, Option<OpResult>>,
    /// Final results of power operations that the controller did not acknowledge (ADR 0006).
    unacked: HashMap<CommandId, OpResult>,
    /// Power results decided at this start. They go into the first start event.
    recovered: Vec<OpResult>,
    /// Last STUN answer. A failed ask keeps it, so a short STUN outage does not erase it at the bot.
    public_ipv4: Option<Ipv4Addr>,
    /// Time of the first failed STUN ask after the last answer.
    offline_since: Option<u64>,
    /// Length of an outage of at least `OUTAGE_MIN` that ended and is not yet in an event.
    outage_ms: Option<u64>,
    /// `state.json` and its backup were both damaged at this start: the owner gets a `SECURITY` event.
    state_reset: bool,
}

impl Agent {
    pub fn open(paths: &Paths, secret: &Secret, config: &Config) -> Result<Self, AgentError> {
        let (state, state_reset) = match load_json::<State>(&paths.state())? {
            Loaded::Primary(s) | Loaded::Backup(s) => (s, false),
            Loaded::Missing => (State::default(), false),
            Loaded::Corrupt => (State::default(), true),
        };
        let (ops, records) = Journal::open::<OpRecord>(&paths.ops())?;
        let mut known = HashMap::new();
        let mut unacked = HashMap::new();
        let mut executing = HashMap::new();
        for r in records {
            match r {
                OpRecord::Accepted { command, .. } => {
                    known.entry(command.command_id).or_insert(None);
                }
                OpRecord::Executing {
                    result,
                    boot_before,
                    deadline,
                } => {
                    known.insert(result.command_id, Some((*result).clone()));
                    executing.insert(result.command_id, (*result, boot_before, deadline));
                }
                OpRecord::Done { result } => {
                    if executing.remove(&result.command_id).is_some() {
                        unacked.insert(result.command_id, (*result).clone());
                    }
                    known.insert(result.command_id, Some(*result));
                }
                OpRecord::Acked { command_ids } => {
                    for id in command_ids {
                        unacked.remove(&id);
                    }
                }
                OpRecord::Snapshot {
                    known: k,
                    unacked: u,
                } => {
                    known.extend(k);
                    for id in u {
                        if let Some(Some(r)) = known.get(&id) {
                            unacked.insert(id, r.clone());
                        }
                    }
                }
            }
        }
        let agent = Self {
            paths: Paths::new(paths.dir.clone()),
            device_id: secret.device_id,
            owner_id: config.owner_id,
            alias: config.alias.clone(),
            stun_servers: config.stun_servers.clone(),
            power: power::request,
            power_window_ms: power::WINDOW_MS,
            rotated: Notify::new(),
            inner: Mutex::new(Inner {
                controller: key_from_text(&config.controller_key)?,
                key: secret.signing_key()?,
                next_key: None,
                public_ipv4: state.sent_public_ipv4,
                state,
                ops,
                known,
                unacked,
                recovered: Vec::new(),
                offline_since: None,
                outage_ms: None,
                state_reset,
            }),
        };
        // A power operation still `executing` was cut by a boot or by an agent restart (ADR 0006, step 6).
        let (boot, boot_time) = (power::boot_id(), power::boot_time_ms());
        {
            let mut inner = agent.lock()?;
            for (result, boot_before, deadline) in executing.into_values() {
                let state = power::recover(&boot_before, result.at, deadline, &boot, boot_time);
                let done = agent.finish_power(&mut inner, &result, state)?;
                inner.recovered.push(done);
            }
            if let Some(r) = secret.rotating() {
                agent.finish_rotation(&mut inner, secret, r, crate::now_ms())?;
            }
            rotate_if_full(&mut inner, crate::now_ms())?;
        }
        Ok(agent)
    }

    /// The current device key.
    pub fn key(&self) -> Result<SigningKey, AgentError> {
        Ok(self.lock()?.key.clone())
    }

    /// Wait until a key rotation sent its result. The endpoint must then use [`Agent::key`].
    pub async fn rotated(&self) {
        self.rotated.notified().await;
    }

    /// Replace the device key (ADR 0019). The new key is on disk before the `KEY_ROTATED` event,
    /// and the event before the journal record, so a crash at any point is finished by the next start.
    fn rotate(
        &self,
        inner: &mut Inner,
        command_id: CommandId,
        now_ms: u64,
    ) -> Result<OpState, AgentError> {
        if inner.next_key.is_some() {
            return Ok(OpState::Failed {
                reason: "another key rotation is still sending its result".into(),
            });
        }
        let secret = load_secret(&self.paths)?;
        let old = inner.key.clone();
        let new = generate_signing_key()?;
        let rotating = Rotating {
            old_key: devicemesh_protocol::secret_key_to_text(&old),
            rotation: KeyRotation::new(self.device_id, command_id, &old.verifying_key(), &new),
        };
        let secret = secret.with_key(&new, Some(rotating.clone()));
        save_json(&self.paths.secret(), &secret)?;
        let state = self.finish_rotation(inner, &secret, &rotating, now_ms)?;
        inner.next_key = Some(new);
        Ok(state)
    }

    /// Queue `KEY_ROTATED` signed by the old key, journal the result, then clear the mark in the
    /// secret file. A journal that already has the result means the event is queued too.
    fn finish_rotation(
        &self,
        inner: &mut Inner,
        secret: &Secret,
        r: &Rotating,
        now_ms: u64,
    ) -> Result<OpState, AgentError> {
        let id = r.rotation.command_id;
        let state = OpState::KeyRotated {
            rotation: r.rotation.clone(),
        };
        if !matches!(inner.known.get(&id), Some(Some(_))) {
            let data = EventData::KeyRotated {
                rotation: r.rotation.clone(),
            };
            self.queue_signed(inner, data, now_ms, &secret_key_from_text(&r.old_key)?)?;
            let result = self.result(inner, id, Op::RotateKey, state.clone())?;
            inner.ops.append(&OpRecord::Done {
                result: Box::new(result.clone()),
            })?;
            inner.known.insert(id, Some(result));
        }
        save_json(
            &self.paths.secret(),
            &secret.with_key(&secret.signing_key()?, None),
        )?;
        Ok(state)
    }

    /// The rotation result went out (or its connection broke): use the new key from now on.
    /// The pinned controller key.
    pub fn controller(&self) -> Result<VerifyingKey, AgentError> {
        Ok(self.lock()?.controller)
    }

    /// The controller moves this device to a new controller key (ADR 0019). The old key signed
    /// the message and the new key signed the proof. `config.toml` gets the new key in one
    /// atomic write before the agent uses it; only the key text changes in the file.
    fn controller_change(&self, env: &Envelope) -> Result<(), AgentError> {
        let mut inner = self.lock()?;
        let old = inner.controller;
        let change: ControllerKeyChange = env.open(Kind::ControllerKey, &old)?;
        let new = change.verify(self.device_id, &old)?;
        let path = self.paths.config();
        let text = std::fs::read_to_string(&path).map_err(StoreError::Io)?;
        let (old_text, new_text) = (key_to_text(&old), key_to_text(&new));
        if text.matches(old_text.as_str()).count() != 1 {
            return Err(AgentError::Usage(format!(
                "{} does not hold the controller key once",
                path.display()
            )));
        }
        let changed = text.replace(&old_text, &new_text);
        let config: Config =
            toml::from_str(&changed).map_err(|e| AgentError::Usage(e.to_string()))?;
        if config.controller_key != new_text {
            return Err(AgentError::Usage(format!(
                "{}: the controller key did not change",
                path.display()
            )));
        }
        write_atomic(&path, changed.as_bytes())?;
        inner.controller = new;
        devicemesh_store::log_line!("New controller key: {}", fingerprint(&new));
        Ok(())
    }

    fn switch_key(&self) -> Result<(), AgentError> {
        let mut inner = self.lock()?;
        if let Some(key) = inner.next_key.take() {
            inner.key = key;
            self.rotated.notify_one();
        }
        Ok(())
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Inner>, AgentError> {
        self.inner
            .lock()
            .map_err(|_| AgentError::Usage("agent state lock poisoned".into()))
    }

    /// Next `seq`, saved before it is used.
    fn next_seq(&self, inner: &mut Inner, now_ms: u64) -> Result<u64, AgentError> {
        let seq = next_seq(inner.state.last_seq, now_ms);
        inner.state.last_seq = seq;
        save_json(&self.paths.state(), &inner.state)?;
        Ok(seq)
    }

    /// Queue the start events: `BOOT` after a boot, with the power results decided at this start;
    /// else `RECOVERED` after a crash on the same boot; else `OPERATION_RESULT` for those results;
    /// then `IP_CHANGED` if the addresses changed.
    pub fn queue_start(
        &self,
        endpoint: &Endpoint,
        now_ms: u64,
    ) -> Result<Vec<&'static str>, AgentError> {
        let boot = power::boot_id();
        let (mut found, addrs) = addresses(endpoint, now_ms);
        let mut inner = self.lock()?;
        found.public_ipv4 = inner.public_ipv4;
        let recovered = std::mem::take(&mut inner.recovered);
        let booted = inner
            .state
            .boot_id
            .as_deref()
            .is_none_or(|b| power::same_boot(b, &boot) == Some(false));
        let mut queued = Vec::new();
        if booted || inner.state.running {
            let data = if booted {
                EventData::Boot {
                    boot_time: power::boot_time_ms().unwrap_or(0),
                    addresses: found.clone(),
                    recovered,
                }
            } else {
                // The time of the crash is not known, so no outage length.
                EventData::Recovered {
                    reason: RECOVERED_AGENT_CRASH.into(),
                    outage_ms: 0,
                    addresses: found.clone(),
                    recovered,
                }
            };
            queued.push(self.queue_event(&mut inner, data, now_ms)?);
            inner.state.sent_addrs = addrs.clone();
            inner.state.sent_public_ipv4 = inner.public_ipv4;
        } else if !recovered.is_empty() {
            let data = EventData::OperationResult { results: recovered };
            queued.push(self.queue_event(&mut inner, data, now_ms)?);
        }
        if self.queue_ip_changed(&mut inner, found, addrs, now_ms)? {
            queued.push("IP_CHANGED");
        }
        if std::mem::take(&mut inner.state_reset) {
            let data = EventData::Security {
                kind: SECURITY_STATE_RESET.into(),
                count: 1,
            };
            queued.push(self.queue_event(&mut inner, data, now_ms)?);
        }
        inner.state.boot_id = Some(boot);
        inner.state.running = true;
        save_json(&self.paths.state(), &inner.state)?;
        Ok(queued)
    }

    /// A clean stop: the next start on this boot sends no `RECOVERED`.
    pub fn stopped(&self) -> Result<(), AgentError> {
        let mut inner = self.lock()?;
        inner.state.running = false;
        save_json(&self.paths.state(), &inner.state)?;
        Ok(())
    }

    /// Queue `IP_CHANGED` if the endpoint addresses or the public IPv4 differ from the last sent set.
    pub fn queue_addr_change(&self, endpoint: &Endpoint, now_ms: u64) -> Result<bool, AgentError> {
        let (found, addrs) = addresses(endpoint, now_ms);
        let mut inner = self.lock()?;
        self.queue_ip_changed(&mut inner, found, addrs, now_ms)
    }

    /// Ask the STUN servers for the public IPv4 (docs/NETWORKING.md). The caller then queues the change.
    /// No public IPv4 from any server counts as a network outage, from the first failed ask.
    pub async fn refresh_public_ipv4(&self, now_ms: u64) -> Result<Ipv4Addr, AgentError> {
        let servers = self.stun_servers.clone();
        if servers.is_empty() {
            return Err(AgentError::Net(
                "public IPv4 unknown: no STUN servers".into(),
            ));
        }
        let answer = tokio::task::spawn_blocking(move || {
            stun::public_ipv4(&servers, stun::TIMEOUT).map(|(ip, _)| ip)
        })
        .await
        .map_err(|e| AgentError::Net(e.to_string()))?;
        let mut inner = self.lock()?;
        match answer {
            Ok(ip) => {
                inner.public_ipv4 = Some(ip);
                if let Some(since) = inner.offline_since.take() {
                    let length = now_ms.saturating_sub(since);
                    if length >= OUTAGE_MIN.as_millis() as u64 {
                        inner.outage_ms = Some(length);
                    }
                }
                Ok(ip)
            }
            Err(errors) => {
                inner.offline_since.get_or_insert(now_ms);
                Err(AgentError::Net(format!(
                    "public IPv4 unknown: {}",
                    errors.join("; ")
                )))
            }
        }
    }

    /// When to ask STUN again: soon while it fails, else after `PUBLIC_IPV4_EVERY`.
    pub fn next_public_ipv4_ask(&self) -> Duration {
        match self.lock() {
            Ok(inner) if inner.offline_since.is_some() => PUBLIC_IPV4_RETRY,
            _ => PUBLIC_IPV4_EVERY,
        }
    }

    fn queue_ip_changed(
        &self,
        inner: &mut Inner,
        mut found: Addresses,
        addrs: Vec<SocketAddr>,
        now_ms: u64,
    ) -> Result<bool, AgentError> {
        found.public_ipv4 = inner.public_ipv4;
        if addrs.is_empty()
            || (inner.outage_ms.is_none()
                && addrs == inner.state.sent_addrs
                && found.public_ipv4 == inner.state.sent_public_ipv4)
        {
            return Ok(false);
        }
        let data = match inner.outage_ms {
            Some(outage_ms) => EventData::Recovered {
                reason: RECOVERED_NETWORK_OUTAGE.into(),
                outage_ms,
                addresses: found,
                recovered: Vec::new(),
            },
            None => EventData::IpChanged { addresses: found },
        };
        self.queue_event(inner, data, now_ms)?;
        inner.outage_ms = None;
        inner.state.sent_addrs = addrs;
        inner.state.sent_public_ipv4 = inner.public_ipv4;
        save_json(&self.paths.state(), &inner.state)?;
        Ok(true)
    }

    fn queue_event(
        &self,
        inner: &mut Inner,
        data: EventData,
        now_ms: u64,
    ) -> Result<&'static str, AgentError> {
        let key = inner.key.clone();
        self.queue_signed(inner, data, now_ms, &key)
    }

    fn queue_signed(
        &self,
        inner: &mut Inner,
        data: EventData,
        now_ms: u64,
        key: &SigningKey,
    ) -> Result<&'static str, AgentError> {
        let event = Event {
            owner_id: self.owner_id,
            device_id: self.device_id,
            event_id: EventId::new(),
            seq: self.next_seq(inner, now_ms)?,
            boot_id: power::boot_id(),
            created_at: now_ms,
            agent_version: AGENT_VERSION.into(),
            data,
        };
        queue(
            &self.paths,
            OutboxItem {
                id: event.event_id,
                queued_at: now_ms,
                event_type: event.data.type_name().into(),
                device_id: self.device_id,
                envelope: Envelope::seal(Kind::Event, &event, key)?,
            },
        )?;
        Ok(event.data.type_name())
    }

    /// Serve one connection until the controller closes it.
    pub async fn session(
        self: &Arc<Self>,
        conn: Connection,
        endpoint: &Endpoint,
    ) -> Result<(), AgentError> {
        let net = |e: &dyn std::fmt::Display| AgentError::Net(e.to_string());
        if conn.remote_id().as_bytes() != self.controller()?.as_bytes() {
            conn.close(1u32.into(), b"not the controller");
            return Err(AgentError::Net(
                "connection from a key that is not the controller".into(),
            ));
        }
        let nonce = bytes_to_text(&random_bytes::<16>()?);
        let (hello, key) = {
            let mut inner = self.lock()?;
            let hello = Hello {
                device_id: self.device_id,
                seq: self.next_seq(&mut inner, crate::now_ms())?,
                boot_id: power::boot_id(),
                agent_version: AGENT_VERSION.into(),
                session_nonce: nonce.clone(),
                unacked: {
                    let mut list: Vec<OpResult> = inner.unacked.values().cloned().collect();
                    list.sort_unstable_by_key(|r| std::cmp::Reverse(r.at));
                    list.truncate(MAX_UNACKED);
                    list
                },
            };
            (hello, inner.key.clone())
        };
        let mut uni = conn.open_uni().await.map_err(|e| net(&e))?;
        uni.write_all(&Envelope::seal(Kind::Hello, &hello, &key)?.to_bytes())
            .await
            .map_err(|e| net(&e))?;
        uni.finish().map_err(|e| net(&e))?;
        // The controller closes the connection when it is done; that ends the loop.
        while let Ok((mut send, mut recv)) = conn.accept_bi().await {
            let bytes = recv
                .read_to_end(MAX_ENVELOPE_BYTES)
                .await
                .map_err(|e| net(&e))?;
            let env = Envelope::from_bytes(&bytes)?;
            if env.kind == Kind::Ack {
                self.ack(&env)?;
                send.finish().map_err(|e| net(&e))?;
                continue;
            }
            if env.kind == Kind::ControllerKey {
                // From now on only the new key may connect; the bot closes this connection.
                self.controller_change(&env)?;
                send.finish().map_err(|e| net(&e))?;
                let _ = tokio::time::timeout(Duration::from_secs(5), send.stopped()).await;
                continue;
            }
            let (result, after) = self.command(&env, &nonce, endpoint).await?;
            // Sealed with the key of this connection: after a rotation, the old one (ADR 0019).
            let sent = async {
                let env = Envelope::seal(Kind::Result, &result, &key)?;
                send.write_all(&env.to_bytes()).await.map_err(|e| net(&e))?;
                send.finish().map_err(|e| net(&e))?;
                // The answer must reach the controller before the OS stops the network or the endpoint closes.
                if after != After::Nothing {
                    let _ = tokio::time::timeout(Duration::from_secs(5), send.stopped()).await;
                }
                Ok::<(), AgentError>(())
            }
            .await;
            match after {
                // The new key is on disk: switch even if the answer was lost; the email carries it.
                After::Switch => self.switch_key()?,
                After::Power if sent.is_ok() => self.start_power(result),
                After::Power | After::Nothing => {}
            }
            sent?;
        }
        Ok(())
    }

    /// Call the OS in the background. If the agent still runs at the deadline, the OS did not act.
    fn start_power(self: &Arc<Self>, executing: OpResult) {
        let agent = self.clone();
        tokio::spawn(async move {
            let (power, op) = (agent.power, executing.op);
            let asked = tokio::task::spawn_blocking(move || power(op))
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
            let state = match asked {
                Err(reason) => OpState::Failed { reason },
                Ok(()) => {
                    tokio::time::sleep(Duration::from_millis(agent.power_window_ms)).await;
                    OpState::Failed {
                        reason: "not_executed: the OS did not act before the deadline".into(),
                    }
                }
            };
            let done = agent.lock().and_then(|mut inner| {
                let open = matches!(
                    inner.known.get(&executing.command_id),
                    Some(Some(r)) if r.state == OpState::Executing
                );
                if open {
                    agent.finish_power(&mut inner, &executing, state)?;
                }
                Ok(())
            });
            if let Err(e) = done {
                devicemesh_store::log_line!("power result not written: {e}");
            }
        });
    }

    /// Final result of a power operation. It waits in `Hello.unacked` until the controller acknowledges it.
    fn finish_power(
        &self,
        inner: &mut Inner,
        executing: &OpResult,
        state: OpState,
    ) -> Result<OpResult, AgentError> {
        let result = self.result(inner, executing.command_id, executing.op, state)?;
        inner.ops.append(&OpRecord::Done {
            result: Box::new(result.clone()),
        })?;
        inner.known.insert(result.command_id, Some(result.clone()));
        inner.unacked.insert(result.command_id, result.clone());
        Ok(result)
    }

    /// The controller stored these results. A copied `Ack` only removes results it already has.
    fn ack(&self, env: &Envelope) -> Result<(), AgentError> {
        let ack: Ack = env.open(Kind::Ack, &self.controller()?)?;
        if ack.target != self.device_id {
            return Err(AgentError::Net("acknowledgement for another device".into()));
        }
        let mut inner = self.lock()?;
        let ids: Vec<CommandId> = ack
            .command_ids
            .into_iter()
            .filter(|id| inner.unacked.contains_key(id))
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        inner.ops.append(&OpRecord::Acked {
            command_ids: ids.clone(),
        })?;
        for id in ids {
            inner.unacked.remove(&id);
        }
        Ok(())
    }

    /// Verify, journal, run and journal one command (ADR 0006, "Command flow").
    /// A message that does not verify as a controller command has no command ID to answer: the connection ends.
    async fn command(
        &self,
        env: &Envelope,
        nonce: &str,
        endpoint: &Endpoint,
    ) -> Result<(OpResult, After), AgentError> {
        let cmd: Command = env.open(Kind::Command, &self.controller()?)?;
        let now = crate::now_ms();
        let checked = check_command(&cmd, self.device_id, self.owner_id, nonce, now);
        {
            let mut inner = self.lock()?;
            rotate_if_full(&mut inner, now)?;
            if checked.is_ok()
                && let Some(known) = inner.known.get(&cmd.command_id)
            {
                // A command accepted before but without a stored result was cut by a crash.
                let state = known
                    .as_ref()
                    .map_or(OpState::Uncertain, |r| r.state.clone());
                return Ok((
                    self.result(&mut inner, cmd.command_id, cmd.op, state)?,
                    After::Nothing,
                ));
            }
            if let Err(reason) = checked {
                // Journaled for the audit, not marked known: the ID may still come with a valid nonce.
                let state = OpState::Rejected { reason };
                let result = self.result(&mut inner, cmd.command_id, cmd.op, state)?;
                inner.ops.append(&OpRecord::Done {
                    result: Box::new(result.clone()),
                })?;
                return Ok((result, After::Nothing));
            }
            inner.ops.append(&OpRecord::Accepted {
                command: Box::new(cmd.clone()),
                at: now,
            })?;
            inner.known.insert(cmd.command_id, None);
            if cmd.op.is_power() {
                let result = self.result(&mut inner, cmd.command_id, cmd.op, OpState::Executing)?;
                inner.ops.append(&OpRecord::Executing {
                    result: Box::new(result.clone()),
                    boot_before: power::boot_id(),
                    deadline: result.at.saturating_add(self.power_window_ms),
                })?;
                inner.known.insert(cmd.command_id, Some(result.clone()));
                return Ok((result, After::Power));
            }
            if cmd.op == Op::RotateKey {
                let state = self.rotate(&mut inner, cmd.command_id, now)?;
                let switch = matches!(state, OpState::KeyRotated { .. });
                let result = match inner.known.get(&cmd.command_id) {
                    // Journaled by `finish_rotation`.
                    Some(Some(r)) if switch => r.clone(),
                    _ => {
                        let r = self.result(&mut inner, cmd.command_id, cmd.op, state)?;
                        inner.ops.append(&OpRecord::Done {
                            result: Box::new(r.clone()),
                        })?;
                        inner.known.insert(cmd.command_id, Some(r.clone()));
                        r
                    }
                };
                let after = if switch {
                    After::Switch
                } else {
                    After::Nothing
                };
                return Ok((result, after));
            }
        }
        let state = match cmd.op {
            Op::Status => ops::status(&self.alias, endpoint),
            Op::Uptime => ops::uptime(),
            Op::NetDiag => ops::net_diag(endpoint),
            Op::PublicIp => {
                let servers = self.stun_servers.clone();
                let ipv6 = addresses(endpoint, now).0.public_ipv6;
                tokio::task::spawn_blocking(move || ops::public_ip(&servers, ipv6))
                    .await
                    .unwrap_or_else(|e| OpState::Failed {
                        reason: e.to_string(),
                    })
            }
            // Answered above; never runs here.
            Op::Restart | Op::Shutdown | Op::RotateKey => OpState::Failed {
                reason: "operation outside its own path".into(),
            },
        };
        let mut inner = self.lock()?;
        let result = self.result(&mut inner, cmd.command_id, cmd.op, state)?;
        inner.ops.append(&OpRecord::Done {
            result: Box::new(result.clone()),
        })?;
        inner.known.insert(cmd.command_id, Some(result.clone()));
        Ok((result, After::Nothing))
    }

    fn result(
        &self,
        inner: &mut Inner,
        command_id: CommandId,
        op: Op,
        state: OpState,
    ) -> Result<OpResult, AgentError> {
        let at = crate::now_ms();
        Ok(OpResult {
            command_id,
            device_id: self.device_id,
            op,
            seq: self.next_seq(inner, at)?,
            state,
            at,
        })
    }
}

/// What the connection does after it sent a result.
#[derive(Clone, Copy, PartialEq, Eq)]
enum After {
    Nothing,
    /// A power operation is journaled as `executing` and goes to the OS.
    Power,
    /// A key rotation: switch to the new key, then [`serve_keys`] binds again.
    Switch,
}

/// Rotate `ops.jsonl` at 1 MiB (ADR 0008). Not while a power operation waits for the OS:
/// only its `Executing` record holds the boot marker that decides its result.
fn rotate_if_full(inner: &mut Inner, now_ms: u64) -> Result<(), AgentError> {
    let waiting = |r: &Option<OpResult>| matches!(r, Some(r) if r.state == OpState::Executing);
    if !inner.ops.is_full()? || inner.known.values().any(waiting) {
        return Ok(());
    }
    let since = now_ms.saturating_sub(KEEP_MS);
    let unacked = &inner.unacked;
    // A command without a result has no time here; it is kept, so a retry never runs it twice.
    inner
        .known
        .retain(|id, r| r.as_ref().is_none_or(|r| r.at >= since) || unacked.contains_key(id));
    let snapshot = OpRecord::Snapshot {
        known: inner.known.iter().map(|(id, r)| (*id, r.clone())).collect(),
        unacked: inner.unacked.keys().copied().collect(),
    };
    inner.ops.rotate(&[snapshot])?;
    Ok(())
}

/// Where a connection comes from: the IP address, or the peer key that a relay saw.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Source {
    Ip(IpAddr),
    Relay(iroh::EndpointId),
    Other,
}

impl From<IncomingAddr> for Source {
    fn from(addr: IncomingAddr) -> Self {
        match addr {
            IncomingAddr::Ip(a) => Self::Ip(a.ip()),
            IncomingAddr::Relay { endpoint_id, .. } => Self::Relay(endpoint_id),
            _ => Self::Other,
        }
    }
}

/// Connection slots: [`MAX_CONNECTIONS`] in all, [`MAX_PER_SOURCE`] for one source.
pub struct Slots<K>(Arc<Mutex<(usize, HashMap<K, usize>)>>);

/// A held slot. Dropping it frees the slot.
pub struct Slot<K: Hash + Eq> {
    slots: Arc<Mutex<(usize, HashMap<K, usize>)>>,
    key: K,
}

impl<K: Hash + Eq + Clone> Slots<K> {
    pub fn new() -> Self {
        Self(Arc::new(Mutex::new((0, HashMap::new()))))
    }

    pub fn take(&self, key: K) -> Option<Slot<K>> {
        let mut guard = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let (total, by_source) = &mut *guard;
        let held = by_source.get(&key).copied().unwrap_or(0);
        if *total >= MAX_CONNECTIONS || held >= MAX_PER_SOURCE {
            return None;
        }
        *total += 1;
        by_source.insert(key.clone(), held + 1);
        Some(Slot {
            slots: self.0.clone(),
            key,
        })
    }
}

impl<K: Hash + Eq + Clone> Default for Slots<K> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: Hash + Eq> Drop for Slot<K> {
    fn drop(&mut self) {
        let mut guard = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        let (total, by_source) = &mut *guard;
        *total -= 1;
        if let Some(held) = by_source.get_mut(&self.key) {
            *held -= 1;
            if *held == 0 {
                by_source.remove(&self.key);
            }
        }
    }
}

/// Accept connections until the endpoint closes. Each connection gets its own task.
pub async fn serve(agent: Arc<Agent>, endpoint: Endpoint) {
    // A flood of handshakes from any key costs CPU before the controller check; more are refused (T10, T17).
    let slots = Slots::<Source>::new();
    while let Some(incoming) = endpoint.accept().await {
        let Some(slot) = slots.take(incoming.remote_addr().into()) else {
            incoming.refuse();
            continue;
        };
        let agent = agent.clone();
        let endpoint = endpoint.clone();
        tokio::spawn(async move {
            let outcome = match incoming.await {
                Ok(conn) => agent.session(conn, &endpoint).await,
                Err(e) => Err(AgentError::Net(e.to_string())),
            };
            if let Err(e) = outcome {
                devicemesh_store::log_line!("connection: {e}");
            }
            drop(slot);
        });
    }
}

/// Bind with a new key on `port`. A session still running on the old endpoint holds its port for
/// a moment, so try for a few seconds; then take any free port, which the next address event names.
async fn rebind(
    key: &SigningKey,
    port: u16,
    relay: Option<&RelayUrl>,
) -> Result<Endpoint, AgentError> {
    for _ in 0..30 {
        match bind(key, port, relay).await {
            Ok(endpoint) => return Ok(endpoint),
            Err(_) if port != 0 => tokio::time::sleep(Duration::from_millis(100)).await,
            Err(e) => return Err(e),
        }
    }
    devicemesh_store::log_line!("Port {port} is still in use: listening on a new port");
    bind(key, 0, relay).await
}

/// [`serve`], and after each key rotation close the endpoint and bind a new one with the new key
/// on the same port (ADR 0019). `bound` gets each new endpoint. Ends when an endpoint closes otherwise.
pub async fn serve_keys(
    agent: Arc<Agent>,
    mut endpoint: Endpoint,
    relay: Option<RelayUrl>,
    bound: impl Fn(&Endpoint),
) -> Result<(), AgentError> {
    loop {
        tokio::select! {
            () = serve(agent.clone(), endpoint.clone()) => return Ok(()),
            () = agent.rotated() => {}
        }
        let port = endpoint
            .bound_sockets()
            .into_iter()
            .find(SocketAddr::is_ipv4)
            .map_or(0, |s| s.port());
        // The sockets close only when the last handle drops: hold none while binding again.
        let old = endpoint;
        old.close().await;
        drop(old);
        endpoint = rebind(&agent.key()?, port, relay.as_ref()).await?;
        devicemesh_store::log_line!(
            "New device key: listening on {:?}",
            endpoint.bound_sockets()
        );
        bound(&endpoint);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use n0_watcher::Watchable;

    #[test]
    fn one_source_holds_at_most_half_the_slots_and_a_drop_frees_one() {
        let slots = Slots::new();
        let a: Vec<_> = (0..MAX_PER_SOURCE)
            .filter_map(|_| slots.take('a'))
            .collect();
        assert_eq!(a.len(), MAX_PER_SOURCE);
        assert!(slots.take('a').is_none());
        let b: Vec<_> = (0..MAX_PER_SOURCE)
            .filter_map(|_| slots.take('b'))
            .collect();
        assert_eq!(b.len(), MAX_CONNECTIONS - MAX_PER_SOURCE);
        // All slots are held: a new source is refused too.
        assert!(slots.take('c').is_none());
        drop(a);
        assert!(slots.take('c').is_some());
        assert!(slots.take('a').is_some());
    }

    #[test]
    fn vpn_interfaces_are_told_apart_by_name_not_by_address() {
        for vpn in [
            &["tailscale0"][..],
            &["wg0"],
            &["utun4"],
            &["tun0"],
            &["ztabcdef12"],
            &["{4C1E-GUID}", "Tailscale", "Tailscale Tunnel"],
            &["{GUID}", "home", "WireGuard Tunnel"],
            &["{GUID}", "ZeroTier One [8056c2e21c000001]"],
        ] {
            assert!(is_vpn_interface(vpn), "{vpn:?}");
        }
        for plain in [
            &["eth0"][..],
            &["en0"],
            &["wlan0"],
            &["lo"],
            &["{GUID}", "Ethernet", "Intel(R) Ethernet Connection"],
            &["{GUID}", "Wi-Fi", "Intel(R) Wi-Fi 6 AX201"],
        ] {
            assert!(!is_vpn_interface(plain), "{plain:?}");
        }
    }

    #[test]
    fn a_carrier_grade_nat_address_on_a_plain_interface_stays_local() {
        let cgnat: SocketAddr = "100.64.1.2:47100".parse().unwrap();
        let tailscale: SocketAddr = "100.101.102.103:47100".parse().unwrap();
        let lan: SocketAddr = "192.168.1.10:47100".parse().unwrap();
        // Only the Tailscale address is on an interface that `is_vpn_interface` marks.
        let vpn_ips = HashSet::from([tailscale.ip()]);
        let (vpn, local) = split_vpn(&[cgnat, tailscale, lan], &vpn_ips);
        assert_eq!(vpn, vec![tailscale.ip()]);
        assert_eq!(local, vec![cgnat.ip(), lan.ip()]);
    }

    /// A crash after the new key reached the disk and before `KEY_ROTATED` was queued:
    /// the next start queues it, signed by the old key, journals the result, and clears the mark.
    #[test]
    fn a_rotation_cut_before_its_event_is_finished_at_the_next_start() {
        let dir = std::env::temp_dir().join(format!("dm-rotate-crash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::new(dir);
        let controller = generate_signing_key().unwrap();
        let code = devicemesh_protocol::PairingCode {
            pairing_id: devicemesh_protocol::PairingId::new(),
            secret: random_bytes().unwrap(),
            owner_id: OwnerId::new(),
            controller_key: controller.verifying_key(),
            expires_at: crate::now_ms() + 60_000,
        };
        let input = crate::PairInput {
            code: &code.encode(),
            alias: "PC",
            mail_address: "owner@example.com",
            smtp_server: "smtp.example.com:465",
            mail_password: "unused".into(),
            now_ms: crate::now_ms(),
        };
        crate::pair(&paths, input).unwrap();
        let secret = load_secret(&paths).unwrap();
        let old = secret.signing_key().unwrap();
        let new = generate_signing_key().unwrap();
        let id = CommandId::new();
        let rotating = Rotating {
            old_key: devicemesh_protocol::secret_key_to_text(&old),
            rotation: KeyRotation::new(secret.device_id, id, &old.verifying_key(), &new),
        };
        save_json(
            &paths.secret(),
            &secret.with_key(&new, Some(rotating.clone())),
        )
        .unwrap();

        let (secret, config) = crate::load(&paths).unwrap();
        let agent = Agent::open(&paths, &secret, &config).unwrap();
        assert_eq!(agent.key().unwrap().verifying_key(), new.verifying_key());
        assert!(load_secret(&paths).unwrap().rotating().is_none());
        let mailed: Vec<Event> = crate::pending(&paths)
            .unwrap()
            .iter()
            .filter(|i| i.event_type == "KEY_ROTATED")
            .map(|i| {
                i.envelope
                    .open_from_device(Kind::Event, secret.device_id, &old.verifying_key())
                    .unwrap()
            })
            .collect();
        assert_eq!(mailed.len(), 1);
        assert_eq!(
            mailed[0].data,
            EventData::KeyRotated {
                rotation: rotating.rotation.clone()
            }
        );
        assert!(matches!(
            agent.lock().unwrap().known.get(&id),
            Some(Some(r)) if matches!(r.state, OpState::KeyRotated { .. })
        ));

        // The same mark again (a crash before it was cleared): the journal has the result, no second mail.
        save_json(&paths.secret(), &secret.with_key(&new, Some(rotating))).unwrap();
        drop(agent);
        let (secret, config) = crate::load(&paths).unwrap();
        Agent::open(&paths, &secret, &config).unwrap();
        let count = crate::pending(&paths)
            .unwrap()
            .iter()
            .filter(|i| i.event_type == "KEY_ROTATED")
            .count();
        assert_eq!(count, 1);
        assert!(load_secret(&paths).unwrap().rotating().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn settle_waits_until_the_value_is_quiet() {
        let value = Watchable::new(0);
        let mut watcher = value.watch();
        let start = tokio::time::Instant::now();
        let task = tokio::spawn(async move { settle(&mut watcher, Duration::from_secs(60)).await });
        tokio::time::sleep(Duration::from_secs(10)).await;
        value.set(1).unwrap();
        tokio::time::sleep(Duration::from_secs(30)).await;
        value.set(2).unwrap();
        assert!(task.await.unwrap());
        assert_eq!(start.elapsed(), Duration::from_secs(100));
    }

    #[tokio::test(start_paused = true)]
    async fn settle_stops_when_the_source_is_gone() {
        let value = Watchable::new(0);
        let mut watcher = value.watch();
        drop(value);
        assert!(!settle(&mut watcher, Duration::from_secs(60)).await);
    }
}
