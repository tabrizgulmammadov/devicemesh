#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The button menu in the chat (ADR 0025).

mod common;

use common::{OWNER, buttons, data_of, msg, temp_dir};
use devicemesh_bot::menu::{Act, MenuView, Tap};
use devicemesh_bot::registry::AuthState;
use devicemesh_bot::telegram::Update;
use devicemesh_bot::*;
use devicemesh_protocol::*;
use devicemesh_release::Version;

const NOW: u64 = 1_800_000_000_000;
const STRANGER: i64 = 222;
const MENU_MSG: i64 = 77;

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
        let paths = Paths::new(temp_dir("botmenu"));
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
        let code = common::code_of(&self.bot);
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
        common::accept(&mut self.bot, &env, NOW + 1)
            .unwrap()
            .unwrap();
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

#[test]
fn every_button_round_trips_in_64_bytes_and_other_data_is_refused() {
    let id = DeviceId::new();
    let viewer = generate_signing_key().unwrap().verifying_key();
    let mut taps = vec![
        Tap::Home,
        Tap::Pair,
        Tap::Device(id),
        Tap::Refresh(id),
        Tap::Desktop(id),
        Tap::DesktopYes(id, u64::MAX),
        Tap::DesktopYes(id, 0),
        Tap::DesktopNo,
        Tap::ViewerYes(viewer),
        Tap::ViewerNo,
        Tap::BotUpdate(Version::parse("0.3.0").unwrap()),
        Tap::BotUpdate(Version::parse("4294967295.4294967295.4294967295").unwrap()),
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
        Act::Delete,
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
        "b",
        "b:",
        "b:0.3",
        "b:v0.3.0",
        "b:0.3.0:x",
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

/// ADR 0030: with a Mini App page, `/start` and any other text point only to the page.
/// `/menu` and `/help` stay as the typed fallback.
#[test]
fn with_a_page_start_and_other_text_show_only_the_app_button() {
    let mut t = T::new();
    t.bot.app = true;
    t.approved("OFFICE-PC");
    for text in ["/start", "hello", "/nosuchcommand"] {
        assert_eq!(
            t.say(text),
            app_only(false, devicemesh_bot::i18n::Lang::En),
            "{text}"
        );
        assert_eq!(t.bot.take_keys(), Keys::App, "{text}");
    }
    assert!(t.say("/help").starts_with("DeviceMesh bot."));
    let menu = t.say("/menu");
    assert!(menu.starts_with("DeviceMesh: 1 devices"), "{menu}");
    assert!(matches!(t.bot.take_keys(), Keys::Inline(_)));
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
    // Near the top: next to the agent's version, and the first row of buttons.
    assert!(
        view.text.contains("\nAgent: 0.1.0 (0.3.0 is out)\n"),
        "{}",
        view.text
    );
    assert_eq!(buttons(&view.keys)[0].0, label);
    t.bot
        .set_lang(devicemesh_bot::i18n::Lang::Az, true)
        .unwrap();
    let az = t.tap(Tap::Device(a));
    assert!(
        az.text.contains("\nAgent: 0.1.0 (0.3.0 çıxıb)\n"),
        "{}",
        az.text
    );
    assert_eq!(buttons(&az.keys)[0].0, "0.3.0 versiyasına yenilə");
    t.bot
        .set_lang(devicemesh_bot::i18n::Lang::En, true)
        .unwrap();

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
fn approve_shows_the_fingerprint_and_delete_needs_a_yes_too() {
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

    let ask = t.tap(Tap::Ask(Act::Delete, p));
    assert!(ask.text.starts_with("Delete NEW-PC?"), "{}", ask.text);
    assert!(
        ask.text.contains("another Telegram account"),
        "{}",
        ask.text
    );
    assert_eq!(buttons(&ask.keys)[0].0, "Yes, delete");
    assert_eq!(t.auth(p), Some(AuthState::Authorized));
    let asked = t.tap(Tap::Yes(Act::Delete, p));
    assert!(asked.text.starts_with("Deleting NEW-PC."), "{}", asked.text);
    // The device is asked to forget its pairing first; the record stays until it answers.
    let mut dials = t.bot.take_dials();
    assert_eq!(dials.len(), 1);
    let unpair = dials.remove(0);
    assert_eq!((unpair.op, unpair.target.device_id), (Op::Unpair, p));
    assert_eq!(unpair.menu, Some((OWNER, MENU_MSG)));
    assert_eq!(t.auth(p), Some(AuthState::Authorized));
    let offline = Err(dial::DialError::Unreachable("x".into()));
    let reply = t.bot.finish_dial(&unpair, offline, NOW).unwrap();
    assert!(reply.is_empty(), "the menu page shows it: {reply}");
    let mut redraws = t.bot.take_redraws();
    assert_eq!(redraws.len(), 1);
    let done = redraws.remove(0);
    assert_eq!((done.chat_id, done.message_id), (OWNER, MENU_MSG));
    assert!(
        done.text.starts_with("Deleted NEW-PC from the bot."),
        "{}",
        done.text
    );
    assert_eq!(t.auth(p), None);
    // The device is gone: the page is the device list, without it.
    let labels: Vec<_> = buttons(&done.keys).into_iter().map(|b| b.0).collect();
    assert!(!labels.iter().any(|l| l.contains("NEW-PC")), "{labels:?}");
    assert!(!labels.contains(&"« All devices".to_owned()), "{labels:?}");
    // A second Yes finds nothing to delete.
    let again = t.tap(Tap::Yes(Act::Delete, p));
    assert!(!again.text.contains("Deleted"), "{}", again.text);
}

#[test]
fn reject_deletes_a_pending_device_after_a_yes() {
    let mut t = T::new();
    let (p, _) = t.pending("NEW-PC");
    let view = t.tap(Tap::Device(p));
    let labels: Vec<_> = buttons(&view.keys).into_iter().map(|b| b.0).collect();
    assert!(labels.contains(&"Reject".to_owned()), "{labels:?}");
    let ask = t.tap(Tap::Ask(Act::Delete, p));
    assert!(ask.text.starts_with("Reject NEW-PC?"), "{}", ask.text);
    assert_eq!(buttons(&ask.keys)[0].0, "Yes, reject");
    assert_eq!(t.auth(p), Some(AuthState::Pending));
    let done = t.tap(Tap::Yes(Act::Delete, p));
    assert!(
        done.text.starts_with("Deleted NEW-PC from the bot."),
        "{}",
        done.text
    );
    assert_eq!(t.auth(p), None);
}

#[test]
fn an_approved_device_has_a_delete_button() {
    let mut t = T::new();
    let (p, _) = t.pending("NEW-PC");
    t.tap(Tap::Ask(Act::Approve, p));
    t.tap(Tap::Yes(Act::Approve, p));
    let view = t.tap(Tap::Device(p));
    let labels: Vec<_> = buttons(&view.keys).into_iter().map(|b| b.0).collect();
    assert!(labels.contains(&"Delete".to_owned()), "{labels:?}");
    assert!(!labels.contains(&"Revoke".to_owned()), "{labels:?}");
    // The button keeps the callback data of the older Revoke, so an older menu still works.
    assert_eq!(Tap::Ask(Act::Delete, p).data(), format!("a:v:{p}"));
}

#[test]
fn pair_sends_the_steps_as_a_new_message_and_old_buttons_show_the_list() {
    let mut t = T::new();
    let (reply, view) = t.tap_at(Tap::Pair, NOW);
    assert!(view.is_none());
    assert!(reply.unwrap().contains("relay"));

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

fn display(sessions: Vec<DisplaySession>, cards: Option<u32>, outputs: Option<u32>) -> DisplayInfo {
    DisplayInfo::new(true, sessions, cards, outputs)
}

fn x11_1080p() -> DisplaySession {
    DisplaySession {
        kind: DisplayKind::X11,
        monitors: 1,
        largest: Some(ScreenSize {
            width: 1920,
            height: 1080,
        }),
        session: None,
        screens: Vec::new(),
    }
}

/// The answer of the agent to a dial, with a display report in its `Hello`.
fn answer_with(d: &Dial, seq: u64, info: Option<DisplayInfo>) -> dial::Answer {
    dial::Answer {
        result: OpResult {
            command_id: d.command_id,
            device_id: d.target.device_id,
            op: d.op,
            seq,
            state: OpState::Completed {
                output: Some("LAPTOP: online\nUptime: 5 m".into()),
            },
            at: NOW,
            run_id: None,
            output_cut: None,
        },
        unacked: Vec::new(),
        seq,
        agent_version: "0.1.0".into(),
        display: info,
        relay_url: None,
        nics: Vec::new(),
        path: dial::Path::Unknown,
        rtt_ms: 0,
    }
}

#[test]
fn the_device_page_shows_the_display_from_hello_and_refresh_redraws_it() {
    let mut t = T::new();
    let id = t.approved("LAPTOP");
    let page = t.tap(Tap::Device(id));
    assert!(
        page.text
            .contains("Display: not reported yet. Tap Refresh."),
        "{}",
        page.text
    );
    let refresh = data_of(&page.keys, "Refresh");
    assert_eq!(Tap::parse(&refresh), Some(Tap::Refresh(id)));
    assert!(data_of(&page.keys, "« All devices").starts_with('m'));

    // Refresh: Status now, and the page says it is asking.
    let (reply, view) = t.tap_at(Tap::Refresh(id), NOW);
    assert_eq!(reply, None);
    let view = view.unwrap();
    assert!(view.text.starts_with("Asking LAPTOP…"), "{}", view.text);
    let mut dials = t.bot.take_dials();
    assert_eq!(dials.len(), 1);
    let d = dials.remove(0);
    assert_eq!((d.op, d.menu), (Op::Status, Some((OWNER, MENU_MSG))));

    // The answer redraws the page in place, with no new chat message.
    let info = display(vec![x11_1080p()], Some(1), Some(1));
    let text = t
        .bot
        .finish_dial(
            &d,
            Ok(answer_with(&d, 50, Some(info.clone()))),
            NOW + 300_000,
        )
        .unwrap();
    assert_eq!(text, "");
    let mut redraws = t.bot.take_redraws();
    assert_eq!(redraws.len(), 1);
    let v = redraws.remove(0);
    assert_eq!((v.chat_id, v.message_id), (OWNER, MENU_MSG));
    assert!(
        v.text.starts_with("LAPTOP status:\nLAPTOP: online"),
        "{}",
        v.text
    );
    assert!(
        v.text.contains(
            "Display: 1 session with a screen (X11: 1 monitor 1920x1080), seen just now\n\
             Remote desktop: on"
        ),
        "{}",
        v.text
    );
    assert!(data_of(&v.keys, "Refresh").starts_with("f:"));
    let stored = t
        .bot
        .state
        .registry
        .get(id)
        .unwrap()
        .display
        .clone()
        .unwrap();
    assert_eq!(
        (stored.info, stored.seq, stored.at),
        (info, 50, NOW + 300_000)
    );

    // Five minutes later the page says how old it is; the list shows the marker.
    let page = t.tap_at(Tap::Device(id), NOW + 600_000).1.unwrap();
    assert!(page.text.contains("seen 5 min ago"), "{}", page.text);
    let home = t.tap_at(Tap::Home, NOW + 600_000).1.unwrap();
    assert!(
        buttons(&home.keys)
            .iter()
            .any(|(l, _)| l.starts_with("LAPTOP · seen") && l.ends_with(" · screen")),
        "{:?}",
        home.keys
    );
    assert!(t.say("/devices").ends_with("approved  screen"));
}

#[test]
fn an_older_hello_or_one_without_display_keeps_the_stored_report() {
    let mut t = T::new();
    let id = t.approved("SERVER");
    t.tap(Tap::Refresh(id));
    let d = t.bot.take_dials().remove(0);
    let headless = display(vec![], Some(0), Some(0));
    t.bot
        .finish_dial(&d, Ok(answer_with(&d, 40, Some(headless.clone()))), NOW)
        .unwrap();
    t.bot.take_redraws();
    // An older `seq` and a Hello of an older agent change nothing.
    t.tap_at(Tap::Read(Op::Status, false, id), NOW);
    let d = t.bot.take_dials().remove(0);
    assert_eq!(d.menu, None);
    let text = t
        .bot
        .finish_dial(
            &d,
            Ok(answer_with(
                &d,
                30,
                Some(display(vec![x11_1080p()], None, None)),
            )),
            NOW + 1,
        )
        .unwrap();
    assert!(text.starts_with("SERVER status:"), "{text}");
    assert!(t.bot.take_redraws().is_empty());
    t.tap_at(Tap::Read(Op::Status, false, id), NOW);
    let d = t.bot.take_dials().remove(0);
    t.bot
        .finish_dial(&d, Ok(answer_with(&d, 60, None)), NOW + 2)
        .unwrap();
    let stored = t
        .bot
        .state
        .registry
        .get(id)
        .unwrap()
        .display
        .clone()
        .unwrap();
    assert_eq!((stored.info, stored.seq), (headless, 40));
    let page = t.tap(Tap::Device(id));
    assert!(
        page.text.contains(
            "Display: none (headless: no graphical session, no graphics device, no monitor), seen"
        ),
        "{}",
        page.text
    );
    let home = t.tap(Tap::Home);
    assert!(
        buttons(&home.keys)
            .iter()
            .any(|(l, _)| l.starts_with("SERVER · seen") && l.ends_with(" · no screen")),
        "{:?}",
        home.keys
    );
}

#[test]
fn a_failed_refresh_shows_why_on_the_page_and_other_states_only_redraw() {
    let mut t = T::new();
    let id = t.approved("PC");
    t.tap(Tap::Refresh(id));
    let d = t.bot.take_dials().remove(0);
    let text = t
        .bot
        .finish_dial(
            &d,
            Err(dial::DialError::Unreachable("connect: timed out".into())),
            NOW,
        )
        .unwrap();
    assert_eq!(text, "");
    let v = t.bot.take_redraws().remove(0);
    assert!(v.text.starts_with("PC"), "{}", v.text);
    assert!(v.text.contains("connect: timed out"), "{}", v.text);
    assert!(v.text.contains("Display: not reported yet"), "{}", v.text);

    // A pending device has no Refresh, and a stale Refresh press only redraws its page.
    let (pending, _) = t.pending("NEW");
    let page = t.tap(Tap::Device(pending));
    assert!(!buttons(&page.keys).iter().any(|(l, _)| l == "Refresh"));
    assert!(!page.text.contains("Display:"), "{}", page.text);
    let again = t.tap(Tap::Refresh(pending));
    assert!(again.text.starts_with("NEW"), "{}", again.text);
    assert!(t.bot.take_dials().is_empty());
}

#[test]
fn the_mini_app_snapshot_carries_the_screen_marker_only_when_known() {
    let mut t = T::new();
    let shown = t.approved("SHOWN");
    let unknown = t.approved("UNKNOWN");
    t.tap(Tap::Refresh(shown));
    let d = t.bot.take_dials().remove(0);
    t.bot
        .finish_dial(
            &d,
            Ok(answer_with(
                &d,
                9,
                Some(display(vec![x11_1080p()], None, None)),
            )),
            NOW,
        )
        .unwrap();
    let snap = t.bot.app_snapshot(NOW);
    let of = |id: DeviceId| {
        snap["d"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["id"] == serde_json::json!(id))
            .unwrap()
            .clone()
    };
    assert_eq!(of(shown)["x"], "screen");
    assert!(of(unknown)["x"].is_null());
}

#[test]
fn the_bot_update_button_shows_a_newer_release_and_asks_for_its_version() {
    let mut t = T::new();
    let has = |view: &MenuView| {
        buttons(&view.keys)
            .iter()
            .any(|(l, _)| l.starts_with("Update the bot"))
    };
    // No release seen yet, or one that is not newer than this bot.
    assert!(!has(&t.tap(Tap::Home)));
    t.bot.latest_release = Version::parse(selfupdate::BOT_VERSION);
    assert!(!has(&t.tap(Tap::Home)));
    assert_eq!(t.bot.take_self_update(), None);

    let v = Version::parse("4000.0.0").unwrap();
    t.bot.latest_release = Some(v);
    let home = t.tap(Tap::Home);
    assert!(
        home.text.contains("release 4000.0.0 is out"),
        "{}",
        home.text
    );
    let label = "Update the bot to 4000.0.0";
    assert_eq!(data_of(&home.keys, label), Tap::BotUpdate(v).data());
    // The press asks the main loop for exactly that version, once.
    t.tap(Tap::BotUpdate(v));
    assert_eq!(t.bot.take_self_update(), Some(v));
    assert_eq!(t.bot.take_self_update(), None);
    // A button from an older menu, for a version that is no longer the newest, does nothing.
    t.tap(Tap::BotUpdate(Version::parse("3999.0.0").unwrap()));
    assert_eq!(t.bot.take_self_update(), None);
}

#[test]
fn updatebot_asks_for_the_newest_release_or_says_why_not() {
    let mut t = T::new();
    let reply = t.say("/updatebot");
    assert!(reply.contains("No newer release is known yet"), "{reply}");
    t.bot.latest_release = Version::parse("0.0.1");
    let reply = t.say("/updatebot");
    assert!(reply.contains("nothing to update"), "{reply}");
    assert_eq!(t.bot.take_self_update(), None);

    let v = Version::parse("4000.0.0").unwrap();
    t.bot.latest_release = Some(v);
    t.n += 1;
    // No reply here: the main loop says "Updating the bot to X" before it downloads.
    let n = t.n;
    assert_eq!(t.bot.handle(&msg(n, "/updatebot"), NOW).unwrap(), None);
    assert_eq!(t.bot.take_self_update(), Some(v));
}
