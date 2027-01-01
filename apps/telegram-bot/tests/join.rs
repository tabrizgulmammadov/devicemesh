//! QR pairing (join) in a setup: the right code pairs and approves the device through the same
//! steps as a pairing request, and a device that lost the answer gets its settings again.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{OWNER, msg, temp_dir};
use devicemesh_bot::join::{
    CLIENT_UNCLAIMED_JOINS, Claim, Claimed, Client, HELLOS_PER_MINUTE, HelloRefused, JoinStore,
    KnownKey, MAX_OPEN_JOINS, MAX_UNCLAIMED_JOINS, NEEDS_RELAY, UPDATE_AGENT, WaitStep,
};
use devicemesh_bot::registry::AuthState;
use devicemesh_bot::*;
use devicemesh_protocol::*;

const NOW: u64 = 1_800_000_000_000;

fn setup() -> (Paths, Bot) {
    let paths = Paths::new(temp_dir("botjoin"));
    let out = init(
        &paths,
        InitInput {
            bot_username: "devicemesh_test_bot",
            bot_token: "123:token".into(),
            now_ms: NOW,
        },
    )
    .unwrap();
    let token = out.start_link.rsplit_once("?start=").unwrap().1.to_owned();
    let mut bot = Bot::open(&paths).unwrap();
    bot.handle(&msg(1, &format!("/start {token}")), NOW)
        .unwrap();
    // A device reports to the bot only through its relay: QR pairing needs one.
    bot.relay = Some("https://relay.example.com/".parse().unwrap());
    (paths, bot)
}

fn hello(key: &SigningKey, os: &str) -> JoinHello {
    JoinHello::sign(key, DeviceId::new(), "OFFICE-PC", os, "11", "1.4.0", NOW).unwrap()
}

fn known(bot: &Bot) -> std::collections::HashMap<String, KnownKey> {
    bot.join_keys(0).into_iter().collect()
}

#[test]
fn the_right_code_pairs_and_approves_the_device_as_joined() {
    let (paths, mut bot) = setup();
    let key = generate_signing_key().unwrap();
    let h = hello(&key, "macos");
    let joined = bot.join_device(&h, NOW + 1).unwrap().unwrap();
    assert_eq!(joined.device_id, h.device_id);
    let rec = bot.state.registry.get(h.device_id).unwrap();
    assert_eq!(rec.auth, AuthState::Authorized);
    assert!(rec.via_join);
    assert_eq!(rec.public_key, key_to_text(&key.verifying_key()));
    // The chat note, with the Mac screen note as an approve has it.
    assert!(
        joined.note.starts_with("Paired OFFICE-PC (macos)."),
        "{}",
        joined.note
    );
    assert!(joined.note.contains("Screen Recording"), "{}", joined.note);
    let c = &joined.config;
    let (current, new) = bot.controller_keys();
    assert!(new.is_none());
    assert_eq!(c.controller_key, key_to_text(&current));
    assert_eq!(c.device_id, h.device_id);
    assert_eq!(c.owner_id, bot.owner_id);
    assert_eq!(
        (c.mail_address.as_str(), c.mail_password.as_str()),
        ("", "")
    );
    assert_eq!(c.relay_url.as_deref(), Some("https://relay.example.com/"));
    // The same key cannot pair twice.
    assert!(bot.join_device(&h, NOW + 2).unwrap().is_err());

    // The journal and the state keep it: approved and joined after a restart.
    drop(bot);
    let bot = Bot::open(&paths).unwrap();
    let rec = bot.state.registry.get(h.device_id).unwrap();
    assert_eq!(rec.auth, AuthState::Authorized);
    assert!(rec.via_join);
}

#[test]
fn a_device_joined_during_a_controller_key_change_gets_the_new_key() {
    let (paths, bot) = setup();
    drop(bot);
    rotate_controller_key(&paths, NOW).unwrap();
    let mut bot = Bot::open(&paths).unwrap();
    bot.relay = Some("https://relay.example.com/".parse().unwrap());
    let (_, new) = bot.controller_keys();
    let new = new.expect("a change is open");
    let key = generate_signing_key().unwrap();
    let h = hello(&key, "windows");
    let joined = bot.join_device(&h, NOW + 1).unwrap().unwrap();
    assert_eq!(joined.config.controller_key, key_to_text(&new));
    let rec = bot.state.registry.get(h.device_id).unwrap();
    assert_eq!(
        rec.controller_key.as_deref(),
        Some(key_to_text(&new).as_str())
    );
    assert!(!joined.note.contains("Screen Recording"));
}

#[test]
fn a_joined_device_that_lost_its_answer_gets_its_settings_again() {
    let (_paths, mut bot) = setup();
    let key = generate_signing_key().unwrap();
    let h = hello(&key, "windows");
    bot.join_device(&h, NOW).unwrap().unwrap();

    let mut store = JoinStore::new("devicemesh_test_bot");
    store.set_known(known(&bot));
    // A new hello with the same key and Device ID, after the done join expired.
    let again = JoinHello::sign(
        &key,
        h.device_id,
        "OFFICE-PC",
        "windows",
        "11",
        "1.4.0",
        NOW + 1,
    )
    .unwrap();
    let t = store.hello(again, NOW + 1).unwrap();
    let view = store.view(&t.token).unwrap();
    assert_eq!(view.claim, Some(Claim::Rejoin { tenant: 0 }));
    let w = JoinWait::sign(&key, &t.token, None, NOW + 2).unwrap();
    assert_eq!(store.wait(&w, NOW + 2), WaitStep::Approve);
    let config = bot.rejoin_config(&view.hello).unwrap();
    assert_eq!(config.device_id, h.device_id);
    let (current, _) = bot.controller_keys();
    assert_eq!(config.controller_key, key_to_text(&current));
    store.finish(
        &t.token,
        JoinState::Done {
            config,
            owner_name: "Tabriz".into(),
        },
        NOW + 3,
    );
    // A repeated wait gets the same done.
    let w = JoinWait::sign(&key, &t.token, None, NOW + 4).unwrap();
    assert!(matches!(
        store.wait(&w, NOW + 4),
        WaitStep::Answer(JoinState::Done { .. })
    ));
    // Another Device ID with that key is not that device.
    let mut store = JoinStore::new("devicemesh_test_bot");
    store.set_known(known(&bot));
    assert_eq!(
        store.hello(hello(&key, "windows"), NOW),
        Err(HelloRefused::Known)
    );
}

/// What `devicemesh-agent pair` sends with a code.
fn code_request(code: &PairingCode, key: &SigningKey) -> (Envelope, DeviceId) {
    let id = DeviceId::new();
    let req = PairRequest {
        pairing_id: code.pairing_id,
        owner_id: code.owner_id,
        device_id: id,
        device_public_key: key_to_text(&key.verifying_key()),
        alias: "LAPTOP".into(),
        os: "linux".into(),
        os_version: String::new(),
        agent_version: "1.1.6".into(),
        addresses: Addresses::default(),
        created_at: NOW,
        mac: pair_mac(code, id, &key.verifying_key()),
    };
    (Envelope::seal(Kind::Pair, &req, key).unwrap(), id)
}

#[test]
fn a_key_paired_with_a_code_or_still_pending_gets_no_join() {
    let (_paths, mut bot) = setup();
    let code = common::code_of(&bot);
    let key = generate_signing_key().unwrap();
    let (env, id) = code_request(&code, &key);
    common::accept(&mut bot, &env, NOW + 1).unwrap().unwrap();
    let mut store = JoinStore::new("devicemesh_test_bot");
    store.set_known(known(&bot));
    let same = JoinHello::sign(&key, id, "LAPTOP", "linux", "", "1.2.0", NOW).unwrap();
    // Pending.
    assert_eq!(store.hello(same.clone(), NOW), Err(HelloRefused::Known));
    // Approved, but not through join.
    bot.handle(&msg(3, &format!("/approve {id}")), NOW).unwrap();
    store.set_known(known(&bot));
    assert_eq!(store.hello(same.clone(), NOW), Err(HelloRefused::Known));
    let view_hello = same;
    assert!(bot.rejoin_config(&view_hello).is_err());
}

#[test]
fn an_unclaimed_join_lives_two_minutes_and_a_claimed_one_keeps_its_time() {
    assert_eq!(JOIN_UNCLAIMED_MS, 2 * 60 * 1000);
    let mut store = JoinStore::new("devicemesh_test_bot");
    let unclaimed = store
        .hello(hello(&generate_signing_key().unwrap(), "linux"), NOW)
        .unwrap();
    assert_eq!(unclaimed.expires_at, NOW + JOIN_UNCLAIMED_MS);
    let claimed = store
        .hello(hello(&generate_signing_key().unwrap(), "linux"), NOW)
        .unwrap();
    // The account opens the second link a second before its end.
    let last = NOW + JOIN_UNCLAIMED_MS - 1000;
    assert!(matches!(
        store.claim(&claimed.token, OWNER, Some(0), "T", last),
        Ok(Claimed::Card { .. })
    ));
    let past = NOW + JOIN_UNCLAIMED_MS + 1;
    assert_eq!(
        store
            .claim(&unclaimed.token, OWNER, Some(0), "T", past)
            .unwrap(),
        Claimed::Gone
    );
    assert!(!store.has(&unclaimed.token));
    assert!(store.has(&claimed.token));
    store.prune(NOW + JOIN_CLAIMED_MS);
    assert!(store.has(&claimed.token));
    store.prune(NOW + JOIN_CLAIMED_MS + 1);
    assert!(store.is_empty());
}

#[test]
fn fake_hellos_at_the_full_rate_leave_room_for_real_joins() {
    let mut store = JoinStore::new("devicemesh_test_bot");
    let at_minute = |m: u64| NOW + m * 60_000;
    let fake = |at: u64| {
        let key = generate_signing_key().unwrap();
        JoinHello::sign(&key, DeviceId::new(), "FAKE", "linux", "11", "1.4.0", at).unwrap()
    };
    // Half an hour of hellos with fresh keys, as many as the bot takes each minute: they
    // expire unclaimed, so the store never nears its unclaimed limit, let alone the last slots.
    for minute in 0..30 {
        let at = at_minute(minute);
        for _ in 0..HELLOS_PER_MINUTE {
            store.hello(fake(at), at).unwrap();
        }
        assert_eq!(store.hello(fake(at), at), Err(HelloRefused::Busy));
        assert!(
            store.len() <= 3 * HELLOS_PER_MINUTE as usize,
            "{}",
            store.len()
        );
    }
    const { assert!(3 * (HELLOS_PER_MINUTE as usize) < MAX_UNCLAIMED_JOINS) };
    const { assert!(MAX_UNCLAIMED_JOINS < MAX_OPEN_JOINS) };
    // The next minute, a real device gets its QR.
    let real = store.hello(fake(at_minute(30)), at_minute(30));
    assert!(real.is_ok(), "{real:?}");
}

#[test]
fn one_address_flooding_hellos_leaves_room_for_real_joins_from_others() {
    let mut store = JoinStore::new("devicemesh_test_bot");
    let flood = Client::V4([203, 0, 113, 66]);
    let fake = |at: u64| {
        let key = generate_signing_key().unwrap();
        JoinHello::sign(&key, DeviceId::new(), "FAKE", "linux", "11", "1.4.0", at).unwrap()
    };
    // Half an hour of hellos with fresh keys from one address, a hello each second: it keeps
    // at most its own few unclaimed joins, and a device elsewhere gets its QR each minute.
    for minute in 0..30u64 {
        for second in 0..60u64 {
            let at = NOW + minute * 60_000 + second * 1000;
            let _ = store.hello_from(Some(flood), fake(at), at);
        }
        // Its own joins, and the real ones of the last two minutes.
        assert!(store.len() <= CLIENT_UNCLAIMED_JOINS + 2, "{}", store.len());
        let at = NOW + minute * 60_000 + 59_500;
        let real = store.hello_from(
            Some(Client::V4([198, 51, 100, (minute % 250) as u8])),
            fake(at),
            at,
        );
        assert!(real.is_ok(), "minute {minute}: {real:?}");
    }
}

#[test]
fn a_join_is_claimed_and_paired_end_to_end() {
    let (_paths, mut bot) = setup();
    let mut store = JoinStore::new("devicemesh_test_bot");
    let key = generate_signing_key().unwrap();
    let h = hello(&key, "linux");
    let t = store.hello(h, NOW).unwrap();
    let Claimed::Card { code, .. } = store
        .claim(&t.token, OWNER, Some(0), "Tabriz @tabriz", NOW)
        .unwrap()
    else {
        panic!("no card");
    };
    let w = JoinWait::sign(&key, &t.token, Some(&code), NOW + 1).unwrap();
    assert_eq!(store.wait(&w, NOW + 1), WaitStep::Approve);
    let view = store.view(&t.token).unwrap();
    let joined = bot.join_device(&view.hello, NOW + 2).unwrap().unwrap();
    assert_eq!(view.by.as_deref(), Some("Tabriz @tabriz"));
    let id = joined.device_id;
    store.finish(
        &t.token,
        JoinState::Done {
            config: joined.config,
            owner_name: view.by.unwrap_or_default(),
        },
        NOW + 2,
    );
    let w = JoinWait::sign(&key, &t.token, Some(&code), NOW + 3).unwrap();
    let WaitStep::Answer(JoinState::Done { config, owner_name }) = store.wait(&w, NOW + 3) else {
        panic!("not done");
    };
    assert_eq!(
        (config.device_id, owner_name.as_str()),
        (id, "Tabriz @tabriz")
    );
}

#[test]
fn pair_and_help_show_the_qr_way_only_in_live_mode_with_a_relay() {
    let (_paths, mut bot) = setup();
    let plain = bot.handle(&msg(2, "/pair"), NOW).unwrap().unwrap().1;
    assert_eq!(
        plain,
        pairing_gap_text(PairingGap::NoLivePage, devicemesh_bot::i18n::Lang::En)
    );
    let help = bot.handle(&msg(3, "/help"), NOW).unwrap().unwrap().1;
    assert!(help.contains("/pair: what this bot needs"), "{help}");
    assert!(bot.app_snapshot(NOW).get("jp").is_none());

    bot.live_page = Some("https://home.tail1.ts.net/app/?api=x&k=y".into());
    bot.join_url = Some("https://home.tail1.ts.net".into());
    let live = bot.handle(&msg(4, "/pair"), NOW).unwrap().unwrap().1;
    assert!(live.starts_with("Pair a new device (agent 1.4.0"), "{live}");
    assert!(
        live.contains("sudo devicemesh-pair --bot https://home.tail1.ts.net"),
        "{live}"
    );
    assert!(live.contains("-Bot https://home.tail1.ts.net"), "{live}");
    assert!(live.contains("Scan it with your phone camera"), "{live}");
    assert!(
        !live.contains("dm1-") && !live.contains("dm2-"),
        "no code: {live}"
    );
    let help = bot.handle(&msg(5, "/help"), NOW).unwrap().unwrap().1;
    assert!(help.contains("scan the QR code"), "{help}");
    let jp = &bot.app_snapshot(NOW)["jp"];
    assert_eq!(
        jp["linux"],
        "sudo devicemesh-pair --bot https://home.tail1.ts.net"
    );
    assert_eq!(jp["macos"], jp["linux"]);
    assert!(
        jp["windows"]
            .as_str()
            .unwrap()
            .ends_with(r#"devicemesh-pair.ps1" -Bot https://home.tail1.ts.net"#)
    );
    for (n, l) in [
        (6, devicemesh_bot::i18n::Lang::Az),
        (7, devicemesh_bot::i18n::Lang::Ru),
    ] {
        bot.set_lang(l, true).unwrap();
        let t = bot.handle(&msg(n, "/pair"), NOW).unwrap().unwrap().1;
        assert!(t.contains("--bot https://home.tail1.ts.net"), "{t}");
        assert!(!t.starts_with("Pair a new device"), "{t}");
    }
    // A guest setup on a host without a relay says to ask the host.
    bot.relay = None;
    bot.guest = true;
    bot.set_lang(devicemesh_bot::i18n::Lang::En, true).unwrap();
    let guest = bot.handle(&msg(8, "/pair"), NOW).unwrap().unwrap().1;
    assert_eq!(guest, cannot_pair_here(devicemesh_bot::i18n::Lang::En));
    assert!(bot.app_snapshot(NOW).get("jp").is_none());
}

/// No mail since 1.5.0: a join gives no mail settings, an agent before 1.4.0 (which needs them)
/// is refused before pairing, and a bot without a relay refuses every join.
#[test]
fn a_join_gives_no_mail_settings_and_needs_a_new_agent_and_a_relay() {
    let (_paths, mut bot) = setup();
    let key = generate_signing_key().unwrap();
    let new = JoinHello::sign(&key, DeviceId::new(), "PC", "linux", "1", "1.4.0", NOW).unwrap();
    let joined = bot.join_device(&new, NOW).unwrap().unwrap();
    let c = &joined.config;
    assert_eq!(
        (
            c.mail_address.as_str(),
            c.smtp_server.as_str(),
            c.mail_password.as_str()
        ),
        ("", "", "")
    );
    assert_eq!(c.relay_url.as_deref(), Some("https://relay.example.com/"));
    // The settings again: still none.
    let again = bot.rejoin_config(&new).unwrap();
    assert!(again.mail_password.is_empty());

    let old_key = generate_signing_key().unwrap();
    let old =
        JoinHello::sign(&old_key, DeviceId::new(), "PC2", "linux", "1", "1.3.0", NOW).unwrap();
    assert_eq!(
        bot.join_device(&old, NOW).unwrap().err().as_deref(),
        Some(UPDATE_AGENT)
    );
    assert!(bot.state.registry.get(old.device_id).is_none());

    bot.relay = None;
    assert_eq!(bot.join_allowed("1.5.0"), Err(NEEDS_RELAY));
    let other =
        JoinHello::sign(&old_key, DeviceId::new(), "PC3", "linux", "1", "1.5.0", NOW).unwrap();
    assert_eq!(
        bot.join_device(&other, NOW).unwrap().err().as_deref(),
        Some(NEEDS_RELAY)
    );
    // The hello is refused too, before a QR shows.
    let mut store = JoinStore::new("devicemesh_test_bot");
    store.set_relay(false);
    assert_eq!(
        store.hello(other, NOW),
        Err(HelloRefused::Bad(NEEDS_RELAY.into()))
    );
}
