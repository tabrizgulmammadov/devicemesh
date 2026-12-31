//! Events that a device sends straight to the bot (`Ask::Event` on `ASK_ALPN`), the only way
//! since 1.5.0 (no mail). The answer tells the device whether to drop the item from its outbox.

use crate::registry::{AuthState, Outcome};
use crate::{Bot, BotError, Keys, i18n::Lang};
use devicemesh_protocol::{AskReply, DeviceId, Envelope, Kind, key_to_text};

/// The chat line for an event that breaks a rule.
pub fn security_note(l: Lang, device: DeviceId, reason: &str) -> String {
    crate::t!(
        l,
        "Security note: device {device}: {reason}",
        "Təhlükəsizlik qeydi: cihaz {device}: {reason}",
        "Замечание о безопасности: устройство {device}: {reason}",
    )
}

impl Bot {
    /// Apply one event from the authorized device whose current key is `device_key`. The envelope
    /// must be signed by that device's current or replaced key (ADR 0019). `Noted`: the registry
    /// holds it, or held it already; the caller saves the state before it answers. `Refused`: the
    /// device drops it. The notes go to the owner's chat.
    pub fn device_event(
        &mut self,
        device_key: [u8; 32],
        env: &Envelope,
        now_ms: u64,
    ) -> Result<(AskReply, Vec<(String, Keys)>), BotError> {
        let refused = |reason: &str| {
            Ok((
                AskReply::Refused {
                    reason: reason.into(),
                },
                Vec::new(),
            ))
        };
        let key_text = key_to_text(
            &devicemesh_protocol::VerifyingKey::from_bytes(&device_key)
                .map_err(|e| BotError::Usage(e.to_string()))?,
        );
        let Some(rec) = self
            .state
            .registry
            .devices()
            .find(|d| d.auth == AuthState::Authorized && d.public_key == key_text)
        else {
            return Ok((
                AskReply::No {
                    reason: "not an approved device of this bot".into(),
                },
                Vec::new(),
            ));
        };
        let Ok(signer) = env.claimed_signer() else {
            return refused("bad signer field");
        };
        let signer = key_to_text(&signer);
        let own =
            signer == rec.public_key || rec.retired_key.as_ref().is_some_and(|r| r.value == signer);
        if !own {
            return refused("signed by a key of another device");
        }
        if env.kind == Kind::Pair {
            return refused("pairing goes by QR");
        }
        let l = self.lang();
        let mut notes = Vec::new();
        match self.state.registry.accept_event(env) {
            Outcome::Applied {
                device, results, ..
            } => {
                for note in self.late_results(device, &results, now_ms)? {
                    notes.push((note, Keys::App));
                }
                // A woken device's agent started and sent its first event.
                if let Some(note) = self.wake_arrived(device) {
                    notes.push((note, Keys::App));
                }
            }
            Outcome::KeyRotated {
                device,
                rotation,
                seq,
            } => {
                if let Some(note) = self.key_rotated(device, &rotation, seq, now_ms)? {
                    notes.push((note, Keys::App));
                }
            }
            Outcome::Security { device, reason } => {
                notes.push((security_note(l, device, &reason), Keys::App));
            }
            Outcome::Duplicate | Outcome::Held => {}
            Outcome::Quarantined(r) => {
                devicemesh_store::log_line!("Event from a device: quarantined: {r}");
                return refused(&r);
            }
        }
        Ok((AskReply::Noted, notes))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::chatfile::tests::{NOW, bot_with};
    use devicemesh_protocol::{
        Addresses, Event, EventData, EventId, SigningKey, generate_signing_key,
    };

    /// A bot with one approved device, and that device's key.
    fn bot_and_key() -> (Bot, DeviceId, SigningKey) {
        let (mut bot, id) = bot_with("linux", false);
        let key = generate_signing_key().unwrap();
        // Give the approved device a key this test holds.
        let text = key_to_text(&key.verifying_key());
        let rec = bot.state.registry.get_mut(id).unwrap();
        rec.public_key = text;
        (bot, id, key)
    }

    fn boot(bot: &Bot, id: DeviceId, seq: u64, key: &SigningKey) -> Envelope {
        let ev = Event {
            owner_id: bot.owner_id,
            device_id: id,
            event_id: EventId::new(),
            seq,
            boot_id: "b".into(),
            created_at: NOW,
            agent_version: "1.3.0".into(),
            data: EventData::Boot {
                boot_time: NOW,
                addresses: Addresses::default(),
                recovered: Vec::new(),
            },
        };
        Envelope::seal(Kind::Event, &ev, key).unwrap()
    }

    #[test]
    fn an_event_of_the_device_is_noted_and_a_repeat_too() {
        let (mut bot, id, key) = bot_and_key();
        let env = boot(&bot, id, 5, &key);
        let raw = key.verifying_key().to_bytes();
        let (reply, notes) = bot.device_event(raw, &env, NOW).unwrap();
        assert_eq!(reply, AskReply::Noted);
        assert!(notes.is_empty());
        let rec = bot.state.registry.get(id).unwrap();
        assert_eq!(rec.last_boot_at.as_ref().map(|f| f.value), Some(NOW));
        let (again, _) = bot.device_event(raw, &env, NOW).unwrap();
        assert_eq!(
            again,
            AskReply::Noted,
            "a duplicate is dropped by the device too"
        );
    }

    #[test]
    fn another_key_or_kind_is_refused_and_an_unknown_device_waits() {
        let (mut bot, id, key) = bot_and_key();
        let raw = key.verifying_key().to_bytes();
        let other = generate_signing_key().unwrap();
        // Signed by a key that is not this device's.
        let env = boot(&bot, id, 5, &other);
        let (reply, _) = bot.device_event(raw, &env, NOW).unwrap();
        assert!(matches!(reply, AskReply::Refused { .. }), "{reply:?}");
        // A pairing request on this path.
        let mut pair = boot(&bot, id, 6, &key);
        pair.kind = Kind::Pair;
        let (reply, _) = bot.device_event(raw, &pair, NOW).unwrap();
        assert!(matches!(reply, AskReply::Refused { .. }), "{reply:?}");
        // A broken signature: quarantined, refused.
        let mut bad = boot(&bot, id, 7, &key);
        bad.sig = bad.sig.chars().rev().collect();
        let (reply, _) = bot.device_event(raw, &bad, NOW).unwrap();
        assert!(matches!(reply, AskReply::Refused { .. }), "{reply:?}");
        // A key that is no approved device: try later, nothing dropped.
        let (reply, _) = bot
            .device_event(other.verifying_key().to_bytes(), &env, NOW)
            .unwrap();
        assert!(matches!(reply, AskReply::No { .. }), "{reply:?}");
    }

    #[test]
    fn the_replaced_key_may_still_sign_over_the_new_keys_connection() {
        let (mut bot, id, old) = bot_and_key();
        let new = generate_signing_key().unwrap();
        let rec = bot.state.registry.get_mut(id).unwrap();
        rec.retired_key = Some(crate::registry::Field {
            value: key_to_text(&old.verifying_key()),
            seq: 100,
        });
        rec.public_key = key_to_text(&new.verifying_key());
        let env = boot(&bot, id, 50, &old);
        let (reply, _) = bot
            .device_event(new.verifying_key().to_bytes(), &env, NOW)
            .unwrap();
        assert_eq!(reply, AskReply::Noted);
    }

    #[test]
    fn the_security_note_names_the_device() {
        let id = DeviceId::new();
        assert!(security_note(Lang::Az, id, "x").contains(&id.to_string()));
    }
}
