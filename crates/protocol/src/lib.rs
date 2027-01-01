//! Wire types and security rules shared by `devicemesh-agent` and `devicemesh-bot`.
//!
//! Both applications must use this crate for signing and verification, so that
//! the two sides can never disagree about what a valid message is.

mod action;
mod ask;
mod desktop;
mod desktop_pipe;
mod display;
mod envelope;
mod file;
mod ids;
mod join;
mod msg;
mod pairing;
mod peer;
mod relay;
mod rotate;
mod rules;
mod viewer_link;
mod wake;

pub use action::{
    ACTION_DEFAULT_TIMEOUT_SECS, ACTION_MAX_TIMEOUT_SECS, ActionInfo, ActionListing, ActionName,
    ActionValue, MAX_ACTION_NAME, MAX_ACTION_OUTPUT, MAX_ACTIONS, MAX_BAD, MAX_BAD_REASON,
    MAX_CHOICE, MAX_CHOICES, MAX_DESCRIPTION, MAX_HINT, MAX_LABEL, MAX_LISTING_ESCAPED,
    MAX_PARAM_KEY, MAX_PARAMS, MAX_VALUE, NEEDS_VALUES, NOT_A_CHOICE, NOT_MATCHING, ParamInfo,
    ParamKind, TEXT_DEFAULT_MAX_LEN, TOO_LONG, check_value, resolve_values, text_value_allowed,
    valid_param_key, value_refusal, values_within_limits,
};
pub use ask::{
    ASK_ALPN, Ask, AskReply, FromSender, MAX_PEER_NAME, MAX_SEND_FILES, PeerDevice, T_SEND,
    ToSender, cut_text,
};
pub use desktop::{
    Button, DESKTOP_ALPN, DesktopGrant, DesktopMode, EndReason, GRANT_TTL_MS, GrantRefusal,
    MAX_DESKTOP_MESSAGE, MAX_FPS, MAX_MONITORS, MAX_NAME, MAX_TARGETS, MAX_TEXT_CHARS,
    MAX_TILE_BYTES, Monitor, Quality, SessionKind, TAG_WANT_VIDEO, TILE_SIZE, Target, TextReply,
    Tile, ToAgent, ToViewer, ViewerKey, clean_text,
};
pub use desktop_pipe::{
    Consent, FILE_CHUNK, FromHelper, MAX_REASON, ToHelper, decode_file_data, encode_file_data,
    short_reason,
};
pub use display::{
    DisplayInfo, DisplayKind, DisplaySession, ListedScreen, MAX_DISPLAY_SESSIONS,
    MAX_LISTED_SCREENS, ScreenSize, ShotPick,
};
pub use ed25519_dalek::{SigningKey, VerifyingKey};
pub use envelope::{Envelope, FromDevice, Kind, MAX_ENVELOPE_BYTES, SCHEMA_VERSION};
pub use file::{
    FileEntry, FileName, FileOffer, FilePage, Folder, FolderFile, FolderPage, MAX_FILE_BYTES,
    MAX_FILE_NAME, MAX_GET_BYTES, MAX_LISTING, MAX_PAGE, Sha256Text,
};
pub use ids::{CommandId, DeviceId, EventId, OwnerId, PairingId};
pub use join::{
    DEFAULT_BOT_URL, JOIN_CLAIMED_MS, JOIN_DONE_KEEP_MS, JOIN_MAX_WRONG, JOIN_SKEW_MS,
    JOIN_UNCLAIMED_MS, JoinConfig, JoinHello, JoinState, JoinTicket, JoinWait, MAX_ALIAS,
    join_app_link, join_link, join_token_of_start, new_join_code, new_join_token, normalize_code,
    token_valid, valid_api_url,
};
pub use msg::{
    Ack, Addresses, Command, Event, EventData, Hello, JOURNAL_OPS, JOURNAL_OUTBOX, Op, OpResult,
    OpState, PairRequest, RECOVERED_AGENT_CRASH, RECOVERED_JOURNAL_DAMAGED,
    RECOVERED_NETWORK_OUTAGE, Reject, SECURITY_STATE_RESET,
};
pub use pairing::{PairingCode, pair_mac};
pub use peer::{
    FILE_GRANT_TTL_MS, FileGrant, FileGrantRefusal, FileSendTo, MAX_PEER_ADDRS, PEER_FILE_ALPN,
    PeerAddrs, PeerAnswer, PeerHello, PeerKey,
};
pub use relay::{MAX_RELAY_URL, RelayText};
pub use rotate::{ControllerKeyChange, KeyRotation};
pub use rules::{CLOCK_SKEW_MS, MAX_COMMAND_TTL_MS, check_command, next_seq};
/// The session id type of [`DesktopGrant`].
pub use uuid::Uuid;
pub use viewer_link::{
    LinkRefusal, MAX_LINK_ADDRS, MAX_LINK_LEN, MAX_LINK_NAME, SignedViewerLink, VIEWER_SCHEME,
    ViewerLink,
};
pub use wake::{
    MAGIC_PACKET_LEN, MAX_NIC_SUBNETS, MAX_NICS, Mac, Nic, Subnet, WAKE_LIMIT, WAKE_PORTS,
    WAKE_WINDOW_SECS, magic_packet,
};

/// iroh ALPN of the bot-to-agent connection. A new wire format gets a new value.
pub const ALPN: &[u8] = b"devicemesh/1";

/// Errors from parsing or verifying a message. None of them carries secret data.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("malformed message: {0}")]
    Malformed(String),
    #[error("message too large")]
    TooLarge,
    #[error("unsupported schema version {0}")]
    UnsupportedVersion(u8),
    #[error("unexpected message kind")]
    WrongKind,
    #[error("signer is not the expected key")]
    SignerMismatch,
    #[error("signature is not valid")]
    BadSignature,
    #[error("message names a different device than its signer")]
    DeviceMismatch,
    #[error("pairing MAC is not valid")]
    BadMac,
    #[error("pairing code expired")]
    PairingExpired,
    #[error("random number generator failed")]
    Rng,
    #[error("message expired, is not for this session, or its time is ahead; check the clock")]
    Stale,
}

/// Create a new Ed25519 key from the operating system random number generator.
pub fn generate_signing_key() -> Result<SigningKey, Error> {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|_| Error::Rng)?;
    Ok(SigningKey::from_bytes(&seed))
}

/// Short form of a public key for a person to compare: the first 8 bytes of
/// its SHA-256 as hex in four groups, for example `a1b2-c3d4-e5f6-0718`.
pub fn fingerprint(key: &VerifyingKey) -> String {
    use sha2::Digest;
    let hash = sha2::Sha256::digest(key.as_bytes());
    hash[..8]
        .chunks(2)
        .map(|c| format!("{:02x}{:02x}", c[0], c[1]))
        .collect::<Vec<_>>()
        .join("-")
}

/// Encode or decode a public key as base64url, the form used in messages and config.
pub fn key_to_text(key: &VerifyingKey) -> String {
    b64::encode(key.as_bytes())
}

pub fn key_from_text(text: &str) -> Result<VerifyingKey, Error> {
    VerifyingKey::from_bytes(&b64::decode_array::<32>(text)?)
        .map_err(|_| Error::Malformed("bad public key".into()))
}

/// Encode or decode a private key seed. Only for the secret file.
/// The copies of the key bytes made here are zeroed (audit N2); `SigningKey` zeroes itself on
/// drop. The returned text is the caller's to keep in a zeroing type.
pub fn secret_key_to_text(key: &SigningKey) -> String {
    b64::encode(zeroize::Zeroizing::new(key.to_bytes()).as_slice())
}

pub fn secret_key_from_text(text: &str) -> Result<SigningKey, Error> {
    let bytes = zeroize::Zeroizing::new(b64::decode_array::<32>(text)?);
    Ok(SigningKey::from_bytes(&bytes))
}

/// Encode random bytes, for example a session nonce, as base64url.
pub fn bytes_to_text(bytes: &[u8]) -> String {
    b64::encode(bytes)
}

/// Fill a buffer with random bytes from the operating system.
pub fn random_bytes<const N: usize>() -> Result<[u8; N], Error> {
    let mut out = [0u8; N];
    getrandom::fill(&mut out).map_err(|_| Error::Rng)?;
    Ok(out)
}

pub(crate) mod b64 {
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;

    pub fn encode(bytes: &[u8]) -> String {
        URL_SAFE_NO_PAD.encode(bytes)
    }

    pub fn decode(text: &str) -> Result<Vec<u8>, crate::Error> {
        URL_SAFE_NO_PAD
            .decode(text)
            .map_err(|_| crate::Error::Malformed("bad base64".into()))
    }

    pub fn decode_array<const N: usize>(text: &str) -> Result<[u8; N], crate::Error> {
        decode(text)?
            .try_into()
            .map_err(|_| crate::Error::Malformed("wrong length".into()))
    }
}
