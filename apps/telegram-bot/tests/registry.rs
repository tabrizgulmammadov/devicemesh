#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_bot::registry::*;
use devicemesh_protocol::*;

const NOW: u64 = 1_800_000_000_000;

struct Dev {
    id: DeviceId,
    key: SigningKey,
}

fn device(reg: &mut Registry, alias: &str, approve: bool) -> Dev {
    let key = generate_signing_key().unwrap();
    let id = DeviceId::new();
    let req = PairRequest {
        pairing_id: PairingId::new(),
        owner_id: reg.owner_id.unwrap(),
        device_id: id,
        device_public_key: key_to_text(&key.verifying_key()),
        alias: alias.into(),
        os: "linux".into(),
        os_version: "".into(),
        agent_version: "0.1.0".into(),
        addresses: Addresses::default(),
        created_at: NOW,
        mac: String::new(),
    };
    reg.add_pending(&req).unwrap();
    if approve {
        reg.approve(id, NOW).unwrap();
    }
    Dev { id, key }
}

fn signed(reg: &Registry, dev: &Dev, names: DeviceId, seq: u64, data: EventData) -> Envelope {
    let ev = Event {
        owner_id: reg.owner_id.unwrap(),
        device_id: names,
        event_id: EventId::new(),
        seq,
        boot_id: "b".into(),
        created_at: seq,
        agent_version: "0.1.0".into(),
        data,
    };
    Envelope::seal(Kind::Event, &ev, &dev.key).unwrap()
}

fn public(ip: &str) -> Addresses {
    Addresses {
        public_ipv4: Some(ip.parse().unwrap()),
        ..Default::default()
    }
}

fn ip_event(reg: &Registry, dev: &Dev, names: DeviceId, seq: u64, ip: &str) -> Envelope {
    signed(
        reg,
        dev,
        names,
        seq,
        EventData::IpChanged {
            addresses: public(ip),
        },
    )
}

fn ip_of(reg: &Registry, id: DeviceId) -> Option<String> {
    reg.get(id)?
        .addresses
        .as_ref()?
        .value
        .public_ipv4
        .map(|ip| ip.to_string())
}

#[test]
fn three_devices_each_get_only_their_own_events() {
    let mut reg = Registry::new(OwnerId::new());
    let devs: Vec<Dev> = ["OFFICE-PC", "HOME-PC", "LAPTOP"]
        .iter()
        .map(|a| device(&mut reg, a, true))
        .collect();
    for (i, d) in devs.iter().enumerate() {
        let env = ip_event(&reg, d, d.id, NOW + 1, &format!("198.51.100.{}", i + 1));
        assert_eq!(
            reg.accept_event(&env),
            Outcome::Applied {
                device: d.id,
                changed: true,
                results: Vec::new()
            }
        );
    }
    for (i, d) in devs.iter().enumerate() {
        assert_eq!(ip_of(&reg, d.id).unwrap(), format!("198.51.100.{}", i + 1));
    }
}

#[test]
fn duplicate_event_changes_nothing() {
    let mut reg = Registry::new(OwnerId::new());
    let d = device(&mut reg, "A", true);
    let env = ip_event(&reg, &d, d.id, NOW + 1, "198.51.100.1");
    assert!(matches!(reg.accept_event(&env), Outcome::Applied { .. }));
    assert_eq!(reg.accept_event(&env), Outcome::Duplicate);
}

#[test]
fn older_ip_event_arriving_late_does_not_overwrite_newer_ip() {
    let mut reg = Registry::new(OwnerId::new());
    let d = device(&mut reg, "A", true);
    let newer = ip_event(&reg, &d, d.id, NOW + 20, "198.51.100.20");
    let older = ip_event(&reg, &d, d.id, NOW + 10, "198.51.100.10");
    reg.accept_event(&newer);
    assert_eq!(
        reg.accept_event(&older),
        Outcome::Applied {
            device: d.id,
            changed: false,
            results: Vec::new()
        }
    );
    assert_eq!(ip_of(&reg, d.id).unwrap(), "198.51.100.20");
}

#[test]
fn events_in_reverse_order_are_all_applied_and_each_field_keeps_its_newest_value() {
    let mut reg = Registry::new(OwnerId::new());
    let d = device(&mut reg, "A", true);
    let vpn = vec!["100.64.0.7".parse().unwrap()];
    let boot = signed(
        &reg,
        &d,
        d.id,
        NOW + 10,
        EventData::Boot {
            boot_time: NOW + 5,
            addresses: public("198.51.100.10"),
            recovered: Vec::new(),
        },
    );
    let ip = ip_event(&reg, &d, d.id, NOW + 20, "198.51.100.20");
    let vpn_changed = signed(
        &reg,
        &d,
        d.id,
        NOW + 30,
        EventData::VpnChanged { vpn: vpn.clone() },
    );
    let changed: Vec<bool> = [&vpn_changed, &ip, &boot]
        .into_iter()
        .map(|env| match reg.accept_event(env) {
            Outcome::Applied { changed, .. } => changed,
            other => panic!("not applied: {other:?}"),
        })
        .collect();
    // The late boot still sets its own field, which no newer event set.
    assert_eq!(changed, [true, true, true]);
    let rec = reg.get(d.id).unwrap();
    assert_eq!(ip_of(&reg, d.id).unwrap(), "198.51.100.20");
    assert_eq!(rec.vpn.as_ref().unwrap().value, vpn);
    assert_eq!(rec.last_boot_at.as_ref().unwrap().value, NOW + 5);
    assert_eq!(rec.last_seen_at, NOW + 30);
}

#[test]
fn device_signing_an_event_for_another_device_is_a_security_event() {
    let mut reg = Registry::new(OwnerId::new());
    let a = device(&mut reg, "A", true);
    let b = device(&mut reg, "B", true);
    let forged = ip_event(&reg, &a, b.id, NOW + 1, "203.0.113.66");
    assert!(
        matches!(reg.accept_event(&forged), Outcome::Security { device, .. } if device == a.id)
    );
    assert_eq!(ip_of(&reg, b.id), None);
}

#[test]
fn revoking_one_device_leaves_the_others_working() {
    let mut reg = Registry::new(OwnerId::new());
    let a = device(&mut reg, "A", true);
    let b = device(&mut reg, "B", true);
    reg.revoke(a.id).unwrap();
    let ea = ip_event(&reg, &a, a.id, NOW + 1, "198.51.100.1");
    let eb = ip_event(&reg, &b, b.id, NOW + 1, "198.51.100.2");
    assert!(matches!(reg.accept_event(&ea), Outcome::Security { .. }));
    assert_eq!(
        reg.accept_event(&eb),
        Outcome::Applied {
            device: b.id,
            changed: true,
            results: Vec::new()
        }
    );
    assert!(reg.resolve("A").is_empty());
}

#[test]
fn events_of_a_pending_device_wait_for_approval_and_apply_in_seq_order() {
    let mut reg = Registry::new(OwnerId::new());
    let d = device(&mut reg, "A", false);
    let newer = ip_event(&reg, &d, d.id, NOW + 20, "198.51.100.20");
    let older = ip_event(&reg, &d, d.id, NOW + 10, "198.51.100.10");
    assert_eq!(reg.accept_event(&newer), Outcome::Held);
    assert_eq!(reg.accept_event(&older), Outcome::Held);
    assert_eq!(ip_of(&reg, d.id), None);
    let outcomes = reg.approve(d.id, NOW + 30).unwrap();
    assert_eq!(outcomes.len(), 2);
    assert_eq!(ip_of(&reg, d.id).unwrap(), "198.51.100.20");
    assert_eq!(reg.get(d.id).unwrap().registered_at, Some(NOW + 30));
}

#[test]
fn a_pending_device_holds_at_most_the_limit_without_duplicates_and_keeps_the_newest() {
    let mut reg = Registry::new(OwnerId::new());
    let d = device(&mut reg, "A", false);
    let first = ip_event(&reg, &d, d.id, NOW + 1, "198.51.100.1");
    assert_eq!(reg.accept_event(&first), Outcome::Held);
    assert_eq!(reg.accept_event(&first), Outcome::Held);
    let last = HELD_LIMIT as u64 + 5;
    for seq in 2..=last {
        let env = ip_event(&reg, &d, d.id, NOW + seq, &format!("198.51.100.{seq}"));
        assert_eq!(reg.accept_event(&env), Outcome::Held);
    }
    let outcomes = reg.approve(d.id, NOW + 1000).unwrap();
    assert_eq!(outcomes.len(), HELD_LIMIT);
    assert_eq!(ip_of(&reg, d.id).unwrap(), format!("198.51.100.{last}"));
}

#[test]
fn unknown_signer_and_other_owner_are_quarantined() {
    let mut reg = Registry::new(OwnerId::new());
    let stranger = Dev {
        id: DeviceId::new(),
        key: generate_signing_key().unwrap(),
    };
    let env = ip_event(&reg, &stranger, stranger.id, NOW, "203.0.113.1");
    assert!(matches!(reg.accept_event(&env), Outcome::Quarantined(_)));

    let mut other = Registry::new(OwnerId::new());
    let d = device(&mut reg, "A", true);
    let env = ip_event(&other, &d, d.id, NOW + 1, "203.0.113.2");
    assert!(matches!(reg.accept_event(&env), Outcome::Quarantined(_)));
    assert!(matches!(other.accept_event(&env), Outcome::Quarantined(_)));
}

#[test]
fn duplicate_aliases_resolve_to_several_devices() {
    let mut reg = Registry::new(OwnerId::new());
    let a = device(&mut reg, "LAPTOP", true);
    let b = device(&mut reg, "laptop", true);
    let mut ids = reg.resolve("Laptop");
    ids.sort();
    let mut want = vec![a.id, b.id];
    want.sort();
    assert_eq!(ids, want);
    let prefix = &a.id.to_string()[..8];
    assert_eq!(reg.resolve(prefix), vec![a.id]);
}

#[test]
fn second_pairing_with_the_same_key_is_refused() {
    let mut reg = Registry::new(OwnerId::new());
    let d = device(&mut reg, "A", true);
    let req = PairRequest {
        pairing_id: PairingId::new(),
        owner_id: reg.owner_id.unwrap(),
        device_id: DeviceId::new(),
        device_public_key: key_to_text(&d.key.verifying_key()),
        alias: "copy".into(),
        os: "".into(),
        os_version: "".into(),
        agent_version: "".into(),
        addresses: Addresses::default(),
        created_at: NOW,
        mac: String::new(),
    };
    assert!(reg.add_pending(&req).is_err());
}

#[test]
fn security_event_of_a_device_is_a_note_that_names_only_a_known_kind() {
    let mut reg = Registry::new(OwnerId::new());
    let d = device(&mut reg, "A", true);
    let security = |kind: &str, count| EventData::Security {
        kind: kind.into(),
        count,
    };
    let reset = signed(&reg, &d, d.id, NOW + 1, security(SECURITY_STATE_RESET, 1));
    assert_eq!(
        reg.accept_event(&reset),
        Outcome::Security {
            device: d.id,
            reason: "the device reports its state files were damaged, so it started with an \
                     empty state (same Device ID and key); count 1"
                .into()
        }
    );
    assert_eq!(reg.accept_event(&reset), Outcome::Duplicate);

    let other = signed(&reg, &d, d.id, NOW + 2, security("<b>pay here</b>", 2));
    let Outcome::Security { reason, .. } = reg.accept_event(&other) else {
        panic!("not a security note");
    };
    assert_eq!(
        reason,
        "the device reports a security event of a kind this bot does not know; count 2"
    );
}

fn version_of(reg: &Registry, id: DeviceId) -> Option<String> {
    Some(reg.get(id)?.agent_version.as_ref()?.value.clone())
}

#[test]
fn hello_with_a_lower_seq_than_an_applied_email_does_not_overwrite_newer_fields() {
    let mut reg = Registry::new(OwnerId::new());
    let a = device(&mut reg, "A", true);
    let ev = Event {
        owner_id: reg.owner_id.unwrap(),
        device_id: a.id,
        event_id: EventId::new(),
        seq: NOW + 10,
        boot_id: "b".into(),
        created_at: NOW + 10,
        agent_version: "0.3.0".into(),
        data: EventData::IpChanged {
            addresses: public("1.1.1.1"),
        },
    };
    let env = Envelope::seal(Kind::Event, &ev, &a.key).unwrap();
    assert!(matches!(
        reg.accept_event(&env),
        Outcome::Applied { changed: true, .. }
    ));

    // A live Hello sent before that email: the email value stays.
    assert!(!reg.accept_hello(a.id, NOW + 5, "0.2.0"));
    assert_eq!(version_of(&reg, a.id).as_deref(), Some("0.3.0"));
    // A newer Hello wins.
    assert!(reg.accept_hello(a.id, NOW + 20, "0.4.0"));
    assert_eq!(version_of(&reg, a.id).as_deref(), Some("0.4.0"));
    // An email that was delayed past that Hello changes no field the Hello set.
    reg.accept_event(&ip_event(&reg, &a, a.id, NOW + 15, "2.2.2.2"));
    assert_eq!(version_of(&reg, a.id).as_deref(), Some("0.4.0"));
    assert_eq!(ip_of(&reg, a.id).as_deref(), Some("2.2.2.2"));

    // Only an authorized device: a pending or revoked one keeps its record.
    let p = device(&mut reg, "P", false);
    assert!(!reg.accept_hello(p.id, NOW + 30, "9.9.9"));
    assert_eq!(version_of(&reg, p.id).as_deref(), Some("0.1.0"));
    reg.revoke(a.id).unwrap();
    assert!(!reg.accept_hello(a.id, NOW + 40, "9.9.9"));
    assert_eq!(version_of(&reg, a.id).as_deref(), Some("0.4.0"));
}

#[test]
fn the_display_report_is_kept_per_device_newest_hello_first() {
    let mut reg = Registry::new(OwnerId::new());
    let a = device(&mut reg, "A", true);
    let p = device(&mut reg, "P", false);
    let headless = DisplayInfo::new(false, vec![], Some(0), Some(0));
    assert!(reg.get(a.id).unwrap().display.is_none());
    assert!(reg.accept_display(a.id, 10, headless.clone(), NOW));
    let seen = reg.get(a.id).unwrap().display.clone().unwrap();
    assert_eq!((seen.info, seen.seq, seen.at), (headless.clone(), 10, NOW));
    // The same or an older Hello changes nothing; a newer one wins.
    let on = DisplayInfo::new(true, vec![], None, None);
    assert!(!reg.accept_display(a.id, 10, on.clone(), NOW + 1));
    assert!(!reg.accept_display(a.id, 9, on.clone(), NOW + 1));
    assert!(reg.accept_display(a.id, 11, on.clone(), NOW + 2));
    assert_eq!(reg.get(a.id).unwrap().display.as_ref().unwrap().info, on);
    // Only an authorized device.
    assert!(!reg.accept_display(p.id, 50, on.clone(), NOW));
    assert!(reg.get(p.id).unwrap().display.is_none());
    assert!(!reg.accept_display(DeviceId::new(), 50, on, NOW));
}

#[test]
fn a_registry_file_of_an_older_bot_loads_and_an_unknown_display_round_trips() {
    let mut reg = Registry::new(OwnerId::new());
    let a = device(&mut reg, "A", true);
    let mut json = serde_json::to_value(&reg).unwrap();
    let rec = &mut json["devices"][a.id.to_string()];
    // A record without the display field is what an older bot wrote.
    assert!(rec.get("display").is_none(), "{rec}");
    let old: Registry = serde_json::from_value(json.clone()).unwrap();
    assert!(old.get(a.id).unwrap().display.is_none());

    reg.accept_display(
        a.id,
        3,
        DisplayInfo::new(
            true,
            vec![DisplaySession {
                kind: DisplayKind::Wayland,
                monitors: 0,
                largest: None,
            }],
            Some(1),
            Some(2),
        ),
        NOW,
    );
    let text = serde_json::to_string(&reg).unwrap();
    let back: Registry = serde_json::from_str(&text).unwrap();
    assert_eq!(
        back.get(a.id).unwrap().display,
        reg.get(a.id).unwrap().display
    );
    // A kind from a newer agent loads as unknown instead of failing the whole file.
    let newer = text.replace("\"wayland\"", "\"mir\"");
    let back: Registry = serde_json::from_str(&newer).unwrap();
    assert_eq!(
        back.get(a.id)
            .unwrap()
            .display
            .as_ref()
            .unwrap()
            .info
            .sessions[0]
            .kind,
        DisplayKind::Unknown
    );
}
