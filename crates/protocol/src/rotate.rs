//! Device key rotation (ADR 0019).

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
