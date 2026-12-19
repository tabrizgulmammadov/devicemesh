//! `devicemesh-bot`: the owner's Telegram bot and controller.

mod app;
pub mod backup;
mod commands;
mod controller_key;
pub mod desktop;
pub mod dial;
mod journal;
pub mod live;
pub mod mail;
pub mod menu;
pub mod outbox;
mod pairing;
pub mod registry;
mod relay;
pub mod relay_access;
pub mod release;
mod results;
pub mod screen;
pub mod selfupdate;
mod setup;
mod state;
pub mod telegram;
mod text;
mod updates;

pub use app::{AppAction, Live, WebEvent};
pub(crate) use journal::Record;
pub use setup::*;
pub use state::{STATE_SCHEMA_VERSION, State};

use devicemesh_protocol::{
    CommandId, DeviceId, Op, OwnerId, PairingCode, PairingId, SigningKey, VerifyingKey,
    key_from_text,
};
use devicemesh_store::Journal;
use journal::snapshot;
use registry::AuthState;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use text::alias;

/// The `/start` link works once and for this long (ADR 0004).
pub const START_TOKEN_TTL_MS: u64 = 10 * 60 * 1000;

/// The first agent version that knows `set_relay` (ADR 0032).
pub const RELAY_AGENT_VERSION: &str = "0.1.8";

/// A pairing code works once and for this long (ADR 0004).
pub const PAIRING_TTL_MS: u64 = 10 * 60 * 1000;

/// How long a restart or shutdown question waits for the owner's confirm tap.
pub const CONFIRM_TTL_MS: u64 = 2 * 60 * 1000;

/// After an update, the bot reads the agent version this often (ADR 0024).
pub const UPDATE_CHECK_MS: u64 = 3 * 60 * 1000;

/// No `Hello` with the new version this long after the update: the bot says so (ADR 0024).
pub const UPDATE_WAIT_MS: u64 = 20 * 60 * 1000;

pub const HELP: &str = "DeviceMesh bot. Everything is in the app: tap Open DeviceMesh \
under the message field. If the page is down, send /menu: every action is a button there.\n\
Text commands also work:\n\
/menu: buttons for every device and action, in this chat\n\
/pair: create a code that pairs one new device\n\
/approve DEVICE-ID: approve a paired device after you compare the fingerprint\n\
/devices: list the devices\n\
/status NAME, /uptime NAME, /netdiag NAME, /publicip NAME: ask the device directly\n\
/connect NAME: open a connection and show its path and round-trip time\n\
/restart NAME, /shutdown NAME: the bot asks first, then you tap the confirm button\n\
/rotatekey NAME: give a device a new key; the bot asks first\n\
/update NAME X.Y.Z: install a signed release on a device; the bot asks first\n\
/updatebot: update this bot to the newest release now\n\
/revoke NAME: revoke a device\n\
/viewer: list your remote desktop viewers; /viewer add CODE, /viewer revoke FINGERPRINT\n\
/desktop NAME: view the screen in DeviceMesh Viewer; /desktop NAME control asks first, \
/desktop NAME stop ends a session\n\
/help: show this text";

/// The answer to `/start` and to any text that is not a command, when a Mini App page is set
/// (ADR 0030). Telegram cannot open the page without a tap, so the text points to the button.
pub const APP_ONLY: &str = "Everything is in the DeviceMesh app. Tap Open DeviceMesh \
under the message field.";

/// Bot profile (`devicemesh-bot profile`). Limits from the Bot API: name 64, short 120, description 512.
/// ADR 0031: macOS lets only its owner allow screen capture and input.
pub const MAC_SCREEN_NOTE: &str = "\n\nFor the screen on this Mac: once, in System Settings > \
Privacy & Security, turn on devicemesh-desktop under Screen Recording and under Accessibility.";

pub const PROFILE_NAME: &str = "DeviceMesh";
pub const PROFILE_SHORT: &str = "Manage your own Windows, Linux and macOS devices from Telegram. Private: answers only its owner.";
pub const PROFILE_DESCRIPTION: &str = "DeviceMesh. Connect. Control. Anywhere.\n\n\
This bot controls the devices of one owner: list, status, uptime, network diagnostics, \
public IP, restart and shutdown. Each device runs devicemesh-agent. Commands are signed \
and go directly to the device.\n\n\
This is a private bot. It answers only the Telegram account that set it up and ignores everyone else.";

/// Command menu, shown only in the owner's chat. Every entry is a command that `handle` knows.
pub const COMMANDS: [(&str, &str); 18] = [
    ("menu", "Buttons for every device and action"),
    ("devices", "List your devices"),
    ("status", "Status of a device: /status NAME"),
    ("uptime", "Uptime of a device: /uptime NAME"),
    ("netdiag", "Network diagnostics: /netdiag NAME"),
    ("publicip", "Public IP of a device: /publicip NAME"),
    ("connect", "Test the connection path: /connect NAME"),
    ("restart", "Restart a device (asks to confirm)"),
    ("shutdown", "Shut down a device (asks to confirm)"),
    ("rotatekey", "Give a device a new key (asks to confirm)"),
    (
        "update",
        "Update a device: /update NAME X.Y.Z (asks to confirm)",
    ),
    ("updatebot", "Update this bot to the newest release"),
    ("pair", "Create a code to pair one new device"),
    ("approve", "Approve a paired device: /approve DEVICE-ID"),
    ("revoke", "Revoke a device: /revoke NAME"),
    (
        "desktop",
        "Remote desktop: /desktop NAME [view|control|stop]",
    ),
    ("viewer", "Your viewers: /viewer, /viewer add CODE"),
    ("help", "Show help"),
];

pub fn install_crypto() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

/// One command to send after [`Bot::handle`]: the dial is async and can take
/// [`dial::TIMEOUT`], so the caller runs it and returns the outcome to [`Bot::finish_dial`].
pub struct Dial {
    pub chat_id: i64,
    pub command_id: CommandId,
    pub op: Op,
    pub target: dial::Target,
    /// Results from this device that the journal now holds; the device drops them from `Hello`.
    pub ack: Vec<CommandId>,
    /// From `/connect`: a read-only `uptime` whose reply shows the path, not the uptime.
    pub probe: bool,
    /// A quiet `uptime` that only reads the agent version after an update (ADR 0024).
    pub version_check: bool,
    /// The controller key the device pins: the caller dials with this key.
    pub controller: VerifyingKey,
    /// Some: a controller key change is open and the device still pins `controller`. The caller
    /// first moves it to this key, then dials with it (ADR 0019).
    pub switch_to: Option<VerifyingKey>,
    /// From the device page's Refresh: the menu message (chat, message) that shows the answer,
    /// redrawn in place of a new message.
    pub menu: Option<(i64, i64)>,
}

/// An update the device took and has not shown in `Hello` yet (ADR 0024).
struct PendingUpdate {
    version: devicemesh_release::Version,
    chat_id: i64,
    next_check: u64,
    give_up: u64,
    /// A version check dial is out: no second one, and no give-up before it ends.
    checking: bool,
}

/// A new text for an operation message, after [`Bot::finish_dial`] or [`Bot::late_results`].
#[derive(Debug, PartialEq, Eq)]
pub struct Edit {
    pub chat_id: i64,
    pub message_id: i64,
    pub text: String,
}

/// Buttons under one reply (ADR 0013, ADR 0018).
#[derive(Debug, PartialEq, Eq)]
pub enum Keys {
    /// The Mini App button only.
    App,
    /// Reply keyboard buttons that send these exact commands, above the Mini App button.
    /// The confirm step of a typed restart or shutdown (the text fallback, ADR 0018).
    Commands(Vec<String>),
    /// An inline button that copies the pairing code in Telegram, so the page never sees it.
    Copy(String),
    /// Menu buttons (ADR 0025): rows of `(label, callback data)`.
    Inline(Vec<Vec<(String, String)>>),
}

/// The outcome of the last command to one device, for the Mini App snapshot.
/// The output stays in the chat: the page gets display fields only (ADR 0011).
struct LastResult {
    op: Op,
    outcome: &'static str,
    at: u64,
}

/// The bot's view of its journal (owner binding, Telegram read position,
/// device decisions) and the device state.
pub struct Bot {
    journal: Journal,
    paths: Paths,
    controller_key: VerifyingKey,
    /// The new controller key while a change is open (ADR 0019).
    new_controller: Option<VerifyingKey>,
    /// Devices that could not take the new controller key at this bot run: told once.
    switch_failed: HashSet<DeviceId>,
    pub owner_id: OwnerId,
    pub owner_user: Option<i64>,
    /// The viewer key of the Mini App screen (ADR 0031), set when the live endpoint runs.
    pub web_viewer: Option<String>,
    /// Grants to the Mini App screen that finished, for the main loop.
    web_events: Vec<WebEvent>,
    /// Hash and expiry of the open `/start` token.
    start: Option<(String, u64)>,
    last_update_id: Option<i64>,
    /// Updates from anyone but the owner in a private chat. Logged as a number only.
    pub ignored: u64,
    pub state: State,
    /// True if both state files were damaged and the state came from the journal only.
    pub rebuilt: bool,
    /// Open pairing codes. In memory only, so the secret never reaches the disk;
    /// a restart closes them and the owner sends /pair again.
    pairing: Vec<PairingCode>,
    /// The chat message that shows each code: `(pairing ID, chat, message ID)`.
    /// Deleted when the code closes. A bot restart forgets them; the code is useless then.
    code_messages: Vec<(PairingId, i64, i64)>,
    dials: Vec<Dial>,
    keys: Keys,
    last: HashMap<DeviceId, LastResult>,
    /// Restart and shutdown without a final result: a later result from `Hello` or an email closes them.
    open_power: HashMap<CommandId, (DeviceId, Op)>,
    /// Key rotations the bot sent and has not applied: only these may change a device key (ADR 0019).
    rotations: HashMap<CommandId, DeviceId>,
    /// The message that shows each open restart or shutdown: `(chat, message ID)`. From the journal.
    op_messages: HashMap<CommandId, (i64, i64)>,
    /// Operation messages to edit with their final result. The caller takes them.
    edits: Vec<Edit>,
    /// Results each device sent in `Hello` and the journal holds, for the next `Ack`.
    to_ack: HashMap<DeviceId, Vec<CommandId>>,
    /// Commands sent before the last bot stop that have no `CommandDone`: the stop cut their dial.
    unfinished: Vec<(CommandId, DeviceId, Op)>,
    /// Updates the bot sent whose new version no `Hello` showed yet (ADR 0024). In memory:
    /// a bot restart forgets them, and the next answer of the device still shows its version.
    updates: HashMap<DeviceId, PendingUpdate>,
    /// The last restart or shutdown question and its expiry. In memory: a bot restart asks again.
    confirm: Option<(DeviceId, Op, u64)>,
    /// The last question from a menu button and its expiry (ADR 0025). In memory too.
    tap_confirm: Option<(menu::Act, DeviceId, u64)>,
    /// The last `/viewer add` question: the viewer key and its expiry. In memory.
    viewer_ask: Option<(String, u64)>,
    /// The last `/desktop NAME control` question: device, viewer key, expiry. In memory.
    desktop_ask: Option<(DeviceId, String, u64)>,
    /// The newest release the bot saw in `devicemesh-releases` ([`release::latest`]).
    pub latest_release: Option<devicemesh_release::Version>,
    /// The owner asked the bot to update itself to this version; the caller takes it
    /// ([`Bot::take_self_update`]).
    self_update: Option<devicemesh_release::Version>,
    /// Menu edits and press answers for the caller.
    taps: Vec<menu::TapAnswer>,
    /// Menu messages to redraw after a dial (the device page's Refresh).
    redraws: Vec<menu::MenuView>,
    /// The owner's opt-in relay from the config. Set: each reply names the path, direct or relay.
    pub relay: Option<iroh::RelayUrl>,
    /// Devices that got `set_relay` since the bot started, so each gets it once (ADR 0032).
    relay_pushed: HashSet<DeviceId>,
    /// The mailbox that the bot reads, from the config. The pairing code message names it,
    /// because a device that sends to another mailbox is never seen.
    pub mailbox: Option<String>,
    /// When the bot last read the mailbox without an error. In memory; the page shows it.
    pub mail_checked_at: Option<u64>,
    /// A Mini App page is set (`miniapp_url`): the chat shows only its button (ADR 0030).
    pub app: bool,
    /// The controller signing keys, to sign viewer links (threat T31). In memory only: the caller
    /// sets them from the secret file with [`Bot::set_link_keys`].
    link_keys: Vec<SigningKey>,
}

impl Bot {
    /// Replay the journal. A damaged journal stops the bot (ADR 0008).
    pub fn open(paths: &Paths) -> Result<Self, BotError> {
        let (journal, records) = Journal::open::<Record>(&paths.journal())?;
        let mut owner_id = None;
        let mut controller = None;
        let mut new_controller = None;
        let mut decisions = Vec::new();
        let mut owner_user = None;
        let mut start = None;
        let mut last_update_id: Option<i64> = None;
        let mut open_power = HashMap::new();
        let mut rotations = HashMap::new();
        let mut op_messages = HashMap::new();
        let mut unfinished = Vec::new();
        for r in records {
            match r {
                Record::Init {
                    owner_id: o,
                    controller_public_key,
                } => {
                    owner_id = Some(o);
                    controller = Some(controller_public_key);
                }
                Record::StartToken { hash, expires_at } => start = Some((hash, expires_at)),
                Record::OwnerBound {
                    telegram_user_id, ..
                } => {
                    owner_user = Some(telegram_user_id);
                    start = None;
                }
                Record::Update { update_id } => {
                    last_update_id = last_update_id.max(Some(update_id));
                }
                Record::CommandSent {
                    update_id,
                    command_id,
                    device_id,
                    op,
                    ..
                } => {
                    last_update_id = last_update_id.max(Some(update_id));
                    if op.is_power() {
                        open_power.insert(command_id, (device_id, op));
                    }
                    if op == Op::RotateKey {
                        rotations.insert(command_id, device_id);
                    }
                    unfinished.push((command_id, device_id, op));
                }
                Record::OpMessage {
                    command_id,
                    chat_id,
                    message_id,
                } => {
                    op_messages.insert(command_id, (chat_id, message_id));
                }
                Record::CommandDone {
                    command_id, result, ..
                } => {
                    unfinished.retain(|(id, ..)| *id != command_id);
                    if result.is_ok_and(|r| r.state.is_final()) {
                        open_power.remove(&command_id);
                        rotations.remove(&command_id);
                    }
                }
                Record::KeyRotated { ref rotation, .. } => {
                    rotations.remove(&rotation.command_id);
                    decisions.push(r);
                }
                Record::ControllerRotationStarted { new_public_key, .. } => {
                    new_controller = Some(new_public_key);
                }
                Record::ControllerRotationFinished {
                    ref new_public_key, ..
                } => {
                    controller = Some(new_public_key.clone());
                    new_controller = None;
                    decisions.push(r);
                }
                r => decisions.push(r),
            }
        }
        op_messages.retain(|id, _| open_power.contains_key(id));
        let (Some(owner_id), Some(controller)) = (owner_id, controller) else {
            return Err(BotError::Usage(
                "no bot identity; run `devicemesh-bot init` first".into(),
            ));
        };
        let (mut state, rebuilt) = State::load(paths, owner_id)?;
        // The journal wins over the state files, so an old state.json.bak cannot undo a /revoke (ADR 0008).
        // An error here means the state already holds the decision.
        for r in decisions {
            let registry = &mut state.registry;
            let _ = match r {
                Record::DevicePending { request, .. } => registry.add_pending(&request),
                Record::DeviceApproved { device_id, at } => {
                    registry.approve(device_id, at).map(drop)
                }
                Record::DeviceRevoked { device_id, .. } => registry.revoke(device_id),
                Record::KeyRotated {
                    device_id,
                    rotation,
                    seq,
                    ..
                } => registry.rotate_key(device_id, &rotation, seq).map(drop),
                Record::ControllerKeySwitched {
                    device_id,
                    public_key,
                    ..
                } => registry.set_controller_key(device_id, &public_key),
                Record::ControllerRotationFinished {
                    old_public_key,
                    stranded,
                    ..
                } => {
                    for id in stranded {
                        let _ = registry.set_controller_key(id, &old_public_key);
                    }
                    Ok(())
                }
                Record::ViewerAdded { key, at } => {
                    state.add_viewer(&key, at);
                    Ok(())
                }
                Record::ViewerRevoked { key, .. } => {
                    state.remove_viewer(&key);
                    Ok(())
                }
                _ => Ok(()),
            };
        }
        let mut bot = Self {
            journal,
            paths: Paths::new(paths.dir.clone()),
            controller_key: key_from_text(&controller)?,
            new_controller: new_controller.as_deref().map(key_from_text).transpose()?,
            switch_failed: HashSet::new(),
            link_keys: Vec::new(),
            owner_id,
            owner_user,
            web_viewer: None,
            web_events: Vec::new(),
            start,
            last_update_id,
            ignored: 0,
            state,
            rebuilt,
            pairing: Vec::new(),
            code_messages: Vec::new(),
            dials: Vec::new(),
            keys: Keys::App,
            last: HashMap::new(),
            open_power,
            rotations,
            op_messages,
            edits: Vec::new(),
            to_ack: HashMap::new(),
            unfinished,
            confirm: None,
            tap_confirm: None,
            viewer_ask: None,
            desktop_ask: None,
            latest_release: None,
            self_update: None,
            updates: HashMap::new(),
            taps: Vec::new(),
            redraws: Vec::new(),
            relay: None,
            relay_pushed: HashSet::new(),
            mailbox: None,
            mail_checked_at: None,
            app: false,
        };
        bot.rotate_if_full()?;
        Ok(bot)
    }

    /// Rotate the journal at 1 MiB (ADR 0008). The new file starts with the records that
    /// [`Bot::open`] still needs, so the old files are for the audit only.
    fn rotate_if_full(&mut self) -> Result<(), BotError> {
        if !self.journal.is_full()? {
            return Ok(());
        }
        let (_, records) = Journal::open::<Record>(self.journal.path())?;
        self.journal.rotate(&snapshot(records))?;
        Ok(())
    }

    /// Buttons for the reply that [`Bot::handle`] or [`Bot::accept_pair`] just returned.
    pub fn take_keys(&mut self) -> Keys {
        std::mem::replace(&mut self.keys, Keys::App)
    }

    /// The device's authorization, or None for a device the registry does not know.
    pub(crate) fn auth(&self, id: DeviceId) -> Option<AuthState> {
        self.state.registry.get(id).map(|d| d.auth)
    }

    pub fn name(&self, id: DeviceId) -> String {
        self.state
            .registry
            .get(id)
            .map_or_else(|| id.to_string(), alias)
    }
}

pub fn default_dir() -> PathBuf {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .unwrap_or_default();
    Path::new(&home).join(".config").join("devicemesh-bot")
}
