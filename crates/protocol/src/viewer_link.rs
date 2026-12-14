//! What the bot and the viewer app (`devicemesh-view`) share (ADR 0026, Decisions 3 and 4).
//!
//! Adding a viewer: the viewer shows its public key as [`crate::key_to_text`] (43 characters) and
//! its [`crate::fingerprint`]. The owner sends `/viewer add CODE`; the bot reads the key with
//! [`crate::key_from_text`], shows the same fingerprint and asks Yes or Cancel.
//!
//! Opening a session: after the grant, the bot sends a [`SignedViewerLink`] in the chat. It holds
//! no secret: the grant only works for the viewer key it names. The bot signs the link with its
//! controller key, so the viewer can tell a link from the owner's bot from a link that a web page
//! or a message made up to point at another endpoint (threat T31). The viewer pins the controller
//! key the first time and then opens only links that this key signed.

use crate::{
    CLOCK_SKEW_MS, DesktopMode, DeviceId, Error, GRANT_TTL_MS, VerifyingKey, b64, key_from_text,
    key_to_text,
};
use ed25519_dalek::{Signature, Signer, SigningKey};
use std::net::SocketAddr;
use uuid::Uuid;

/// URL scheme of the viewer app.
pub const VIEWER_SCHEME: &str = "devicemesh-view";
/// Most addresses one link carries.
pub const MAX_LINK_ADDRS: usize = 8;
/// Longest link text that [`SignedViewerLink::parse`] reads.
pub const MAX_LINK_LEN: usize = 2048;
/// Longest device name in a link, in bytes. [`ViewerLink::sign`] cuts a longer one.
pub const MAX_LINK_NAME: usize = 128;

/// Signature domain of a viewer link. No envelope kind and no other signed message of this crate
/// starts with these bytes.
const DOMAIN: &[u8] = b"devicemesh/v1/viewer-link\0";

/// What a viewer link says: where the device is, which session, which mode, and until when.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewerLink {
    pub device_id: DeviceId,
    pub device_key: VerifyingKey,
    pub session_id: Uuid,
    pub mode: DesktopMode,
    pub addrs: Vec<SocketAddr>,
    pub relay: Option<String>,
    /// The device name the bot shows, so the viewer can show it before it dials.
    pub name: String,
    /// Unix milliseconds: the `expires_at` of the grant.
    pub expires_at: u64,
}

/// Why the viewer refuses a link. It never dials one of these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkRefusal {
    /// The signature does not hold for the fields and the controller key in the link.
    BadSignature,
    /// Signed by a controller key that is not the one this viewer pinned.
    OtherController,
    Expired,
    /// The expiry is further away than a grant can last: a wrong clock, or not a grant's link.
    BadLifetime,
}

/// A [`ViewerLink`] with the controller key that signed it.
///
/// `devicemesh-view://connect?d=DEVICE&k=KEY&s=SESSION&m=view|control&e=EXPIRES&n=NAME
/// &a=IP:PORT…&r=RELAY&c=CONTROLLER&g=SIGNATURE`. `a` repeats, in the order the bot would dial
/// (docs/NETWORKING.md). `r` is the relay URL as base64url, only when the owner set one. `n` is
/// the device name as base64url of its UTF-8. `c` is the controller public key and `g` the
/// Ed25519 signature, both base64url.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedViewerLink {
    pub link: ViewerLink,
    pub controller: VerifyingKey,
    signature: [u8; 64],
}

fn mode_text(mode: DesktopMode) -> &'static str {
    match mode {
        DesktopMode::View => "view",
        DesktopMode::Control => "control",
    }
}

/// `text` cut to at most `max` bytes, at a character boundary.
fn cut(text: &str, max: usize) -> String {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// The bytes the controller signs. Every field has a fixed size or a length in front, so two
/// different links never give the same bytes.
fn signed_bytes(l: &ViewerLink) -> Vec<u8> {
    let mut out = DOMAIN.to_vec();
    out.extend_from_slice(l.device_id.as_bytes());
    out.extend_from_slice(l.device_key.as_bytes());
    out.extend_from_slice(l.session_id.as_bytes());
    out.push(match l.mode {
        DesktopMode::View => 0,
        DesktopMode::Control => 1,
    });
    out.extend_from_slice(&l.expires_at.to_be_bytes());
    let field = |out: &mut Vec<u8>, bytes: &[u8]| {
        // Every field is shorter than MAX_LINK_LEN, far below u16::MAX.
        out.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
        out.extend_from_slice(bytes);
    };
    field(&mut out, l.name.as_bytes());
    // At most MAX_LINK_ADDRS.
    out.push(l.addrs.len() as u8);
    for a in &l.addrs {
        field(&mut out, a.to_string().as_bytes());
    }
    match &l.relay {
        Some(r) => {
            out.push(1);
            field(&mut out, r.as_bytes());
        }
        None => out.push(0),
    }
    out
}

impl ViewerLink {
    /// Sign with the controller key. Addresses past [`MAX_LINK_ADDRS`] are left out and a name
    /// longer than [`MAX_LINK_NAME`] is cut, so the signature covers exactly what the URL holds.
    pub fn sign(&self, controller: &SigningKey) -> SignedViewerLink {
        let mut link = self.clone();
        link.addrs.truncate(MAX_LINK_ADDRS);
        link.name = cut(&link.name, MAX_LINK_NAME);
        let signature = controller.sign(&signed_bytes(&link)).to_bytes();
        SignedViewerLink {
            link,
            controller: controller.verifying_key(),
            signature,
        }
    }
}

impl SignedViewerLink {
    pub fn to_url(&self) -> String {
        let l = &self.link;
        let mut url = format!(
            "{VIEWER_SCHEME}://connect?d={}&k={}&s={}&m={}&e={}&n={}",
            l.device_id,
            key_to_text(&l.device_key),
            l.session_id,
            mode_text(l.mode),
            l.expires_at,
            b64::encode(l.name.as_bytes()),
        );
        for a in &l.addrs {
            url.push_str(&format!("&a={a}"));
        }
        if let Some(relay) = &l.relay {
            url.push_str(&format!("&r={}", b64::encode(relay.as_bytes())));
        }
        url.push_str(&format!(
            "&c={}&g={}",
            key_to_text(&self.controller),
            b64::encode(&self.signature)
        ));
        url
    }

    /// Read a link. This checks the form only: call [`SignedViewerLink::check`] before dialing.
    /// Unknown fields are ignored; the signature does not cover them.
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
        let (mut e, mut n, mut c, mut g) = (None, None, None, None);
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
                "e" => once(&mut e)?,
                "n" => once(&mut n)?,
                "c" => once(&mut c)?,
                "g" => once(&mut g)?,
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
        let name = String::from_utf8(b64::decode(&n.ok_or_else(|| bad("name"))?)?)
            .map_err(|_| bad("name"))?;
        if name.len() > MAX_LINK_NAME {
            return Err(bad("name too long"));
        }
        let expires_at = e
            .ok_or_else(|| bad("expiry"))?
            .parse::<u64>()
            .map_err(|_| bad("expiry"))?;
        let controller = key_from_text(&c.ok_or_else(|| bad("not signed"))?)?;
        let signature = b64::decode_array::<64>(&g.ok_or_else(|| bad("not signed"))?)?;
        Ok(Self {
            link: ViewerLink {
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
                name,
                expires_at,
            },
            controller,
            signature,
        })
    }

    /// May the viewer dial this link? The signature must hold for the link's own controller key;
    /// with a pinned key, the link's key must be that key; and the link must not have expired.
    /// `None` for `pinned` is the first use: the caller then shows [`crate::fingerprint`] of
    /// [`SignedViewerLink::controller`] and pins it only after the owner compares it.
    pub fn check(&self, pinned: Option<&VerifyingKey>, now_ms: u64) -> Result<(), LinkRefusal> {
        let sig = Signature::from_bytes(&self.signature);
        self.controller
            .verify_strict(&signed_bytes(&self.link), &sig)
            .map_err(|_| LinkRefusal::BadSignature)?;
        if pinned.is_some_and(|p| *p != self.controller) {
            return Err(LinkRefusal::OtherController);
        }
        if now_ms > self.link.expires_at.saturating_add(CLOCK_SKEW_MS) {
            return Err(LinkRefusal::Expired);
        }
        if self.link.expires_at > now_ms.saturating_add(GRANT_TTL_MS + CLOCK_SKEW_MS) {
            return Err(LinkRefusal::BadLifetime);
        }
        Ok(())
    }
}
