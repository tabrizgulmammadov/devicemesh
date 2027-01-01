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
/// each entry of `config.toml` that the agent leaves out. From 1.11.0 `actions` describes each
/// valid entry too, in the same order; a 1.10 bot reads only `names`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionListing {
    pub names: Vec<ActionName>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<ActionInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bad: Vec<String>,
}

impl ActionListing {
    /// One [`ActionInfo`] per name: `actions` of a 1.11 agent, else the names of an older one as
    /// actions with no description and no parameters, which ask first.
    pub fn infos(&self) -> Vec<ActionInfo> {
        if !self.actions.is_empty() {
            return self.actions.clone();
        }
        self.names.iter().map(|n| ActionInfo::plain(*n)).collect()
    }
}

/// Most parameters of one action.
pub const MAX_PARAMS: usize = 5;
/// Longest parameter key, in bytes: `a`-`z`, `0`-`9` and `-`.
pub const MAX_PARAM_KEY: usize = 32;
/// Longest value that the bot may send for a parameter, in bytes.
pub const MAX_VALUE: usize = 200;
/// Most values of a `choice` parameter, and the longest one in bytes.
pub const MAX_CHOICES: usize = 20;
pub const MAX_CHOICE: usize = 100;
/// Longest label in bytes, longest hint and description in characters.
pub const MAX_LABEL: usize = 40;
pub const MAX_HINT: usize = 80;
pub const MAX_DESCRIPTION: usize = 200;
/// `max_len` of a `text` parameter when the entry gives none.
pub const TEXT_DEFAULT_MAX_LEN: u16 = 100;
/// The listing, as JSON and then escaped again inside the result's JSON, stays at most this long,
/// well under [`crate::MAX_ENVELOPE_BYTES`] with the base64 of the envelope.
pub const MAX_LISTING_ESCAPED: usize = 20 * 1024;
/// Most reasons for bad entries in a listing, and the longest one in characters.
pub const MAX_BAD: usize = 20;
pub const MAX_BAD_REASON: usize = 160;

/// One valid ready action, as the bot shows it (agents from 1.11.0). `description` and the
/// labels are text from the device: the bot shows them as untrusted text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionInfo {
    pub name: ActionName,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<ParamInfo>,
    /// The chat and the Mini App ask "are you sure" first.
    #[serde(default = "yes")]
    pub confirm: bool,
}

fn yes() -> bool {
    true
}

impl ActionInfo {
    /// An action of an agent before 1.11.0: a name only, which asks first.
    pub fn plain(name: ActionName) -> Self {
        Self {
            name,
            description: None,
            params: Vec::new(),
            confirm: true,
        }
    }

    /// A parameter has no default, so a run needs a value for it.
    pub fn needs_values(&self) -> bool {
        self.params.iter().any(|p| !p.kind.has_default())
    }
}

/// One parameter of an action. The pattern of a `text` parameter stays on the device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParamInfo {
    pub key: String,
    pub label: String,
    #[serde(flatten)]
    pub kind: ParamKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ParamKind {
    Choice {
        values: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<String>,
    },
    Int {
        min: i64,
        max: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<i64>,
    },
    Text {
        max_len: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<String>,
    },
}

impl ParamKind {
    pub fn has_default(&self) -> bool {
        match self {
            ParamKind::Choice { default, .. } | ParamKind::Text { default, .. } => {
                default.is_some()
            }
            ParamKind::Int { default, .. } => default.is_some(),
        }
    }

    /// The default as the text that the agent puts into the arguments.
    pub fn default_text(&self) -> Option<String> {
        match self {
            ParamKind::Choice { default, .. } | ParamKind::Text { default, .. } => default.clone(),
            ParamKind::Int { default, .. } => default.map(|d| d.to_string()),
        }
    }
}

/// One value for a parameter, sent with a signed [`crate::Command`] (`{"k": …, "v": …}`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionValue {
    #[serde(rename = "k")]
    pub key: String,
    #[serde(rename = "v")]
    pub value: String,
}

impl ActionValue {
    pub fn new(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            value: value.into(),
        }
    }
}

/// The values stay within the limits that both sides check: at most [`MAX_PARAMS`], keys of at
/// most [`MAX_PARAM_KEY`] bytes, values of at most [`MAX_VALUE`] bytes.
pub fn values_within_limits(values: &[ActionValue]) -> bool {
    values.len() <= MAX_PARAMS
        && values
            .iter()
            .all(|v| v.key.len() <= MAX_PARAM_KEY && v.value.len() <= MAX_VALUE)
}

/// Why a value is refused: the same words on the device and in the bot. Never holds a pattern.
pub fn value_refusal(key: &str, why: &str) -> String {
    format!("value for {key}: {why}")
}

/// The reason words of [`value_refusal`].
pub const NOT_A_CHOICE: &str = "not one of the choices";
pub const NOT_MATCHING: &str = "does not match the rule for this value";
pub const TOO_LONG: &str = "too long";

/// Check one value against a parameter, except a text parameter's pattern, which only the agent
/// knows. Returns the text that goes into the arguments (an int in its plain decimal form).
pub fn check_value(param: &ParamInfo, value: &str) -> Result<String, String> {
    let refuse = |why: &str| value_refusal(&param.key, why);
    match &param.kind {
        ParamKind::Choice { values, .. } => values
            .iter()
            .find(|c| c.as_str() == value)
            .cloned()
            .ok_or_else(|| refuse(NOT_A_CHOICE)),
        ParamKind::Int { min, max, .. } => {
            let digits = value.strip_prefix('-').unwrap_or(value);
            let n = (!digits.is_empty()
                && digits.len() <= 19
                && digits.bytes().all(|b| b.is_ascii_digit()))
            .then(|| value.parse::<i64>().ok())
            .flatten()
            .filter(|n| (*min..=*max).contains(n));
            n.map(|n| n.to_string())
                .ok_or_else(|| refuse(&format!("must be a whole number from {min} to {max}")))
        }
        ParamKind::Text { max_len, .. } => {
            if value.len() > usize::from(*max_len) {
                return Err(refuse(TOO_LONG));
            }
            if !text_value_allowed(value) {
                return Err(refuse(NOT_MATCHING));
            }
            Ok(value.to_owned())
        }
    }
}

/// What a text value may never be, whatever its pattern says: empty, with a control character
/// (newline and NUL too), or starting with `-`, which a program could read as an option.
pub fn text_value_allowed(value: &str) -> bool {
    !value.is_empty() && !value.starts_with('-') && !value.chars().any(char::is_control)
}

/// The value of each parameter in its order, the defaults filled in; or why the values are
/// refused. An unknown or repeated key is refused before any value is checked.
pub fn resolve_values(
    params: &[ParamInfo],
    values: &[ActionValue],
) -> Result<Vec<(String, String)>, String> {
    let mut seen = std::collections::HashSet::new();
    for v in values {
        if !params.iter().any(|p| p.key == v.key) {
            return Err(format!("unknown value name {}", clean_key(&v.key)));
        }
        if !seen.insert(v.key.as_str()) {
            return Err(format!("value {} given twice", clean_key(&v.key)));
        }
    }
    if values.is_empty() && params.iter().any(|p| !p.kind.has_default()) {
        return Err(NEEDS_VALUES.into());
    }
    params
        .iter()
        .map(|p| {
            let text = match values.iter().find(|v| v.key == p.key) {
                Some(v) => check_value(p, &v.value)?,
                None => p
                    .kind
                    .default_text()
                    .ok_or_else(|| format!("missing value for {}", p.key))?,
            };
            Ok((p.key.clone(), text))
        })
        .collect()
}

/// The reason when a run without values needs them (a bot before 1.11 sent the name only).
pub const NEEDS_VALUES: &str = "this action needs values; update the bot";

/// A key from the bot in a reason: only the characters that a key may have, at most 32.
fn clean_key(key: &str) -> String {
    key.chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
        .take(MAX_PARAM_KEY)
        .collect()
}

/// A valid parameter key: 1 to [`MAX_PARAM_KEY`] bytes of `a`-`z`, `0`-`9` and `-`.
pub fn valid_param_key(key: &str) -> bool {
    (1..=MAX_PARAM_KEY).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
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
            ..ActionListing::default()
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
