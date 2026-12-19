//! Device key and controller key rotation (ADR 0019).

use crate::{CommandId, DeviceId, Error, b64, key_from_text, key_to_text};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

/// Signature domain of the rotation proof. No envelope kind starts with these bytes.
const DOMAIN: &[u8] = b"devicemesh/v1/rotate\0";

/// A device replaces its key. The old key signs the message that carries this;
/// the new key signs `proof`, so neither key alone can make one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyRotation {
    pub command_id: CommandId,
    pub device_id: DeviceId,
    /// Public keys, base64url.
    pub old_key: String,
    pub new_key: String,
    /// Ed25519 signature by the new key, base64url.
    pub proof: String,
}

fn proof_bytes(device: DeviceId, old: &VerifyingKey, new: &VerifyingKey, id: CommandId) -> Vec<u8> {
    let mut out = DOMAIN.to_vec();
    out.extend_from_slice(device.as_bytes());
    out.extend_from_slice(old.as_bytes());
    out.extend_from_slice(new.as_bytes());
    out.extend_from_slice(id.as_bytes());
    out
}

impl KeyRotation {
    pub fn new(
        device_id: DeviceId,
        command_id: CommandId,
        old: &VerifyingKey,
        new: &SigningKey,
    ) -> Self {
        let new_public = new.verifying_key();
        let sig = new.sign(&proof_bytes(device_id, old, &new_public, command_id));
        Self {
            command_id,
            device_id,
            old_key: key_to_text(old),
            new_key: key_to_text(&new_public),
            proof: b64::encode(&sig.to_bytes()),
        }
    }

    /// The new key, if the proof holds for `device` moving away from `old`.
    /// The caller must also check that `old` signed the message that carried this.
    pub fn verify(&self, device: DeviceId, old: &VerifyingKey) -> Result<VerifyingKey, Error> {
        if self.device_id != device {
            return Err(Error::DeviceMismatch);
        }
        if key_from_text(&self.old_key)? != *old {
            return Err(Error::SignerMismatch);
        }
        let new = key_from_text(&self.new_key)?;
        if new == *old {
            return Err(Error::Malformed("new key equals the old key".into()));
        }
        let sig = Signature::from_bytes(&b64::decode_array::<64>(&self.proof)?);
        new.verify_strict(&proof_bytes(device, old, &new, self.command_id), &sig)
            .map_err(|_| Error::BadSignature)?;
        Ok(new)
    }
}

/// Signature domain of the controller key proof.
const CONTROLLER_DOMAIN: &[u8] = b"devicemesh/v1/controller\0";

/// The controller moves one device to a new controller key. The old controller key signs
/// the `ControllerKey` envelope that carries this; the new key signs `proof`.
///
/// Like a command (ADR 0006), a change holds for one session and at most
/// [`crate::MAX_COMMAND_TTL_MS`] (audit N5): the old key's envelope covers `session_nonce`,
/// `issued_at` and `expires_at`, so a recorded change cannot be sent again later. The proof
/// bytes are the same as before these fields, so an older agent still reads the change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControllerKeyChange {
    pub target: DeviceId,
    /// Public keys, base64url.
    pub old_key: String,
    pub new_key: String,
    /// Ed25519 signature by the new key, base64url.
    pub proof: String,
    /// The agent's `Hello` nonce of this connection. Empty from a bot older than audit N5:
    /// refused.
    #[serde(default)]
    pub session_nonce: String,
    /// Unix milliseconds. 0 from a bot older than audit N5: refused.
    #[serde(default)]
    pub issued_at: u64,
    #[serde(default)]
    pub expires_at: u64,
}

fn controller_bytes(target: DeviceId, old: &VerifyingKey, new: &VerifyingKey) -> Vec<u8> {
    let mut out = CONTROLLER_DOMAIN.to_vec();
    out.extend_from_slice(target.as_bytes());
    out.extend_from_slice(old.as_bytes());
    out.extend_from_slice(new.as_bytes());
    out
}

impl ControllerKeyChange {
    /// A change for the session whose `Hello` carried `session_nonce`, valid from `now_ms`
    /// for [`crate::MAX_COMMAND_TTL_MS`].
    pub fn new(
        target: DeviceId,
        old: &VerifyingKey,
        new: &SigningKey,
        session_nonce: &str,
        now_ms: u64,
    ) -> Self {
        let new_public = new.verifying_key();
        let sig = new.sign(&controller_bytes(target, old, &new_public));
        Self {
            target,
            old_key: key_to_text(old),
            new_key: key_to_text(&new_public),
            proof: b64::encode(&sig.to_bytes()),
            session_nonce: session_nonce.into(),
            issued_at: now_ms,
            expires_at: now_ms.saturating_add(crate::MAX_COMMAND_TTL_MS),
        }
    }

    /// The new controller key, if the proof holds for `device` moving away from `old`, in the
    /// session `session_nonce`, at `now_ms` (the same time rules as a command).
    /// The caller must also check that `old` signed the envelope that carried this.
    pub fn verify(
        &self,
        device: DeviceId,
        old: &VerifyingKey,
        session_nonce: &str,
        now_ms: u64,
    ) -> Result<VerifyingKey, Error> {
        if self.target != device {
            return Err(Error::DeviceMismatch);
        }
        let (issued, expires) = (self.issued_at, self.expires_at);
        if session_nonce.is_empty()
            || self.session_nonce != session_nonce
            || expires <= issued
            || expires - issued > crate::MAX_COMMAND_TTL_MS
            || now_ms.saturating_add(crate::CLOCK_SKEW_MS) < issued
            || now_ms > expires.saturating_add(crate::CLOCK_SKEW_MS)
        {
            return Err(Error::Stale);
        }
        if key_from_text(&self.old_key)? != *old {
            return Err(Error::SignerMismatch);
        }
        let new = key_from_text(&self.new_key)?;
        if new == *old {
            return Err(Error::Malformed("new key equals the old key".into()));
        }
        let sig = Signature::from_bytes(&b64::decode_array::<64>(&self.proof)?);
        new.verify_strict(&controller_bytes(device, old, &new), &sig)
            .map_err(|_| Error::BadSignature)?;
        Ok(new)
    }
}
