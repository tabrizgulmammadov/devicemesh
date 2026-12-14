//! Which links the viewer dials (threat T31).
//!
//! Any page, mail or chat message can carry a `devicemesh-view://` link, and the OS hands it to
//! the viewer. So the viewer dials only a link that the owner's bot signed with its controller
//! key, that has not expired, and only after the owner saw the device name and the mode and
//! pressed Connect. The first trusted link pins the bot key ([`crate::config::pin_controller`]),
//! after the owner compared its fingerprint with the one the bot shows under `/viewer`.

use crate::config::{pin_controller, pinned_controller};
use crate::session::parse_link;
use devicemesh_protocol::{LinkRefusal, SignedViewerLink, VerifyingKey, fingerprint};
use std::path::Path;

/// A link that passed every check and waits for the owner's Connect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checked {
    pub link: SignedViewerLink,
    /// No bot key is pinned yet: the confirm screen shows the fingerprint to compare, and
    /// Connect pins it.
    pub first_use: bool,
}

impl Checked {
    /// The bot key fingerprint, as the bot shows it under `/viewer`.
    pub fn bot_key(&self) -> String {
        fingerprint(&self.link.controller)
    }
}

/// Unix milliseconds from the system clock.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// The sentence the owner reads for a refused link. Every one says that nothing was dialed.
pub fn refusal_text(
    r: LinkRefusal,
    link: &SignedViewerLink,
    pinned: Option<&VerifyingKey>,
) -> String {
    match r {
        LinkRefusal::BadSignature => "This link was changed or was not made by a DeviceMesh bot: \
             its signature does not hold. Nothing was dialed. Send /desktop to your bot for a new \
             link."
            .into(),
        LinkRefusal::OtherController => format!(
            "This link was not made by your DeviceMesh bot: it is signed by bot key {}, and this \
             viewer trusts bot key {}. Nothing was dialed. If you changed the controller key of \
             your bot (rotate-controller-key), press Forget bot key, open the link again and \
             compare the new bot key with the one /viewer shows.",
            fingerprint(&link.controller),
            pinned.map_or_else(|| "?".into(), fingerprint)
        ),
        LinkRefusal::Expired => "This link has expired: a link works for 10 minutes. Nothing was \
             dialed. Send /desktop to your bot for a new link."
            .into(),
        LinkRefusal::BadLifetime => "This link is valid until a time more than 10 minutes from \
             now. Check the date and time of this computer. Nothing was dialed."
            .into(),
    }
}

/// Read and check a link against the pinned bot key in `dir`. The error is a sentence for the
/// owner. Nothing here dials.
pub fn check_link(dir: &Path, text: &str, now_ms: u64) -> Result<Checked, String> {
    let link = parse_link(text)?;
    let pinned = pinned_controller(dir)?;
    link.check(pinned.as_ref(), now_ms)
        .map_err(|r| refusal_text(r, &link, pinned.as_ref()))?;
    Ok(Checked {
        link,
        first_use: pinned.is_none(),
    })
}

/// The owner pressed Connect on the confirm screen. Check again, since time passed and the pin
/// may have changed, and pin the bot key on first use. `Ok`: dial now.
pub fn confirm(dir: &Path, checked: &Checked, now_ms: u64) -> Result<(), String> {
    let link = &checked.link;
    match (checked.first_use, pinned_controller(dir)?) {
        (true, None) => {
            link.check(None, now_ms)
                .map_err(|r| refusal_text(r, link, None))?;
            pin_controller(dir, &link.controller, now_ms)
        }
        // Forgotten while the screen was open: the owner never saw the fingerprint.
        (false, None) => Err(
            "The bot key was forgotten. Nothing was dialed. Open the link \
             again to compare the bot key."
                .into(),
        ),
        (_, Some(pinned)) => link
            .check(Some(&pinned), now_ms)
            .map_err(|r| refusal_text(r, link, Some(&pinned))),
    }
}

/// A device name as the window shows it: control and direction characters become U+FFFD, so a
/// name cannot reorder or hide the text around it.
pub fn shown_name(name: &str) -> String {
    let shown: String = name
        .chars()
        .map(|c| {
            let hidden = c.is_control()
                || matches!(
                    c,
                    '\u{200B}'..='\u{200F}'
                        | '\u{202A}'..='\u{202E}'
                        | '\u{2060}'..='\u{2069}'
                        | '\u{FEFF}'
                );
            if hidden { '\u{FFFD}' } else { c }
        })
        .collect();
    if shown.trim().is_empty() {
        "(no name)".into()
    } else {
        shown
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::config::{forget_controller, pinned_controller};
    use devicemesh_protocol::{DesktopMode, DeviceId, GRANT_TTL_MS, SigningKey, Uuid, ViewerLink};

    const NOW: u64 = 1_800_000_000_000;

    fn temp_dir() -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "dm-view-trust-{}-{}",
            std::process::id(),
            Uuid::new_v4()
        ))
    }

    fn url(signer: &SigningKey, expires_at: u64) -> String {
        ViewerLink {
            device_id: DeviceId(Uuid::from_u128(1)),
            device_key: SigningKey::from_bytes(&[2; 32]).verifying_key(),
            session_id: Uuid::from_u128(3),
            mode: DesktopMode::Control,
            addrs: vec!["127.0.0.1:47100".parse().unwrap()],
            relay: None,
            name: "OFFICE-PC".into(),
            expires_at,
        }
        .sign(signer)
        .to_url()
    }

    #[test]
    fn the_first_link_pins_the_bot_key_only_on_connect() {
        let dir = temp_dir();
        let bot = SigningKey::from_bytes(&[4; 32]);
        let link = url(&bot, NOW + GRANT_TTL_MS);
        let c = check_link(&dir, &link, NOW).unwrap();
        assert!(c.first_use);
        assert_eq!(c.bot_key(), fingerprint(&bot.verifying_key()));
        // Looking is not trusting: nothing is pinned before Connect.
        assert_eq!(pinned_controller(&dir).unwrap(), None);
        confirm(&dir, &c, NOW).unwrap();
        assert_eq!(pinned_controller(&dir).unwrap(), Some(bot.verifying_key()));
        // The next link from the same bot needs no fingerprint, only Connect.
        let again = check_link(&dir, &link, NOW).unwrap();
        assert!(!again.first_use);
        confirm(&dir, &again, NOW).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn after_the_pin_a_link_from_another_key_is_refused_until_forget() {
        let dir = temp_dir();
        let bot = SigningKey::from_bytes(&[4; 32]);
        let first = check_link(&dir, &url(&bot, NOW + GRANT_TTL_MS), NOW).unwrap();
        confirm(&dir, &first, NOW).unwrap();
        let attacker = SigningKey::from_bytes(&[7; 32]);
        let crafted = url(&attacker, NOW + GRANT_TTL_MS);
        let err = check_link(&dir, &crafted, NOW).unwrap_err();
        assert!(err.contains("not made by your DeviceMesh bot"), "{err}");
        assert!(
            err.contains(&fingerprint(&attacker.verifying_key())),
            "{err}"
        );
        assert!(err.contains(&fingerprint(&bot.verifying_key())), "{err}");
        assert!(err.contains("Nothing was dialed"), "{err}");
        // After a controller key change the owner forgets the old key and compares the new one.
        forget_controller(&dir).unwrap();
        assert!(check_link(&dir, &crafted, NOW).unwrap().first_use);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_pin_made_while_the_screen_was_open_is_respected() {
        let dir = temp_dir();
        let attacker = SigningKey::from_bytes(&[7; 32]);
        let crafted = check_link(&dir, &url(&attacker, NOW + GRANT_TTL_MS), NOW).unwrap();
        // Meanwhile the owner trusted the real bot in another window.
        let bot = SigningKey::from_bytes(&[4; 32]);
        let real = check_link(&dir, &url(&bot, NOW + GRANT_TTL_MS), NOW).unwrap();
        confirm(&dir, &real, NOW).unwrap();
        let err = confirm(&dir, &crafted, NOW).unwrap_err();
        assert!(err.contains("not made by your DeviceMesh bot"), "{err}");
        assert_eq!(pinned_controller(&dir).unwrap(), Some(bot.verifying_key()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn expired_tampered_and_unsigned_links_are_refused() {
        let dir = temp_dir();
        let bot = SigningKey::from_bytes(&[4; 32]);
        let link = url(&bot, NOW + GRANT_TTL_MS);
        let expired = check_link(&dir, &link, NOW + 2 * GRANT_TTL_MS).unwrap_err();
        assert!(expired.contains("expired"), "{expired}");
        // Expired between the confirm screen and Connect.
        let c = check_link(&dir, &link, NOW).unwrap();
        assert!(confirm(&dir, &c, NOW + 2 * GRANT_TTL_MS).is_err());
        assert_eq!(pinned_controller(&dir).unwrap(), None);
        let moved = link.replace("a=127.0.0.1:47100", "a=203.0.113.9:47100");
        let err = check_link(&dir, &moved, NOW).unwrap_err();
        assert!(err.contains("signature does not hold"), "{err}");
        let (unsigned, _) = link.split_once("&c=").unwrap();
        let err = check_link(&dir, unsigned, NOW).unwrap_err();
        assert!(err.contains("not a DeviceMesh viewer link"), "{err}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn names_cannot_hide_or_reorder_text() {
        assert_eq!(shown_name("OFFICE-PC"), "OFFICE-PC");
        assert_eq!(shown_name("a\u{202E}cp\nb"), "a\u{FFFD}cp\u{FFFD}b");
        assert_eq!(shown_name(" "), "(no name)");
    }
}
