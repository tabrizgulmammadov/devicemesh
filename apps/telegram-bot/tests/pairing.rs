#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{OWNER, msg, temp_dir};
use devicemesh_bot::i18n::Lang;
use devicemesh_bot::registry::AuthState;
use devicemesh_bot::telegram::Update;
use devicemesh_bot::*;
use devicemesh_protocol::*;
use devicemesh_release::Version;

const NOW: u64 = 1_800_000_000_000;

/// An installed bot with a bound owner.
fn setup() -> (Paths, Bot) {
    let paths = Paths::new(temp_dir("botpair"));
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

    /// `/delete ID`. An approved device is asked to forget its pairing first; here it does not
    /// answer, and the bot deletes it anyway. Returns the last reply.
    fn delete(&mut self, bot: &mut Bot, id: DeviceId) -> String {
        let first = self.say(bot, &format!("/delete {id}"));
        let mut dials = bot.take_dials();
        if dials.is_empty() {
            return first;
        }
        assert_eq!(dials.len(), 1);
        let d = dials.remove(0);
        assert_eq!((d.op, d.target.device_id), (Op::Unpair, id));
        assert_eq!(
            auth(bot, id),
            Some(AuthState::Authorized),
            "deleted before the answer"
        );
        let gone = Err(dial::DialError::Unreachable("connect: timed out".into()));
        bot.finish_dial(&d, gone, NOW).unwrap()
    }

    /// A command that dials: the reply comes later, from `finish_dial`.
    fn dial(&mut self, bot: &mut Bot, text: &str) -> Dial {
        self.0 += 1;
        assert!(bot.handle(&msg(self.0, text), NOW).unwrap().is_none());
        only_dial(bot)
    }
}

/// What `devicemesh-agent pair` sends (apps/agent/src/lib.rs).
fn request(code: &PairingCode, alias: &str) -> (Envelope, DeviceId, SigningKey) {
    request_from(code, alias, "windows")
}

fn request_from(code: &PairingCode, alias: &str, os: &str) -> (Envelope, DeviceId, SigningKey) {
    let key = generate_signing_key().unwrap();
    let id = DeviceId::new();
    let req = PairRequest {
        pairing_id: code.pairing_id,
        owner_id: code.owner_id,
        device_id: id,
        device_public_key: key_to_text(&key.verifying_key()),
        alias: alias.into(),
        os: os.into(),
        os_version: String::new(),
        agent_version: "0.1.0".into(),
        addresses: Addresses {
            local: vec![std::net::Ipv4Addr::LOCALHOST.into()],
            port: Some(47100),
            ..Addresses::default()
        },
        created_at: NOW,
        mac: pair_mac(code, id, &key.verifying_key()),
    };
    (Envelope::seal(Kind::Pair, &req, &key).unwrap(), id, key)
}

#[test]
fn approving_a_mac_says_which_permissions_the_screen_needs() {
    let (_paths, mut bot) = setup();
    let mut n = Next(1);
    let code = common::code_of(&bot);
    let (env, id, _key) = request_from(&code, "MACBOOK", "macos");
    common::accept(&mut bot, &env, NOW + 1).unwrap().unwrap();
    let reply = n.say(&mut bot, &format!("/approve {id}"));
    assert!(reply.starts_with("Approved MACBOOK."), "{reply}");
    assert!(
        reply.contains("Screen Recording") && reply.contains("Accessibility"),
        "{reply}"
    );
}

fn auth(bot: &Bot, id: DeviceId) -> Option<AuthState> {
    bot.state.registry.get(id).map(|d| d.auth)
}

#[test]
fn pair_then_approve_and_it_survives_a_restart() {
    let (paths, mut bot) = setup();
    let mut n = Next(1);
    let code = common::code_of(&bot);
    let (env, id, _) = request(&code, "OFFICE-PC");

    common::accept(&mut bot, &env, NOW + 1).unwrap().unwrap();
    assert_eq!(auth(&bot, id), Some(AuthState::Pending));
    // The same device cannot be added twice.
    assert!(common::accept(&mut bot, &env, NOW + 2).unwrap().is_err());

    // A prefix or an alias does not approve.
    let short = id.to_string()[..8].to_owned();
    for arg in [short.as_str(), "OFFICE-PC"] {
        n.say(&mut bot, &format!("/approve {arg}"));
        assert_eq!(auth(&bot, id), Some(AuthState::Pending));
    }
    let reply = n.say(&mut bot, &format!("/approve {id}"));
    assert!(reply.starts_with("Approved OFFICE-PC"), "{reply}");
    assert!(n.say(&mut bot, "/devices").contains(&short));
    drop(bot);

    let bot = Bot::open(&paths).unwrap();
    assert_eq!(auth(&bot, id), Some(AuthState::Authorized));
}

#[test]
fn delete_needs_the_full_device_id() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    let code = common::code_of(&bot);
    let (env, id, _) = request(&code, "OFFICE-PC");
    common::accept(&mut bot, &env, NOW).unwrap().unwrap();
    n.say(&mut bot, &format!("/approve {id}"));

    let reply = n.say(&mut bot, "/delete office-pc");
    assert!(reply.contains(&format!("/delete {id}")), "{reply}");
    assert_eq!(auth(&bot, id), Some(AuthState::Authorized));

    let reply = n.delete(&mut bot, id);
    assert!(
        reply.starts_with("Deleted OFFICE-PC from the bot."),
        "{reply}"
    );
    assert!(
        reply.contains("sudo devicemesh-pair --reset")
            && reply.contains(r#"devicemesh-pair.ps1" -Reset"#)
            && reply.contains("did not confirm that it forgot this pairing"),
        "{reply}"
    );
    assert_eq!(auth(&bot, id), None);
    // Gone: the same command finds nothing now.
    let reply = n.delete(&mut bot, id);
    assert!(reply.starts_with("No device matches"), "{reply}");
}

#[test]
fn revoke_is_the_older_name_of_delete() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    let code = common::code_of(&bot);
    let (env, id, _) = request(&code, "OFFICE-PC");
    common::accept(&mut bot, &env, NOW).unwrap().unwrap();
    n.say(&mut bot, &format!("/approve {id}"));

    let reply = n.say(&mut bot, "/revoke office-pc");
    assert!(reply.contains(&format!("/delete {id}")), "{reply}");
    let reply = n.say(&mut bot, &format!("/revoke {id}"));
    assert!(reply.starts_with("Deleting OFFICE-PC."), "{reply}");
    let d = only_dial(&mut bot);
    assert_eq!(d.op, Op::Unpair);
    let reply = bot
        .finish_dial(&d, Err(dial::DialError::Unreachable("x".into())), NOW)
        .unwrap();
    assert!(
        reply.starts_with("Deleted OFFICE-PC from the bot."),
        "{reply}"
    );
    assert_eq!(auth(&bot, id), None);
}

#[test]
fn delete_texts_name_the_reset_commands_in_each_language() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    for (lang, start, unix) in [
        (
            Lang::Az,
            "PC botdan silindi.",
            "sudo devicemesh-pair --reset",
        ),
        (
            Lang::Ru,
            "PC удалено из бота.",
            "sudo devicemesh-pair --reset",
        ),
    ] {
        bot.set_lang(lang, true).unwrap();
        let code = common::code_of(&bot);
        let (env, id, _) = request(&code, "PC");
        common::accept(&mut bot, &env, NOW).unwrap().unwrap();
        let reply = n.delete(&mut bot, id);
        assert!(reply.starts_with(start), "{reply}");
        assert!(
            reply.contains(unix) && reply.contains(r#".ps1" -Reset"#),
            "{reply}"
        );
        assert_eq!(auth(&bot, id), None);
    }
    // With QR pairing, the commands are those of a QR join, with this bot's address.
    bot.set_lang(Lang::En, true).unwrap();
    bot.join_url = Some("https://bot.example.com".into());
    let code = common::code_of(&bot);
    let (env, id, _) = request(&code, "PC");
    common::accept(&mut bot, &env, NOW).unwrap().unwrap();
    let reply = n.delete(&mut bot, id);
    assert!(
        reply.contains("sudo devicemesh-pair --bot https://bot.example.com --reset")
            && reply.contains(r#"devicemesh-pair.ps1" -Bot https://bot.example.com -Reset"#),
        "{reply}"
    );
}

#[test]
fn old_state_backup_cannot_undo_a_delete_and_lost_state_keeps_decisions() {
    let (paths, mut bot) = setup();
    let mut n = Next(1);
    let mut ids = Vec::new();
    for alias in ["A", "B"] {
        let code = common::code_of(&bot);
        let (env, id, _) = request(&code, alias);
        common::accept(&mut bot, &env, NOW).unwrap().unwrap();
        n.say(&mut bot, &format!("/approve {id}"));
        ids.push(id);
    }
    let before_delete = std::fs::read(paths.state()).unwrap();
    n.delete(&mut bot, ids[0]);
    drop(bot);

    // A state file from before the delete.
    std::fs::write(paths.state(), &before_delete).unwrap();
    let bot = Bot::open(&paths).unwrap();
    assert_eq!(auth(&bot, ids[0]), None);
    assert_eq!(auth(&bot, ids[1]), Some(AuthState::Authorized));
    drop(bot);

    // Both state files damaged: the journal restores every decision.
    std::fs::write(paths.state(), "{").unwrap();
    std::fs::write(paths.dir.join("state.json.bak"), "{").unwrap();
    let bot = Bot::open(&paths).unwrap();
    assert!(bot.rebuilt);
    assert_eq!(auth(&bot, ids[0]), None);
    assert_eq!(auth(&bot, ids[1]), Some(AuthState::Authorized));
}

/// The same device (Device ID and key) asks to pair again with a new code.
fn request_again(code: &PairingCode, id: DeviceId, key: &SigningKey) -> Envelope {
    let again = PairRequest {
        pairing_id: code.pairing_id,
        owner_id: code.owner_id,
        device_id: id,
        device_public_key: key_to_text(&key.verifying_key()),
        alias: "PC".into(),
        os: "windows".into(),
        os_version: String::new(),
        agent_version: "0.1.0".into(),
        addresses: Addresses::default(),
        created_at: NOW,
        mac: pair_mac(code, id, &key.verifying_key()),
    };
    Envelope::seal(Kind::Pair, &again, key).unwrap()
}

#[test]
fn a_known_device_cannot_pair_again_with_the_same_id() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    let code = common::code_of(&bot);
    let (env, id, key) = request(&code, "PC");
    common::accept(&mut bot, &env, NOW).unwrap().unwrap();
    n.say(&mut bot, &format!("/approve {id}"));

    let code = common::code_of(&bot);
    let env = request_again(&code, id, &key);
    assert_eq!(
        common::accept(&mut bot, &env, NOW).unwrap(),
        Err("device ID already known".into())
    );
    assert_eq!(auth(&bot, id), Some(AuthState::Authorized));
}

#[test]
fn a_deleted_device_pairs_again_with_the_same_id_and_key() {
    let (paths, mut bot) = setup();
    let mut n = Next(1);
    let code = common::code_of(&bot);
    let (env, id, key) = request(&code, "PC");
    common::accept(&mut bot, &env, NOW).unwrap().unwrap();
    n.say(&mut bot, &format!("/approve {id}"));
    n.delete(&mut bot, id);
    assert_eq!(auth(&bot, id), None);

    // A new code: the same Device ID and key are pending again, not approved.
    let code = common::code_of(&bot);
    let env = request_again(&code, id, &key);
    common::accept(&mut bot, &env, NOW).unwrap().unwrap();
    assert_eq!(auth(&bot, id), Some(AuthState::Pending));

    // A restart replays the first pairing's approve and delete, but they belong to that
    // pairing: the new one stays pending.
    drop(bot);
    let bot = Bot::open(&paths).unwrap();
    assert_eq!(auth(&bot, id), Some(AuthState::Pending));
    drop(bot);
    // Lost state files: the journal alone gives the same.
    std::fs::remove_file(paths.state()).unwrap();
    std::fs::remove_file(paths.state().with_extension("json.bak")).unwrap();
    let mut bot = Bot::open(&paths).unwrap();
    assert_eq!(auth(&bot, id), Some(AuthState::Pending));

    let mut n = Next(100);
    assert_eq!(n.say(&mut bot, &format!("/approve {id}")), "Approved PC.");
    drop(bot);
    let bot = Bot::open(&paths).unwrap();
    assert_eq!(auth(&bot, id), Some(AuthState::Authorized));
}

/// After the upgrade: a journal and a state file of an older bot that revoked a device.
#[test]
fn a_device_an_older_bot_revoked_is_gone_after_the_upgrade_and_may_pair_again() {
    let (paths, mut bot) = setup();
    let mut n = Next(1);
    let mut ids = Vec::new();
    for alias in ["OLD", "KEPT"] {
        let code = common::code_of(&bot);
        let (env, id, key) = request(&code, alias);
        common::accept(&mut bot, &env, NOW).unwrap().unwrap();
        n.say(&mut bot, &format!("/approve {id}"));
        ids.push((id, key));
    }
    drop(bot);
    let (old, key) = &ids[0];
    let (mut j, _) =
        devicemesh_store::Journal::open::<serde_json::Value>(&paths.journal()).unwrap();
    j.append(&serde_json::json!({ "rec": "device_revoked", "device_id": old, "at": NOW }))
        .unwrap();
    drop(j);
    for file in [paths.state(), paths.state().with_extension("json.bak")] {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        let mut state: serde_json::Value = serde_json::from_str(&text).unwrap();
        for d in state["registry"]["devices"]
            .as_object_mut()
            .unwrap()
            .values_mut()
        {
            d.as_object_mut().unwrap().remove("pairing_id");
        }
        state["registry"]["devices"][old.to_string()]["auth"] = "revoked".into();
        std::fs::write(&file, state.to_string()).unwrap();
    }

    let mut bot = Bot::open(&paths).unwrap();
    assert!(!bot.rebuilt);
    assert_eq!(auth(&bot, *old), None);
    assert_eq!(auth(&bot, ids[1].0), Some(AuthState::Authorized));
    let list = n.say(&mut bot, "/devices");
    assert!(!list.contains("OLD"), "{list}");

    let code = common::code_of(&bot);
    common::accept(&mut bot, &request_again(&code, *old, key), NOW)
        .unwrap()
        .unwrap();
    assert_eq!(auth(&bot, *old), Some(AuthState::Pending));
    drop(bot);
    let bot = Bot::open(&paths).unwrap();
    assert_eq!(auth(&bot, *old), Some(AuthState::Pending));
    assert_eq!(auth(&bot, ids[1].0), Some(AuthState::Authorized));
}

#[test]
fn a_backup_after_a_delete_restores_without_the_device() {
    let (paths, mut bot) = setup();
    let mut n = Next(1);
    let gone = approved(&mut bot, &mut n, "OLD-PC");
    let kept = approved(&mut bot, &mut n, "OFFICE-PC");
    n.delete(&mut bot, gone);
    drop(bot);
    let fast = backup::Cost {
        m_kib: 64,
        t: 1,
        p: 1,
    };
    let file = backup::create(&paths, "correct horse battery staple", fast).unwrap();
    let new = Paths::new(common::temp_dir("botpair-restore"));
    backup::restore(&new, &file, "correct horse battery staple").unwrap();
    let bot = Bot::open(&new).unwrap();
    assert_eq!(auth(&bot, gone), None);
    assert_eq!(auth(&bot, kept), Some(AuthState::Authorized));
}

#[test]
fn a_delete_drops_the_open_commands_of_the_device() {
    let (paths, mut bot) = setup();
    let mut n = Next(1);
    let id = approved(&mut bot, &mut n, "OFFICE-PC");
    n.0 += 1;
    let data = format!(r#"{{"v":2,"op":"restart","dev":"{id}"}}"#);
    assert!(bot.handle(&app(n.0, OWNER, &data), NOW).unwrap().is_none());
    let restart = only_dial(&mut bot);
    let answer = dial::Answer {
        result: restart_result(&restart, OpState::Executing),
        unacked: Vec::new(),
        seq: 0,
        agent_version: String::new(),
        display: None,
        relay_url: None,
        nics: Vec::new(),
        path: dial::Path::Unknown,
        rtt_ms: 0,
    };
    bot.finish_dial(&restart, Ok(answer), NOW).unwrap();
    assert!(bot.awaits_result(restart.command_id));
    // A status whose dial is still out when the owner deletes the device.
    let status = n.dial(&mut bot, "/status office-pc");
    n.delete(&mut bot, id);
    assert!(!bot.awaits_result(restart.command_id));
    let done = restart_result(&restart, OpState::Completed { output: None });
    assert!(bot.late_results(id, &[done], NOW).unwrap().is_empty());
    bot.finish_dial(&status, Err(dial::DialError::Unreachable("x".into())), NOW)
        .unwrap();
    assert_eq!(auth(&bot, id), None);
    // After a restart too: the journal still holds the open restart, the bot does not.
    drop(bot);
    let mut bot = Bot::open(&paths).unwrap();
    assert!(!bot.awaits_result(restart.command_id));
    assert!(bot.interrupted(NOW).unwrap().is_empty());
}

#[test]
fn rejecting_a_pending_device_deletes_it() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    let code = common::code_of(&bot);
    let (env, id, key) = request(&code, "PC");
    common::accept(&mut bot, &env, NOW).unwrap().unwrap();
    let reply = n.say(&mut bot, &format!("/delete {id}"));
    assert!(
        bot.take_dials().is_empty(),
        "a pending device is not dialed"
    );
    assert!(reply.starts_with("Deleted PC from the bot."), "{reply}");
    assert!(!reply.contains("did not confirm"), "{reply}");
    assert_eq!(auth(&bot, id), None);
    // The device may ask again with a new code.
    let code = common::code_of(&bot);
    common::accept(&mut bot, &request_again(&code, id, &key), NOW)
        .unwrap()
        .unwrap();
    assert_eq!(auth(&bot, id), Some(AuthState::Pending));
}

fn app(id: i64, from: i64, data: &str) -> Update {
    serde_json::from_value(serde_json::json!({
        "update_id": id,
        "message": {
            "message_id": 1,
            "from": { "id": from },
            "chat": { "id": from, "type": "private" },
            "web_app_data": { "data": data, "button_text": "Open DeviceMesh" }
        }
    }))
    .unwrap()
}

#[test]
fn mini_app_data_is_parsed_strictly() {
    assert_eq!(
        AppAction::parse(r#"{"v":2,"op":"devices"}"#),
        Some(AppAction::Devices)
    );
    assert_eq!(
        AppAction::parse(r#"{"v":2,"op":"pair"}"#),
        Some(AppAction::Pair)
    );
    assert_eq!(
        AppAction::parse(r#"{"v":2,"op":"ping"}"#),
        Some(AppAction::Ping)
    );
    let id = DeviceId::new();
    for (op, want) in [
        ("approve", AppAction::Approve(id)),
        ("revoke", AppAction::Delete(id)),
        ("delete", AppAction::Delete(id)),
        ("status", AppAction::Run(Op::Status, id)),
        ("uptime", AppAction::Run(Op::Uptime, id)),
        ("netdiag", AppAction::Run(Op::NetDiag, id)),
        ("publicip", AppAction::Run(Op::PublicIp, id)),
        ("restart", AppAction::Run(Op::Restart, id)),
        ("shutdown", AppAction::Run(Op::Shutdown, id)),
    ] {
        let data = format!(r#"{{"v":2,"op":"{op}","dev":"{id}"}}"#);
        assert_eq!(AppAction::parse(&data), Some(want), "{data}");
    }
    let update = format!(r#"{{"v":2,"op":"update","dev":"{id}","ver":"0.3.0"}}"#);
    assert_eq!(
        AppAction::parse(&update),
        Some(AppAction::Run(
            Op::Update(Version::parse("0.3.0").unwrap()),
            id
        ))
    );
    let update_no_ver = format!(r#"{{"v":2,"op":"update","dev":"{id}"}}"#);
    let update_bad_ver = format!(r#"{{"v":2,"op":"update","dev":"{id}","ver":"0.3"}}"#);
    let ver_on_restart = format!(r#"{{"v":2,"op":"restart","dev":"{id}","ver":"0.3.0"}}"#);
    for bad in [&update_no_ver, &update_bad_ver, &ver_on_restart] {
        assert_eq!(AppAction::parse(bad), None, "{bad}");
    }
    // ADR 0030: the functions that moved from the chat into the page.
    let fp = "a1b2-c3d4-e5f6-0718";
    assert_eq!(
        AppAction::parse(r#"{"v":2,"op":"updatebot","ver":"0.3.0"}"#),
        Some(AppAction::BotUpdate(Version::parse("0.3.0").unwrap()))
    );
    assert_eq!(
        AppAction::parse(&format!(
            r#"{{"v":2,"op":"desktop","dev":"{id}","mode":"view"}}"#
        )),
        Some(AppAction::Desktop(id, DesktopMode::View, None))
    );
    assert_eq!(
        AppAction::parse(&format!(
            r#"{{"v":2,"op":"desktop","dev":"{id}","mode":"control","fp":"A1B2-C3D4-E5F6-0718"}}"#
        )),
        Some(AppAction::Desktop(
            id,
            DesktopMode::Control,
            Some(fp.into())
        ))
    );
    assert_eq!(
        AppAction::parse(&format!(r#"{{"v":2,"op":"desktopstop","dev":"{id}"}}"#)),
        Some(AppAction::DesktopStop(id))
    );
    assert_eq!(
        AppAction::parse(r#"{"v":2,"op":"viewers"}"#),
        Some(AppAction::Viewers)
    );
    assert_eq!(
        AppAction::parse(&format!(r#"{{"v":2,"op":"viewerrevoke","fp":"{fp}"}}"#)),
        Some(AppAction::ViewerRevoke(fp.into()))
    );
    for bad in [
        r#"{"v":2,"op":"updatebot"}"#.to_owned(),
        format!(r#"{{"v":2,"op":"updatebot","dev":"{id}","ver":"0.3.0"}}"#),
        format!(r#"{{"v":2,"op":"desktop","dev":"{id}"}}"#),
        format!(r#"{{"v":2,"op":"desktop","dev":"{id}","mode":"stop"}}"#),
        format!(r#"{{"v":2,"op":"desktop","dev":"{id}","mode":"view","fp":"not-a-print"}}"#),
        r#"{"v":2,"op":"desktop","mode":"view"}"#.to_owned(),
        format!(r#"{{"v":2,"op":"status","dev":"{id}","mode":"view"}}"#),
        format!(r#"{{"v":2,"op":"status","dev":"{id}","fp":"{fp}"}}"#),
        format!(r#"{{"v":2,"op":"desktopstop","dev":"{id}","mode":"view"}}"#),
        r#"{"v":2,"op":"viewerrevoke"}"#.to_owned(),
        // Adding a viewer key stays in the chat: no page action exists for it.
        r#"{"v":2,"op":"vieweradd","fp":"a1b2-c3d4-e5f6-0718"}"#.to_owned(),
    ] {
        assert_eq!(AppAction::parse(&bad), None, "{bad}");
    }
    let long = format!(r#"{{"v":2,"op":"ping","x":"{}"}}"#, "a".repeat(5000));
    let confirm = format!(r#"{{"v":2,"op":"restart confirm","dev":"{id}"}}"#);
    let extra = format!(r#"{{"v":2,"op":"status","dev":"{id}","x":1}}"#);
    let dev_on_list = format!(r#"{{"v":2,"op":"devices","dev":"{id}"}}"#);
    for bad in [
        // A page from before ADR 0018 asked only; it must not act now.
        r#"{"v":1,"op":"devices"}"#,
        r#"{"v":2,"op":"restart"}"#,
        confirm.as_str(),
        extra.as_str(),
        dev_on_list.as_str(),
        r#"{"v":2,"op":"approve","dev":"x"}"#,
        r#"{"v":2,"op":"status"}"#,
        r#"{"v":2}"#,
        "not json",
        "",
        long.as_str(),
    ] {
        assert_eq!(AppAction::parse(bad), None, "{bad:.40}");
    }
}

#[test]
fn mini_app_data_only_from_the_owner_approves_and_deletes() {
    use base64::Engine;
    let (_, mut bot) = setup();
    let code = common::code_of(&bot);
    let (env, id, key) = request(&code, "OFFICE-PC");
    common::accept(&mut bot, &env, NOW).unwrap().unwrap();
    assert_eq!(bot.take_keys(), Keys::App);

    assert!(
        bot.handle(&app(10, 999, r#"{"v":2,"op":"devices"}"#), NOW)
            .unwrap()
            .is_none()
    );
    let list = bot
        .handle(&app(11, OWNER, r#"{"v":2,"op":"devices"}"#), NOW)
        .unwrap()
        .unwrap()
        .1;
    assert!(list.contains("1 devices"), "{list}");
    assert_eq!(bot.take_keys(), Keys::App);

    // The page shows the fingerprint from the snapshot in its warning before Approve.
    let base = "https://owner.github.io/devicemesh/";
    let url = bot.app_url(base, NOW);
    let frag = url.strip_prefix(&format!("{base}#s=")).unwrap();
    let snap: serde_json::Value = serde_json::from_slice(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(frag)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(snap["d"][0]["f"], fingerprint(&key.verifying_key()));

    // The owner confirmed in the page (ADR 0018): the bot acts at once.
    let data = format!(r#"{{"v":2,"op":"approve","dev":"{id}"}}"#);
    let done = bot.handle(&app(12, OWNER, &data), NOW).unwrap().unwrap().1;
    assert_eq!(done, "Approved OFFICE-PC.");
    assert_eq!(bot.take_keys(), Keys::App);
    assert_eq!(auth(&bot, id), Some(AuthState::Authorized));
    let again = bot.handle(&app(13, OWNER, &data), NOW).unwrap().unwrap().1;
    assert!(again.starts_with("No pending device"), "{again}");
    let snap_after = bot.app_url(base, NOW);
    assert!(
        !snap_after.contains(&fingerprint(&key.verifying_key())),
        "fingerprint only for pending devices"
    );

    let data = format!(r#"{{"v":2,"op":"revoke","dev":"{id}"}}"#);
    let asked = bot.handle(&app(14, OWNER, &data), NOW).unwrap().unwrap().1;
    assert!(asked.starts_with("Deleting OFFICE-PC."), "{asked}");
    let d = only_dial(&mut bot);
    assert_eq!((d.op, d.target.device_id), (Op::Unpair, id));
    let done = bot
        .finish_dial(&d, Err(dial::DialError::Unreachable("x".into())), NOW)
        .unwrap();
    assert!(
        done.starts_with("Deleted OFFICE-PC from the bot."),
        "{done}"
    );
    assert_eq!(auth(&bot, id), None);
    let again = bot.handle(&app(15, OWNER, &data), NOW).unwrap().unwrap().1;
    assert!(again.starts_with("No device has this Device ID"), "{again}");
    let snap = bot.app_url(base, NOW);
    let frag = snap.strip_prefix(&format!("{base}#s=")).unwrap();
    let snap: serde_json::Value = serde_json::from_slice(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(frag)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        snap["d"],
        serde_json::json!([]),
        "a deleted device is not in the page"
    );

    // The new wire name does the same.
    let code = common::code_of(&bot);
    let (env, id, _) = request(&code, "LAPTOP");
    common::accept(&mut bot, &env, NOW).unwrap().unwrap();
    let data = format!(r#"{{"v":2,"op":"delete","dev":"{id}"}}"#);
    let done = bot.handle(&app(17, OWNER, &data), NOW).unwrap().unwrap().1;
    assert!(done.starts_with("Deleted LAPTOP from the bot."), "{done}");
    assert_eq!(auth(&bot, id), None);
}

#[test]
fn mini_app_runs_an_operation_and_the_snapshot_shows_its_outcome() {
    use base64::Engine;
    let (_, mut bot) = setup();
    let mut n = Next(1);
    let id = approved(&mut bot, &mut n, "OFFICE-PC");
    let data = format!(r#"{{"v":2,"op":"uptime","dev":"{id}"}}"#);
    assert!(bot.handle(&app(30, OWNER, &data), NOW).unwrap().is_none());
    let dials = bot.take_dials();
    let [d] = dials.as_slice() else {
        panic!("{}", dials.len())
    };
    assert_eq!((d.target.device_id, d.op), (id, Op::Uptime));
    bot.finish_dial(
        d,
        Err(dial::DialError::Unreachable("connect: timed out".into())),
        NOW + 5,
    )
    .unwrap();

    // A pending device gets no operation from the page either.

    let code = common::code_of(&bot);
    let (env, pending, _) = request(&code, "NEW-PC");
    common::accept(&mut bot, &env, NOW).unwrap().unwrap();
    let data = format!(r#"{{"v":2,"op":"status","dev":"{pending}"}}"#);
    let no = bot.handle(&app(40, OWNER, &data), NOW).unwrap().unwrap().1;
    assert!(no.starts_with("No approved device"), "{no}");
    assert!(bot.take_dials().is_empty());

    let code = common::code_of(&bot);
    let base = "https://owner.github.io/devicemesh/";
    let url = bot.app_url(base, NOW + 10);
    assert!(!url.contains(&code.encode()));
    let frag = url.strip_prefix(&format!("{base}#s=")).unwrap();
    let json = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(frag)
        .unwrap();
    let snap: serde_json::Value = serde_json::from_slice(&json).unwrap();
    assert!(snap.get("p").is_none(), "no pairing code since 1.5.0");
    let dev = snap["d"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == id.to_string())
        .unwrap();
    assert_eq!(
        dev["l"],
        serde_json::json!({ "op": "uptime", "r": "unreachable", "t": NOW + 5 })
    );
    // The page shows when the bot last heard from the device.
    assert_eq!(dev["w"], NOW);
    // Device output stays out of the page.
    assert!(!String::from_utf8(json).unwrap().contains("timed out"));
}

#[test]
fn live_mode_keeps_one_button() {
    use devicemesh_bot::telegram::live_markup;
    assert_eq!(
        live_markup(&Keys::App, Lang::En),
        serde_json::json!({ "remove_keyboard": true })
    );
    let m = live_markup(&Keys::Commands(vec!["/approve X".into()]), Lang::En);
    let rows = m["keyboard"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0][0], serde_json::json!({ "text": "/approve X" }));
}

#[test]
fn buttons_follow_the_reply() {
    use devicemesh_bot::telegram::markup;
    let base = "https://owner.github.io/devicemesh/#s=x";
    let url = Some(base);
    assert_eq!(markup(&Keys::App, None, Lang::En), None);
    assert_eq!(
        markup(&Keys::App, url, Lang::En).unwrap()["keyboard"][0][0]["web_app"]["url"],
        base
    );
    let m = markup(
        &Keys::Commands(vec!["/approve X".into(), "/revoke X".into()]),
        url,
        Lang::En,
    )
    .unwrap();
    let rows = m["keyboard"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0][0], serde_json::json!({ "text": "/approve X" }));
    assert_eq!(rows[2][0]["text"], "Open DeviceMesh");
}

#[test]
fn mini_app_snapshot_is_in_the_fragment_with_plain_aliases() {
    use base64::Engine;
    let (_, mut bot) = setup();
    // 50 devices with the longest alias: the size the spike checks against the URL limit.
    for i in 0..50 {
        let code = common::code_of(&bot);
        let alias = if i == 0 {
            "<b>x\nFingerprint: 0".to_owned()
        } else {
            format!("{i:0>32}")
        };
        common::accept(&mut bot, &request(&code, &alias).0, NOW)
            .unwrap()
            .unwrap();
    }
    let base = "https://owner.github.io/devicemesh/";
    let url = bot.app_url(base, NOW);
    let frag = url.strip_prefix(&format!("{base}#s=")).unwrap();
    let json = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(frag)
        .unwrap();
    let snap: serde_json::Value = serde_json::from_slice(&json).unwrap();
    assert_eq!(snap["v"], 1);
    assert_eq!(snap["t"], NOW);
    let devices = snap["d"].as_array().unwrap();
    assert_eq!(devices.len(), 50);
    assert!(devices.iter().all(|d| d["s"] == "pending"));
    assert!(
        devices.iter().any(|d| d["a"] == "?b?x?Fingerprint? 0"),
        "{devices:?}"
    );
    assert!(devices.iter().all(|d| d.get("u").is_none()));
    eprintln!("Mini App URL length for 50 devices: {}", url.len());
}

#[test]
fn the_page_gets_a_newer_release_for_approved_devices_only() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    approved(&mut bot, &mut n, "OFFICE-PC");
    let code = common::code_of(&bot);
    common::accept(&mut bot, &request(&code, "NEW-PC").0, NOW)
        .unwrap()
        .unwrap();
    let offer = |bot: &Bot| {
        let snap = bot.app_snapshot(NOW);
        snap["d"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| (d["a"].as_str().unwrap().to_owned(), d.get("u").cloned()))
            .collect::<Vec<_>>()
    };
    assert!(offer(&bot).iter().all(|(_, u)| u.is_none()));
    bot.latest_release = Version::parse("0.3.0");
    let got = offer(&bot);
    for (alias, u) in got {
        let want = (alias == "OFFICE-PC").then(|| serde_json::json!("0.3.0"));
        assert_eq!(u, want, "{alias}");
    }
}

#[test]
fn miniapp_url_must_be_https_without_a_fragment() {
    let (paths, _) = setup();
    let config = std::fs::read_to_string(paths.config()).unwrap();
    for (url, ok) in [
        ("https://owner.github.io/devicemesh/", true),
        ("http://owner.github.io/devicemesh/", false),
        ("https://owner.github.io/devicemesh/#s=x", false),
        ("javascript:alert(1)", false),
    ] {
        std::fs::write(paths.config(), format!("{config}miniapp_url = \"{url}\"\n")).unwrap();
        assert_eq!(load(&paths).is_ok(), ok, "{url}");
    }
}

fn approved(bot: &mut Bot, n: &mut Next, alias: &str) -> DeviceId {
    let code = common::code_of(bot);
    let (env, id, _) = request(&code, alias);
    common::accept(bot, &env, NOW + 1).unwrap().unwrap();
    n.say(bot, &format!("/approve {id}"));
    id
}

#[test]
fn device_command_is_journaled_then_dialed_with_the_registry_address() {
    let (paths, mut bot) = setup();
    let mut n = Next(1);
    let code = common::code_of(&bot);
    let (env, pending, _) = request(&code, "NEW-PC");
    common::accept(&mut bot, &env, NOW + 1).unwrap().unwrap();
    // A pending device gets no command.
    assert!(
        n.say(&mut bot, "/status NEW-PC")
            .starts_with("No approved device")
    );
    assert!(bot.take_dials().is_empty());

    let id = approved(&mut bot, &mut n, "OFFICE-PC");
    n.0 += 1;
    assert!(
        bot.handle(&msg(n.0, "/uptime office-pc"), NOW)
            .unwrap()
            .is_none()
    );
    let dials = bot.take_dials();
    let [d] = dials.as_slice() else {
        panic!("{}", dials.len())
    };
    assert_eq!(
        (d.target.device_id, d.op, d.chat_id),
        (id, Op::Uptime, OWNER)
    );
    assert_eq!(d.target.addrs, ["127.0.0.1:47100".parse().unwrap()]);
    let journal = std::fs::read_to_string(paths.journal()).unwrap();
    assert!(
        journal.contains(&format!("\"command_sent\",\"update_id\":{}", n.0)),
        "{journal}"
    );

    // Device text cannot reorder the reply; line breaks stay.
    let result = OpResult {
        command_id: d.command_id,
        device_id: id,
        op: Op::Uptime,
        seq: 5,
        state: OpState::Completed {
            output: Some("up 1 h\n\u{202e}evil\u{7}".into()),
        },
        at: NOW,
        run_id: None,
        output_cut: None,
    };
    let reply = bot
        .finish_dial(
            d,
            Ok(dial::Answer {
                result,
                unacked: Vec::new(),
                seq: 0,
                agent_version: String::new(),
                display: None,
                relay_url: None,
                nics: Vec::new(),
                path: dial::Path::Unknown,
                rtt_ms: 0,
            }),
            NOW,
        )
        .unwrap();
    assert_eq!(reply, "OFFICE-PC uptime:\nup 1 h\n?evil?");
    let reply = bot
        .finish_dial(
            d,
            Err(dial::DialError::Unreachable("connect: timed out".into())),
            NOW,
        )
        .unwrap();
    assert_eq!(reply, "OFFICE-PC is unreachable: connect: timed out");
    assert!(
        std::fs::read_to_string(paths.journal())
            .unwrap()
            .contains("command_done")
    );
    drop(bot);
    // The journal with the new records still opens.
    let bot = Bot::open(&paths).unwrap();
    assert_eq!(auth(&bot, pending), Some(AuthState::Pending));
    assert_eq!(bot.offset(), Some(n.0 + 1));
}

#[test]
fn same_alias_asks_for_the_device_id_and_deleted_gets_nothing() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    let a = approved(&mut bot, &mut n, "PC");
    let b = approved(&mut bot, &mut n, "PC");
    let ask = n.say(&mut bot, "/netdiag PC");
    assert!(
        ask.contains(&format!("/netdiag {a}")) && ask.contains(&format!("/netdiag {b}")),
        "{ask}"
    );
    assert!(bot.take_dials().is_empty());

    n.0 += 1;
    assert!(
        bot.handle(&msg(n.0, &format!("/publicip {b}")), NOW)
            .unwrap()
            .is_none()
    );
    assert_eq!(bot.take_dials()[0].target.device_id, b);

    n.delete(&mut bot, b);
    assert!(
        n.say(&mut bot, &format!("/status {b}"))
            .starts_with("No approved device")
    );
    assert!(bot.take_dials().is_empty());
}

fn only_dial(bot: &mut Bot) -> Dial {
    let mut dials = bot.take_dials();
    assert_eq!(dials.len(), 1);
    dials.remove(0)
}

fn restart_result(d: &Dial, state: OpState) -> OpResult {
    OpResult {
        command_id: d.command_id,
        device_id: d.target.device_id,
        op: d.op,
        seq: 1,
        state,
        at: NOW,
        run_id: None,
        output_cut: None,
    }
}

#[test]
fn update_names_a_version_asks_first_and_runs_only_that_version() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    let a = approved(&mut bot, &mut n, "OFFICE-PC");
    let usage = n.say(&mut bot, "/update office-pc");
    assert!(usage.starts_with("Send /update NAME X.Y.Z"), "{usage}");
    let usage = n.say(&mut bot, "/update office-pc v0.3");
    assert!(usage.starts_with("Send /update NAME X.Y.Z"), "{usage}");
    assert!(bot.take_dials().is_empty());

    let confirm = format!("/update {a} 0.3.0 confirm");
    let ask = n.say(&mut bot, "/update office-pc 0.3.0");
    assert!(ask.starts_with("Update OFFICE-PC to 0.3.0?"), "{ask}");
    assert!(ask.ends_with(&confirm), "{ask}");
    assert_eq!(bot.take_keys(), Keys::Commands(vec![confirm.clone()]));

    // A confirm for another version only asks again.
    let other = n.say(&mut bot, &format!("/update {a} 0.4.0 confirm"));
    assert!(other.starts_with("Update OFFICE-PC to 0.4.0?"), "{other}");
    assert!(bot.take_dials().is_empty());

    n.say(&mut bot, "/update office-pc 0.3.0");
    let d = n.dial(&mut bot, &confirm);
    assert_eq!(d.op, Op::Update(Version::parse("0.3.0").unwrap()));
    assert_eq!(d.target.device_id, a);
}

fn answer(d: &Dial, state: OpState, agent_version: &str) -> Result<dial::Answer, dial::DialError> {
    Ok(dial::Answer {
        result: OpResult {
            command_id: d.command_id,
            device_id: d.target.device_id,
            op: d.op,
            seq: 0,
            state,
            at: NOW,
            run_id: None,
            output_cut: None,
        },
        unacked: Vec::new(),
        seq: 0,
        agent_version: agent_version.into(),
        display: None,
        relay_url: None,
        nics: Vec::new(),
        path: dial::Path::Unknown,
        rtt_ms: 0,
    })
}

#[test]
fn after_an_update_the_bot_checks_the_version_quietly_and_reports_it() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    let a = approved(&mut bot, &mut n, "OFFICE-PC");
    let confirm = format!("/update {a} 0.3.0 confirm");
    n.say(&mut bot, "/update office-pc 0.3.0");
    let d = n.dial(&mut bot, &confirm);
    let installing = OpState::Completed {
        output: Some("installing 0.3.0".into()),
    };
    let reply = bot
        .finish_dial(&d, answer(&d, installing, "0.2.0"), NOW)
        .unwrap();
    assert!(reply.ends_with("tell you when it runs 0.3.0."), "{reply}");

    // Nothing is due yet.
    assert!(bot.update_checks(NOW).unwrap().is_empty());
    assert!(bot.take_dials().is_empty());

    // A due check is one quiet uptime; a failed one says nothing and waits again.
    let t = NOW + UPDATE_CHECK_MS;
    assert!(bot.update_checks(t).unwrap().is_empty());
    let check = only_dial(&mut bot);
    assert_eq!((check.op, check.version_check), (Op::Uptime, true));
    assert!(bot.update_checks(t).unwrap().is_empty());
    assert!(bot.take_dials().is_empty());
    let gone = Err(dial::DialError::Unreachable("restarting".into()));
    assert_eq!(bot.finish_dial(&check, gone, t).unwrap(), "");
    assert!(bot.update_checks(t + 1).unwrap().is_empty());
    assert!(bot.take_dials().is_empty());

    // The old version answers: still quiet.
    let t = t + UPDATE_CHECK_MS;
    bot.update_checks(t).unwrap();
    let check = only_dial(&mut bot);
    let up = OpState::Completed {
        output: Some("up 1 min".into()),
    };
    assert_eq!(
        bot.finish_dial(&check, answer(&check, up.clone(), "0.2.0"), t)
            .unwrap(),
        ""
    );

    // The new version answers: one note, and no more checks.
    let t = t + UPDATE_CHECK_MS;
    bot.update_checks(t).unwrap();
    let check = only_dial(&mut bot);
    let reply = bot
        .finish_dial(&check, answer(&check, up, "0.3.0"), t)
        .unwrap();
    assert_eq!(reply, "OFFICE-PC now runs 0.3.0.");
    assert!(bot.update_checks(t + UPDATE_WAIT_MS).unwrap().is_empty());
    assert!(bot.take_dials().is_empty());
}

#[test]
fn an_update_without_a_result_is_checked_and_a_silent_device_is_reported() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    let a = approved(&mut bot, &mut n, "OFFICE-PC");
    let confirm = format!("/update {a} 0.3.0 confirm");

    // A failed update starts no checks.
    n.say(&mut bot, "/update office-pc 0.3.0");
    let d = n.dial(&mut bot, &confirm);
    let failed = OpState::Failed {
        reason: "no signature".into(),
    };
    bot.finish_dial(&d, answer(&d, failed, "0.2.0"), NOW)
        .unwrap();
    assert!(bot.update_checks(NOW + UPDATE_WAIT_MS).unwrap().is_empty());
    assert!(bot.take_dials().is_empty());

    // The installer stopped the agent before the result: the bot checks anyway.
    n.say(&mut bot, "/update office-pc 0.3.0");
    let d = n.dial(&mut bot, &confirm);
    let cut = Err(dial::DialError::NoResult("connection lost".into()));
    let reply = bot.finish_dial(&d, cut, NOW).unwrap();
    assert!(reply.contains("result uncertain"), "{reply}");
    assert!(reply.ends_with("tell you when it runs 0.3.0."), "{reply}");
    bot.update_checks(NOW + UPDATE_CHECK_MS).unwrap();
    let check = only_dial(&mut bot);
    let gone = Err(dial::DialError::Unreachable("offline".into()));
    bot.finish_dial(&check, gone, NOW + UPDATE_CHECK_MS)
        .unwrap();

    let notes = bot.update_checks(NOW + UPDATE_WAIT_MS).unwrap();
    assert!(bot.take_dials().is_empty());
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].0, OWNER);
    assert!(
        notes[0]
            .1
            .starts_with("OFFICE-PC did not answer with 0.3.0 in 20 minutes."),
        "{}",
        notes[0].1
    );
    assert!(
        bot.update_checks(NOW + 2 * UPDATE_WAIT_MS)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn restart_asks_first_and_only_a_fresh_confirm_for_that_device_runs_it() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    let a = approved(&mut bot, &mut n, "OFFICE-PC");
    let b = approved(&mut bot, &mut n, "HOME-PC");
    let confirm = format!("/restart {a} confirm");

    let ask = n.say(&mut bot, "/restart office-pc");
    assert!(ask.starts_with("Restart OFFICE-PC?"), "{ask}");
    assert!(ask.ends_with(&confirm), "{ask}");
    assert_eq!(bot.take_keys(), Keys::Commands(vec![confirm.clone()]));
    assert!(bot.take_dials().is_empty());

    // A confirm for another device, or for another operation, only asks again.
    let other = n.say(&mut bot, &format!("/restart {b} confirm"));
    assert!(other.starts_with("Restart HOME-PC?"), "{other}");
    let old_button = n.say(&mut bot, &confirm);
    assert!(old_button.starts_with("Restart OFFICE-PC?"), "{old_button}");
    let other_op = n.say(&mut bot, &format!("/shutdown {a} confirm"));
    assert!(other_op.starts_with("Shut down OFFICE-PC?"), "{other_op}");
    assert!(bot.take_dials().is_empty());

    // An expired question only asks again.
    n.say(&mut bot, "/restart office-pc");
    n.0 += 1;
    let late = bot.handle(&msg(n.0, &confirm), NOW + CONFIRM_TTL_MS + 1);
    assert!(late.unwrap().unwrap().1.starts_with("Restart OFFICE-PC?"));
    assert!(bot.take_dials().is_empty());

    n.0 += 1;
    assert!(bot.handle(&msg(n.0, &confirm), NOW).unwrap().is_none());
    let d = only_dial(&mut bot);
    assert_eq!((d.target.device_id, d.op), (a, Op::Restart));

    // A second press of the same button does not restart twice.
    assert!(n.say(&mut bot, &confirm).starts_with("Restart OFFICE-PC?"));
    assert!(bot.take_dials().is_empty());

    // The owner confirmed in the page (ADR 0018): the bot dials at once.
    let data = format!(r#"{{"v":2,"op":"shutdown","dev":"{a}"}}"#);
    assert!(bot.handle(&app(500, OWNER, &data), NOW).unwrap().is_none());
    let d = only_dial(&mut bot);
    assert_eq!((d.target.device_id, d.op), (a, Op::Shutdown));
    let unknown = format!(r#"{{"v":2,"op":"restart","dev":"{}"}}"#, DeviceId::new());
    let no = bot
        .handle(&app(501, OWNER, &unknown), NOW)
        .unwrap()
        .unwrap()
        .1;
    assert!(no.starts_with("No approved device"), "{no}");
    assert!(bot.take_dials().is_empty());
}

#[test]
fn restart_result_comes_late_once_and_only_from_that_device() {
    let (paths, mut bot) = setup();
    let mut n = Next(1);
    let a = approved(&mut bot, &mut n, "OFFICE-PC");
    let b = approved(&mut bot, &mut n, "HOME-PC");
    n.say(&mut bot, "/restart office-pc");
    let d = n.dial(&mut bot, &format!("/restart {a} confirm"));
    let executing = restart_result(&d, OpState::Executing);
    let reply = bot
        .finish_dial(
            &d,
            Ok(dial::Answer {
                result: executing.clone(),
                unacked: Vec::new(),
                seq: 0,
                agent_version: String::new(),
                display: None,
                relay_url: None,
                nics: Vec::new(),
                path: dial::Path::Unknown,
                rtt_ms: 0,
            }),
            NOW,
        )
        .unwrap();
    assert_eq!(
        reply,
        "OFFICE-PC restart: started. I report the result after the device starts again."
    );

    let done = OpResult {
        state: OpState::Completed { output: None },
        seq: 2,
        ..executing.clone()
    };
    // Another device cannot close this command; a result that is not final closes nothing.
    assert!(
        bot.late_results(b, std::slice::from_ref(&done), NOW)
            .unwrap()
            .is_empty()
    );
    let forged = OpResult {
        device_id: b,
        ..done.clone()
    };
    assert!(bot.late_results(b, &[forged], NOW).unwrap().is_empty());
    assert!(bot.late_results(a, &[executing], NOW).unwrap().is_empty());

    // The open command survives a bot restart.
    drop(bot);
    let mut bot = Bot::open(&paths).unwrap();
    assert_eq!(
        bot.late_results(a, std::slice::from_ref(&done), NOW + 1)
            .unwrap(),
        ["OFFICE-PC restart: completed."]
    );
    assert!(
        bot.late_results(a, std::slice::from_ref(&done), NOW + 2)
            .unwrap()
            .is_empty()
    );
    drop(bot);
    let mut bot = Bot::open(&paths).unwrap();
    assert!(bot.late_results(a, &[done], NOW + 3).unwrap().is_empty());
}

#[test]
fn a_result_from_hello_is_shown_once_and_acked_on_the_next_dial() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    let a = approved(&mut bot, &mut n, "OFFICE-PC");
    let b = approved(&mut bot, &mut n, "HOME-PC");
    n.say(&mut bot, "/restart office-pc");
    let restart = n.dial(&mut bot, &format!("/restart {a} confirm"));
    let executing = restart_result(&restart, OpState::Executing);
    bot.finish_dial(
        &restart,
        Ok(dial::Answer {
            result: executing,
            unacked: Vec::new(),
            seq: 0,
            agent_version: String::new(),
            display: None,
            relay_url: None,
            nics: Vec::new(),
            path: dial::Path::Unknown,
            rtt_ms: 0,
        }),
        NOW,
    )
    .unwrap();

    let uptime = n.dial(&mut bot, "/uptime office-pc");
    assert!(uptime.ack.is_empty());
    let done = restart_result(&restart, OpState::Interrupted);
    let up = restart_result(
        &uptime,
        OpState::Completed {
            output: Some("up 1 h".into()),
        },
    );
    let answer = || dial::Answer {
        result: up.clone(),
        unacked: vec![done.clone()],
        seq: 0,
        agent_version: String::new(),
        display: None,
        relay_url: None,
        nics: Vec::new(),
        path: dial::Path::Unknown,
        rtt_ms: 0,
    };
    assert_eq!(
        bot.finish_dial(&uptime, Ok(answer()), NOW).unwrap(),
        "OFFICE-PC uptime:\nup 1 h\n\n\
         OFFICE-PC restart failed: the agent restarted, the machine did not."
    );
    // The agent sends it again until the Ack arrives: no second note.
    assert_eq!(
        bot.finish_dial(&uptime, Ok(answer()), NOW).unwrap(),
        "OFFICE-PC uptime:\nup 1 h"
    );

    assert!(n.dial(&mut bot, &format!("/status {b}")).ack.is_empty());
    assert_eq!(
        n.dial(&mut bot, "/status office-pc").ack,
        [restart.command_id]
    );
    assert!(n.dial(&mut bot, "/status office-pc").ack.is_empty());
}

#[test]
fn a_dial_cut_by_a_bot_crash_is_reported_once_after_restart() {
    let (paths, mut bot) = setup();
    let mut n = Next(1);
    let id = approved(&mut bot, &mut n, "OFFICE-PC");
    n.dial(&mut bot, "/uptime office-pc");
    n.0 += 1;
    let data = format!(r#"{{"v":2,"op":"restart","dev":"{id}"}}"#);
    assert!(bot.handle(&app(n.0, OWNER, &data), NOW).unwrap().is_none());
    let restart = only_dial(&mut bot);
    let status = n.dial(&mut bot, "/status office-pc");
    bot.finish_dial(&status, Err(dial::DialError::Unreachable("x".into())), NOW)
        .unwrap();
    // The bot stops here: the uptime and restart dials never finish.
    drop(bot);

    let mut bot = Bot::open(&paths).unwrap();
    assert_eq!(
        bot.interrupted(NOW + 5).unwrap(),
        [
            "OFFICE-PC uptime: no answer. The bot stopped while it sent the command. Send it again if you need the result.",
            "OFFICE-PC restart: the bot stopped while it sent the command. I report the result if the device sends one.",
        ]
    );
    assert!(bot.interrupted(NOW + 6).unwrap().is_empty());
    drop(bot);
    let mut bot = Bot::open(&paths).unwrap();
    assert!(bot.interrupted(NOW + 7).unwrap().is_empty());
    // Telegram sends the restart update again (offset not confirmed): no second command.
    assert!(
        bot.handle(&app(n.0 - 1, OWNER, &data), NOW)
            .unwrap()
            .is_none()
    );
    assert!(bot.take_dials().is_empty());

    // The restart stays open, so its final result still comes once.
    let done = restart_result(&restart, OpState::Completed { output: None });
    assert_eq!(
        bot.late_results(id, std::slice::from_ref(&done), NOW + 8)
            .unwrap(),
        ["OFFICE-PC restart: completed."]
    );
    assert!(bot.late_results(id, &[done], NOW + 9).unwrap().is_empty());
}

#[test]
fn a_full_journal_rotates_and_keeps_every_decision_and_open_command() {
    let (paths, mut bot) = setup();
    let mut n = Next(1);
    let kept = approved(&mut bot, &mut n, "OFFICE-PC");
    let gone = approved(&mut bot, &mut n, "OLD-PC");
    n.delete(&mut bot, gone);
    let done = n.dial(&mut bot, "/uptime office-pc");
    bot.finish_dial(&done, Err(dial::DialError::Unreachable("x".into())), NOW)
        .unwrap();
    n.0 += 1;
    let data = format!(r#"{{"v":2,"op":"restart","dev":"{kept}"}}"#);
    assert!(bot.handle(&app(n.0, OWNER, &data), NOW).unwrap().is_none());
    let restart = only_dial(&mut bot);
    let executing = restart_result(&restart, OpState::Executing);
    bot.finish_dial(
        &restart,
        Ok(dial::Answer {
            result: executing,
            unacked: Vec::new(),
            seq: 0,
            agent_version: String::new(),
            display: None,
            relay_url: None,
            nics: Vec::new(),
            path: dial::Path::Unknown,
            rtt_ms: 0,
        }),
        NOW,
    )
    .unwrap();
    n.dial(&mut bot, "/status office-pc");
    let last_update = n.0;
    drop(bot);

    // Old results fill the journal past 1 MiB.
    let (mut j, _) =
        devicemesh_store::Journal::open::<serde_json::Value>(&paths.journal()).unwrap();
    while !j.is_full().unwrap() {
        j.append(&serde_json::json!({
            "rec": "command_done",
            "command_id": CommandId::new(),
            "result": { "Err": "x".repeat(100_000) },
            "at": NOW,
        }))
        .unwrap();
    }
    drop(j);
    Bot::open(&paths).unwrap();
    let size = std::fs::metadata(paths.journal()).unwrap().len();
    assert!(size < 20_000, "{size}");
    assert!(paths.journal().with_extension("jsonl.1").exists());

    // Lost state files: the new journal alone rebuilds the decisions.
    std::fs::remove_file(paths.state()).unwrap();
    std::fs::remove_file(paths.state().with_extension("json.bak")).unwrap();
    let mut bot = Bot::open(&paths).unwrap();
    assert_eq!(bot.owner_user, Some(OWNER));
    assert_eq!(bot.offset(), Some(last_update + 1));
    assert_eq!(auth(&bot, kept), Some(AuthState::Authorized));
    assert_eq!(auth(&bot, gone), None);
    assert_eq!(
        bot.interrupted(NOW).unwrap(),
        [
            "OFFICE-PC status: no answer. The bot stopped while it sent the command. Send it again if you need the result."
        ]
    );
    let final_result = restart_result(&restart, OpState::Completed { output: None });
    assert_eq!(
        bot.late_results(kept, &[final_result], NOW).unwrap(),
        ["OFFICE-PC restart: completed."]
    );
}

#[test]
fn same_alias_on_two_devices_asks_which_one_and_the_answer_targets_it() {
    let (_paths, mut bot) = setup();
    let mut n = Next(1);
    let a = approved(&mut bot, &mut n, "Laptop");
    let b = approved(&mut bot, &mut n, "LAPTOP");

    for cmd in ["/status", "/restart"] {
        let ask = n.say(&mut bot, &format!("{cmd} laptop"));
        assert!(
            ask.starts_with("More than one device has this name"),
            "{ask}"
        );
        assert!(ask.contains(&format!("\n{cmd} {a}   Laptop")), "{ask}");
        assert!(ask.contains(&format!("\n{cmd} {b}   LAPTOP")), "{ask}");
        assert!(bot.take_dials().is_empty());
    }

    let d = n.dial(&mut bot, &format!("/status {b}"));
    assert_eq!((d.target.device_id, d.op), (b, Op::Status));

    let ask = n.say(&mut bot, &format!("/restart {b}"));
    assert!(ask.contains(&format!("/restart {b} confirm")), "{ask}");
    let d = n.dial(&mut bot, &format!("/restart {b} confirm"));
    assert_eq!((d.target.device_id, d.op), (b, Op::Restart));
}

#[test]
fn rejected_command_names_the_reason_in_plain_words() {
    let (_paths, mut bot) = setup();
    let mut n = Next(1);
    let id = approved(&mut bot, &mut n, "OFFICE-PC");
    for (reason, text) in [
        (
            Reject::ClockSkew,
            "OFFICE-PC rejected status: its clock and the clock of this computer differ by \
             more than 30 seconds. Check the clock on both devices.",
        ),
        (
            Reject::BadNonce,
            "OFFICE-PC rejected status: the connection changed before the command arrived. \
             Send it again.",
        ),
    ] {
        let d = n.dial(&mut bot, &format!("/status {id}"));
        let result = OpResult {
            command_id: d.command_id,
            device_id: id,
            op: Op::Status,
            seq: 1,
            state: OpState::Rejected { reason },
            at: NOW,
            run_id: None,
            output_cut: None,
        };
        let answer = dial::Answer {
            result,
            unacked: Vec::new(),
            seq: 0,
            agent_version: String::new(),
            display: None,
            relay_url: None,
            nics: Vec::new(),
            path: dial::Path::Unknown,
            rtt_ms: 0,
        };
        assert_eq!(bot.finish_dial(&d, Ok(answer), NOW).unwrap(), text);
    }
}

#[test]
fn command_sent_without_a_result_is_uncertain_not_unreachable() {
    let (_paths, mut bot) = setup();
    let mut n = Next(1);
    let id = approved(&mut bot, &mut n, "OFFICE-PC");
    let lost = || Err(dial::DialError::NoResult("result: connection lost".into()));

    let d = n.dial(&mut bot, &format!("/status {id}"));
    assert_eq!(
        bot.finish_dial(&d, lost(), NOW).unwrap(),
        "OFFICE-PC status: result uncertain. The command was sent, then no result came \
         (result: connection lost). Send it again to see the result."
    );

    n.say(&mut bot, &format!("/restart {id}"));
    let d = n.dial(&mut bot, &format!("/restart {id} confirm"));
    assert_eq!(
        bot.finish_dial(&d, lost(), NOW).unwrap(),
        "OFFICE-PC restart: result uncertain. The command was sent, then no result came \
         (result: connection lost). If the device acts on it, I report the result after it \
         starts again."
    );
}

#[test]
fn a_dial_applies_the_hello_version_only_when_its_seq_is_newer() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    let a = approved(&mut bot, &mut n, "OFFICE-PC");
    let version = |bot: &Bot| {
        bot.state
            .registry
            .get(a)
            .and_then(|d| d.agent_version.as_ref())
            .map(|f| f.value.clone())
    };
    for (seq, sent, kept) in [
        // The pairing request set "0.1.0" with seq NOW.
        (NOW - 1, "0.0.9", "0.1.0"),
        (NOW + 1, "0.2.0", "0.2.0"),
    ] {
        let d = n.dial(&mut bot, "/uptime office-pc");
        let result = restart_result(
            &d,
            OpState::Completed {
                output: Some("up 1 h".into()),
            },
        );
        let answer = dial::Answer {
            result,
            unacked: Vec::new(),
            seq,
            agent_version: sent.into(),
            display: None,
            relay_url: None,
            nics: Vec::new(),
            path: dial::Path::Unknown,
            rtt_ms: 0,
        };
        bot.finish_dial(&d, Ok(answer), NOW).unwrap();
        assert_eq!(version(&bot).as_deref(), Some(kept));
    }
}

#[test]
fn a_late_result_edits_the_restart_message_also_after_a_bot_restart() {
    let (paths, mut bot) = setup();
    let mut n = Next(1);
    let a = approved(&mut bot, &mut n, "OFFICE-PC");
    n.say(&mut bot, "/restart office-pc");
    let restart = n.dial(&mut bot, &format!("/restart {a} confirm"));
    let shown = bot
        .finish_dial(
            &restart,
            Ok(dial::Answer {
                result: restart_result(&restart, OpState::Executing),
                unacked: Vec::new(),
                seq: 0,
                agent_version: String::new(),
                display: None,
                relay_url: None,
                nics: Vec::new(),
                path: dial::Path::Unknown,
                rtt_ms: 0,
            }),
            NOW,
        )
        .unwrap();
    assert!(bot.awaits_result(restart.command_id));
    bot.op_message(restart.command_id, OWNER, 77).unwrap();
    assert!(bot.take_edits().is_empty());
    drop(bot);

    let mut bot = Bot::open(&paths).unwrap();
    let done = restart_result(&restart, OpState::Completed { output: None });
    let notes = bot
        .late_results(a, std::slice::from_ref(&done), NOW + 1)
        .unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(
        bot.take_edits(),
        [Edit {
            chat_id: OWNER,
            message_id: 77,
            text: notes[0].clone(),
        }]
    );
    assert_ne!(notes[0], shown);
    assert!(!bot.awaits_result(restart.command_id));
    // The same result again: no note and no second edit.
    assert!(bot.late_results(a, &[done], NOW + 2).unwrap().is_empty());
    assert!(bot.take_edits().is_empty());
    // A message for a closed command is not kept.
    bot.op_message(restart.command_id, OWNER, 78).unwrap();
    drop(bot);
    let mut bot = Bot::open(&paths).unwrap();
    assert!(!bot.awaits_result(restart.command_id));
    assert!(bot.take_edits().is_empty());
}

#[test]
fn a_restart_that_fails_at_once_needs_no_edit() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    let a = approved(&mut bot, &mut n, "OFFICE-PC");
    n.say(&mut bot, "/restart office-pc");
    let restart = n.dial(&mut bot, &format!("/restart {a} confirm"));
    let failed = OpState::Failed {
        reason: "os refused".into(),
    };
    bot.finish_dial(
        &restart,
        Ok(dial::Answer {
            result: restart_result(&restart, failed),
            unacked: Vec::new(),
            seq: 0,
            agent_version: String::new(),
            display: None,
            relay_url: None,
            nics: Vec::new(),
            path: dial::Path::Unknown,
            rtt_ms: 0,
        }),
        NOW,
    )
    .unwrap();
    assert!(!bot.awaits_result(restart.command_id));
    assert!(bot.take_edits().is_empty());
}

#[test]
fn with_a_relay_set_each_reply_names_the_path_and_the_dial_carries_the_relay() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    approved(&mut bot, &mut n, "OFFICE-PC");
    let url: iroh::RelayUrl = "https://relay.example.com".parse().unwrap();
    let plain = n.dial(&mut bot, "/uptime office-pc");
    assert!(plain.target.relay.is_none());
    bot.relay = Some(url.clone());
    let uptime = n.dial(&mut bot, "/uptime office-pc");
    assert_eq!(uptime.target.relay, Some(url));
    let up = restart_result(
        &uptime,
        OpState::Completed {
            output: Some("up 1 h".into()),
        },
    );
    let answer = |path| dial::Answer {
        result: up.clone(),
        unacked: Vec::new(),
        seq: 0,
        agent_version: String::new(),
        display: None,
        relay_url: None,
        nics: Vec::new(),
        path,
        rtt_ms: 3,
    };
    assert_eq!(
        bot.finish_dial(&uptime, Ok(answer(dial::Path::Relay)), NOW)
            .unwrap(),
        "OFFICE-PC uptime:\nup 1 h\n\nPath: relay."
    );
    let lan = "192.168.1.5:47100".parse().unwrap();
    assert_eq!(
        bot.finish_dial(&uptime, Ok(answer(dial::Path::Direct(lan))), NOW)
            .unwrap(),
        "OFFICE-PC uptime:\nup 1 h\n\nPath: direct."
    );
}

#[test]
fn connect_dials_a_read_only_command_and_the_reply_shows_the_path_and_the_round_trip() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    approved(&mut bot, &mut n, "OFFICE-PC");
    let probe = n.dial(&mut bot, "/connect office-pc");
    assert!(probe.probe);
    assert_eq!(probe.op, Op::Uptime);
    assert!(!n.dial(&mut bot, "/uptime office-pc").probe);
    let up = restart_result(
        &probe,
        OpState::Completed {
            output: Some("up 1 h".into()),
        },
    );
    let answer = |path| dial::Answer {
        result: up.clone(),
        unacked: Vec::new(),
        seq: 0,
        agent_version: String::new(),
        display: None,
        relay_url: None,
        nics: Vec::new(),
        path,
        rtt_ms: 12,
    };
    let lan = "192.168.1.5:47100".parse().unwrap();
    assert_eq!(
        bot.finish_dial(&probe, Ok(answer(dial::Path::Direct(lan))), NOW)
            .unwrap(),
        "OFFICE-PC: connected directly to 192.168.1.5:47100. Round trip: 12 ms."
    );
    // A relay set in the config adds no second path line to /connect.
    bot.relay = Some("https://relay.example.com".parse().unwrap());
    assert_eq!(
        bot.finish_dial(&probe, Ok(answer(dial::Path::Relay)), NOW)
            .unwrap(),
        "OFFICE-PC: connected through the relay. Round trip: 12 ms. \
         No direct path was found during this connection."
    );
    assert_eq!(
        bot.finish_dial(
            &probe,
            Err(dial::DialError::NoResult("result: closed".into())),
            NOW
        )
        .unwrap(),
        "OFFICE-PC: connected, then no answer came (result: closed). Send /connect again."
    );
    assert_eq!(
        bot.finish_dial(
            &probe,
            Err(dial::DialError::Unreachable("connect: timed out".into())),
            NOW
        )
        .unwrap(),
        "OFFICE-PC is unreachable: connect: timed out"
    );
}

#[test]
fn mini_app_update_dials_the_device_with_that_version() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    let id = approved(&mut bot, &mut n, "tabriz/work-pc");
    let data = format!(r#"{{"v":2,"op":"update","dev":"{id}","ver":"0.1.4"}}"#);
    let reply = bot.handle(&app(30, OWNER, &data), NOW).unwrap();
    assert!(reply.is_none(), "{reply:?}");
    let dials = bot.take_dials();
    let [d] = dials.as_slice() else {
        panic!("{}", dials.len())
    };
    assert_eq!(
        (d.target.device_id, d.op),
        (id, Op::Update(Version::parse("0.1.4").unwrap()))
    );
}

/// ADR 0032: with a relay the code is dm2- and names it; the relay serves the controller and
/// the approved devices only; a device on another relay gets `set_relay` once, quietly, and an
/// agent older than `set_relay` gets nothing.
#[test]
fn a_bot_with_a_relay_gives_it_at_pairing_and_moves_devices_to_it() {
    let (_, mut bot) = setup();
    bot.relay = Some("https://relay.example.com/".parse().unwrap());
    let mut n = Next(1);
    let code = common::code_of(&bot);
    assert_eq!(
        code.relay_url.map(|u| u.as_str().to_owned()),
        Some("https://relay.example.com/".into())
    );
    let (env, a, key) = request(&code, "OFFICE-PC");
    common::accept(&mut bot, &env, NOW + 1).unwrap().unwrap();
    assert!(
        !bot.relay_keys().contains(&key.verifying_key().to_bytes()),
        "pending"
    );
    n.say(&mut bot, &format!("/approve {a}"));
    assert!(bot.relay_keys().contains(&key.verifying_key().to_bytes()));
    assert!(
        bot.relay_keys()
            .contains(&bot.controller_keys().0.to_bytes())
    );

    let up = OpState::Completed {
        output: Some("up".into()),
    };
    // An agent before set_relay: nothing more.
    let d = n.dial(&mut bot, "/uptime office-pc");
    bot.finish_dial(&d, answer(&d, up.clone(), "0.1.7"), NOW)
        .unwrap();
    assert!(bot.take_dials().is_empty());
    // A new agent on no relay: one quiet set_relay.
    let d = n.dial(&mut bot, "/uptime office-pc");
    bot.finish_dial(&d, answer(&d, up.clone(), MIN_AGENT), NOW)
        .unwrap();
    let push = bot.take_dials();
    assert_eq!(push.len(), 1);
    let relay = RelayText::new("https://relay.example.com/").unwrap();
    assert_eq!(push[0].op, Op::SetRelay(Some(relay)));
    assert!(push[0].version_check, "quiet");
    let done = OpState::Completed {
        output: Some("relay".into()),
    };
    assert_eq!(
        bot.finish_dial(&push[0], answer(&push[0], done, MIN_AGENT), NOW)
            .unwrap(),
        ""
    );
    // Once per bot start.
    let d = n.dial(&mut bot, "/uptime office-pc");
    bot.finish_dial(&d, answer(&d, up.clone(), MIN_AGENT), NOW)
        .unwrap();
    assert!(bot.take_dials().is_empty());

    // A deleted device leaves the relay.
    n.delete(&mut bot, a);
    assert_eq!(auth(&bot, a), None);
    assert!(!bot.relay_keys().contains(&key.verifying_key().to_bytes()));
}

/// The agent's signed answer to `unpair`.
fn unpair_answer(d: &Dial, state: OpState) -> dial::Answer {
    dial::Answer {
        result: OpResult {
            command_id: d.command_id,
            device_id: d.target.device_id,
            op: Op::Unpair,
            seq: 7,
            state,
            at: NOW,
            run_id: None,
            output_cut: None,
        },
        unacked: Vec::new(),
        seq: 7,
        agent_version: "1.1.9".into(),
        display: None,
        relay_url: None,
        nics: Vec::new(),
        path: dial::Path::Unknown,
        rtt_ms: 1,
    }
}

#[test]
fn delete_of_an_online_device_asks_it_to_forget_its_pairing_then_deletes_it() {
    let (paths, mut bot) = setup();
    let mut n = Next(1);
    let id = approved(&mut bot, &mut n, "OFFICE-PC");
    let reply = n.say(&mut bot, &format!("/delete {id}"));
    assert!(reply.starts_with("Deleting OFFICE-PC."), "{reply}");
    let d = only_dial(&mut bot);
    assert_eq!((d.op, d.target.device_id), (Op::Unpair, id));
    // Journaled before the dial, like every command, and the record stays until the answer.
    let journal = std::fs::read_to_string(paths.journal()).unwrap();
    assert!(
        journal.contains(&format!(r#""command_id":"{}""#, d.command_id))
            && journal.contains(r#""op":"unpair""#),
        "{journal}"
    );
    assert_eq!(auth(&bot, id), Some(AuthState::Authorized));

    let done = OpState::Completed {
        output: Some("unpaired".into()),
    };
    let reply = bot
        .finish_dial(&d, Ok(unpair_answer(&d, done.clone())), NOW)
        .unwrap();
    assert!(
        reply.starts_with("Deleted OFFICE-PC. The computer forgot this pairing too."),
        "{reply}"
    );
    assert!(
        reply.contains("run on it: sudo devicemesh-pair\n")
            && reply.ends_with(r#"devicemesh-pair.ps1""#)
            && !reply.contains("reset")
            && !reply.contains("Reset"),
        "{reply}"
    );
    assert_eq!(auth(&bot, id), None);
    // The delete holds after a restart, and nothing is left open.
    drop(bot);
    let mut bot = Bot::open(&paths).unwrap();
    assert_eq!(auth(&bot, id), None);
    assert!(bot.interrupted(NOW).unwrap().is_empty());

    // With QR pairing, the plain pair command of this bot; in Azerbaijani too.
    bot.join_url = Some("https://bot.example.com".into());
    bot.set_lang(Lang::Az, true).unwrap();
    let mut n = Next(100);
    let id = approved(&mut bot, &mut n, "PC");
    let reply = n.say(&mut bot, &format!("/delete {id}"));
    assert!(reply.starts_with("PC silinir."), "{reply}");
    let d = only_dial(&mut bot);
    let reply = bot
        .finish_dial(&d, Ok(unpair_answer(&d, done)), NOW)
        .unwrap();
    assert!(
        reply.starts_with("PC silindi. Kompüter də bu qoşulmanı unutdu.")
            && reply.contains("sudo devicemesh-pair --bot https://bot.example.com\n")
            && reply.ends_with(r#"devicemesh-pair.ps1" -Bot https://bot.example.com"#),
        "{reply}"
    );
}

#[test]
fn an_offline_or_older_agent_is_deleted_too_and_the_reply_names_reset() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    for answer in [
        Err(dial::DialError::Unreachable("connect: timed out".into())),
        // An agent before `unpair` cannot read the command and closes the connection.
        Err(dial::DialError::NoResult("result: connection lost".into())),
        Ok(OpState::Rejected {
            reason: Reject::Expired,
        }),
    ] {
        let id = approved(&mut bot, &mut n, "OLD-PC");
        n.say(&mut bot, &format!("/delete {id}"));
        let d = only_dial(&mut bot);
        let answer = answer.map(|state| unpair_answer(&d, state));
        let reply = bot.finish_dial(&d, answer, NOW).unwrap();
        assert!(
            reply.starts_with("Deleted OLD-PC from the bot.")
                && reply.contains("did not confirm that it forgot this pairing")
                && reply.contains("sudo devicemesh-pair --reset")
                && reply.contains(r#".ps1" -Reset"#),
            "{reply}"
        );
        assert_eq!(auth(&bot, id), None);
    }
}

#[test]
fn a_second_delete_while_the_first_waits_does_not_dial_again() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    let id = approved(&mut bot, &mut n, "OFFICE-PC");
    n.say(&mut bot, &format!("/delete {id}"));
    let d = only_dial(&mut bot);
    let again = n.say(&mut bot, &format!("/delete {id}"));
    assert!(again.starts_with("Already deleting OFFICE-PC"), "{again}");
    // The Mini App's Delete too.
    let data = format!(r#"{{"v":2,"op":"delete","dev":"{id}"}}"#);
    n.0 += 1;
    let page = bot.handle(&app(n.0, OWNER, &data), NOW).unwrap().unwrap().1;
    assert!(page.starts_with("Already deleting OFFICE-PC"), "{page}");
    assert!(bot.take_dials().is_empty());
    let gone = Err(dial::DialError::Unreachable("x".into()));
    bot.finish_dial(&d, gone, NOW).unwrap();
    assert_eq!(auth(&bot, id), None);
}

#[test]
fn a_bot_stop_during_the_unpair_dial_finishes_the_delete_at_the_next_start() {
    let (paths, mut bot) = setup();
    let mut n = Next(1);
    let id = approved(&mut bot, &mut n, "OFFICE-PC");
    let kept = approved(&mut bot, &mut n, "DESK");
    n.say(&mut bot, &format!("/delete {id}"));
    let _cut = only_dial(&mut bot);
    drop(bot);

    let mut bot = Bot::open(&paths).unwrap();
    let notes = bot.interrupted(NOW).unwrap();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].starts_with("Deleted OFFICE-PC from the bot.") && notes[0].contains("--reset"),
        "{notes:?}"
    );
    assert_eq!(auth(&bot, id), None);
    assert_eq!(auth(&bot, kept), Some(AuthState::Authorized));
    assert!(bot.take_dials().is_empty(), "the unpair is not sent again");
    drop(bot);
    let mut bot = Bot::open(&paths).unwrap();
    assert_eq!(auth(&bot, id), None);
    assert!(bot.interrupted(NOW).unwrap().is_empty());
}

#[test]
fn a_watched_device_that_stops_answering_is_reported_once_and_again_when_back() {
    let (paths, mut bot) = setup();
    let mut n = Next(1);
    let a = approved(&mut bot, &mut n, "OFFICE-PC");
    // Off by default: nothing is asked.
    bot.watch_checks(NOW).unwrap();
    assert!(bot.take_dials().is_empty());
    let on = n.say(&mut bot, "/watch office-pc on");
    assert!(
        on.starts_with("I tell you when OFFICE-PC stops answering."),
        "{on}"
    );
    assert!(
        n.say(&mut bot, "/watch")
            .contains("Offline alerts: OFFICE-PC.")
    );
    // Saved: a restart keeps it.
    assert!(Bot::open(&paths).unwrap().watched(a));

    let up = || OpState::Completed {
        output: Some("up 1 h".into()),
    };
    let gone = || Err(dial::DialError::Unreachable("asleep".into()));
    // One quiet status at a time, every 10 minutes (the status for the health alerts).
    bot.watch_checks(NOW).unwrap();
    let check = only_dial(&mut bot);
    assert_eq!(
        (check.op, check.watch_check, check.version_check),
        (Op::Status, true, false)
    );
    bot.watch_checks(NOW).unwrap();
    assert!(bot.take_dials().is_empty(), "one check open at a time");
    assert_eq!(
        bot.finish_dial(&check, answer(&check, up(), "0.2.0"), NOW)
            .unwrap(),
        ""
    );
    bot.watch_checks(NOW + 1).unwrap();
    assert!(bot.take_dials().is_empty(), "the next is 10 minutes later");

    // The first miss says nothing; the second tells the owner, once.
    let mut t = NOW;
    let mut said = Vec::new();
    for _ in 0..4 {
        t += WATCH_EVERY_MS;
        bot.watch_checks(t).unwrap();
        let check = only_dial(&mut bot);
        said.push(bot.finish_dial(&check, gone(), t).unwrap());
    }
    assert_eq!(said[0], "");
    assert!(
        said[1].starts_with("OFFICE-PC does not answer."),
        "{}",
        said[1]
    );
    assert_eq!((said[2].as_str(), said[3].as_str()), ("", ""));

    // Any answer, a watch check or not, says it is back, once.
    t += WATCH_EVERY_MS;
    bot.watch_checks(t).unwrap();
    let check = only_dial(&mut bot);
    let back = bot
        .finish_dial(&check, answer(&check, up(), "0.2.0"), t)
        .unwrap();
    assert_eq!(back, "OFFICE-PC answers again.");
    t += WATCH_EVERY_MS;
    bot.watch_checks(t).unwrap();
    let check = only_dial(&mut bot);
    assert_eq!(
        bot.finish_dial(&check, answer(&check, up(), "0.2.0"), t)
            .unwrap(),
        ""
    );

    assert!(
        n.say(&mut bot, "/watch office-pc off")
            .starts_with("No more offline alerts")
    );
    bot.watch_checks(t + 10 * WATCH_EVERY_MS).unwrap();
    assert!(bot.take_dials().is_empty());
}

/// A watch check's status with the agent's memory and disk lines (agents since 1.8.0).
fn status(memory: (f64, f64), disk: (f64, f64)) -> OpState {
    OpState::Completed {
        output: Some(format!(
            "OFFICE-PC: online\nOS: Linux\nAgent: 1.8.1\nUptime: 1 h 0 m\n\
             Memory: {:.1} of {:.1} GB in use\nDisk: {:.1} GB free of {:.1} GB\nAddresses: 1\n",
            memory.0, memory.1, disk.0, disk.1
        )),
    }
}

#[test]
fn a_watched_device_with_a_full_disk_or_memory_is_reported_once_and_again_when_normal() {
    let (paths, mut bot) = setup();
    let mut n = Next(1);
    let a = approved(&mut bot, &mut n, "OFFICE-PC");
    n.say(&mut bot, "/watch office-pc on");
    let mut t = NOW;
    let mut check = |bot: &mut Bot, state: OpState, version: &str| {
        t += WATCH_EVERY_MS;
        bot.watch_checks(t).unwrap();
        let d = only_dial(bot);
        assert_eq!((d.op, d.watch_check), (Op::Status, true));
        bot.finish_dial(&d, answer(&d, state, version), t).unwrap()
    };
    // Room enough: nothing.
    assert_eq!(
        check(&mut bot, status((8.0, 16.0), (200.0, 500.0)), "1.8.1"),
        ""
    );
    // 30 of 500 GB free is 6%: one alert, with how to stop it.
    let low = check(&mut bot, status((8.0, 16.0), (30.0, 500.0)), "1.8.1");
    assert_eq!(
        low,
        "OFFICE-PC: the disk is almost full: 30.0 GB free of 500.0 GB.\n\
         Send /alert OFFICE-PC off to stop these notes."
    );
    // Still low ten minutes later, and after a restart: no second alert.
    assert_eq!(
        check(&mut bot, status((8.0, 16.0), (29.0, 500.0)), "1.8.1"),
        ""
    );
    drop(bot);
    let mut bot = Bot::open(&paths).unwrap();
    assert_eq!(
        check(&mut bot, status((8.0, 16.0), (28.0, 500.0)), "1.8.1"),
        ""
    );
    // 10.5% free is above the limit but inside the margin: still quiet.
    assert_eq!(
        check(&mut bot, status((8.0, 16.0), (52.5, 500.0)), "1.8.1"),
        ""
    );
    // An agent older than 1.8.0 sends no such lines: no note either way, the state stays.
    let old = OpState::Completed {
        output: Some("OFFICE-PC: online\nAgent: 1.7.0\nUptime: 1 h 0 m".into()),
    };
    assert_eq!(check(&mut bot, old, "1.7.0"), "");
    // Memory 15 of 16 GB (94%) and the disk back to 20%: both notes in one message.
    let both = check(&mut bot, status((15.0, 16.0), (100.0, 500.0)), "1.8.1");
    assert_eq!(
        both,
        "OFFICE-PC: the disk has room again: 100.0 GB free of 500.0 GB.\n\
         OFFICE-PC: memory is almost full: 15.0 of 16.0 GB in use.\n\
         Send /alert OFFICE-PC off to stop these notes."
    );
    assert_eq!(
        check(&mut bot, status((8.0, 16.0), (100.0, 500.0)), "1.8.1"),
        "OFFICE-PC: memory use is back to normal: 8.0 of 16.0 GB in use."
    );

    // Own limits: memory 40% is above 30.
    let set = n.say(&mut bot, "/alert office-pc memory 30");
    assert!(
        set.starts_with("Health alerts for OFFICE-PC: I tell you when less than 10% of a disk is free, more than 30% of memory"),
        "{set}"
    );
    assert!(
        set.contains("OFFICE-PC is checked every 10 minutes."),
        "{set}"
    );
    assert!(
        check(&mut bot, status((6.4, 16.0), (100.0, 500.0)), "1.8.1")
            .starts_with("OFFICE-PC: memory is almost full")
    );
    assert!(
        n.say(&mut bot, "/alert office-pc disk 25%")
            .contains("less than 25%")
    );
    assert!(
        check(&mut bot, status((6.4, 16.0), (100.0, 500.0)), "1.8.1")
            .starts_with("OFFICE-PC: the disk is almost full")
    );
    assert!(
        n.say(&mut bot, "/alert office-pc disk 0")
            .starts_with("Send a whole percent from 1 to 99")
    );
    assert!(
        n.say(&mut bot, "/alert office-pc disk")
            .starts_with("Health alerts tell you")
    );
    assert!(
        n.say(&mut bot, "/alert")
            .starts_with("Health alerts tell you")
    );
    assert!(
        n.say(&mut bot, "/alert nobody")
            .starts_with("No approved device matches. Send /alert NAME")
    );
    assert_eq!(bot.health_alert(a).disk_min(), 25);
    assert!(
        Bot::open(&paths).unwrap().health_alert(a).memory_high,
        "saved"
    );

    // Off: the watch check goes back to the uptime, the offline alert stays, the limits stay.
    let off = n.say(&mut bot, "/alert office-pc off");
    assert!(
        off.starts_with("Health alerts for OFFICE-PC are off."),
        "{off}"
    );
    assert!(!bot.health_on(a) && bot.watched(a));
    t += WATCH_EVERY_MS;
    bot.watch_checks(t).unwrap();
    let d = only_dial(&mut bot);
    assert_eq!(d.op, Op::Uptime);
    let quiet = bot.finish_dial(
        &d,
        answer(&d, status((16.0, 16.0), (0.0, 500.0)), "1.8.1"),
        t,
    );
    assert_eq!(quiet.unwrap(), "");
    let on = n.say(&mut bot, "/alert office-pc on");
    assert!(
        on.contains("less than 25%") && on.contains("more than 30%"),
        "{on}"
    );
    let a2 = bot.health_alert(a);
    assert!(
        !a2.disk_low && !a2.memory_high,
        "the alerts sent before off are forgotten"
    );

    // Without the watch nothing is checked, and /alert says how to start.
    n.say(&mut bot, "/watch office-pc off");
    assert!(!bot.health_on(a));
    let shown = n.say(&mut bot, "/alert office-pc");
    assert!(
        shown.contains("Send /watch OFFICE-PC on to check it"),
        "{shown}"
    );
}

/// The status of an agent since 1.10.0: the main disk's line without a name for older bots,
/// then one line per disk.
fn status_disks(disks: &[(&str, f64, f64)]) -> OpState {
    let mut out = String::from("OFFICE-PC: online\nAgent: 1.10.0\nMemory: 8.0 of 16.0 GB in use\n");
    if let Some((_, free, total)) = disks.first() {
        out += &format!("Disk: {free:.1} GB free of {total:.1} GB\n");
    }
    for (name, free, total) in disks {
        let head = if name.len() == 2 {
            (*name).to_owned()
        } else {
            format!("{name}:")
        };
        out += &format!("Disk {head} {free:.1} GB free of {total:.1} GB\n");
    }
    OpState::Completed { output: Some(out) }
}

#[test]
fn each_disk_of_a_watched_device_has_its_own_alert() {
    let (paths, mut bot) = setup();
    let mut n = Next(1);
    let a = approved(&mut bot, &mut n, "OFFICE-PC");
    n.say(&mut bot, "/watch office-pc on");
    let mut t = NOW;
    let mut check = |bot: &mut Bot, state: OpState, version: &str| {
        t += WATCH_EVERY_MS;
        bot.watch_checks(t).unwrap();
        let d = only_dial(bot);
        bot.finish_dial(&d, answer(&d, state, version), t).unwrap()
    };
    // An agent before 1.10.0 alerts for its one disk.
    assert!(
        check(&mut bot, status((8.0, 16.0), (20.0, 270.0)), "1.9.0")
            .starts_with("OFFICE-PC: the disk is almost full: 20.0 GB free of 270.0 GB.")
    );
    // Updated: that alert is now the system disk's, so no second alert for C:. D: is fine.
    let two = |c: f64, d: f64| status_disks(&[("C:", c, 270.0), ("D:", d, 1000.0)]);
    assert_eq!(check(&mut bot, two(21.0, 500.0), "1.10.0"), "");
    assert_eq!(bot.health_alert(a).disks_low, ["C:"]);
    assert!(!bot.health_alert(a).disk_low);
    // D: fills up: an alert that names it; C: stays quiet.
    assert_eq!(
        check(&mut bot, two(21.0, 50.0), "1.10.0"),
        "OFFICE-PC: disk D: is almost full: 50.0 GB free of 1000.0 GB.\n\
         Send /alert OFFICE-PC off to stop these notes."
    );
    drop(bot);
    let mut bot = Bot::open(&paths).unwrap();
    assert_eq!(check(&mut bot, two(21.0, 49.0), "1.10.0"), "", "saved");
    // C: has room again, D: still low.
    assert_eq!(
        check(&mut bot, two(100.0, 49.0), "1.10.0"),
        "OFFICE-PC: disk C: has room again: 100.0 GB free of 270.0 GB."
    );
    // D: is gone (unplugged): its alert is forgotten, with no note.
    assert_eq!(
        check(&mut bot, status_disks(&[("C:", 100.0, 270.0)]), "1.10.0"),
        ""
    );
    assert!(bot.health_alert(a).disks_low.is_empty());
    // A Mac names its disk by the mount point.
    bot.set_lang(Lang::Az, true).unwrap();
    let mac = status_disks(&[("/", 10.0, 494.0), ("/Volumes/Archive", 1500.0, 2000.0)]);
    let az = check(&mut bot, mac, "1.10.0");
    assert!(
        az.starts_with("OFFICE-PC: / diskində yer az qalıb: 494.0 GB-dan 10.0 GB boşdur."),
        "{az}"
    );
}

#[test]
fn alert_says_when_the_agent_is_too_old_for_memory_and_disk() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    // The test device paired with agent 0.1.0.
    let a = approved(&mut bot, &mut n, "OFFICE-PC");
    n.say(&mut bot, "/watch office-pc on");
    let shown = n.say(&mut bot, "/alert office-pc");
    assert!(
        shown.contains("OFFICE-PC runs agent 0.1.0, which does not report memory, disk, CPU and battery. Send /update OFFICE-PC X.Y.Z to update it."),
        "{shown}"
    );
    // The page sees the limits while both alerts are on: disk and memory in `ha`, as older
    // pages read them, CPU and battery in `hc`.
    let row = |bot: &Bot| bot.app_snapshot(NOW)["d"][0]["ha"].clone();
    let row2 = |bot: &Bot| bot.app_snapshot(NOW)["d"][0]["hc"].clone();
    assert_eq!(row(&bot), serde_json::json!([10, 90]));
    assert_eq!(row2(&bot), serde_json::json!([90, 15]));
    n.say(&mut bot, "/alert office-pc cpu 80");
    n.say(&mut bot, "/alert office-pc battery 25");
    assert_eq!(row2(&bot), serde_json::json!([80, 25]));
    n.say(&mut bot, "/alert office-pc off");
    assert!(row(&bot).is_null() && row2(&bot).is_null());
    n.say(&mut bot, "/alert office-pc on");
    bot.set_watch(a, false).unwrap();
    assert!(row(&bot).is_null() && row2(&bot).is_null());
}

/// [`answer`] with a `Hello` newer than the pairing's, so the bot keeps the agent's version.
fn answer_from(
    d: &Dial,
    state: OpState,
    agent_version: &str,
) -> Result<dial::Answer, dial::DialError> {
    let mut a = answer(d, state, agent_version)?;
    a.seq = u64::MAX - 100;
    Ok(a)
}

/// A watch check's status of an agent since 1.10.0: memory and disk with room, then the CPU and
/// battery lines that are given.
fn load_status(cpu: Option<u8>, battery: Option<&str>) -> OpState {
    let mut out = "OFFICE-PC: online\nOS: Linux\nAgent: 1.10.0\nUptime: 1 h 0 m\n\
                   Memory: 4.0 of 16.0 GB in use\nDisk: 200.0 GB free of 500.0 GB\n"
        .to_owned();
    if let Some(cpu) = cpu {
        out += &format!("CPU: {cpu}% in use\n");
    }
    if let Some(battery) = battery {
        out += &format!("Battery: {battery}\n");
    }
    out += "Addresses: 1\n";
    OpState::Completed { output: Some(out) }
}

#[test]
fn a_busy_cpu_is_reported_only_at_two_checks_in_a_row_and_again_when_normal() {
    let (paths, mut bot) = setup();
    let mut n = Next(1);
    let a = approved(&mut bot, &mut n, "OFFICE-PC");
    n.say(&mut bot, "/watch office-pc on");
    let mut t = NOW;
    let mut check = |bot: &mut Bot, state: OpState, version: &str| {
        t += WATCH_EVERY_MS;
        bot.watch_checks(t).unwrap();
        let d = only_dial(bot);
        assert_eq!((d.op, d.watch_check), (Op::Status, true));
        bot.finish_dial(&d, answer_from(&d, state, version), t)
            .unwrap()
    };
    // One busy check, then a quiet one, then a busy one: no alert, the streak starts anew.
    assert_eq!(check(&mut bot, load_status(Some(97), None), "1.10.0"), "");
    assert_eq!(check(&mut bot, load_status(Some(40), None), "1.10.0"), "");
    assert_eq!(check(&mut bot, load_status(Some(95), None), "1.10.0"), "");
    // A check without the CPU line ends the streak too.
    assert_eq!(check(&mut bot, load_status(None, None), "1.10.0"), "");
    assert_eq!(check(&mut bot, load_status(Some(95), None), "1.10.0"), "");
    // The second busy check in a row: one alert, with the newest value.
    assert_eq!(
        check(&mut bot, load_status(Some(99), None), "1.10.0"),
        "OFFICE-PC: the CPU is very busy: 99% in use, and above the limit at two checks in a \
         row.\nSend /alert OFFICE-PC off to stop these notes."
    );
    // Still busy, and after a restart: no second alert.
    assert_eq!(check(&mut bot, load_status(Some(98), None), "1.10.0"), "");
    drop(bot);
    let mut bot = Bot::open(&paths).unwrap();
    assert_eq!(check(&mut bot, load_status(Some(96), None), "1.10.0"), "");
    // 89% is below the limit but inside the margin: still quiet.
    assert_eq!(check(&mut bot, load_status(Some(89), None), "1.10.0"), "");
    assert_eq!(
        check(&mut bot, load_status(Some(30), None), "1.10.0"),
        "OFFICE-PC: CPU use is back to normal: 30% in use."
    );
    // An own limit: 60% twice is busy now.
    let set = n.say(&mut bot, "/alert office-pc cpu 50");
    assert!(
        set.contains("more than 50% of the CPU is in use at two checks in a row"),
        "{set}"
    );
    assert!(!set.contains("does not report"), "{set}");
    assert_eq!(bot.health_alert(a).cpu_max(), 50);
    assert_eq!(check(&mut bot, load_status(Some(60), None), "1.10.0"), "");
    assert!(
        check(&mut bot, load_status(Some(60), None), "1.10.0")
            .starts_with("OFFICE-PC: the CPU is very busy: 60% in use")
    );
    // Off forgets the alert and the streak; the limit stays.
    n.say(&mut bot, "/alert office-pc off");
    n.say(&mut bot, "/alert office-pc on");
    let h = bot.health_alert(a);
    assert!(!h.cpu_high && !h.cpu_busy && h.cpu_max() == 50);
    assert!(
        n.say(&mut bot, "/alert office-pc cpu 100")
            .starts_with("Send a whole percent from 1 to 99")
    );
    assert!(
        n.say(&mut bot, "/alert office-pc cpu")
            .starts_with("Health alerts tell you")
    );
}

#[test]
fn a_low_battery_is_reported_only_on_battery_and_again_when_plugged_in() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    let a = approved(&mut bot, &mut n, "OFFICE-PC");
    n.say(&mut bot, "/watch office-pc on");
    let mut t = NOW;
    let mut check = |bot: &mut Bot, battery: &str| {
        t += WATCH_EVERY_MS;
        bot.watch_checks(t).unwrap();
        let d = only_dial(bot);
        let state = load_status(Some(10), Some(battery));
        bot.finish_dial(&d, answer_from(&d, state, "1.10.0"), t)
            .unwrap()
    };
    // Low but charging, or held at a limit: nothing.
    assert_eq!(check(&mut bot, "9% (charging)"), "");
    assert_eq!(check(&mut bot, "9% (plugged in)"), "");
    assert_eq!(check(&mut bot, "9%"), "");
    assert_eq!(check(&mut bot, "40% (on battery)"), "");
    // Below 15% on battery: one alert.
    assert_eq!(
        check(&mut bot, "14% (on battery)"),
        "OFFICE-PC: the battery is low: 14%. The device runs on battery.\n\
         Send /alert OFFICE-PC off to stop these notes."
    );
    assert_eq!(check(&mut bot, "12% (on battery)"), "");
    // Plugged in: the note that it is over.
    assert_eq!(
        check(&mut bot, "12% (charging)"),
        "OFFICE-PC: the device is on power again. The battery is at 12%."
    );
    assert_eq!(check(&mut bot, "12% (charging)"), "");
    // An own limit, and back above it on battery (the limit was lowered).
    assert!(
        n.say(&mut bot, "/alert office-pc battery 30")
            .contains("the battery is below 30% while the device runs on it")
    );
    assert_eq!(bot.health_alert(a).battery_min(), 30);
    assert!(check(&mut bot, "25% (on battery)").starts_with("OFFICE-PC: the battery is low: 25%."));
    n.say(&mut bot, "/alert office-pc battery 10");
    assert_eq!(
        check(&mut bot, "25% (on battery)"),
        "OFFICE-PC: the battery is no longer low: 25%."
    );
    // Azerbaijani.
    bot.set_lang(devicemesh_bot::i18n::Lang::Az, true).unwrap();
    n.say(&mut bot, "/alert office-pc battery 30");
    assert_eq!(
        check(&mut bot, "20% (on battery)"),
        "OFFICE-PC: batareyanın enerjisi azalıb: 20%. Cihaz batareyadan işləyir.\n\
         Bu bildirişləri dayandırmaq üçün /alert OFFICE-PC off göndərin."
    );
}

#[test]
fn alert_says_when_the_agent_is_too_old_for_cpu_and_battery() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    approved(&mut bot, &mut n, "OFFICE-PC");
    n.say(&mut bot, "/watch office-pc on");
    let t = NOW + WATCH_EVERY_MS;
    bot.watch_checks(t).unwrap();
    let d = only_dial(&mut bot);
    // A 1.9.0 agent: memory and disk only, so no CPU or battery note and no error.
    let out = bot
        .finish_dial(
            &d,
            answer_from(&d, status((8.0, 16.0), (200.0, 500.0)), "1.9.0"),
            t,
        )
        .unwrap();
    assert_eq!(out, "");
    let shown = n.say(&mut bot, "/alert office-pc");
    assert!(
        shown.contains("OFFICE-PC runs agent 1.9.0, which does not report the CPU and the battery. Send /update OFFICE-PC X.Y.Z to update it."),
        "{shown}"
    );
}

#[test]
fn the_page_turns_the_offline_alert_on_and_off_and_sees_it() {
    let id = DeviceId::new();
    assert_eq!(
        AppAction::parse(&format!(r#"{{"v":2,"op":"watch","dev":"{id}","on":true}}"#)),
        Some(AppAction::Watch(id, true))
    );
    // `on` only with `watch`, and `watch` only with `on`.
    assert_eq!(
        AppAction::parse(&format!(r#"{{"v":2,"op":"watch","dev":"{id}"}}"#)),
        None
    );
    assert_eq!(
        AppAction::parse(&format!(
            r#"{{"v":2,"op":"status","dev":"{id}","on":true}}"#
        )),
        None
    );

    let (_, mut bot) = setup();
    let mut n = Next(1);
    let a = approved(&mut bot, &mut n, "OFFICE-PC");
    let row = |bot: &Bot| bot.app_snapshot(NOW)["d"][0]["wt"].clone();
    assert!(row(&bot).is_null());
    bot.set_watch(a, true).unwrap();
    assert_eq!(row(&bot), 1);
}

#[test]
fn a_guest_setup_pairs_at_most_twenty_devices_and_the_owner_has_no_limit() {
    let (_paths, mut bot) = setup();
    let code = common::code_of(&bot);
    bot.guest = true;
    for i in 0..GUEST_MAX_DEVICES {
        let (env, _, _) = request(&code, &format!("PC-{i}"));
        common::accept(&mut bot, &env, NOW + 1).unwrap().unwrap();
    }
    let (env, id, _) = request(&code, "ONE-TOO-MANY");
    let why = common::accept(&mut bot, &env, NOW + 1)
        .unwrap()
        .unwrap_err();
    assert!(why.contains("at most 20 devices"), "{why}");
    assert!(bot.state.registry.get(id).is_none());
    bot.guest = false;
    common::accept(&mut bot, &env, NOW + 1).unwrap().unwrap();
}
