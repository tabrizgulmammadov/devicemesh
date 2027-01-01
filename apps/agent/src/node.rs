//! iroh listener of the agent (ADR 0003, ADR 0006). Relay off, no address lookup.
//! Only the pinned controller key may connect. One signed message per QUIC stream.

use crate::net::{addresses, bind};
use crate::slots::Slots;
use crate::{
    AGENT_VERSION, AgentError, Config, OutboxItem, Paths, Rotating, Secret, load_secret, ops,
    power, queue, stun,
};
use devicemesh_protocol::{
    Ack, ActionName, Addresses, Command, CommandId, ControllerKeyChange, DeviceId, Envelope, Event,
    EventData, EventId, Folder, Hello, JOURNAL_OPS, JOURNAL_OUTBOX, KeyRotation, Kind,
    MAX_ENVELOPE_BYTES, Op, OpResult, OpState, OwnerId, RECOVERED_AGENT_CRASH,
    RECOVERED_JOURNAL_DAMAGED, RECOVERED_NETWORK_OUTAGE, SECURITY_STATE_RESET, SigningKey,
    VerifyingKey, bytes_to_text, check_command, fingerprint, generate_signing_key, key_from_text,
    key_to_text, next_seq, random_bytes, secret_key_from_text,
};
use devicemesh_store::{
    Journal, Loaded, StoreError, load_json, save_json, save_secret_json, set_aside_files,
    write_atomic,
};
use iroh::endpoint::{Connection, IncomingAddr};
use iroh::{Endpoint, RelayUrl};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::hash::Hash;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

/// The relay is the device's only way to reach the bot: it cannot be turned off.
pub const NEEDS_RELAY: &str = "this device needs a relay: it is its only way to reach the bot";

/// Default UDP port of the agent endpoint. Fixed, so the address in an email stays valid.
pub const DEFAULT_PORT: u16 = 47100;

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
    /// Time of the first failed STUN ask of a network outage that is not over, or that is over and
    /// not yet in a `RECOVERED` event. Kept across an agent restart on the same boot, dropped at a boot.
    /// Absent in the `state.json` of older agents.
    #[serde(default)]
    pub offline_since: Option<u64>,
    /// Names of the damaged journals set aside ([`Journal::open_setting_aside`]) that a queued
    /// `RECOVERED` already names. Absent in the `state.json` of older agents.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reported_damaged: Vec<String>,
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

/// The public IPv4 is asked again this often: a NAT address can change without a local change.
pub const PUBLIC_IPV4_EVERY: Duration = Duration::from_secs(30 * 60);
/// While no STUN server answers, the agent asks this often, so a recovery is seen soon.
pub const PUBLIC_IPV4_RETRY: Duration = Duration::from_secs(60);
/// An outage at least this long gives `RECOVERED` when the network returns (docs/ARCHITECTURE.md).
pub const OUTAGE_MIN: Duration = Duration::from_secs(30 * 60);

/// The device booted since the state was saved. An unknown marker does not count as a boot.
fn booted(state: &State, boot: &str) -> bool {
    state
        .boot_id
        .as_deref()
        .is_none_or(|b| power::same_boot(b, boot) == Some(false))
}

/// Outage length from its first failed ask to `now_ms`. `None` when the clock makes it impossible:
/// the start is after now (the clock went back) or before this boot (the clock jumped).
fn outage_length(since: u64, now_ms: u64, boot_time_ms: Option<u64>) -> Option<u64> {
    let length = now_ms.checked_sub(since)?;
    power::after_boot(since, boot_time_ms).then_some(length)
}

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
    /// A key rotation or a relay change sent its result: [`serve_keys`] binds the endpoint again
    /// (ADR 0019, ADR 0032).
    rotated: Notify,
    /// An update download runs: a second one would rewrite the files the first one checked.
    updating: AtomicBool,
    /// This agent got a command signed by the controller: an update helper waiting for it keeps
    /// it (ADR 0024).
    confirmed: AtomicBool,
    /// The controller sent `unpair` and its result went out (or its connection broke):
    /// [`serve_keys`] stops, and the caller deletes the pairing ([`crate::forget`]).
    unpaired: AtomicBool,
    unpaired_now: Notify,
    /// Remote desktop grants and the running session (ADR 0026). Tests replace it.
    pub desktop: crate::desktop::Desktop,
    /// Windows that send a file from the right-click menu ([`crate::send`]); [`serve_keys`] takes
    /// them.
    sends: Mutex<Option<tokio::sync::mpsc::Receiver<crate::send::SendConn>>>,
    /// Tests: the bot's address for requests, in place of the controller key through the relay.
    bot_addr: Mutex<Option<iroh::EndpointAddr>>,
    /// Wake-on-LAN signals sent for the bot in the last minute ([`crate::wake`]).
    wakes: crate::wake::Limiter,
}

struct Inner {
    /// The relay the endpoint uses. `set_relay` replaces it, then [`serve_keys`] binds again (ADR 0032).
    relay: Option<RelayUrl>,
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
    /// Length of an outage of at least `OUTAGE_MIN` that ended and is not yet in an event.
    outage_ms: Option<u64>,
    /// `state.json` and its backup were both damaged at this start: the owner gets a `SECURITY` event.
    state_reset: bool,
}

impl Agent {
    pub fn open(paths: &Paths, secret: &Secret, config: &Config) -> Result<Self, AgentError> {
        let (mut state, state_reset) = match load_json::<State>(&paths.state())? {
            Loaded::Primary(s) | Loaded::Backup(s) => (s, false),
            Loaded::Missing => (State::default(), false),
            Loaded::Corrupt => (State::default(), true),
        };
        // An outage that began before a boot is not measured on: `BOOT` reports the boot.
        if booted(&state, &power::boot_id()) {
            state.offline_since = None;
        }
        // A damaged line must not keep the device offline: the file goes aside, and every good
        // record stays, from before and after the damage (ADR 0008; owner decision 2027-01-01).
        let (ops, records, aside) =
            Journal::open_setting_aside::<OpRecord>(&paths.ops(), crate::now_ms())?;
        if let Some(aside) = aside {
            crate::log_set_aside(&paths.ops(), &aside);
        }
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
        let (send_sink, sends) = crate::send::channel();
        let agent = Self {
            paths: Paths::new(paths.dir.clone()),
            device_id: secret.device_id,
            owner_id: config.owner_id,
            alias: config.alias.clone(),
            stun_servers: config.stun_servers.clone(),
            power: power::request,
            power_window_ms: power::WINDOW_MS,
            rotated: Notify::new(),
            updating: AtomicBool::new(false),
            confirmed: AtomicBool::new(false),
            unpaired: AtomicBool::new(false),
            unpaired_now: Notify::new(),
            desktop: crate::desktop::Desktop::new(
                config.remote_desktop,
                crate::desktop_pipe::start(config.remote_desktop, send_sink),
            )
            .with_consent(config.remote_desktop_consent)
            .with_extra_folders(config.extra_folders),
            sends: Mutex::new(Some(sends)),
            bot_addr: Mutex::new(None),
            wakes: crate::wake::Limiter::default(),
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
                outage_ms: None,
                state_reset,
                relay: config.relay_url.clone(),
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

    /// True once the controller asked this device to forget its pairing and the answer went out.
    pub fn unpaired(&self) -> bool {
        self.unpaired.load(Ordering::SeqCst)
    }

    fn set_unpaired(&self) {
        self.unpaired.store(true, Ordering::SeqCst);
        self.unpaired_now.notify_one();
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
        save_secret_json(&self.paths.secret(), &secret)?;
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
        save_secret_json(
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
    fn controller_change(&self, env: &Envelope, nonce: &str) -> Result<(), AgentError> {
        let mut inner = self.lock()?;
        let old = inner.controller;
        let change: ControllerKeyChange = env.open(Kind::ControllerKey, &old)?;
        let new = change.verify(self.device_id, &old, nonce, crate::now_ms())?;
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

    /// The relay the endpoint binds with.
    /// Tests: send this agent's requests to `addr` (see [`crate::send`]).
    pub fn set_bot_addr(&self, addr: iroh::EndpointAddr) {
        if let Ok(mut a) = self.bot_addr.lock() {
            *a = Some(addr);
        }
    }

    pub(crate) fn bot_addr_override(&self) -> Option<iroh::EndpointAddr> {
        self.bot_addr.lock().ok().and_then(|a| a.clone())
    }

    /// The send windows' queue, once (the first [`serve_keys`] takes it).
    pub fn take_sends(&self) -> Option<tokio::sync::mpsc::Receiver<crate::send::SendConn>> {
        self.sends.lock().ok().and_then(|mut s| s.take())
    }

    pub(crate) fn paths(&self) -> &Paths {
        &self.paths
    }

    /// No mail since 1.5.0: remove an old mailbox password from the secret file. `run` calls it
    /// only with a relay, so a rollback to 1.4.0 without a relay still has mail. Under the state
    /// lock, like a key rotation, so neither write loses the other's change. `Ok(false)`: there
    /// was none.
    pub fn drop_mail_password(&self) -> Result<bool, AgentError> {
        let _inner = self.lock()?;
        let secret = load_secret(&self.paths)?;
        if secret.mail_password.is_empty() {
            return Ok(false);
        }
        save_secret_json(&self.paths.secret(), &secret.without_mail_password())?;
        Ok(true)
    }

    pub fn relay(&self) -> Result<Option<RelayUrl>, AgentError> {
        Ok(self.lock()?.relay.clone())
    }

    /// `set_relay` (ADR 0032): write the relay to `config.toml`. `Ok(true)`: it changed, and the
    /// endpoint binds again once the result went out.
    fn set_relay(&self, url: Option<devicemesh_protocol::RelayText>) -> Result<bool, AgentError> {
        let Some(url) = url else {
            return Err(AgentError::Usage(NEEDS_RELAY.into()));
        };
        let url = Some(url)
            .map(|u| u.as_str().parse::<RelayUrl>())
            .transpose()
            .map_err(|e| AgentError::Usage(format!("not a relay URL: {e}")))?;
        let changed = crate::write_relay(&self.paths, url.as_ref())?;
        self.lock()?.relay = url;
        Ok(changed)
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
    /// then `RECOVERED` for damaged journals set aside; then `IP_CHANGED` if the addresses changed.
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
        let booted = booted(&inner.state, &boot);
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
                    journals: Vec::new(),
                }
            };
            queued.push(self.queue_event(&mut inner, data, now_ms)?);
            inner.state.sent_addrs = addrs.clone();
            inner.state.sent_public_ipv4 = inner.public_ipv4;
        } else if !recovered.is_empty() {
            let data = EventData::OperationResult { results: recovered };
            queued.push(self.queue_event(&mut inner, data, now_ms)?);
        }
        if let Some(kind) = self.queue_journal_note(&mut inner, &found, now_ms)? {
            queued.push(kind);
        }
        if let Some(kind) = self.queue_ip_changed(&mut inner, found, addrs, now_ms)? {
            queued.push(kind);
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
    /// Also queues the `RECOVERED` of an event queue that was damaged and set aside while the agent ran.
    pub fn queue_addr_change(&self, endpoint: &Endpoint, now_ms: u64) -> Result<bool, AgentError> {
        let (mut found, addrs) = addresses(endpoint, now_ms);
        // A read of the outbox sets a damaged one aside, so the note below sees it.
        crate::pending(&self.paths)?;
        let mut inner = self.lock()?;
        found.public_ipv4 = inner.public_ipv4;
        let note = self.queue_journal_note(&mut inner, &found, now_ms)?;
        let changed = self.queue_ip_changed(&mut inner, found, addrs, now_ms)?;
        Ok(note.is_some() || changed.is_some())
    }

    /// Queue one `RECOVERED` with reason `journal_damaged` for the damaged journals set aside and
    /// not yet named in one. The damaged files on disk are the mark, so a crash before the event
    /// went out sends it at the next start. A crash between the event and the state write sends
    /// it twice; the bot shows each event once.
    fn queue_journal_note(
        &self,
        inner: &mut Inner,
        found: &Addresses,
        now_ms: u64,
    ) -> Result<Option<&'static str>, AgentError> {
        let mut names = Vec::new();
        let mut journals = Vec::new();
        for (journal, path) in [
            (JOURNAL_OPS, self.paths.ops()),
            (JOURNAL_OUTBOX, self.paths.outbox()),
        ] {
            for file in set_aside_files(&path).map_err(StoreError::Io)? {
                let name = file
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if !inner.state.reported_damaged.contains(&name)
                    && !journals.contains(&journal.to_owned())
                {
                    journals.push(journal.to_owned());
                }
                names.push(name);
            }
        }
        if journals.is_empty() {
            return Ok(None);
        }
        let data = EventData::Recovered {
            reason: RECOVERED_JOURNAL_DAMAGED.into(),
            outage_ms: 0,
            addresses: found.clone(),
            recovered: Vec::new(),
            journals,
        };
        let kind = self.queue_event(inner, data, now_ms)?;
        // Only the files still on disk: at most three of each journal.
        inner.state.reported_damaged = names;
        save_json(&self.paths.state(), &inner.state)?;
        Ok(Some(kind))
    }

    /// Ask the STUN servers for the public IPv4 (docs/NETWORKING.md). The caller then queues the change.
    /// No public IPv4 from any server counts as a network outage, from the first failed ask. The
    /// start of the outage is in `state.json`, so an agent restart on the same boot keeps it.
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
                if let (Some(since), None) = (inner.state.offline_since, inner.outage_ms) {
                    match outage_length(since, now_ms, power::boot_time_ms()) {
                        // The start stays in `state.json` until the event is queued.
                        Some(length) if length >= OUTAGE_MIN.as_millis() as u64 => {
                            inner.outage_ms = Some(length);
                        }
                        _ => {
                            inner.state.offline_since = None;
                            save_json(&self.paths.state(), &inner.state)?;
                        }
                    }
                }
                Ok(ip)
            }
            Err(errors) => {
                if inner.state.offline_since.is_none() {
                    inner.state.offline_since = Some(now_ms);
                    save_json(&self.paths.state(), &inner.state)?;
                }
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
            Ok(inner) if inner.state.offline_since.is_some() && inner.outage_ms.is_none() => {
                PUBLIC_IPV4_RETRY
            }
            _ => PUBLIC_IPV4_EVERY,
        }
    }

    fn queue_ip_changed(
        &self,
        inner: &mut Inner,
        mut found: Addresses,
        addrs: Vec<SocketAddr>,
        now_ms: u64,
    ) -> Result<Option<&'static str>, AgentError> {
        found.public_ipv4 = inner.public_ipv4;
        if addrs.is_empty()
            || (inner.outage_ms.is_none()
                && addrs == inner.state.sent_addrs
                && found.public_ipv4 == inner.state.sent_public_ipv4)
        {
            return Ok(None);
        }
        let data = match inner.outage_ms {
            Some(outage_ms) => EventData::Recovered {
                reason: RECOVERED_NETWORK_OUTAGE.into(),
                outage_ms,
                addresses: found,
                recovered: Vec::new(),
                journals: Vec::new(),
            },
            None => EventData::IpChanged { addresses: found },
        };
        let kind = self.queue_event(inner, data, now_ms)?;
        if inner.outage_ms.take().is_some() {
            inner.state.offline_since = None;
        }
        inner.state.sent_addrs = addrs;
        inner.state.sent_public_ipv4 = inner.public_ipv4;
        save_json(&self.paths.state(), &inner.state)?;
        Ok(Some(kind))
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

    /// A file from another device of the owner (`file_grant` let it in). Reads the hello (at
    /// most `Limit::FIRST`: anyone may dial), saves the bytes through the helper and answers.
    async fn peer_file(&self, conn: Connection) -> Result<(), AgentError> {
        use devicemesh_framing::{Limit, read_body, write_body};
        use devicemesh_protocol::{PeerAnswer, PeerHello, PeerKey};
        let net = |e: &dyn std::fmt::Display| AgentError::Net(e.to_string());
        let sender = PeerKey(*conn.remote_id().as_bytes());
        let wait = Duration::from_secs(10);
        let (mut send, mut recv) = tokio::time::timeout(wait, conn.accept_bi())
            .await
            .map_err(|e| net(&e))?
            .map_err(|e| net(&e))?;
        let body = tokio::time::timeout(wait, read_body(&mut recv, Limit::FIRST))
            .await
            .map_err(|e| net(&e))?
            .map_err(|e| net(&e))?
            .ok_or_else(|| net(&"the peer stream ended before its hello"))?;
        // First the grant: the sender waits for this answer before it sends a byte.
        let checked = PeerHello::decode(&body)
            .map_err(|e| e.to_string())
            .and_then(|hello| {
                self.desktop
                    .take_file_grant(&sender, &hello, crate::now_ms())
                    .map(|folder| (hello, folder))
            });
        let ready = PeerAnswer {
            ok: checked.is_ok(),
            text: checked
                .as_ref()
                .err()
                .cloned()
                .unwrap_or_else(|| "ready".into()),
        };
        write_body(&mut send, &ready.encode(), Limit::FIRST)
            .await
            .map_err(|e| net(&e))?;
        let outcome = match checked {
            Err(reason) => {
                devicemesh_store::log_line!("File from another device refused: {reason}");
                send.finish().map_err(|e| net(&e))?;
                let _ = tokio::time::timeout(Duration::from_secs(5), conn.closed()).await;
                return Ok(());
            }
            Ok((hello, folder)) => self.desktop.receive_peer(hello, folder, &mut recv).await,
        };
        match &outcome {
            Ok(name) => devicemesh_store::log_line!("File from another device saved as {name}"),
            Err(reason) => {
                devicemesh_store::log_line!("File from another device refused: {reason}")
            }
        }
        let answer = match outcome {
            Ok(name) => PeerAnswer {
                ok: true,
                text: name,
            },
            Err(reason) => PeerAnswer {
                ok: false,
                text: reason,
            },
        };
        write_body(&mut send, &answer.encode(), Limit::FIRST)
            .await
            .map_err(|e| net(&e))?;
        send.finish().map_err(|e| net(&e))?;
        let _ = tokio::time::timeout(Duration::from_secs(5), conn.closed()).await;
        Ok(())
    }

    /// `file_send_to`: dial the other device once the helper knows the size, send the hello, the
    /// bytes and their SHA-256, and wait for its answer. Ok: the name the file got there.
    async fn send_to(
        &self,
        to: devicemesh_protocol::FileSendTo,
        endpoint: &Endpoint,
    ) -> Result<String, String> {
        let relay = self.relay().map_err(|e| e.to_string())?;
        let start = |size: u64| peer_connect(endpoint, relay, to, size);
        let (_, sha, out) = self.desktop.send_file(to.folder, to.name, start).await?;
        peer_finish(out, sha).await
    }

    /// Serve one connection until the controller closes it.
    /// A viewer connection (ADR 0026). The grant check is in [`crate::desktop::Desktop::session`].
    async fn desktop_session(&self, conn: Connection) -> Result<(), AgentError> {
        let net = |e: &dyn std::fmt::Display| AgentError::Net(e.to_string());
        if !self.desktop.enabled() {
            conn.close(1u32.into(), b"remote desktop is off");
            return Err(net(&"desktop connection while remote desktop is off"));
        }
        let viewer = devicemesh_protocol::ViewerKey(*conn.remote_id().as_bytes());
        let (send, recv) = tokio::time::timeout(crate::desktop::HELLO_WAIT, conn.accept_bi())
            .await
            .map_err(|e| net(&e))?
            .map_err(|e| net(&e))?;
        let outcome = self
            .desktop
            .session(viewer, send, recv, crate::now_ms)
            .await
            .map_err(|e| net(&e));
        let _ = tokio::time::timeout(Duration::from_secs(2), conn.closed()).await;
        outcome
    }

    pub async fn session(
        self: &Arc<Self>,
        conn: Connection,
        endpoint: &Endpoint,
    ) -> Result<(), AgentError> {
        let net = |e: &dyn std::fmt::Display| AgentError::Net(e.to_string());
        if conn.alpn() == devicemesh_protocol::DESKTOP_ALPN {
            return self.desktop_session(conn).await;
        }
        // Another device of the owner with a file: the grant check is in `receive_peer`.
        if conn.alpn() == devicemesh_protocol::PEER_FILE_ALPN {
            return self.peer_file(conn).await;
        }
        if conn.remote_id().as_bytes() != self.controller()?.as_bytes() {
            conn.close(1u32.into(), b"not the controller");
            return Err(AgentError::Net(
                "connection from a key that is not the controller".into(),
            ));
        }
        let nonce = bytes_to_text(&random_bytes::<16>()?);
        let display = crate::display::info(&self.desktop);
        let nics = crate::wake::nics();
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
                display: Some(display),
                relay_url: inner
                    .relay
                    .as_ref()
                    .and_then(|u| devicemesh_protocol::RelayText::new(u.as_str()).ok()),
                nics,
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
                self.controller_change(&env, &nonce)?;
                send.finish().map_err(|e| net(&e))?;
                let _ = tokio::time::timeout(Duration::from_secs(5), send.stopped()).await;
                continue;
            }
            let (result, after) = self.command(&env, &nonce, endpoint, &conn).await?;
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
                // The relay is on disk: bind with it even if the answer was lost.
                After::Rebind => self.rotated.notify_one(),
                // The bot deletes the device whatever it heard: stop serving either way.
                After::Unpair => {
                    self.set_unpaired();
                    return Ok(());
                }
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
        conn: &Connection,
    ) -> Result<(OpResult, After), AgentError> {
        let cmd: Command = env.open(Kind::Command, &self.controller()?)?;
        // The controller's signature holds: this agent version reaches the bot, so the update
        // helper keeps it (ADR 0024). Also for a command that the checks below refuse: its
        // result goes to the journal, and an older agent after a rollback may not read the
        // record of an operation that it does not know, and then does not start.
        if !self.confirmed.swap(true, Ordering::SeqCst) {
            crate::update::confirm(&self.paths.dir);
        }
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
                let (run_id, output_cut) = known
                    .as_ref()
                    .map_or((None, None), |r| (r.run_id, r.output_cut));
                let mut result = self.result(&mut inner, cmd.command_id, cmd.op, state)?;
                result.run_id = run_id;
                result.output_cut = output_cut;
                return Ok((result, After::Nothing));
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
                    _ => self.finish(&mut inner, cmd.command_id, cmd.op, state)?,
                };
                let after = if switch {
                    After::Switch
                } else {
                    After::Nothing
                };
                return Ok((result, after));
            }
            if cmd.op == Op::Unpair {
                // Journaled like any result; the files go once the answer is out.
                let state = OpState::Completed {
                    output: Some("unpaired".into()),
                };
                let result = self.finish(&mut inner, cmd.command_id, cmd.op, state)?;
                return Ok((result, After::Unpair));
            }
        }
        let (state, after, (run_id, output_cut)) = self.run_op(&cmd, endpoint, conn, now).await;
        let mut inner = self.lock()?;
        let mut result = self.result(&mut inner, cmd.command_id, cmd.op, state)?;
        result.run_id = run_id;
        result.output_cut = output_cut;
        let result = self.keep_result(&mut inner, result)?;
        Ok((result, after))
    }

    /// Run an accepted command that is neither a power operation nor a key rotation: those
    /// have their own path in [`Agent::command`]. `After` says what follows the answer.
    async fn run_op(
        &self,
        cmd: &Command,
        endpoint: &Endpoint,
        conn: &Connection,
        now: u64,
    ) -> (OpState, After, (Option<u64>, Option<bool>)) {
        let mut after = After::Nothing;
        let mut ran_meta = (None, None);
        let state = match cmd.op {
            Op::Status => {
                // The CPU load takes two reads a moment apart.
                let load = tokio::task::spawn_blocking(ops::load)
                    .await
                    .unwrap_or_default();
                ops::status(
                    &self.alias,
                    endpoint,
                    &crate::display::info(&self.desktop),
                    load,
                )
            }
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
            Op::Update(version) => self.update(version).await,
            Op::DesktopGrant(grant) => desktop_state(self.desktop.grant(grant, cmd.issued_at)),
            Op::DesktopStop => desktop_state(self.desktop.stop()),
            Op::FileGrant(grant) => desktop_state(self.desktop.file_grant(grant, cmd.issued_at)),
            Op::FileSendTo(to) => match self.send_to(to, endpoint).await {
                Ok(name) => OpState::Completed {
                    output: Some(format!("sent {} to {}: saved {name}", to.name, to.to)),
                },
                Err(reason) => OpState::Failed { reason },
            },
            Op::SetRelay(url) => match self.set_relay(url) {
                Ok(changed) => {
                    if changed {
                        after = After::Rebind;
                    }
                    OpState::Completed {
                        output: Some(
                            url.map_or_else(|| "relay off".to_owned(), |u| format!("relay {u}")),
                        ),
                    }
                }
                Err(e) => OpState::Failed {
                    reason: e.to_string(),
                },
            },
            Op::FilePut(offer) => {
                // The controller sends the bytes on a stream of this connection, after the command.
                let bytes = async {
                    conn.accept_uni()
                        .await
                        .map_err(|e| format!("the file's bytes: {e}"))
                };
                match self.desktop.receive_file(offer, bytes).await {
                    Ok(name) => OpState::Completed {
                        output: Some(format!("saved {name}")),
                    },
                    Err(reason) => OpState::Failed { reason },
                }
            }
            Op::FileList => match self.desktop.list_files().await {
                Ok(files) => OpState::Completed {
                    output: Some(serde_json::to_string(&files).unwrap_or_default()),
                },
                Err(reason) => OpState::Failed { reason },
            },
            Op::FileListIn(at) => match self.desktop.list_folder(at).await {
                Ok(page) => OpState::Completed {
                    output: Some(serde_json::to_string(&page).unwrap_or_default()),
                },
                Err(reason) => OpState::Failed { reason },
            },
            Op::FileGet(name) => self.get_file(conn, Folder::Downloads, name).await,
            Op::FileGetIn(at) => self.get_file(conn, at.folder, at.name).await,
            Op::Screenshot | Op::ScreenshotOf(_) => match conn.open_uni().await {
                Err(e) => OpState::Failed {
                    reason: format!("the picture's stream: {e}"),
                },
                Ok(mut out) => match self
                    .desktop
                    .screenshot_of(shot_pick(cmd.op), &mut out)
                    .await
                {
                    Ok((width, height, size, sha)) => {
                        let _ = out.finish();
                        let hex: String = sha.iter().map(|b| format!("{b:02x}")).collect();
                        OpState::Completed {
                            output: Some(format!("shot {width} {height} {size} {hex}")),
                        }
                    }
                    Err(reason) => {
                        // The bot drops what it got.
                        let _ = out.reset(0u32.into());
                        OpState::Failed { reason }
                    }
                },
            },
            Op::ActionList => crate::action::list(&self.paths),
            Op::RunAction(name) => {
                let paths = crate::Paths::new(self.paths.dir.clone());
                let values = cmd.values.clone();
                let ran = tokio::task::spawn_blocking(move || {
                    crate::action::run_named(&paths, name, &values)
                })
                .await
                .unwrap_or_else(|e| crate::action::Ran {
                    state: OpState::Failed {
                        reason: e.to_string(),
                    },
                    run_id: None,
                    cut: None,
                });
                ran_meta = (ran.run_id, ran.cut);
                ran.state
            }
            Op::ActionOutput(name, run_id) => action_output(conn, name, run_id).await,
            Op::Wake { mac, broadcast } => {
                crate::wake::wake(&self.wakes, mac, broadcast, crate::now_ms()).await
            }
            // Answered above; never runs here.
            Op::Restart | Op::Shutdown | Op::RotateKey | Op::Unpair => OpState::Failed {
                reason: "operation outside its own path".into(),
            },
        };
        (state, after, ran_meta)
    }

    /// `file_get` and `file_get_in`: the bytes on a new stream, the output `sent <size> <sha256 hex>`.
    async fn get_file(
        &self,
        conn: &Connection,
        folder: Folder,
        name: devicemesh_protocol::FileName,
    ) -> OpState {
        let mut out = match conn.open_uni().await {
            Ok(out) => out,
            Err(e) => {
                return OpState::Failed {
                    reason: format!("the file's stream: {e}"),
                };
            }
        };
        match self.desktop.get_file(folder, name, &mut out).await {
            Ok((size, sha)) => {
                let _ = out.finish();
                let hex: String = sha.iter().map(|b| format!("{b:02x}")).collect();
                OpState::Completed {
                    output: Some(format!("sent {size} {hex}")),
                }
            }
            Err(reason) => {
                // The bot drops what it got.
                let _ = out.reset(0u32.into());
                OpState::Failed { reason }
            }
        }
    }

    /// Journal the final result of a command and keep it, so a repeat of the same command ID
    /// gets the same result.
    fn finish(
        &self,
        inner: &mut Inner,
        command_id: CommandId,
        op: Op,
        state: OpState,
    ) -> Result<OpResult, AgentError> {
        let result = self.result(inner, command_id, op, state)?;
        self.keep_result(inner, result)
    }

    /// Journal a final result and keep it for a repeat of its command ID.
    fn keep_result(&self, inner: &mut Inner, result: OpResult) -> Result<OpResult, AgentError> {
        inner.ops.append(&OpRecord::Done {
            result: Box::new(result.clone()),
        })?;
        inner.known.insert(result.command_id, Some(result.clone()));
        Ok(result)
    }

    /// Download and check the release, then start the helper (ADR 0024).
    async fn update(&self, version: devicemesh_release::Version) -> OpState {
        if self.updating.swap(true, Ordering::SeqCst) {
            return OpState::Failed {
                reason: "another update is running".into(),
            };
        }
        let outcome = crate::update::offer(&self.paths.dir, version).await;
        self.updating.store(false, Ordering::SeqCst);
        match outcome {
            Ok(output) => OpState::Completed {
                output: Some(output),
            },
            Err(reason) => OpState::Failed { reason },
        }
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
            run_id: None,
            output_cut: None,
        })
    }
}

/// `action_output`: the kept text of a ready action's run on a new stream, the output
/// `sent <size> <sha256 hex>` as for `file_get`. Needs no desktop helper.
async fn action_output(conn: &Connection, name: ActionName, run_id: u64) -> OpState {
    use sha2::Digest;
    let Some(text) = crate::action::kept_output(name, run_id) else {
        return OpState::Failed {
            reason: crate::action::GONE.into(),
        };
    };
    let mut out = match conn.open_uni().await {
        Ok(out) => out,
        Err(e) => {
            return OpState::Failed {
                reason: format!("the output's stream: {e}"),
            };
        }
    };
    match out.write_all(text.as_bytes()).await {
        Ok(()) => {
            let _ = out.finish();
            let hex: String = sha2::Sha256::digest(text.as_bytes())
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            OpState::Completed {
                output: Some(format!("sent {} {hex}", text.len())),
            }
        }
        Err(e) => {
            let _ = out.reset(0u32.into());
            OpState::Failed {
                reason: format!("the output's stream: {e}"),
            }
        }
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
    /// A relay change: [`serve_keys`] binds again with the new relay (ADR 0032).
    Rebind,
    /// `unpair`: [`serve_keys`] closes the endpoint and returns; the caller deletes the pairing.
    Unpair,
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

fn desktop_state(r: Result<&'static str, String>) -> OpState {
    match r {
        Ok(text) => OpState::Completed {
            output: Some(text.into()),
        },
        Err(reason) => OpState::Failed { reason },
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

/// [`serve`], and after each key rotation or relay change close the endpoint and bind a new one with
/// the agent's key and relay
/// on the same port (ADR 0019). `bound` gets each new endpoint. Ends when an endpoint closes otherwise,
/// or after `unpair` ([`Agent::unpaired`]), which closes the endpoint first.
pub async fn serve_keys(
    agent: Arc<Agent>,
    mut endpoint: Endpoint,
    bound: impl Fn(&Endpoint),
    direct: Arc<tokio::sync::Notify>,
) -> Result<(), AgentError> {
    // Send windows (`crate::send`) use the endpoint that is bound now. None while binding
    // again: the old sockets close only when no handle holds them.
    let (now, now_rx) = tokio::sync::watch::channel(Some(endpoint.clone()));
    // Events straight to the bot use the same endpoint (crate::direct).
    let _events = AbortOnDrop(tokio::spawn(crate::direct::send_loop(
        agent.clone(),
        now_rx.clone(),
        direct,
    )));
    let sends = agent.take_sends().map(|rx| {
        let task = tokio::spawn(crate::send::run(agent.clone(), rx, now_rx));
        AbortOnDrop(task)
    });
    let _sends = sends;
    loop {
        tokio::select! {
            () = serve(agent.clone(), endpoint.clone()) => return Ok(()),
            () = agent.rotated() => {}
            () = agent.unpaired_now.notified() => {
                endpoint.close().await;
                return Ok(());
            }
        }
        let port = endpoint
            .bound_sockets()
            .into_iter()
            .find(SocketAddr::is_ipv4)
            .map_or(0, |s| s.port());
        // The sockets close only when the last handle drops: hold none while binding again.
        now.send_replace(None);
        let old = endpoint;
        old.close().await;
        drop(old);
        endpoint = rebind(&agent.key()?, port, agent.relay()?.as_ref()).await?;
        devicemesh_store::log_line!(
            "Bound again (new key or relay): listening on {:?}",
            endpoint.bound_sockets()
        );
        bound(&endpoint);
        now.send_replace(Some(endpoint.clone()));
    }
}

/// Stops a task when dropped.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Dial the other device of a `file_send_to` for a file of `size` bytes, send the hello and
/// wait for its ready answer. A refusal comes back as its reason.
pub(crate) async fn peer_connect(
    endpoint: &Endpoint,
    relay: Option<RelayUrl>,
    to: devicemesh_protocol::FileSendTo,
    size: u64,
) -> Result<PeerOut, String> {
    use devicemesh_framing::{Limit, write_body};
    use devicemesh_protocol::{PEER_FILE_ALPN, PeerHello};
    let id = iroh::PublicKey::from_bytes(&to.key.0).map_err(|e| format!("device key: {e}"))?;
    let mut addr = to
        .addrs
        .iter()
        .fold(iroh::EndpointAddr::new(id), |a, s| a.with_ip_addr(s));
    if to.addrs.is_empty() && relay.is_none() {
        return Err("no address is known for the other device".into());
    }
    if let Some(url) = relay {
        addr = addr.with_relay_url(url);
    }
    let conn = tokio::time::timeout(
        Duration::from_secs(30),
        endpoint.connect(addr, PEER_FILE_ALPN),
    )
    .await
    .map_err(|_| "the other device did not answer within 30 s".to_owned())?
    .map_err(|e| format!("the other device: {e}"))?;
    let (mut send, mut recv) = conn
        .open_bi()
        .await
        .map_err(|e| format!("the other device: {e}"))?;
    let hello = PeerHello {
        transfer_id: to.transfer_id,
        name: to.name,
        size,
    };
    write_body(&mut send, &hello.encode(), Limit::FIRST)
        .await
        .map_err(|e| format!("the other device: {e}"))?;
    let ready = peer_answer(&mut recv, Duration::from_secs(10)).await?;
    if !ready.ok {
        return Err(ready.text);
    }
    Ok(PeerOut { conn, send, recv })
}

/// After the bytes: send their SHA-256, finish, and read the other device's answer. Ok: the name
/// the file got there.
pub(crate) async fn peer_finish(mut out: PeerOut, sha: [u8; 32]) -> Result<String, String> {
    let net = |e: &dyn std::fmt::Display| format!("the other device: {e}");
    tokio::io::AsyncWriteExt::write_all(&mut out.send, &sha)
        .await
        .map_err(|e| net(&e))?;
    out.send.finish().map_err(|e| net(&e))?;
    let answer = peer_answer(&mut out.recv, Duration::from_secs(90)).await?;
    out.conn.close(0u32.into(), b"done");
    if answer.ok {
        Ok(answer.text)
    } else {
        Err(answer.text)
    }
}

/// The stream to the other device in `file_send_to`: the bytes go to `send`; the answer comes on
/// `recv`.
pub(crate) struct PeerOut {
    conn: Connection,
    send: iroh::endpoint::SendStream,
    recv: iroh::endpoint::RecvStream,
}

impl tokio::io::AsyncWrite for PeerOut {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        tokio::io::AsyncWrite::poll_write(std::pin::Pin::new(&mut self.send), cx, buf)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        tokio::io::AsyncWrite::poll_flush(std::pin::Pin::new(&mut self.send), cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        tokio::io::AsyncWrite::poll_shutdown(std::pin::Pin::new(&mut self.send), cx)
    }
}

/// One framed [`devicemesh_protocol::PeerAnswer`] from the other device.
async fn peer_answer(
    recv: &mut iroh::endpoint::RecvStream,
    wait: Duration,
) -> Result<devicemesh_protocol::PeerAnswer, String> {
    use devicemesh_framing::{Limit, read_body};
    let body = tokio::time::timeout(wait, read_body(recv, Limit::FIRST))
        .await
        .map_err(|_| "the other device did not answer".to_owned())?
        .map_err(|e| format!("the other device: {e}"))?
        .ok_or("the other device closed without an answer")?;
    devicemesh_protocol::PeerAnswer::decode(&body).map_err(|e| format!("the other device: {e}"))
}

/// The screen that a screenshot command picked; None for the default one.
fn shot_pick(op: Op) -> Option<devicemesh_protocol::ShotPick> {
    match op {
        Op::ScreenshotOf(pick) => Some(pick),
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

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
            relay_url: None,
        };
        let input = crate::PairInput {
            code: &code.encode(),
            alias: "PC",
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

    /// An old password goes, the rest of the secret stays.
    #[test]
    fn the_mail_password_goes_and_the_device_key_stays() {
        let dir = std::env::temp_dir().join(format!("dm-no-mail-{}", EventId::new()));
        let paths = Paths::new(dir);
        let code = devicemesh_protocol::PairingCode {
            pairing_id: devicemesh_protocol::PairingId::new(),
            secret: random_bytes().unwrap(),
            owner_id: OwnerId::new(),
            controller_key: generate_signing_key().unwrap().verifying_key(),
            expires_at: crate::now_ms() + 60_000,
            relay_url: None,
        };
        let input = crate::PairInput {
            code: &code.encode(),
            alias: "PC",
            now_ms: crate::now_ms(),
        };
        crate::pair(&paths, input).unwrap();
        // A secret from before 1.5.0, with a password.
        let text = std::fs::read_to_string(paths.secret()).unwrap();
        let mut v: serde_json::Value = serde_json::from_str(&text).unwrap();
        v["mail_password"] = "app-password".into();
        std::fs::write(paths.secret(), v.to_string()).unwrap();
        let (secret, config) = crate::load(&paths).unwrap();
        assert_eq!(secret.mail_password, "app-password");
        let key = secret.signing_key().unwrap().verifying_key();
        let agent = Agent::open(&paths, &secret, &config).unwrap();
        assert!(agent.drop_mail_password().unwrap());
        let after = load_secret(&paths).unwrap();
        assert!(after.mail_password.is_empty());
        assert_eq!(after.signing_key().unwrap().verifying_key(), key);
        assert_eq!(after.device_id, secret.device_id);
        assert!(!agent.drop_mail_password().unwrap(), "once");
        // The relay is the only way to the bot: a remote `set_relay` off is refused.
        let e = agent.set_relay(None).unwrap_err().to_string();
        assert!(e.contains(NEEDS_RELAY), "{e}");
        // A secret file without the password field loads (the field is gone, not empty).
        let text = std::fs::read_to_string(paths.secret()).unwrap();
        let mut v: serde_json::Value = serde_json::from_str(&text).unwrap();
        v.as_object_mut().unwrap().remove("mail_password");
        std::fs::write(paths.secret(), v.to_string()).unwrap();
        assert!(load_secret(&paths).unwrap().mail_password.is_empty());
    }
}
