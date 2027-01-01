//! `/viewer` and `/desktop` in the bot (ADR 0026, Plan step 6). The last tests send the grant to
//! a real agent on localhost and open the session with the link from the reply. Linux.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{OWNER, buttons, data_of, msg, temp_dir};
use devicemesh_agent as agent;
use devicemesh_agent::desktop::testing::OneHelper;
use devicemesh_agent::desktop::{Desktop, HelperIo};
use devicemesh_bot::dial;
use devicemesh_bot::menu::Tap;
use devicemesh_bot::telegram::{Update, code_entities};
use devicemesh_bot::*;
use devicemesh_framing::{Limit, read_body, write_body};
use devicemesh_protocol::*;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;

/// The smallest frames the bot passes on (audit O7): a key frame with its SPS and PPS before
/// the IDR slice, then a P slice, in Annex B.
const KEY_FRAME: [u8; 20] = [
    0, 0, 0, 1, 0x67, 66, 0, 31, 0, 0, 0, 1, 0x68, 0xce, 0, 0, 0, 1, 0x65, 0xaa,
];
const P_FRAME: [u8; 6] = [0, 0, 0, 1, 0x41, 0xaa];

const NOW: u64 = 1_800_000_000_000;
const MSG: i64 = 77;

/// What the Mini App sends with `sendData` from the keyboard button.
fn app(id: i64, data: &str) -> Update {
    serde_json::from_value(serde_json::json!({
        "update_id": id,
        "message": {
            "message_id": 1,
            "from": { "id": OWNER },
            "chat": { "id": OWNER, "type": "private" },
            "web_app_data": { "data": data, "button_text": "Open DeviceMesh" }
        }
    }))
    .unwrap()
}

fn press(id: i64, data: &str) -> Update {
    serde_json::from_value(serde_json::json!({
        "update_id": id,
        "callback_query": {
            "id": format!("cb{id}"),
            "from": { "id": OWNER },
            "message": {
                "message_id": MSG,
                "chat": { "id": OWNER, "type": "private" },
                "date": 0
            },
            "data": data
        }
    }))
    .unwrap()
}

/// A new viewer key and the code its app shows.
fn viewer() -> (SigningKey, String) {
    let key = generate_signing_key().unwrap();
    let code = key_to_text(&key.verifying_key());
    (key, code)
}

struct T {
    paths: Paths,
    bot: Bot,
    n: i64,
    clock: fn() -> u64,
}

impl T {
    fn new() -> Self {
        Self::with_clock(|| NOW)
    }

    fn with_clock(clock: fn() -> u64) -> Self {
        let paths = Paths::new(temp_dir("viewer-bot"));
        let out = init(
            &paths,
            InitInput {
                bot_username: "devicemesh_test_bot",
                bot_token: "123:token".into(),
                now_ms: clock(),
            },
        )
        .unwrap();
        let token = out.start_link.rsplit_once("?start=").unwrap().1.to_owned();
        let mut bot = Bot::open(&paths).unwrap();
        // As `serve` does: the controller keys of the secret file sign viewer links.
        let (secret, _) = load(&paths).unwrap();
        bot.set_link_keys(secret.controller_keys().unwrap());
        let mut t = Self {
            paths,
            bot,
            n: 0,
            clock,
        };
        t.say(&format!("/start {token}"));
        t
    }

    /// The reply, or None when a command was queued.
    fn send(&mut self, text: &str) -> Option<String> {
        self.n += 1;
        let now = (self.clock)();
        self.bot
            .handle(&msg(self.n, text), now)
            .unwrap()
            .map(|r| r.1)
    }

    fn say(&mut self, text: &str) -> String {
        self.send(text).unwrap()
    }

    /// One page action. The reply, or None when a command was queued.
    fn page(&mut self, data: &str) -> Option<String> {
        self.n += 1;
        let now = (self.clock)();
        self.bot
            .handle(&app(self.n, data), now)
            .unwrap()
            .map(|r| r.1)
    }

    /// One press at `at`: the chat reply, the notice and the new text of the pressed message.
    fn tap_at(&mut self, data: &str, at: u64) -> (Option<String>, Option<String>, Option<String>) {
        self.n += 1;
        let reply = self.bot.handle(&press(self.n, data), at).unwrap();
        let mut taps = self.bot.take_taps();
        assert_eq!(taps.len(), 1);
        let t = taps.remove(0);
        (reply.map(|r| r.1), t.notice, t.view.map(|v| v.text))
    }

    fn tap(&mut self, data: &str) -> String {
        let now = (self.clock)();
        self.tap_at(data, now).2.unwrap()
    }

    /// `/viewer add CODE`, then Yes. Returns the fingerprint.
    fn add_viewer(&mut self, code: &str) -> String {
        self.say(&format!("/viewer add {code}"));
        let yes = data_of(&self.bot.take_keys(), "Yes, add viewer");
        let done = self.tap(&yes);
        assert!(done.starts_with("Viewer added."), "{done}");
        fingerprint(&key_from_text(code).unwrap())
    }

    /// A device that pairs with the key `key` and reports `port` on localhost, then is approved.
    fn approved(&mut self, alias: &str, key: &SigningKey, id: DeviceId, port: u16) -> DeviceId {
        let code = common::code_of(&self.bot);
        self.pair_with(&code, alias, key, id, port);
        id
    }

    fn pair_with(
        &mut self,
        code: &PairingCode,
        alias: &str,
        key: &SigningKey,
        id: DeviceId,
        port: u16,
    ) {
        let now = (self.clock)();
        let req = PairRequest {
            pairing_id: code.pairing_id,
            owner_id: code.owner_id,
            device_id: id,
            device_public_key: key_to_text(&key.verifying_key()),
            alias: alias.into(),
            os: "linux".into(),
            os_version: String::new(),
            agent_version: "0.1.0".into(),
            addresses: Addresses {
                local: vec![Ipv4Addr::LOCALHOST.into()],
                port: Some(port),
                ..Addresses::default()
            },
            created_at: now,
            mac: pair_mac(code, id, &key.verifying_key()),
        };
        let env = Envelope::seal(Kind::Pair, &req, key).unwrap();
        common::accept(&mut self.bot, &env, now + 1)
            .unwrap()
            .unwrap();
        self.say(&format!("/approve {id}"));
    }

    fn fake_device(&mut self, alias: &str) -> DeviceId {
        let key = generate_signing_key().unwrap();
        self.approved(alias, &key, DeviceId::new(), 47100)
    }

    fn grant(&mut self) -> (dial::Target, DesktopGrant) {
        let mut dials = self.bot.take_dials();
        assert_eq!(dials.len(), 1);
        let d = dials.remove(0);
        let Op::DesktopGrant(g) = d.op else {
            panic!("not a grant: {:?}", d.op);
        };
        (d.target, g)
    }
}

#[test]
fn a_viewer_is_stored_only_after_yes_and_stays_after_a_restart() {
    let mut t = T::new();
    let (_, code) = viewer();
    let print = fingerprint(&key_from_text(&code).unwrap());

    let ask = t.say(&format!("/viewer add {code}"));
    assert!(ask.starts_with("Add this viewer?"), "{ask}");
    assert!(ask.contains(&format!("Fingerprint: {print}")), "{ask}");
    let keys = t.bot.take_keys();
    let cancel = data_of(&keys, "Cancel");
    assert_eq!(buttons(&keys).len(), 2);
    assert!(t.bot.state.viewers.is_empty());
    assert!(t.say("/viewer").starts_with("No viewer is added yet"));

    assert_eq!(t.tap(&cancel), "Cancelled. No viewer was added.");
    assert!(t.bot.state.viewers.is_empty());

    // A Yes after Cancel is refused: the question is gone.
    t.say(&format!("/viewer add {code}"));
    let yes = data_of(&t.bot.take_keys(), "Yes, add viewer");
    t.tap(&cancel);
    assert!(t.tap(&yes).starts_with("This question expired"));
    assert!(t.bot.state.viewers.is_empty());

    assert_eq!(t.add_viewer(&code), print);
    let list = t.say("/viewer");
    assert!(list.starts_with("Viewers: 1"), "{list}");
    assert!(list.contains(&print), "{list}");
    assert!(
        t.say(&format!("/viewer add {code}"))
            .starts_with("This viewer is already added")
    );

    // The state file keeps it; with both state files gone, the journal does.
    let again = Bot::open(&t.paths).unwrap();
    assert_eq!(again.state.viewers.len(), 1);
    drop(again);
    for f in std::fs::read_dir(&t.paths.dir).unwrap() {
        let p = f.unwrap().path();
        if p.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("state.json")
        {
            std::fs::remove_file(p).unwrap();
        }
    }
    let again = Bot::open(&t.paths).unwrap();
    assert_eq!(again.state.viewers[0].key, code);
}

#[test]
fn only_a_fresh_yes_for_the_same_key_adds_a_viewer() {
    let mut t = T::new();
    let (_, first) = viewer();
    let (_, second) = viewer();
    t.say(&format!("/viewer add {first}"));
    let old_yes = data_of(&t.bot.take_keys(), "Yes, add viewer");
    t.say(&format!("/viewer add {second}"));
    // The older message's Yes never adds the newer key, or its own.
    assert!(t.tap(&old_yes).starts_with("This question expired"));
    assert!(t.bot.state.viewers.is_empty());

    t.say(&format!("/viewer add {second}"));
    let yes = data_of(&t.bot.take_keys(), "Yes, add viewer");
    let (_, _, late) = t.tap_at(&yes, NOW + CONFIRM_TTL_MS + 1);
    assert!(late.unwrap().starts_with("This question expired"));
    assert!(t.bot.state.viewers.is_empty());
}

#[test]
fn a_bad_viewer_code_is_refused() {
    let mut t = T::new();
    let (_, code) = viewer();
    for bad in [
        "abc".to_string(),
        format!("{code}x"),
        code[..42].to_string(),
        "A".repeat(43).replace('A', "!"),
    ] {
        let reply = t.say(&format!("/viewer add {bad}"));
        assert!(
            reply.starts_with("This is not a viewer code"),
            "{bad}: {reply}"
        );
        assert_eq!(t.bot.take_keys(), Keys::App);
    }
    assert!(t.say("/viewer add").starts_with("Send /viewer"));
    assert!(t.say("/viewer delete x").starts_with("Send /viewer"));
    assert!(t.bot.state.viewers.is_empty());
    // A crafted button cannot carry another form of a key.
    for bad in [
        format!("vy:{code}="),
        format!("vy:{}", &code[..42]),
        "vy:".into(),
    ] {
        assert_eq!(Tap::parse(&bad), None, "{bad}");
    }
}

#[test]
fn revoke_removes_a_viewer_and_says_so() {
    let mut t = T::new();
    let (_, a) = viewer();
    let (_, b) = viewer();
    let pa = t.add_viewer(&a);
    let pb = t.add_viewer(&b);
    assert!(
        t.say("/viewer revoke 0000-0000-0000-0000")
            .starts_with("No viewer has this fingerprint")
    );
    let reply = t.say(&format!("/viewer revoke {}", pa.to_uppercase()));
    assert!(
        reply.starts_with(&format!("Removed viewer {pa}.")),
        "{reply}"
    );
    let list = t.say("/viewer");
    assert!(list.starts_with("Viewers: 1") && list.contains(&pb) && !list.contains(&pa));
    let again = Bot::open(&t.paths).unwrap();
    assert_eq!(again.state.viewers.len(), 1);
    assert_eq!(again.state.viewers[0].key, b);
}

#[test]
fn desktop_without_a_viewer_explains_and_sends_nothing() {
    let mut t = T::new();
    t.fake_device("OFFICE-PC");
    let reply = t.say("/desktop OFFICE-PC");
    assert!(reply.starts_with("No viewer is added yet"), "{reply}");
    assert!(reply.contains("/viewer add CODE"));
    assert!(t.bot.take_dials().is_empty());
    assert!(t.say("/desktop").starts_with("Send /desktop NAME"));
    assert!(
        t.say("/desktop NOPE")
            .starts_with("No approved device matches")
    );
}

#[test]
fn desktop_names_only_a_stored_viewer_never_a_raw_key() {
    let mut t = T::new();
    let id = t.fake_device("OFFICE-PC");
    let (_, stored) = viewer();
    let (_, other) = viewer();
    t.add_viewer(&stored);

    let reply = t.say(&format!("/desktop OFFICE-PC {other}"));
    assert!(reply.starts_with("No approved device matches"), "{reply}");
    let reply = t.say(&format!("/desktop {id} view {other}"));
    assert!(reply.starts_with("No approved device matches"), "{reply}");
    let unknown = fingerprint(&key_from_text(&other).unwrap());
    let reply = t.say(&format!("/desktop OFFICE-PC view {unknown}"));
    assert!(
        reply.starts_with("No viewer has this fingerprint"),
        "{reply}"
    );
    assert!(t.bot.take_dials().is_empty());

    // View runs at once, with the stored key, a new session and a lifetime the agent accepts.
    assert_eq!(t.send("/desktop office-pc"), None);
    let (target, g) = t.grant();
    assert_eq!(target.device_id, id);
    assert_eq!(g.mode, DesktopMode::View);
    assert_eq!(g.viewer_key.0, key_from_text(&stored).unwrap().to_bytes());
    assert_eq!(g.expires_at, NOW + GRANT_TTL_MS - 5_000);
    assert_eq!(t.send("/desktop OFFICE-PC view"), None);
    let (_, g2) = t.grant();
    assert_ne!(g.session_id, g2.session_id);
}

#[test]
fn with_several_viewers_the_bot_asks_which() {
    let mut t = T::new();
    let id = t.fake_device("OFFICE-PC");
    let (_, a) = viewer();
    let (_, b) = viewer();
    t.add_viewer(&a);
    let pb = t.add_viewer(&b);

    let reply = t.say("/desktop OFFICE-PC");
    assert!(reply.starts_with("Which viewer"), "{reply}");
    let line = format!("/desktop {id} view {pb}");
    assert!(reply.contains(&line), "{reply}");
    match t.bot.take_keys() {
        Keys::Commands(c) => assert_eq!(c.len(), 2),
        other => panic!("{other:?}"),
    }
    assert!(t.bot.take_dials().is_empty());

    assert_eq!(t.send(&line), None);
    let (_, g) = t.grant();
    assert_eq!(g.viewer_key.0, key_from_text(&b).unwrap().to_bytes());
}

/// ADR 0030: the page opens and ends sessions, but only for a viewer the owner added in the
/// chat, and only on an approved device. Control does not ask again: the page warned.
#[test]
fn the_page_opens_a_session_only_for_a_stored_viewer() {
    let mut t = T::new();
    let id = t.fake_device("OFFICE-PC");
    let view = format!(r#"{{"v":2,"op":"desktop","dev":"{id}","mode":"view"}}"#);
    let reply = t.page(&view).unwrap();
    assert!(reply.starts_with("No viewer is added yet"), "{reply}");
    assert!(t.bot.take_dials().is_empty());

    let (_, a) = viewer();
    let (_, b) = viewer();
    t.add_viewer(&a);
    let pb = t.add_viewer(&b);
    // Two viewers: the page must name one.
    let reply = t.page(&view).unwrap();
    assert!(reply.starts_with("Which viewer"), "{reply}");
    assert!(t.bot.take_dials().is_empty());
    let (_, other) = viewer();
    let unknown = fingerprint(&key_from_text(&other).unwrap());
    let bad = format!(r#"{{"v":2,"op":"desktop","dev":"{id}","mode":"control","fp":"{unknown}"}}"#);
    assert!(
        t.page(&bad)
            .unwrap()
            .starts_with("No viewer has this fingerprint")
    );
    assert!(t.bot.take_dials().is_empty());

    let control = format!(r#"{{"v":2,"op":"desktop","dev":"{id}","mode":"control","fp":"{pb}"}}"#);
    assert_eq!(t.page(&control), None);
    let (target, g) = t.grant();
    assert_eq!(target.device_id, id);
    assert_eq!(g.mode, DesktopMode::Control);
    assert_eq!(g.viewer_key.0, key_from_text(&b).unwrap().to_bytes());

    assert_eq!(
        t.page(&format!(r#"{{"v":2,"op":"desktopstop","dev":"{id}"}}"#)),
        None
    );
    let dials = t.bot.take_dials();
    assert_eq!(
        (dials[0].target.device_id, dials[0].op),
        (id, Op::DesktopStop)
    );

    // A deleted device gets nothing. It does not answer the unpair; the bot deletes it anyway.
    t.say(&format!("/delete {id}"));
    let unpair = t.bot.take_dials().remove(0);
    assert_eq!(unpair.op, Op::Unpair);
    let gone = Err(dial::DialError::Unreachable("x".into()));
    t.bot.finish_dial(&unpair, gone, NOW).unwrap();
    assert!(
        t.page(&control)
            .unwrap()
            .starts_with("Only an approved device")
    );
    assert!(
        t.page(&format!(r#"{{"v":2,"op":"desktopstop","dev":"{id}"}}"#))
            .unwrap()
            .starts_with("Only an approved device")
    );
    assert!(t.bot.take_dials().is_empty());
}

/// ADR 0030: the page lists the viewers by fingerprint and can remove one; the list with the
/// bot key goes to the chat, never into the snapshot (T31).
#[test]
fn the_page_lists_and_removes_viewers_and_the_bot_key_stays_in_the_chat() {
    let mut t = T::new();
    let (_, a) = viewer();
    let pa = t.add_viewer(&a);
    let snap = t.bot.app_snapshot(NOW);
    assert_eq!(snap["vw"][0]["f"], pa.as_str());
    assert!(!snap.to_string().contains("Bot key"));
    let list = t.page(r#"{"v":2,"op":"viewers"}"#).unwrap();
    assert!(list.starts_with("Viewers: 1"), "{list}");
    assert!(list.contains("Bot key: "), "{list}");

    let gone = t
        .page(&format!(r#"{{"v":2,"op":"viewerrevoke","fp":"{pa}"}}"#))
        .unwrap();
    assert!(gone.starts_with(&format!("Removed viewer {pa}.")), "{gone}");
    assert!(t.bot.app_snapshot(NOW).get("vw").is_none());
    let again = t
        .page(&format!(r#"{{"v":2,"op":"viewerrevoke","fp":"{pa}"}}"#))
        .unwrap();
    assert!(
        again.starts_with("No viewer has this fingerprint"),
        "{again}"
    );
}

/// ADR 0030: the page's "Update the bot" acts only for the release still on offer.
#[test]
fn the_page_updates_the_bot_only_to_the_release_on_offer() {
    let mut t = T::new();
    assert!(t.bot.app_snapshot(NOW).get("b").is_none());
    let reply = t
        .page(r#"{"v":2,"op":"updatebot","ver":"99.0.0"}"#)
        .unwrap();
    assert!(reply.contains("No newer release is known yet"), "{reply}");
    assert_eq!(t.bot.take_self_update(), None);

    let newer = devicemesh_release::Version::parse("99.0.0").unwrap();
    t.bot.latest_release = Some(newer);
    assert_eq!(t.bot.app_snapshot(NOW)["b"], "99.0.0");
    let stale = t
        .page(r#"{"v":2,"op":"updatebot","ver":"98.0.0"}"#)
        .unwrap();
    assert!(
        stale.starts_with("The page showed an older release"),
        "{stale}"
    );
    assert_eq!(t.bot.take_self_update(), None);
    assert_eq!(t.page(r#"{"v":2,"op":"updatebot","ver":"99.0.0"}"#), None);
    assert_eq!(t.bot.take_self_update(), Some(newer));
}

#[test]
fn control_asks_first_and_only_a_fresh_yes_sends_the_grant() {
    let mut t = T::new();
    let id = t.fake_device("OFFICE-PC");
    t.fake_device("HOME-PC");
    let (_, code) = viewer();
    let print = t.add_viewer(&code);

    let ask = t.say("/desktop OFFICE-PC control");
    assert!(
        ask.starts_with("Open a control session on OFFICE-PC?"),
        "{ask}"
    );
    assert!(ask.contains(&format!("Device ID: {id}")) && ask.contains(&print));
    assert!(t.bot.take_dials().is_empty());
    let keys = t.bot.take_keys();
    let (yes, cancel) = (
        data_of(&keys, "Yes, allow control"),
        data_of(&keys, "Cancel"),
    );
    assert!(yes.len() <= 64 && cancel.len() <= 64);
    assert_eq!(t.tap(&cancel), "Cancelled. No session was asked for.");
    assert!(t.tap(&yes).starts_with("This question expired"));
    assert!(t.bot.take_dials().is_empty());

    // A question for another device replaces this one.
    t.say("/desktop OFFICE-PC control");
    let yes = data_of(&t.bot.take_keys(), "Yes, allow control");
    t.say("/desktop HOME-PC control");
    let home_yes = data_of(&t.bot.take_keys(), "Yes, allow control");
    assert!(t.tap(&yes).starts_with("This question expired"));
    assert!(t.bot.take_dials().is_empty());
    assert_ne!(yes, home_yes);

    t.say("/desktop OFFICE-PC control");
    let yes = data_of(&t.bot.take_keys(), "Yes, allow control");
    let (_, _, late) = t.tap_at(&yes, NOW + CONFIRM_TTL_MS + 1);
    assert!(late.unwrap().starts_with("This question expired"));

    t.say("/desktop OFFICE-PC control");
    let yes = data_of(&t.bot.take_keys(), "Yes, allow control");
    assert_eq!(
        t.tap(&yes),
        "Sent to OFFICE-PC. The link comes as a new message."
    );
    let (target, g) = t.grant();
    assert_eq!((target.device_id, g.mode), (id, DesktopMode::Control));
}

#[test]
fn the_menu_button_opens_a_view_session_with_the_one_viewer() {
    let mut t = T::new();
    let id = t.fake_device("OFFICE-PC");
    let data = Tap::Desktop(id).data();
    let (reply, _, view) = t.tap_at(&data, NOW);
    assert!(reply.unwrap().starts_with("No viewer is added yet"));
    assert!(view.is_none());

    let (_, code) = viewer();
    t.add_viewer(&code);
    let (reply, notice, view) = t.tap_at(&data, NOW);
    assert!(reply.is_none() && view.is_none());
    assert_eq!(
        notice.as_deref(),
        Some("Asking OFFICE-PC. The link comes as a new message.")
    );
    let (_, g) = t.grant();
    assert_eq!(g.mode, DesktopMode::View);
}

#[test]
fn the_link_line_is_a_code_block() {
    let link = ViewerLink {
        device_id: DeviceId::new(),
        device_key: generate_signing_key().unwrap().verifying_key(),
        session_id: Uuid::new_v4(),
        mode: DesktopMode::View,
        addrs: vec![SocketAddr::from((Ipv4Addr::LOCALHOST, 47100))],
        relay: None,
        name: "TEST-PC".into(),
        expires_at: NOW + GRANT_TTL_MS,
    }
    .sign(&generate_signing_key().unwrap())
    .to_url();
    // "é" and the emoji take one and two UTF-16 units.
    let text = format!("café 🖥 ready:\n\n{link}\n\nnot a link: devicemesh-view://x");
    let e = code_entities(&text);
    assert_eq!(e.len(), 1, "{e:?}");
    assert_eq!(e[0]["type"], "pre");
    assert_eq!(e[0]["offset"], 16);
    assert_eq!(e[0]["length"], link.len());
    assert!(code_entities("no link here").is_empty());
}

/// Telegram shows `devicemesh-pair.ps` as a web link unless the command is code.
#[test]
fn a_windows_pair_command_is_code_with_its_options() {
    let cmd = r#"powershell -ExecutionPolicy Bypass -File "C:\Program Files\DeviceMesh\devicemesh-pair.ps1""#;
    let span = |text: &str, part: &str| {
        let at = text.find(part).unwrap();
        (
            text[..at].encode_utf16().count(),
            part.encode_utf16().count(),
        )
    };
    let check = |text: &str, parts: &[&str]| {
        let e = code_entities(text);
        assert_eq!(e.len(), parts.len(), "{e:?}");
        for (e, part) in e.iter().zip(parts) {
            let (offset, length) = span(text, part);
            assert_eq!(e["type"], "code");
            assert_eq!(e["offset"], offset, "{part}");
            assert_eq!(e["length"], length, "{part}");
        }
    };
    let reset = format!("{cmd} -Reset");
    check(
        &format!(
            "Kompüterdə işlədin: sudo devicemesh-pair --reset\nWindows-da: {reset}\nCihaz itibsə…"
        ),
        &[&reset],
    );
    let bot = format!("{cmd} -Bot https://home.tail1.ts.net");
    check(&format!("Windows (later: {bot}). macOS"), &[&bot]);
    let code = format!("{cmd} -Code");
    check(&format!("🖥 {cmd}\nthen {code}."), &[cmd, &code]);
}

/// A paired agent on localhost, remote desktop on or off. The helper sends one `Screen`, then
/// waits until the session ends.
async fn real_agent(t: &mut T, enabled: bool) -> DeviceId {
    real_agent_seen(t, enabled, false).await.0
}

/// [`real_agent`], and each body that reaches the helper after `Start`.
/// `video`: the helper encodes video: for each `Video` request with a width it sends a key frame
/// and a delta frame of that width (ADR 0034).
async fn real_agent_seen(
    t: &mut T,
    enabled: bool,
    video: bool,
) -> (DeviceId, tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>) {
    let (seen_tx, seen) = tokio::sync::mpsc::unbounded_channel();
    let code = common::code_of(&t.bot);
    let paths = agent::Paths::new(temp_dir("viewer-agent"));
    agent::pair(
        &paths,
        agent::PairInput {
            code: &code.encode(),
            alias: "TEST-PC",
            now_ms: agent::now_ms(),
        },
    )
    .unwrap();
    let (secret, config) = agent::load(&paths).unwrap();
    let mut node = agent::node::Agent::open(&paths, &secret, &config).unwrap();
    let helper = OneHelper::new(move || {
        let seen_tx = seen_tx.clone();
        Box::pin(async move {
            let (ours, mut theirs) = tokio::io::duplex(1 << 16);
            tokio::spawn(async move {
                // The consent setting, then Start.
                let _consent = read_body(&mut theirs, Limit::PIPE).await;
                let _start = read_body(&mut theirs, Limit::PIPE).await;
                let screen = ToViewer::Screen {
                    width: 1280,
                    height: 720,
                };
                let _ = write_body(&mut theirs, &screen.encode().unwrap(), Limit::PIPE).await;
                // Like a Mac without Accessibility: the first input is dropped and said so.
                let mut told = false;
                while let Ok(Some(body)) = read_body(&mut theirs, Limit::PIPE).await {
                    if let Ok(ToAgent::Video { width, .. }) = ToAgent::decode(&body)
                        && width > 0
                    {
                        for (key, data) in [(true, KEY_FRAME.to_vec()), (false, P_FRAME.to_vec())] {
                            let frame = ToViewer::Video {
                                width,
                                height: width / 2,
                                key,
                                data,
                            };
                            let _ = write_body(&mut theirs, &frame.encode().unwrap(), Limit::PIPE)
                                .await;
                        }
                    }
                    if !told && ToAgent::decode(&body).is_ok_and(|m| m.is_input()) {
                        told = true;
                        let blocked = ToViewer::InputBlocked.encode().unwrap();
                        let _ = write_body(&mut theirs, &blocked, Limit::PIPE).await;
                    }
                    let _ = seen_tx.send(body);
                }
            });
            Some(Box::new(ours) as Box<dyn HelperIo>)
        })
    });
    let helper = if video { helper.with_video() } else { helper };
    node.desktop = Desktop::new(enabled, Some(Arc::new(helper)));
    let key = secret.signing_key().unwrap();
    let endpoint = agent::net::bind(&key, 0, None).await.unwrap();
    let port = endpoint
        .bound_sockets()
        .into_iter()
        .find(SocketAddr::is_ipv4)
        .unwrap()
        .port();
    tokio::spawn(agent::node::serve(Arc::new(node), endpoint));
    t.pair_with(&code, "TEST-PC", &key, secret.device_id, port);
    (secret.device_id, seen)
}

/// Send the queued command to the agent and return the reply the owner gets.
async fn dial_reply(t: &mut T) -> String {
    dial_op(t).await.0
}

/// [`dial_reply`], with the operation the bot sent.
async fn dial_op(t: &mut T) -> (String, Op) {
    let mut dials = t.bot.take_dials();
    assert_eq!(dials.len(), 1);
    let d = dials.remove(0);
    let (secret, _) = load(&t.paths).unwrap();
    let controller = secret.controller_key().unwrap();
    let ep = dial::bind(&controller, None).await.unwrap();
    let answer = dial::run(
        &ep,
        &controller,
        t.bot.owner_id,
        &d.target,
        d.op,
        d.command_id,
        &d.ack,
        agent::now_ms,
    )
    .await;
    ep.close().await;
    (
        t.bot.finish_dial(&d, answer, agent::now_ms()).unwrap(),
        d.op,
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_view_grant_reaches_the_agent_and_the_link_opens_that_session() {
    let mut t = T::with_clock(agent::now_ms);
    let id = real_agent(&mut t, true).await;
    let (viewer_key, code) = viewer();
    t.add_viewer(&code);

    assert_eq!(t.send("/desktop TEST-PC"), None);
    let (reply, op) = dial_op(&mut t).await;
    let Op::DesktopGrant(grant) = op else {
        panic!("{op:?}");
    };
    assert_eq!(grant.viewer_key.0, viewer_key.verifying_key().to_bytes());
    assert!(
        reply.starts_with("TEST-PC is ready for remote desktop, view only."),
        "{reply}"
    );
    assert!(
        reply.contains("It works once, within 10 minutes"),
        "{reply}"
    );
    assert!(reply.contains(&fingerprint(&viewer_key.verifying_key())));
    let line = reply
        .lines()
        .find(|l| l.starts_with("devicemesh-view://"))
        .unwrap();
    let signed = SignedViewerLink::parse(line).unwrap();
    // Signed with the controller key, which `/viewer` names for the owner to compare (T31).
    let (secret, _) = load(&t.paths).unwrap();
    let controller = secret.controller_key().unwrap().verifying_key();
    assert_eq!(signed.controller, controller);
    assert_eq!(signed.check(Some(&controller), agent::now_ms()), Ok(()));
    let bot_key = format!("Bot key: {}.", fingerprint(&controller));
    assert!(reply.contains(&bot_key), "{reply}");
    assert!(t.say("/viewer").contains(&bot_key));
    let link = signed.link;
    assert_eq!(link.name, "TEST-PC");
    assert_eq!(link.expires_at, grant.expires_at);
    assert_eq!(link.device_id, id);
    assert_eq!(link.mode, DesktopMode::View);
    assert_eq!(link.relay, None);
    assert_eq!(link.addrs.len(), 1);
    assert_eq!(link.session_id, grant.session_id);
    assert_eq!(code_entities(&reply).len(), 1);

    // The viewer dials with its own key and the session from the link: the agent shows it.
    let ep = dial::bind(&viewer_key, None).await.unwrap();
    let addr =
        iroh::EndpointAddr::new(iroh::PublicKey::from_bytes(link.device_key.as_bytes()).unwrap())
            .with_ip_addr(link.addrs[0]);
    let conn = ep.connect(addr, DESKTOP_ALPN).await.unwrap();
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    write_body(
        &mut send,
        &ToAgent::Hello {
            session_id: link.session_id,
        }
        .encode(),
        Limit::PIPE,
    )
    .await
    .unwrap();
    let first = read_body(&mut recv, Limit::PIPE).await.unwrap().unwrap();
    assert!(matches!(
        ToViewer::decode(&first).unwrap(),
        ToViewer::Targets(t) if t.len() == 1
    ));
    let screen = read_body(&mut recv, Limit::PIPE).await.unwrap().unwrap();
    assert_eq!(
        ToViewer::decode(&screen).unwrap(),
        ToViewer::Screen {
            width: 1280,
            height: 720
        }
    );

    // While the viewer is connected, stop ends the session; a second stop finds none.
    assert_eq!(t.send("/desktop TEST-PC stop"), None);
    let stopped = dial_reply(&mut t).await;
    assert_eq!(stopped, "Stopped the remote desktop session on TEST-PC.");
    assert_eq!(t.send("/desktop TEST-PC stop"), None);
    let none = dial_reply(&mut t).await;
    assert_eq!(none, "TEST-PC has no remote desktop session.");
    conn.close(0u32.into(), b"done");
    ep.close().await;
}

/// The messages of a Mini App screen stream until `stop` says enough.
async fn read_stream(
    rx: &mut tokio::sync::mpsc::Receiver<hyper::body::Bytes>,
    mut stop: impl FnMut(u8, &[u8]) -> bool,
) {
    let mut buf: Vec<u8> = Vec::new();
    loop {
        while buf.len() >= 4 {
            let n = u32::from_be_bytes(buf[..4].try_into().unwrap()) as usize;
            if buf.len() < 4 + n {
                break;
            }
            let msg: Vec<u8> = buf.drain(..4 + n).skip(4).collect();
            if n > 0 && stop(msg[0], &msg[1..]) {
                return;
            }
        }
        let more = tokio::time::timeout(std::time::Duration::from_secs(10), rx.recv())
            .await
            .expect("the stream goes on")
            .expect("the stream is open");
        buf.extend_from_slice(&more);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_mini_app_screen_gets_the_picture_from_the_agent_without_a_chat_message() {
    let mut t = T::with_clock(agent::now_ms);
    let (id, mut seen) = real_agent_seen(&mut t, true, false).await;
    let web = devicemesh_bot::screen::WebScreen::new(tokio::runtime::Handle::current()).unwrap();
    // Without the live link the page gets a reason and nothing goes out.
    let action = format!(r#"{{"v":2,"op":"screen","dev":"{id}","mode":"control"}}"#);
    assert!(t.page(&action).unwrap().contains("live link"));
    assert!(t.bot.take_dials().is_empty());

    t.bot.web_viewer = Some(web.viewer_key());
    let token = web
        .begin(id, false, devicemesh_bot::i18n::Lang::En)
        .unwrap();
    let mut rx = web
        .stream(&token, 640, false, devicemesh_protocol::Quality::Balanced)
        .unwrap();
    read_stream(&mut rx, |kind, body| kind == 1 && body[0] == 0).await;
    assert_eq!(t.page(&action), None);
    // With a relay set, other replies name the path; a screen opened from the page still sends no
    // message, not even "Path: direct.". The dial above was made without it, so it still goes
    // straight to the agent.
    t.bot.relay = Some("https://relay.example.com".parse().unwrap());
    let (reply, op) = dial_op(&mut t).await;
    assert_eq!(reply, "", "the chat stays quiet");
    t.bot.relay = None;
    let Op::DesktopGrant(grant) = op else {
        panic!("{op:?}");
    };
    assert_eq!(grant.mode, DesktopMode::Control);
    assert_eq!(
        key_to_text(&VerifyingKey::from_bytes(&grant.viewer_key.0).unwrap()),
        web.viewer_key()
    );
    let mut knows_video = false;
    let mut knows_text = false;
    for event in t.bot.take_web_events() {
        match event {
            WebEvent::Granted(link, knows) => {
                let this = devicemesh_release::Version::parse(env!("CARGO_PKG_VERSION")).unwrap();
                let first = devicemesh_release::Version::parse(MIN_AGENT).unwrap();
                assert_eq!(knows.video, this >= first, "the test agent is this version");
                let text = devicemesh_release::Version::parse(FEATURES_1_9_AGENT).unwrap();
                assert_eq!(knows.text, this >= text, "the test agent is this version");
                knows_video = knows.video;
                knows_text = knows.text;
                web.granted(&link, knows)
            }
            WebEvent::Failed(_, why) => panic!("{why}"),
        }
    }
    // The device's 1280 × 720 screen, scaled to the page's 640, then the first picture.
    let mut size = None;
    let mut targets = None;
    read_stream(&mut rx, |kind, body| {
        if kind == 2 {
            size = Some(body.to_vec());
        }
        if kind == 4 {
            targets = Some(body.to_vec());
        }
        kind == 3 && targets.is_some()
    })
    .await;
    // The monitors the page can switch to, the one shown marked.
    let targets: serde_json::Value = serde_json::from_slice(&targets.unwrap()).unwrap();
    let shown = targets
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["on"] == true)
        .expect("one monitor is shown");
    assert!(!shown["l"].as_str().unwrap().is_empty());
    let (s, m) = (
        u32::try_from(shown["s"].as_u64().unwrap()).unwrap(),
        u32::try_from(shown["m"].as_u64().unwrap()).unwrap(),
    );
    let size = size.expect("the size comes before the picture");
    assert_eq!(&size[..8], &[2, 128, 1, 104, 5, 0, 2, 208]);
    assert_eq!(size[8], 1, "control mode");
    // The page zoomed in: the picture comes again, as wide as the device's own 1280 pixels.
    assert!(web.resize(&token, 2560));
    let mut resized = None;
    read_stream(&mut rx, |kind, body| {
        if kind == 2 {
            resized = Some(body.to_vec());
        }
        kind == 3 && resized.is_some()
    })
    .await;
    assert_eq!(&resized.unwrap()[..8], &[5, 0, 2, 208, 5, 0, 2, 208]);
    assert!(!web.resize(&"00".repeat(32), 1280), "only with the token");
    // Input from the page reaches the device's helper, in screen pixels; stop ends it.
    use devicemesh_bot::screen::Event;
    let click = [
        Event::Move(10, 10),
        Event::Button(Button::Left, true),
        Event::Button(Button::Left, false),
        Event::Wheel(0, -2),
        Event::Key(0x04, true),
    ];
    assert_eq!(web.input(&token, &click), Ok(()));
    let mut got = Vec::new();
    while got.len() < click.len() {
        let body = tokio::time::timeout(std::time::Duration::from_secs(10), seen.recv())
            .await
            .expect("the input reaches the helper")
            .expect("the helper is open");
        got.push(ToAgent::decode(&body).unwrap());
    }
    assert_eq!(
        got,
        [
            ToAgent::MouseMove { x: 10, y: 10 },
            ToAgent::Button {
                button: Button::Left,
                down: true
            },
            ToAgent::Button {
                button: Button::Left,
                down: false
            },
            ToAgent::Wheel { dx: 0, dy: -2 },
            ToAgent::Key {
                code: 0x04,
                down: true
            },
        ]
    );
    // The helper said it dropped the input: an agent that knows it tells the page, once.
    if knows_video {
        let mut notice = String::new();
        read_stream(&mut rx, |kind, body| {
            if kind == 1 && body[0] == 3 {
                notice = String::from_utf8_lossy(&body[1..]).into_owned();
                return true;
            }
            false
        })
        .await;
        assert_eq!(notice, screen::INPUT_BLOCKED_TEXT);
    }
    // A text for the device: this test helper does not know it, so the agent answers for it
    // and the page gets that answer on the stream.
    use devicemesh_bot::screen::TextRequest;
    assert!(
        web.text(&"00".repeat(32), TextRequest::ReadClipboard)
            .is_err(),
        "only with the token"
    );
    let typed = web.text(&token, TextRequest::Type("Mətni yapışdır: ə ş ğ".into()));
    if knows_text {
        assert_eq!(typed, Ok(()));
        let mut answer = None;
        read_stream(&mut rx, |kind, body| {
            if kind == 6 {
                answer = Some(serde_json::from_slice::<serde_json::Value>(body).unwrap());
            }
            answer.is_some()
        })
        .await;
        assert_eq!(answer.unwrap(), serde_json::json!({ "r": "old" }));
    } else {
        // An agent before 1.9.0 would end the session on the new message: the bot refuses.
        assert!(typed.unwrap_err().contains("/update"));
    }
    assert_eq!(web.input(&token, &[Event::Pick(s, m)]), Ok(()));
    assert!(web.input(&token, &[Event::Pick(999, 999)]).is_err());
    assert!(web.stop(&token));
    read_stream(&mut rx, |kind, body| kind == 1 && body[0] == 2).await;
    assert!(web.input(&token, &[Event::Move(10, 10)]).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_mini_app_screen_gets_h264_from_a_device_that_encodes() {
    // ADR 0034: the page asks for video, the helper encodes, the bot only forwards.
    let mut t = T::with_clock(agent::now_ms);
    let (id, mut seen) = real_agent_seen(&mut t, true, true).await;
    let web = devicemesh_bot::screen::WebScreen::new(tokio::runtime::Handle::current()).unwrap();
    t.bot.web_viewer = Some(web.viewer_key());
    let token = web
        .begin(id, false, devicemesh_bot::i18n::Lang::En)
        .unwrap();
    let mut rx = web
        .stream(&token, 640, true, devicemesh_protocol::Quality::Balanced)
        .unwrap();
    t.page(&format!(
        r#"{{"v":2,"op":"screen","dev":"{id}","mode":"view"}}"#
    ));
    dial_op(&mut t).await;
    let mut knows = false;
    let mut knows_quality = false;
    for event in t.bot.take_web_events() {
        match event {
            WebEvent::Granted(link, k) => {
                knows = k.video;
                knows_quality = k.quality;
                let this = devicemesh_release::Version::parse(env!("CARGO_PKG_VERSION")).unwrap();
                let first =
                    devicemesh_release::Version::parse(screen::QUALITY_AGENT_VERSION).unwrap();
                assert_eq!(k.quality, this >= first, "the test agent is this version");
                web.granted(&link, k)
            }
            WebEvent::Failed(_, why) => panic!("{why}"),
        }
    }
    if !knows {
        // An agent older than the video version: nothing new to check.
        return;
    }
    let mut size = None;
    let mut frames = Vec::new();
    read_stream(&mut rx, |kind, body| {
        match kind {
            2 => size = Some(body.to_vec()),
            5 => frames.push(body.to_vec()),
            3 => assert!(frames.is_empty(), "no JPEG once video runs"),
            _ => {}
        }
        frames.len() == 2
    })
    .await;
    // The page's picture is the video's 640 × 320, the device's screen 1280 × 720 for input.
    assert_eq!(&size.unwrap()[..8], &[2, 128, 1, 64, 5, 0, 2, 208]);
    assert_eq!(
        &frames[0][..5],
        &[2, 128, 1, 64, 1],
        "a key frame first, 640 × 320"
    );
    let data: &[u8] = &frames[0][5..];
    assert_eq!(data, KEY_FRAME, "the bytes as the device sent them");
    assert_eq!(frames[1][4], 0, "then a delta frame");
    // The page zoomed in: the device is asked for a wider video.
    assert!(web.resize(&token, 1280));
    loop {
        let body = tokio::time::timeout(std::time::Duration::from_secs(10), seen.recv())
            .await
            .expect("the request reaches the helper")
            .expect("the helper is open");
        if ToAgent::decode(&body).unwrap()
            == (ToAgent::Video {
                width: 1280,
                quality: devicemesh_protocol::Quality::Balanced,
            })
        {
            break;
        }
    }
    // The page asks for Sharp: an agent that reads it gets it, an older one Balanced.
    let rx2 = web
        .stream(&token, 1280, true, devicemesh_protocol::Quality::Sharp)
        .unwrap();
    let sent = if knows_quality {
        devicemesh_protocol::Quality::Sharp
    } else {
        devicemesh_protocol::Quality::Balanced
    };
    loop {
        let body = tokio::time::timeout(std::time::Duration::from_secs(10), seen.recv())
            .await
            .expect("the request reaches the helper")
            .expect("the helper is open");
        if let Ok(ToAgent::Video {
            width: 1280,
            quality,
        }) = ToAgent::decode(&body)
        {
            assert_eq!(quality, sent);
            break;
        }
    }
    // Another pick while the stream runs asks again, only of an agent that reads it.
    assert!(web.set_quality(&token, devicemesh_protocol::Quality::Fast));
    if knows_quality {
        loop {
            let body = tokio::time::timeout(std::time::Duration::from_secs(10), seen.recv())
                .await
                .expect("the request reaches the helper")
                .expect("the helper is open");
            if let Ok(ToAgent::Video { quality, .. }) = ToAgent::decode(&body) {
                assert_eq!(quality, devicemesh_protocol::Quality::Fast);
                break;
            }
        }
    }
    // The page closes during video: the session ends without waiting for a new frame.
    drop(rx2);
    drop(rx);
    let mut ended = false;
    for _ in 0..30 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        if web.input(&token, &[]) == Err("this screen session ended; open it again") {
            ended = true;
            break;
        }
    }
    assert!(ended, "the page's session ends when the page goes away");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mini_app_screen_on_a_device_with_remote_desktop_off_gives_the_reason() {
    let mut t = T::with_clock(agent::now_ms);
    let id = real_agent(&mut t, false).await;
    let web = devicemesh_bot::screen::WebScreen::new(tokio::runtime::Handle::current()).unwrap();
    t.bot.web_viewer = Some(web.viewer_key());
    let token = web
        .begin(id, false, devicemesh_bot::i18n::Lang::En)
        .unwrap();
    let mut rx = web
        .stream(&token, 640, false, devicemesh_protocol::Quality::Balanced)
        .unwrap();
    t.page(&format!(
        r#"{{"v":2,"op":"screen","dev":"{id}","mode":"view"}}"#
    ));
    assert_eq!(dial_reply(&mut t).await, "");
    let mut text = String::new();
    for event in t.bot.take_web_events() {
        match event {
            WebEvent::Failed(dev, why) => web.failed(dev, why),
            WebEvent::Granted(..) => panic!("granted"),
        }
    }
    read_stream(&mut rx, |kind, body| {
        if kind == 1 && body[0] == 2 {
            text = String::from_utf8_lossy(&body[1..]).into_owned();
            return true;
        }
        false
    })
    .await;
    assert!(text.contains("off"), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn with_remote_desktop_off_the_reply_gives_the_reason() {
    let mut t = T::with_clock(agent::now_ms);
    real_agent(&mut t, false).await;
    let (_, code) = viewer();
    t.add_viewer(&code);
    t.say("/desktop TEST-PC control");
    let yes = data_of(&t.bot.take_keys(), "Yes, allow control");
    t.tap(&yes);
    let reply = dial_reply(&mut t).await;
    assert!(
        reply.starts_with("TEST-PC did not open remote desktop: ") && reply.contains("off"),
        "{reply}"
    );
    assert!(!reply.contains("devicemesh-view://"), "{reply}");
}

#[tokio::test(flavor = "multi_thread")]
async fn without_the_controller_key_no_unsigned_link_is_sent() {
    let mut t = T::with_clock(agent::now_ms);
    real_agent(&mut t, true).await;
    let (_, code) = viewer();
    t.add_viewer(&code);
    t.bot.set_link_keys(Vec::new());
    assert_eq!(t.send("/desktop TEST-PC"), None);
    let reply = dial_reply(&mut t).await;
    assert!(reply.contains("could not sign the viewer link"), "{reply}");
    assert!(!reply.contains("devicemesh-view://"), "{reply}");
}

#[test]
fn a_guest_setup_adds_at_most_five_viewers() {
    let mut t = T::new();
    t.bot.guest = true;
    for _ in 0..GUEST_MAX_VIEWERS {
        t.add_viewer(&viewer().1);
    }
    let refused = t.say(&format!("/viewer add {}", viewer().1));
    assert!(refused.contains("at most 5 viewers"), "{refused}");
    // The command that it names is the one that /viewer lists.
    assert!(refused.contains("/viewer revoke FINGERPRINT"), "{refused}");
    assert_eq!(t.bot.state.viewers.len(), GUEST_MAX_VIEWERS);
    t.bot.guest = false;
    t.add_viewer(&viewer().1);
}
