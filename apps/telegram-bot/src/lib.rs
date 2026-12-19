//! `devicemesh-bot`: the owner's Telegram bot and controller.

pub mod backup;
pub mod desktop;
pub mod dial;
pub mod live;
pub mod mail;
pub mod menu;
pub mod outbox;
pub mod registry;
pub mod relay_access;
pub mod release;
pub mod screen;
pub mod selfupdate;
mod setup;
pub mod telegram;

pub use setup::*;

use devicemesh_protocol::{
    CommandId, DeviceId, Envelope, Error as ProtocolError, KeyRotation, Op, OpResult, OpState,
    OwnerId, PairRequest, PairingCode, PairingId, Reject, RelayText, SigningKey, VerifyingKey,
    ViewerLink, bytes_to_text, fingerprint, key_from_text, key_to_text, random_bytes,
};
use devicemesh_store::{Journal, Loaded, load_json, save_json};
use registry::{AuthState, DeviceRecord};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use telegram::Update;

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

pub const STATE_SCHEMA_VERSION: u32 = 1;

/// `state.json`: a cache that can be rebuilt from the mailbox (ADR 0008).
/// The registry and the read position are saved together, so a crash never
/// moves the position past an event that the registry does not hold.
#[derive(Serialize, Deserialize)]
pub struct State {
    pub schema_version: u32,
    pub mail: Option<mail::MailPos>,
    pub registry: registry::Registry,
    /// The viewer apps the owner added (ADR 0026). Absent in files of older bots.
    #[serde(default)]
    pub viewers: Vec<desktop::Viewer>,
}

impl State {
    /// Load the state. Both files damaged: start empty and read the whole mailbox
    /// again; the second value is then true. [`Bot::open`] then replays the
    /// device decisions from the journal into it.
    pub fn load(paths: &Paths, owner_id: OwnerId) -> Result<(Self, bool), BotError> {
        let fresh = || Self {
            schema_version: STATE_SCHEMA_VERSION,
            mail: None,
            registry: registry::Registry::new(owner_id),
            viewers: Vec::new(),
        };
        match load_json::<Self>(&paths.state())? {
            Loaded::Primary(s) | Loaded::Backup(s) if s.schema_version > STATE_SCHEMA_VERSION => {
                Err(BotError::Usage(format!(
                    "{} has schema version {}; this bot knows {STATE_SCHEMA_VERSION}. Use a newer bot.",
                    paths.state().display(),
                    s.schema_version
                )))
            }
            Loaded::Primary(s) | Loaded::Backup(s) if s.registry.owner_id == Some(owner_id) => {
                Ok((s, false))
            }
            Loaded::Primary(_) | Loaded::Backup(_) => Err(BotError::Usage(format!(
                "{} belongs to another owner ID",
                paths.state().display()
            ))),
            Loaded::Missing => Ok((fresh(), false)),
            Loaded::Corrupt => Ok((fresh(), true)),
        }
    }

    pub fn save(&self, paths: &Paths) -> Result<(), BotError> {
        Ok(save_json(&paths.state(), self)?)
    }
}

/// One line of `journal.jsonl`. Security decisions are written here first (ADR 0008).
#[derive(Serialize, Deserialize)]
#[serde(tag = "rec", rename_all = "snake_case")]
enum Record {
    Init {
        owner_id: OwnerId,
        controller_public_key: String,
    },
    /// SHA-256 of a one-time `/start` token. The token itself is never stored.
    StartToken {
        hash: String,
        expires_at: u64,
    },
    OwnerBound {
        telegram_user_id: i64,
        at: u64,
    },
    /// Written before the next `getUpdates` offset confirms the update (ADR 0006).
    Update {
        update_id: i64,
    },
    /// A pairing request that matched an open code. The code itself is never stored.
    DevicePending {
        request: Box<PairRequest>,
        at: u64,
    },
    DeviceApproved {
        device_id: DeviceId,
        at: u64,
    },
    DeviceRevoked {
        device_id: DeviceId,
        at: u64,
    },
    /// Written before the dial. Its update counts as handled, so a crash never sends it twice.
    CommandSent {
        update_id: i64,
        command_id: CommandId,
        device_id: DeviceId,
        op: Op,
        at: u64,
    },
    /// The chat message that shows a restart or shutdown. Its final result edits it.
    OpMessage {
        command_id: CommandId,
        chat_id: i64,
        message_id: i64,
    },
    /// The device's signed answer, or why there was none.
    CommandDone {
        command_id: CommandId,
        result: Result<Box<OpResult>, String>,
        at: u64,
    },
    /// A device key rotation that the bot checked (ADR 0019). The old key signs events up to `seq`.
    KeyRotated {
        device_id: DeviceId,
        rotation: Box<KeyRotation>,
        seq: u64,
        at: u64,
    },
    /// `rotate-controller-key`: new pairing codes carry this key; each device moves to it
    /// at its next dial (ADR 0019).
    ControllerRotationStarted {
        new_public_key: String,
        at: u64,
    },
    /// `device_id` pins `public_key` as its controller key now.
    ControllerKeySwitched {
        device_id: DeviceId,
        public_key: String,
        at: u64,
    },
    /// The old controller key is gone. `stranded` devices still pinned it: they must pair again.
    ControllerRotationFinished {
        old_public_key: String,
        new_public_key: String,
        stranded: Vec<DeviceId>,
        at: u64,
    },
    /// The owner said Yes to this viewer key (ADR 0026). Only such keys are named in a grant.
    ViewerAdded {
        key: String,
        at: u64,
    },
    ViewerRevoked {
        key: String,
        at: u64,
    },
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
                    last_update_id = Some(last_update_id.map_or(update_id, |l| l.max(update_id)));
                }
                Record::CommandSent {
                    update_id,
                    command_id,
                    device_id,
                    op,
                    ..
                } => {
                    last_update_id = Some(last_update_id.map_or(update_id, |l| l.max(update_id)));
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

    /// Notes for the commands whose dial the last bot stop cut off. Each gets a `CommandDone`,
    /// so the next start does not report it again. A restart or shutdown stays open:
    /// a later result from `Hello` or an email still closes it.
    pub fn interrupted(&mut self, now_ms: u64) -> Result<Vec<String>, BotError> {
        let mut notes = Vec::new();
        for (command_id, device, op) in std::mem::take(&mut self.unfinished) {
            self.journal.append(&Record::CommandDone {
                command_id,
                result: Err("the bot stopped during the dial".into()),
                at: now_ms,
            })?;
            let (name, op_text) = (self.name(device), op_name(op));
            notes.push(if op.is_power() {
                format!(
                    "{name} {op_text}: the bot stopped while it sent the command. \
                     I report the result if the device sends one."
                )
            } else {
                format!(
                    "{name} {op_text}: no answer. The bot stopped while it sent the command. \
                     Send it again if you need the result."
                )
            });
        }
        Ok(notes)
    }

    /// Commands that [`Bot::handle`] journaled and the caller must now send.
    pub fn take_dials(&mut self) -> Vec<Dial> {
        std::mem::take(&mut self.dials)
    }

    /// True while a restart or shutdown waits for its final result. Its reply is then the
    /// operation message: send it with [`outbox::Outbox::push_op`] and pass its ID to [`Bot::op_message`].
    pub fn awaits_result(&self, command_id: CommandId) -> bool {
        self.open_power.contains_key(&command_id)
    }

    /// Journal the message that shows an open restart or shutdown, so its final result
    /// edits it, also after a bot restart. A closed command gets nothing.
    pub fn op_message(
        &mut self,
        command_id: CommandId,
        chat_id: i64,
        message_id: i64,
    ) -> Result<(), BotError> {
        if !self.awaits_result(command_id) {
            return Ok(());
        }
        self.journal.append(&Record::OpMessage {
            command_id,
            chat_id,
            message_id,
        })?;
        self.op_messages.insert(command_id, (chat_id, message_id));
        Ok(())
    }

    /// Operation messages to edit. Telegram sends no notification for an edit, so the
    /// result also goes out as a new note.
    pub fn take_edits(&mut self) -> Vec<Edit> {
        std::mem::take(&mut self.edits)
    }

    /// The newest release, if it is newer than this bot.
    pub fn bot_update_offer(&self) -> Option<devicemesh_release::Version> {
        let running = devicemesh_release::Version::parse(selfupdate::BOT_VERSION)?;
        self.latest_release.filter(|v| *v > running)
    }

    /// `/updatebot` and the menu button: ask the caller to update the bot to the newest release.
    /// `None`: asked; the caller says "Updating the bot to X". Otherwise the reply says why not.
    fn ask_self_update(&mut self) -> Option<String> {
        if let Some(v) = self.bot_update_offer() {
            self.self_update = Some(v);
            return None;
        }
        let running = selfupdate::BOT_VERSION;
        Some(match self.latest_release {
            Some(v) => format!(
                "The bot runs {running}. The newest release is {v}, so there is nothing to update."
            ),
            None => format!(
                "The bot runs {running}. No newer release is known yet: the bot reads \
                 devicemesh-releases at start and every 6 hours."
            ),
        })
    }

    /// The version the owner asked the bot to update itself to, once.
    pub fn take_self_update(&mut self) -> Option<devicemesh_release::Version> {
        self.self_update.take()
    }

    /// Buttons for the reply that [`Bot::handle`] or [`Bot::accept_pair`] just returned.
    pub fn take_keys(&mut self) -> Keys {
        std::mem::replace(&mut self.keys, Keys::App)
    }

    /// Journal the outcome of one dial and return the reply text. Results the device kept in
    /// `Hello` are journaled too and added to the reply.
    pub fn finish_dial(
        &mut self,
        dial: &Dial,
        answer: Result<dial::Answer, dial::DialError>,
        now_ms: u64,
    ) -> Result<String, BotError> {
        let device = dial.target.device_id;
        let name = self.name(device);
        let mut path = None;
        // The command left the bot and no result came: the installer may have stopped the agent.
        let no_result = matches!(answer, Err(dial::DialError::NoResult(_)));
        let (result, mut lines, (outcome, text)) = match answer {
            Err(dial::DialError::NoResult(e)) if dial.probe => (
                Err(e.clone()),
                Vec::new(),
                (
                    "uncertain",
                    format!("{name}: connected, then no answer came ({e}). Send /connect again."),
                ),
            ),
            Err(e) => {
                let said = describe_no_answer(&name, dial.op, &e);
                (Err(e.to_string()), Vec::new(), said)
            }
            Ok(a) => {
                if self.relay.is_some() && !dial.probe {
                    path = match a.path {
                        dial::Path::Direct(_) => Some("Path: direct."),
                        dial::Path::Relay => Some("Path: relay."),
                        dial::Path::Unknown => None,
                    };
                }
                let probe = dial
                    .probe
                    .then(|| ("ok", describe_path(&name, a.path, a.rtt_ms)));
                self.state
                    .registry
                    .accept_hello(device, a.seq, &a.agent_version);
                if let Some(info) = &a.display
                    && self
                        .state
                        .registry
                        .accept_display(device, a.seq, info.clone(), now_ms)
                {
                    // A cache like the rest of the registry, saved so "seen" survives a restart.
                    self.state.save(&self.paths)?;
                }
                let mut lines = Vec::new();
                lines.extend(self.update_arrived(device, &a.agent_version));
                for r in &a.unacked {
                    let ack = self.to_ack.entry(device).or_default();
                    if !ack.contains(&r.command_id) {
                        ack.push(r.command_id);
                    }
                    lines.extend(self.late_result(device, r, now_ms)?);
                }
                self.push_relay(dial, &a, now_ms)?;
                let said = probe.unwrap_or_else(|| describe(&name, &a.result));
                (Ok(a.result), lines, said)
            }
        };
        // A push that did not arrive goes again at the next contact.
        if matches!(dial.op, Op::SetRelay(_)) && result.is_err() {
            self.relay_pushed.remove(&device);
        }
        if let Ok(r) = &result
            && r.state.is_final()
        {
            self.open_power.remove(&dial.command_id);
            self.op_messages.remove(&dial.command_id);
        }
        let text = match &result {
            Err(_) if self.is_web_grant(dial.op) => {
                self.web_events.push(WebEvent::Failed(device, text));
                String::new()
            }
            Ok(r) if matches!(r.op, Op::DesktopGrant(_) | Op::DesktopStop) => {
                self.desktop_answer(dial, r).unwrap_or(text)
            }
            Ok(r) if r.op == Op::RotateKey => match &r.state {
                OpState::KeyRotated { rotation } => self
                    .key_rotated(device, rotation, r.seq, now_ms)?
                    .unwrap_or(text),
                _ => {
                    self.rotations.remove(&dial.command_id);
                    text
                }
            },
            _ => text,
        };
        let started = match &result {
            Ok(r) => matches!(r.state, OpState::Completed { .. }),
            Err(_) => no_result,
        };
        self.journal.append(&Record::CommandDone {
            command_id: dial.command_id,
            result: result.map(Box::new),
            at: now_ms,
        })?;
        if dial.version_check {
            if let Some(u) = self.updates.get_mut(&device) {
                u.checking = false;
                u.next_check = now_ms + UPDATE_CHECK_MS;
            }
            return Ok(lines.join("\n\n"));
        }
        if let (Op::Update(version), true) = (dial.op, started) {
            self.updates.insert(
                device,
                PendingUpdate {
                    version,
                    chat_id: dial.chat_id,
                    next_check: now_ms + UPDATE_CHECK_MS,
                    give_up: now_ms + UPDATE_WAIT_MS,
                    checking: false,
                },
            );
            lines.push(format!(
                "I check the version of {name} every few minutes and tell you when it runs {version}."
            ));
        }
        self.last.insert(
            device,
            LastResult {
                op: dial.op,
                outcome,
                at: now_ms,
            },
        );
        if let Some((chat_id, message_id)) = dial.menu {
            let (text, keys) = self.menu_device(device, Some(text), now_ms);
            self.redraws.push(menu::MenuView {
                chat_id,
                message_id,
                text,
                keys,
            });
            return Ok(lines.join("\n\n"));
        }
        lines.insert(0, text);
        if let Some(path) = path {
            lines.insert(1, path.to_owned());
        }
        Ok(lines.join("\n\n"))
    }

    /// Menu messages that a finished dial redraws, for the caller to edit.
    pub fn take_redraws(&mut self) -> Vec<menu::MenuView> {
        std::mem::take(&mut self.redraws)
    }

    /// `true` when the device last reported an agent of version `first` or later.
    fn agent_at_least(&self, id: DeviceId, first: &str) -> bool {
        self.state
            .registry
            .get(id)
            .and_then(|d| d.agent_version.as_ref())
            .and_then(|f| devicemesh_release::Version::parse(&f.value))
            .zip(devicemesh_release::Version::parse(first))
            .is_some_and(|(running, first)| running >= first)
    }

    /// The note for an update that a `Hello` now shows (ADR 0024).
    fn update_arrived(&mut self, device: DeviceId, agent_version: &str) -> Option<String> {
        let running = devicemesh_release::Version::parse(agent_version)?;
        let version = self.updates.get(&device)?.version;
        if running < version {
            return None;
        }
        self.updates.remove(&device);
        Some(format!("{} now runs {running}.", self.name(device)))
    }

    /// Dial each device that took an update and is due for a version check, and give up on
    /// those that did not show the new version in time (ADR 0024). Returns `(chat, note)`.
    pub fn update_checks(&mut self, now_ms: u64) -> Result<Vec<(i64, String)>, BotError> {
        let mut notes = Vec::new();
        let due: Vec<DeviceId> = self
            .updates
            .iter()
            .filter(|(_, u)| !u.checking && u.next_check <= now_ms)
            .map(|(id, _)| *id)
            .collect();
        for id in due {
            let Some(u) = self.updates.remove(&id) else {
                continue;
            };
            let name = self.name(id);
            if u.give_up <= now_ms || self.state.registry.get(id).is_none() {
                let running = self
                    .state
                    .registry
                    .get(id)
                    .and_then(|d| d.agent_version.as_ref())
                    .map_or("an unknown version", |f| f.value.as_str())
                    .to_owned();
                notes.push((
                    u.chat_id,
                    format!(
                        "{name} did not answer with {} in {} minutes. It last reported {running}. \
                         A new agent that does not reach me within 10 minutes is rolled back. \
                         Send /status {name} to check it, or install the package by hand.",
                        u.version,
                        UPDATE_WAIT_MS / 60_000
                    ),
                ));
                continue;
            }
            let update_id = self.last_update_id.unwrap_or(0);
            self.queue_dial(update_id, u.chat_id, Op::Uptime, id, now_ms, false)?;
            if let Some(d) = self.dials.last_mut() {
                d.version_check = true;
            }
            self.updates.insert(
                id,
                PendingUpdate {
                    checking: true,
                    ..u
                },
            );
        }
        Ok(notes)
    }

    /// A device reports a new key, in a result or a `KEY_ROTATED` email, signed by its current key.
    /// It changes the key only if this bot journaled the `rotate_key` command and the proof of the
    /// new key holds (ADR 0019). None: already applied.
    pub fn key_rotated(
        &mut self,
        device: DeviceId,
        rotation: &KeyRotation,
        seq: u64,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        let name = self.name(device);
        let Some(rec) = self.state.registry.get(device) else {
            return Ok(None);
        };
        if rec.public_key == rotation.new_key {
            return Ok(None);
        }
        if self.rotations.get(&rotation.command_id) != Some(&device) {
            return Ok(Some(format!(
                "Security note: {name} reports a new key, but this bot did not ask for one. \
                 Nothing changed. If you did not start a key rotation, revoke the device and pair it again."
            )));
        }
        let checked = key_from_text(&rec.public_key)
            .and_then(|old| rotation.verify(device, &old))
            .map_err(|e| e.to_string());
        let new = match checked {
            Ok(new) => new,
            Err(e) => {
                return Ok(Some(format!(
                    "Security note: {name} sent a new key that does not verify ({e}). Nothing changed."
                )));
            }
        };
        self.journal.append(&Record::KeyRotated {
            device_id: device,
            rotation: Box::new(rotation.clone()),
            seq,
            at: now_ms,
        })?;
        self.state
            .registry
            .rotate_key(device, rotation, seq)
            .map_err(BotError::Usage)?;
        self.rotations.remove(&rotation.command_id);
        self.state.save(&self.paths)?;
        Ok(Some(format!(
            "{name} has a new key. Fingerprint: {}\n\
             The Device ID and the history stay. To check, run `devicemesh-agent id` on the device.",
            fingerprint(&new)
        )))
    }

    /// Final results of earlier restarts and shutdowns, from an email event (ADR 0006).
    /// Each text is a note for the owner. A result the journal already has gives nothing.
    pub fn late_results(
        &mut self,
        device: DeviceId,
        results: &[OpResult],
        now_ms: u64,
    ) -> Result<Vec<String>, BotError> {
        let mut notes = Vec::new();
        for r in results {
            notes.extend(self.late_result(device, r, now_ms)?);
        }
        Ok(notes)
    }

    fn late_result(
        &mut self,
        device: DeviceId,
        r: &OpResult,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        if self.open_power.get(&r.command_id) != Some(&(device, r.op))
            || r.device_id != device
            || !r.state.is_final()
        {
            return Ok(None);
        }
        self.journal.append(&Record::CommandDone {
            command_id: r.command_id,
            result: Ok(Box::new(r.clone())),
            at: now_ms,
        })?;
        self.open_power.remove(&r.command_id);
        let (outcome, text) = describe(&self.name(device), r);
        if let Some((chat_id, message_id)) = self.op_messages.remove(&r.command_id) {
            self.edits.push(Edit {
                chat_id,
                message_id,
                text: text.clone(),
            });
        }
        self.last.insert(
            device,
            LastResult {
                op: r.op,
                outcome,
                at: now_ms,
            },
        );
        Ok(Some(text))
    }

    /// The `getUpdates` offset: confirms every update already in the journal.
    pub fn offset(&self) -> Option<i64> {
        self.last_update_id.map(|id| id + 1)
    }

    /// Decide on one update and journal it. Returns a reply `(chat_id, text)`.
    /// An update that is already in the journal is skipped, so a crash before
    /// the offset reached Telegram never acts twice.
    pub fn handle(
        &mut self,
        update: &Update,
        now_ms: u64,
    ) -> Result<Option<(i64, String)>, BotError> {
        if self.last_update_id.is_some_and(|l| update.update_id <= l) {
            return Ok(None);
        }
        let reply = self.decide(update, now_ms)?;
        self.journal.append(&Record::Update {
            update_id: update.update_id,
        })?;
        self.last_update_id = Some(update.update_id);
        self.rotate_if_full()?;
        Ok(reply)
    }

    fn decide(&mut self, update: &Update, now_ms: u64) -> Result<Option<(i64, String)>, BotError> {
        if let Some(q) = &update.callback_query {
            return self.tap(update.update_id, q, now_ms);
        }
        let Some(msg) = &update.message else {
            return Ok(self.ignore());
        };
        let Some(from) = &msg.from else {
            return Ok(self.ignore());
        };
        // Only the private chat with the sender (ADR 0009).
        if msg.chat.kind != "private" || msg.chat.id != from.id {
            return Ok(self.ignore());
        }
        if let Some(app) = &msg.web_app_data {
            if self.owner_user != Some(from.id) {
                return Ok(self.ignore());
            }
            return self.app_action(update.update_id, msg.chat.id, &app.data, now_ms);
        }
        let Some(text) = &msg.text else {
            return Ok(self.ignore());
        };
        if let Some(token) = text.strip_prefix("/start ")
            && self.start_token_valid(token.trim(), now_ms)
        {
            self.journal.append(&Record::OwnerBound {
                telegram_user_id: from.id,
                at: now_ms,
            })?;
            self.owner_user = Some(from.id);
            self.start = None;
            let text = if self.app {
                format!("This Telegram account now controls this DeviceMesh bot. {APP_ONLY}")
            } else {
                "This Telegram account now controls this DeviceMesh bot. Send /help.".into()
            };
            return Ok(Some((msg.chat.id, text)));
        }
        if self.owner_user != Some(from.id) {
            return Ok(self.ignore());
        }
        let text = text.trim();
        let (cmd, arg) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        // Telegram may add the bot name: /pair@devicemesh_home_bot.
        let cmd = cmd.split_once('@').map_or(cmd, |(c, _)| c);
        let op = match cmd {
            "/status" => Some(Op::Status),
            "/uptime" => Some(Op::Uptime),
            "/netdiag" => Some(Op::NetDiag),
            "/publicip" => Some(Op::PublicIp),
            // A read-only command: the reply shows the path (docs/TELEGRAM_INTEGRATION.md).
            "/connect" => Some(Op::Uptime),
            _ => None,
        };
        if let Some(op) = op {
            let reply = self.command(update.update_id, msg.chat.id, op, cmd, arg.trim(), now_ms)?;
            return Ok(reply.map(|t| (msg.chat.id, t)));
        }
        let power = match cmd {
            "/restart" => Some((Op::Restart, arg.trim().to_owned())),
            "/shutdown" => Some((Op::Shutdown, arg.trim().to_owned())),
            "/rotatekey" => Some((Op::RotateKey, arg.trim().to_owned())),
            "/update" => match update_arg(arg) {
                Some(pair) => Some(pair),
                None => return Ok(Some((msg.chat.id, UPDATE_USAGE.into()))),
            },
            _ => None,
        };
        if let Some((op, arg)) = power {
            let arg = arg.as_str();
            // "/restart <Device ID> confirm" acts only right after the bot asked about this device (T1, T12).
            let asked = self.confirm.take();
            if let Some(id) = arg.strip_suffix(" confirm").map(str::trim)
                && let Some(id) = self.find(id, |a| a == AuthState::Authorized)
                && asked.is_some_and(|(d, o, exp)| d == id && o == op && now_ms <= exp)
            {
                self.queue_dial(update.update_id, msg.chat.id, op, id, now_ms, false)?;
                return Ok(None);
            }
            let arg = arg.strip_suffix(" confirm").unwrap_or(arg);
            return Ok(Some((msg.chat.id, self.ask_power(op, cmd, arg, now_ms))));
        }
        let reply = match cmd {
            "/pair" => self.open_pairing(now_ms)?,
            "/approve" => self.approve(arg.trim(), now_ms)?,
            "/revoke" => self.revoke(arg.trim(), now_ms)?,
            "/devices" => self.device_list(),
            "/updatebot" => match self.ask_self_update() {
                Some(text) => text,
                None => return Ok(None),
            },
            "/viewer" => self.viewer_command(arg.trim(), now_ms)?,
            "/desktop" => {
                match self.desktop_command(update.update_id, msg.chat.id, arg.trim(), now_ms)? {
                    Some(text) => text,
                    None => return Ok(None),
                }
            }
            // The Start button sends /start. With a page, only its button (ADR 0030).
            "/start" if self.app => APP_ONLY.into(),
            // `/menu` stays as the typed fallback for when the page is down (ADR 0030).
            "/menu" | "/start" => {
                let (text, keys) = self.menu_home(now_ms);
                self.keys = keys;
                text
            }
            "/help" => HELP.into(),
            _ if self.app => APP_ONLY.into(),
            _ => HELP.into(),
        };
        Ok(Some((msg.chat.id, reply)))
    }

    /// The reply with the newest pairing code went out as this message.
    pub fn code_sent(&mut self, chat: i64, message_id: i64) {
        if let Some(c) = self.pairing.last() {
            self.code_messages.push((c.pairing_id, chat, message_id));
        }
    }

    /// Messages that show a code that no longer works (used or expired), to delete once.
    pub fn take_closed_codes(&mut self, now_ms: u64) -> Vec<(i64, i64)> {
        let open = |id: &PairingId| {
            self.pairing
                .iter()
                .any(|c| c.pairing_id == *id && c.expires_at >= now_ms)
        };
        let (keep, closed): (Vec<_>, Vec<_>) = std::mem::take(&mut self.code_messages)
            .into_iter()
            .partition(|(id, ..)| open(id));
        self.code_messages = keep;
        closed
            .into_iter()
            .map(|(_, chat, msg)| (chat, msg))
            .collect()
    }

    fn open_pairing(&mut self, now_ms: u64) -> Result<String, BotError> {
        self.pairing.retain(|c| c.expires_at >= now_ms);
        let code = PairingCode {
            pairing_id: PairingId::new(),
            secret: random_bytes()?,
            owner_id: self.owner_id,
            // A new device gets the new key at once while a change is open (ADR 0019).
            controller_key: self.new_controller.unwrap_or(self.controller_key),
            expires_at: now_ms + PAIRING_TTL_MS,
            // With a relay the code is dm2- and the device starts on it (ADR 0032).
            relay_url: self.relay_text(),
        };
        let encoded = code.encode();
        let mail = self.mailbox.as_deref().unwrap_or("ADDRESS");
        let mailbox = self
            .mailbox
            .as_deref()
            .unwrap_or("the mailbox that this bot reads");
        let text = format!(
            "Pairing code for one new device. It works once, for 10 minutes:\n\n{encoded}\n\n\
             Tap Copy code. On the new device, as an administrator:\n\
             1. Windows: tick the box on the last setup page, or run devicemesh-pair.ps1.\n\
             macOS, Linux: sudo devicemesh-pair --alias NAME --mail {mail} --smtp HOST:PORT\n\
             Paste the code when it asks.\n\
             2. Mailbox: {mailbox}, with its app password.\n\
             3. The script shows each step and says when the device mail went out.\n\n\
             I read the mailbox about every 2 minutes. Then I send the device fingerprint: \
             compare it with the one the script showed, then approve."
        );
        self.pairing.push(code);
        self.keys = Keys::Copy(encoded);
        Ok(text)
    }

    /// Pairing path (ADR 0004): a `PAIR_REQUEST` that matches an open code adds
    /// the device as pending and closes the code. `Ok(Ok(text))` is for the owner: the
    /// message that asks to approve, or why a request with a correct MAC was refused, once
    /// per code. `Ok(Err(reason))` is only logged, so mail from someone without a code
    /// cannot reach the owner.
    pub fn accept_pair(
        &mut self,
        env: &Envelope,
        now_ms: u64,
    ) -> Result<Result<String, String>, BotError> {
        let Some((i, checked)) = self.pairing.iter().enumerate().find_map(|(i, c)| {
            match c.verify_request(env, now_ms) {
                Err(ProtocolError::PairingExpired) => Some((i, None)),
                r => Some((i, Some(r.ok()?))),
            }
        }) else {
            return Ok(Err(
                "no pairing code of this bot process matches (wrong MAC, used, or the bot restarted)"
                    .into(),
            ));
        };
        let code_key = self.pairing.remove(i).controller_key;
        self.keys = Keys::App;
        let Some(req) = checked else {
            return Ok(Ok(
                "A pairing request came after its code expired. I read mail every 2 minutes. \
                 Send /pair for a new code, then run the pair command on the device again."
                    .into(),
            ));
        };
        let refused = |why: String| {
            Ok(Ok(format!(
                "Pairing request from {} refused: {why}. Send /devices to see the known devices.",
                shown(&req.alias)
            )))
        };
        let print = match key_from_text(&req.device_public_key) {
            Ok(k) => fingerprint(&k),
            Err(e) => return refused(e.to_string()),
        };
        if let Err(e) = self.state.registry.add_pending(&req) {
            return refused(e);
        }
        self.journal.append(&Record::DevicePending {
            request: Box::new(req.clone()),
            at: now_ms,
        })?;
        if code_key != self.controller_key {
            self.controller_switched_to(req.device_id, &code_key, now_ms)?;
        }
        let id = req.device_id;
        Ok(Ok(format!(
            "Pairing request\nDevice: {} ({})\nDevice ID: {id}\nFingerprint: {print}\n\n\
             Tap Open DeviceMesh. Compare the fingerprint with the one on the device screen, \
             then tap Approve, or Reject if they differ.\n\
             Without the app, send:\n/approve {id}\nor\n/revoke {id}",
            shown(&req.alias),
            shown(&req.os),
        )))
    }

    /// A device by its full Device ID, so a similar alias can never be approved or revoked by mistake.
    fn find(&self, arg: &str, auth: impl Fn(AuthState) -> bool) -> Option<DeviceId> {
        let arg = arg.to_ascii_lowercase();
        self.state
            .registry
            .devices()
            .find(|d| d.device_id.to_string() == arg && auth(d.auth))
            .map(|d| d.device_id)
    }

    fn approve(&mut self, arg: &str, now_ms: u64) -> Result<String, BotError> {
        let Some(id) = self.find(arg, |a| a == AuthState::Pending) else {
            return Ok("No pending device has this Device ID. Send /devices to see them.".into());
        };
        self.journal.append(&Record::DeviceApproved {
            device_id: id,
            at: now_ms,
        })?;
        self.state
            .registry
            .approve(id, now_ms)
            .map_err(BotError::Usage)?;
        self.state.save(&self.paths)?;
        let mac = self
            .state
            .registry
            .devices()
            .find(|d| d.device_id == id)
            .and_then(|d| d.os.as_ref())
            .is_some_and(|f| f.value.to_ascii_lowercase().contains("mac"));
        let note = if mac { MAC_SCREEN_NOTE } else { "" };
        Ok(format!("Approved {}.{note}", self.name(id)))
    }

    /// Two steps: a name gives the full Device ID to send; the full Device ID revokes.
    fn revoke(&mut self, arg: &str, now_ms: u64) -> Result<String, BotError> {
        if let Some(id) = self.find(arg, |a| a != AuthState::Revoked) {
            self.journal.append(&Record::DeviceRevoked {
                device_id: id,
                at: now_ms,
            })?;
            self.state.registry.revoke(id).map_err(BotError::Usage)?;
            self.state.save(&self.paths)?;
            return Ok(format!(
                "Revoked {}. Its events are now rejected. If the device is lost, \
                 also change the mailbox app password.",
                self.name(id)
            ));
        }
        let found = self.state.registry.resolve(arg);
        if found.is_empty() {
            return Ok("No device matches. Send /devices to see them.".into());
        }
        let mut text = String::from("To revoke, send the full Device ID:");
        for id in found {
            text.push_str(&format!("\n/revoke {id}   {}", self.name(id)));
        }
        Ok(text)
    }

    /// Resolve the name to one authorized device and queue the command. None: the
    /// reply comes from [`Bot::finish_dial`].
    fn command(
        &mut self,
        update_id: i64,
        chat_id: i64,
        op: Op,
        cmd: &str,
        arg: &str,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        match self.resolve(cmd, arg) {
            Ok(id) => self
                .queue_dial(update_id, chat_id, op, id, now_ms, cmd == "/connect")
                .map(|()| None),
            Err(text) => Ok(Some(text)),
        }
    }

    /// One authorized device for a name or a full Device ID, or the reply that says why not.
    fn resolve(&self, cmd: &str, arg: &str) -> Result<DeviceId, String> {
        if let Some(id) = self.find(arg, |a| a == AuthState::Authorized) {
            return Ok(id);
        }
        let found: Vec<&DeviceRecord> = self
            .state
            .registry
            .resolve(arg)
            .into_iter()
            .filter_map(|id| self.state.registry.get(id))
            .filter(|d| d.auth == AuthState::Authorized)
            .collect();
        match found.as_slice() {
            [] => Err(format!(
                "No approved device matches. Send {cmd} NAME; /devices lists the names."
            )),
            [rec] => Ok(rec.device_id),
            many => {
                let mut text = String::from("More than one device has this name. Send one of:");
                for d in many {
                    text.push_str(&format!("\n{cmd} {}   {}", d.device_id, alias(d)));
                }
                Err(text)
            }
        }
    }

    /// Ask before a restart or shutdown. The confirm button names the full Device ID and
    /// works for [`CONFIRM_TTL_MS`]; a page or an old button only gets this question again.
    fn ask_power(&mut self, op: Op, cmd: &str, arg: &str, now_ms: u64) -> String {
        let id = match self.resolve(cmd, arg) {
            Ok(id) => id,
            Err(text) => return text,
        };
        self.confirm = Some((id, op, now_ms + CONFIRM_TTL_MS));
        let confirm = match op {
            Op::Update(version) => format!("{cmd} {id} {version} confirm"),
            _ => format!("{cmd} {id} confirm"),
        };
        self.keys = Keys::Commands(vec![confirm.clone()]);
        format!(
            "{}To confirm in the next 2 minutes, tap or send:\n{confirm}",
            self.power_question(op, id)
        )
    }

    /// The question before a restart, shutdown or key rotation, up to the confirm line.
    fn power_question(&self, op: Op, id: DeviceId) -> String {
        if let Op::Update(version) = op {
            let running = self
                .state
                .registry
                .get(id)
                .and_then(|r| r.agent_version.as_ref())
                .map_or("an unknown version".into(), |f| shown(&f.value));
            return format!(
                "Update {} to {version}?\nDevice ID: {id}\n\n\
                 It runs {running} now and must be online. It downloads the signed release, \
                 checks it and installs it; the agent restarts. Open apps keep running.\n",
                self.name(id),
            );
        }
        if op == Op::RotateKey {
            return format!(
                "Give {} a new device key?\nDevice ID: {id}\n\n\
                 The device must be online now. Its Device ID and history stay; its fingerprint changes.\n",
                self.name(id),
            );
        }
        let effect = match op {
            Op::Shutdown => "It stays off until someone turns it on.",
            _ => "I report the result after it starts again.",
        };
        format!(
            "{} {}?\nDevice ID: {id}\n\nOpen apps on it close without saving. {effect}\n",
            if op == Op::Shutdown {
                "Shut down"
            } else {
                "Restart"
            },
            self.name(id),
        )
    }

    /// Journal the command before the dial, so a crash never sends it twice (ADR 0006).
    fn queue_dial(
        &mut self,
        update_id: i64,
        chat_id: i64,
        op: Op,
        id: DeviceId,
        now_ms: u64,
        probe: bool,
    ) -> Result<(), BotError> {
        let Some(rec) = self.state.registry.get(id) else {
            return Err(BotError::Usage(format!("device {id} not in the registry")));
        };
        let target = dial::Target {
            device_id: id,
            key: key_from_text(&rec.public_key)?,
            addrs: rec
                .addresses
                .as_ref()
                .map_or_else(Vec::new, |f| dial::socket_addrs(&f.value)),
            relay: self.relay.clone(),
        };
        let pinned = rec
            .controller_key
            .as_deref()
            .map_or(Ok(self.controller_key), key_from_text)?;
        let switch_to = self.new_controller.filter(|n| *n != pinned);
        let command_id = CommandId::new();
        self.journal.append(&Record::CommandSent {
            update_id,
            command_id,
            device_id: id,
            op,
            at: now_ms,
        })?;
        if op.is_power() {
            self.open_power.insert(command_id, (id, op));
        }
        if op == Op::RotateKey {
            self.rotations.insert(command_id, id);
        }
        self.dials.push(Dial {
            chat_id,
            command_id,
            op,
            target,
            ack: self.to_ack.remove(&id).unwrap_or_default(),
            probe,
            version_check: false,
            controller: pinned,
            switch_to,
            menu: None,
        });
        Ok(())
    }

    /// The relay in the form a pairing code and `set_relay` carry. None: no relay, or one that
    /// is not https, such as a local test relay (ADR 0032).
    fn relay_text(&self) -> Option<RelayText> {
        self.relay
            .as_ref()
            .and_then(|u| RelayText::new(u.as_str()).ok())
    }

    /// A device that reported another relay than the bot's gets the bot's, in a quiet dial, once
    /// per bot start. Only agents that know `set_relay`: an older one closes the connection.
    fn push_relay(&mut self, dial: &Dial, a: &dial::Answer, now_ms: u64) -> Result<(), BotError> {
        let device = dial.target.device_id;
        let Some(want) = self.relay_text() else {
            return Ok(());
        };
        let knows = devicemesh_release::Version::parse(&a.agent_version)
            .zip(devicemesh_release::Version::parse(RELAY_AGENT_VERSION))
            .is_some_and(|(running, first)| running >= first);
        if matches!(dial.op, Op::SetRelay(_))
            || a.relay_url == Some(want)
            || !knows
            || !self.relay_pushed.insert(device)
        {
            return Ok(());
        }
        let update_id = self.last_update_id.unwrap_or(0);
        self.queue_dial(
            update_id,
            dial.chat_id,
            Op::SetRelay(Some(want)),
            device,
            now_ms,
            false,
        )?;
        if let Some(d) = self.dials.last_mut() {
            d.version_check = true;
        }
        Ok(())
    }

    /// The endpoint keys the relay on the bot host serves (ADR 0032): the controller keys, the
    /// viewer keys the owner added, the Mini App screen viewer and the authorized devices.
    pub fn relay_keys(&self) -> HashSet<[u8; 32]> {
        let mut keys = HashSet::from([self.controller_key.to_bytes()]);
        keys.extend(self.new_controller.map(|k| k.to_bytes()));
        let texts = self
            .state
            .viewers
            .iter()
            .map(|v| v.key.as_str())
            .chain(self.web_viewer.as_deref())
            .chain(
                self.state
                    .registry
                    .devices()
                    .filter(|d| d.auth == AuthState::Authorized)
                    .map(|d| d.public_key.as_str()),
            );
        keys.extend(
            texts
                .filter_map(|t| key_from_text(t).ok())
                .map(|k| k.to_bytes()),
        );
        keys
    }

    /// The controller keys: the current one, and the new one while a change is open (ADR 0019).
    pub fn controller_keys(&self) -> (VerifyingKey, Option<VerifyingKey>) {
        (self.controller_key, self.new_controller)
    }

    /// Give the bot the controller signing keys of the secret file, so it can sign viewer links
    /// (threat T31). It signs with the current controller key; after a controller key change
    /// ends, the new key is current, so pass both while a change is open.
    pub fn set_link_keys(&mut self, keys: Vec<SigningKey>) {
        self.link_keys = keys;
    }

    /// The key that signs viewer links: the current controller key, if the caller gave it.
    pub(crate) fn link_key(&self) -> Option<&SigningKey> {
        self.link_keys
            .iter()
            .find(|k| k.verifying_key() == self.controller_key)
    }

    fn controller_switched_to(
        &mut self,
        device_id: DeviceId,
        key: &VerifyingKey,
        now_ms: u64,
    ) -> Result<(), BotError> {
        let public_key = key_to_text(key);
        self.journal.append(&Record::ControllerKeySwitched {
            device_id,
            public_key: public_key.clone(),
            at: now_ms,
        })?;
        self.state
            .registry
            .set_controller_key(device_id, &public_key)
            .map_err(BotError::Usage)?;
        self.state.save(&self.paths)
    }

    /// The outcome of moving `device` to the new controller key before its dial (ADR 0019).
    /// A note for the owner the first time a device fails at this bot run.
    pub fn controller_switched(
        &mut self,
        device: DeviceId,
        outcome: Result<(), dial::DialError>,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        let Some(new) = self.new_controller else {
            return Ok(None);
        };
        match outcome {
            Ok(()) => {
                self.switch_failed.remove(&device);
                self.controller_switched_to(device, &new, now_ms)?;
                Ok(None)
            }
            Err(e) if self.switch_failed.insert(device) => Ok(Some(format!(
                "{} did not take the new controller key ({e}). The command used the old key. \
                 An agent older than this bot cannot change it: update the agent.",
                self.name(device)
            ))),
            Err(_) => Ok(None),
        }
    }

    /// Devices that still pin the old controller key while a change is open: pending and active.
    pub fn on_old_controller_key(&self) -> Vec<DeviceId> {
        let Some(new) = self.new_controller else {
            return Vec::new();
        };
        let new = key_to_text(&new);
        self.state
            .registry
            .devices()
            .filter(|d| d.auth != AuthState::Revoked && d.controller_key.as_ref() != Some(&new))
            .map(|d| d.device_id)
            .collect()
    }

    /// True while a controller key change is open and no device pins the old key.
    pub fn controller_change_complete(&self) -> bool {
        self.new_controller.is_some() && self.on_old_controller_key().is_empty()
    }

    /// `rotate-controller-key`: journal the new key (ADR 0019). The secret file holds it already.
    pub fn start_controller_change(
        &mut self,
        new: &VerifyingKey,
        now_ms: u64,
    ) -> Result<(), BotError> {
        if self.new_controller.is_some() {
            return Err(BotError::Usage(
                "a controller key change is already open; run `rotate-controller-key --finish` to end it"
                    .into(),
            ));
        }
        self.journal.append(&Record::ControllerRotationStarted {
            new_public_key: key_to_text(new),
            at: now_ms,
        })?;
        self.new_controller = Some(*new);
        Ok(())
    }

    /// End the change: the new key becomes the controller key. Devices that still pin the old
    /// key are listed in the journal and returned: the bot can no longer reach them.
    /// The caller then drops the old key from the secret file.
    pub fn finish_controller_change(&mut self, now_ms: u64) -> Result<Vec<DeviceId>, BotError> {
        let Some(new) = self.new_controller else {
            return Err(BotError::Usage("no controller key change is open".into()));
        };
        let stranded = self.on_old_controller_key();
        let old_public_key = key_to_text(&self.controller_key);
        self.journal.append(&Record::ControllerRotationFinished {
            old_public_key: old_public_key.clone(),
            new_public_key: key_to_text(&new),
            stranded: stranded.clone(),
            at: now_ms,
        })?;
        for id in &stranded {
            self.state
                .registry
                .set_controller_key(*id, &old_public_key)
                .map_err(BotError::Usage)?;
        }
        self.state.save(&self.paths)?;
        self.controller_key = new;
        self.new_controller = None;
        Ok(stranded)
    }

    fn device_list(&self) -> String {
        let lines: Vec<String> = self
            .state
            .registry
            .devices()
            .map(|d| {
                let id = d.device_id.to_string();
                let os = d.os.as_ref().map_or("?".into(), |f| shown(&f.value));
                let auth = format!("{:?}", d.auth).to_lowercase();
                let screen = d
                    .display
                    .as_ref()
                    .and_then(|s| s.info.marker())
                    .map(|m| format!("  {m}"))
                    .unwrap_or_default();
                format!("{}  {}  {os}  {auth}{screen}", alias(d), &id[..8])
            })
            .collect();
        if lines.is_empty() {
            "No devices. Send /pair to add one.".into()
        } else {
            lines.join("\n")
        }
    }

    /// One Mini App action from the owner, by `sendData` or the live endpoint.
    fn app_action(
        &mut self,
        update_id: i64,
        chat_id: i64,
        data: &str,
        now_ms: u64,
    ) -> Result<Option<(i64, String)>, BotError> {
        let reply = match AppAction::parse(data) {
            Some(AppAction::Devices) => format!(
                "List updated: {} devices. Tap Open DeviceMesh.",
                self.state.registry.devices().count()
            ),
            Some(AppAction::Pair) => self.open_pairing(now_ms)?,
            // The owner confirmed in the page; the bot checks the state again (ADR 0018).
            Some(AppAction::Approve(id)) => self.approve(&id.to_string(), now_ms)?,
            Some(AppAction::Revoke(id)) => {
                if self
                    .find(&id.to_string(), |a| a != AuthState::Revoked)
                    .is_some()
                {
                    self.revoke(&id.to_string(), now_ms)?
                } else {
                    "No device to revoke has this Device ID. Tap Open DeviceMesh to see them."
                        .into()
                }
            }
            Some(AppAction::Run(op, id)) => {
                let cmd = format!("/{}", op_name(op));
                let reply = self.command(update_id, chat_id, op, &cmd, &id.to_string(), now_ms)?;
                return Ok(reply.map(|t| (chat_id, t)));
            }
            Some(AppAction::Ping) => {
                format!("Mini App data received: {} bytes.", data.len())
            }
            Some(AppAction::BotUpdate(v)) => {
                // The page's version must still be the one on offer: the caller says
                // "Updating the bot to X" (ADR 0024).
                if self.bot_update_offer() == Some(v) {
                    self.self_update = Some(v);
                    return Ok(None);
                }
                match self.ask_self_update() {
                    None => {
                        self.self_update = None;
                        "The page showed an older release. Tap Open DeviceMesh for the new list."
                            .into()
                    }
                    Some(text) => text,
                }
            }
            Some(AppAction::Desktop(id, mode, fp)) => {
                match self.desktop_from_page(update_id, chat_id, id, mode, fp.as_deref(), now_ms)? {
                    Some(text) => text,
                    None => return Ok(None),
                }
            }
            Some(AppAction::Screen(id, mode)) => {
                match self.screen_from_page(update_id, chat_id, id, mode, now_ms)? {
                    Some(text) => text,
                    None => return Ok(None),
                }
            }
            Some(AppAction::DesktopStop(id)) => {
                if self
                    .find(&id.to_string(), |a| a == AuthState::Authorized)
                    .is_none()
                {
                    "Only an approved device gets commands.".into()
                } else {
                    self.queue_dial(update_id, chat_id, Op::DesktopStop, id, now_ms, false)?;
                    return Ok(None);
                }
            }
            Some(AppAction::Viewers) => self.viewer_list(now_ms),
            Some(AppAction::ViewerRevoke(fp)) => self.revoke_viewer(&fp, now_ms)?,
            None => "The Mini App sent an action that this bot does not know. \
                     Update the page or use a text command."
                .into(),
        };
        Ok(Some((chat_id, reply)))
    }

    /// One action from the live page (ADR 0021). The `initData` signature proves that
    /// Telegram opened the page for this user; only the owner acts. The chat gets the
    /// same reply as with `sendData`, except for the list refresh, which only the page needs.
    pub fn live(
        &mut self,
        bot_token: &str,
        init_data: &str,
        action: &str,
        now_ms: u64,
    ) -> Result<Live, BotError> {
        let user = match live::verify_init_data(init_data, bot_token, now_ms) {
            Ok(u) => u,
            Err(e) => return Ok(Live::Denied(401, e.to_string())),
        };
        if self.owner_user != Some(user) {
            return Ok(Live::Denied(
                403,
                "this Telegram account is not the owner".into(),
            ));
        }
        let parsed = AppAction::parse(action);
        let quiet = matches!(
            parsed,
            Some(AppAction::Devices | AppAction::Ping | AppAction::Screen(..))
        );
        let screen = match parsed {
            Some(AppAction::Screen(id, _)) => Some(id),
            _ => None,
        };
        // The pairing code goes to the chat only, never into the page (T24, audit M2).
        let pair = matches!(parsed, Some(AppAction::Pair));
        // The bot key to compare with the viewer is read in the chat only (T31).
        let viewers = matches!(parsed, Some(AppAction::Viewers));
        // Not a Telegram update: the command record keeps the current read position.
        let update_id = self.last_update_id.unwrap_or(0);
        let reply = self.app_action(update_id, user, action, now_ms)?;
        Ok(Live::Done {
            text: reply.as_ref().map(|(_, t)| {
                if pair {
                    "The pairing code is in the chat.".into()
                } else if viewers {
                    "The viewer list and the bot key are in the chat.".into()
                } else {
                    t.clone()
                }
            }),
            // The page opens the screen only when the grant went out (no reply).
            screen: screen.filter(|_| reply.is_none()),
            chat: reply.filter(|_| !quiet),
            snapshot: self.app_snapshot(now_ms),
        })
    }

    /// The Mini App address with a display snapshot in the fragment (ADR 0011).
    /// The fragment never reaches the static host.
    pub fn app_url(&self, base: &str, now_ms: u64) -> String {
        let snap = self.app_snapshot(now_ms);
        format!("{base}#s={}", bytes_to_text(snap.to_string().as_bytes()))
    }

    /// What the page shows: devices, last results and the pairing code expiry.
    pub fn app_snapshot(&self, now_ms: u64) -> serde_json::Value {
        let devices: Vec<_> = self
            .state
            .registry
            .devices()
            .map(|d| {
                let mut j = serde_json::json!({
                    "id": d.device_id,
                    "a": alias(d),
                    "o": d.os.as_ref().map_or("?".into(), |f| shown(&f.value)),
                    "s": format!("{:?}", d.auth).to_lowercase(),
                    // When the bot last heard from the device; the page shows "seen 5 min ago".
                    "w": (d.last_seen_at > 0).then_some(d.last_seen_at),
                    // Shown in the page's Approve warning. A public key hash, not a secret.
                    "f": (d.auth == AuthState::Pending).then(|| {
                        key_from_text(&d.public_key).map_or_else(|_| "?".into(), |k| fingerprint(&k))
                    }),
                    // "screen" or "no screen" from the newest Hello; absent when not known.
                    "x": d.display.as_ref().and_then(|s| s.info.marker()),
                    "l": self.last.get(&d.device_id).map(|l| serde_json::json!({
                        "op": op_name(l.op),
                        "r": l.outcome,
                        "t": l.at,
                    })),
                });
                // A newer release for the page's update button (ADR 0024). Absent otherwise,
                // so the fragment stays short.
                if d.auth == AuthState::Authorized
                    && let Some(v) = self.update_offer(d)
                {
                    j["u"] = v.to_string().into();
                }
                j
            })
            .collect();
        // When the open pairing code expires; the code itself stays in the chat until then (ADR 0013).
        let pairing = self
            .pairing
            .iter()
            .map(|c| c.expires_at)
            .filter(|&e| e >= now_ms)
            .max();
        let mut snap = serde_json::json!({
            "v": 1, "t": now_ms, "d": devices, "p": pairing, "m": self.mail_checked_at,
        });
        // A newer bot release for the page's "Update the bot" button (ADR 0030).
        if let Some(v) = self.bot_update_offer() {
            snap["b"] = v.to_string().into();
        }
        // Viewer fingerprints, to pick one for a session and to remove one (ADR 0030). A
        // fingerprint is a hash of a public key. The bot key stays in the chat (T31).
        if !self.state.viewers.is_empty() {
            snap["vw"] = self
                .state
                .viewers
                .iter()
                .map(|v| serde_json::json!({ "f": v.fingerprint(), "t": v.added_at }))
                .collect();
        }
        snap
    }

    pub fn name(&self, id: DeviceId) -> String {
        self.state
            .registry
            .get(id)
            .map_or_else(|| id.to_string(), alias)
    }

    fn start_token_valid(&self, token: &str, now_ms: u64) -> bool {
        self.start
            .as_ref()
            .is_some_and(|(hash, expires_at)| now_ms <= *expires_at && *hash == hash_token(token))
    }

    fn ignore<T>(&mut self) -> Option<T> {
        self.ignored += 1;
        None
    }
}

/// The answer to a live page request.
#[derive(Debug)]
pub enum Live {
    /// HTTP status and the reason, for the page.
    Denied(u16, String),
    /// `text` goes to the page, `chat` to the owner's chat, `snapshot` is the fresh list.
    Done {
        text: Option<String>,
        chat: Option<(i64, String)>,
        snapshot: serde_json::Value,
        /// The Mini App screen of this device was asked for (ADR 0031).
        screen: Option<DeviceId>,
    },
}

/// A grant to the Mini App screen that finished (ADR 0031).
#[derive(Debug)]
pub enum WebEvent {
    /// The link, and whether the device's agent knows `ToAgent::Video` (ADR 0034).
    Granted(Box<ViewerLink>, bool),
    Failed(DeviceId, String),
}

/// One action from the Mini App. The page is untrusted (ADR 0011, T24): approve and
/// revoke only ask; the owner confirms with a chat button (ADR 0013).
#[derive(Debug, PartialEq, Eq)]
pub enum AppAction {
    Devices,
    Pair,
    Approve(DeviceId),
    Revoke(DeviceId),
    /// An operation on an authorized device. The page confirmed restart and shutdown (ADR 0018).
    Run(Op, DeviceId),
    /// Spike check: the bot received `sendData`.
    Ping,
    /// Update the bot to this release, the one the page showed (ADR 0030).
    BotUpdate(devicemesh_release::Version),
    /// A remote desktop grant for a viewer the owner added in the chat, picked by its
    /// fingerprint when there are more than one. The page confirmed control (ADR 0030).
    Desktop(DeviceId, desktop::DesktopMode, Option<String>),
    /// End the remote desktop session on a device.
    DesktopStop(DeviceId),
    /// The device's screen in the page itself (ADR 0031). The page confirmed control.
    Screen(DeviceId, desktop::DesktopMode),
    /// The viewer list and the bot key, in the chat only (T31).
    Viewers,
    /// Remove the viewer with this fingerprint. The page confirmed it.
    ViewerRevoke(String),
}

impl AppAction {
    /// `{"v":2,"op":"...","dev":"<Device ID>"}`, `dev` only where the action needs it,
    /// `"ver":"X.Y.Z"` only with `update` and `updatebot`, `"mode":"view|control"` only with
    /// `desktop`, and `"fp":"<viewer fingerprint>"` only with `desktop` and `viewerrevoke`.
    /// Version 1 pages asked only; they get no action, so a cached old page cannot act without a warning.
    /// Anything else, extra fields included, is None.
    pub fn parse(data: &str) -> Option<Self> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            v: u32,
            op: String,
            dev: Option<DeviceId>,
            /// Only with `update` and `updatebot`: the version the page showed.
            ver: Option<devicemesh_release::Version>,
            /// Only with `desktop`.
            mode: Option<String>,
            /// Only with `desktop` (optional) and `viewerrevoke` (required).
            fp: Option<String>,
        }
        // Telegram limits sendData to 4096 bytes; do not trust that here.
        if data.len() > 4096 {
            return None;
        }
        let w: Wire = serde_json::from_str(data).ok()?;
        let op = w.op.as_str();
        if w.v != 2
            || (w.ver.is_some() && !matches!(op, "update" | "updatebot"))
            || (w.mode.is_some() && !matches!(op, "desktop" | "screen"))
            || (w.fp.is_some() && !matches!(op, "desktop" | "viewerrevoke"))
        {
            return None;
        }
        let fp = match w.fp {
            Some(f) => {
                let f = f.to_ascii_lowercase();
                desktop::looks_like_fingerprint(&f).then_some(f)?.into()
            }
            None => None,
        };
        Some(match (op, w.dev) {
            ("devices", None) => Self::Devices,
            ("pair", None) => Self::Pair,
            ("ping", None) => Self::Ping,
            ("approve", Some(id)) => Self::Approve(id),
            ("revoke", Some(id)) => Self::Revoke(id),
            ("status", Some(id)) => Self::Run(Op::Status, id),
            ("uptime", Some(id)) => Self::Run(Op::Uptime, id),
            ("netdiag", Some(id)) => Self::Run(Op::NetDiag, id),
            ("publicip", Some(id)) => Self::Run(Op::PublicIp, id),
            ("restart", Some(id)) => Self::Run(Op::Restart, id),
            ("shutdown", Some(id)) => Self::Run(Op::Shutdown, id),
            ("rotatekey", Some(id)) => Self::Run(Op::RotateKey, id),
            ("update", Some(id)) => Self::Run(Op::Update(w.ver?), id),
            ("updatebot", None) => Self::BotUpdate(w.ver?),
            ("desktop", Some(id)) => {
                let mode = match w.mode?.as_str() {
                    "view" => desktop::DesktopMode::View,
                    "control" => desktop::DesktopMode::Control,
                    _ => return None,
                };
                Self::Desktop(id, mode, fp)
            }
            ("screen", Some(id)) => Self::Screen(
                id,
                match w.mode?.as_str() {
                    "view" => desktop::DesktopMode::View,
                    "control" => desktop::DesktopMode::Control,
                    _ => return None,
                },
            ),
            ("desktopstop", Some(id)) => Self::DesktopStop(id),
            ("viewers", None) => Self::Viewers,
            ("viewerrevoke", None) => Self::ViewerRevoke(fp?),
            _ => return None,
        })
    }
}

/// Alias and OS come from the device: keep plain characters only, so they cannot
/// add a line (a fake fingerprint) or reorder text in a Telegram message. A slash is kept
/// inside a name ("tabriz/macbook") but not first, where Telegram would show a command.
fn shown(text: &str) -> String {
    text.chars()
        .take(32)
        .enumerate()
        .map(|(i, c)| {
            if c.is_alphanumeric() || " -_.()".contains(c) || (c == '/' && i > 0) {
                c
            } else {
                '?'
            }
        })
        .collect()
}

/// Command output from the device: printable characters and line breaks only, at most 2000 characters.
fn shown_text(text: &str) -> String {
    text.chars()
        .take(2000)
        .map(|c| {
            // Bidi and zero-width marks are not control characters but can reorder or hide text.
            let hidden = matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}');
            if c == '\n' || !(c.is_control() || hidden) {
                c
            } else {
                '?'
            }
        })
        .collect()
}

/// The outcome word for the Mini App and the reply text for one result (ADR 0006, "One state table").
/// The records that replay still needs, in their order: the identity, the owner binding or the open
/// `/start` token, every device decision, the commands without a final answer, and the last update ID.
fn snapshot(records: Vec<Record>) -> Vec<Record> {
    let mut last_update = None;
    let mut power = HashSet::new();
    let (mut answered, mut closed) = (HashSet::new(), HashSet::new());
    let (mut last_bound, mut last_token) = (None, None);
    for (i, r) in records.iter().enumerate() {
        match r {
            Record::OwnerBound { .. } => last_bound = Some(i),
            Record::StartToken { .. } => last_token = Some(i),
            Record::Update { update_id } => last_update = last_update.max(Some(*update_id)),
            Record::CommandSent {
                update_id,
                command_id,
                op,
                ..
            } => {
                last_update = last_update.max(Some(*update_id));
                // A rotation stays open like a power operation: its email can still come (ADR 0019).
                if op.is_power() || *op == Op::RotateKey {
                    power.insert(*command_id);
                }
            }
            Record::CommandDone {
                command_id, result, ..
            } => {
                answered.insert(*command_id);
                if result.as_ref().is_ok_and(|r| r.state.is_final()) {
                    closed.insert(*command_id);
                }
            }
            Record::KeyRotated { rotation, .. } => {
                closed.insert(rotation.command_id);
            }
            _ => {}
        }
    }
    let open =
        |id: &CommandId| !answered.contains(id) || (power.contains(id) && !closed.contains(id));
    let mut kept: Vec<Record> = records
        .into_iter()
        .enumerate()
        .filter(|(i, r)| match r {
            Record::OwnerBound { .. } => Some(*i) == last_bound,
            Record::StartToken { .. } => Some(*i) == last_token && last_token > last_bound,
            Record::Update { .. } => false,
            Record::CommandSent { command_id, .. }
            | Record::CommandDone { command_id, .. }
            | Record::OpMessage { command_id, .. } => open(command_id),
            _ => true,
        })
        .map(|(_, r)| r)
        .collect();
    kept.extend(last_update.map(|update_id| Record::Update { update_id }));
    kept
}

/// The `/connect` reply: where the connection went and how long a round trip took.
fn describe_path(name: &str, path: dial::Path, rtt_ms: u64) -> String {
    match path {
        dial::Path::Direct(addr) => {
            format!("{name}: connected directly to {addr}. Round trip: {rtt_ms} ms.")
        }
        dial::Path::Relay => format!(
            "{name}: connected through the relay. Round trip: {rtt_ms} ms. \
             No direct path was found during this connection."
        ),
        dial::Path::Unknown => format!("{name}: connected. Round trip: {rtt_ms} ms."),
    }
}

fn describe_no_answer(name: &str, op: Op, e: &dial::DialError) -> (&'static str, String) {
    match e {
        dial::DialError::Unreachable(e) => ("unreachable", format!("{name} is unreachable: {e}")),
        dial::DialError::NoResult(e) => {
            let next = if op.is_power() {
                "If the device acts on it, I report the result after it starts again."
            } else if matches!(op, Op::Update(_)) {
                "If it installs, the next answer of the device shows the new version. \
                 An agent older than this bot cannot update itself: install the package by hand."
            } else if op == Op::RotateKey {
                "If the device changed its key, its email brings the new key. \
                 An agent older than this bot cannot rotate keys: update it, then try again."
            } else {
                "Send it again to see the result."
            };
            (
                "uncertain",
                format!(
                    "{name} {}: result uncertain. The command was sent, then no result came \
                     ({e}). {next}",
                    op_name(op)
                ),
            )
        }
    }
}

fn reject_text(reason: Reject) -> &'static str {
    match reason {
        Reject::Expired | Reject::ClockSkew => {
            "its clock and the clock of this computer differ by more than 30 seconds. \
             Check the clock on both devices"
        }
        Reject::BadNonce => "the connection changed before the command arrived. Send it again",
        Reject::WrongTarget => "the command names another device or owner",
        Reject::Malformed => "the command is not valid",
    }
}

fn describe(name: &str, r: &OpResult) -> (&'static str, String) {
    let op = op_name(r.op);
    match &r.state {
        OpState::Completed { output: Some(out) } => {
            ("ok", format!("{name} {op}:\n{}", shown_text(out)))
        }
        OpState::Completed { output: None } => ("ok", format!("{name} {op}: completed.")),
        OpState::Failed { reason } => (
            "failed",
            format!("{name} {op} failed: {}", shown_text(reason)),
        ),
        OpState::Rejected { reason } => (
            "rejected",
            format!("{name} rejected {op}: {}.", reject_text(*reason)),
        ),
        OpState::Executing if r.op == Op::Shutdown => (
            "executing",
            format!("{name} shutdown: started. The device goes offline, as expected."),
        ),
        OpState::Executing => (
            "executing",
            format!("{name} {op}: started. I report the result after the device starts again."),
        ),
        OpState::Accepted => ("executing", format!("{name} {op}: accepted.")),
        OpState::KeyRotated { .. } => ("ok", format!("{name} {op}: done.")),
        OpState::Interrupted => (
            "failed",
            format!("{name} {op} failed: the agent restarted, the machine did not."),
        ),
        OpState::Uncertain if r.op.is_power() => (
            "uncertain",
            format!(
                "{name} {op}: result uncertain. The device started again, \
                 maybe not because of this command."
            ),
        ),
        OpState::Uncertain => (
            "uncertain",
            format!("{name} {op}: result uncertain. The agent stopped while it ran the command."),
        ),
    }
}

const UPDATE_USAGE: &str = "Send /update NAME X.Y.Z, for example /update laptop 0.3.0. \
The version is a release in devicemesh-releases.";

/// `NAME X.Y.Z [confirm]` as the update operation and `NAME [confirm]`, the form of the other
/// commands that ask first.
fn update_arg(arg: &str) -> Option<(Op, String)> {
    let arg = arg.trim();
    let (rest, confirm) = match arg.strip_suffix(" confirm") {
        Some(rest) => (rest.trim_end(), " confirm"),
        None => (arg, ""),
    };
    let (name, version) = rest.rsplit_once(char::is_whitespace)?;
    let version = devicemesh_release::Version::parse(version)?;
    Some((Op::Update(version), format!("{}{confirm}", name.trim_end())))
}

fn op_name(op: Op) -> &'static str {
    match op {
        Op::Status => "status",
        Op::Uptime => "uptime",
        Op::NetDiag => "netdiag",
        Op::PublicIp => "publicip",
        Op::Restart => "restart",
        Op::Shutdown => "shutdown",
        Op::RotateKey => "rotatekey",
        Op::Update(_) => "update",
        Op::DesktopGrant(_) => "desktop",
        Op::DesktopStop => "desktop stop",
        Op::SetRelay(_) => "setrelay",
    }
}

fn alias(d: &DeviceRecord) -> String {
    d.alias.as_ref().map_or("?".into(), |f| shown(&f.value))
}

pub fn default_dir() -> PathBuf {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .unwrap_or_default();
    Path::new(&home).join(".config").join("devicemesh-bot")
}

#[cfg(test)]
mod tests {
    use super::shown;

    #[test]
    fn a_slash_inside_a_name_is_kept_but_not_first() {
        assert_eq!(shown("tabriz/macbook"), "tabriz/macbook");
        assert_eq!(shown("/start"), "?start");
        assert_eq!(shown("a\nb\u{202e}c"), "a?b?c");
    }
}
