//! A file from one device of the owner to another (`file_grant`, `file_send_to`).
//!
//! The bot only coordinates: it sends the receiver a [`FileGrant`] for the sender's key, then
//! tells the sender where the receiver is ([`FileSendTo`]). The sender dials the receiver with its
//! own device key on [`PEER_FILE_ALPN`], and the bytes go straight between the two devices (or
//! through the owner's relay). The bot never holds them.
//!
//! On the one stream the sender writes a framed [`PeerHello`] (at most `Limit::FIRST`: it is read
//! before any check), then exactly `size` bytes, then the 32-byte SHA-256 of those bytes, and
//! finishes. The receiver answers with a framed [`PeerAnswer`].

use crate::{Error, FileName, Uuid};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;

/// iroh ALPN of the device-to-device file connection.
pub const PEER_FILE_ALPN: &[u8] = b"devicemesh/file/1";

/// Longest life of a file grant, from the command's `issued_at`.
pub const FILE_GRANT_TTL_MS: u64 = 10 * 60_000;

/// Addresses of the receiver in a [`FileSendTo`], at most.
pub const MAX_PEER_ADDRS: usize = 8;

/// A device's iroh endpoint key (its verifying key bytes). Base64url in JSON.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PeerKey(pub [u8; 32]);

impl Serialize for PeerKey {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&crate::b64::encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for PeerKey {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        crate::b64::decode_array::<32>(&text)
            .map(PeerKey)
            .map_err(serde::de::Error::custom)
    }
}

/// Up to [`MAX_PEER_ADDRS`] socket addresses, stored inline and small so [`crate::Op`] stays
/// `Copy`: 16 bytes of IPv6 (IPv4 mapped) and the port. A JSON list of `"ip:port"` strings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PeerAddrs {
    len: u8,
    addrs: [[u8; 18]; MAX_PEER_ADDRS],
}

impl PeerAddrs {
    /// The first [`MAX_PEER_ADDRS`] of `list`; the caller orders them.
    pub fn new(list: &[SocketAddr]) -> Self {
        let mut out = Self::default();
        for a in list.iter().take(MAX_PEER_ADDRS) {
            let ip = match a.ip() {
                std::net::IpAddr::V4(v4) => v4.to_ipv6_mapped(),
                std::net::IpAddr::V6(v6) => v6,
            };
            let mut b = [0u8; 18];
            b[..16].copy_from_slice(&ip.octets());
            b[16..].copy_from_slice(&a.port().to_be_bytes());
            out.addrs[usize::from(out.len)] = b;
            out.len += 1;
        }
        out
    }

    pub fn iter(&self) -> impl Iterator<Item = SocketAddr> + '_ {
        self.addrs[..usize::from(self.len)].iter().map(|b| {
            let mut ip = [0u8; 16];
            ip.copy_from_slice(&b[..16]);
            let v6 = std::net::Ipv6Addr::from(ip);
            let port = u16::from_be_bytes([b[16], b[17]]);
            match v6.to_ipv4_mapped() {
                Some(v4) => SocketAddr::from((v4, port)),
                None => SocketAddr::from((v6, port)),
            }
        })
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Serialize for PeerAddrs {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(self.iter().map(|a| a.to_string()))
    }
}

impl<'de> Deserialize<'de> for PeerAddrs {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let list = Vec::<String>::deserialize(d)?;
        if list.len() > MAX_PEER_ADDRS {
            return Err(serde::de::Error::custom("too many addresses"));
        }
        let addrs = list
            .iter()
            .map(|t| t.parse::<SocketAddr>())
            .collect::<Result<Vec<_>, _>>()
            .map_err(serde::de::Error::custom)?;
        Ok(Self::new(&addrs))
    }
}

/// Permission for one sender to deliver one file to this device, once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileGrant {
    pub sender: PeerKey,
    pub transfer_id: Uuid,
    pub name: FileName,
    pub expires_at: u64,
    /// The receiver's folder that the file goes to. Not on the wire for Downloads; an agent
    /// before 1.10.0 would skip it and save in Downloads, so the bot sends another folder only
    /// to an agent from 1.10.0.
    #[serde(default, skip_serializing_if = "crate::Folder::is_downloads")]
    pub folder: crate::Folder,
}

/// Why the receiver refused a sender.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileGrantRefusal {
    BadLifetime,
    Expired,
    WrongSender,
    WrongTransfer,
}

impl FileGrant {
    /// Check a grant when a sender connects. `issued_at` is from the command that carried the
    /// grant; `dialer` is the key iroh authenticated. Single use is the agent's state.
    pub fn check(
        &self,
        issued_at: u64,
        dialer: &PeerKey,
        hello: &PeerHello,
        now_ms: u64,
    ) -> Result<(), FileGrantRefusal> {
        if self.expires_at <= issued_at || self.expires_at - issued_at > FILE_GRANT_TTL_MS {
            return Err(FileGrantRefusal::BadLifetime);
        }
        if now_ms > self.expires_at {
            return Err(FileGrantRefusal::Expired);
        }
        if *dialer != self.sender {
            return Err(FileGrantRefusal::WrongSender);
        }
        if hello.transfer_id != self.transfer_id || hello.name != self.name {
            return Err(FileGrantRefusal::WrongTransfer);
        }
        Ok(())
    }
}

/// Where the sender delivers one file from its Downloads folder (or another [`crate::Folder`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSendTo {
    pub name: FileName,
    /// The folder the file is in. Not on the wire for Downloads, so agents before 1.9.0, which
    /// would skip it, only ever get a Downloads file.
    #[serde(default, skip_serializing_if = "crate::Folder::is_downloads")]
    pub folder: crate::Folder,
    pub to: crate::DeviceId,
    pub key: PeerKey,
    pub addrs: PeerAddrs,
    pub transfer_id: Uuid,
}

/// The first body on the peer stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeerHello {
    pub transfer_id: Uuid,
    pub name: FileName,
    pub size: u64,
}

impl PeerHello {
    pub fn encode(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }

    pub fn decode(body: &[u8]) -> Result<Self, Error> {
        let h: Self = serde_json::from_slice(body)
            .map_err(|e| Error::Malformed(format!("peer hello: {e}")))?;
        if h.size == 0 {
            return Err(Error::Malformed("peer hello: empty file".into()));
        }
        if h.size > crate::MAX_FILE_BYTES {
            return Err(Error::TooLarge);
        }
        Ok(h)
    }
}

/// The receiver's last body: `ok` with the name the file got, or the reason it was not saved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeerAnswer {
    pub ok: bool,
    pub text: String,
}

impl PeerAnswer {
    pub fn encode(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }

    pub fn decode(body: &[u8]) -> Result<Self, Error> {
        let mut a: Self = serde_json::from_slice(body)
            .map_err(|e| Error::Malformed(format!("peer answer: {e}")))?;
        a.text = crate::short_reason(&a.text);
        Ok(a)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn grant() -> FileGrant {
        FileGrant {
            sender: PeerKey([7; 32]),
            transfer_id: Uuid::from_u128(1),
            name: FileName::new("a.pdf").unwrap(),
            expires_at: 1_000 + FILE_GRANT_TTL_MS,
            folder: crate::Folder::Downloads,
        }
    }

    fn hello() -> PeerHello {
        PeerHello {
            transfer_id: Uuid::from_u128(1),
            name: FileName::new("a.pdf").unwrap(),
            size: 10,
        }
    }

    #[test]
    fn a_grant_takes_only_its_sender_and_transfer_in_time() {
        let g = grant();
        assert_eq!(g.check(1_000, &PeerKey([7; 32]), &hello(), 2_000), Ok(()));
        assert_eq!(
            g.check(1_000, &PeerKey([8; 32]), &hello(), 2_000),
            Err(FileGrantRefusal::WrongSender)
        );
        let mut other = hello();
        other.name = FileName::new("b.pdf").unwrap();
        assert_eq!(
            g.check(1_000, &PeerKey([7; 32]), &other, 2_000),
            Err(FileGrantRefusal::WrongTransfer)
        );
        assert_eq!(
            g.check(1_000, &PeerKey([7; 32]), &hello(), g.expires_at + 1),
            Err(FileGrantRefusal::Expired)
        );
        assert_eq!(
            g.check(0, &PeerKey([7; 32]), &hello(), 2_000),
            Err(FileGrantRefusal::BadLifetime)
        );
    }

    #[test]
    fn ops_round_trip_as_json() {
        let addrs: Vec<SocketAddr> = (0..10)
            .map(|i| format!("10.0.0.{i}:47100").parse().unwrap())
            .collect();
        let send = FileSendTo {
            name: FileName::new("a.pdf").unwrap(),
            folder: crate::Folder::Downloads,
            to: crate::DeviceId::new(),
            key: PeerKey([3; 32]),
            addrs: PeerAddrs::new(&addrs),
            transfer_id: Uuid::from_u128(9),
        };
        assert_eq!(send.addrs.iter().count(), MAX_PEER_ADDRS);
        let mixed: Vec<SocketAddr> = vec![
            "1.2.3.4:5".parse().unwrap(),
            "[2001:db8::1]:6".parse().unwrap(),
        ];
        assert_eq!(PeerAddrs::new(&mixed).iter().collect::<Vec<_>>(), mixed);
        for op in [crate::Op::FileSendTo(send), crate::Op::FileGrant(grant())] {
            let text = serde_json::to_string(&op).unwrap();
            assert_eq!(
                serde_json::from_str::<crate::Op>(&text).unwrap(),
                op,
                "{text}"
            );
        }
        // Downloads has no folder on the wire, as before 1.9.0; another folder has one.
        let text = serde_json::to_string(&send).unwrap();
        assert!(!text.contains("folder"), "{text}");
        let desk = FileSendTo {
            folder: crate::Folder::Desktop,
            ..send
        };
        let text = serde_json::to_string(&desk).unwrap();
        assert!(text.contains(r#""folder":"desktop""#), "{text}");
        assert_eq!(serde_json::from_str::<FileSendTo>(&text).unwrap(), desk);
        let many = format!("[{}]", ["\"1.2.3.4:5\""; MAX_PEER_ADDRS + 1].join(","));
        assert!(serde_json::from_str::<PeerAddrs>(&many).is_err());
    }

    #[test]
    fn hello_and_answer_have_limits() {
        assert_eq!(PeerHello::decode(&hello().encode()).unwrap(), hello());
        let mut big = hello();
        big.size = crate::MAX_FILE_BYTES + 1;
        assert!(PeerHello::decode(&big.encode()).is_err());
        let mut empty = hello();
        empty.size = 0;
        assert!(PeerHello::decode(&empty.encode()).is_err());
        let a = PeerAnswer {
            ok: true,
            text: "a.pdf".into(),
        };
        assert_eq!(PeerAnswer::decode(&a.encode()).unwrap(), a);
    }
}
