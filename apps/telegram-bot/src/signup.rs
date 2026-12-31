//! Setups for other Telegram accounts: anyone who opens the bot can set up their own DeviceMesh
//! on it, with their own devices and controller key, with one tap on the bot's own page.

use crate::i18n::Lang;
use serde::Deserialize;
use zeroize::Zeroizing;

/// The reply to someone without a setup, above a Set up button that opens the page.
pub fn welcome(l: Lang) -> &'static str {
    ts!(
        l,
        "DeviceMesh lets you manage your own Windows, macOS and Linux computers from this chat: \
         status, network checks, restart, updates and the screen.\n\n\
         To start, tap Set up. The person who runs the server of this bot can see what the bot \
         sees. To delete your setup later, send /leave. To change the language, send /lang.",
        "DeviceMesh ilə öz Windows, macOS və Linux kompüterlərinizi bu söhbətdən idarə edə \
         bilərsiniz: vəziyyət, şəbəkə yoxlanışı, yenidən başlatma, yeniləmə və ekran.\n\nBaşlamaq \
         üçün \"Quraşdır\" düyməsinə basın. Bu botun serverini işlədən şəxs botun gördüyü hər şeyi \
         görə bilər. Quraşdırmanı sonradan silmək üçün /leave, dili dəyişmək üçün /lang göndərin.",
        "DeviceMesh позволяет управлять своими компьютерами на Windows, macOS и Linux из этого \
         чата: состояние, проверка сети, перезагрузка, обновления и экран.\n\n\
         Чтобы начать, нажмите Настроить. Тот, кто управляет сервером этого бота, видит то же, \
         что и бот. Чтобы позже удалить настройку, отправьте /leave. Чтобы сменить язык — /lang.",
    )
}

/// The reply when the owner keeps the bot for themselves (`guests = false`).
pub fn full(l: Lang) -> &'static str {
    ts!(
        l,
        "This bot takes no new setups.",
        "Bu bot yeni quraşdırma qəbul etmir.",
        "Этот бот не принимает новые настройки.",
    )
}

/// The page's notice for an action that needs a setup first.
pub fn set_up_first(l: Lang) -> &'static str {
    ts!(
        l,
        "Set up DeviceMesh first.",
        "Əvvəlcə DeviceMesh-i quraşdırın.",
        "Сначала настройте DeviceMesh.",
    )
}

/// The chat message when a setup is ready.
pub fn ready(l: Lang) -> &'static str {
    ts!(
        l,
        "Your DeviceMesh is ready.\n\n\
         To add a computer, open DeviceMesh and tap Pair a device. To delete this setup from \
         the bot, send /leave.",
        "DeviceMesh-iniz hazırdır.\n\nKompüter əlavə etmək üçün DeviceMesh-i açın və \"Cihaz qoş\" \
         düyməsinə basın. Bu quraşdırmanı botdan silmək üçün /leave göndərin.",
        "Ваш DeviceMesh готов.\n\n\
         Чтобы добавить компьютер, откройте DeviceMesh и нажмите Подключить устройство. Чтобы \
         удалить эту настройку из бота, отправьте /leave.",
    )
}

/// The page's note when a setup is ready.
pub fn ready_short(l: Lang) -> &'static str {
    ts!(
        l,
        "Your DeviceMesh is ready.",
        "DeviceMesh-iniz hazırdır.",
        "Ваш DeviceMesh готов."
    )
}

/// The question before `/leave yes`.
pub fn leave_ask(l: Lang) -> &'static str {
    ts!(
        l,
        "This deletes your DeviceMesh setup on this bot: your devices and their keys. Your devices stop taking commands until you pair them again. Tap /leave yes \
         to go on.",
        "Bu əmr botdakı DeviceMesh quraşdırmanızı, yəni cihazlarınızı və onların açarlarını silir. \
         Cihazları yenidən qoşana qədər onlar əmr qəbul etməyəcək. Davam etmək üçün /leave yes \
         əmrinə toxunun.",
        "Это удалит вашу настройку DeviceMesh в этом боте: ваши устройства и их ключи. Устройства перестанут принимать команды, пока вы не подключите их снова. \
         Нажмите /leave yes, чтобы продолжить.",
    )
}

/// The command that deletes a setup.
pub const LEAVE_YES: &str = "/leave yes";

/// The reply after a setup was deleted.
pub fn left(l: Lang) -> &'static str {
    ts!(
        l,
        "Your DeviceMesh setup is deleted from this bot. To set it up again, send /start.",
        "DeviceMesh quraşdırmanız bu botdan silindi. Yenidən quraşdırmaq üçün /start göndərin.",
        "Ваша настройка DeviceMesh удалена из этого бота. Чтобы настроить заново, отправьте /start.",
    )
}

/// The actions of a page opened by someone without a setup.
#[derive(Debug, PartialEq, Eq)]
pub enum PageCall {
    /// The page asks for its state: it shows the Set up button.
    Look,
    /// The Set up tap.
    Setup,
    /// Anything else: it needs a setup first.
    Other,
}

/// The `op` of a page action, without reading the rest.
pub fn op(action: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(action).ok()?;
    Some(v.get("op")?.as_str()?.to_owned())
}

/// Read a page action from someone without a setup: `{"v":2,"op":"setup"}`. A page from before
/// 1.5.0 also sends `mail`, `pw` and `imap`: they are ignored, and the password is zeroed.
pub fn parse(action: &str) -> PageCall {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Wire {
        v: u32,
        op: String,
        mail: Option<String>,
        pw: Option<String>,
        imap: Option<String>,
    }
    if action.len() > 2048 {
        return PageCall::Other;
    }
    let Ok(w) = serde_json::from_str::<Wire>(action) else {
        return PageCall::Other;
    };
    if w.v != 2 {
        return PageCall::Other;
    }
    let old_fields = w.mail.is_some() || w.pw.is_some() || w.imap.is_some();
    drop(w.pw.map(Zeroizing::new));
    match w.op.as_str() {
        "devices" | "ping" if !old_fields => PageCall::Look,
        "setup" => PageCall::Setup,
        _ => PageCall::Other,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn setup_takes_no_fields_and_a_page_before_1_5_0_still_sets_up() {
        assert_eq!(parse(r#"{"v":2,"op":"setup"}"#), PageCall::Setup);
        assert_eq!(
            parse(r#"{"v":2,"op":"setup","mail":"a@b.c","pw":"abcd efgh ijkl mnop"}"#),
            PageCall::Setup
        );
        assert_eq!(
            parse(r#"{"v":2,"op":"setup","mail":"a@b.c","pw":"x","imap":"a.b:993"}"#),
            PageCall::Setup
        );
    }

    #[test]
    fn only_a_look_and_setup_are_open_to_someone_without_a_setup() {
        assert_eq!(parse(r#"{"v":2,"op":"devices"}"#), PageCall::Look);
        assert_eq!(parse(r#"{"v":2,"op":"ping"}"#), PageCall::Look);
        for a in [
            r#"{"v":2,"op":"pair"}"#,
            r#"{"v":2,"op":"devices","mail":"a@b.c"}"#,
            r#"{"v":1,"op":"devices"}"#,
            r#"{"v":1,"op":"setup"}"#,
            r#"{"v":2,"op":"setup","x":1}"#,
            "x",
        ] {
            assert_eq!(parse(a), PageCall::Other, "{a}");
        }
        assert_eq!(op(r#"{"v":2,"op":"setup"}"#).as_deref(), Some("setup"));
        assert_eq!(op("x"), None);
    }
}
