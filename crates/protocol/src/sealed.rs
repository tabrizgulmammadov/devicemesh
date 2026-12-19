//! Mail bodies encrypted to the controller key (ADR 0023).
//!
//! A sealed body is a signed [`Envelope`] encrypted to one controller public key with an
//! ephemeral X25519 key: the same construction as a libsodium sealed box, with AES-256-GCM.
//! The X25519 keys of the controller come from its Ed25519 key (`to_montgomery`,
//! `to_scalar_bytes`). Only the bot can read the body; the signature inside still proves
//! which device wrote it.

use crate::{Envelope, Error, MAX_ENVELOPE_BYTES, b64, random_bytes};
use aes_gcm::aead::{Aead, KeyInit as _, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use curve25519_dalek::montgomery::MontgomeryPoint;
use ed25519_dalek::{SigningKey, VerifyingKey};
use hmac::{KeyInit, Mac};
use zeroize::{Zeroize, Zeroizing};

type HmacSha256 = hmac::Hmac<sha2::Sha256>;

pub const SEALED_BEGIN: &str = "-----BEGIN DEVICEMESH SEALED-----";
pub const SEALED_END: &str = "-----END DEVICEMESH SEALED-----";

const VERSION: u8 = 1;
/// Version, recipient Ed25519 key, ephemeral X25519 key.
const HEADER: usize = 1 + 32 + 32;
const TAG: usize = 16;
const MAX_SEALED: usize = HEADER + MAX_ENVELOPE_BYTES + TAG;

/// The AES key from the X25519 result. Each message has a new ephemeral key, so each key is
/// used once and the nonce can be fixed.
fn key(shared: &MontgomeryPoint, header: &[u8]) -> Result<Aes256Gcm, Error> {
    if shared.to_bytes() == [0u8; 32] {
        // A low-order point from the sender: no secret.
        return Err(Error::Malformed("weak ephemeral key".into()));
    }
    let mut mac =
        <HmacSha256 as KeyInit>::new_from_slice(b"devicemesh sealed v1").map_err(|_| Error::Rng)?;
    mac.update(Zeroizing::new(shared.to_bytes()).as_slice());
    mac.update(header);
    let k = Zeroizing::new(<[u8; 32]>::from(mac.finalize().into_bytes()));
    Aes256Gcm::new_from_slice(k.as_slice()).map_err(|_| Error::Rng)
}

fn armor(bytes: &[u8]) -> String {
    let text = b64::encode(bytes);
    let mut out = format!("{SEALED_BEGIN}\r\n");
    for line in text.as_bytes().chunks(76) {
        out.push_str(&String::from_utf8_lossy(line));
        out.push_str("\r\n");
    }
    out.push_str(SEALED_END);
    out.push_str("\r\n");
    out
}

impl Envelope {
    /// Mail body form, encrypted to `controller` (docs/EMAIL_INTEGRATION.md).
    pub fn to_sealed_armor(&self, controller: &VerifyingKey) -> Result<String, Error> {
        let eph = Zeroizing::new(random_bytes::<32>()?);
        let eph_pub = MontgomeryPoint::mul_base_clamped(*eph);
        let mut header = Vec::with_capacity(HEADER);
        header.push(VERSION);
        header.extend_from_slice(controller.as_bytes());
        header.extend_from_slice(&eph_pub.to_bytes());
        let mut shared = controller.to_montgomery().mul_clamped(*eph);
        let cipher = key(&shared, &header);
        shared.0.zeroize();
        let sealed = cipher?
            .encrypt(
                &Nonce::default(),
                Payload {
                    msg: &self.to_bytes(),
                    aad: &header,
                },
            )
            .map_err(|_| Error::TooLarge)?;
        header.extend_from_slice(&sealed);
        Ok(armor(&header))
    }

    /// Read a mail body: a sealed envelope, opened with whichever of `controllers` it names.
    /// A plain armored envelope is refused: every released agent (0.1.0 on) seals its mail
    /// (ADR 0023), so a plain body is not from one (audit N4).
    /// The caller still verifies the envelope's signature.
    pub fn from_mail(text: &str, controllers: &[&SigningKey]) -> Result<Self, Error> {
        let Some(begin) = text.find(SEALED_BEGIN) else {
            return Err(Error::Malformed("the mail body is not sealed".into()));
        };
        let start = begin + SEALED_BEGIN.len();
        let len = text[start..]
            .find(SEALED_END)
            .ok_or_else(|| Error::Malformed("no end of the sealed body".into()))?;
        let inner: String = text[start..start + len]
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        if inner.len() > MAX_SEALED.div_ceil(3) * 4 {
            return Err(Error::TooLarge);
        }
        let bytes = b64::decode(&inner)?;
        let (header, sealed) = bytes
            .split_at_checked(HEADER)
            .ok_or_else(|| Error::Malformed("short sealed body".into()))?;
        let (version, rest) = header
            .split_first()
            .ok_or_else(|| Error::Malformed("short sealed body".into()))?;
        if *version != VERSION {
            return Err(Error::UnsupportedVersion(*version));
        }
        let (recipient, eph) = rest.split_at(32);
        let controller = controllers
            .iter()
            .find(|k| k.verifying_key().as_bytes() == recipient)
            .ok_or(Error::Sealed)?;
        let mut eph_bytes = [0u8; 32];
        eph_bytes.copy_from_slice(eph);
        let scalar = Zeroizing::new(controller.to_scalar_bytes());
        let mut shared = MontgomeryPoint(eph_bytes).mul_clamped(*scalar);
        let cipher = key(&shared, header);
        shared.0.zeroize();
        let body = cipher?
            .decrypt(
                &Nonce::default(),
                Payload {
                    msg: sealed,
                    aad: header,
                },
            )
            .map_err(|_| Error::Sealed)?;
        Self::from_bytes(&body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_low_order_ephemeral_key_is_refused() {
        let controller = SigningKey::from_bytes(&[7u8; 32]);
        let mut bytes = vec![VERSION];
        bytes.extend_from_slice(controller.verifying_key().as_bytes());
        bytes.extend_from_slice(&[0u8; 32 + 40]);
        let refused = Envelope::from_mail(&armor(&bytes), &[&controller]);
        assert!(matches!(refused, Err(Error::Malformed(_))), "{refused:?}");
    }
}
