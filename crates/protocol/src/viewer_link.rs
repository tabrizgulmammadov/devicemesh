//! What the bot and the viewer app (`devicemesh-view`) share (ADR 0026, Decisions 3 and 4).
//!
//! Adding a viewer: the viewer shows its public key as [`crate::key_to_text`] (43 characters) and
//! its [`crate::fingerprint`]. The owner sends `/viewer add CODE`; the bot reads the key with
//! [`crate::key_from_text`], shows the same fingerprint and asks Yes or Cancel.
//!
//! Opening a session: after the grant, the bot sends a [`ViewerLink`] in the chat. It holds no
//! secret: the grant only works for the viewer key it names.

use crate::{DesktopMode, DeviceId, Error, VerifyingKey, b64, key_from_text, key_to_text};
use std::net::SocketAddr;
use uuid::Uuid;

/// URL scheme of the viewer app.
pub const VIEWER_SCHEME: &str = "devicemesh-view";
/// Most addresses one link carries.
pub const MAX_LINK_ADDRS: usize = 8;
/// Longest link text that [`ViewerLink::parse`] reads.
pub const MAX_LINK_LEN: usize = 2048;

/// `devicemesh-view://connect?d=DEVICE&k=KEY&s=SESSION&m=view|control&a=IP:PORT…&r=RELAY`.
/// `a` repeats, in the order the bot would dial (docs/NETWORKING.md). `r` is the relay URL as
/// base64url, only when the owner set one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewerLink {
    pub device_id: DeviceId,
    pub device_key: VerifyingKey,
    pub session_id: Uuid,
    pub mode: DesktopMode,
    pub addrs: Vec<SocketAddr>,
    pub relay: Option<String>,
}

impl ViewerLink {
    pub fn to_url(&self) -> String {
        let mode = match self.mode {
            DesktopMode::View => "view",
            DesktopMode::Control => "control",
        };
        let mut url = format!(
            "{VIEWER_SCHEME}://connect?d={}&k={}&s={}&m={mode}",
            self.device_id,
            key_to_text(&self.device_key),
            self.session_id
        );
        for a in self.addrs.iter().take(MAX_LINK_ADDRS) {
            url.push_str(&format!("&a={a}"));
        }
        if let Some(relay) = &self.relay {
            url.push_str(&format!("&r={}", b64::encode(relay.as_bytes())));
        }
        url
    }

    /// Read a link. Unknown fields are ignored, so a newer bot can add some.
    pub fn parse(text: &str) -> Result<Self, Error> {
        let bad = |what: &str| Error::Malformed(format!("viewer link: {what}"));
        let text = text.trim();
        if text.len() > MAX_LINK_LEN {
            return Err(Error::TooLarge);
        }
        let query = text
            .strip_prefix(VIEWER_SCHEME)
            .and_then(|t| t.strip_prefix("://connect?"))
            .ok_or_else(|| bad("not a viewer link"))?;
        let (mut d, mut k, mut s, mut m, mut r) = (None, None, None, None, None);
        let mut addrs = Vec::new();
        for pair in query.split('&') {
            let (key, value) = pair.split_once('=').ok_or_else(|| bad("field"))?;
            let once = |slot: &mut Option<String>| {
                if slot.replace(value.to_owned()).is_some() {
                    Err(bad("repeated field"))
                } else {
                    Ok(())
                }
            };
            match key {
                "d" => once(&mut d)?,
                "k" => once(&mut k)?,
                "s" => once(&mut s)?,
                "m" => once(&mut m)?,
                "r" => once(&mut r)?,
                "a" => {
                    if addrs.len() == MAX_LINK_ADDRS {
                        return Err(bad("too many addresses"));
                    }
                    addrs.push(value.parse().map_err(|_| bad("address"))?);
                }
                _ => {}
            }
        }
        let uuid = |v: Option<String>, what: &str| {
            v.ok_or_else(|| bad(what))?
                .parse::<Uuid>()
                .map_err(|_| bad(what))
        };
        let relay = match r {
            Some(r) => Some(String::from_utf8(b64::decode(&r)?).map_err(|_| bad("relay"))?),
            None => None,
        };
        if addrs.is_empty() && relay.is_none() {
            return Err(bad("no address and no relay"));
        }
        Ok(Self {
            device_id: DeviceId(uuid(d, "device")?),
            device_key: key_from_text(&k.ok_or_else(|| bad("key"))?)?,
            session_id: uuid(s, "session")?,
            mode: match m.as_deref() {
                Some("view") => DesktopMode::View,
                Some("control") => DesktopMode::Control,
                _ => return Err(bad("mode")),
            },
            addrs,
            relay,
        })
    }
}
