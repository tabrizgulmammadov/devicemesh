use crate::envelope::{Envelope, Kind};
use crate::{DeviceId, Error, OwnerId, PairRequest, PairingId, b64};
use ed25519_dalek::VerifyingKey;
use hmac::{KeyInit, Mac};

type HmacSha256 = hmac::Hmac<sha2::Sha256>;

/// The code that the owner copies from Telegram to `devicemesh-agent pair`.
#[derive(Clone, PartialEq, Eq)]
pub struct PairingCode {
    pub pairing_id: PairingId,
    pub secret: [u8; 32],
    pub owner_id: OwnerId,
    pub controller_key: VerifyingKey,
    pub expires_at: u64,
}

/// Hides the secret, so a debug print or a log line cannot leak it (audit N1).
impl std::fmt::Debug for PairingCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairingCode")
            .field("pairing_id", &self.pairing_id)
            .field("secret", &"<hidden>")
            .field("owner_id", &self.owner_id)
            .field("controller_key", &self.controller_key)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

const CODE_PREFIX: &str = "dm1-";
const CODE_LEN: usize = 16 + 32 + 16 + 32 + 8;

impl PairingCode {
    pub fn encode(&self) -> String {
        let mut raw = Vec::with_capacity(CODE_LEN);
        raw.extend_from_slice(self.pairing_id.as_bytes());
        raw.extend_from_slice(&self.secret);
        raw.extend_from_slice(self.owner_id.as_bytes());
        raw.extend_from_slice(self.controller_key.as_bytes());
        raw.extend_from_slice(&self.expires_at.to_be_bytes());
        format!("{CODE_PREFIX}{}", b64::encode(&raw))
    }

    pub fn decode(text: &str) -> Result<Self, Error> {
        let body = text
            .trim()
            .strip_prefix(CODE_PREFIX)
            .ok_or_else(|| Error::Malformed("not a pairing code".into()))?;
        let raw: [u8; CODE_LEN] = b64::decode_array(body)?;
        let uuid = |at: usize| {
            let mut b = [0u8; 16];
            b.copy_from_slice(&raw[at..at + 16]);
            uuid::Uuid::from_bytes(b)
        };
        let mut secret = [0u8; 32];
        secret.copy_from_slice(&raw[16..48]);
        let mut key = [0u8; 32];
        key.copy_from_slice(&raw[64..96]);
        let mut exp = [0u8; 8];
        exp.copy_from_slice(&raw[96..104]);
        Ok(Self {
            pairing_id: PairingId(uuid(0)),
            secret,
            owner_id: OwnerId(uuid(48)),
            controller_key: VerifyingKey::from_bytes(&key)
                .map_err(|_| Error::Malformed("bad controller key".into()))?,
            expires_at: u64::from_be_bytes(exp),
        })
    }

    /// Verify a `PAIR_REQUEST` envelope against this open pairing code (ADR 0004).
    /// The caller still checks that the code is unused and the `DeviceId` is new.
    pub fn verify_request(&self, env: &Envelope, now_ms: u64) -> Result<PairRequest, Error> {
        if env.kind != Kind::Pair {
            return Err(Error::WrongKind);
        }
        let claimed = env.claimed_signer()?;
        let body = env.verified_body(&claimed)?;
        let req: PairRequest =
            serde_json::from_slice(&body).map_err(|e| Error::Malformed(e.to_string()))?;
        if b64::decode_array::<32>(&req.device_public_key)? != claimed.to_bytes() {
            return Err(Error::SignerMismatch);
        }
        if req.pairing_id != self.pairing_id || req.owner_id != self.owner_id {
            return Err(Error::BadMac);
        }
        let mac = mac_for(
            &self.secret,
            req.pairing_id,
            req.owner_id,
            req.device_id,
            claimed.as_bytes(),
            self.expires_at,
        );
        let tag = b64::decode(&req.mac)?;
        mac.verify_slice(&tag).map_err(|_| Error::BadMac)?;
        // Checked after the MAC, so `PairingExpired` proves that the sender saw the code.
        if now_ms > self.expires_at {
            return Err(Error::PairingExpired);
        }
        Ok(req)
    }
}

fn mac_for(
    secret: &[u8; 32],
    pairing_id: PairingId,
    owner_id: OwnerId,
    device_id: DeviceId,
    device_key: &[u8; 32],
    expires_at: u64,
) -> HmacSha256 {
    // Fixed-length fields, so the concatenation is unambiguous.
    let mut mac = <HmacSha256 as KeyInit>::new_from_slice(secret)
        .unwrap_or_else(|_| unreachable!("HMAC accepts any key length"));
    mac.update(b"devicemesh/v1/pair-mac");
    mac.update(pairing_id.as_bytes());
    mac.update(owner_id.as_bytes());
    mac.update(device_id.as_bytes());
    mac.update(device_key);
    mac.update(&expires_at.to_be_bytes());
    mac
}

/// MAC that proves the sender saw the pairing code (ADR 0004).
pub fn pair_mac(code: &PairingCode, device_id: DeviceId, device_key: &VerifyingKey) -> String {
    let mac = mac_for(
        &code.secret,
        code.pairing_id,
        code.owner_id,
        device_id,
        device_key.as_bytes(),
        code.expires_at,
    );
    b64::encode(&mac.finalize().into_bytes())
}
