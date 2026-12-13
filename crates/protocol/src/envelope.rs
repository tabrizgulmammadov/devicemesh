use crate::{DeviceId, Error, b64};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// Version of the envelope format. Receivers reject other versions.
pub const SCHEMA_VERSION: u8 = 1;

/// Upper limit for one serialized envelope. Checked before any parsing.
pub const MAX_ENVELOPE_BYTES: usize = 64 * 1024;

pub const ARMOR_BEGIN: &str = "-----BEGIN DEVICEMESH ENVELOPE-----";
pub const ARMOR_END: &str = "-----END DEVICEMESH ENVELOPE-----";

/// What a signed body is. Part of the signed bytes, so a signature for one
/// kind never verifies as another kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Event,
    Command,
    Result,
    Pair,
    Hello,
    Ack,
    /// The controller moves every device to a new controller key (ADR 0019).
    ControllerKey,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Event => "event",
            Kind::Command => "command",
            Kind::Result => "result",
            Kind::Pair => "pair",
            Kind::Hello => "hello",
            Kind::Ack => "ack",
            Kind::ControllerKey => "controller_key",
        }
    }
}

/// A signed message (ADR 0006). The signature covers the exact body bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    pub v: u8,
    pub kind: Kind,
    /// Public key of the signer, base64url.
    pub signer: String,
    /// UTF-8 JSON of the typed body, base64url.
    pub body: String,
    /// Ed25519 signature, base64url.
    pub sig: String,
}

/// A body that is sent by one device and names that device.
pub trait FromDevice {
    fn device_id(&self) -> DeviceId;
}

fn signed_bytes(kind: Kind, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 24);
    out.extend_from_slice(b"devicemesh/v1/");
    out.extend_from_slice(kind.as_str().as_bytes());
    out.push(0);
    out.extend_from_slice(body);
    out
}

impl Envelope {
    pub fn seal(kind: Kind, body: &impl Serialize, key: &SigningKey) -> Result<Self, Error> {
        let body = serde_json::to_vec(body).map_err(|e| Error::Malformed(e.to_string()))?;
        let sig = key.sign(&signed_bytes(kind, &body));
        Ok(Self {
            v: SCHEMA_VERSION,
            kind,
            signer: b64::encode(key.verifying_key().as_bytes()),
            body: b64::encode(&body),
            sig: b64::encode(&sig.to_bytes()),
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        // A struct of strings and enums always serializes.
        serde_json::to_vec(self).unwrap_or_default()
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() > MAX_ENVELOPE_BYTES {
            return Err(Error::TooLarge);
        }
        let env: Self =
            serde_json::from_slice(bytes).map_err(|e| Error::Malformed(e.to_string()))?;
        if env.v != SCHEMA_VERSION {
            return Err(Error::UnsupportedVersion(env.v));
        }
        Ok(env)
    }

    /// Email body form (docs/EMAIL_INTEGRATION.md): base64url of the JSON
    /// envelope between two marker lines, at most 76 characters per line.
    pub fn to_armor(&self) -> String {
        let text = b64::encode(&self.to_bytes());
        let mut out = format!("{ARMOR_BEGIN}\r\n");
        // base64url is ASCII, so a split by bytes keeps whole characters.
        for line in text.as_bytes().chunks(76) {
            out.push_str(&String::from_utf8_lossy(line));
            out.push_str("\r\n");
        }
        out.push_str(ARMOR_END);
        out.push_str("\r\n");
        out
    }

    /// Read the first armored envelope in a mail body. Whitespace and line
    /// breaks between the markers are ignored. The size limit applies first.
    pub fn from_armor(text: &str) -> Result<Self, Error> {
        let missing = || Error::Malformed("no DeviceMesh envelope markers".into());
        let start = text.find(ARMOR_BEGIN).ok_or_else(missing)? + ARMOR_BEGIN.len();
        let len = text[start..].find(ARMOR_END).ok_or_else(missing)?;
        let inner: String = text[start..start + len]
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        if inner.len() > MAX_ENVELOPE_BYTES.div_ceil(3) * 4 {
            return Err(Error::TooLarge);
        }
        Self::from_bytes(&b64::decode(&inner)?)
    }

    /// The claimed signer. Use it only to look up the key in a local registry,
    /// then call [`Envelope::open`] with the key from the registry.
    pub fn claimed_signer(&self) -> Result<VerifyingKey, Error> {
        let bytes = b64::decode_array::<32>(&self.signer)?;
        VerifyingKey::from_bytes(&bytes).map_err(|_| Error::Malformed("bad public key".into()))
    }

    /// Verify the envelope with a key from the local registry and parse the body.
    pub fn open<T: DeserializeOwned>(&self, kind: Kind, key: &VerifyingKey) -> Result<T, Error> {
        if self.kind != kind {
            return Err(Error::WrongKind);
        }
        if b64::decode_array::<32>(&self.signer)? != key.to_bytes() {
            return Err(Error::SignerMismatch);
        }
        let body = self.verified_body(key)?;
        serde_json::from_slice(&body).map_err(|e| Error::Malformed(e.to_string()))
    }

    /// Like [`Envelope::open`], and the body must name `device` (ADR 0006 rule 3).
    pub fn open_from_device<T: DeserializeOwned + FromDevice>(
        &self,
        kind: Kind,
        device: DeviceId,
        key: &VerifyingKey,
    ) -> Result<T, Error> {
        let body: T = self.open(kind, key)?;
        if body.device_id() != device {
            return Err(Error::DeviceMismatch);
        }
        Ok(body)
    }

    pub(crate) fn verified_body(&self, key: &VerifyingKey) -> Result<Vec<u8>, Error> {
        let body = b64::decode(&self.body)?;
        let sig = Signature::from_bytes(&b64::decode_array::<64>(&self.sig)?);
        key.verify_strict(&signed_bytes(self.kind, &body), &sig)
            .map_err(|_| Error::BadSignature)?;
        Ok(body)
    }
}
