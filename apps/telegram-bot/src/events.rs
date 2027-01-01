//! Events that a device sends straight to the bot (`Ask::Event` on `ASK_ALPN`), the only way
//! since 1.5.0 (no mail). The answer tells the device whether to drop the item from its outbox.

use crate::registry::{AuthState, Outcome};
use crate::{Bot, BotError, Keys, i18n::Lang};
use devicemesh_protocol::{AskReply, DeviceId, Envelope, JOURNAL_OPS, Kind, key_to_text};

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
    /// The chat line for damaged journals that the device's agent set aside and went on without
    /// (agents from 1.10.1). None for an event that names none: every older agent.
    fn journal_note(&self, device: DeviceId, journals: &[String]) -> Option<String> {
        if journals.is_empty() {
            return None;
        }
        let (l, name) = (self.lang(), self.name(device));
        let lines: Vec<String> = journals
            .iter()
            .map(|j| {
                if j == JOURNAL_OPS {
                    crate::t!(
                        l,
                        "{name}: the agent's command journal was damaged; the damaged file was set aside and the agent started again.",
                        "{name}: agentin əmr jurnalı zədələnmişdi; zədəli fayl kənara qoyuldu və agent yenidən işə düşdü.",
                        "{name}: журнал команд агента был повреждён; повреждённый файл отложен, и агент снова запустился.",
                    )
                } else {
                    crate::t!(
                        l,
                        "{name}: the agent's event queue was damaged; the damaged file was set aside and the agent keeps working.",
                        "{name}: agentin hadisə növbəsi zədələnmişdi; zədəli fayl kənara qoyuldu və agent işləməyə davam edir.",
                        "{name}: очередь событий агента была повреждена; повреждённый файл отложен, и агент продолжает работу.",
                    )
                }
            })
            .collect();
        Some(lines.join("\n"))
    }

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
                device,
                results,
                journals,
                ..
            } => {
                for note in self.late_results(device, &results, now_ms)? {
                    notes.push((note, Keys::App));
                }
                if let Some(note) = self.journal_note(device, &journals) {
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

    fn recovered(
        bot: &Bot,
        id: DeviceId,
        seq: u64,
        key: &SigningKey,
        journals: &[&str],
    ) -> Envelope {
        let ev = Event {
            owner_id: bot.owner_id,
            device_id: id,
            event_id: EventId::new(),
            seq,
            boot_id: "b".into(),
            created_at: NOW,
            agent_version: "1.10.1".into(),
            data: EventData::Recovered {
                reason: devicemesh_protocol::RECOVERED_JOURNAL_DAMAGED.into(),
                outage_ms: 0,
                addresses: Addresses::default(),
                recovered: Vec::new(),
                journals: journals.iter().map(|j| (*j).to_owned()).collect(),
            },
        };
        Envelope::seal(Kind::Event, &ev, key).unwrap()
    }

    #[test]
    fn a_damaged_journal_is_told_once_in_the_owners_language() {
        let (mut bot, id, key) = bot_and_key();
        bot.set_lang(Lang::Az, true).unwrap();
        let rec = bot.state.registry.get_mut(id).unwrap();
        rec.alias = Some(crate::registry::Field {
            value: "BIKI-DEV-10-T".into(),
            seq: 1,
        });
        let raw = key.verifying_key().to_bytes();
        let env = recovered(&bot, id, 5, &key, &["ops"]);
        let (reply, notes) = bot.device_event(raw, &env, NOW).unwrap();
        assert_eq!(reply, AskReply::Noted);
        let texts: Vec<&str> = notes.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(
            texts,
            [
                "BIKI-DEV-10-T: agentin əmr jurnalı zədələnmişdi; zədəli fayl kənara qoyuldu və agent yenidən işə düşdü."
            ]
        );
        // The same event again (a resend after a lost answer): no second message.
        let (_, again) = bot.device_event(raw, &env, NOW).unwrap();
        assert!(again.is_empty(), "{again:?}");

        // Both journals in one message; a kind this bot does not know is left out.
        bot.set_lang(Lang::En, true).unwrap();
        let env = recovered(&bot, id, 6, &key, &["outbox", "ops", "other"]);
        let (_, notes) = bot.device_event(raw, &env, NOW).unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(
            notes[0].0,
            "BIKI-DEV-10-T: the agent's command journal was damaged; the damaged file was set aside and the agent started again.\n\
             BIKI-DEV-10-T: the agent's event queue was damaged; the damaged file was set aside and the agent keeps working."
        );
        // Only unknown kinds, or an agent before 1.10.1 (no field): no message.
        for (seq, journals) in [(7, &["other"][..]), (8, &[][..])] {
            let env = recovered(&bot, id, seq, &key, journals);
            let (_, notes) = bot.device_event(raw, &env, NOW).unwrap();
            assert!(notes.is_empty(), "{notes:?}");
        }
    }

    #[test]
    fn the_security_note_names_the_device() {
        let id = DeviceId::new();
        assert!(security_note(Lang::Az, id, "x").contains(&id.to_string()));
    }
}
