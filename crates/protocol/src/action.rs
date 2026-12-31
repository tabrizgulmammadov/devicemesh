//! The owner's ready actions: programs that the device's own `config.toml` names, which the bot
//! starts by name only ([`crate::Op::RunAction`]). The bot never sends a program, a path or an
//! argument, so only what someone at the device wrote there can run.

use crate::Error;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Longest action name, in bytes.
pub const MAX_ACTION_NAME: usize = 32;
/// Most actions that one device lists; the agent reports the rest as not valid.
pub const MAX_ACTIONS: usize = 20;
/// The end of an action's output that comes back, in characters (stdout and stderr together).
pub const MAX_ACTION_OUTPUT: usize = 3500;
/// An action runs at most this long when its entry gives no time.
pub const ACTION_DEFAULT_TIMEOUT_SECS: u64 = 60;
/// The longest time an entry may give; the agent stops the program after it.
pub const ACTION_MAX_TIMEOUT_SECS: u64 = 600;

/// A checked action name: 1 to [`MAX_ACTION_NAME`] characters, each `a`-`z`, `0`-`9` or `-`.
/// Stored inline, so [`crate::Op`] stays `Copy`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ActionName {
    len: u8,
    bytes: [u8; MAX_ACTION_NAME],
}

impl ActionName {
    pub fn new(text: &str) -> Result<Self, Error> {
        let bad = |why: &str| Error::Malformed(format!("action name: {why}"));
        if text.is_empty() {
            return Err(bad("empty"));
        }
        if text.len() > MAX_ACTION_NAME {
            return Err(bad("longer than 32 characters"));
        }
        if !text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(bad("only a-z, 0-9 and -"));
        }
        let mut bytes = [0u8; MAX_ACTION_NAME];
        bytes[..text.len()].copy_from_slice(text.as_bytes());
        Ok(Self {
            len: text.len() as u8,
            bytes,
        })
    }

    pub fn as_str(&self) -> &str {
        // Only `new` fills the bytes, and it takes ASCII.
        std::str::from_utf8(&self.bytes[..usize::from(self.len)]).unwrap_or_default()
    }
}

impl std::fmt::Debug for ActionName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self.as_str())
    }
}

impl std::fmt::Display for ActionName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for ActionName {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ActionName {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        ActionName::new(&text).map_err(serde::de::Error::custom)
    }
}

/// The output of `action_list`, as JSON: the names of the valid entries, and a short reason for
/// each entry of `config.toml` that the agent leaves out.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionListing {
    pub names: Vec<ActionName>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bad: Vec<String>,
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn takes_short_lower_case_names() {
        for good in [
            "restart-web",
            "a",
            "clear-cache-2",
            &"x".repeat(MAX_ACTION_NAME),
        ] {
            assert_eq!(ActionName::new(good).unwrap().as_str(), good);
        }
        for bad in [
            "",
            "Restart",
            "restart web",
            "restart_web",
            "../bin",
            "a/b",
            "café",
            "x;rm",
            &"x".repeat(MAX_ACTION_NAME + 1),
        ] {
            assert!(ActionName::new(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn json_round_trip_checks_again() {
        let n = ActionName::new("clear-cache").unwrap();
        assert_eq!(serde_json::to_string(&n).unwrap(), "\"clear-cache\"");
        assert_eq!(
            serde_json::from_str::<ActionName>("\"clear-cache\"").unwrap(),
            n
        );
        assert!(serde_json::from_str::<ActionName>("\"Clear\"").is_err());
        let l = ActionListing {
            names: vec![n],
            bad: Vec::new(),
        };
        assert_eq!(
            serde_json::to_string(&l).unwrap(),
            r#"{"names":["clear-cache"]}"#
        );
        assert_eq!(
            serde_json::from_str::<ActionListing>(r#"{"names":["clear-cache"]}"#).unwrap(),
            l
        );
    }
}
