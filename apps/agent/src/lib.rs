//! `devicemesh-agent`: the background program on each managed device.

pub mod action;
pub mod action_cli;
pub mod desktop;
pub mod desktop_hub;
pub mod desktop_pipe;
pub mod desktop_win;
pub mod direct;
pub mod disks;
pub mod display;
pub mod file;
pub mod join;
pub mod net;
pub mod node;
pub mod ops;
pub mod power;
pub mod send;
pub mod slots;
pub mod stun;
pub mod update;
pub mod wake;

use devicemesh_protocol::{
    Addresses, Consent, DeviceId, Envelope, EventId, KeyRotation, OwnerId, PairRequest,
    PairingCode, SigningKey, fingerprint, generate_signing_key, key_from_text, key_to_text,
    pair_mac, secret_key_from_text, secret_key_to_text,
};
use devicemesh_store::{Journal, Loaded, StoreError, load_json, save_secret_json, write_atomic};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const AGENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Secret file content (ADR 0008). Never logged, never sent.
#[derive(Clone, Serialize, Deserialize)]
pub struct Secret {
    pub device_id: DeviceId,
    device_key: String,
    /// Unused since 1.5.0 (no mail). Read, so `run` can empty an old password with a relay
    /// ([`node::Agent::drop_mail_password`]); not written since 1.8.0 (1.5.0 and newer read the
    /// file without it). A later release drops it.
    #[serde(default, skip_serializing)]
    pub mail_password: String,
    /// A key rotation whose `KEY_ROTATED` event and journal record may be missing (ADR 0019).
    /// The next start finishes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rotating: Option<Rotating>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Rotating {
    /// The old private key, base64url: it signs the `KEY_ROTATED` event.
    pub old_key: String,
    pub rotation: KeyRotation,
}

/// The key and the password are zeroed in memory when the value goes away (audit N2).
impl Drop for Secret {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.device_key.zeroize();
        self.mail_password.zeroize();
    }
}

impl Drop for Rotating {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.old_key);
    }
}

impl Secret {
    pub fn signing_key(&self) -> Result<SigningKey, AgentError> {
        Ok(secret_key_from_text(&self.device_key)?)
    }

    pub(crate) fn rotating(&self) -> Option<&Rotating> {
        self.rotating.as_ref()
    }

    /// The same identity with `key` as the device key and `rotating` set or cleared.
    pub(crate) fn with_key(&self, key: &SigningKey, rotating: Option<Rotating>) -> Self {
        let mut next = self.clone();
        // A plain String is freed without zeroing: zero the copy before replacing it.
        zeroize::Zeroize::zeroize(&mut next.device_key);
        next.device_key = secret_key_to_text(key);
        next.rotating = rotating;
        next
    }

    /// The same identity without the mailbox password.
    pub(crate) fn without_mail_password(&self) -> Self {
        let mut next = self.clone();
        zeroize::Zeroize::zeroize(&mut next.mail_password);
        next
    }
}

/// `config.toml`. No secrets in this file.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Config {
    pub owner_id: OwnerId,
    /// Pinned controller public key, base64url.
    pub controller_key: String,
    pub alias: String,
    /// Unused since 1.5.0 (no mail). The next three are read from older files but not written
    /// since 1.8.0: 1.5.0 and newer read the file without them.
    #[serde(default, skip_serializing)]
    pub mail_address: String,
    #[serde(default, skip_serializing)]
    pub smtp_server: String,
    #[serde(default = "send_budget", skip_serializing)]
    pub send_budget_per_day: u32,
    /// UDP port of the iroh endpoint. 0 picks a free port at each start.
    #[serde(default = "default_port")]
    pub listen_port: u16,
    /// STUN servers for `public_ip`, `host:port`. Third-party, best effort (docs/NETWORKING.md).
    #[serde(default = "default_stun")]
    pub stun_servers: Vec<String>,
    /// Opt-in relay, the same URL as in the bot config (ADR 0003 point 4). None: relay off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<iroh::RelayUrl>,
    /// Remote desktop (ADR 0026). Pairing turns it on unless the installer wrote it off (ADR 0031);
    /// a file without the line, from an older pairing, keeps it off.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub remote_desktop: bool,
    /// `"ask"` or `"allow"`: whether the person at the device is asked before each remote
    /// desktop session (ADR 0026, Decision 6). Pairing writes `"allow"` unless the installer
    /// wrote another value (ADR 0031); a file without the line asks. Read from this file only:
    /// no command changes it, so only someone at the device or an administrator can set it.
    #[serde(default, skip_serializing_if = "Consent::is_ask")]
    pub remote_desktop_consent: Consent,
    /// The owner may list and copy files from Desktop, Documents and Pictures too, not only from
    /// Downloads (`file_list_in`, `file_get_in`), and send files there (`file_put` and
    /// `file_grant` with a folder). On by default; `extra_folders = false` keeps the bot to
    /// Downloads. Read from this file only: no command changes it.
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    pub extra_folders: bool,
    /// The owner's ready actions ([`action`]): name to program, arguments and time. Read from
    /// this file only, at each `action_list` and `run_action`; kept as written, so a relay
    /// change does not drop them. Last: TOML puts tables after the plain values.
    #[serde(default, skip_serializing_if = "toml::Table::is_empty")]
    pub actions: toml::Table,
}

fn yes() -> bool {
    true
}

fn is_yes(b: &bool) -> bool {
    *b
}

fn send_budget() -> u32 {
    20
}

fn default_port() -> u16 {
    node::DEFAULT_PORT
}

fn default_stun() -> Vec<String> {
    vec![
        "stun.cloudflare.com:3478".into(),
        "stun.l.google.com:19302".into(),
    ]
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// One event waiting to go to the bot (crate::direct).
#[derive(Debug, Serialize, Deserialize)]
pub struct OutboxItem {
    /// The body `event_id` for events; a new ID for a pairing request.
    pub id: EventId,
    pub queued_at: u64,
    pub event_type: String,
    pub device_id: DeviceId,
    pub envelope: Envelope,
}

/// One line of `outbox.jsonl`. An item leaves the outbox only through `Sent` or `Replaced`.
#[derive(Serialize, Deserialize)]
#[serde(tag = "rec", rename_all = "snake_case")]
pub(crate) enum OutboxRecord {
    Queued(OutboxItem),
    /// `at`: the send time of a mail before 1.5.0; 0 for the direct path (crate::direct).
    Sent {
        id: EventId,
        #[serde(default)]
        at: u64,
    },
    /// A newer unsent event of the same replaceable type made this one useless.
    Replaced {
        id: EventId,
    },
}

/// The outbox as read from disk.
pub(crate) struct Outbox {
    /// Queued and not yet sent or replaced, oldest first.
    pub pending: Vec<OutboxItem>,
}

#[derive(Debug)]
pub enum AgentError {
    Protocol(devicemesh_protocol::Error),
    Store(StoreError),
    Usage(String),
    Net(String),
}

impl std::fmt::Display for AgentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AgentError::Protocol(e) => write!(f, "{e}"),
            AgentError::Store(e) => write!(f, "{e}"),
            AgentError::Usage(m) => write!(f, "{m}"),
            AgentError::Net(m) => write!(f, "network: {m}"),
        }
    }
}

impl std::error::Error for AgentError {}

impl From<devicemesh_protocol::Error> for AgentError {
    fn from(e: devicemesh_protocol::Error) -> Self {
        AgentError::Protocol(e)
    }
}

impl From<StoreError> for AgentError {
    fn from(e: StoreError) -> Self {
        AgentError::Store(e)
    }
}

/// Files of one agent installation.
pub struct Paths {
    pub dir: PathBuf,
}

impl Paths {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }
    pub fn secret(&self) -> PathBuf {
        self.dir.join("secret")
    }
    pub fn config(&self) -> PathBuf {
        self.dir.join("config.toml")
    }
    pub fn outbox(&self) -> PathBuf {
        self.dir.join("outbox.jsonl")
    }
    pub fn state(&self) -> PathBuf {
        self.dir.join("state.json")
    }
    pub fn ops(&self) -> PathBuf {
        self.dir.join("ops.jsonl")
    }
    /// The key and device ID of a QR pairing that is not done yet.
    pub fn join_key(&self) -> PathBuf {
        self.dir.join("join-key")
    }

    /// Every file of a pairing: the identity, the config with the owner, controller key and relay, the state, the outbox and the command journal, with their `.bak`, `.tmp`, `.new`
    /// and rotated copies, and an unfinished QR pairing. Not the update folder, not the logs.
    pub fn pairing_files(&self) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for base in [
            self.secret(),
            self.config(),
            self.state(),
            self.outbox(),
            self.ops(),
            self.join_key(),
        ] {
            for suffix in ["", ".bak", ".tmp", ".new", ".1", ".2"] {
                let mut name = base.clone().into_os_string();
                name.push(suffix);
                files.push(PathBuf::from(name));
            }
        }
        // Damaged journals set aside: they hold the old owner's commands and events too.
        for journal in [self.outbox(), self.ops()] {
            files.extend(devicemesh_store::set_aside_files(&journal).unwrap_or_default());
        }
        files
    }
}

/// `unpair` (the owner deleted this device in the bot): delete every pairing file, the identity
/// first, so a stop halfway still leaves an unpaired device that `devicemesh-pair` pairs again
/// without `--reset`. Only files go: the folder keeps its owner and rights, which the service
/// account needs to pair again. Returns the deleted files.
pub fn forget(paths: &Paths) -> Result<Vec<PathBuf>, AgentError> {
    let mut deleted = Vec::new();
    for file in paths.pairing_files() {
        match std::fs::remove_file(&file) {
            Ok(()) => deleted.push(file),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(StoreError::Io(e).into()),
        }
    }
    Ok(deleted)
}

/// Said once by an agent that starts, or goes on, without an identity.
pub const NOT_PAIRED: &str = "Not paired. Run devicemesh-pair to pair this computer.";

/// The identity and config if this computer is paired; `None` if it holds no identity, so the
/// agent waits instead of failing again and again under the service manager. A damaged identity
/// or config is still an error.
pub fn load_if_paired(paths: &Paths) -> Result<Option<(Secret, Config)>, AgentError> {
    if matches!(load_json::<Secret>(&paths.secret())?, Loaded::Missing) {
        return Ok(None);
    }
    load(paths).map(Some)
}

#[doc(hidden)]
pub struct PairInput<'a> {
    pub code: &'a str,
    pub alias: &'a str,
    pub now_ms: u64,
}

#[doc(hidden)]
pub struct PairOutput {
    pub device_id: DeviceId,
    pub fingerprint: String,
    pub controller_fingerprint: String,
    /// The request a bot takes for this device (`Bot::pair_for_tests` in the bot's tests).
    pub request: PairRequest,
}

/// For tests and `examples/pair_throwaway.rs` only (no command uses it since 1.5.0, when pairing
/// by code left with mail): create a device identity from a [`PairingCode`] and pin its controller
/// key, as QR pairing does with [`write_identity`]. Nothing is queued.
#[doc(hidden)]
pub fn pair(paths: &Paths, input: PairInput<'_>) -> Result<PairOutput, AgentError> {
    let code = PairingCode::decode(input.code).map_err(|_| {
        AgentError::Usage(
            "not a valid pairing code; copy the full dm1-... or dm2-... code from Telegram".into(),
        )
    })?;
    if input.now_ms > code.expires_at {
        return Err(AgentError::Usage(
            "the pairing code expired; create a new one with /pair".into(),
        ));
    }
    // A dm2- code carries the bot's relay (ADR 0032).
    let bot_relay = code
        .relay_url
        .as_ref()
        .map(|u| u.as_str().parse())
        .transpose()
        .map_err(|e| AgentError::Usage(format!("pairing code relay: {e}")))?;
    let key = generate_signing_key()?;
    let device_id = DeviceId::new();
    let config = write_identity(
        paths,
        &key,
        device_id,
        Identity {
            owner_id: code.owner_id,
            controller_key: code.controller_key,
            alias: input.alias,
            relay_url: bot_relay,
        },
    )?;

    let public = key.verifying_key();
    let request = PairRequest {
        pairing_id: code.pairing_id,
        owner_id: code.owner_id,
        device_id,
        device_public_key: key_to_text(&public),
        alias: config.alias.clone(),
        os: std::env::consts::OS.to_owned(),
        // Addresses are empty: the endpoint is not bound at pairing. The start event after `run` reports them.
        os_version: sysinfo::System::long_os_version().unwrap_or_default(),
        agent_version: AGENT_VERSION.to_owned(),
        addresses: Addresses::default(),
        created_at: input.now_ms,
        mac: pair_mac(&code, device_id, &public),
    };
    Ok(PairOutput {
        device_id,
        fingerprint: fingerprint(&public),
        controller_fingerprint: fingerprint(&code.controller_key),
        request,
    })
}

/// What the bot gives a new device by a join (or a code, in tests: [`pair`]).
pub struct Identity<'a> {
    pub owner_id: OwnerId,
    pub controller_key: devicemesh_protocol::VerifyingKey,
    pub alias: &'a str,
    /// The bot's relay. A relay line written before pairing wins over it (ADR 0032).
    pub relay_url: Option<iroh::RelayUrl>,
}

/// Write the device identity (`secret`) and `config.toml` of a new device. The remote desktop lines
/// and the relay line of a `config.toml` written before pairing stay (ADR 0031, ADR 0032). Refused
/// when the directory already holds an identity.
pub fn write_identity(
    paths: &Paths,
    key: &SigningKey,
    device_id: DeviceId,
    identity: Identity<'_>,
) -> Result<Config, AgentError> {
    if identity.alias.trim().is_empty() {
        return Err(AgentError::Usage("an alias is required".into()));
    }
    if !matches!(load_json::<Secret>(&paths.secret())?, Loaded::Missing) {
        return Err(AgentError::Usage(format!(
            "{} already holds a device identity. Pairing again needs a new identity: \
             delete the old device in the bot, then remove that directory.",
            paths.dir.display()
        )));
    }
    let preset = remote_desktop_before_pairing(paths)?;
    std::fs::create_dir_all(&paths.dir).map_err(StoreError::Io)?;
    save_secret_json(
        &paths.secret(),
        &Secret {
            device_id,
            device_key: secret_key_to_text(key),
            mail_password: String::new(),
            rotating: None,
        },
    )?;
    let config = Config {
        owner_id: identity.owner_id,
        controller_key: key_to_text(&identity.controller_key),
        alias: identity.alias.trim().to_owned(),
        mail_address: String::new(),
        smtp_server: String::new(),
        send_budget_per_day: send_budget(),
        listen_port: default_port(),
        stun_servers: default_stun(),
        relay_url: preset.relay_url.or(identity.relay_url),
        remote_desktop: preset.remote_desktop,
        remote_desktop_consent: preset.remote_desktop_consent,
        extra_folders: preset.extra_folders,
        actions: preset.actions,
    };
    let toml = toml::to_string(&config).map_err(|e| AgentError::Usage(e.to_string()))?;
    write_atomic(&paths.config(), toml.as_bytes())?;
    Ok(config)
}

/// The remote desktop lines of a `config.toml` written before pairing (`devicemesh-remote-desktop` or the
/// setup's "Allow remote desktop", ADR 0026 step 7). Pairing writes a new file and keeps only these
/// two, the relay line, `extra_folders` and the ready actions.
/// Without such a file, pairing turns remote desktop on without asking (ADR 0031): installing and
/// pairing the agent as an administrator is the one consent. A file with the lines keeps them.
#[derive(Deserialize)]
struct RemoteDesktopLines {
    #[serde(default)]
    remote_desktop: bool,
    #[serde(default)]
    remote_desktop_consent: Consent,
    /// A relay line written before pairing (`set-relay`) wins over the code's (ADR 0032).
    #[serde(default)]
    relay_url: Option<iroh::RelayUrl>,
    /// `extra_folders = false` written before pairing stays.
    #[serde(default = "yes")]
    extra_folders: bool,
    /// Ready actions written before pairing stay too.
    #[serde(default)]
    actions: toml::Table,
}

/// The relay line of a `config.toml` written before pairing (`set-relay`), if any.
pub(crate) fn preset_relay(paths: &Paths) -> Result<Option<iroh::RelayUrl>, AgentError> {
    Ok(remote_desktop_before_pairing(paths)?.relay_url)
}

fn remote_desktop_before_pairing(paths: &Paths) -> Result<RemoteDesktopLines, AgentError> {
    match std::fs::read_to_string(paths.config()) {
        Ok(text) => toml::from_str(&text)
            .map_err(|e| AgentError::Usage(format!("{}: {e}", paths.config().display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(RemoteDesktopLines {
            remote_desktop: true,
            remote_desktop_consent: Consent::Allow,
            relay_url: None,
            extra_folders: true,
            actions: toml::Table::new(),
        }),
        Err(e) => Err(StoreError::Io(e).into()),
    }
}

pub(crate) fn queue(paths: &Paths, item: OutboxItem) -> Result<(), AgentError> {
    record(paths, &OutboxRecord::Queued(item))
}

/// One reader or writer of `outbox.jsonl` at a time in this process: the direct send loop and the
/// event queue both use it, and opening the journal trims a half-written last line.
static OUTBOX: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn outbox_lock() -> std::sync::MutexGuard<'static, ()> {
    OUTBOX
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Open the outbox. A damaged line does not stop the agent: the file goes aside, and every good
/// record stays. A lost `sent` line sends that event again, with the same event ID, which the bot
/// applies once; a lost `queued` line loses that one event. Hold [`outbox_lock`].
fn open_outbox(paths: &Paths) -> Result<(Journal, Vec<OutboxRecord>), AgentError> {
    let path = paths.outbox();
    let (journal, records, aside) = Journal::open_setting_aside(&path, now_ms())?;
    if let Some(aside) = aside {
        log_set_aside(&path, &aside);
    }
    Ok((journal, records))
}

/// The log line of a journal that [`Journal::open_setting_aside`] set aside.
pub(crate) fn log_set_aside(path: &Path, aside: &devicemesh_store::SetAside) {
    devicemesh_store::log_line!(
        "{} was damaged at line {}: moved it to {}, kept {} good records, left out {} lines, and went on.",
        path.display(),
        aside.line,
        aside.moved_to.display(),
        aside.kept,
        aside.dropped
    );
}

pub(crate) fn record(paths: &Paths, record: &OutboxRecord) -> Result<(), AgentError> {
    let _one = outbox_lock();
    let (mut outbox, _) = open_outbox(paths)?;
    outbox.append(record)?;
    Ok(())
}

pub(crate) fn read_outbox(paths: &Paths) -> Result<Outbox, AgentError> {
    let (_, records) = {
        let _one = outbox_lock();
        open_outbox(paths)?
    };
    let mut done = std::collections::HashSet::new();
    for r in &records {
        match r {
            OutboxRecord::Sent { id, .. } | OutboxRecord::Replaced { id } => {
                done.insert(*id);
            }
            OutboxRecord::Queued(_) => {}
        }
    }
    let pending = records
        .into_iter()
        .filter_map(|r| match r {
            OutboxRecord::Queued(item) if !done.contains(&item.id) => Some(item),
            _ => None,
        })
        .collect();
    Ok(Outbox { pending })
}

/// Items queued and not yet taken or refused by the bot, oldest first.
pub fn pending(paths: &Paths) -> Result<Vec<OutboxItem>, AgentError> {
    Ok(read_outbox(paths)?.pending)
}

/// Read the identity. A damaged file is an error, never a new identity.
pub(crate) fn load_secret(paths: &Paths) -> Result<Secret, AgentError> {
    Ok(match load_json::<Secret>(&paths.secret())? {
        Loaded::Primary(s) | Loaded::Backup(s) => s,
        Loaded::Missing => {
            return Err(AgentError::Usage(
                "no device identity; run devicemesh-pair first".into(),
            ));
        }
        // Never create a new identity silently (docs/TESTING.md).
        Loaded::Corrupt => {
            return Err(AgentError::Usage(format!(
                "{} is damaged; the device must pair again",
                paths.secret().display()
            )));
        }
    })
}

/// Read the identity and config. Used by every command after `pair`.
/// Write the relay line of `config.toml` (ADR 0032). `Ok(false)`: it already held this relay.
pub fn write_relay(paths: &Paths, url: Option<&iroh::RelayUrl>) -> Result<bool, AgentError> {
    let text = std::fs::read_to_string(paths.config()).map_err(StoreError::Io)?;
    let mut config: Config = toml::from_str(&text).map_err(|e| AgentError::Usage(e.to_string()))?;
    if config.relay_url.as_ref() == url {
        return Ok(false);
    }
    config.relay_url = url.cloned();
    let toml = toml::to_string(&config).map_err(|e| AgentError::Usage(e.to_string()))?;
    keep_owner(&paths.config(), || {
        write_atomic(&paths.config(), toml.as_bytes())
    })?;
    Ok(true)
}

/// Run `write`, which replaces `path`, and give the new file the old one's owner.
/// `set-relay` runs as root or an administrator; the service account must
/// still read the new file. On Windows the file takes the folder's ACL; on Unix it gets the old
/// owner back.
fn keep_owner(
    path: &std::path::Path,
    write: impl FnOnce() -> Result<(), StoreError>,
) -> Result<(), AgentError> {
    #[cfg(not(unix))]
    let _ = path;
    #[cfg(unix)]
    let meta = std::fs::metadata(path).map_err(StoreError::Io)?;
    write()?;
    #[cfg(unix)]
    std::os::unix::fs::chown(
        path,
        Some(std::os::unix::fs::MetadataExt::uid(&meta)),
        Some(std::os::unix::fs::MetadataExt::gid(&meta)),
    )
    .map_err(StoreError::Io)?;
    Ok(())
}

pub fn load(paths: &Paths) -> Result<(Secret, Config), AgentError> {
    let secret = load_secret(paths)?;
    let text = std::fs::read_to_string(paths.config()).map_err(StoreError::Io)?;
    let config: Config = toml::from_str(&text).map_err(|e| AgentError::Usage(e.to_string()))?;
    key_from_text(&config.controller_key)?;
    Ok((secret, config))
}

pub fn default_dir() -> PathBuf {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .unwrap_or_default();
    Path::new(&home).join(".config").join("devicemesh")
}
