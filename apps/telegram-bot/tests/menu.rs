#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The button menu in the chat (ADR 0025).

use devicemesh_bot::menu::{Act, MenuView, Tap};
use devicemesh_bot::registry::AuthState;
use devicemesh_bot::telegram::Update;
use devicemesh_bot::*;
use devicemesh_protocol::*;
use devicemesh_release::Version;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

const NOW: u64 = 1_800_000_000_000;
const OWNER: i64 = 111;
const STRANGER: i64 = 222;
const MENU_MSG: i64 = 77;

fn temp_dir() -> PathBuf {
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "dm-botmenu-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn msg(id: i64, text: &str) -> Update {
    serde_json::from_value(serde_json::json!({
        "update_id": id,
        "message": {
            "message_id": 1,
            "from": { "id": OWNER },
            "chat": { "id": OWNER, "type": "private" },
            "text": text
        }
    }))
    .unwrap()
}

fn press(id: i64, from: i64, chat: i64, kind: &str, data: &str) -> Update {
    serde_json::from_value(serde_json::json!({
        "update_id": id,
        "callback_query": {
            "id": format!("cb{id}"),
            "from": { "id": from },
            "message": {
                "message_id": MENU_MSG,
                "chat": { "id": chat, "type": kind },
                "date": 0
            },
            "data": data
        }
    }))
    .unwrap()
}

struct T {
    bot: Bot,
    n: i64,
}

impl T {
    fn new() -> Self {
        let paths = Paths::new(temp_dir());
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
        let mut bot = Bot::open(&paths).unwrap();
        bot.handle(&msg(1, &format!("/start {token}")), NOW)
            .unwrap();
        Self { bot, n: 1 }
    }

    fn say(&mut self, text: &str) -> String {
        self.n += 1;
        self.bot.handle(&msg(self.n, text), NOW).unwrap().unwrap().1
    }

    /// One owner press at `at`. Returns the chat reply and the menu view.
    fn tap_at(&mut self, tap: Tap, at: u64) -> (Option<String>, Option<MenuView>) {
        self.n += 1;
        let reply = self
            .bot
            .handle(&press(self.n, OWNER, OWNER, "private", &tap.data()), at)
            .unwrap();
        let mut taps = self.bot.take_taps();
        assert_eq!(taps.len(), 1);
        let t = taps.remove(0);
        assert_eq!(t.callback_id, format!("cb{}", self.n));
        if let Some(v) = &t.view {
            assert_eq!((v.chat_id, v.message_id), (OWNER, MENU_MSG));
        }
        (reply.map(|r| r.1), t.view)
    }

    fn tap(&mut self, tap: Tap) -> MenuView {
        self.tap_at(tap, NOW).1.unwrap()
    }

    fn pending(&mut self, alias: &str) -> (DeviceId, SigningKey) {
        let reply = self.say("/pair");
        let word = reply.split_whitespace().find(|w| w.starts_with("dm1-"));
        let code = PairingCode::decode(word.unwrap()).unwrap();
        let key = generate_signing_key().unwrap();
        let id = DeviceId::new();
        let req = PairRequest {
            pairing_id: code.pairing_id,
            owner_id: code.owner_id,
            device_id: id,
            device_public_key: key_to_text(&key.verifying_key()),
            alias: alias.into(),
            os: "windows".into(),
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
        self.bot.accept_pair(&env, NOW + 1).unwrap().unwrap();
        (id, key)
    }

    fn approved(&mut self, alias: &str) -> DeviceId {
        let (id, _) = self.pending(alias);
        self.say(&format!("/approve {id}"));
        id
    }

    fn auth(&self, id: DeviceId) -> Option<AuthState> {
        self.bot.state.registry.get(id).map(|d| d.auth)
    }
}

fn buttons(keys: &Keys) -> Vec<(String, String)> {
    match keys {
        Keys::Inline(rows) => rows.iter().flatten().cloned().collect(),
        other => panic!("not inline: {other:?}"),
    }
}

fn data_of(keys: &Keys, label: &str) -> String {
    buttons(keys)
        .into_iter()
        .find(|(l, _)| l == label)
        .unwrap_or_else(|| panic!("no {label} in {keys:?}"))
        .1
}

#[test]
fn every_button_round_trips_in_64_bytes_and_other_data_is_refused() {
    let id = DeviceId::new();
    let viewer = generate_signing_key().unwrap().verifying_key();
    let mut taps = vec![
        Tap::Home,
        Tap::Pair,
        Tap::Device(id),
        Tap::Desktop(id),
        Tap::DesktopYes(id, u64::MAX),
        Tap::DesktopYes(id, 0),
        Tap::DesktopNo,
        Tap::ViewerYes(viewer),
        Tap::ViewerNo,
    ];
    for (op, probe) in [
        (Op::Status, false),
        (Op::Uptime, false),
        (Op::NetDiag, false),
        (Op::PublicIp, false),
        (Op::Uptime, true),
    ] {
        taps.push(Tap::Read(op, probe, id));
    }
    for act in [
        Act::Power(Op::Restart),
        Act::Power(Op::Shutdown),
        Act::Power(Op::RotateKey),
        Act::Power(Op::Update(Version::parse("0.3.0").unwrap())),
        Act::Power(Op::Update(
            Version::parse("4294967295.4294967295.1").unwrap(),
        )),
        Act::Approve,
        Act::Revoke,
    ] {
        taps.push(Tap::Ask(act, id));
        taps.push(Tap::Yes(act, id));
    }
    for t in taps {
        let data = t.data();
        assert!(data.len() <= 64, "{data}");
        assert_eq!(Tap::parse(&data), Some(t), "{data}");
    }
    let upper = format!("d:{}", id.to_string().to_uppercase());
    for bad in [
        "",
        "m:",
        "x",
        "d:",
        "d:not-an-id",
        upper.as_str(),
        &format!("r:z:{id}"),
        &format!("y:s:{id}"),
        &format!("a:r:{id}:more"),
        &format!("r:s:{id} "),
        &format!("a:u:{id}"),
        &format!("a:u0.3:{id}"),
        &format!("a:uv0.3.0:{id}"),
        &format!("xy:{id}:ABCD000000000000"),
        &format!("xy:{id}:abcd"),
        &format!("xy:{id}:+bcd000000000000"),
        "xn:x",
        &format!("x:{id}:more"),
    ] {
        assert_eq!(Tap::parse(bad), None, "{bad:?}");
    }
}

#[test]
fn menu_and_start_show_each_device_with_pair_and_refresh() {
    let mut t = T::new();
    let empty = t.say("/menu");
    assert!(empty.starts_with("No devices yet"), "{empty}");
    let a = t.approved("OFFICE-PC");
    let (p, _) = t.pending("NEW-PC");

    for cmd in ["/menu", "/start"] {
        let text = t.say(cmd);
        assert!(
            text.starts_with("DeviceMesh: 2 devices, 1 waiting for approval."),
            "{text}"
        );
        let keys = t.bot.take_keys();
        let b = buttons(&keys);
        assert_eq!(b.len(), 4, "{b:?}");
        assert!(b.contains(&(
            "NEW-PC · waiting for approval".into(),
            Tap::Device(p).data()
        )));
        assert!(
            b.iter()
                .any(|(l, d)| l.starts_with("OFFICE-PC · seen") && *d == Tap::Device(a).data())
        );
        assert_eq!(data_of(&keys, "Pair a device"), "p");
        assert_eq!(data_of(&keys, "Refresh"), "m");
    }
}

#[test]
fn only_the_owner_in_the_private_chat_can_press() {
    let mut t = T::new();
    let a = t.approved("OFFICE-PC");
    let data = Tap::Read(Op::Status, false, a).data();
    let ignored = t.bot.ignored;
    for (i, (from, chat, kind)) in [
        (STRANGER, STRANGER, "private"),
        (OWNER, -100, "group"),
        (OWNER, STRANGER, "private"),
    ]
    .into_iter()
    .enumerate()
    {
        let r = t
            .bot
            .handle(&press(100 + i as i64, from, chat, kind, &data), NOW)
            .unwrap();
        assert!(r.is_none());
    }
    assert_eq!(t.bot.ignored, ignored + 3);
    assert!(t.bot.take_taps().is_empty());
    assert!(t.bot.take_dials().is_empty());
}

#[test]
fn read_buttons_dial_an_approved_device_only() {
    let mut t = T::new();
    let a = t.approved("OFFICE-PC");
    let (p, _) = t.pending("NEW-PC");

    let view = t.tap(Tap::Device(a));
    assert!(
        view.text.starts_with("OFFICE-PC\nOS: windows"),
        "{}",
        view.text
    );
    assert!(view.text.contains(&format!("Device ID: {a}")));
    assert!(!view.text.contains("Fingerprint"));
    let status = data_of(&view.keys, "Status");
    let connect = data_of(&view.keys, "Connection test");
    assert_eq!(data_of(&view.keys, "« All devices"), "m");

    for (data, op, probe) in [(status, Op::Status, false), (connect, Op::Uptime, true)] {
        let (reply, view) = t.tap_at(Tap::parse(&data).unwrap(), NOW);
        assert!(reply.is_none() && view.is_none());
        let dials = t.bot.take_dials();
        assert_eq!(dials.len(), 1);
        assert_eq!(
            (dials[0].target.device_id, dials[0].op, dials[0].probe),
            (a, op, probe)
        );
    }

    // A pending device shows Approve and Reject, and gets no command from an old button.
    let view = t.tap(Tap::Device(p));
    assert!(view.text.contains("Fingerprint: "), "{}", view.text);
    let labels: Vec<_> = buttons(&view.keys).into_iter().map(|b| b.0).collect();
    assert_eq!(labels, ["Approve", "Reject", "« All devices"]);
    let view = t.tap(Tap::Read(Op::Status, false, p));
    assert!(
        view.text.starts_with("Only an approved device"),
        "{}",
        view.text
    );
    assert!(t.bot.take_dials().is_empty());
}

#[test]
fn restart_runs_only_after_a_fresh_yes_for_that_device_and_step() {
    let mut t = T::new();
    let a = t.approved("OFFICE-PC");
    let b = t.approved("HOME-PC");
    let restart = Act::Power(Op::Restart);

    // Yes with no question does nothing.
    let view = t.tap(Tap::Yes(restart, a));
    assert!(
        view.text.starts_with("This question expired"),
        "{}",
        view.text
    );
    assert!(t.bot.take_dials().is_empty());

    let ask = t.tap(Tap::Ask(restart, a));
    assert!(ask.text.starts_with("Restart OFFICE-PC?"), "{}", ask.text);
    assert!(ask.text.ends_with("This question works for 2 minutes."));
    assert_eq!(
        data_of(&ask.keys, "Yes, restart"),
        Tap::Yes(restart, a).data()
    );
    assert_eq!(data_of(&ask.keys, "Cancel"), Tap::Device(a).data());
    assert!(t.bot.take_dials().is_empty());

    // Yes for another device or another step spends the question.
    t.tap(Tap::Yes(restart, b));
    t.tap(Tap::Yes(restart, a));
    t.tap(Tap::Ask(restart, a));
    t.tap(Tap::Yes(Act::Power(Op::Shutdown), a));
    assert!(t.bot.take_dials().is_empty());

    // Too late.
    t.tap(Tap::Ask(restart, a));
    let (_, late) = t.tap_at(Tap::Yes(restart, a), NOW + CONFIRM_TTL_MS + 1);
    assert!(late.unwrap().text.starts_with("This question expired"));
    assert!(t.bot.take_dials().is_empty());

    t.tap(Tap::Ask(restart, a));
    let done = t.tap(Tap::Yes(restart, a));
    assert!(done.text.starts_with("Sent to OFFICE-PC."), "{}", done.text);
    let dials = t.bot.take_dials();
    assert_eq!(dials.len(), 1);
    assert_eq!((dials[0].target.device_id, dials[0].op), (a, Op::Restart));
    // The same Yes again does nothing.
    t.tap(Tap::Yes(restart, a));
    assert!(t.bot.take_dials().is_empty());
}

#[test]
fn the_update_button_shows_only_a_newer_release_and_runs_its_version() {
    let mut t = T::new();
    let a = t.approved("OFFICE-PC");
    let label = "Update to 0.3.0";
    let has = |view: &MenuView| {
        buttons(&view.keys)
            .iter()
            .any(|(l, _)| l.starts_with("Update"))
    };

    // No release seen yet, or none newer than the agent's 0.1.0.
    assert!(!has(&t.tap(Tap::Device(a))));
    t.bot.latest_release = Version::parse("0.1.0");
    assert!(!has(&t.tap(Tap::Device(a))));

    let v = Version::parse("0.3.0").unwrap();
    t.bot.latest_release = Some(v);
    let view = t.tap(Tap::Device(a));
    let update = Act::Power(Op::Update(v));
    assert_eq!(data_of(&view.keys, label), Tap::Ask(update, a).data());

    let ask = t.tap(Tap::Ask(update, a));
    assert!(
        ask.text.starts_with("Update OFFICE-PC to 0.3.0?"),
        "{}",
        ask.text
    );
    assert!(ask.text.contains("It runs 0.1.0 now"), "{}", ask.text);
    // A Yes for another version spends the question.
    let other = Act::Power(Op::Update(Version::parse("0.4.0").unwrap()));
    t.tap(Tap::Yes(other, a));
    assert!(t.bot.take_dials().is_empty());

    t.tap(Tap::Ask(update, a));
    let done = t.tap(Tap::Yes(update, a));
    assert!(done.text.starts_with("Sent to OFFICE-PC."), "{}", done.text);
    let dials = t.bot.take_dials();
    assert_eq!(dials.len(), 1);
    assert_eq!(dials[0].op, Op::Update(v));
}

#[test]
fn approve_shows_the_fingerprint_and_revoke_needs_a_yes_too() {
    let mut t = T::new();
    let (p, key) = t.pending("NEW-PC");

    // A step that does not fit the state is refused before the question.
    let view = t.tap(Tap::Ask(Act::Power(Op::Restart), p));
    assert!(
        view.text.starts_with("This step does not fit"),
        "{}",
        view.text
    );

    let ask = t.tap(Tap::Ask(Act::Approve, p));
    assert!(
        ask.text.contains(&fingerprint(&key.verifying_key())),
        "{}",
        ask.text
    );
    assert_eq!(t.auth(p), Some(AuthState::Pending));
    let done = t.tap(Tap::Yes(Act::Approve, p));
    assert!(done.text.starts_with("Approved NEW-PC."), "{}", done.text);
    assert_eq!(t.auth(p), Some(AuthState::Authorized));

    t.tap(Tap::Ask(Act::Revoke, p));
    assert_eq!(t.auth(p), Some(AuthState::Authorized));
    let done = t.tap(Tap::Yes(Act::Revoke, p));
    assert!(done.text.starts_with("Revoked NEW-PC."), "{}", done.text);
    assert_eq!(t.auth(p), Some(AuthState::Revoked));
    // A revoked device has only the way back.
    let labels: Vec<_> = buttons(&done.keys).into_iter().map(|b| b.0).collect();
    assert_eq!(labels, ["« All devices"]);
}

#[test]
fn pair_sends_the_code_as_a_new_message_and_old_buttons_show_the_list() {
    let mut t = T::new();
    let (reply, view) = t.tap_at(Tap::Pair, NOW);
    assert!(view.is_none());
    assert!(reply.unwrap().contains("dm1-"));
    assert!(matches!(t.bot.take_keys(), Keys::Copy(_)));

    t.n += 1;
    t.bot
        .handle(&press(t.n, OWNER, OWNER, "private", "old-button"), NOW)
        .unwrap();
    let tap = t.bot.take_taps().remove(0);
    assert_eq!(
        tap.notice.as_deref(),
        Some("This button is from an older menu.")
    );
    assert!(tap.view.unwrap().text.starts_with("No devices yet"));
}

#[test]
fn a_press_seen_before_a_crash_is_not_handled_again() {
    let mut t = T::new();
    let a = t.approved("OFFICE-PC");
    t.n += 1;
    let p = press(
        t.n,
        OWNER,
        OWNER,
        "private",
        &Tap::Read(Op::Status, false, a).data(),
    );
    t.bot.handle(&p, NOW).unwrap();
    assert_eq!(t.bot.take_dials().len(), 1);
    t.bot.handle(&p, NOW).unwrap();
    assert!(t.bot.take_dials().is_empty());
}
