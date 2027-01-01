#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The chat and the page speak English, Azerbaijani or Russian: first the language of the
//! owner's Telegram app, then the one they pick with /lang or in the page.

mod common;
use common::{OWNER, buttons, temp_dir};
use devicemesh_bot::i18n::Lang;
use devicemesh_bot::menu::Tap;
use devicemesh_bot::telegram::Update;
use devicemesh_bot::*;

const NOW: u64 = 1_700_000_000_000;

fn setup() -> (Paths, Bot) {
    let paths = Paths::new(temp_dir("lang"));
    let out = init(
        &paths,
        InitInput {
            bot_username: "@devicemesh_test_bot",
            bot_token: "123:token".into(),
            now_ms: NOW,
        },
    )
    .unwrap();
    let token = out.start_link.rsplit_once("?start=").unwrap().1.to_owned();
    let mut bot = Bot::open(&paths).unwrap();
    bot.handle(&said(1, &format!("/start {token}"), None), NOW)
        .unwrap();
    (paths, bot)
}

fn said(id: i64, text: &str, code: Option<&str>) -> Update {
    serde_json::from_value(serde_json::json!({
        "update_id": id,
        "message": {
            "message_id": id,
            "date": 0,
            "from": { "id": OWNER, "is_bot": false, "first_name": "x", "language_code": code },
            "chat": { "id": OWNER, "type": "private" },
            "text": text
        }
    }))
    .unwrap()
}

fn tap(id: i64, data: &str) -> Update {
    serde_json::from_value(serde_json::json!({
        "update_id": id,
        "callback_query": {
            "id": "q",
            "from": { "id": OWNER, "is_bot": false, "first_name": "x" },
            "message": { "message_id": 9, "date": 0, "chat": { "id": OWNER, "type": "private" } },
            "data": data
        }
    }))
    .unwrap()
}

fn reply(bot: &mut Bot, update: &Update) -> String {
    bot.handle(update, NOW).unwrap().unwrap().1
}

#[test]
fn the_chat_starts_in_the_language_of_the_telegram_app() {
    let (_paths, mut bot) = setup();
    assert_eq!(bot.lang(), Lang::En);
    let text = reply(&mut bot, &said(2, "/help", Some("az")));
    assert_eq!(bot.lang(), Lang::Az);
    assert!(text.starts_with("DeviceMesh botu."), "{text}");
    // A later message in another app language does not undo it: the first one is kept.
    let text = reply(&mut bot, &said(3, "/devices", Some("ru")));
    assert_eq!(bot.lang(), Lang::Az);
    assert_eq!(text, "Cihaz yoxdur. Əlavə etmək üçün /pair göndərin.");
}

#[test]
fn lang_buttons_switch_the_chat_and_the_choice_is_kept() {
    let (paths, mut bot) = setup();
    let text = reply(&mut bot, &said(2, "/lang", Some("en")));
    assert!(text.starts_with("Language: English."), "{text}");
    let keys = bot.take_keys();
    let labels: Vec<String> = buttons(&keys).into_iter().map(|(l, _)| l).collect();
    assert_eq!(labels, ["Azərbaycanca", "Русский", "✓ English"]);
    assert_eq!(buttons(&keys)[1].1, Tap::Lang(Lang::Ru).data());

    bot.handle(&tap(3, &Tap::Lang(Lang::Ru).data()), NOW)
        .unwrap();
    assert_eq!(bot.lang(), Lang::Ru);
    assert!(bot.lang_changed, "the caller sets the command list again");
    let answer = bot.take_taps().remove(0);
    let view = answer.view.unwrap();
    assert!(view.text.starts_with("Язык: Русский."), "{}", view.text);
    // A picked language wins over the app's language, also after a restart.
    let text = reply(&mut bot, &said(4, "/devices", Some("az")));
    assert_eq!(text, "Устройств нет. Отправьте /pair, чтобы добавить.");
    drop(bot);
    let bot = Bot::open(&paths).unwrap();
    assert_eq!(bot.lang(), Lang::Ru);
    assert_eq!(bot.app_snapshot(NOW)["lg"], "ru");
}

#[test]
fn the_page_picks_the_language_and_the_chat_follows() {
    let (_paths, mut bot) = setup();
    assert_eq!(
        AppAction::parse(r#"{"v":2,"op":"lang","lang":"az"}"#),
        Some(AppAction::Lang(Lang::Az))
    );
    for bad in [
        r#"{"v":2,"op":"lang"}"#,
        r#"{"v":2,"op":"lang","lang":"de"}"#,
        r#"{"v":2,"op":"devices","lang":"az"}"#,
    ] {
        assert_eq!(AppAction::parse(bad), None, "{bad}");
    }
    let data = r#"{"v":2,"op":"lang","lang":"az"}"#;
    let update: Update = serde_json::from_value(serde_json::json!({
        "update_id": 2,
        "message": {
            "message_id": 2, "date": 0,
            "from": { "id": OWNER, "is_bot": false, "first_name": "x" },
            "chat": { "id": OWNER, "type": "private" },
            "web_app_data": { "data": data, "button_text": "Open DeviceMesh" }
        }
    }))
    .unwrap();
    assert_eq!(reply(&mut bot, &update), "Dil: Azərbaycanca.");
    assert_eq!(bot.app_snapshot(NOW)["lg"], "az");
    let text = reply(&mut bot, &said(3, "/pair", None));
    assert!(text.starts_with("Bu botda relay yoxdur"), "{text}");
}

#[test]
fn every_language_has_its_command_menu() {
    for l in Lang::ALL {
        let names: Vec<&str> = commands(l).iter().map(|(c, _)| *c).collect();
        assert_eq!(names, COMMAND_NAMES, "{l:?}");
        assert!(help(true, false, l).contains("/lang"), "{l:?}");
        assert!(help(true, true, l).contains("/pair: "), "{l:?}");
        assert!(help(true, true, l).contains("devicemesh-pair"), "{l:?}");
        // Each command of the menu is in the help of each language.
        for c in COMMAND_NAMES {
            for (live, join) in [(true, true), (false, false)] {
                let text = help(live, join, l);
                assert!(text.contains(&format!("/{c}")), "/{c} in {l:?}");
            }
        }
    }
    // The README shows each command that the help explains with its arguments.
    let readme =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../README.md")).unwrap();
    for c in [
        "watch",
        "alert",
        "schedule",
        "timezone",
        "rename",
        "group",
        "action",
        "wake",
        "screenshot",
        "files",
        "update",
        "lang",
    ] {
        assert!(COMMAND_NAMES.contains(&c), "{c}");
        assert!(readme.contains(&format!("`/{c}")), "/{c} in README.md");
    }
}
