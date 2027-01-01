//! The records of `journal.jsonl` and the snapshot that starts a rotated journal (ADR 0008).

use crate::State;
use crate::health::HealthAlert;
use crate::registry::Registry;
use crate::schedule::Schedule;
use devicemesh_protocol::{
    CommandId, DeviceId, KeyRotation, Op, OpResult, OwnerId, PairRequest, PairingId,
};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

/// One line of `journal.jsonl`. Security decisions are written here first (ADR 0008).
#[derive(Serialize, Deserialize)]
#[serde(tag = "rec", rename_all = "snake_case")]
// `Op` is `Copy` and holds a device-to-device target inline; records are written one at a time.
#[allow(clippy::large_enum_variant)]
pub(crate) enum Record {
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
    /// Written by older bots: the device was revoked. Replay deletes it, as
    /// [`Record::DeviceDeleted`].
    DeviceRevoked {
        device_id: DeviceId,
        at: u64,
    },
    /// The owner deleted the device: its record leaves the registry, and the same Device ID and
    /// key may pair again with a new pairing request.
    DeviceDeleted {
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
        /// The values of a ready action's parameters (bots from 1.11.0), kept until the next
        /// compaction after the result, as the command itself.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        values: Vec<devicemesh_protocol::ActionValue>,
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
    /// `rotate-controller-key`: new QR joins carry this key; each device moves to it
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
    /// The owner's own name for a device (`/rename`). None: the name the agent reports again.
    DeviceNamed {
        device_id: DeviceId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// The device's group label (`/group`). None: in no group.
    DeviceGrouped {
        device_id: DeviceId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group: Option<String>,
    },
    /// The offline alert (`/watch`) is on or off for the device.
    WatchSet {
        device_id: DeviceId,
        on: bool,
    },
    /// The health alert settings of the device (`/alert`). The alerts sent are not kept here.
    AlertLimits {
        device_id: DeviceId,
        #[serde(flatten)]
        limits: Limits,
    },
    /// The owner's time zone for schedules (`/timezone`), in minutes from UTC.
    TimeZoneSet {
        minutes: i16,
    },
    /// A schedule as it is now: new, or moved to its next run.
    ScheduleSet {
        schedule: Schedule,
    },
    /// The schedule is gone: cancelled, or a one-time schedule that ran.
    ScheduleRemoved {
        id: u32,
    },
    /// The last runs of ready actions on one device, oldest first, at most
    /// [`crate::action::HISTORY_RUNS`] (bots from 1.11.0). Each record holds the whole list, so a
    /// later one replaces it; a delete of the device removes it.
    ActionHistory {
        device_id: DeviceId,
        runs: Vec<crate::action::ActionRun>,
    },
}

/// One line of the journal as this bot reads it: a record it knows, or a record of a newer
/// kind, kept as it is. A newer bot's records then neither stop this bot nor get lost when
/// it rotates the journal.
#[derive(Serialize)]
#[serde(untagged)]
// Like `Record`: lines are read once, at the start and at a rotation.
#[allow(clippy::large_enum_variant)]
pub(crate) enum Line {
    Known(Record),
    Other(serde_json::Value),
}

impl<'de> Deserialize<'de> for Line {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = serde_json::Value::deserialize(d)?;
        match Record::deserialize(&v) {
            Ok(r) => Ok(Self::Known(r)),
            // Only an unknown kind is kept; a known kind that does not read is damage.
            Err(e) if e.to_string().starts_with("unknown variant") => Ok(Self::Other(v)),
            Err(e) => Err(serde::de::Error::custom(e)),
        }
    }
}

/// The records this bot knows, in their order.
pub(crate) fn known(lines: Vec<Line>) -> Vec<Record> {
    lines
        .into_iter()
        .filter_map(|l| match l {
            Line::Known(r) => Some(r),
            Line::Other(_) => None,
        })
        .collect()
}

/// The health alert settings of one device, as `/alert` sets them.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Limits {
    #[serde(default, skip_serializing_if = "is_false")]
    pub off: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<u8>,
    /// Bots since 1.10.0; an older bot reads the record without them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery: Option<u8>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl Limits {
    pub fn of(a: &HealthAlert) -> Self {
        Self {
            off: a.off,
            disk: a.disk,
            memory: a.memory,
            cpu: a.cpu,
            battery: a.battery,
        }
    }
}

/// The owner's settings as the journal holds them (names, groups, alerts, time zone,
/// schedules). An entry is there only if the journal has a record for it, so a state file from
/// an older bot, whose settings have no records yet, keeps them. [`Bot::sync_settings`]
/// journals what the state holds and this does not.
#[derive(Debug, Default, Clone)]
pub(crate) struct Settings {
    pub names: HashMap<DeviceId, Option<String>>,
    pub groups: HashMap<DeviceId, Option<String>>,
    pub watched: HashMap<DeviceId, bool>,
    pub limits: HashMap<DeviceId, Limits>,
    pub tz: Option<i16>,
    /// None: removed.
    pub schedules: BTreeMap<u32, Option<Schedule>>,
    /// The last runs of ready actions of each device ([`Record::ActionHistory`]).
    pub histories: HashMap<DeviceId, Vec<crate::action::ActionRun>>,
}

impl Settings {
    /// Take in one record, if it is a settings record or a delete.
    pub fn apply(&mut self, r: &Record) {
        match r {
            Record::DeviceNamed { device_id, name } => {
                self.names.insert(*device_id, name.clone());
            }
            Record::DeviceGrouped { device_id, group } => {
                self.groups.insert(*device_id, group.clone());
            }
            Record::WatchSet { device_id, on } => {
                self.watched.insert(*device_id, *on);
            }
            Record::AlertLimits { device_id, limits } => {
                self.limits.insert(*device_id, *limits);
            }
            Record::TimeZoneSet { minutes } => self.tz = Some(*minutes),
            Record::ScheduleSet { schedule } => {
                self.schedules.insert(schedule.id, Some(schedule.clone()));
            }
            Record::ScheduleRemoved { id } => {
                self.schedules.insert(*id, None);
            }
            Record::ActionHistory { device_id, runs } => {
                self.histories.insert(*device_id, runs.clone());
            }
            Record::DeviceRevoked { device_id, .. } | Record::DeviceDeleted { device_id, .. } => {
                self.forget(*device_id);
            }
            _ => {}
        }
    }

    /// The device left the registry: what the journal holds for it goes too.
    pub fn forget(&mut self, id: DeviceId) {
        self.names.remove(&id);
        self.groups.remove(&id);
        self.watched.remove(&id);
        self.limits.remove(&id);
        self.histories.remove(&id);
        self.schedules.retain(|_, s| {
            s.as_ref()
                .is_none_or(|s| s.group.is_some() || s.device != id)
        });
    }

    /// Put these settings into a state that did not come from `state.json` itself (a backup,
    /// or nothing): the journal is newer then. Settings of devices that the registry does not
    /// hold are left out.
    pub fn restore(&self, state: &mut State) {
        let known = |state: &State, id: &DeviceId| state.registry.get(*id).is_some();
        for (id, name) in &self.names {
            let _ = state.registry.set_name(*id, name.clone());
        }
        for (id, group) in &self.groups {
            let _ = state.registry.set_group(*id, group.clone());
        }
        for (id, on) in &self.watched {
            if *on && known(state, id) {
                state.watched.insert(*id);
            } else {
                state.watched.remove(id);
            }
        }
        for (id, l) in &self.limits {
            if !known(state, id) {
                continue;
            }
            let a = state.health.entry(*id).or_default();
            (a.off, a.disk, a.memory, a.cpu, a.battery) =
                (l.off, l.disk, l.memory, l.cpu, l.battery);
            if *a == HealthAlert::default() {
                state.health.remove(id);
            }
        }
        if let Some(tz) = self.tz {
            state.tz_minutes = tz;
        }
        for (id, s) in &self.schedules {
            state.schedules.retain(|o| o.id != *id);
            if let Some(s) = s
                .as_ref()
                .filter(|s| s.group.is_some() || known(state, &s.device))
            {
                state.schedules.push(s.clone());
            }
        }
        state.schedules.sort_by_key(|s| s.id);
    }

    /// The records that bring these settings to what `state` holds. Only devices in the
    /// registry count.
    pub fn changes(&self, state: &State) -> Vec<Record> {
        let mut out = Vec::new();
        for d in state.registry.devices() {
            let id = d.device_id;
            if self.names.get(&id).cloned().flatten() != d.name {
                out.push(Record::DeviceNamed {
                    device_id: id,
                    name: d.name.clone(),
                });
            }
            if self.groups.get(&id).cloned().flatten() != d.group {
                out.push(Record::DeviceGrouped {
                    device_id: id,
                    group: d.group.clone(),
                });
            }
            let on = state.watched.contains(&id);
            if self.watched.get(&id).copied().unwrap_or(false) != on {
                out.push(Record::WatchSet { device_id: id, on });
            }
            let limits = state.health.get(&id).map(Limits::of).unwrap_or_default();
            if self.limits.get(&id).copied().unwrap_or_default() != limits {
                out.push(Record::AlertLimits {
                    device_id: id,
                    limits,
                });
            }
        }
        if self.tz.unwrap_or(0) != state.tz_minutes {
            out.push(Record::TimeZoneSet {
                minutes: state.tz_minutes,
            });
        }
        for (id, s) in &self.schedules {
            if s.is_some() && !state.schedules.iter().any(|o| o.id == *id) {
                out.push(Record::ScheduleRemoved { id: *id });
            }
        }
        for s in &state.schedules {
            if self.schedules.get(&s.id) != Some(&Some(s.clone())) {
                out.push(Record::ScheduleSet {
                    schedule: s.clone(),
                });
            }
        }
        out
    }
}

impl crate::Bot {
    /// Journal the settings that the state holds and the journal does not (ADR 0008), so a
    /// state rebuilt from the journal keeps names, groups, alerts, the time zone and the
    /// schedules. Called after the state file is saved. Does nothing while held.
    pub(crate) fn sync_settings(&mut self) -> Result<(), crate::BotError> {
        if self.settings_held {
            return Ok(());
        }
        // Each one counts as journaled only once it is written: a failed write is tried again
        // at the next change.
        for r in self.journaled.changes(&self.state) {
            self.journal.append(&r)?;
            self.journaled.apply(&r);
        }
        Ok(())
    }

    /// The bot started and has not polled Telegram yet ([`Bot::hold_settings`]): a self-update
    /// may still roll back to a bot before 1.10.0, which stops at a journal line that it cannot
    /// read. So no command of 1.10.0 alone goes out then ([`Bot::just_started`]).
    pub(crate) fn rollback_possible(&self) -> bool {
        self.settings_held
    }

    /// The answer to a command of 1.10.0 alone while [`Bot::rollback_possible`].
    pub(crate) fn just_started(&self) -> String {
        crate::ts!(
            self.lang(),
            "The bot has just started and is not fully ready yet. Try again in a minute.",
            "Bot indicə işə düşüb və hələ tam hazır deyil. Bir dəqiqədən sonra yenidən cəhd edin.",
            "Бот только что запустился и ещё не совсем готов. Попробуйте снова через минуту.",
        )
        .into()
    }

    /// Keep settings out of the journal for now. A bot before 1.10.0 cannot read these records
    /// and stops, so the bot holds them until its first good Telegram poll: a self-update that
    /// rolls back happens only before that poll. The commands that only 1.10.0 writes wait too
    /// ([`Bot::rollback_possible`]).
    pub fn hold_settings(&mut self) {
        self.settings_held = true;
    }

    /// Journal settings from now on, and at once every setting the journal lacks: those of an
    /// older bot, and those changed while held.
    pub fn release_settings(&mut self) -> Result<(), crate::BotError> {
        self.settings_held = false;
        self.sync_settings()
    }
}

/// The records that replay still needs, in their order: the identity, the owner binding or the open
/// `/start` token, every device decision, the commands without a final answer, and the last update ID.
/// Settings records keep only the last one of each key, and none of a device deleted after it.
/// Lines of a newer kind stay where they are.
pub(crate) fn snapshot(lines: Vec<Line>) -> Vec<Line> {
    let records: Vec<Option<&Record>> = lines
        .iter()
        .map(|l| match l {
            Line::Known(r) => Some(r),
            Line::Other(_) => None,
        })
        .collect();
    let mut last_key = HashMap::new();
    let mut deleted = HashMap::new();
    for (i, r) in records.iter().enumerate() {
        let Some(r) = r else { continue };
        if let Some(k) = setting_key(r) {
            last_key.insert(k, i);
        }
        if let Record::DeviceRevoked { device_id, .. } | Record::DeviceDeleted { device_id, .. } = r
        {
            deleted.insert(*device_id, i);
        }
    }
    let setting_kept = |i: usize, r: &Record| {
        let last = setting_key(r).is_some_and(|k| last_key.get(&k) == Some(&i));
        let gone = setting_device(r).is_some_and(|d| deleted.get(&d).is_some_and(|&j| j > i));
        last && !gone
    };
    let mut last_update = None;
    let mut power = HashSet::new();
    let (mut answered, mut closed) = (HashSet::new(), HashSet::new());
    let (mut last_bound, mut last_token) = (None, None);
    for (i, r) in records.iter().enumerate() {
        let Some(r) = r else { continue };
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
    let keep: Vec<bool> = records
        .iter()
        .enumerate()
        .map(|(i, r)| match r {
            None => true,
            Some(Record::OwnerBound { .. }) => Some(i) == last_bound,
            Some(Record::StartToken { .. }) => Some(i) == last_token && last_token > last_bound,
            Some(Record::Update { .. }) => false,
            Some(
                Record::CommandSent { command_id, .. }
                | Record::CommandDone { command_id, .. }
                | Record::OpMessage { command_id, .. },
            ) => open(command_id),
            Some(r) if setting_key(r).is_some() => setting_kept(i, r),
            Some(_) => true,
        })
        .collect();
    let mut kept: Vec<Line> = lines
        .into_iter()
        .zip(keep)
        .filter_map(|(l, k)| k.then_some(l))
        .collect();
    kept.extend(last_update.map(|update_id| Line::Known(Record::Update { update_id })));
    kept
}

/// What a settings record sets: a later record of the same key replaces it.
#[derive(PartialEq, Eq, Hash)]
enum SettingKey {
    Name(DeviceId),
    Group(DeviceId),
    Watch(DeviceId),
    Limits(DeviceId),
    TimeZone,
    Schedule(u32),
    ActionHistory(DeviceId),
}

fn setting_key(r: &Record) -> Option<SettingKey> {
    Some(match r {
        Record::DeviceNamed { device_id, .. } => SettingKey::Name(*device_id),
        Record::DeviceGrouped { device_id, .. } => SettingKey::Group(*device_id),
        Record::WatchSet { device_id, .. } => SettingKey::Watch(*device_id),
        Record::AlertLimits { device_id, .. } => SettingKey::Limits(*device_id),
        Record::TimeZoneSet { .. } => SettingKey::TimeZone,
        Record::ScheduleSet { schedule } => SettingKey::Schedule(schedule.id),
        Record::ScheduleRemoved { id } => SettingKey::Schedule(*id),
        Record::ActionHistory { device_id, .. } => SettingKey::ActionHistory(*device_id),
        _ => return None,
    })
}

/// The device a settings record belongs to: a delete of it after the record makes it moot.
fn setting_device(r: &Record) -> Option<DeviceId> {
    match r {
        Record::DeviceNamed { device_id, .. }
        | Record::DeviceGrouped { device_id, .. }
        | Record::WatchSet { device_id, .. }
        | Record::AlertLimits { device_id, .. }
        | Record::ActionHistory { device_id, .. } => Some(*device_id),
        Record::ScheduleSet { schedule } if schedule.group.is_none() => Some(schedule.device),
        _ => None,
    }
}

/// What the journal says, after a replay of all its records in order.
pub(crate) struct Replay {
    /// From `Init`. None: the bot was never set up.
    pub owner_id: Option<OwnerId>,
    /// The controller key, from `Init` or the last finished controller key change.
    pub controller: Option<String>,
    /// The new controller key while a change is open (ADR 0019).
    pub new_controller: Option<String>,
    pub owner_user: Option<i64>,
    /// The open `/start` token: its hash and expiry.
    pub start: Option<(String, u64)>,
    pub last_update_id: Option<i64>,
    /// Restarts and shutdowns without a final result.
    pub open_power: HashMap<CommandId, (DeviceId, Op)>,
    /// Key rotations sent and not applied.
    pub rotations: HashMap<CommandId, DeviceId>,
    /// The message of each open restart or shutdown.
    pub op_messages: HashMap<CommandId, (i64, i64)>,
    /// Commands without a `CommandDone`: the last bot stop cut their dial.
    pub unfinished: Vec<(CommandId, DeviceId, Op)>,
    /// The device and viewer decisions, for [`apply_decisions`] once the state is loaded.
    pub decisions: Vec<Record>,
    /// The owner's settings, as the journal holds them.
    pub settings: Settings,
}

/// Replay the records of the journal, oldest first.
pub(crate) fn replay(records: Vec<Record>) -> Replay {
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
    let mut settings = Settings::default();
    for r in records {
        settings.apply(&r);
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
            r if setting_key(&r).is_some() => {}
            r => decisions.push(r),
        }
    }
    op_messages.retain(|id, _| open_power.contains_key(id));
    Replay {
        owner_id,
        controller,
        new_controller,
        owner_user,
        start,
        last_update_id,
        open_power,
        rotations,
        op_messages,
        unfinished,
        decisions,
        settings,
    }
}

/// Apply the decisions of [`Replay`] to the state loaded from `state.json`.
pub(crate) fn apply_decisions(decisions: Vec<Record>, state: &mut State) {
    // The journal wins over the state files, so an old state.json.bak cannot undo a delete (ADR 0008).
    // An error here means the state already holds the decision.
    // A device can be deleted and paired again: the state may hold a later pairing than the
    // record replays now. A decision applies only to the pairing it was made for: the last
    // pairing request of its device so far, by its pairing ID.
    let mut pairing: HashMap<DeviceId, PairingId> = HashMap::new();
    for r in decisions {
        let registry = &mut state.registry;
        let ours = |registry: &Registry, id: DeviceId| {
            pairing
                .get(&id)
                .is_none_or(|&p| registry.from_pairing(id, p))
        };
        let _ = match r {
            Record::DevicePending { request, .. } => {
                let added = registry.add_pending(&request);
                pairing.insert(request.device_id, request.pairing_id);
                added
            }
            Record::DeviceApproved { device_id, at } if ours(registry, device_id) => {
                registry.approve(device_id, at).map(drop)
            }
            Record::DeviceRevoked { device_id, .. } | Record::DeviceDeleted { device_id, .. }
                if ours(registry, device_id) =>
            {
                registry.delete(device_id).map(drop)
            }
            Record::KeyRotated {
                device_id,
                rotation,
                seq,
                ..
            } if ours(registry, device_id) => {
                registry.rotate_key(device_id, &rotation, seq).map(drop)
            }
            Record::ControllerKeySwitched {
                device_id,
                public_key,
                ..
            } if ours(registry, device_id) => registry.set_controller_key(device_id, &public_key),
            Record::ControllerRotationFinished {
                old_public_key,
                stranded,
                ..
            } => {
                for id in stranded {
                    if ours(registry, id) {
                        let _ = registry.set_controller_key(id, &old_public_key);
                    }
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
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::registry::AuthState;
    use devicemesh_protocol::{Addresses, generate_signing_key, key_to_text};

    fn request(owner_id: OwnerId, device_id: DeviceId, key: &str) -> Box<PairRequest> {
        Box::new(PairRequest {
            pairing_id: PairingId::new(),
            owner_id,
            device_id,
            device_public_key: key.into(),
            alias: "PC".into(),
            os: "linux".into(),
            os_version: String::new(),
            agent_version: "0.1.0".into(),
            addresses: Addresses::default(),
            created_at: 1,
            mac: String::new(),
        })
    }

    fn state(owner_id: OwnerId) -> State {
        State {
            schema_version: crate::STATE_SCHEMA_VERSION,
            mail: None,
            registry: Registry::new(owner_id),
            viewers: Vec::new(),
            lang: None,
            watched: Default::default(),
            health: Default::default(),
            tz_minutes: 0,
            schedules: Vec::new(),
        }
    }

    #[test]
    fn replay_deletes_a_device_for_deleted_and_older_revoked_records() {
        let owner = OwnerId::new();
        let (a, b) = (DeviceId::new(), DeviceId::new());
        let ka = key_to_text(&generate_signing_key().unwrap().verifying_key());
        let kb = key_to_text(&generate_signing_key().unwrap().verifying_key());
        let (ra, rb) = (request(owner, a, &ka), request(owner, b, &kb));
        let decisions = |gone: Record| {
            vec![
                Record::DevicePending {
                    request: ra.clone(),
                    at: 1,
                },
                Record::DeviceApproved {
                    device_id: a,
                    at: 2,
                },
                Record::DevicePending {
                    request: rb.clone(),
                    at: 3,
                },
                Record::DeviceApproved {
                    device_id: b,
                    at: 4,
                },
                gone,
            ]
        };
        for gone in [
            Record::DeviceDeleted {
                device_id: a,
                at: 5,
            },
            Record::DeviceRevoked {
                device_id: a,
                at: 5,
            },
        ] {
            // From an empty state (both files lost), and onto a state from before the delete.
            let mut fresh = state(owner);
            apply_decisions(decisions(gone), &mut fresh);
            assert!(fresh.registry.get(a).is_none());
            assert_eq!(fresh.registry.get(b).unwrap().auth, AuthState::Authorized);
        }
        let mut old = state(owner);
        let mut pre = decisions(Record::Update { update_id: 0 });
        pre.pop();
        apply_decisions(pre, &mut old);
        assert!(old.registry.get(a).is_some());
        apply_decisions(
            decisions(Record::DeviceDeleted {
                device_id: a,
                at: 5,
            }),
            &mut old,
        );
        assert!(old.registry.get(a).is_none());
    }

    #[test]
    fn replay_applies_an_old_pairing_s_decisions_only_to_that_pairing() {
        let owner = OwnerId::new();
        let a = DeviceId::new();
        let key = key_to_text(&generate_signing_key().unwrap().verifying_key());
        let (first, second) = (request(owner, a, &key), request(owner, a, &key));
        let journal = vec![
            Record::DevicePending {
                request: first,
                at: 1,
            },
            Record::DeviceApproved {
                device_id: a,
                at: 2,
            },
            Record::DeviceDeleted {
                device_id: a,
                at: 3,
            },
            Record::DevicePending {
                request: second.clone(),
                at: 4,
            },
        ];
        // The state already holds the second pairing, still pending.
        let mut s = state(owner);
        s.registry.add_pending(&second).unwrap();
        apply_decisions(journal, &mut s);
        let d = s.registry.get(a).unwrap();
        assert_eq!(
            d.auth,
            AuthState::Pending,
            "the first approve is not this pairing's"
        );
        assert_eq!(d.pairing_id, Some(second.pairing_id));
    }

    #[test]
    fn a_rotation_keeps_the_last_setting_of_each_kind_and_lines_of_a_newer_kind() {
        let (a, b) = (DeviceId::new(), DeviceId::new());
        let named = |device_id, name: &str| {
            Line::Known(Record::DeviceNamed {
                device_id,
                name: Some(name.into()),
            })
        };
        let newer = serde_json::json!({"rec": "from_a_newer_bot", "x": 1});
        let lines = vec![
            named(a, "One"),
            named(b, "Gone"),
            Line::Other(newer.clone()),
            Line::Known(Record::TimeZoneSet { minutes: 60 }),
            named(a, "Two"),
            Line::Known(Record::DeviceDeleted {
                device_id: b,
                at: 1,
            }),
            Line::Known(Record::TimeZoneSet { minutes: 240 }),
            Line::Known(Record::ScheduleRemoved { id: 3 }),
        ];
        let kept: Vec<serde_json::Value> = snapshot(lines)
            .iter()
            .map(|l| serde_json::to_value(l).unwrap())
            .collect();
        assert_eq!(
            kept,
            vec![
                newer,
                serde_json::json!({"rec": "device_named", "device_id": a, "name": "Two"}),
                serde_json::json!({"rec": "device_deleted", "device_id": b, "at": 1}),
                serde_json::json!({"rec": "time_zone_set", "minutes": 240}),
                serde_json::json!({"rec": "schedule_removed", "id": 3}),
            ]
        );
    }

    #[test]
    fn a_line_of_a_newer_kind_is_kept_and_a_damaged_known_one_is_not() {
        let other: Line = serde_json::from_str(r#"{"rec":"later","y":[1]}"#).unwrap();
        assert!(matches!(&other, Line::Other(v) if v["y"][0] == 1));
        assert_eq!(
            serde_json::to_string(&other).unwrap(),
            r#"{"rec":"later","y":[1]}"#
        );
        let known: Line = serde_json::from_str(r#"{"rec":"update","update_id":5}"#).unwrap();
        assert!(matches!(
            known,
            Line::Known(Record::Update { update_id: 5 })
        ));
        let limits: Line = serde_json::from_str(&format!(
            r#"{{"rec":"alert_limits","device_id":"{}","disk":15}}"#,
            DeviceId::new()
        ))
        .unwrap();
        assert!(matches!(
            limits,
            Line::Known(Record::AlertLimits {
                limits: Limits {
                    off: false,
                    disk: Some(15),
                    memory: None,
                    cpu: None,
                    battery: None,
                },
                ..
            })
        ));
        let limits: Line = serde_json::from_str(&format!(
            r#"{{"rec":"alert_limits","device_id":"{}","cpu":80,"battery":20}}"#,
            DeviceId::new()
        ))
        .unwrap();
        assert!(matches!(
            limits,
            Line::Known(Record::AlertLimits {
                limits: Limits {
                    cpu: Some(80),
                    battery: Some(20),
                    disk: None,
                    ..
                },
                ..
            })
        ));
        assert!(serde_json::from_str::<Line>(r#"{"rec":"update","update_id":"x"}"#).is_err());
        assert!(serde_json::from_str::<Line>(r#"{"no_kind":1}"#).is_err());
    }

    #[test]
    fn replay_keeps_open_power_operations_and_cut_dials() {
        let (device, restart, status) = (DeviceId::new(), CommandId::new(), CommandId::new());
        let sent = |update_id, command_id, op| Record::CommandSent {
            update_id,
            command_id,
            device_id: device,
            op,
            at: 0,
            values: Vec::new(),
        };
        let r = replay(vec![
            Record::StartToken {
                hash: "h".into(),
                expires_at: 1,
            },
            Record::OwnerBound {
                telegram_user_id: 7,
                at: 0,
            },
            Record::Update { update_id: 5 },
            sent(3, restart, Op::Restart),
            Record::OpMessage {
                command_id: restart,
                chat_id: 7,
                message_id: 9,
            },
            Record::CommandDone {
                command_id: restart,
                result: Err("no result".into()),
                at: 0,
            },
            sent(6, status, Op::Status),
        ]);
        assert_eq!((r.owner_user, r.start), (Some(7), None));
        assert_eq!(r.last_update_id, Some(6));
        // No final result: the restart stays open with its message, but its dial ended.
        assert_eq!(r.open_power.get(&restart), Some(&(device, Op::Restart)));
        assert_eq!(r.op_messages.get(&restart), Some(&(7, 9)));
        assert_eq!(r.unfinished, vec![(status, device, Op::Status)]);
        assert!(r.owner_id.is_none() && r.decisions.is_empty());
    }
}
