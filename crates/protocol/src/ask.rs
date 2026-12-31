//! A file that the person at a device sends from its right-click menu.
//!
//! Two links:
//! - The send connection on the agent's local helper socket or pipe, between the
//!   `devicemesh-desktop --send` window and the agent ([`FromSender`], [`ToSender`]). Each body is
//!   [`T_SEND`] and JSON, except the file bytes, which are file data bodies
//!   ([`crate::encode_file_data`]).
//! - The agent's request to the bot on [`ASK_ALPN`] ([`Ask`], [`AskReply`]): one connection per
//!   request, one bi stream, one framed JSON body each way. The bot knows the device by the
//!   connection's key.

use crate::{
    DeviceId, Envelope, Error, FileName, FileSendTo, MAX_ENVELOPE_BYTES, SCHEMA_VERSION, Uuid,
};
use serde::{Deserialize, Serialize};

/// iroh ALPN of a device's request to the bot.
pub const ASK_ALPN: &[u8] = b"devicemesh/ask/1";

/// First byte of every JSON body on a send connection. It does not overlap the helper tags.
pub const T_SEND: u8 = 0x4A;

/// Files in one send, at most.
pub const MAX_SEND_FILES: usize = 20;

/// A device name or OS in a [`PeerDevice`] is cut to this many bytes.
pub const MAX_PEER_NAME: usize = 64;

/// Window to agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "t")]
pub enum FromSender {
    /// First body. The agent checks the client against the OS for this session.
    Hello { os_session: String, user: String },
    /// After [`ToSender::Join`]: the files of this process, as absolute paths.
    Paths { paths: Vec<String> },
    /// The owner's devices that can take a file.
    AskPeers,
    /// Send the next file to `to`. After [`ToSender::Go`], exactly `size` bytes follow.
    File {
        to: DeviceId,
        name: FileName,
        size: u64,
    },
}

/// Agent to window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "t")]
pub enum ToSender {
    /// This connection leads the send of this session.
    Welcome,
    /// Another window of this session is picking: send your paths with [`FromSender::Paths`].
    Join,
    /// The paths went to the other window; this process can exit.
    Joined,
    /// No send on this connection, and why.
    Refused { reason: String },
    /// Files that another process of this session added.
    MorePaths { paths: Vec<String> },
    /// The answer to [`FromSender::AskPeers`].
    Peers { devices: Vec<PeerDevice> },
    /// [`FromSender::AskPeers`] failed.
    PeersFailed { reason: String },
    /// The other device is ready: send the bytes.
    Go,
    /// How the file ended. `text`: the name it got there, or why not.
    Result { ok: bool, text: String },
}

/// A device that can take a file, as the bot lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerDevice {
    pub id: DeviceId,
    pub name: String,
    pub os: String,
}

/// A device's request to the bot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "t")]
pub enum Ask {
    /// The owner's other devices that can take a file.
    Devices,
    /// A grant for one file to `to`; the reply says where to send it.
    Send {
        to: DeviceId,
        name: FileName,
        size: u64,
    },
    /// How a file of an earlier [`AskReply::Go`] ended, for the owner's chat.
    Sent {
        transfer_id: Uuid,
        ok: bool,
        text: String,
    },
    /// A signed event from the device's outbox. The connection is the
    /// device's own key; the envelope may be signed by its key before a rotation.
    Event { envelope: Envelope },
}

/// The bot's answer to an [`Ask`]. `Go` is large; one reply is made per request.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "t")]
pub enum AskReply {
    Devices {
        devices: Vec<PeerDevice>,
    },
    /// The receiver has the grant: send the file there.
    Go {
        to: FileSendTo,
    },
    /// Not now: the device tries again later.
    No {
        reason: String,
    },
    Noted,
    /// Never: the device drops the item it sent.
    Refused {
        reason: String,
    },
}

/// `text` cut to `max` bytes on a character boundary.
pub fn cut_text(text: &str, max: usize) -> String {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn json_body<T: Serialize>(tag: Option<u8>, value: &T) -> Vec<u8> {
    let mut out: Vec<u8> = tag.into_iter().collect();
    // Serializing these types cannot fail: no maps with non-string keys, no custom errors.
    out.extend(serde_json::to_vec(value).unwrap_or_default());
    out
}

fn from_json<T: for<'de> Deserialize<'de>>(body: &[u8]) -> Result<T, Error> {
    serde_json::from_slice(body).map_err(|_| crate::desktop::malformed("send message"))
}

impl FromSender {
    pub fn encode(&self) -> Vec<u8> {
        json_body(Some(T_SEND), self)
    }

    pub fn decode(body: &[u8]) -> Result<Self, Error> {
        match body.split_first() {
            Some((&T_SEND, rest)) => from_json(rest),
            _ => Err(crate::desktop::malformed("send message tag")),
        }
    }
}

impl ToSender {
    pub fn encode(&self) -> Vec<u8> {
        json_body(Some(T_SEND), self)
    }

    pub fn decode(body: &[u8]) -> Result<Self, Error> {
        match body.split_first() {
            Some((&T_SEND, rest)) => from_json(rest),
            _ => Err(crate::desktop::malformed("send message tag")),
        }
    }
}

impl Ask {
    pub fn encode(&self) -> Vec<u8> {
        json_body(None, self)
    }

    pub fn decode(body: &[u8]) -> Result<Self, Error> {
        let ask: Self = from_json(body)?;
        if let Ask::Event { envelope } = &ask {
            if envelope.v != SCHEMA_VERSION {
                return Err(Error::UnsupportedVersion(envelope.v));
            }
            if envelope.to_bytes().len() > MAX_ENVELOPE_BYTES {
                return Err(Error::TooLarge);
            }
        }
        Ok(ask)
    }

    /// Is `body` meant as an [`Ask::Event`]? For a bot that cannot read it, so it can refuse
    /// it for good instead of asking the device to try again.
    pub fn names_event(body: &[u8]) -> bool {
        serde_json::from_slice::<serde_json::Value>(body)
            .is_ok_and(|v| v.get("t").and_then(|t| t.as_str()) == Some("event"))
    }
}

impl AskReply {
    pub fn encode(&self) -> Vec<u8> {
        json_body(None, self)
    }

    pub fn decode(body: &[u8]) -> Result<Self, Error> {
        from_json(body)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn send_and_ask_messages_round_trip() {
        let name = FileName::new("hesabat ə.pdf").unwrap();
        let to = DeviceId::new();
        for m in [
            FromSender::Hello {
                os_session: "3".into(),
                user: "tabriz".into(),
            },
            FromSender::Paths {
                paths: vec!["/home/t/a.txt".into()],
            },
            FromSender::AskPeers,
            FromSender::File { to, name, size: 9 },
        ] {
            assert_eq!(FromSender::decode(&m.encode()).unwrap(), m);
        }
        let dev = PeerDevice {
            id: to,
            name: "Win".into(),
            os: "windows".into(),
        };
        for m in [
            ToSender::Welcome,
            ToSender::Join,
            ToSender::Joined,
            ToSender::Refused { reason: "x".into() },
            ToSender::MorePaths {
                paths: vec!["C:\\a.txt".into()],
            },
            ToSender::Peers {
                devices: vec![dev.clone()],
            },
            ToSender::PeersFailed { reason: "y".into() },
            ToSender::Go,
            ToSender::Result {
                ok: true,
                text: "a (1).txt".into(),
            },
        ] {
            assert_eq!(ToSender::decode(&m.encode()).unwrap(), m);
        }
        for a in [
            Ask::Devices,
            Ask::Send { to, name, size: 1 },
            Ask::Sent {
                transfer_id: Uuid::new_v4(),
                ok: false,
                text: "stopped".into(),
            },
        ] {
            assert_eq!(Ask::decode(&a.encode()).unwrap(), a);
        }
        let go = AskReply::Go {
            to: FileSendTo {
                name,
                folder: crate::Folder::Downloads,
                to,
                key: crate::PeerKey([7; 32]),
                addrs: crate::PeerAddrs::new(&["1.2.3.4:5".parse().unwrap()]),
                transfer_id: Uuid::new_v4(),
            },
        };
        for r in [
            AskReply::Devices { devices: vec![dev] },
            go,
            AskReply::No { reason: "z".into() },
            AskReply::Noted,
            AskReply::Refused { reason: "q".into() },
        ] {
            assert_eq!(AskReply::decode(&r.encode()).unwrap(), r);
        }
    }

    #[test]
    fn a_send_body_is_not_a_helper_body_and_bad_json_does_not_decode() {
        let hello = FromSender::AskPeers.encode();
        assert!(crate::FromHelper::decode(&hello).is_err());
        assert!(FromSender::decode(b"\x4a{").is_err());
        assert!(FromSender::decode(&[0x30]).is_err());
        assert!(Ask::decode(b"{\"t\":\"send\",\"to\":\"x\"}").is_err());
        assert_eq!(cut_text("əəə", 3), "ə");
    }
    fn event(v: u8, body: &str) -> Ask {
        Ask::Event {
            envelope: Envelope {
                v,
                kind: crate::Kind::Event,
                signer: "s".into(),
                body: body.into(),
                sig: "g".into(),
            },
        }
    }

    #[test]
    fn an_event_ask_round_trips_and_is_checked() {
        let ok = event(SCHEMA_VERSION, "b");
        assert_eq!(Ask::decode(&ok.encode()).unwrap(), ok);
        assert!(matches!(
            Ask::decode(&event(9, "b").encode()),
            Err(Error::UnsupportedVersion(9))
        ));
        let big = event(SCHEMA_VERSION, &"x".repeat(MAX_ENVELOPE_BYTES));
        assert!(matches!(Ask::decode(&big.encode()), Err(Error::TooLarge)));
        assert!(Ask::names_event(&big.encode()));
        assert!(Ask::names_event(b"{\"t\":\"event\",\"envelope\":1}"));
        assert!(!Ask::names_event(&Ask::Devices.encode()));
        assert!(!Ask::names_event(b"{"));
    }
}
