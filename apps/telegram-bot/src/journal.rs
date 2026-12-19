//! The records of `journal.jsonl` and the snapshot that starts a rotated journal (ADR 0008).

use devicemesh_protocol::{CommandId, DeviceId, KeyRotation, Op, OpResult, OwnerId, PairRequest};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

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
