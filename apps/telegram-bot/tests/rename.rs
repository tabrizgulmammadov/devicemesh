//! The owner's own device names (`/rename`), group labels (`/group`) and the update of a whole
//! group (`/update group`). Bot-side only: the agent keeps its alias.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{OWNER, msg, temp_dir};
use devicemesh_bot::*;
use devicemesh_protocol::*;
use devicemesh_release::Version;

const NOW: u64 = 1_800_000_000_000;

fn setup() -> (Paths, Bot) {
    let paths = Paths::new(temp_dir("botrename"));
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
    (paths, bot)
}

struct Next(i64);
impl Next {
    fn say(&mut self, bot: &mut Bot, text: &str) -> String {
        self.0 += 1;
        bot.handle(&msg(self.0, text), NOW).unwrap().unwrap().1
    }

    /// A command that dials: no reply now, one dial.
    fn dial(&mut self, bot: &mut Bot, text: &str) -> Dial {
        self.0 += 1;
        assert!(bot.handle(&msg(self.0, text), NOW).unwrap().is_none());
        let mut dials = bot.take_dials();
        assert_eq!(dials.len(), 1);
        dials.remove(0)
    }

    fn app(&mut self, bot: &mut Bot, data: &str) -> String {
        self.0 += 1;
        let update = serde_json::from_value(serde_json::json!({
            "update_id": self.0,
            "message": {
                "message_id": 1,
                "from": { "id": OWNER },
                "chat": { "id": OWNER, "type": "private" },
                "web_app_data": { "data": data, "button_text": "Open DeviceMesh" }
            }
        }))
        .unwrap();
        bot.handle(&update, NOW).unwrap().unwrap().1
    }
}

/// A paired and approved device with this alias, agent 1.8.1.
fn approved(bot: &mut Bot, n: &mut Next, alias: &str) -> DeviceId {
    let code = common::code_of(bot);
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
        agent_version: "1.8.1".into(),
        addresses: Addresses {
            local: vec![std::net::Ipv4Addr::LOCALHOST.into()],
            port: Some(47100),
            ..Addresses::default()
        },
        created_at: NOW,
        mac: pair_mac(&code, id, &key.verifying_key()),
    };
    let env = Envelope::seal(Kind::Pair, &req, &key).unwrap();
    common::accept(bot, &env, NOW + 1).unwrap().unwrap();
    n.say(bot, &format!("/approve {id}"));
    id
}

fn row(bot: &Bot, id: DeviceId) -> serde_json::Value {
    let snap = bot.app_snapshot(NOW);
    snap["d"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == id.to_string())
        .unwrap()
        .clone()
}

#[test]
fn a_new_name_shows_everywhere_and_both_names_find_the_device() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    let id = approved(&mut bot, &mut n, "DESKTOP-4FJ2");
    let reply = n.say(&mut bot, "/rename DESKTOP-4FJ2   Office  PC");
    assert!(
        reply.starts_with("DESKTOP-4FJ2 is now called Office PC."),
        "{reply}"
    );
    assert_eq!(bot.name(id), "Office PC");
    assert!(n.say(&mut bot, "/devices").starts_with("Office PC  "));
    assert_eq!(row(&bot, id)["a"], "Office PC");
    n.say(&mut bot, "/menu");
    assert!(
        common::buttons(&bot.take_keys())
            .iter()
            .any(|(label, _)| label.starts_with("Office PC · ")),
    );
    // The new name, in any letter case, and the old alias both reach the device.
    assert_eq!(n.dial(&mut bot, "/status office pc").target.device_id, id);
    assert_eq!(
        n.dial(&mut bot, "/uptime DESKTOP-4FJ2").target.device_id,
        id
    );
    // A reply names the device by its new name.
    let ask = n.say(&mut bot, "/restart Office PC");
    assert!(ask.starts_with("Restart Office PC?"), "{ask}");

    // A name with spaces is the device part too: the rest is the new name.
    let again = n.say(&mut bot, "/rename Office PC Desk");
    assert!(
        again.starts_with("Office PC is now called Desk."),
        "{again}"
    );
    // The name alone goes back to the alias.
    let back = n.say(&mut bot, "/rename desk");
    assert_eq!(
        back,
        "Desk shows the name the device reported again: DESKTOP-4FJ2."
    );
    assert_eq!(bot.name(id), "DESKTOP-4FJ2");
    assert!(row(&bot, id)["a"] == "DESKTOP-4FJ2");
}

#[test]
fn a_name_must_be_plain_short_and_not_another_devices() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    let a = approved(&mut bot, &mut n, "PC-A");
    approved(&mut bot, &mut n, "PC-B");
    for bad in ["<b>x</b>", "a\u{202e}b", &"x".repeat(33)] {
        let reply = n.say(&mut bot, &format!("/rename PC-A {bad}"));
        assert!(reply.starts_with("The name was not changed."), "{reply}");
    }
    let taken = n.say(&mut bot, "/rename PC-A pc-b");
    assert!(
        taken.contains("another device already has the name"),
        "{taken}"
    );
    assert_eq!(bot.name(a), "PC-A");
    let ok = n.say(&mut bot, &format!("/rename PC-A {}", "y".repeat(32)));
    assert!(ok.contains("is now called"), "{ok}");
    let usage = n.say(&mut bot, "/rename");
    assert!(usage.starts_with("Send /rename NAME NEW NAME"), "{usage}");
    let none = n.say(&mut bot, "/rename nothing-here New");
    assert!(none.starts_with("No approved device matches"), "{none}");
}

#[test]
fn groups_order_the_lists_and_keep_the_first_spelling() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    let lone = approved(&mut bot, &mut n, "nas");
    let a = approved(&mut bot, &mut n, "laptop");
    let b = approved(&mut bot, &mut n, "desktop");
    let w = approved(&mut bot, &mut n, "work-pc");
    // Without labels, the list is as before.
    assert!(!n.say(&mut bot, "/devices").contains(':'));
    let set = n.say(&mut bot, "/group laptop Ev");
    assert!(set.starts_with("laptop is in the group Ev now."), "{set}");
    // Another letter case joins the same group, with its spelling.
    n.say(&mut bot, "/group desktop ev");
    n.say(&mut bot, "/group work-pc İş");
    assert_eq!(row(&bot, b)["g"], "Ev");
    assert_eq!(row(&bot, w)["g"], "İş");
    assert!(row(&bot, lone)["g"].is_null());
    let list = n.say(&mut bot, "/devices");
    let heads: Vec<&str> = list.lines().filter(|l| l.ends_with(':')).collect();
    assert_eq!(heads, ["Ev:", "İş:", "No group:"], "{list}");
    assert!(
        list.contains("\n  laptop  ") && list.contains("\n  nas  "),
        "{list}"
    );
    let groups = n.say(&mut bot, "/group");
    assert!(groups.starts_with("Groups: Ev (2), İş (1)."), "{groups}");

    n.say(&mut bot, "/menu");
    let labels: Vec<String> = common::buttons(&bot.take_keys())
        .into_iter()
        .map(|(l, _)| l)
        .take(4)
        .collect();
    assert!(labels[0].starts_with("[Ev] "), "{labels:?}");
    assert!(labels[2].starts_with("[İş] work-pc"), "{labels:?}");
    assert!(labels[3].starts_with("nas · "), "{labels:?}");

    let long = n.say(&mut bot, &format!("/group nas {}", "g".repeat(17)));
    assert!(long.starts_with("The group was not changed."), "{long}");
    let out = n.say(&mut bot, "/group laptop");
    assert_eq!(out, "laptop is in no group now.");
    assert!(row(&bot, a)["g"].is_null());
}

#[test]
fn names_and_groups_survive_a_restart_and_a_backup() {
    let (paths, mut bot) = setup();
    let mut n = Next(1);
    let id = approved(&mut bot, &mut n, "DESKTOP-4FJ2");
    n.say(&mut bot, "/rename DESKTOP-4FJ2 Office PC");
    n.say(&mut bot, "/group Office PC İş");
    drop(bot);
    let bot = Bot::open(&paths).unwrap();
    assert_eq!(bot.name(id), "Office PC");
    assert_eq!(row(&bot, id)["g"], "İş");
    drop(bot);
    let fast = backup::Cost {
        m_kib: 64,
        t: 1,
        p: 1,
    };
    let file = backup::create(&paths, "correct horse battery staple", fast).unwrap();
    let new = Paths::new(temp_dir("botrename-restore"));
    backup::restore(&new, &file, "correct horse battery staple").unwrap();
    let bot = Bot::open(&new).unwrap();
    assert_eq!(bot.name(id), "Office PC");
    assert_eq!(row(&bot, id)["g"], "İş");
    // A device without a name or a group adds nothing to state.json.
    let state = std::fs::read_to_string(new.state()).unwrap();
    assert_eq!(state.matches("\"group\"").count(), 1, "{state}");
}

#[test]
fn a_group_update_asks_once_and_updates_each_device_of_the_group() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    let a = approved(&mut bot, &mut n, "laptop");
    let b = approved(&mut bot, &mut n, "desktop");
    let other = approved(&mut bot, &mut n, "nas");
    n.say(&mut bot, "/group laptop Ev");
    n.say(&mut bot, "/group desktop Ev");

    let usage = n.say(&mut bot, "/update group Ev");
    assert!(
        usage.starts_with("Send /update group LABEL X.Y.Z"),
        "{usage}"
    );
    let none = n.say(&mut bot, "/update group Yox 1.9.0");
    assert!(
        none.starts_with("No approved device is in the group Yox."),
        "{none}"
    );
    let same = n.say(&mut bot, "/update group Ev 1.8.1");
    assert!(
        same.starts_with("Every device in Ev already runs 1.8.1."),
        "{same}"
    );

    let confirm = "/update group Ev 1.9.0 confirm".to_owned();
    let ask = n.say(&mut bot, "/update group ev 1.9.0");
    assert!(ask.starts_with("Update 2 devices in Ev to 1.9.0?"), "{ask}");
    assert!(ask.contains("- laptop (1.8.1)") && ask.contains("- desktop (1.8.1)"));
    assert!(!ask.contains("nas"), "{ask}");
    assert!(ask.ends_with(&confirm), "{ask}");
    assert_eq!(bot.take_keys(), Keys::Commands(vec![confirm.clone()]));
    assert!(bot.take_dials().is_empty());

    // A confirm for another version only asks again, about that version, so the first
    // confirm now only asks again too.
    let other_version = n.say(&mut bot, "/update group Ev 1.9.1 confirm");
    assert!(
        other_version.starts_with("Update 2 devices in Ev to 1.9.1?"),
        "{other_version}"
    );
    assert!(bot.take_dials().is_empty());
    let asked_again = n.say(&mut bot, &confirm);
    assert!(
        asked_again.starts_with("Update 2 devices in Ev to 1.9.0?"),
        "{asked_again}"
    );
    assert!(bot.take_dials().is_empty());

    let done = n.say(&mut bot, &confirm);
    assert!(
        done.starts_with("Updating 2 devices in Ev to 1.9.0:"),
        "{done}"
    );
    let dials = bot.take_dials();
    let v = Version::parse("1.9.0").unwrap();
    let mut got: Vec<(DeviceId, Op)> = dials.iter().map(|d| (d.target.device_id, d.op)).collect();
    got.sort_by_key(|(id, _)| *id);
    let mut want = vec![(a, Op::Update(v)), (b, Op::Update(v))];
    want.sort_by_key(|(id, _)| *id);
    assert_eq!(got, want);
    assert!(dials.iter().all(|d| d.target.device_id != other));
    // A second confirm does nothing new: the question was used.
    let again = n.say(&mut bot, &confirm);
    assert!(again.starts_with("Update 2 devices"), "{again}");
    assert!(bot.take_dials().is_empty());
    // A single-device update still works as before.
    n.say(&mut bot, "/update nas 1.9.0");
    let d = n.dial(&mut bot, &format!("/update {other} 1.9.0 confirm"));
    assert_eq!(d.target.device_id, other);
}

#[test]
fn the_page_renames_and_groups_with_strict_fields() {
    let id = DeviceId::new();
    assert_eq!(
        AppAction::parse(&format!(
            r#"{{"v":2,"op":"rename","dev":"{id}","name":"Office PC"}}"#
        )),
        Some(AppAction::Rename(id, "Office PC".into()))
    );
    assert_eq!(
        AppAction::parse(&format!(
            r#"{{"v":2,"op":"group","dev":"{id}","label":""}}"#
        )),
        Some(AppAction::Group(id, String::new()))
    );
    for bad in [
        format!(r#"{{"v":2,"op":"rename","dev":"{id}"}}"#),
        format!(r#"{{"v":2,"op":"rename","dev":"{id}","label":"x"}}"#),
        format!(r#"{{"v":2,"op":"group","dev":"{id}","name":"x"}}"#),
        format!(r#"{{"v":2,"op":"status","dev":"{id}","name":"x"}}"#),
        r#"{"v":2,"op":"rename","name":"x"}"#.to_owned(),
    ] {
        assert_eq!(AppAction::parse(&bad), None, "{bad}");
    }

    let (_, mut bot) = setup();
    let mut n = Next(1);
    let id = approved(&mut bot, &mut n, "DESKTOP-4FJ2");
    let reply = n.app(
        &mut bot,
        &format!(r#"{{"v":2,"op":"rename","dev":"{id}","name":"Office PC"}}"#),
    );
    assert!(reply.contains("is now called Office PC"), "{reply}");
    let reply = n.app(
        &mut bot,
        &format!(r#"{{"v":2,"op":"group","dev":"{id}","label":"Ev"}}"#),
    );
    assert!(
        reply.starts_with("Office PC is in the group Ev now."),
        "{reply}"
    );
    assert_eq!(row(&bot, id)["a"], "Office PC");
    assert_eq!(row(&bot, id)["g"], "Ev");
    // The page's text is checked again in the bot.
    let bad = n.app(
        &mut bot,
        &format!(r#"{{"v":2,"op":"rename","dev":"{id}","name":"<script>"}}"#),
    );
    assert!(bad.starts_with("The name was not changed."), "{bad}");
    let clear = n.app(
        &mut bot,
        &format!(r#"{{"v":2,"op":"rename","dev":"{id}","name":""}}"#),
    );
    assert!(clear.contains("DESKTOP-4FJ2"), "{clear}");
    assert_eq!(bot.name(id), "DESKTOP-4FJ2");
}

/// A device with every setting the owner can give it: a name, a group, the offline and health
/// alerts and a schedule. Its delete leaves nothing of it in `state.json` or the journal's
/// settings, also after a restart.
#[test]
fn a_delete_drops_every_setting_of_the_device() {
    let (paths, mut bot) = setup();
    let mut n = Next(1);
    let id = approved(&mut bot, &mut n, "DESKTOP-4FJ2");
    let keep = approved(&mut bot, &mut n, "LAPTOP-9");
    n.say(&mut bot, "/rename DESKTOP-4FJ2 Office PC");
    n.say(&mut bot, "/group Office PC Work");
    n.say(&mut bot, "/watch Office PC on");
    n.say(&mut bot, "/alert Office PC disk 15");
    n.say(&mut bot, "/schedule Office PC daily 03:00 status");
    n.say(&mut bot, "/watch LAPTOP-9 on");
    let state = std::fs::read_to_string(paths.state()).unwrap();
    assert!(state.contains(&id.to_string()), "{state}");
    let first = n.say(&mut bot, &format!("/delete {id}"));
    let mut dials = bot.take_dials();
    assert_eq!(dials.len(), 1, "{first}");
    let d = dials.remove(0);
    assert_eq!(d.op, Op::Unpair);
    let gone = Err(dial::DialError::Unreachable("connect: timed out".into()));
    bot.finish_dial(&d, gone, NOW).unwrap();
    let state = std::fs::read_to_string(paths.state()).unwrap();
    assert!(!state.contains(&id.to_string()), "{state}");
    assert!(state.contains(&keep.to_string()), "{state}");
    assert!(bot.watched(keep));
    drop(bot);
    let bot = Bot::open(&paths).unwrap();
    assert!(!bot.watched(id));
    assert!(bot.watched(keep));
    let state = std::fs::read_to_string(paths.state()).unwrap();
    assert!(!state.contains(&id.to_string()), "{state}");
}
