//! Device registry of the bot (docs/ARCHITECTURE.md, "Device registry").
//!
//! Every state field keeps the `seq` of the event that set it, so a delayed
//! older event never overwrites newer state.

use devicemesh_protocol::{
    Addresses, DeviceId, DisplayInfo, Envelope, Error, Event, EventData, EventId, JOURNAL_OPS,
    JOURNAL_OUTBOX, KeyRotation, Kind, MAX_NIC_SUBNETS, MAX_NICS, Nic, OpResult, OwnerId,
    PairRequest, PairingId, SECURITY_STATE_RESET, VerifyingKey, key_from_text,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;

/// How many event IDs per device are kept for duplicate detection.
const SEEN_LIMIT: usize = 4096;

/// Events held for one pending device, newest kept. Each envelope is at most 64 KiB, so this caps
/// what one paired but unapproved device can add to `state.json` (audit L1).
pub const HELD_LIMIT: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Field<T> {
    pub value: T,
    pub seq: u64,
}

fn set<T>(field: &mut Option<Field<T>>, value: T, seq: u64) -> bool {
    if field.as_ref().is_some_and(|f| f.seq >= seq) {
        return false;
    }
    *field = Some(Field { value, seq });
    true
}

/// The display report of the newest `Hello` (docs/ARCHITECTURE.md, "Display information"), with
/// the `seq` of that `Hello` and when the bot got it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplaySeen {
    pub info: DisplayInfo,
    pub seq: u64,
    pub at: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthState {
    Pending,
    Authorized,
}

/// The `auth` of a device that an older bot revoked. Such a device is dropped when the registry
/// loads: a deleted device is not in the registry at all.
const REVOKED: &str = "revoked";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeviceRecord {
    pub device_id: DeviceId,
    /// Device public key, base64url. The key accepted for this device.
    pub public_key: String,
    /// The key before the last rotation (ADR 0019), with the last `seq` it may still sign:
    /// events it signed before the rotation can still be in its outbox.
    #[serde(default)]
    pub retired_key: Option<Field<String>>,
    /// The controller public key this device pins, base64url. None: the bot's key at pairing,
    /// before any controller key change (ADR 0019).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller_key: Option<String>,
    pub auth: AuthState,
    pub registered_at: Option<u64>,
    pub alias: Option<Field<String>>,
    pub os: Option<Field<String>>,
    pub os_version: Option<Field<String>>,
    pub agent_version: Option<Field<String>>,
    pub addresses: Option<Field<Addresses>>,
    pub vpn: Option<Field<Vec<IpAddr>>>,
    pub last_boot_at: Option<Field<u64>>,
    pub last_seen_at: u64,
    pub last_heartbeat_at: Option<u64>,
    /// Absent in files of older bots, and until an agent that reports it connects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<DisplaySeen>,
    /// Paired through QR pairing (join): a device that lost the answer may ask for its
    /// settings again with the same key and Device ID.
    #[serde(default)]
    pub via_join: bool,
    /// The pairing ID of the request this record came from: one per QR join (or old pairing code).
    /// The journal replay tells this pairing from an earlier one of the same Device ID by it.
    /// None in files of older bots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pairing_id: Option<PairingId>,
    /// The owner's own name for the device (`/rename`), shown in place of the agent's alias.
    /// None: the alias. Only the bot keeps it; the agent never sees it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The owner's group label (`/group`), such as "Home". Lists show the device under it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// The wired and wireless network cards of the newest `Hello` that reported any, for
    /// Wake-on-LAN (`/wake`). Kept while the device sleeps. None in files of older bots and until
    /// an agent from 1.9.0 answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nics: Option<Field<Vec<Nic>>>,
    seen: BTreeSet<EventId>,
    /// Events received while the device was pending. Applied after approval.
    held: Vec<Envelope>,
}

/// What happened to one incoming event envelope.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Verified and recorded. `changed` is false if newer state already existed.
    /// `results`: operation results the event carries, all of this device. `journals`: the
    /// damaged journals that the device's agent set aside ([`JOURNAL_OPS`], [`JOURNAL_OUTBOX`]),
    /// only kinds this bot knows.
    Applied {
        device: DeviceId,
        changed: bool,
        results: Vec<OpResult>,
        journals: Vec<String>,
    },
    /// A `KEY_ROTATED` event, signed by the current key. The bot checks it against its
    /// journal before [`Registry::rotate_key`] (ADR 0019).
    KeyRotated {
        device: DeviceId,
        rotation: KeyRotation,
        seq: u64,
    },
    Duplicate,
    /// Kept until the owner approves the device.
    Held,
    /// Not from a known key, or not for this owner. Counted, not trusted.
    Quarantined(String),
    /// Verified key, but the message breaks a rule. Report to the owner.
    Security {
        device: DeviceId,
        reason: String,
    },
}

/// Why an event envelope is not applied: the [`Outcome`]s that change no field.
#[derive(Debug)]
enum Refused {
    Duplicate,
    Held,
    Quarantined(String),
    Security { device: DeviceId, reason: String },
}

impl From<Refused> for Outcome {
    fn from(r: Refused) -> Self {
        match r {
            Refused::Duplicate => Outcome::Duplicate,
            Refused::Held => Outcome::Held,
            Refused::Quarantined(why) => Outcome::Quarantined(why),
            Refused::Security { device, reason } => Outcome::Security { device, reason },
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(try_from = "RegistryFile")]
pub struct Registry {
    pub owner_id: Option<OwnerId>,
    devices: BTreeMap<DeviceId, DeviceRecord>,
}

/// The registry as `state.json` holds it. Files of older bots can hold revoked devices.
#[derive(Deserialize)]
struct RegistryFile {
    owner_id: Option<OwnerId>,
    devices: BTreeMap<DeviceId, serde_json::Value>,
}

impl TryFrom<RegistryFile> for Registry {
    type Error = serde_json::Error;

    /// Drop the devices an older bot revoked: they count as deleted (ADR 0008).
    fn try_from(file: RegistryFile) -> Result<Self, Self::Error> {
        let mut devices = BTreeMap::new();
        for (id, rec) in file.devices {
            if rec.get("auth").and_then(|a| a.as_str()) != Some(REVOKED) {
                devices.insert(id, serde_json::from_value(rec)?);
            }
        }
        Ok(Self {
            owner_id: file.owner_id,
            devices,
        })
    }
}

impl Registry {
    pub fn new(owner_id: OwnerId) -> Self {
        Self {
            owner_id: Some(owner_id),
            devices: BTreeMap::new(),
        }
    }

    pub fn get(&self, id: DeviceId) -> Option<&DeviceRecord> {
        self.devices.get(&id)
    }

    #[cfg(test)]
    pub(crate) fn get_mut(&mut self, id: DeviceId) -> Option<&mut DeviceRecord> {
        self.devices.get_mut(&id)
    }

    pub fn devices(&self) -> impl Iterator<Item = &DeviceRecord> {
        self.devices.values()
    }

    /// Does the record of `id` come from the pairing `pairing`? Also true for a record without a
    /// pairing ID (a file of an older bot) and for an unknown device.
    pub fn from_pairing(&self, id: DeviceId, pairing: PairingId) -> bool {
        self.devices
            .get(&id)
            .is_none_or(|d| d.pairing_id.is_none_or(|p| p == pairing))
    }

    /// Add a device from a pairing request that [`devicemesh_protocol::PairingCode::verify_request`] accepted.
    pub fn add_pending(&mut self, req: &PairRequest) -> Result<(), String> {
        if self.devices.contains_key(&req.device_id) {
            return Err("device ID already known".into());
        }
        if self.devices.values().any(|d| {
            d.public_key == req.device_public_key
                || d.retired_key
                    .as_ref()
                    .is_some_and(|r| r.value == req.device_public_key)
        }) {
            return Err("device key already known".into());
        }
        let seq = req.created_at;
        self.devices.insert(
            req.device_id,
            DeviceRecord {
                device_id: req.device_id,
                public_key: req.device_public_key.clone(),
                retired_key: None,
                controller_key: None,
                auth: AuthState::Pending,
                registered_at: None,
                alias: Some(Field {
                    value: req.alias.clone(),
                    seq,
                }),
                os: Some(Field {
                    value: req.os.clone(),
                    seq,
                }),
                os_version: Some(Field {
                    value: req.os_version.clone(),
                    seq,
                }),
                agent_version: Some(Field {
                    value: req.agent_version.clone(),
                    seq,
                }),
                addresses: Some(Field {
                    value: req.addresses.clone(),
                    seq,
                }),
                vpn: Some(Field {
                    value: req.addresses.vpn.clone(),
                    seq,
                }),
                last_boot_at: None,
                last_seen_at: req.created_at,
                last_heartbeat_at: None,
                display: None,
                via_join: false,
                pairing_id: Some(req.pairing_id),
                name: None,
                group: None,
                nics: None,
                seen: BTreeSet::new(),
                held: Vec::new(),
            },
        );
        Ok(())
    }

    /// Owner approval. Applies held events in `seq` order.
    pub fn approve(&mut self, id: DeviceId, now_ms: u64) -> Result<Vec<Outcome>, String> {
        let rec = self.devices.get_mut(&id).ok_or("unknown device")?;
        if rec.auth != AuthState::Pending {
            return Err("device is not pending".into());
        }
        rec.auth = AuthState::Authorized;
        rec.registered_at = Some(now_ms);
        let held = std::mem::take(&mut rec.held);
        let mut events: Vec<(u64, Envelope)> = held
            .into_iter()
            .filter_map(|env| {
                let key = key_from_text(&rec.public_key).ok()?;
                let ev: Event = env.open_from_device(Kind::Event, id, &key).ok()?;
                Some((ev.seq, env))
            })
            .collect();
        events.sort_by_key(|(seq, _)| *seq);
        Ok(events
            .iter()
            .map(|(_, env)| self.accept_event(env))
            .collect())
    }

    /// Mark a pending device as paired through join.
    pub fn set_via_join(&mut self, id: DeviceId) -> Result<(), String> {
        let rec = self.devices.get_mut(&id).ok_or("unknown device")?;
        if rec.auth != AuthState::Pending {
            return Err("device is not pending".into());
        }
        rec.via_join = true;
        Ok(())
    }

    /// Delete one device: its record, keys and held events go, so its events come from an
    /// unknown signer from now on, and the same Device ID and key may pair again. No other
    /// device changes.
    pub fn delete(&mut self, id: DeviceId) -> Result<DeviceRecord, String> {
        self.devices
            .remove(&id)
            .ok_or_else(|| "unknown device".into())
    }

    /// Verify one event envelope and apply it (docs/EMAIL_INTEGRATION.md, state rebuild).
    /// The checks, in order: the signer is a key of a known device (`signer`), the
    /// envelope opens as an event of that device and owner (`open_event`), and the device may
    /// send it now (`admit`). Only then do its fields change.
    pub fn accept_event(&mut self, env: &Envelope) -> Outcome {
        let owner = self.owner_id;
        let checked = self.signer(env).and_then(|(rec, claimed, retired_until)| {
            let ev = open_event(env, rec.device_id, &claimed, owner)?;
            rec.admit(env, &ev, retired_until)?;
            Ok((rec, ev))
        });
        match checked {
            Ok((rec, ev)) => {
                let changed = rec.apply(&ev);
                event_outcome(rec.device_id, ev, changed)
            }
            Err(refused) => refused.into(),
        }
    }

    /// The device whose current or replaced key claims to sign `env`, that key, and, for the
    /// replaced key (ADR 0019), the last `seq` it may still sign.
    fn signer(
        &mut self,
        env: &Envelope,
    ) -> Result<(&mut DeviceRecord, VerifyingKey, Option<u64>), Refused> {
        let Ok(claimed) = env.claimed_signer() else {
            return Err(Refused::Quarantined("bad signer field".into()));
        };
        let claimed_text = devicemesh_protocol::key_to_text(&claimed);
        let Some(rec) = self.devices.values_mut().find(|d| {
            d.public_key == claimed_text
                || d.retired_key
                    .as_ref()
                    .is_some_and(|r| r.value == claimed_text)
        }) else {
            return Err(Refused::Quarantined("unknown signer".into()));
        };
        let retired_until = rec
            .retired_key
            .as_ref()
            .filter(|r| r.value == claimed_text)
            .map(|r| r.seq);
        Ok((rec, claimed, retired_until))
    }

    /// Replace the key of `device` with the new key of `rotation`, once its proof holds for the
    /// current key (ADR 0019). The old key stays valid for events up to `seq`.
    /// False: this rotation is already applied.
    pub fn rotate_key(
        &mut self,
        device: DeviceId,
        rotation: &KeyRotation,
        seq: u64,
    ) -> Result<bool, String> {
        if self
            .devices
            .values()
            .any(|d| d.device_id != device && d.public_key == rotation.new_key)
        {
            return Err("the new key belongs to another device".into());
        }
        let rec = self.devices.get_mut(&device).ok_or("unknown device")?;
        if rec.public_key == rotation.new_key {
            return Ok(false);
        }
        let old = key_from_text(&rec.public_key).map_err(|e| e.to_string())?;
        rotation.verify(device, &old).map_err(|e| e.to_string())?;
        let old = std::mem::replace(&mut rec.public_key, rotation.new_key.clone());
        rec.retired_key = Some(Field { value: old, seq });
        Ok(true)
    }

    /// Record the controller key that `device` pins now (ADR 0019).
    pub fn set_controller_key(&mut self, device: DeviceId, key: &str) -> Result<(), String> {
        let rec = self.devices.get_mut(&device).ok_or("unknown device")?;
        rec.controller_key = Some(key.to_owned());
        Ok(())
    }

    /// Apply the verified `Hello` of a live connection (docs/ARCHITECTURE.md, "Device registry").
    /// It uses the same `seq` counter as email events, so an older `Hello` changes no newer field.
    /// Returns true if a field changed.
    pub fn accept_hello(&mut self, device: DeviceId, seq: u64, agent_version: &str) -> bool {
        match self.devices.get_mut(&device) {
            Some(rec) if rec.auth == AuthState::Authorized => {
                set(&mut rec.agent_version, agent_version.to_owned(), seq)
            }
            _ => false,
        }
    }

    /// A verified answer came from the device at `at`: "seen" moves on, as with an email event.
    pub fn seen(&mut self, device: DeviceId, at: u64) {
        if let Some(rec) = self.devices.get_mut(&device)
            && rec.auth == AuthState::Authorized
        {
            rec.last_seen_at = rec.last_seen_at.max(at);
        }
    }

    /// Keep the display report of a verified `Hello` that `now_ms` brought. A report from an
    /// older `seq` than the stored one is dropped. Returns true if it was stored.
    pub fn accept_display(
        &mut self,
        device: DeviceId,
        seq: u64,
        info: DisplayInfo,
        now_ms: u64,
    ) -> bool {
        match self.devices.get_mut(&device) {
            Some(rec)
                if rec.auth == AuthState::Authorized
                    && rec.display.as_ref().is_none_or(|d| d.seq < seq) =>
            {
                rec.display = Some(DisplaySeen {
                    info,
                    seq,
                    at: now_ms,
                });
                true
            }
            _ => false,
        }
    }

    /// Keep the network cards of a verified `Hello`. An empty list (an agent before 1.9.0, or no
    /// card up now) keeps the stored ones: they are what wakes the device later. Returns true if
    /// they changed.
    pub fn accept_nics(&mut self, device: DeviceId, seq: u64, mut nics: Vec<Nic>) -> bool {
        if nics.is_empty() {
            return false;
        }
        nics.truncate(MAX_NICS);
        for n in &mut nics {
            n.ipv4.truncate(MAX_NIC_SUBNETS);
        }
        match self.devices.get_mut(&device) {
            Some(rec)
                if rec.auth == AuthState::Authorized
                    && rec.nics.as_ref().is_none_or(|f| f.value != nics) =>
            {
                set(&mut rec.nics, nics, seq)
            }
            _ => false,
        }
    }

    /// Set or clear (None) the owner's own name of a device.
    pub fn set_name(&mut self, id: DeviceId, name: Option<String>) -> Result<(), String> {
        let rec = self.devices.get_mut(&id).ok_or("unknown device")?;
        rec.name = name;
        Ok(())
    }

    /// Set or clear (None) the group label of a device.
    pub fn set_group(&mut self, id: DeviceId, group: Option<String>) -> Result<(), String> {
        let rec = self.devices.get_mut(&id).ok_or("unknown device")?;
        rec.group = group;
        Ok(())
    }

    /// The devices whose group label is `label`, in any letter case.
    pub fn in_group(&self, label: &str) -> Vec<DeviceId> {
        let label = label.trim().to_lowercase();
        self.devices
            .values()
            .filter(|d| d.group.as_ref().is_some_and(|g| g.to_lowercase() == label))
            .map(|d| d.device_id)
            .collect()
    }

    /// Resolve a name typed by the owner to device IDs: the owner's own name, the agent's alias
    /// (it still works after a rename) or a Device ID prefix. More than one result
    /// means the bot must ask which one (docs/TELEGRAM_INTEGRATION.md).
    pub fn resolve(&self, name: &str) -> Vec<DeviceId> {
        let name = name.trim();
        let lower = name.to_lowercase();
        self.devices
            .values()
            .filter(|d| {
                d.name.as_ref().is_some_and(|n| n.to_lowercase() == lower)
                    || d.alias
                        .as_ref()
                        .is_some_and(|a| a.value.eq_ignore_ascii_case(name))
                    || d.device_id
                        .to_string()
                        .starts_with(&name.to_ascii_lowercase())
                        && name.len() >= 8
            })
            .map(|d| d.device_id)
            .collect()
    }
}

/// Open `env` as an event of `device`, signed by `claimed`, for this bot's owner.
fn open_event(
    env: &Envelope,
    device: DeviceId,
    claimed: &VerifyingKey,
    owner: Option<OwnerId>,
) -> Result<Event, Refused> {
    let ev: Event = match env.open_from_device(Kind::Event, device, claimed) {
        Ok(ev) => ev,
        Err(Error::DeviceMismatch) => {
            return Err(Refused::Security {
                device,
                reason: "event names another device".into(),
            });
        }
        Err(e) => return Err(Refused::Quarantined(e.to_string())),
    };
    if Some(ev.owner_id) != owner {
        return Err(Refused::Quarantined("event for another owner".into()));
    }
    Ok(ev)
}

impl DeviceRecord {
    /// May this device send `ev` now? A pending device's event waits ([`Refused::Held`]); the
    /// replaced key after its rotation and an event seen before are refused. A deleted device
    /// has no record: [`Registry::signer`] refuses its events.
    /// `Ok` marks the event as seen.
    fn admit(
        &mut self,
        env: &Envelope,
        ev: &Event,
        retired_until: Option<u64>,
    ) -> Result<(), Refused> {
        let device = self.device_id;
        match self.auth {
            AuthState::Pending => {
                if !self.held.contains(env) {
                    if self.held.len() >= HELD_LIMIT {
                        self.held.remove(0);
                    }
                    self.held.push(env.clone());
                }
                return Err(Refused::Held);
            }
            AuthState::Authorized => {}
        }
        if let Some(limit) = retired_until {
            // The same rotation again, from an event after the result applied it, or a resend after a crash.
            if let EventData::KeyRotated { rotation } = &ev.data
                && rotation.new_key == self.public_key
            {
                return Err(Refused::Duplicate);
            }
            if ev.seq > limit {
                return Err(Refused::Security {
                    device,
                    reason: "an event signed by its replaced key, sent after the key rotation"
                        .into(),
                });
            }
        }
        if !self.seen.insert(ev.event_id) {
            return Err(Refused::Duplicate);
        }
        if self.seen.len() > SEEN_LIMIT {
            // EventId is UUID v7, so the smallest ID is the oldest.
            self.seen.pop_first();
        }
        Ok(())
    }

    /// Take the fields of an admitted event; each keeps the newest `seq`. True if one changed.
    fn apply(&mut self, ev: &Event) -> bool {
        self.last_seen_at = self.last_seen_at.max(ev.created_at);
        let s = ev.seq;
        let mut changed = set(&mut self.agent_version, ev.agent_version.clone(), s);
        match &ev.data {
            EventData::Boot {
                boot_time,
                addresses,
                ..
            } => {
                changed |= set(&mut self.last_boot_at, *boot_time, s);
                changed |= set(&mut self.vpn, addresses.vpn.clone(), s);
                changed |= set(&mut self.addresses, addresses.clone(), s);
            }
            EventData::Recovered { addresses, .. } | EventData::IpChanged { addresses } => {
                changed |= set(&mut self.vpn, addresses.vpn.clone(), s);
                changed |= set(&mut self.addresses, addresses.clone(), s);
            }
            EventData::VpnChanged { vpn } => changed |= set(&mut self.vpn, vpn.clone(), s),
            EventData::AgentUpdated { new_version, .. } => {
                changed |= set(&mut self.agent_version, new_version.clone(), s);
            }
            EventData::Security { .. }
            | EventData::OperationResult { .. }
            | EventData::KeyRotated { .. } => {}
        }
        changed
    }
}

/// What an applied event means for the bot: a key rotation to check, a security note, or the
/// operation results it carries (only those of its own device).
fn event_outcome(device: DeviceId, ev: Event, changed: bool) -> Outcome {
    if let EventData::KeyRotated { rotation } = ev.data {
        return Outcome::KeyRotated {
            device,
            rotation,
            seq: ev.seq,
        };
    }
    if let EventData::Security { kind, count } = &ev.data {
        // The kind is device text: only a known kind is named, so it cannot shape the note.
        let what = if kind == SECURITY_STATE_RESET {
            "its state files were damaged, so it started with an empty state (same Device ID and key)"
        } else {
            "a security event of a kind this bot does not know"
        };
        return Outcome::Security {
            device,
            reason: format!("the device reports {what}; count {count}"),
        };
    }
    let (mut results, mut journals) = match ev.data {
        EventData::Boot { recovered, .. } => (recovered, Vec::new()),
        EventData::Recovered {
            recovered,
            journals,
            ..
        } => (recovered, journals),
        EventData::OperationResult { results } => (results, Vec::new()),
        _ => (Vec::new(), Vec::new()),
    };
    results.retain(|r| r.device_id == device);
    // Device text: only a known kind is kept, so it cannot shape the note.
    journals.retain(|j| j == JOURNAL_OPS || j == JOURNAL_OUTBOX);
    journals.sort_unstable();
    journals.dedup();
    Outcome::Applied {
        device,
        changed,
        results,
        journals,
    }
}
