#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_protocol::*;

const NOW: u64 = 1_800_000_000_000;

fn key() -> SigningKey {
    generate_signing_key().unwrap()
}

fn event(device: DeviceId, owner: OwnerId, seq: u64) -> Event {
    Event {
        owner_id: owner,
        device_id: device,
        event_id: EventId::new(),
        seq,
        boot_id: "boot-1".into(),
        created_at: NOW,
        agent_version: "0.1.0".into(),
        data: EventData::IpChanged {
            addresses: Addresses {
                public_ipv4: Some("203.0.113.7".parse().unwrap()),
                ..Default::default()
            },
        },
    }
}

fn command(target: DeviceId, owner: OwnerId, nonce: &str) -> Command {
    Command {
        command_id: CommandId::new(),
        owner_id: owner,
        target,
        op: Op::Restart,
        issued_at: NOW,
        expires_at: NOW + 60_000,
        session_nonce: nonce.into(),
        values: Vec::new(),
    }
}

#[test]
fn valid_event_round_trips_through_bytes() {
    let k = key();
    let ev = event(DeviceId::new(), OwnerId::new(), 7);
    let env = Envelope::seal(Kind::Event, &ev, &k).unwrap();
    let back = Envelope::from_bytes(&env.to_bytes()).unwrap();
    let opened: Event = back
        .open_from_device(Kind::Event, ev.device_id, &k.verifying_key())
        .unwrap();
    assert_eq!(opened, ev);
    assert_eq!(opened.data.type_name(), "IP_CHANGED");
}

#[test]
fn event_json_has_flat_event_type_and_data() {
    let ev = event(DeviceId::new(), OwnerId::new(), 1);
    let json: serde_json::Value = serde_json::to_value(&ev).unwrap();
    assert_eq!(json["event_type"], "IP_CHANGED");
    assert_eq!(json["data"]["addresses"]["public_ipv4"], "203.0.113.7");
}

#[test]
fn key_from_registry_differs_from_signer() {
    let env = Envelope::seal(
        Kind::Event,
        &event(DeviceId::new(), OwnerId::new(), 1),
        &key(),
    )
    .unwrap();
    let err = env
        .open::<Event>(Kind::Event, &key().verifying_key())
        .unwrap_err();
    assert_eq!(err, Error::SignerMismatch);
}

#[test]
fn signer_field_swapped_to_another_key_fails_signature() {
    let real = key();
    let victim = key();
    let mut env = Envelope::seal(
        Kind::Event,
        &event(DeviceId::new(), OwnerId::new(), 1),
        &real,
    )
    .unwrap();
    env.signer = Envelope::seal(Kind::Event, &1, &victim).unwrap().signer;
    let err = env
        .open::<Event>(Kind::Event, &victim.verifying_key())
        .unwrap_err();
    assert_eq!(err, Error::BadSignature);
}

#[test]
fn device_a_cannot_sign_an_event_that_names_device_b() {
    let a_key = key();
    let (a, b) = (DeviceId::new(), DeviceId::new());
    let env = Envelope::seal(Kind::Event, &event(b, OwnerId::new(), 1), &a_key).unwrap();
    let err = env
        .open_from_device::<Event>(Kind::Event, a, &a_key.verifying_key())
        .unwrap_err();
    assert_eq!(err, Error::DeviceMismatch);
}

#[test]
fn body_changed_by_one_byte_is_rejected() {
    let k = key();
    let mut env =
        Envelope::seal(Kind::Event, &event(DeviceId::new(), OwnerId::new(), 1), &k).unwrap();
    let mut body = env.body.into_bytes();
    body[10] = if body[10] == b'A' { b'B' } else { b'A' };
    env.body = String::from_utf8(body).unwrap();
    let err = env
        .open::<Event>(Kind::Event, &k.verifying_key())
        .unwrap_err();
    assert!(
        matches!(err, Error::BadSignature | Error::Malformed(_)),
        "{err:?}"
    );
}

#[test]
fn signature_for_one_kind_does_not_verify_as_another() {
    let k = key();
    let mut env =
        Envelope::seal(Kind::Result, &event(DeviceId::new(), OwnerId::new(), 1), &k).unwrap();
    env.kind = Kind::Event;
    assert_eq!(
        env.open::<Event>(Kind::Event, &k.verifying_key())
            .unwrap_err(),
        Error::BadSignature
    );
    assert_eq!(
        env.open::<Event>(Kind::Result, &k.verifying_key())
            .unwrap_err(),
        Error::WrongKind
    );
}

#[test]
fn unknown_schema_version_is_rejected() {
    let mut env = Envelope::seal(Kind::Event, &1, &key()).unwrap();
    env.v = 2;
    assert_eq!(
        Envelope::from_bytes(&env.to_bytes()).unwrap_err(),
        Error::UnsupportedVersion(2)
    );
}

#[test]
fn oversized_input_is_rejected_before_parsing() {
    let big = vec![b' '; MAX_ENVELOPE_BYTES + 1];
    assert_eq!(Envelope::from_bytes(&big).unwrap_err(), Error::TooLarge);
}

#[test]
fn unknown_operation_does_not_parse() {
    let k = key();
    let mut cmd = serde_json::to_value(command(DeviceId::new(), OwnerId::new(), "n")).unwrap();
    cmd["op"] = "run_shell".into();
    let env = Envelope::seal(Kind::Command, &cmd, &k).unwrap();
    assert!(matches!(
        env.open::<Command>(Kind::Command, &k.verifying_key()),
        Err(Error::Malformed(_))
    ));
}

#[test]
fn command_checks() {
    let (dev, owner) = (DeviceId::new(), OwnerId::new());
    let cmd = command(dev, owner, "nonce-1");
    assert_eq!(
        check_command(&cmd, dev, owner, "nonce-1", NOW + 1_000),
        Ok(())
    );
    assert_eq!(
        check_command(&cmd, DeviceId::new(), owner, "nonce-1", NOW),
        Err(Reject::WrongTarget)
    );
    assert_eq!(
        check_command(&cmd, dev, OwnerId::new(), "nonce-1", NOW),
        Err(Reject::WrongTarget)
    );
    assert_eq!(
        check_command(&cmd, dev, owner, "nonce-2", NOW),
        Err(Reject::BadNonce)
    );
    assert_eq!(
        check_command(&cmd, dev, owner, "nonce-1", NOW + 60_000 + 30_001),
        Err(Reject::Expired)
    );
    assert_eq!(
        check_command(&cmd, dev, owner, "nonce-1", NOW + 60_000 + 30_000),
        Ok(())
    );
    assert_eq!(
        check_command(&cmd, dev, owner, "nonce-1", NOW - 30_001),
        Err(Reject::ClockSkew)
    );
    let mut long = cmd.clone();
    long.expires_at = NOW + 60_001;
    assert_eq!(
        check_command(&long, dev, owner, "nonce-1", NOW),
        Err(Reject::Malformed)
    );
}

#[test]
fn seq_grows_even_when_state_was_lost() {
    assert_eq!(next_seq(5, 3), 6);
    assert_eq!(next_seq(0, NOW), NOW);
    assert_eq!(next_seq(NOW + 10, NOW), NOW + 11);
    assert_eq!(next_seq(u64::MAX, 0), u64::MAX);
}

fn pairing() -> (PairingCode, SigningKey) {
    let controller = key();
    let code = PairingCode {
        pairing_id: PairingId::new(),
        secret: random_bytes().unwrap(),
        owner_id: OwnerId::new(),
        controller_key: controller.verifying_key(),
        expires_at: NOW + 600_000,
        relay_url: None,
    };
    (code, controller)
}

fn pair_request(code: &PairingCode, device_key: &SigningKey, device: DeviceId) -> PairRequest {
    PairRequest {
        pairing_id: code.pairing_id,
        owner_id: code.owner_id,
        device_id: device,
        device_public_key: Envelope::seal(Kind::Pair, &0, device_key).unwrap().signer,
        alias: "OFFICE-PC".into(),
        os: "windows".into(),
        os_version: "11".into(),
        agent_version: "0.1.0".into(),
        addresses: Addresses::default(),
        created_at: NOW,
        mac: pair_mac(code, device, &device_key.verifying_key()),
    }
}

#[test]
fn pairing_code_round_trips_and_rejects_garbage() {
    let (code, _) = pairing();
    let text = code.encode();
    assert!(text.starts_with("dm1-"));
    assert_eq!(PairingCode::decode(&format!("  {text}\n")).unwrap(), code);
    assert!(PairingCode::decode("dm1-abc").is_err());
    assert!(PairingCode::decode(&text[4..]).is_err());
}

#[test]
fn valid_pair_request_is_accepted() {
    let (code, _) = pairing();
    let dk = key();
    let dev = DeviceId::new();
    let env = Envelope::seal(Kind::Pair, &pair_request(&code, &dk, dev), &dk).unwrap();
    let req = code.verify_request(&env, NOW).unwrap();
    assert_eq!(req.device_id, dev);
}

#[test]
fn pair_request_with_wrong_secret_is_rejected() {
    let (code, _) = pairing();
    let (other, _) = pairing();
    let dk = key();
    let mut req = pair_request(&code, &dk, DeviceId::new());
    req.mac = pair_mac(
        &PairingCode {
            secret: other.secret,
            ..code.clone()
        },
        req.device_id,
        &dk.verifying_key(),
    );
    let env = Envelope::seal(Kind::Pair, &req, &dk).unwrap();
    assert_eq!(code.verify_request(&env, NOW).unwrap_err(), Error::BadMac);
}

#[test]
fn pair_request_for_another_device_id_is_rejected() {
    let (code, _) = pairing();
    let dk = key();
    let mut req = pair_request(&code, &dk, DeviceId::new());
    req.device_id = DeviceId::new();
    let env = Envelope::seal(Kind::Pair, &req, &dk).unwrap();
    assert_eq!(code.verify_request(&env, NOW).unwrap_err(), Error::BadMac);
}

#[test]
fn expired_pairing_code_is_rejected() {
    let (code, _) = pairing();
    let dk = key();
    let env = Envelope::seal(Kind::Pair, &pair_request(&code, &dk, DeviceId::new()), &dk).unwrap();
    assert_eq!(
        code.verify_request(&env, code.expires_at + 1).unwrap_err(),
        Error::PairingExpired
    );
    let guessed = PairingCode {
        secret: [7; 32],
        ..code.clone()
    };
    let forged = Envelope::seal(
        Kind::Pair,
        &pair_request(&guessed, &dk, DeviceId::new()),
        &dk,
    )
    .unwrap();
    assert_eq!(
        code.verify_request(&forged, code.expires_at + 1)
            .unwrap_err(),
        Error::BadMac
    );
}

#[test]
fn pair_request_signed_by_a_key_other_than_the_one_inside_is_rejected() {
    let (code, _) = pairing();
    let dk = key();
    let attacker = key();
    let env = Envelope::seal(
        Kind::Pair,
        &pair_request(&code, &dk, DeviceId::new()),
        &attacker,
    )
    .unwrap();
    assert_eq!(
        code.verify_request(&env, NOW).unwrap_err(),
        Error::SignerMismatch
    );
}

#[test]
fn result_state_serializes_flat() {
    let r = OpResult {
        command_id: CommandId::new(),
        device_id: DeviceId::new(),
        op: Op::Shutdown,
        seq: 9,
        state: OpState::Rejected {
            reason: Reject::Expired,
        },
        at: NOW,
        run_id: None,
        output_cut: None,
    };
    let json = serde_json::to_value(&r).unwrap();
    assert_eq!(json["state"], "rejected");
    assert_eq!(json["reason"], "expired");
    assert_eq!(serde_json::from_value::<OpResult>(json).unwrap(), r);
    assert!(r.state.is_final() && !OpState::Executing.is_final());
}

#[test]
fn fingerprint_is_stable_short_and_key_specific() {
    let k = SigningKey::from_bytes(&[7u8; 32]);
    let fp = fingerprint(&k.verifying_key());
    assert_eq!(fp.len(), 19);
    assert_eq!(fp.matches('-').count(), 3);
    assert_eq!(fp, fingerprint(&k.verifying_key()));
    assert_ne!(fp, fingerprint(&key().verifying_key()));
}

#[test]
fn keys_round_trip_through_text() {
    let k = key();
    let pk = key_from_text(&key_to_text(&k.verifying_key())).unwrap();
    assert_eq!(pk, k.verifying_key());
    let sk = secret_key_from_text(&secret_key_to_text(&k)).unwrap();
    assert_eq!(sk.verifying_key(), k.verifying_key());
    assert!(key_from_text("short").is_err());
}

#[test]
fn key_rotation_proof_needs_the_new_key_and_names_device_old_key_and_command() {
    let (old, new) = (
        generate_signing_key().unwrap(),
        generate_signing_key().unwrap(),
    );
    let (device, command) = (DeviceId::new(), CommandId::new());
    let r = KeyRotation::new(device, command, &old.verifying_key(), &new);
    assert_eq!(
        r.verify(device, &old.verifying_key()).unwrap(),
        new.verifying_key()
    );
    // Another device, another old key, or a changed field fails.
    assert_eq!(
        r.verify(DeviceId::new(), &old.verifying_key()),
        Err(Error::DeviceMismatch)
    );
    let stranger = generate_signing_key().unwrap();
    assert_eq!(
        r.verify(device, &stranger.verifying_key()),
        Err(Error::SignerMismatch)
    );
    let other_command = KeyRotation {
        command_id: CommandId::new(),
        ..r.clone()
    };
    assert_eq!(
        other_command.verify(device, &old.verifying_key()),
        Err(Error::BadSignature)
    );
    let swapped = KeyRotation {
        new_key: key_to_text(&stranger.verifying_key()),
        ..r.clone()
    };
    assert_eq!(
        swapped.verify(device, &old.verifying_key()),
        Err(Error::BadSignature)
    );
    // The old key cannot prove itself as the new one.
    let same = KeyRotation::new(device, command, &old.verifying_key(), &old);
    assert!(matches!(
        same.verify(device, &old.verifying_key()),
        Err(Error::Malformed(_))
    ));
}

#[test]
fn key_rotation_travels_in_a_result_and_an_event() {
    let (old, new) = (
        generate_signing_key().unwrap(),
        generate_signing_key().unwrap(),
    );
    let device = DeviceId::new();
    let rotation = KeyRotation::new(device, CommandId::new(), &old.verifying_key(), &new);
    let result = OpResult {
        command_id: rotation.command_id,
        device_id: device,
        op: Op::RotateKey,
        seq: 7,
        state: OpState::KeyRotated {
            rotation: rotation.clone(),
        },
        at: 1,
        run_id: None,
        output_cut: None,
    };
    let json = serde_json::to_value(&result).unwrap();
    assert_eq!(json["op"], "rotate_key");
    assert_eq!(json["state"], "key_rotated");
    assert!(result.state.is_final());
    let env = Envelope::seal(Kind::Result, &result, &old).unwrap();
    let back: OpResult = env
        .open_from_device(Kind::Result, device, &old.verifying_key())
        .unwrap();
    assert_eq!(back, result);
    let data = EventData::KeyRotated { rotation };
    assert_eq!(data.type_name(), "KEY_ROTATED");
    assert!(!EventData::is_replaceable_type(data.type_name()));
}

#[test]
fn an_update_names_a_version_and_an_old_agent_cannot_read_it() {
    let version = devicemesh_release::Version::parse("0.3.0").unwrap();
    let json = serde_json::to_value(Op::Update(version)).unwrap();
    assert_eq!(json, serde_json::json!({"update": "0.3.0"}));
    let back: Op = serde_json::from_value(json).unwrap();
    assert_eq!(back, Op::Update(version));
    assert!(!back.is_power());
    for bad in ["0.3", "0.03.0", "../0.3.0", "v0.3.0"] {
        let r = serde_json::from_value::<Op>(serde_json::json!({ "update": bad }));
        assert!(r.is_err(), "{bad}");
    }
}

#[test]
fn controller_key_change_needs_the_new_key_names_the_device_and_travels_signed_by_the_old_key() {
    let (old, new) = (
        generate_signing_key().unwrap(),
        generate_signing_key().unwrap(),
    );
    let device = DeviceId::new();
    const NONCE: &str = "session-nonce";
    const T: u64 = 1_800_000_000_000;
    let c = ControllerKeyChange::new(device, &old.verifying_key(), &new, NONCE, T);
    let env = Envelope::seal(Kind::ControllerKey, &c, &old).unwrap();
    let opened: ControllerKeyChange = Envelope::from_bytes(&env.to_bytes())
        .unwrap()
        .open(Kind::ControllerKey, &old.verifying_key())
        .unwrap();
    assert_eq!(
        opened
            .verify(device, &old.verifying_key(), NONCE, T)
            .unwrap(),
        new.verifying_key()
    );
    // The new key alone cannot sign the envelope, and an Ack cannot pass as one.
    let by_new = Envelope::seal(Kind::ControllerKey, &c, &new).unwrap();
    assert!(
        by_new
            .open::<ControllerKeyChange>(Kind::ControllerKey, &old.verifying_key())
            .is_err()
    );
    assert!(
        env.open::<ControllerKeyChange>(Kind::Ack, &old.verifying_key())
            .is_err()
    );
    assert_eq!(
        c.verify(DeviceId::new(), &old.verifying_key(), NONCE, T),
        Err(Error::DeviceMismatch)
    );
    let stranger = generate_signing_key().unwrap();
    assert_eq!(
        c.verify(device, &stranger.verifying_key(), NONCE, T),
        Err(Error::SignerMismatch)
    );
    let swapped = ControllerKeyChange {
        new_key: key_to_text(&stranger.verifying_key()),
        ..c.clone()
    };
    assert_eq!(
        swapped.verify(device, &old.verifying_key(), NONCE, T),
        Err(Error::BadSignature)
    );
    // A device key proof for the same keys is not a controller key proof.
    let device_proof = KeyRotation::new(device, CommandId::new(), &old.verifying_key(), &new);
    let mixed = ControllerKeyChange {
        proof: device_proof.proof,
        ..c.clone()
    };
    assert_eq!(
        mixed.verify(device, &old.verifying_key(), NONCE, T),
        Err(Error::BadSignature)
    );
}

/// Audit N5: a key change holds for one session and one minute, like a command.
#[test]
fn controller_key_change_expires_and_is_bound_to_the_session() {
    let (old, new) = (
        generate_signing_key().unwrap(),
        generate_signing_key().unwrap(),
    );
    let device = DeviceId::new();
    const T: u64 = 1_800_000_000_000;
    let c = ControllerKeyChange::new(device, &old.verifying_key(), &new, "n1", T);
    assert_eq!(c.expires_at - c.issued_at, MAX_COMMAND_TTL_MS);
    let ok = |c: &ControllerKeyChange, nonce: &str, now: u64| {
        c.verify(device, &old.verifying_key(), nonce, now)
    };
    assert_eq!(ok(&c, "n1", T), Ok(new.verifying_key()));
    // Within the clock skew at both ends.
    assert!(ok(&c, "n1", T - CLOCK_SKEW_MS).is_ok());
    assert!(ok(&c, "n1", c.expires_at + CLOCK_SKEW_MS).is_ok());
    // Later, earlier, another session, no session.
    assert_eq!(
        ok(&c, "n1", c.expires_at + CLOCK_SKEW_MS + 1),
        Err(Error::Stale)
    );
    assert_eq!(ok(&c, "n1", T - CLOCK_SKEW_MS - 1), Err(Error::Stale));
    assert_eq!(ok(&c, "n2", T), Err(Error::Stale));
    let none = ControllerKeyChange::new(device, &old.verifying_key(), &new, "", T);
    assert_eq!(ok(&none, "", T), Err(Error::Stale));
    // A window longer than a command's, or none at all.
    let long = ControllerKeyChange {
        expires_at: T + MAX_COMMAND_TTL_MS + 1,
        ..c.clone()
    };
    assert_eq!(ok(&long, "n1", T), Err(Error::Stale));
    // A change from a bot older than audit N5 has no times or session: refused.
    let mut wire = serde_json::to_value(&c).unwrap();
    let obj = wire.as_object_mut().unwrap();
    for f in ["session_nonce", "issued_at", "expires_at"] {
        obj.remove(f);
    }
    let old_bot: ControllerKeyChange = serde_json::from_value(wire).unwrap();
    assert_eq!(ok(&old_bot, "n1", T), Err(Error::Stale));
}

#[test]
fn a_pairing_code_debug_print_hides_the_secret() {
    let (code, _) = pairing();
    let shown = format!("{code:?}");
    assert!(shown.contains("<hidden>"), "{shown}");
    assert!(!shown.contains(&format!("{:?}", code.secret)), "{shown}");
    assert!(!shown.contains(&code.encode()[4..]), "{shown}");
}

fn hello(device: DeviceId, display: Option<DisplayInfo>) -> Hello {
    Hello {
        device_id: device,
        seq: 7,
        boot_id: "boot".into(),
        agent_version: "0.9.0".into(),
        session_nonce: "nonce".into(),
        unacked: Vec::new(),
        display,
        relay_url: None,
        nics: Vec::new(),
    }
}

/// `Hello` as a bot before the display field reads it: the same fields, no `display`.
#[derive(serde::Deserialize, Debug)]
#[allow(dead_code)]
struct HelloBeforeDisplay {
    device_id: DeviceId,
    seq: u64,
    boot_id: String,
    agent_version: String,
    session_nonce: String,
    unacked: Vec<OpResult>,
}

#[test]
fn hello_display_round_trips_and_older_sides_still_read_each_other() {
    let k = key();
    let device = DeviceId::new();
    let info = DisplayInfo::new(
        true,
        vec![DisplaySession {
            kind: DisplayKind::Wayland,
            monitors: 0,
            largest: None,
            session: None,
            screens: Vec::new(),
        }],
        Some(1),
        Some(1),
    );
    let new = hello(device, Some(info.clone()));
    let env = Envelope::seal(Kind::Hello, &new, &k).unwrap();
    let env = Envelope::from_bytes(&env.to_bytes()).unwrap();
    let back: Hello = env
        .open_from_device(Kind::Hello, device, &k.verifying_key())
        .unwrap();
    assert_eq!(back, new);
    assert_eq!(back.display, Some(info));

    // An older bot reads a newer agent's Hello: the signature covers the body bytes as sent, and
    // serde skips the field it does not know.
    let old_view: HelloBeforeDisplay = env.open(Kind::Hello, &k.verifying_key()).unwrap();
    assert_eq!(
        (old_view.seq, old_view.session_nonce.as_str()),
        (7, "nonce")
    );

    // A newer bot reads an older agent's Hello: no display field on the wire at all.
    let old = hello(device, None);
    let env = Envelope::seal(Kind::Hello, &old, &k).unwrap();
    let body = String::from_utf8(
        base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, &env.body)
            .unwrap(),
    )
    .unwrap();
    assert!(!body.contains("display"), "{body}");
    let back: Hello = env
        .open_from_device(Kind::Hello, device, &k.verifying_key())
        .unwrap();
    assert_eq!(back.display, None);

    // The exact JSON of an agent before this field.
    let json = format!(
        r#"{{"device_id":"{device}","seq":3,"boot_id":"b","agent_version":"0.8.0","session_nonce":"n","unacked":[]}}"#
    );
    let parsed: Hello = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed.display, None);
}

/// ADR 0032: without a relay the code stays dm1-, so an older agent reads it; with one it is
/// dm2- and carries the relay. A cut or changed code fails.
#[test]
fn a_code_with_a_relay_is_dm2_and_keeps_the_relay() {
    let (mut code, _) = pairing();
    assert!(code.encode().starts_with("dm1-"));
    code.relay_url = Some(RelayText::new("https://relay.example.com/").unwrap());
    let text = code.encode();
    assert!(text.starts_with("dm2-"), "{text}");
    let back = PairingCode::decode(&text).unwrap();
    assert!(back == code);
    assert_eq!(
        back.relay_url.unwrap().as_str(),
        "https://relay.example.com/"
    );
    assert!(PairingCode::decode(&text[..text.len() - 4]).is_err());
    assert!(PairingCode::decode(&text.replacen("dm2-", "dm1-", 1)).is_err());
    assert!(PairingCode::decode(&format!(" {text}\n")).is_ok());
}

/// `set_relay` carries a checked URL; a plain http one does not parse.
#[test]
fn set_relay_round_trips_and_refuses_http() {
    let op = Op::SetRelay(Some(RelayText::new("https://relay.example.com").unwrap()));
    let json = serde_json::to_string(&op).unwrap();
    assert_eq!(serde_json::from_str::<Op>(&json).unwrap(), op);
    let off = serde_json::to_string(&Op::SetRelay(None)).unwrap();
    assert_eq!(
        serde_json::from_str::<Op>(&off).unwrap(),
        Op::SetRelay(None)
    );
    let http = json.replace("https://", "http://");
    assert!(serde_json::from_str::<Op>(&http).is_err());
}

/// `unpair` is a plain word on the wire, the old ops keep theirs, and a list of ops without it
/// (what an older agent knows) cannot read it.
#[test]
fn unpair_round_trips_and_the_other_ops_keep_their_wire_names() {
    let json = serde_json::to_string(&Op::Unpair).unwrap();
    assert_eq!(json, r#""unpair""#);
    assert_eq!(serde_json::from_str::<Op>(&json).unwrap(), Op::Unpair);
    for (op, wire) in [
        (Op::Status, r#""status""#),
        (Op::Restart, r#""restart""#),
        (Op::RotateKey, r#""rotate_key""#),
        (Op::DesktopStop, r#""desktop_stop""#),
        (Op::Screenshot, r#""screenshot""#),
        (Op::ActionList, r#""action_list""#),
    ] {
        assert_eq!(serde_json::to_string(&op).unwrap(), wire);
        assert_eq!(serde_json::from_str::<Op>(wire).unwrap(), op);
    }
    #[derive(Debug, serde::Deserialize)]
    #[serde(rename_all = "snake_case")]
    #[allow(dead_code)]
    enum OlderOp {
        Status,
        Restart,
    }
    assert!(serde_json::from_str::<OlderOp>(&json).is_err());
    assert!(serde_json::from_str::<OlderOp>(r#""screenshot""#).is_err());
    assert!(serde_json::from_str::<OlderOp>(r#""action_list""#).is_err());
    assert!(serde_json::from_str::<OlderOp>(r#"{"run_action":"clear-cache"}"#).is_err());
    assert!(!Op::Unpair.is_power());
    assert!(!Op::Screenshot.is_power());
}

/// A signed `screenshot` command and its result round-trip; the output names the picture's size
/// and the bytes that came on the stream.
#[test]
fn a_screenshot_command_and_its_result_round_trip() {
    let k = key();
    let mut cmd = command(DeviceId::new(), OwnerId::new(), "n");
    cmd.op = Op::Screenshot;
    let env = Envelope::seal(Kind::Command, &cmd, &k).unwrap();
    let back = Envelope::from_bytes(&env.to_bytes()).unwrap();
    let opened: Command = back.open(Kind::Command, &k.verifying_key()).unwrap();
    assert_eq!(opened, cmd);
    let r = OpResult {
        command_id: cmd.command_id,
        device_id: cmd.target,
        op: Op::Screenshot,
        seq: 3,
        state: OpState::Completed {
            output: Some(format!("shot 1920 1080 4096 {}", "ab".repeat(32))),
        },
        at: NOW,
        run_id: None,
        output_cut: None,
    };
    let json = serde_json::to_value(&r).unwrap();
    assert_eq!(json["op"], "screenshot");
    assert_eq!(serde_json::from_value::<OpResult>(json).unwrap(), r);
}

/// A screenshot of a picked screen names the session and, for one monitor, the monitor; an agent
/// before 1.10.0 cannot read it. The `Hello` lists the monitors with short keys, the primary
/// first, at most MAX_LISTED_SCREENS in all, and an older bot still reads it.
#[test]
fn a_picked_screenshot_and_the_listed_screens_round_trip() {
    use devicemesh_protocol::{ListedScreen, MAX_LISTED_SCREENS, Monitor, ShotPick};
    let one = Op::ScreenshotOf(ShotPick {
        session: 3,
        monitor: Some(65537),
    });
    let json = serde_json::to_string(&one).unwrap();
    assert_eq!(json, r#"{"screenshot_of":{"session":3,"monitor":65537}}"#);
    assert_eq!(serde_json::from_str::<Op>(&json).unwrap(), one);
    let all = Op::ScreenshotOf(ShotPick {
        session: 3,
        monitor: None,
    });
    let json2 = serde_json::to_string(&all).unwrap();
    assert_eq!(json2, r#"{"screenshot_of":{"session":3}}"#);
    assert_eq!(serde_json::from_str::<Op>(&json2).unwrap(), all);
    assert!(one.is_screenshot() && all.is_screenshot() && Op::Screenshot.is_screenshot());
    assert!(!Op::Status.is_screenshot());
    assert!(
        serde_json::from_str::<Op>(r#"{"screenshot_of":{"session":3,"x":1}}"#).is_err(),
        "no other field"
    );
    #[derive(Debug, serde::Deserialize)]
    #[serde(rename_all = "snake_case")]
    #[allow(dead_code)]
    enum OlderOp {
        Status,
        Screenshot,
    }
    assert!(serde_json::from_str::<OlderOp>(&json).is_err());
    assert!(serde_json::from_str::<OlderOp>(&json2).is_err());
    // The listed screens: sized monitors only, the primary first.
    let m = |id, width, primary| Monitor {
        id,
        name: "m".into(),
        x: 0,
        y: 0,
        width,
        height: 1080,
        primary,
    };
    let s = DisplaySession::new(
        DisplayKind::Windows,
        &[m(1, 1920, false), m(2, 2560, true), m(3, 0, false)],
    )
    .in_session(4);
    assert_eq!(s.session, Some(4));
    assert_eq!(
        s.screens,
        vec![
            ListedScreen {
                id: 2,
                width: 2560,
                height: 1080,
                primary: true
            },
            ListedScreen {
                id: 1,
                width: 1920,
                height: 1080,
                primary: false
            },
        ]
    );
    let text = serde_json::to_string(&s).unwrap();
    assert!(
        text.contains(
            r#""screens":[{"id":2,"w":2560,"h":1080,"p":true},{"id":1,"w":1920,"h":1080}]"#
        ),
        "{text}"
    );
    #[derive(Debug, serde::Deserialize)]
    #[allow(dead_code)]
    struct OlderSession {
        kind: DisplayKind,
        monitors: u32,
    }
    assert!(serde_json::from_str::<OlderSession>(&text).is_ok());
    // Many sessions of many monitors: MAX_LISTED_SCREENS listed in all.
    let many: Vec<Monitor> = (0..10).map(|i| m(i, 800, i == 0)).collect();
    let sessions = (0..5)
        .map(|n| DisplaySession::new(DisplayKind::Windows, &many).in_session(n))
        .collect();
    let info = DisplayInfo::new(true, sessions, None, None);
    let listed: usize = info.sessions.iter().map(|s| s.screens.len()).sum();
    assert_eq!(listed, MAX_LISTED_SCREENS);
    assert_eq!(info.sessions[0].screens.len(), 10);
    assert!(info.sessions[2].screens.is_empty());
    assert_eq!(info.sessions[2].monitors, 10, "the count stays");
}

/// A signed `run_action` command carries the name only, and its result round-trips. A name that
/// is not a valid action name does not parse, so it never reaches the agent's lookup.
#[test]
fn an_action_command_and_its_result_round_trip() {
    use devicemesh_protocol::{ActionListing, ActionName};
    let k = key();
    let mut cmd = command(DeviceId::new(), OwnerId::new(), "n");
    let name = ActionName::new("restart-web").unwrap();
    cmd.op = Op::RunAction(name);
    let env = Envelope::seal(Kind::Command, &cmd, &k).unwrap();
    let back = Envelope::from_bytes(&env.to_bytes()).unwrap();
    let opened: Command = back.open(Kind::Command, &k.verifying_key()).unwrap();
    assert_eq!(opened, cmd);
    let json = serde_json::to_value(&cmd).unwrap();
    assert_eq!(
        json["op"],
        serde_json::json!({ "run_action": "restart-web" })
    );
    let mut bad = json.clone();
    bad["op"] = serde_json::json!({ "run_action": "/bin/sh" });
    assert!(serde_json::from_value::<Command>(bad).is_err());
    let mut long = json;
    long["op"] = serde_json::json!({ "run_action": "x".repeat(33) });
    assert!(serde_json::from_value::<Command>(long).is_err());

    let r = OpResult {
        command_id: cmd.command_id,
        device_id: cmd.target,
        op: Op::RunAction(name),
        seq: 4,
        state: OpState::Failed {
            reason: "exit 3\nnginx: not found".into(),
        },
        at: NOW,
        run_id: None,
        output_cut: None,
    };
    let json = serde_json::to_value(&r).unwrap();
    assert_eq!(json["op"]["run_action"], "restart-web");
    assert_eq!(serde_json::from_value::<OpResult>(json).unwrap(), r);

    let listing = ActionListing {
        names: vec![name, ActionName::new("clear-cache").unwrap()],
        actions: Vec::new(),
        bad: vec!["Bad: not a valid name".into()],
    };
    let text = serde_json::to_string(&listing).unwrap();
    assert_eq!(
        serde_json::from_str::<ActionListing>(&text).unwrap(),
        listing
    );
}

/// `file_list_in` and `file_get_in` carry a folder from the fixed set and a page; an agent before
/// 1.9.0 cannot read them, and a peer copy from Downloads looks as before.
#[test]
fn folder_ops_round_trip_and_older_agents_cannot_read_them() {
    use devicemesh_protocol::{FileName, FilePage, Folder, FolderFile, FolderPage};
    let list = Op::FileListIn(FolderPage::new(Folder::Documents, 2).unwrap());
    let json = serde_json::to_string(&list).unwrap();
    assert_eq!(json, r#"{"file_list_in":{"folder":"documents","page":2}}"#);
    assert_eq!(serde_json::from_str::<Op>(&json).unwrap(), list);
    let get = Op::FileGetIn(FolderFile {
        folder: Folder::Desktop,
        name: FileName::new("a.pdf").unwrap(),
    });
    let json2 = serde_json::to_string(&get).unwrap();
    assert_eq!(
        json2,
        r#"{"file_get_in":{"folder":"desktop","name":"a.pdf"}}"#
    );
    assert_eq!(serde_json::from_str::<Op>(&json2).unwrap(), get);
    let a = FileName::new("a.pdf").unwrap();
    assert_eq!(get.file_to_get(), Some((Folder::Desktop, a)));
    assert_eq!(Op::FileGet(a).file_to_get(), Some((Folder::Downloads, a)));
    assert_eq!(list.file_to_get(), None);
    for bad in [
        r#"{"file_list_in":{"folder":"music","page":0}}"#,
        r#"{"file_list_in":{"folder":"desktop","page":100}}"#,
        r#"{"file_get_in":{"folder":"desktop","name":"../../x"}}"#,
        r#"{"file_get_in":{"folder":"desktop","name":"a","path":"/etc"}}"#,
    ] {
        assert!(serde_json::from_str::<Op>(bad).is_err(), "{bad}");
    }
    #[derive(Debug, serde::Deserialize)]
    #[serde(rename_all = "snake_case")]
    #[allow(dead_code)]
    enum OlderOp {
        FileList,
        FileGet(String),
    }
    assert!(serde_json::from_str::<OlderOp>(&json).is_err());
    assert!(serde_json::from_str::<OlderOp>(&json2).is_err());
    assert!(serde_json::from_str::<OlderOp>(r#""file_list""#).is_ok());
    // The output of a listing.
    let page = FilePage {
        folder: Folder::Pictures,
        page: 0,
        total: 1,
        files: vec![devicemesh_protocol::FileEntry {
            name: "IMG_1.jpeg".into(),
            size: 3,
            modified: 4,
        }],
    };
    let out = serde_json::to_string(&page).unwrap();
    assert_eq!(serde_json::from_str::<FilePage>(&out).unwrap(), page);
}

/// A file for Downloads (`file_put`, `file_grant`) has the same bytes as before the target folder
/// came; another folder adds one field, which an agent before 1.10.0 refuses (`file_put`) or
/// skips (`file_grant`), so the bot sends it only to an agent from 1.10.0.
#[test]
fn a_target_folder_is_on_the_wire_only_when_it_is_not_downloads() {
    use devicemesh_protocol::{FileGrant, FileName, FileOffer, Folder, PeerKey};
    let name = FileName::new("a.pdf").unwrap();
    let offer = FileOffer::new(name, 3, [1; 32]).unwrap();
    let sha = "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE";
    let json = serde_json::to_string(&Op::FilePut(offer)).unwrap();
    assert_eq!(
        json,
        format!(r#"{{"file_put":{{"name":"a.pdf","size":3,"sha256":"{sha}"}}}}"#)
    );
    let docs = Op::FilePut(offer.in_folder(Folder::Documents));
    let json2 = serde_json::to_string(&docs).unwrap();
    assert_eq!(
        json2,
        format!(
            r#"{{"file_put":{{"name":"a.pdf","size":3,"sha256":"{sha}","folder":"documents"}}}}"#
        )
    );
    assert_eq!(
        serde_json::from_str::<Op>(&json).unwrap(),
        Op::FilePut(offer)
    );
    assert_eq!(serde_json::from_str::<Op>(&json2).unwrap(), docs);
    // An older agent's offer refuses any field it does not know.
    #[derive(Debug, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct OlderOffer {
        name: String,
        size: u64,
        sha256: String,
    }
    #[derive(Debug, serde::Deserialize)]
    #[serde(rename_all = "snake_case")]
    #[allow(dead_code)]
    enum OlderOp {
        FilePut(OlderOffer),
    }
    assert!(serde_json::from_str::<OlderOp>(&json).is_ok());
    assert!(serde_json::from_str::<OlderOp>(&json2).is_err());
    let bad = json2.replace("documents", "music");
    assert!(serde_json::from_str::<Op>(&bad).is_err(), "{bad}");
    let grant = FileGrant {
        sender: PeerKey([2; 32]),
        transfer_id: devicemesh_protocol::Uuid::from_u128(5),
        name,
        expires_at: 9,
        folder: Folder::Downloads,
    };
    let g = serde_json::to_string(&Op::FileGrant(grant)).unwrap();
    assert!(!g.contains("folder"), "{g}");
    let pictures = FileGrant {
        folder: Folder::Pictures,
        ..grant
    };
    let g2 = serde_json::to_string(&Op::FileGrant(pictures)).unwrap();
    assert!(g2.contains(r#""folder":"pictures""#), "{g2}");
    assert_eq!(
        serde_json::from_str::<Op>(&g2).unwrap(),
        Op::FileGrant(pictures)
    );
    assert_eq!(
        serde_json::from_str::<Op>(&g).unwrap(),
        Op::FileGrant(grant)
    );
}

/// A signed `wake` command carries the MAC address and the broadcast address, and its result
/// round-trips. A group MAC, a short one or an IPv6 address does not parse, and an agent before
/// 1.9.0 cannot read the op at all.
#[test]
fn a_wake_command_and_its_result_round_trip() {
    let k = key();
    let mut cmd = command(DeviceId::new(), OwnerId::new(), "n");
    let mac = Mac::parse("00:11:22:33:44:55").unwrap();
    let broadcast: std::net::Ipv4Addr = "192.168.1.255".parse().unwrap();
    cmd.op = Op::Wake { mac, broadcast };
    let env = Envelope::seal(Kind::Command, &cmd, &k).unwrap();
    let back = Envelope::from_bytes(&env.to_bytes()).unwrap();
    let opened: Command = back.open(Kind::Command, &k.verifying_key()).unwrap();
    assert_eq!(opened, cmd);
    let json = serde_json::to_value(&cmd).unwrap();
    assert_eq!(
        json["op"],
        serde_json::json!({ "wake": { "mac": "00:11:22:33:44:55", "broadcast": "192.168.1.255" } })
    );
    for bad_mac in [
        "ff:ff:ff:ff:ff:ff",
        "00:11:22:33:44",
        "00:11:22:33:44:55:66",
    ] {
        let mut bad = json.clone();
        bad["op"]["wake"]["mac"] = bad_mac.into();
        assert!(serde_json::from_value::<Command>(bad).is_err(), "{bad_mac}");
    }
    let mut v6 = json.clone();
    v6["op"]["wake"]["broadcast"] = "ff02::1".into();
    assert!(serde_json::from_value::<Command>(v6).is_err());
    assert!(!cmd.op.is_power());

    let r = OpResult {
        command_id: cmd.command_id,
        device_id: cmd.target,
        op: cmd.op,
        seq: 5,
        state: OpState::Completed {
            output: Some("woke 00:11:22:33:44:55 192.168.1.255".into()),
        },
        at: NOW,
        run_id: None,
        output_cut: None,
    };
    let json = serde_json::to_value(&r).unwrap();
    assert_eq!(serde_json::from_value::<OpResult>(json).unwrap(), r);

    #[derive(Debug, serde::Deserialize)]
    #[serde(rename_all = "snake_case")]
    #[allow(dead_code)]
    enum OlderOp {
        Status,
        Screenshot,
        RunAction(String),
    }
    let wire = serde_json::to_string(&cmd.op).unwrap();
    assert!(serde_json::from_str::<OlderOp>(&wire).is_err());
}

/// The network cards in `Hello`: a newer bot reads them, an older bot skips the field, and an
/// agent before them sends none.
#[test]
fn hello_nics_round_trip_and_older_sides_still_read_each_other() {
    let k = key();
    let device = DeviceId::new();
    let mut new = hello(device, None);
    new.nics = vec![Nic {
        mac: Mac::parse("00:11:22:33:44:55").unwrap(),
        ipv4: vec!["192.168.1.20/24".parse().unwrap()],
        wireless: false,
    }];
    let env = Envelope::seal(Kind::Hello, &new, &k).unwrap();
    let env = Envelope::from_bytes(&env.to_bytes()).unwrap();
    let back: Hello = env
        .open_from_device(Kind::Hello, device, &k.verifying_key())
        .unwrap();
    assert_eq!(back, new);
    // An older bot: the field is unknown, the rest reads.
    let old_view: HelloBeforeDisplay = env.open(Kind::Hello, &k.verifying_key()).unwrap();
    assert_eq!(old_view.seq, 7);
    // No cards: no field on the wire.
    let none = hello(device, None);
    let env = Envelope::seal(Kind::Hello, &none, &k).unwrap();
    let body = String::from_utf8(
        base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, &env.body)
            .unwrap(),
    )
    .unwrap();
    assert!(!body.contains("nics"), "{body}");
    let back: Hello = env
        .open_from_device(Kind::Hello, device, &k.verifying_key())
        .unwrap();
    assert!(back.nics.is_empty());
}

/// `RECOVERED` as a bot before 1.10.1 reads it: the same variant, no `journals`.
#[derive(serde::Deserialize, Debug)]
#[serde(
    tag = "event_type",
    content = "data",
    rename_all = "SCREAMING_SNAKE_CASE"
)]
#[allow(dead_code)]
enum DataBeforeJournals {
    Recovered {
        reason: String,
        outage_ms: u64,
        addresses: Addresses,
        recovered: Vec<OpResult>,
    },
}

#[derive(serde::Deserialize, Debug)]
#[allow(dead_code)]
struct EventBeforeJournals {
    seq: u64,
    #[serde(flatten)]
    data: DataBeforeJournals,
}

/// The damaged journals in `RECOVERED`: a newer bot reads them, an older bot skips the field, and
/// the other reasons and older agents send none.
#[test]
fn recovered_journals_round_trip_and_an_older_bot_still_reads_the_event() {
    let k = key();
    let mut ev = event(DeviceId::new(), OwnerId::new(), 9);
    ev.data = EventData::Recovered {
        reason: RECOVERED_JOURNAL_DAMAGED.into(),
        outage_ms: 0,
        addresses: Addresses::default(),
        recovered: Vec::new(),
        journals: vec![JOURNAL_OPS.into(), JOURNAL_OUTBOX.into()],
    };
    let env = Envelope::seal(Kind::Event, &ev, &k).unwrap();
    let env = Envelope::from_bytes(&env.to_bytes()).unwrap();
    let back: Event = env.open(Kind::Event, &k.verifying_key()).unwrap();
    assert_eq!(back, ev);
    let old: EventBeforeJournals = env.open(Kind::Event, &k.verifying_key()).unwrap();
    assert_eq!(old.seq, 9);
    let DataBeforeJournals::Recovered { reason, .. } = old.data;
    assert_eq!(reason, RECOVERED_JOURNAL_DAMAGED);

    // Another reason: no field on the wire, and a body without it reads as empty.
    ev.data = EventData::Recovered {
        reason: RECOVERED_AGENT_CRASH.into(),
        outage_ms: 0,
        addresses: Addresses::default(),
        recovered: Vec::new(),
        journals: Vec::new(),
    };
    let json = serde_json::to_string(&ev).unwrap();
    assert!(!json.contains("journals"), "{json}");
    let back: Event = serde_json::from_str(&json).unwrap();
    assert_eq!(back, ev);
}

/// Values for a ready action travel in the signed command as `{"k", "v"}` pairs; only with
/// `run_action`, and within the limits, or the agent refuses the command as malformed.
#[test]
fn action_values_are_signed_and_checked() {
    let (dev, owner) = (DeviceId::new(), OwnerId::new());
    let k = key();
    let name = ActionName::new("restart-service").unwrap();
    let mut cmd = command(dev, owner, "n");
    cmd.op = Op::RunAction(name);
    cmd.values = vec![ActionValue::new("unit", "nginx.service")];
    let json = serde_json::to_value(&cmd).unwrap();
    assert_eq!(
        json["values"],
        serde_json::json!([{"k": "unit", "v": "nginx.service"}])
    );
    let env = Envelope::seal(Kind::Command, &cmd, &k).unwrap();
    let opened: Command = Envelope::from_bytes(&env.to_bytes())
        .unwrap()
        .open(Kind::Command, &k.verifying_key())
        .unwrap();
    assert_eq!(opened, cmd);
    assert_eq!(check_command(&cmd, dev, owner, "n", NOW), Ok(()));
    // A changed value breaks the signature.
    let mut forged = env.clone();
    let mut body = cmd.clone();
    body.values[0].value = "sshd.service".into();
    forged.body = bytes_to_text(&serde_json::to_vec(&body).unwrap());
    assert!(
        forged
            .open::<Command>(Kind::Command, &k.verifying_key())
            .is_err()
    );

    // Without values the field is left out, as a 1.10 bot writes it, and a 1.10 command reads.
    let mut plain = cmd.clone();
    plain.values.clear();
    let text = serde_json::to_string(&plain).unwrap();
    assert!(!text.contains("values"));
    assert_eq!(serde_json::from_str::<Command>(&text).unwrap(), plain);

    let refused = |c: &Command| check_command(c, dev, owner, "n", NOW);
    let mut other = cmd.clone();
    other.op = Op::Status;
    assert_eq!(refused(&other), Err(Reject::Malformed));
    let mut six = cmd.clone();
    six.values = (0..6)
        .map(|i| ActionValue::new(format!("k{i}"), "v"))
        .collect();
    assert_eq!(refused(&six), Err(Reject::Malformed));
    let mut five = cmd.clone();
    five.values = (0..5)
        .map(|i| ActionValue::new(format!("k{i}"), "v"))
        .collect();
    assert_eq!(refused(&five), Ok(()));
    let mut long_key = cmd.clone();
    long_key.values = vec![ActionValue::new("k".repeat(33), "v")];
    assert_eq!(refused(&long_key), Err(Reject::Malformed));
    let mut long_value = cmd.clone();
    long_value.values = vec![ActionValue::new("k", "v".repeat(201))];
    assert_eq!(refused(&long_value), Err(Reject::Malformed));
    long_value.values = vec![ActionValue::new("k", "v".repeat(200))];
    assert_eq!(refused(&long_value), Ok(()));
}

/// `action_output` names the action and the run; `Op` stays `Copy`; a result carries the run's
/// ID and whether its output was cut, which a 1.10 bot reads past.
#[test]
fn action_output_and_the_run_fields_round_trip_and_old_readers_skip_them() {
    let name = ActionName::new("tail-log").unwrap();
    let op = Op::ActionOutput(name, 1_767_225_600_000);
    let copied = op;
    assert_eq!(op, copied);
    assert!(op.is_action_output() && !Op::RunAction(name).is_action_output());
    assert_eq!(
        serde_json::to_value(op).unwrap(),
        serde_json::json!({"action_output": ["tail-log", 1_767_225_600_000u64]})
    );
    assert!(
        serde_json::from_value::<Op>(serde_json::json!({"action_output": ["Bad", 1]})).is_err()
    );
    let r = OpResult {
        command_id: CommandId::new(),
        device_id: DeviceId::new(),
        op: Op::RunAction(name),
        seq: 3,
        state: OpState::Completed {
            output: Some("exit 0\n…end".into()),
        },
        at: NOW,
        run_id: Some(NOW - 5),
        output_cut: Some(true),
    };
    let json = serde_json::to_value(&r).unwrap();
    assert_eq!(json["run_id"], NOW - 5);
    assert_eq!(json["output_cut"], true);
    assert_eq!(json["state"], "completed");
    assert_eq!(serde_json::from_value::<OpResult>(json.clone()).unwrap(), r);

    /// `OpResult` of 1.10.
    #[derive(serde::Deserialize, Debug)]
    #[allow(dead_code)]
    struct OldResult {
        command_id: CommandId,
        device_id: DeviceId,
        op: Op,
        seq: u64,
        #[serde(flatten)]
        state: OpState,
        at: u64,
    }
    let old: OldResult = serde_json::from_value(json).unwrap();
    assert_eq!(old.state, r.state);
    // And a 1.10 result reads with the new type: no run fields.
    let mut plain = r.clone();
    plain.run_id = None;
    plain.output_cut = None;
    let text = serde_json::to_string(&plain).unwrap();
    assert!(!text.contains("run_id") && !text.contains("output_cut"));
    assert_eq!(serde_json::from_str::<OpResult>(&text).unwrap(), plain);
    let failed = OpResult {
        state: OpState::Failed {
            reason: "exit 1".into(),
        },
        ..r
    };
    let back: OpResult = serde_json::from_str(&serde_json::to_string(&failed).unwrap()).unwrap();
    assert_eq!(back, failed);
}

/// The listing of a 1.11 agent describes each action beside the names; a 1.10 listing (names
/// only) still reads, and its names become plain actions that ask first.
#[test]
fn a_listing_with_params_round_trips_and_a_1_10_listing_reads() {
    let unit = ParamInfo {
        key: "unit".into(),
        label: "Service".into(),
        kind: ParamKind::Choice {
            values: vec!["nginx.service".into(), "php-fpm.service".into()],
            default: None,
        },
    };
    let lines = ParamInfo {
        key: "lines".into(),
        label: "lines".into(),
        kind: ParamKind::Int {
            min: 1,
            max: 2000,
            default: Some(100),
        },
    };
    let host = ParamInfo {
        key: "host".into(),
        label: "host".into(),
        kind: ParamKind::Text {
            max_len: 200,
            hint: Some("example.com".into()),
            default: None,
        },
    };
    assert_eq!(
        serde_json::to_value(&unit).unwrap(),
        serde_json::json!({"key":"unit","label":"Service","kind":"choice","values":["nginx.service","php-fpm.service"]})
    );
    assert_eq!(
        serde_json::to_value(&lines).unwrap(),
        serde_json::json!({"key":"lines","label":"lines","kind":"int","min":1,"max":2000,"default":100})
    );
    assert_eq!(
        serde_json::to_value(&host).unwrap(),
        serde_json::json!({"key":"host","label":"host","kind":"text","max_len":200,"hint":"example.com"})
    );
    let a = ActionName::new("restart-service").unwrap();
    let b = ActionName::new("tail-log").unwrap();
    let listing = ActionListing {
        names: vec![a, b],
        actions: vec![
            ActionInfo {
                name: a,
                description: Some("Restart one of the web services".into()),
                params: vec![unit],
                confirm: true,
            },
            ActionInfo {
                name: b,
                description: None,
                params: vec![lines, host],
                confirm: false,
            },
        ],
        bad: vec!["x: bad".into()],
    };
    let text = serde_json::to_string(&listing).unwrap();
    assert_eq!(
        serde_json::from_str::<ActionListing>(&text).unwrap(),
        listing
    );
    assert!(listing.actions[0].needs_values());
    assert!(listing.actions[1].needs_values(), "host has no default");
    assert_eq!(listing.infos(), listing.actions);
    // What a 1.10 bot reads: the names.
    #[derive(serde::Deserialize)]
    struct OldListing {
        names: Vec<ActionName>,
    }
    let old: OldListing = serde_json::from_str(&text).unwrap();
    assert_eq!(old.names, [a, b]);
    // A 1.10 listing: names only.
    let old_text = r#"{"names":["restart-web"],"bad":["Bad: the name"]}"#;
    let read: ActionListing = serde_json::from_str(old_text).unwrap();
    assert!(read.actions.is_empty());
    let infos = read.infos();
    assert_eq!(
        infos,
        [ActionInfo::plain(ActionName::new("restart-web").unwrap())]
    );
    assert!(infos[0].confirm && !infos[0].needs_values());
    // `confirm` left out reads as true.
    let info: ActionInfo = serde_json::from_str(r#"{"name":"a"}"#).unwrap();
    assert!(info.confirm);
}

/// The same value checks in the bot and on the device (the pattern of a text stays there).
#[test]
fn shared_value_checks() {
    let choice = ParamInfo {
        key: "c".into(),
        label: "c".into(),
        kind: ParamKind::Choice {
            values: vec!["a".into()],
            default: Some("a".into()),
        },
    };
    let int = ParamInfo {
        key: "n".into(),
        label: "n".into(),
        kind: ParamKind::Int {
            min: -3,
            max: 3,
            default: None,
        },
    };
    let text = ParamInfo {
        key: "t".into(),
        label: "t".into(),
        kind: ParamKind::Text {
            max_len: 3,
            hint: None,
            default: None,
        },
    };
    assert_eq!(check_value(&int, "-03"), Ok("-3".into()));
    assert!(check_value(&int, "+1").is_err());
    assert_eq!(
        check_value(&choice, "b"),
        Err("value for c: not one of the choices".into())
    );
    assert_eq!(
        check_value(&text, "abcd"),
        Err("value for t: too long".into())
    );
    assert_eq!(
        check_value(&text, "-a"),
        Err("value for t: does not match the rule for this value".into())
    );
    let params = [choice, int, text];
    assert_eq!(
        resolve_values(
            &params,
            &[ActionValue::new("n", "1"), ActionValue::new("t", "x")]
        ),
        Ok(vec![
            ("c".into(), "a".into()),
            ("n".into(), "1".into()),
            ("t".into(), "x".into())
        ])
    );
    assert_eq!(
        resolve_values(&params, &[ActionValue::new("n", "1")]),
        Err("missing value for t".into())
    );
    assert_eq!(resolve_values(&params, &[]), Err(NEEDS_VALUES.into()));
    assert_eq!(
        resolve_values(&params, &[ActionValue::new("x/../y", "1")]),
        Err("unknown value name xy".into())
    );
}
