//! QR pairing (join) in a setup: the right code pairs and approves the device through the same
//! steps as a pairing request, and a device that lost the answer gets its settings again.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{OWNER, msg, temp_dir};
use devicemesh_bot::join::{
    Claim, Claimed, HelloRefused, JoinStore, KnownKey, Mailbox, NOT_GMAIL, WaitStep,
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
            mail_address: "owner@gmail.com",
            bot_token: "123:token".into(),
            mail_password: "app-password".into(),
            now_ms: NOW,
        },
    )
    .unwrap();
    let token = out.start_link.rsplit_once("?start=").unwrap().1.to_owned();
    let mut bot = Bot::open(&paths).unwrap();
    bot.handle(&msg(1, &format!("/start {token}")), NOW)
        .unwrap();
    (paths, bot)
}

fn gmail() -> Mailbox<'static> {
    Mailbox {
        address: "owner@gmail.com",
        imap_server: "imap.gmail.com:993",
        password: "app-password",
    }
}

fn hello(key: &SigningKey, os: &str) -> JoinHello {
    JoinHello::sign(key, DeviceId::new(), "OFFICE-PC", os, "11", "1.2.0", NOW).unwrap()
}

fn known(bot: &Bot) -> std::collections::HashMap<String, KnownKey> {
    bot.join_keys(0).into_iter().collect()
}

#[test]
fn the_right_code_pairs_and_approves_the_device_as_joined() {
    let (paths, mut bot) = setup();
    let key = generate_signing_key().unwrap();
    let h = hello(&key, "macos");
    let joined = bot.join_device(&h, &gmail(), NOW + 1).unwrap().unwrap();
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
    assert_eq!(c.mail_address, "owner@gmail.com");
    assert_eq!(c.smtp_server, "smtp.gmail.com:465");
    assert_eq!(c.mail_password, "app-password");
    assert_eq!(c.relay_url, None);
    // The same key cannot pair twice.
    assert!(bot.join_device(&h, &gmail(), NOW + 2).unwrap().is_err());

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
    let (_, new) = bot.controller_keys();
    let new = new.expect("a change is open");
    let key = generate_signing_key().unwrap();
    let h = hello(&key, "windows");
    let joined = bot.join_device(&h, &gmail(), NOW + 1).unwrap().unwrap();
    assert_eq!(joined.config.controller_key, key_to_text(&new));
    let rec = bot.state.registry.get(h.device_id).unwrap();
    assert_eq!(
        rec.controller_key.as_deref(),
        Some(key_to_text(&new).as_str())
    );
    assert!(!joined.note.contains("Screen Recording"));
}

#[test]
fn a_mailbox_other_than_gmail_is_refused_before_pairing() {
    let (_paths, mut bot) = setup();
    let key = generate_signing_key().unwrap();
    let h = hello(&key, "linux");
    let other = Mailbox {
        address: "owner@example.com",
        imap_server: "imap.example.com:993",
        password: "pw",
    };
    let refused = bot.join_device(&h, &other, NOW).unwrap();
    assert_eq!(refused.err().as_deref(), Some(NOT_GMAIL));
    assert!(bot.state.registry.get(h.device_id).is_none());
}

#[test]
fn a_joined_device_that_lost_its_answer_gets_its_settings_again() {
    let (_paths, mut bot) = setup();
    let key = generate_signing_key().unwrap();
    let h = hello(&key, "windows");
    bot.join_device(&h, &gmail(), NOW).unwrap().unwrap();

    let mut store = JoinStore::new("devicemesh_test_bot");
    store.set_known(known(&bot));
    // A new hello with the same key and Device ID, after the done join expired.
    let again = JoinHello::sign(
        &key,
        h.device_id,
        "OFFICE-PC",
        "windows",
        "11",
        "1.2.0",
        NOW + 1,
    )
    .unwrap();
    let t = store.hello(again, NOW + 1).unwrap();
    let view = store.view(&t.token).unwrap();
    assert_eq!(view.claim, Some(Claim::Rejoin { tenant: 0 }));
    let w = JoinWait::sign(&key, &t.token, None, NOW + 2).unwrap();
    assert_eq!(store.wait(&w, NOW + 2), WaitStep::Approve);
    let config = bot.rejoin_config(&view.hello, &gmail()).unwrap();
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
    let reply = bot.handle(&msg(2, "/pair"), NOW).unwrap().unwrap().1;
    let word = reply
        .split_whitespace()
        .find(|w| w.starts_with("dm1-") || w.starts_with("dm2-"))
        .unwrap();
    let code = PairingCode::decode(word).unwrap();
    let key = generate_signing_key().unwrap();
    let (env, id) = code_request(&code, &key);
    bot.accept_pair(&env, NOW + 1).unwrap().unwrap();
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
    assert!(bot.rejoin_config(&view_hello, &gmail()).is_err());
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
    let joined = bot
        .join_device(&view.hello, &gmail(), NOW + 2)
        .unwrap()
        .unwrap();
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
fn pair_and_help_lead_with_the_qr_way_only_in_live_mode() {
    let (_paths, mut bot) = setup();
    let plain = bot.handle(&msg(2, "/pair"), NOW).unwrap().unwrap().1;
    assert!(
        plain.starts_with("Pairing code for one new device."),
        "{plain}"
    );
    // The code itself is random base64url and may hold the letters QR.
    assert!(!plain.contains("A QR code shows"), "{plain}");
    let help = bot.handle(&msg(3, "/help"), NOW).unwrap().unwrap().1;
    assert!(help.contains("/pair: create a code"), "{help}");
    assert!(bot.app_snapshot(NOW).get("jp").is_none());

    bot.live_page = Some("https://home.tail1.ts.net/app/?api=x&k=y".into());
    bot.join_url = Some("https://home.tail1.ts.net".into());
    let live = bot.handle(&msg(4, "/pair"), NOW).unwrap().unwrap().1;
    assert!(live.starts_with("Pair a new device:"), "{live}");
    assert!(
        live.contains("sudo devicemesh-pair --bot https://home.tail1.ts.net"),
        "{live}"
    );
    assert!(live.contains("-Bot https://home.tail1.ts.net"), "{live}");
    let qr = live.find("Scan it with your phone camera").unwrap();
    let code = live.find("dm1-").or_else(|| live.find("dm2-")).unwrap();
    assert!(qr < code, "{live}");
    assert!(matches!(bot.take_keys(), Keys::Copy(_)));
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
        assert!(!t.starts_with("Pair a new device:"), "{t}");
    }
}

/// An agent of 1.4.0 or newer on a bot with a relay gets no mailbox settings: its events go
/// straight to the bot. It needs no Gmail either. An older agent still gets them, and once the bot
/// has no mailbox password it is refused before pairing.
#[test]
fn a_new_agent_on_a_relay_gets_no_mail_settings_and_an_old_one_needs_the_mailbox() {
    let (_paths, mut bot) = setup();
    bot.relay = Some("https://relay.example.com/".parse().unwrap());
    let other = Mailbox {
        address: "owner@example.com",
        imap_server: "imap.example.com:993",
        password: "pw",
    };
    let key = generate_signing_key().unwrap();
    let new = JoinHello::sign(&key, DeviceId::new(), "PC", "linux", "1", "1.4.0", NOW).unwrap();
    let joined = bot.join_device(&new, &other, NOW).unwrap().unwrap();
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
    let again = bot.rejoin_config(&new, &other).unwrap();
    assert!(again.mail_password.is_empty());

    // An older agent: the mailbox, and Gmail, as before.
    let old_key = generate_signing_key().unwrap();
    let old =
        JoinHello::sign(&old_key, DeviceId::new(), "PC2", "linux", "1", "1.3.0", NOW).unwrap();
    assert_eq!(
        bot.join_device(&old, &other, NOW).unwrap().err().as_deref(),
        Some(NOT_GMAIL)
    );
    let joined = bot.join_device(&old, &gmail(), NOW).unwrap().unwrap();
    assert_eq!(joined.config.mail_password, "app-password");
    // Mail off on the bot: an older agent is refused, nothing is paired.
    let off = Mailbox {
        password: "",
        ..gmail()
    };
    let older_key = generate_signing_key().unwrap();
    let older = JoinHello::sign(
        &older_key,
        DeviceId::new(),
        "PC3",
        "linux",
        "1",
        "1.3.0",
        NOW,
    )
    .unwrap();
    assert_eq!(
        bot.join_device(&older, &off, NOW).unwrap().err().as_deref(),
        Some(devicemesh_bot::join::UPDATE_AGENT)
    );
    assert!(bot.state.registry.get(older.device_id).is_none());
    // Without a relay a new agent needs the mailbox too.
    bot.relay = None;
    assert_eq!(
        bot.join_mail("1.4.0", &off),
        Err(devicemesh_bot::join::UPDATE_AGENT)
    );
    assert_eq!(
        bot.join_mail("1.4.0", &gmail()),
        Ok(Some("smtp.gmail.com:465"))
    );
}
