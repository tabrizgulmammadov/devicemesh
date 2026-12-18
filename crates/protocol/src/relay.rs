//! The relay URL that the bot gives a device (ADR 0032).

use crate::Error;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Longest relay URL in a pairing code or a `SetRelay` command, in bytes.
pub const MAX_RELAY_URL: usize = 200;

/// A checked relay URL: `https://`, a host, printable ASCII, at most [`MAX_RELAY_URL`] bytes.
/// Stored inline, so [`crate::Op`] stays `Copy`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RelayText {
    len: u8,
    bytes: [u8; MAX_RELAY_URL],
}

impl RelayText {
    pub fn new(text: &str) -> Result<Self, Error> {
        let bad = |why: &str| Error::Malformed(format!("relay URL: {why}"));
        if text.len() > MAX_RELAY_URL {
            return Err(bad("too long"));
        }
        if !text.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(bad("only printable ASCII without spaces"));
        }
        let rest = text
            .strip_prefix("https://")
            .ok_or_else(|| bad("must start with https://"))?;
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        if host.is_empty() || host.starts_with(':') {
            return Err(bad("no host"));
        }
        if host.contains('@') {
            return Err(bad("no user name allowed"));
        }
        let mut bytes = [0u8; MAX_RELAY_URL];
        bytes[..text.len()].copy_from_slice(text.as_bytes());
        Ok(Self {
            len: text.len() as u8,
            bytes,
        })
    }

    pub fn as_str(&self) -> &str {
        // Only `new` fills the bytes, and it takes ASCII.
        std::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or_default()
    }
}

impl std::fmt::Debug for RelayText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self.as_str())
    }
}

impl std::fmt::Display for RelayText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for RelayText {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for RelayText {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        RelayText::new(&text).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn accepts_an_https_url_and_keeps_it() {
        let r = RelayText::new("https://relay.example.org").unwrap();
        assert_eq!(r.as_str(), "https://relay.example.org");
        let r = RelayText::new("https://relay.example.org:8443/").unwrap();
        assert_eq!(r.to_string(), "https://relay.example.org:8443/");
    }

    #[test]
    fn refuses_other_schemes_hosts_and_lengths() {
        for bad in [
            "http://relay.example.org",
            "relay.example.org",
            "https://",
            "https:///path",
            "https://:443",
            "https://user@relay.example.org",
            "https://relay.example.org/a b",
            "https://relä.example.org",
            "https://relay.example.org/\n",
        ] {
            assert!(RelayText::new(bad).is_err(), "{bad}");
        }
        let long = format!("https://{}", "a".repeat(MAX_RELAY_URL - 7));
        assert!(RelayText::new(&long).is_err());
        let fits = format!("https://{}", "a".repeat(MAX_RELAY_URL - 8));
        assert!(RelayText::new(&fits).is_ok());
    }

    #[test]
    fn json_round_trip_checks_again() {
        let r = RelayText::new("https://relay.example.org").unwrap();
        let json = serde_json::to_string(&r).unwrap();
        assert_eq!(json, "\"https://relay.example.org\"");
        assert_eq!(serde_json::from_str::<RelayText>(&json).unwrap(), r);
        assert!(serde_json::from_str::<RelayText>("\"http://x\"").is_err());
    }
}
