//! The records of `journal.jsonl` and the snapshot that starts a rotated journal (ADR 0008).

use crate::State;
use devicemesh_protocol::{CommandId, DeviceId, KeyRotation, Op, OpResult, OwnerId, PairRequest};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// One line of `journal.jsonl`. Security decisions are written here first (ADR 0008).
#[derive(Serialize, Deserialize)]
#[serde(tag = "rec", rename_all = "snake_case")]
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
    // The journal wins over the state files, so an old state.json.bak cannot undo a /revoke (ADR 0008).
    // An error here means the state already holds the decision.
    for r in decisions {
        let registry = &mut state.registry;
        let _ = match r {
            Record::DevicePending { request, .. } => registry.add_pending(&request),
            Record::DeviceApproved { device_id, at } => registry.approve(device_id, at).map(drop),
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
