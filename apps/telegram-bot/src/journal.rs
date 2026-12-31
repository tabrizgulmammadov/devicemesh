//! The records of `journal.jsonl` and the snapshot that starts a rotated journal (ADR 0008).

use crate::State;
use crate::registry::Registry;
use devicemesh_protocol::{
    CommandId, DeviceId, KeyRotation, Op, OpResult, OwnerId, PairRequest, PairingId,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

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
}

/// The records that replay still needs, in their order: the identity, the owner binding or the open
/// `/start` token, every device decision, the commands without a final answer, and the last update ID.
pub(crate) fn snapshot(records: Vec<Record>) -> Vec<Record> {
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
    fn replay_keeps_open_power_operations_and_cut_dials() {
        let (device, restart, status) = (DeviceId::new(), CommandId::new(), CommandId::new());
        let sent = |update_id, command_id, op| Record::CommandSent {
            update_id,
            command_id,
            device_id: device,
            op,
            at: 0,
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
