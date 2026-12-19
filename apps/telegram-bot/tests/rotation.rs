//! Device key rotation in the bot (ADR 0019): the command, the result, the email copy and replay.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::OWNER;
use devicemesh_bot::registry::Outcome;
use devicemesh_bot::telegram::Update;
use devicemesh_bot::*;
use devicemesh_protocol::*;
use std::sync::atomic::{AtomicU32, Ordering};

const NOW: u64 = 1_800_000_000_000;

fn update(id: i64, message: serde_json::Value) -> Update {
    let mut m = serde_json::json!({
        "message_id": 1,
        "from": { "id": OWNER },
        "chat": { "id": OWNER, "type": "private" },
    });
    m.as_object_mut()
        .unwrap()
        .extend(message.as_object().unwrap().clone());
    serde_json::from_value(serde_json::json!({ "update_id": id, "message": m })).unwrap()
}

struct T {
    paths: Paths,
    bot: Bot,
    n: i64,
}

impl T {
    /// An installed bot with a bound owner and one approved device, OFFICE-PC.
    fn new() -> (Self, DeviceId, SigningKey) {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "dm-rotate-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::new(dir);
        let out = init(
            &paths,
            InitInput {
                bot_username: "devicemesh_test_bot",
                mail_address: "owner@example.com",
                bot_token: "123:token".into(),
                mail_password: "app-password".into(),
                now_ms: NOW,
            },
        )
        .unwrap();
        let token = out.start_link.rsplit_once("?start=").unwrap().1.to_owned();
        let bot = Bot::open(&paths).unwrap();
        let mut t = Self { paths, bot, n: 0 };
        t.say(&format!("/start {token}"));
        let reply = t.say("/pair");
        let word = reply.split_whitespace().find(|w| w.starts_with("dm1-"));
        let code = PairingCode::decode(word.unwrap()).unwrap();
        let key = generate_signing_key().unwrap();
        let id = DeviceId::new();
        let req = PairRequest {
            pairing_id: code.pairing_id,
            owner_id: code.owner_id,
            device_id: id,
            device_public_key: key_to_text(&key.verifying_key()),
            alias: "OFFICE-PC".into(),
            os: "linux".into(),
            os_version: String::new(),
            agent_version: "0.1.0".into(),
            addresses: Addresses {
                local: vec![std::net::Ipv4Addr::LOCALHOST.into()],
                port: Some(47100),
                ..Addresses::default()
            },
            created_at: NOW,
            mac: pair_mac(&code, id, &key.verifying_key()),
        };
        let env = Envelope::seal(Kind::Pair, &req, &key).unwrap();
        t.bot.accept_pair(&env, NOW + 1).unwrap().unwrap();
        t.say(&format!("/approve {id}"));
        (t, id, key)
    }

    fn handle(&mut self, message: serde_json::Value) -> Option<String> {
        self.n += 1;
        let u = update(self.n, message);
        self.bot.handle(&u, NOW).unwrap().map(|r| r.1)
    }

    fn say(&mut self, text: &str) -> String {
        self.handle(serde_json::json!({ "text": text })).unwrap()
    }

    /// `/rotatekey`, then its confirm: the journaled dial.
    fn rotate(&mut self, id: DeviceId) -> Dial {
        let ask = self.say("/rotatekey office-pc");
        assert!(ask.starts_with("Give OFFICE-PC a new device key?"), "{ask}");
        assert!(
            self.handle(serde_json::json!({ "text": format!("/rotatekey {id} confirm") }))
                .is_none()
        );
        let mut dials = self.bot.take_dials();
        assert_eq!(dials.len(), 1);
        let d = dials.remove(0);
        assert_eq!((d.target.device_id, d.op), (id, Op::RotateKey));
        d
    }

    fn key_of(&self, id: DeviceId) -> String {
        self.bot.state.registry.get(id).unwrap().public_key.clone()
    }
}

fn answer(result: OpResult) -> Result<dial::Answer, dial::DialError> {
    Ok(dial::Answer {
        result,
        unacked: Vec::new(),
        seq: 0,
        agent_version: String::new(),
        display: None,
        relay_url: None,
        path: dial::Path::Unknown,
        rtt_ms: 0,
    })
}

fn rotated(d: &Dial, old: &SigningKey, new: &SigningKey, seq: u64) -> OpResult {
    let rotation = KeyRotation::new(d.target.device_id, d.command_id, &old.verifying_key(), new);
    OpResult {
        command_id: d.command_id,
        device_id: d.target.device_id,
        op: Op::RotateKey,
        seq,
        state: OpState::KeyRotated { rotation },
        at: NOW,
    }
}

fn event(
    key: &SigningKey,
    owner: OwnerId,
    device: DeviceId,
    seq: u64,
    data: EventData,
) -> Envelope {
    let ev = Event {
        owner_id: owner,
        device_id: device,
        event_id: EventId::new(),
        seq,
        boot_id: "boot".into(),
        created_at: NOW,
        agent_version: "0.1.0".into(),
        data,
    };
    Envelope::seal(Kind::Event, &ev, key).unwrap()
}

fn ip(seq: u64) -> EventData {
    EventData::IpChanged {
        addresses: Addresses {
            discovered_at: seq,
            ..Addresses::default()
        },
    }
}

#[test]
fn a_verified_rotation_result_changes_the_key_and_the_old_key_signs_only_older_events() {
    let (mut t, id, old) = T::new();
    let owner = t.bot.owner_id;
    let d = t.rotate(id);
    let new = generate_signing_key().unwrap();
    let result = rotated(&d, &old, &new, 100);
    let reply = t.bot.finish_dial(&d, answer(result.clone()), NOW).unwrap();
    let fp = fingerprint(&new.verifying_key());
    assert!(reply.starts_with("OFFICE-PC has a new key."), "{reply}");
    assert!(reply.contains(&fp), "{reply}");
    assert_eq!(t.key_of(id), key_to_text(&new.verifying_key()));

    // The mailed copy of the same rotation changes nothing and says nothing.
    let OpState::KeyRotated { rotation } = result.state else {
        panic!()
    };
    let reg = &mut t.bot.state.registry;
    let copy = event(&old, owner, id, 99, EventData::KeyRotated { rotation });
    assert_eq!(reg.accept_event(&copy), Outcome::Duplicate);
    // An older event signed by the old key still counts; a newer one is a security note.
    let late = reg.accept_event(&event(&old, owner, id, 98, ip(98)));
    assert!(matches!(late, Outcome::Applied { .. }), "{late:?}");
    let forged = reg.accept_event(&event(&old, owner, id, 101, ip(101)));
    assert!(matches!(forged, Outcome::Security { .. }), "{forged:?}");
    let fresh = reg.accept_event(&event(&new, owner, id, 102, ip(102)));
    assert!(matches!(fresh, Outcome::Applied { .. }), "{fresh:?}");

    // The journal holds the change: lost state files still give the new key.
    drop(t.bot);
    std::fs::remove_file(t.paths.state()).unwrap();
    let _ = std::fs::remove_file(t.paths.state().with_extension("json.bak"));
    let bot = Bot::open(&t.paths).unwrap();
    assert_eq!(
        bot.state.registry.get(id).unwrap().public_key,
        key_to_text(&new.verifying_key())
    );
}

#[test]
fn a_lost_result_leaves_the_key_and_the_email_brings_the_change_after_a_bot_restart() {
    let (mut t, id, old) = T::new();
    let owner = t.bot.owner_id;
    let d = t.rotate(id);
    let lost = dial::DialError::NoResult("result: connection lost".into());
    let reply = t.bot.finish_dial(&d, Err(lost), NOW).unwrap();
    assert!(reply.contains("its email brings the new key"), "{reply}");
    assert_eq!(t.key_of(id), key_to_text(&old.verifying_key()));

    drop(t.bot);
    t.bot = Bot::open(&t.paths).unwrap();
    let new = generate_signing_key().unwrap();
    let rotation = KeyRotation::new(id, d.command_id, &old.verifying_key(), &new);
    let env = event(&old, owner, id, 50, EventData::KeyRotated { rotation });
    let Outcome::KeyRotated {
        device,
        rotation,
        seq,
    } = t.bot.state.registry.accept_event(&env)
    else {
        panic!()
    };
    let note = t.bot.key_rotated(device, &rotation, seq, NOW).unwrap();
    assert!(note.unwrap().starts_with("OFFICE-PC has a new key."));
    assert_eq!(t.key_of(id), key_to_text(&new.verifying_key()));
    // Applied once: the same message again gives nothing.
    assert_eq!(
        t.bot.key_rotated(device, &rotation, seq, NOW).unwrap(),
        None
    );
}

#[test]
fn a_rotation_the_bot_did_not_ask_for_or_with_a_bad_proof_changes_nothing() {
    let (mut t, id, old) = T::new();
    let new = generate_signing_key().unwrap();
    let unasked = KeyRotation::new(id, CommandId::new(), &old.verifying_key(), &new);
    let note = t.bot.key_rotated(id, &unasked, 5, NOW).unwrap().unwrap();
    assert!(note.contains("this bot did not ask for one"), "{note}");
    assert_eq!(t.key_of(id), key_to_text(&old.verifying_key()));

    // The journaled command, with a new key that did not sign the proof.
    let d = t.rotate(id);
    let mut result = rotated(&d, &old, &new, 7);
    if let OpState::KeyRotated { rotation } = &mut result.state {
        rotation.new_key = key_to_text(&generate_signing_key().unwrap().verifying_key());
    }
    let reply = t.bot.finish_dial(&d, answer(result), NOW).unwrap();
    assert!(reply.contains("does not verify"), "{reply}");
    assert_eq!(t.key_of(id), key_to_text(&old.verifying_key()));
}

#[test]
fn the_mini_app_asks_in_the_page_and_the_bot_dials_at_once() {
    let (mut t, id, _) = T::new();
    let data = format!(r#"{{"v":2,"op":"rotatekey","dev":"{id}"}}"#);
    assert_eq!(
        AppAction::parse(&data),
        Some(AppAction::Run(Op::RotateKey, id))
    );
    let sent =
        t.handle(serde_json::json!({ "web_app_data": { "data": data, "button_text": "Open" } }));
    assert!(sent.is_none());
    let dials = t.bot.take_dials();
    assert_eq!(dials.len(), 1);
    assert_eq!(dials[0].op, Op::RotateKey);
}
