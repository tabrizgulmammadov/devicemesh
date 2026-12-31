//! QR pairing ("join"): the device asks the bot's live API for a join, shows a QR of the bot
//! link, and gets its settings once the person types the code that Telegram showed them.
//!
//! The device signs every call with the key that it keeps for the device. The bot answers with
//! the settings only when the right code comes from the key of that join's hello.

use crate::{DeviceId, Error, OwnerId, SigningKey, VerifyingKey, b64, key_from_text, key_to_text};
use ed25519_dalek::{Signature, Signer, Verifier};
use serde::{Deserialize, Serialize};

/// The live API address of the public DeviceMesh bot (@devicemesh_dev_bot), used when no
/// `--bot` is given. A self-hosted bot passes its own `api_url` with `--bot`.
pub const DEFAULT_BOT_URL: Option<&str> = Some("https://devicemesh-relay.tail3f4e7f.ts.net");

/// How long the device's and the bot's clocks may differ for a signed call.
pub const JOIN_SKEW_MS: u64 = 10 * 60 * 1000;
/// An unclaimed join lives this long after its hello: a hello needs no account, so a short life
/// keeps fake ones from filling the bot's store. The device shows a new QR after it.
pub const JOIN_UNCLAIMED_MS: u64 = 2 * 60 * 1000;
/// A claimed join (the code card is out, maybe a setup first) lives this long after its hello.
pub const JOIN_CLAIMED_MS: u64 = 30 * 60 * 1000;
/// A done join answers a repeated wait for this long.
pub const JOIN_DONE_KEEP_MS: u64 = 10 * 60 * 1000;
/// Wrong codes before the join is refused.
pub const JOIN_MAX_WRONG: u8 = 5;
/// Longest alias, in bytes after trimming.
pub const MAX_ALIAS: usize = 64;
const MAX_OS_VERSION: usize = 128;
const MAX_AGENT_VERSION: usize = 32;
/// The Telegram start parameter of a join: `j` and the 22-character token.
pub const JOIN_START_PREFIX: char = 'j';
const TOKEN_TEXT_LEN: usize = 22;

/// A device's request for a join (POST /v1/join).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JoinHello {
    pub v: u8,
    pub device_id: DeviceId,
    pub device_public_key: String,
    pub alias: String,
    pub os: String,
    pub os_version: String,
    pub agent_version: String,
    pub created_at: u64,
    pub sig: String,
}

/// The bot's answer to a hello.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JoinTicket {
    pub token: String,
    pub bot_username: String,
    pub expires_at: u64,
    /// The bot's Main Mini App is its own page: the QR opens it ([`join_app_link`]) and the page
    /// shows the code. The bot sends it only to agents from 1.1.11 on: older ones refuse unknown
    /// fields.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub app: bool,
}

/// A device's question about its join (POST /v1/join/wait), with the typed code once there is one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JoinWait {
    pub token: String,
    pub code: Option<String>,
    pub at: u64,
    pub sig: String,
}

/// Where a join stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum JoinState {
    /// Nobody opened the link yet, or the code card is out (`by`: who opened it).
    Pending {
        claimed: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    /// The typed code was wrong; `left` more tries.
    WrongCode { left: u8 },
    /// Paired: the settings for the device, once per wait.
    Done {
        config: JoinConfig,
        owner_name: String,
    },
    /// Refused for good; the reason is English.
    Refused { reason: String },
}

/// What the device needs to run. The three mail fields are always empty since 1.5.0 (no mail):
/// they stay because agent 1.4.0 needs them to read the answer, and a bot before 1.5.0 may still
/// fill them (`mail_password` is then a secret).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JoinConfig {
    pub device_id: DeviceId,
    pub owner_id: OwnerId,
    pub controller_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
    #[serde(default)]
    pub mail_address: String,
    #[serde(default)]
    pub smtp_server: String,
    #[serde(default)]
    pub mail_password: String,
}

/// Hides the mail password (audit N1).
impl std::fmt::Debug for JoinConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JoinConfig")
            .field("device_id", &self.device_id)
            .field("owner_id", &self.owner_id)
            .field("controller_key", &self.controller_key)
            .field("relay_url", &self.relay_url)
            .field("mail_address", &self.mail_address)
            .field("smtp_server", &self.smtp_server)
            .field("mail_password", &"<hidden>")
            .finish()
    }
}

impl Drop for JoinConfig {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.mail_password);
    }
}

fn push_str(out: &mut Vec<u8>, s: &str) {
    // Lengths are checked before signing and verifying, so they fit.
    out.extend_from_slice(&(s.len().min(u16::MAX as usize) as u16).to_be_bytes());
    out.extend_from_slice(s.as_bytes());
}

fn check_len(what: &str, s: &str, max: usize, min: usize) -> Result<(), Error> {
    if s.len() < min || s.len() > max {
        return Err(Error::Malformed(format!("{what} has a wrong length")));
    }
    Ok(())
}

impl JoinHello {
    fn signed_bytes(&self, key: &VerifyingKey) -> Vec<u8> {
        let mut b = Vec::with_capacity(256);
        b.extend_from_slice(b"devicemesh/v1/join-hello");
        b.extend_from_slice(self.device_id.as_bytes());
        b.extend_from_slice(key.as_bytes());
        push_str(&mut b, &self.alias);
        push_str(&mut b, &self.os);
        push_str(&mut b, &self.os_version);
        push_str(&mut b, &self.agent_version);
        b.extend_from_slice(&self.created_at.to_be_bytes());
        b
    }

    fn check_fields(&self) -> Result<(), Error> {
        if self.v != 1 {
            return Err(Error::UnsupportedVersion(self.v));
        }
        if self.alias.trim() != self.alias {
            return Err(Error::Malformed("alias is not trimmed".into()));
        }
        check_len("alias", &self.alias, MAX_ALIAS, 1)?;
        check_len("os", &self.os, 32, 1)?;
        check_len("os_version", &self.os_version, MAX_OS_VERSION, 0)?;
        check_len("agent_version", &self.agent_version, MAX_AGENT_VERSION, 1)?;
        if self.alias.chars().any(char::is_control) {
            return Err(Error::Malformed("alias has control characters".into()));
        }
        Ok(())
    }

    /// A signed hello. The alias is trimmed first; it must then be 1..=64 bytes.
    #[allow(clippy::too_many_arguments)]
    pub fn sign(
        key: &SigningKey,
        device_id: DeviceId,
        alias: &str,
        os: &str,
        os_version: &str,
        agent_version: &str,
        created_at: u64,
    ) -> Result<Self, Error> {
        let mut hello = Self {
            v: 1,
            device_id,
            device_public_key: key_to_text(&key.verifying_key()),
            alias: alias.trim().to_owned(),
            os: os.to_owned(),
            os_version: os_version.chars().take(MAX_OS_VERSION).collect(),
            agent_version: agent_version.to_owned(),
            created_at,
            sig: String::new(),
        };
        hello.check_fields()?;
        let sig = key.sign(&hello.signed_bytes(&key.verifying_key()));
        hello.sig = b64::encode(&sig.to_bytes());
        Ok(hello)
    }

    /// Check the fields, the signature and the time; the device key on success.
    pub fn verify(&self, now_ms: u64) -> Result<VerifyingKey, Error> {
        self.check_fields()?;
        let key = key_from_text(&self.device_public_key)?;
        let sig = Signature::from_bytes(&b64::decode_array::<64>(&self.sig)?);
        key.verify(&self.signed_bytes(&key), &sig)
            .map_err(|_| Error::BadSignature)?;
        if now_ms.abs_diff(self.created_at) > JOIN_SKEW_MS {
            return Err(Error::Stale);
        }
        Ok(key)
    }
}

impl JoinWait {
    fn signed_bytes(token: &str, code: Option<&str>, at: u64) -> Vec<u8> {
        let mut b = Vec::with_capacity(64);
        b.extend_from_slice(b"devicemesh/v1/join-wait");
        push_str(&mut b, token);
        match code {
            Some(c) => {
                b.push(1);
                b.extend_from_slice(c.as_bytes());
            }
            None => b.push(0),
        }
        b.extend_from_slice(&at.to_be_bytes());
        b
    }

    /// A signed wait. The code, if any, is normalized to its 6 digits (spaces dropped).
    pub fn sign(key: &SigningKey, token: &str, code: Option<&str>, at: u64) -> Result<Self, Error> {
        let code = code.map(normalize_code).transpose()?;
        let sig = key.sign(&Self::signed_bytes(token, code.as_deref(), at));
        Ok(Self {
            token: token.to_owned(),
            code,
            at,
            sig: b64::encode(&sig.to_bytes()),
        })
    }

    /// Check the signature by the hello's key, the code form and the time.
    pub fn verify(&self, key: &VerifyingKey, now_ms: u64) -> Result<(), Error> {
        if !token_valid(&self.token) {
            return Err(Error::Malformed("bad token".into()));
        }
        if let Some(c) = &self.code
            && (c.len() != 6 || !c.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(Error::Malformed("the code has 6 digits".into()));
        }
        let sig = Signature::from_bytes(&b64::decode_array::<64>(&self.sig)?);
        key.verify(
            &Self::signed_bytes(&self.token, self.code.as_deref(), self.at),
            &sig,
        )
        .map_err(|_| Error::BadSignature)?;
        if now_ms.abs_diff(self.at) > JOIN_SKEW_MS {
            return Err(Error::Stale);
        }
        Ok(())
    }
}

/// The 6 digits of a typed code: spaces and dashes dropped.
pub fn normalize_code(typed: &str) -> Result<String, Error> {
    let code: String = typed
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    if code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()) {
        Ok(code)
    } else {
        Err(Error::Malformed("the code has 6 digits".into()))
    }
}

/// A new join token: 16 random bytes as 22 base64url characters.
pub fn new_join_token() -> Result<String, Error> {
    Ok(b64::encode(&crate::random_bytes::<16>()?))
}

/// A new 6-digit code, without bias.
pub fn new_join_code() -> Result<String, Error> {
    loop {
        let n = u32::from_be_bytes(crate::random_bytes::<4>()?);
        // 4_294_000_000 is a multiple of 1_000_000: drop the rest to keep the digits uniform.
        if n < 4_294_000_000 {
            return Ok(format!("{:06}", n % 1_000_000));
        }
    }
}

/// A join token as the bot makes it: 22 base64url characters.
pub fn token_valid(token: &str) -> bool {
    token.len() == TOKEN_TEXT_LEN
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The token of a join start parameter (`j` + token), or None for anything else, such as an
/// owner start token (43 characters).
pub fn join_token_of_start(param: &str) -> Option<&str> {
    let token = param.strip_prefix(JOIN_START_PREFIX)?;
    token_valid(token).then_some(token)
}

/// The Telegram link that a device shows as its QR: it opens the bot chat with `/start j{token}`.
pub fn join_link(bot_username: &str, token: &str) -> String {
    format!("https://t.me/{bot_username}?start={JOIN_START_PREFIX}{token}")
}

/// The link that opens the bot's Main Mini App with `start_param` `j{token}`: the page shows the
/// code and then that the device is paired.
pub fn join_app_link(bot_username: &str, token: &str) -> String {
    format!("https://t.me/{bot_username}?startapp={JOIN_START_PREFIX}{token}")
}

/// A public Tailscale Funnel address: `https://NAME.TAILNET.ts.net`, with port 443,
/// 8443 or 10000 or none. The bot's `api_url` and the device's `--bot` take this form only.
pub fn valid_api_url(url: &str) -> bool {
    let Some(host) = url.strip_prefix("https://") else {
        return false;
    };
    let (host, port) = host.split_once(':').unwrap_or((host, ""));
    if !matches!(port, "" | "443" | "8443" | "10000") {
        return false;
    }
    let Some(name) = host.strip_suffix(".ts.net") else {
        return false;
    };
    let labels: Vec<&str> = name.split('.').collect();
    labels.len() == 2
        && labels.iter().all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && l.bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::generate_signing_key;

    fn hello(key: &SigningKey, alias: &str, at: u64) -> Result<JoinHello, Error> {
        JoinHello::sign(
            key,
            DeviceId::new(),
            alias,
            "macos",
            "macOS 15",
            "1.2.0",
            at,
        )
    }

    #[test]
    fn hello_round_trip_and_tamper() {
        let key = generate_signing_key().unwrap();
        let h = hello(&key, "  Temir's Mac mini ", 1_000_000).unwrap();
        assert_eq!(h.alias, "Temir's Mac mini");
        let json = serde_json::to_string(&h).unwrap();
        let back: JoinHello = serde_json::from_str(&json).unwrap();
        assert_eq!(back.verify(1_000_000).unwrap(), key.verifying_key());
        let mut bad = back.clone();
        bad.alias = "other".into();
        assert_eq!(bad.verify(1_000_000), Err(Error::BadSignature));
        let mut bad = back.clone();
        bad.os = "windows".into();
        assert_eq!(bad.verify(1_000_000), Err(Error::BadSignature));
        assert_eq!(back.verify(1_000_000 + JOIN_SKEW_MS + 1), Err(Error::Stale));
    }

    #[test]
    fn hello_lengths() {
        let key = generate_signing_key().unwrap();
        assert!(hello(&key, "   ", 1).is_err());
        assert!(hello(&key, &"a".repeat(64), 1).is_ok());
        assert!(hello(&key, &"a".repeat(65), 1).is_err());
        assert!(hello(&key, "a\nb", 1).is_err());
    }

    #[test]
    fn wait_round_trip() {
        let key = generate_signing_key().unwrap();
        let other = generate_signing_key().unwrap();
        let token = new_join_token().unwrap();
        let w = JoinWait::sign(&key, &token, Some("482 913"), 5).unwrap();
        assert_eq!(w.code.as_deref(), Some("482913"));
        w.verify(&key.verifying_key(), 5).unwrap();
        assert_eq!(
            w.verify(&other.verifying_key(), 5),
            Err(Error::BadSignature)
        );
        let mut bad = w.clone();
        bad.code = Some("482914".into());
        assert_eq!(
            bad.verify(&key.verifying_key(), 5),
            Err(Error::BadSignature)
        );
        let none = JoinWait::sign(&key, &token, None, 5).unwrap();
        none.verify(&key.verifying_key(), 5).unwrap();
        assert!(JoinWait::sign(&key, &token, Some("12345"), 5).is_err());
    }

    #[test]
    fn tokens_and_start_parameters() {
        let t = new_join_token().unwrap();
        assert!(token_valid(&t));
        assert_eq!(join_token_of_start(&format!("j{t}")), Some(t.as_str()));
        // An owner start token: 32 bytes, 43 characters, may start with j.
        let owner = format!("j{}", "A".repeat(42));
        assert_eq!(join_token_of_start(&owner), None);
        assert_eq!(join_token_of_start(&t), None);
        let link = join_link("devicemesh_dev_bot", &t);
        assert!(link.starts_with("https://t.me/devicemesh_dev_bot?start=j"));
        assert!(link.len() - link.find("start=").unwrap() - 6 <= 64);
        let app = join_app_link("devicemesh_dev_bot", &t);
        assert_eq!(
            app,
            format!("https://t.me/devicemesh_dev_bot?startapp=j{t}")
        );
        assert_eq!(
            join_token_of_start(&app[app.find('=').unwrap() + 1..]),
            Some(t.as_str())
        );
    }

    #[test]
    fn a_ticket_names_the_app_only_when_set() {
        let mut ticket = JoinTicket {
            token: "t".into(),
            bot_username: "b".into(),
            expires_at: 1,
            app: false,
        };
        // An agent before 1.1.11 refuses unknown fields: the plain ticket has none.
        assert_eq!(
            serde_json::to_string(&ticket).unwrap(),
            r#"{"token":"t","bot_username":"b","expires_at":1}"#
        );
        let old: JoinTicket =
            serde_json::from_str(r#"{"token":"t","bot_username":"b","expires_at":1}"#).unwrap();
        assert!(!old.app);
        ticket.app = true;
        assert!(
            serde_json::to_string(&ticket)
                .unwrap()
                .ends_with(r#","app":true}"#)
        );
    }

    #[test]
    fn codes() {
        for _ in 0..100 {
            let c = new_join_code().unwrap();
            assert_eq!(c.len(), 6);
            assert!(c.bytes().all(|b| b.is_ascii_digit()));
        }
        assert_eq!(normalize_code(" 482-913 ").unwrap(), "482913");
        assert!(normalize_code("48291").is_err());
        assert!(normalize_code("48291a").is_err());
    }

    #[test]
    fn states_on_the_wire() {
        let s = JoinState::Pending {
            claimed: true,
            by: Some("Tabriz".into()),
        };
        assert_eq!(
            serde_json::to_string(&s).unwrap(),
            r#"{"state":"pending","claimed":true,"by":"Tabriz"}"#
        );
        let w: JoinState = serde_json::from_str(r#"{"state":"wrong_code","left":3}"#).unwrap();
        assert_eq!(w, JoinState::WrongCode { left: 3 });
    }

    #[test]
    fn config_debug_hides_the_password() {
        let c = JoinConfig {
            device_id: DeviceId::new(),
            owner_id: OwnerId::new(),
            controller_key: "k".into(),
            relay_url: None,
            mail_address: "a@gmail.com".into(),
            smtp_server: "smtp.gmail.com:465".into(),
            mail_password: "abcdabcdabcdabcd".into(),
        };
        assert!(!format!("{c:?}").contains("abcd"));
    }

    #[test]
    fn api_urls() {
        assert!(valid_api_url("https://home-pc.tail1234.ts.net"));
        assert!(valid_api_url("https://home-pc.tail1234.ts.net:8443"));
        assert!(!valid_api_url("http://home-pc.tail1234.ts.net"));
        assert!(!valid_api_url("https://example.com"));
    }
}
