#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_bot::mail::*;
use devicemesh_bot::registry::{Outcome, Registry};
use devicemesh_bot::{Paths, STATE_SCHEMA_VERSION, State};
use devicemesh_protocol::*;
use std::sync::atomic::{AtomicU32, Ordering};

const NOW: u64 = 1_800_000_000_000;

fn temp_paths() -> Paths {
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "dm-botmail-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Paths::new(dir)
}

/// A registry with one authorized device.
fn registry() -> (Registry, DeviceId, SigningKey) {
    let mut reg = Registry::new(OwnerId::new());
    let key = generate_signing_key().unwrap();
    let id = DeviceId::new();
    reg.add_pending(&PairRequest {
        pairing_id: PairingId::new(),
        owner_id: reg.owner_id.unwrap(),
        device_id: id,
        device_public_key: key_to_text(&key.verifying_key()),
        alias: "OFFICE-PC".into(),
        os: "windows".into(),
        os_version: String::new(),
        agent_version: "0.1.0".into(),
        addresses: Addresses::default(),
        created_at: NOW,
        mac: String::new(),
    })
    .unwrap();
    reg.approve(id, NOW).unwrap();
    (reg, id, key)
}

fn event(reg: &Registry, id: DeviceId, key: &SigningKey) -> Envelope {
    let ev = Event {
        owner_id: reg.owner_id.unwrap(),
        device_id: id,
        event_id: EventId::new(),
        seq: NOW + 1,
        boot_id: "b".into(),
        created_at: NOW + 1,
        agent_version: "0.1.0".into(),
        data: EventData::IpChanged {
            addresses: Addresses::default(),
        },
    };
    Envelope::seal(Kind::Event, &ev, key).unwrap()
}

/// A raw message in the agent's format (docs/EMAIL_INTEGRATION.md).
fn mail(header_device: DeviceId, env: &Envelope) -> Vec<u8> {
    format!(
        "From: owner@example.com\r\nSubject: [DeviceMesh][{header_device}][IP_CHANGED] OFFICE-PC\r\n\
         X-DeviceMesh-Device-ID: {header_device}\r\nContent-Type: text/plain\r\n\r\n{}",
        env.to_armor()
    )
    .into_bytes()
}

#[test]
fn signed_event_from_an_authorized_device_is_applied_once() {
    let (mut reg, id, key) = registry();
    let raw = mail(id, &event(&reg, id, &key));
    assert_eq!(
        apply(&mut reg, &raw),
        MailOutcome::Event(Outcome::Applied {
            device: id,
            changed: true,
            results: Vec::new()
        })
    );
    // The same mail read again after a crash or a UIDVALIDITY change.
    assert_eq!(
        apply(&mut reg, &raw),
        MailOutcome::Event(Outcome::Duplicate)
    );
}

#[test]
fn header_that_names_another_device_is_a_security_note() {
    let (mut reg, id, key) = registry();
    let raw = mail(DeviceId::new(), &event(&reg, id, &key));
    assert!(matches!(
        apply(&mut reg, &raw),
        MailOutcome::Event(Outcome::Security { device, .. }) if device == id
    ));
}

#[test]
fn unknown_signer_is_quarantined() {
    let (mut reg, _, _) = registry();
    let stranger = generate_signing_key().unwrap();
    let id = DeviceId::new();
    let raw = mail(id, &event(&reg, id, &stranger));
    assert!(matches!(
        apply(&mut reg, &raw),
        MailOutcome::Event(Outcome::Quarantined(_))
    ));
}

#[test]
fn mail_without_a_valid_envelope_is_rejected() {
    let (mut reg, id, key) = registry();
    for raw in [
        b"Subject: [DeviceMesh] hello\r\n\r\nno envelope here".to_vec(),
        format!("Subject: x\r\n\r\n{ARMOR_BEGIN}\r\n!!!\r\n{ARMOR_END}\r\n").into_bytes(),
        // Cut off by the partial fetch limit: no end marker.
        mail(id, &event(&reg, id, &key))[..200].to_vec(),
        vec![0xff, 0xfe, 0x00],
    ] {
        assert!(matches!(apply(&mut reg, &raw), MailOutcome::Rejected(_)));
    }
}

#[test]
fn pairing_request_is_passed_on_unverified() {
    let (mut reg, _, _) = registry();
    let key = generate_signing_key().unwrap();
    let id = DeviceId::new();
    let env = Envelope::seal(
        Kind::Pair,
        &PairRequest {
            pairing_id: PairingId::new(),
            owner_id: reg.owner_id.unwrap(),
            device_id: id,
            device_public_key: key_to_text(&key.verifying_key()),
            alias: "NEW".into(),
            os: "linux".into(),
            os_version: String::new(),
            agent_version: "0.1.0".into(),
            addresses: Addresses::default(),
            created_at: NOW,
            mac: String::new(),
        },
        &key,
    )
    .unwrap();
    assert_eq!(
        apply(&mut reg, &mail(id, &env)),
        MailOutcome::Pair(Box::new(env))
    );
    assert!(reg.get(id).is_none());
}

#[test]
fn next_uids_skips_read_mail_and_resets_on_new_uidvalidity() {
    let pos = Some(MailPos {
        uid_validity: 7,
        last_uid: 10,
    });
    // `UID 11:*` returns 10 when nothing is newer.
    assert!(next_uids(pos, 7, [10]).is_empty());
    assert_eq!(next_uids(pos, 7, [13, 9, 11]), vec![11, 13]);
    assert_eq!(next_uids(pos, 8, [3, 1]), vec![1, 3]);
    assert_eq!(next_uids(None, 7, 1..=1000).len(), MAX_BATCH);
}

#[test]
fn batch_position_is_the_last_uid() {
    let batch = Batch {
        uid_validity: 7,
        messages: vec![(4, vec![]), (9, vec![])],
    };
    assert_eq!(
        batch.position(),
        Some(MailPos {
            uid_validity: 7,
            last_uid: 9
        })
    );
    assert_eq!(
        Batch {
            uid_validity: 7,
            messages: vec![]
        }
        .position(),
        None
    );
}

#[test]
fn state_keeps_registry_and_position_together() {
    let paths = temp_paths();
    let (reg, id, key) = registry();
    let owner = reg.owner_id.unwrap();
    let mut state = State {
        schema_version: STATE_SCHEMA_VERSION,
        mail: Some(MailPos {
            uid_validity: 1,
            last_uid: 5,
        }),
        registry: reg,
    };
    let raw = mail(id, &event(&state.registry, id, &key));
    apply(&mut state.registry, &raw);
    state.save(&paths).unwrap();

    let (mut loaded, rebuilt) = State::load(&paths, owner).unwrap();
    assert!(!rebuilt);
    assert_eq!(loaded.mail, state.mail);
    // The event ID survived the restart, so the same mail is a duplicate.
    assert_eq!(
        apply(&mut loaded.registry, &raw),
        MailOutcome::Event(Outcome::Duplicate)
    );
}

#[test]
fn damaged_state_is_rebuilt_from_the_mailbox() {
    let paths = temp_paths();
    let owner = OwnerId::new();
    std::fs::write(paths.state(), "{").unwrap();
    std::fs::write(paths.dir.join("state.json.bak"), "x").unwrap();
    let (state, rebuilt) = State::load(&paths, owner).unwrap();
    assert!(rebuilt);
    assert_eq!(state.mail, None);
    assert_eq!(state.registry.owner_id, Some(owner));
}

#[test]
fn state_of_a_newer_bot_or_another_owner_stops_the_bot() {
    let paths = temp_paths();
    let owner = OwnerId::new();
    let mut state = State {
        schema_version: STATE_SCHEMA_VERSION + 1,
        mail: None,
        registry: Registry::new(owner),
    };
    state.save(&paths).unwrap();
    assert!(State::load(&paths, owner).is_err());

    state.schema_version = STATE_SCHEMA_VERSION;
    state.save(&paths).unwrap();
    assert!(State::load(&paths, OwnerId::new()).is_err());
}

#[test]
fn forged_signature_with_a_known_signer_is_quarantined() {
    let (mut reg, id, key) = registry();
    let before = serde_json::to_value(reg.get(id)).unwrap();
    let attacker = generate_signing_key().unwrap();
    let mut env = event(&reg, id, &attacker);
    env.signer = key_to_text(&key.verifying_key());
    assert_eq!(env.claimed_signer().unwrap(), key.verifying_key());
    assert!(matches!(
        apply(&mut reg, &mail(id, &env)),
        MailOutcome::Event(Outcome::Quarantined(_))
    ));
    assert_eq!(serde_json::to_value(reg.get(id)).unwrap(), before);
}

#[test]
fn failed_labels_wait_for_the_next_poll_while_the_uids_stay_valid() {
    let (a, b) = (DeviceId::new(), DeviceId::new());
    let mut pending = PendingLabels::default();
    pending.add(7, Labels::from([(a, vec![12, 10])]));
    pending.add(7, Labels::from([(a, vec![11, 12]), (b, vec![13])]));
    assert_eq!(
        pending.labels,
        Labels::from([(a, vec![10, 11, 12]), (b, vec![13])])
    );
    // A new UIDVALIDITY: the old UIDs name other mail now.
    pending.add(8, Labels::from([(b, vec![1])]));
    assert_eq!(pending.uid_validity, 8);
    assert_eq!(pending.labels, Labels::from([(b, vec![1])]));
}
