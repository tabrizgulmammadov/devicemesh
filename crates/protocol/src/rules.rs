use crate::{Command, DeviceId, OwnerId, Reject};

/// Largest allowed `expires_at - issued_at` (ADR 0006).
pub const MAX_COMMAND_TTL_MS: u64 = 60_000;

/// Accepted clock difference between the controller and an agent (ADR 0006).
pub const CLOCK_SKEW_MS: u64 = 30_000;

/// Next event sequence number: `max(last + 1, now_ms)`.
/// It keeps growing after the agent state file is lost, if the clock is right.
pub fn next_seq(last: u64, now_ms: u64) -> u64 {
    last.saturating_add(1).max(now_ms)
}

/// Check a verified command before the agent writes it to its journal.
/// The signature check happens before this, in [`crate::Envelope::open`].
pub fn check_command(
    cmd: &Command,
    own_device: DeviceId,
    own_owner: OwnerId,
    session_nonce: &str,
    now_ms: u64,
) -> Result<(), Reject> {
    if cmd.target != own_device || cmd.owner_id != own_owner {
        return Err(Reject::WrongTarget);
    }
    if cmd.session_nonce != session_nonce {
        return Err(Reject::BadNonce);
    }
    if !cmd.values.is_empty()
        && (!matches!(cmd.op, crate::Op::RunAction(_)) || !crate::values_within_limits(&cmd.values))
    {
        return Err(Reject::Malformed);
    }
    if cmd.expires_at <= cmd.issued_at || cmd.expires_at - cmd.issued_at > MAX_COMMAND_TTL_MS {
        return Err(Reject::Malformed);
    }
    if now_ms.saturating_add(CLOCK_SKEW_MS) < cmd.issued_at {
        return Err(Reject::ClockSkew);
    }
    if now_ms > cmd.expires_at.saturating_add(CLOCK_SKEW_MS) {
        return Err(Reject::Expired);
    }
    Ok(())
}
