#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{OWNER, temp_dir};
use devicemesh_bot::telegram::{Telegram, Update};
use devicemesh_bot::*;

const NOW: u64 = 1_800_000_000_000;
const STRANGER: i64 = 222;
const TRUE: &str = r#"{"ok":true,"result":true}"#;
const SENT: &str = r#"{"ok":true,"result":{"message_id":500,"from":{"id":1},"chat":{"id":111,"type":"private"},"text":"x"}}"#;

fn setup() -> (Paths, String) {
    let paths = Paths::new(temp_dir("bot"));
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
    assert!(
        out.start_link
            .starts_with("https://t.me/devicemesh_test_bot?start=")
    );
    assert_eq!(token.len(), 43);
    (paths, token)
}

/// A Telegram update as JSON, with a field this client does not know.
fn update(id: i64, from: i64, chat: i64, kind: &str, text: &str) -> Update {
    serde_json::from_value(serde_json::json!({
        "update_id": id,
        "future_field": true,
        "message": {
            "message_id": 1,
            "date": 0,
            "from": { "id": from, "is_bot": false, "first_name": "x" },
            "chat": { "id": chat, "type": kind },
            "text": text
        }
    }))
    .unwrap()
}

fn private(id: i64, from: i64, text: &str) -> Update {
    update(id, from, from, "private", text)
}

#[test]
fn init_writes_no_secret_to_config_and_refuses_a_second_init() {
    let (paths, _) = setup();
    let config = std::fs::read_to_string(paths.config()).unwrap();
    assert!(!config.contains("token") && !config.contains("app-password"));
    let (secret, cfg) = load(&paths).unwrap();
    assert_eq!(secret.bot_token, "123:token");
    assert_eq!(cfg.bot_username, "devicemesh_test_bot");

    let again = init(
        &paths,
        InitInput {
            bot_username: "devicemesh_test_bot",
            bot_token: "456:other".into(),
            now_ms: NOW,
        },
    );
    assert!(again.is_err());
    assert_eq!(load(&paths).unwrap().0.bot_token, "123:token");
}

#[test]
fn init_rejects_a_username_that_is_not_a_bot_name() {
    for name in ["", "abc", "devicemesh_home", "dm bot/../x?bot"] {
        let r = init(
            &Paths::new(temp_dir("bot")),
            InitInput {
                bot_username: name,
                bot_token: "t".into(),
                now_ms: NOW,
            },
        );
        assert!(r.is_err(), "{name:?}");
    }
}

#[test]
fn init_rejects_a_bot_token_that_was_not_pasted_whole() {
    // A paste that failed in a hidden prompt leaves one character (seen on Windows PowerShell 5.1).
    for token in ["x", "123:", ":abc", "12a:abc"] {
        let paths = Paths::new(temp_dir("bot"));
        let r = init(
            &paths,
            InitInput {
                bot_username: "devicemesh_home_bot",
                bot_token: token.into(),
                now_ms: NOW,
            },
        );
        assert!(r.is_err(), "{token:?}");
        assert!(!paths.secret().exists(), "nothing is written");
    }
}

#[test]
fn start_token_binds_the_owner_once_and_survives_restart() {
    let (paths, token) = setup();
    let mut bot = Bot::open(&paths).unwrap();
    assert_eq!(bot.owner_user, None);

    let reply = bot
        .handle(&private(1, OWNER, &format!("/start {token}")), NOW + 1)
        .unwrap();
    assert_eq!(reply.unwrap().0, OWNER);
    assert_eq!(bot.owner_user, Some(OWNER));

    // The token works once: a second account cannot take over with it.
    let r = bot
        .handle(&private(2, STRANGER, &format!("/start {token}")), NOW + 2)
        .unwrap();
    assert!(r.is_none());
    drop(bot);

    let bot = Bot::open(&paths).unwrap();
    assert_eq!(bot.owner_user, Some(OWNER));
    assert_eq!(bot.offset(), Some(3));
}

#[test]
fn wrong_or_expired_token_does_not_bind() {
    let (paths, token) = setup();
    let mut bot = Bot::open(&paths).unwrap();
    assert!(
        bot.handle(&private(1, OWNER, "/start wrong"), NOW)
            .unwrap()
            .is_none()
    );
    let late = NOW + START_TOKEN_TTL_MS + 1;
    assert!(
        bot.handle(&private(2, OWNER, &format!("/start {token}")), late)
            .unwrap()
            .is_none()
    );
    assert_eq!(bot.owner_user, None);
    assert_eq!(bot.ignored, 2);
}

#[test]
fn only_the_owner_in_the_private_chat_gets_an_answer() {
    let (paths, token) = setup();
    let mut bot = Bot::open(&paths).unwrap();
    bot.handle(&private(1, OWNER, &format!("/start {token}")), NOW)
        .unwrap();

    assert!(
        bot.handle(&private(2, STRANGER, "/help"), NOW)
            .unwrap()
            .is_none()
    );
    // The owner in a group chat.
    assert!(
        bot.handle(&update(3, OWNER, -500, "group", "/help"), NOW)
            .unwrap()
            .is_none()
    );
    // A private-type chat that is not the sender's own.
    assert!(
        bot.handle(&update(4, OWNER, STRANGER, "private", "/help"), NOW)
            .unwrap()
            .is_none()
    );
    assert_eq!(bot.ignored, 3);

    let (chat, text) = bot
        .handle(&private(5, OWNER, "/help"), NOW)
        .unwrap()
        .unwrap();
    assert_eq!(
        (chat, text.as_str()),
        (
            OWNER,
            help(false, false, devicemesh_bot::i18n::Lang::En).as_str()
        )
    );
}

#[test]
fn update_seen_before_a_crash_is_not_handled_again() {
    let (paths, token) = setup();
    let mut bot = Bot::open(&paths).unwrap();
    bot.handle(&private(7, OWNER, &format!("/start {token}")), NOW)
        .unwrap();
    assert!(
        bot.handle(&private(8, OWNER, "/help"), NOW)
            .unwrap()
            .is_some()
    );
    // Crash before the next getUpdates confirmed offset 9: Telegram sends 8 again.
    drop(bot);
    let mut bot = Bot::open(&paths).unwrap();
    assert_eq!(bot.offset(), Some(9));
    assert!(
        bot.handle(&private(8, OWNER, "/help"), NOW)
            .unwrap()
            .is_none()
    );
    assert_eq!(bot.ignored, 0);
}

#[test]
fn rebind_owner_moves_control_to_the_new_account() {
    let (paths, token) = setup();
    let mut bot = Bot::open(&paths).unwrap();
    bot.handle(&private(1, OWNER, &format!("/start {token}")), NOW)
        .unwrap();
    drop(bot);

    let link = rebind_owner(&paths, NOW).unwrap();
    let new_token = link.rsplit_once("?start=").unwrap().1;
    let mut bot = Bot::open(&paths).unwrap();
    assert_eq!(bot.owner_user, Some(OWNER));
    bot.handle(&private(2, STRANGER, &format!("/start {new_token}")), NOW)
        .unwrap();
    assert_eq!(bot.owner_user, Some(STRANGER));
    assert!(
        bot.handle(&private(3, OWNER, "/help"), NOW)
            .unwrap()
            .is_none()
    );
}

/// No mail since 1.5.0: an old mailbox password is emptied, the rest of the secret stays, and
/// the files keep the fields that 1.4.0 needs after a rollback.
#[test]
fn an_old_mail_password_is_emptied_and_the_files_still_read_in_1_4_0() {
    let (paths, _) = setup();
    let text = std::fs::read_to_string(paths.secret()).unwrap();
    let mut v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["mail_password"], "", "a new install writes it empty");
    v["mail_password"] = "old-app-password".into();
    std::fs::write(paths.secret(), v.to_string()).unwrap();
    assert_eq!(load(&paths).unwrap().0.mail_password, "old-app-password");
    clear_mail_password(&paths).unwrap();
    let (secret, config) = load(&paths).unwrap();
    assert!(secret.mail_password.is_empty());
    assert_eq!(secret.bot_token, "123:token");
    // What 1.4.0 requires (apps/telegram-bot/src/setup.rs at 2b54b0a): the fields are there.
    #[derive(serde::Deserialize)]
    #[allow(dead_code)]
    struct Secret140 {
        controller_key: String,
        bot_token: String,
        mail_password: String,
    }
    #[derive(serde::Deserialize)]
    #[allow(dead_code)]
    struct Config140 {
        owner_id: devicemesh_protocol::OwnerId,
        bot_username: String,
        mail_address: String,
    }
    let old: Secret140 =
        serde_json::from_str(&std::fs::read_to_string(paths.secret()).unwrap()).unwrap();
    assert!(old.mail_password.is_empty());
    let old: Config140 = toml::from_str(&std::fs::read_to_string(paths.config()).unwrap()).unwrap();
    assert_eq!(old.owner_id, config.owner_id);
    assert!(old.mail_address.is_empty());
}

#[test]
fn other_accounts_may_set_up_without_a_limit_unless_the_owner_keeps_the_bot() {
    let (paths, _) = setup();
    let text = std::fs::read_to_string(paths.config()).unwrap();
    assert!(
        !text.contains("max_users") && !text.contains("guests"),
        "{text}"
    );
    assert!(load(&paths).unwrap().1.guests_open());
    for (line, open) in [
        ("max_users = 20", true),
        ("max_users = 0", false),
        ("guests = false", false),
        ("guests = true\nmax_users = 0", true),
    ] {
        std::fs::write(paths.config(), format!("{text}{line}\n")).unwrap();
        assert_eq!(load(&paths).unwrap().1.guests_open(), open, "{line}");
    }
}

#[test]
fn damaged_journal_stops_the_bot() {
    let (paths, _) = setup();
    let mut text = std::fs::read_to_string(paths.journal()).unwrap();
    text.replace_range(0..1, if text.starts_with('0') { "1" } else { "0" });
    std::fs::write(paths.journal(), text).unwrap();
    assert!(Bot::open(&paths).is_err());
}

#[test]
fn missing_install_is_a_clear_error() {
    let paths = Paths::new(temp_dir("bot"));
    assert!(load(&paths).is_err());
    assert!(Bot::open(&paths).is_err());
}

#[tokio::test(flavor = "current_thread")]
async fn telegram_error_text_never_contains_the_token() {
    // Port 9 on loopback: nothing listens, so the request fails at once.
    let tg = Telegram::with_api("http://127.0.0.1:9", "123:SECRETTOKEN").unwrap();
    let err = tg.get_updates(None).await.unwrap_err().to_string();
    assert!(!err.contains("SECRETTOKEN"), "{err}");
}

#[test]
fn command_menu_fits_the_bot_api_and_every_entry_is_handled() {
    assert!(PROFILE_NAME.chars().count() <= 64);
    let (paths, token) = setup();
    let mut bot = Bot::open(&paths).unwrap();
    bot.handle(&private(1, OWNER, &format!("/start {token}")), NOW)
        .unwrap();
    for lang in devicemesh_bot::i18n::Lang::ALL {
        assert!(profile_short(lang).chars().count() <= 120, "{lang:?}");
        assert!(profile_description(lang).chars().count() <= 512, "{lang:?}");
        for (cmd, desc) in commands(lang) {
            assert!((1..=256).contains(&desc.chars().count()), "{cmd}");
            assert!(
                help(false, false, lang).contains(&format!("/{cmd}")),
                "/{cmd} missing in the help"
            );
        }
    }
    for (i, (cmd, desc)) in commands(devicemesh_bot::i18n::Lang::En).iter().enumerate() {
        assert!(
            (1..=32).contains(&cmd.len())
                && cmd
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
            "{cmd}"
        );
        assert!((1..=256).contains(&desc.chars().count()), "{cmd}");
        assert!(
            help(false, false, devicemesh_bot::i18n::Lang::En).contains(&format!("/{cmd}")),
            "/{cmd} missing in the help"
        );
        // A command that only falls through to HELP would answer with HELP itself.
        if *cmd != "help" {
            let reply = bot.handle(&private(10 + i as i64, OWNER, &format!("/{cmd}")), NOW);
            assert_ne!(
                reply.unwrap().map(|(_, t)| t),
                Some(help(false, false, devicemesh_bot::i18n::Lang::En)),
                "/{cmd}"
            );
        }
    }
}

/// One fake Telegram server connection per request; answers `{"ok":true,"result":<results[i]>}`.
/// Answers each request with the next body; an empty body closes the connection without an answer.
async fn fake_telegram(
    bodies: &'static [&'static str],
) -> (String, tokio::task::JoinHandle<Vec<Vec<u8>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut seen = Vec::new();
        for body in bodies {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 8192];
            loop {
                let n = s.read(&mut chunk).await.unwrap();
                buf.extend_from_slice(&chunk[..n]);
                let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
                    continue;
                };
                let head = String::from_utf8_lossy(&buf[..end]).to_lowercase();
                let len: usize = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .map_or(0, |v| v.trim().parse().unwrap());
                if n == 0 || buf.len() >= end + 4 + len {
                    break;
                }
            }
            seen.push(buf);
            if body.is_empty() {
                continue;
            }
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            s.write_all(resp.as_bytes()).await.unwrap();
        }
        seen
    });
    (url, server)
}

#[tokio::test(flavor = "current_thread")]
async fn profile_sets_texts_owner_menu_and_photo() {
    let (url, server) = fake_telegram(&[TRUE; 9]).await;
    let tg = Telegram::with_api(&url, "123:TOKEN").unwrap();
    tg.set_profile(
        OWNER,
        Some(devicemesh_bot::i18n::Lang::En),
        b"\xFF\xD8fake-jpeg\xFF\xD9",
    )
    .await
    .unwrap();
    let seen = server.await.unwrap();
    let method = |r: &Vec<u8>| {
        let line = String::from_utf8_lossy(r)
            .lines()
            .next()
            .unwrap()
            .to_string();
        line.split_whitespace()
            .nth(1)
            .unwrap()
            .rsplit('/')
            .next()
            .unwrap()
            .to_string()
    };
    let json = |r: &Vec<u8>| -> serde_json::Value {
        let end = r.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        serde_json::from_slice(&r[end + 4..]).unwrap()
    };
    assert_eq!(
        seen.iter().map(method).collect::<Vec<_>>(),
        [
            "setMyName",
            "setMyShortDescription",
            "setMyDescription",
            "setMyShortDescription",
            "setMyDescription",
            "setMyShortDescription",
            "setMyDescription",
            "setMyCommands",
            "setMyProfilePhoto"
        ]
    );
    assert_eq!(json(&seen[0])["name"], "DeviceMesh");
    // Azerbaijani and Russian texts for those languages; English for every other one.
    assert_eq!(json(&seen[1])["language_code"], "az");
    assert_eq!(json(&seen[4])["language_code"], "ru");
    assert_eq!(json(&seen[6])["language_code"], "");
    assert_eq!(
        json(&seen[6])["description"],
        profile_description(devicemesh_bot::i18n::Lang::En)
    );
    let menu = json(&seen[7]);
    assert_eq!(
        menu["scope"],
        serde_json::json!({ "type": "chat", "chat_id": OWNER })
    );
    assert_eq!(
        menu["commands"].as_array().unwrap().len(),
        commands(devicemesh_bot::i18n::Lang::En).len()
    );
    assert_eq!(menu["commands"][0]["command"], "menu");
    let photo = String::from_utf8_lossy(&seen[8]);
    assert!(photo.contains("multipart/form-data; boundary=devicemesh-form-boundary-"));
    assert!(
        photo.contains(
            "name=\"photo\"\r\n\r\n{\"type\":\"static\",\"photo\":\"attach://avatar\"}\r\n"
        )
    );
    assert!(photo.contains("filename=\"avatar.jpg\"\r\nContent-Type: image/jpeg\r\n\r\n"));
    assert!(seen[8].windows(9).any(|w| w == b"fake-jpeg"));
}

/// ADR 0030: with a Mini App page the profile removes the owner's command list.
#[tokio::test(flavor = "current_thread")]
async fn profile_with_a_page_deletes_the_owner_command_list() {
    let (url, server) = fake_telegram(&[TRUE; 9]).await;
    let tg = Telegram::with_api(&url, "123:TOKEN").unwrap();
    tg.set_profile(OWNER, None, b"\xFF\xD8fake-jpeg\xFF\xD9")
        .await
        .unwrap();
    let seen = server.await.unwrap();
    let r = String::from_utf8_lossy(&seen[7]);
    assert!(r.contains("/deleteMyCommands "), "{r}");
    assert!(
        r.contains(&format!(
            "{{\"scope\":{{\"chat_id\":{OWNER},\"type\":\"chat\"}}}}"
        )),
        "{r}"
    );
}

/// ADR 0030: which menu button and command list the owner's chat gets.
#[test]
fn chat_menu_shows_only_the_page_when_one_is_set() {
    use devicemesh_bot::telegram::{MenuButton, chat_menu};
    let live = "https://pages.example/app/?api=https://bot.tail.ts.net";
    assert_eq!(chat_menu(true, Some(live)), (MenuButton::App(live), false));
    assert_eq!(chat_menu(true, None), (MenuButton::Default, false));
    assert_eq!(chat_menu(false, None), (MenuButton::Commands, true));
}

#[tokio::test(flavor = "current_thread")]
async fn menu_button_types_on_the_wire() {
    use devicemesh_bot::telegram::MenuButton;
    let (url, server) = fake_telegram(&[TRUE; 3]).await;
    let tg = Telegram::with_api(&url, "123:TOKEN").unwrap();
    tg.set_chat_menu_button(OWNER, MenuButton::App("https://pages.example/"))
        .await
        .unwrap();
    tg.set_chat_menu_button(OWNER, MenuButton::Default)
        .await
        .unwrap();
    tg.set_chat_menu_button(OWNER, MenuButton::Commands)
        .await
        .unwrap();
    let seen = server.await.unwrap();
    let json = |r: &Vec<u8>| -> serde_json::Value {
        let end = r.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        serde_json::from_slice(&r[end + 4..]).unwrap()
    };
    let types: Vec<_> = seen
        .iter()
        .map(|r| json(r)["menu_button"]["type"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(types, ["web_app", "default", "commands"]);
    assert_eq!(
        json(&seen[0])["menu_button"]["web_app"]["url"],
        "https://pages.example/"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn sent_message_id_is_returned_and_used_to_delete_it() {
    let (url, server) = fake_telegram(&[SENT, TRUE]).await;
    let tg = Telegram::with_api(&url, "123:TOKEN").unwrap();
    assert_eq!(tg.send_message(OWNER, "code", None).await.unwrap(), 500);
    tg.delete_message(OWNER, 500).await.unwrap();
    let seen = server.await.unwrap();
    let last = String::from_utf8_lossy(&seen[1]);
    assert!(last.contains("/deleteMessage "), "{last}");
    assert!(
        last.ends_with(r#"{"chat_id":111,"message_id":500}"#),
        "{last}"
    );
}

fn sent_text(request: &[u8]) -> String {
    let end = request.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let body: serde_json::Value = serde_json::from_slice(&request[end + 4..]).unwrap();
    body["text"].as_str().unwrap().to_owned()
}

#[tokio::test(flavor = "current_thread")]
async fn outbox_keeps_the_order_through_an_outage_and_drops_a_refused_message() {
    const LIMIT: &str =
        r#"{"ok":false,"error_code":429,"description":"Too Many Requests: retry after 1"}"#;
    const REFUSED: &str =
        r#"{"ok":false,"error_code":400,"description":"Bad Request: chat not found"}"#;
    let (url, server) = fake_telegram(&["", LIMIT, SENT, REFUSED, SENT]).await;
    let tg = Telegram::with_api(&url, "123:TOKEN").unwrap();
    let mut outbox = outbox::Outbox::default();

    outbox.push(OWNER, "first".into(), Keys::App);
    outbox.flush(&tg, |_| None).await;
    outbox.push(OWNER, "second".into(), Keys::App);
    outbox.flush(&tg, |_| None).await;
    assert_eq!(outbox.len(), 2);
    outbox.push(OWNER, "third".into(), Keys::App);
    outbox.flush(&tg, |_| None).await;
    assert!(outbox.is_empty());

    let seen = server.await.unwrap();
    assert_eq!(
        seen.iter().map(|r| sent_text(r)).collect::<Vec<_>>(),
        ["first", "first", "first", "second", "third"]
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_full_outbox_drops_the_oldest_message() {
    let (url, server) = fake_telegram(&[SENT]).await;
    let tg = Telegram::with_api(&url, "123:TOKEN").unwrap();
    let mut outbox = outbox::Outbox::default();
    for i in 0..=outbox::MAX_WAITING {
        outbox.push(OWNER, i.to_string(), Keys::App);
    }
    assert_eq!(outbox.len(), outbox::MAX_WAITING);
    // One answer only: the next send finds the server gone and stops the flush.
    outbox.flush(&tg, |_| None).await;
    assert_eq!(outbox.len(), outbox::MAX_WAITING - 1);
    let seen = server.await.unwrap();
    assert_eq!(sent_text(&seen[0]), "1");
}

#[tokio::test(flavor = "current_thread")]
async fn flush_returns_the_id_of_an_operation_message_and_edit_replaces_its_text() {
    let (url, server) = fake_telegram(&[SENT, SENT, TRUE]).await;
    let tg = Telegram::with_api(&url, "123:TOKEN").unwrap();
    let mut outbox = outbox::Outbox::default();
    let command = devicemesh_protocol::CommandId::new();
    outbox.push(OWNER, "note".into(), Keys::App);
    outbox.push_op(OWNER, "restart: executing".into(), Keys::App, command);
    // Only the operation message comes back.
    assert_eq!(outbox.flush(&tg, |_| None).await, [(command, OWNER, 500)]);
    tg.edit_message_text(OWNER, 500, "restart: done", None)
        .await
        .unwrap();
    let seen = server.await.unwrap();
    let last = String::from_utf8_lossy(&seen[2]);
    assert!(last.contains("/editMessageText "), "{last}");
    assert!(
        last.ends_with(r#"{"chat_id":111,"message_id":500,"text":"restart: done"}"#),
        "{last}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_menu_press_is_answered_and_its_message_edited_with_inline_buttons() {
    let (url, server) = fake_telegram(&[TRUE, TRUE]).await;
    let tg = Telegram::with_api(&url, "123:TOKEN").unwrap();
    tg.answer_callback("42", Some("Asking OFFICE-PC."))
        .await
        .unwrap();
    let keys = Keys::Inline(vec![vec![("Refresh".into(), "m".into())]]);
    let markup = devicemesh_bot::telegram::markup(
        &keys,
        Some("https://example.com/app"),
        devicemesh_bot::i18n::Lang::En,
    );
    tg.edit_message_text(OWNER, 7, "menu", markup.as_ref())
        .await
        .unwrap();
    let seen = server.await.unwrap();
    let first = String::from_utf8_lossy(&seen[0]);
    assert!(first.contains("/answerCallbackQuery "), "{first}");
    assert!(
        first.ends_with(r#"{"callback_query_id":"42","text":"Asking OFFICE-PC."}"#),
        "{first}"
    );
    let second = String::from_utf8_lossy(&seen[1]);
    // Inline buttons replace the Mini App keyboard for that message.
    assert!(
        second.ends_with(
            r#""reply_markup":{"inline_keyboard":[[{"callback_data":"m","text":"Refresh"}]]},"text":"menu"}"#
        ),
        "{second}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn the_bot_name_is_set_only_when_telegram_has_another() {
    let method = |r: &Vec<u8>| {
        String::from_utf8_lossy(r)
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .rsplit('/')
            .next()
            .unwrap()
            .to_string()
    };
    const OLD: &str = r#"{"ok":true,"result":{"name":"DeviceMesh Dev"}}"#;
    let (url, server) = fake_telegram(&[OLD, TRUE]).await;
    let tg = Telegram::with_api(&url, "123:TOKEN").unwrap();
    assert!(tg.ensure_name().await.unwrap());
    let seen = server.await.unwrap();
    assert_eq!(
        seen.iter().map(method).collect::<Vec<_>>(),
        ["getMyName", "setMyName"]
    );
    assert!(String::from_utf8_lossy(&seen[1]).ends_with(r#"{"name":"DeviceMesh"}"#));

    const SAME: &str = r#"{"ok":true,"result":{"name":"DeviceMesh"}}"#;
    let (url, server) = fake_telegram(&[SAME]).await;
    let tg = Telegram::with_api(&url, "123:TOKEN").unwrap();
    assert!(!tg.ensure_name().await.unwrap());
    let seen = server.await.unwrap();
    assert_eq!(seen.iter().map(method).collect::<Vec<_>>(), ["getMyName"]);
}

/// A chat document: `getFile` gives its path, and the bytes come from the file address.
#[tokio::test(flavor = "current_thread")]
async fn a_chat_document_downloads_from_its_file_path() {
    const GET_FILE: &str =
        r#"{"ok":true,"result":{"file_id":"F1","file_path":"documents/file_1.txt"}}"#;
    let (url, server) = fake_telegram(&[GET_FILE, "hello"]).await;
    let tg = Telegram::with_api(&url, "123:TOKEN").unwrap();
    let bytes = tg.download("F1", 5, 20 * 1024 * 1024).await.unwrap();
    assert_eq!(bytes, b"hello");
    let seen = server.await.unwrap();
    let line = |r: &Vec<u8>| {
        String::from_utf8_lossy(r)
            .lines()
            .next()
            .unwrap()
            .to_owned()
    };
    assert!(
        line(&seen[0]).starts_with("POST /bot123:TOKEN/getFile "),
        "{}",
        line(&seen[0])
    );
    assert!(
        line(&seen[1]).starts_with("GET /file/bot123:TOKEN/documents/file_1.txt "),
        "{}",
        line(&seen[1])
    );

    // Fewer bytes than the size said: refused.
    let (url, _server) = fake_telegram(&[GET_FILE, "hello"]).await;
    let tg = Telegram::with_api(&url, "123:TOKEN").unwrap();
    let e = tg.download("F1", 6, 20 * 1024 * 1024).await.unwrap_err();
    assert!(e.to_string().contains("5 of 6"), "{e}");

    // A path that leaves the file folder is never fetched.
    const ODD: &str = r#"{"ok":true,"result":{"file_id":"F1","file_path":"../x"}}"#;
    let (url, _server) = fake_telegram(&[ODD]).await;
    let tg = Telegram::with_api(&url, "123:TOKEN").unwrap();
    let e = tg.download("F1", 5, 20 * 1024 * 1024).await.unwrap_err();
    assert!(e.to_string().contains("odd file path"), "{e}");
}
