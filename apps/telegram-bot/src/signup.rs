//! Setups for other Telegram accounts: anyone who opens the bot can set up their own DeviceMesh
//! on it, with their own mailbox, devices and controller key. The mailbox address and its app
//! password come from the bot's own page through the live endpoint, so the password is never
//! a chat message.

use crate::i18n::Lang;
use serde::Deserialize;
use zeroize::Zeroizing;

/// The reply to someone without a setup, above a Set up button that opens the page.
pub fn welcome(l: Lang) -> &'static str {
    ts!(
        l,
        "DeviceMesh lets you manage your own Windows, macOS and Linux computers from this chat: \
         status, network checks, restart, updates and the screen.\n\n\
         To start, tap Set up and enter a Gmail address and an app password for it. Google makes \
         app passwords at myaccount.google.com/apppasswords, for accounts with 2-Step \
         Verification on. Your computers send their mail through that mailbox, and this bot \
         reads only DeviceMesh mail in it.\n\n\
         The password is kept on the server that runs this bot, and the person who runs that \
         server can see what the bot sees. To delete your setup later, send /leave. To change \
         the language, send /lang.",
        "DeviceMesh ilə öz Windows, macOS və Linux kompüterlərinizi bu çatdan idarə edirsiniz: \
         vəziyyət, şəbəkə yoxlanışı, yenidən başlatma, yeniləmə və ekran.\n\n\
         Başlamaq üçün Quraşdır düyməsinə basın, Gmail ünvanını və onun tətbiq şifrəsini daxil \
         edin. Google tətbiq şifrələrini myaccount.google.com/apppasswords səhifəsində, 2 addımlı \
         doğrulama açıq olan hesablar üçün yaradır. Kompüterləriniz məktublarını bu poçt qutusu \
         ilə göndərir, bot isə orada yalnız DeviceMesh məktublarını oxuyur.\n\n\
         Şifrə bu botu işlədən serverdə saxlanılır və serveri işlədən şəxs botun gördüyünü görə \
         bilər. Quraşdırmanı sonra silmək üçün /leave, dili dəyişmək üçün /lang göndərin.",
        "DeviceMesh позволяет управлять своими компьютерами на Windows, macOS и Linux из этого \
         чата: состояние, проверка сети, перезагрузка, обновления и экран.\n\n\
         Чтобы начать, нажмите Настроить и введите адрес Gmail и пароль приложения для него. \
         Google создаёт пароли приложений на myaccount.google.com/apppasswords для аккаунтов с \
         включённой двухэтапной проверкой. Ваши компьютеры отправляют письма через этот ящик, \
         а бот читает в нём только письма DeviceMesh.\n\n\
         Пароль хранится на сервере, где работает бот, и тот, кто управляет сервером, видит то же, \
         что и бот. Чтобы позже удалить настройку, отправьте /leave. Чтобы сменить язык — /lang.",
    )
}

/// The reply when the bot has no room for another setup.
pub fn full(l: Lang) -> &'static str {
    ts!(
        l,
        "This bot has no room for another setup right now.",
        "Bu botda hazırda yeni quraşdırma üçün yer yoxdur.",
        "Сейчас у этого бота нет места для новой настройки.",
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
pub fn ready(mail: &str, l: Lang) -> String {
    t!(
        l,
        "Your DeviceMesh is ready. It reads {mail} for mail from your computers.\n\n\
         To add a computer, open DeviceMesh and tap Pair a device. To delete this setup and \
         its password from the bot, send /leave.",
        "DeviceMesh-iniz hazırdır. Kompüterlərinizin məktublarını {mail} ünvanından oxuyur.\n\n\
         Kompüter əlavə etmək üçün DeviceMesh-i açın və Cihaz qoş düyməsinə basın. Bu \
         quraşdırmanı və şifrəni botdan silmək üçün /leave göndərin.",
        "Ваш DeviceMesh готов. Письма от ваших компьютеров он читает в {mail}.\n\n\
         Чтобы добавить компьютер, откройте DeviceMesh и нажмите Подключить устройство. Чтобы \
         удалить эту настройку и пароль из бота, отправьте /leave.",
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
        "This deletes your DeviceMesh setup on this bot: the mailbox password, your devices and \
         their keys. Your devices stop taking commands until you pair them again. Tap /leave yes \
         to go on.",
        "Bu, botdakı DeviceMesh quraşdırmanızı silir: poçt şifrəsi, cihazlarınız və onların \
         açarları. Yenidən qoşana qədər cihazlarınız əmr qəbul etməyəcək. Davam etmək üçün \
         /leave yes basın.",
        "Это удалит вашу настройку DeviceMesh в этом боте: пароль почты, ваши устройства и их \
         ключи. Устройства перестанут принимать команды, пока вы не подключите их снова. \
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

/// The IMAP server when the page names none.
pub const GMAIL_IMAP: &str = "imap.gmail.com:993";

/// The actions of a page opened by someone without a setup.
#[derive(Debug, PartialEq, Eq)]
pub enum PageCall {
    /// The page asks for its state: it shows the setup form.
    Look,
    /// The form, checked.
    Setup(Form),
    /// A form with a field that is wrong, and why.
    Bad(&'static str),
    /// Anything else: it needs a setup first.
    Other,
}

/// The setup form. The password is zeroed when the value goes away.
#[derive(Debug, PartialEq, Eq)]
pub struct Form {
    pub mail: String,
    pub password: Zeroizing<String>,
    pub imap: String,
}

/// The `op` of a page action, without reading the rest.
pub fn op(action: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(action).ok()?;
    Some(v.get("op")?.as_str()?.to_owned())
}

/// Read a page action from someone without a setup:
/// `{"v":2,"op":"setup","mail":"...","pw":"...","imap":"host:port"}`, `imap` optional.
pub fn parse(action: &str, l: Lang) -> PageCall {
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
    match w.op.as_str() {
        "devices" | "ping" if w.mail.is_none() && w.pw.is_none() && w.imap.is_none() => {
            PageCall::Look
        }
        "setup" => {
            let pw = w.pw.map(Zeroizing::new);
            let (Some(mail), Some(pw)) = (w.mail, pw) else {
                return PageCall::Bad(ts!(
                    l,
                    "enter the mail address and its app password",
                    "poçt ünvanını və onun tətbiq şifrəsini daxil edin",
                    "введите адрес почты и пароль приложения",
                ));
            };
            let Some(mail) = mail_address(&mail) else {
                return PageCall::Bad(ts!(
                    l,
                    "this is not a mail address",
                    "bu poçt ünvanı deyil",
                    "это не адрес почты",
                ));
            };
            // Google shows an app password in groups of four letters with spaces.
            let password: Zeroizing<String> =
                Zeroizing::new(pw.chars().filter(|c| !c.is_whitespace()).collect());
            let n = password.chars().count();
            if !(8..=64).contains(&n) || password.chars().any(char::is_control) {
                return PageCall::Bad(ts!(
                    l,
                    "an app password has 16 letters; paste it again",
                    "tətbiq şifrəsi 16 hərfdir; yenidən yapışdırın",
                    "в пароле приложения 16 букв; вставьте его ещё раз",
                ));
            }
            let imap = match w.imap.as_deref().map(str::trim) {
                None | Some("") => GMAIL_IMAP.to_owned(),
                Some(s) => match imap_server(s) {
                    Some(s) => s,
                    None => {
                        return PageCall::Bad(ts!(
                            l,
                            "the IMAP server must be HOST:PORT",
                            "IMAP serveri HOST:PORT şəklində olmalıdır",
                            "IMAP-сервер должен быть в виде HOST:PORT",
                        ));
                    }
                },
            };
            PageCall::Setup(Form {
                mail,
                password,
                imap,
            })
        }
        _ => PageCall::Other,
    }
}

/// A plain address, in lower case: one `@`, a dot in the domain, no spaces.
fn mail_address(s: &str) -> Option<String> {
    let s = s.trim().to_ascii_lowercase();
    let (local, domain) = s.split_once('@')?;
    let ok = (3..=254).contains(&s.len())
        && !local.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains('@')
        && s.bytes().all(|b| b.is_ascii_graphic());
    ok.then_some(s)
}

/// `host:port` with a DNS name and a port.
fn imap_server(s: &str) -> Option<String> {
    let s = s.to_ascii_lowercase();
    let (host, port) = s.rsplit_once(':')?;
    let host_ok = (1..=253).contains(&host.len())
        && host.contains('.')
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    let port_ok = port.parse::<u16>().is_ok_and(|p| p > 0);
    (host_ok && port_ok).then_some(s)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn setup(fields: &str) -> PageCall {
        parse(&format!(r#"{{"v":2,"op":"setup",{fields}}}"#), Lang::En)
    }

    #[test]
    fn the_form_is_checked_and_the_password_loses_its_spaces() {
        let PageCall::Setup(f) = setup(r#""mail":" Ana@Gmail.com ","pw":"abcd efgh ijkl mnop""#)
        else {
            panic!("not a form");
        };
        assert_eq!(f.mail, "ana@gmail.com");
        assert_eq!(f.password.as_str(), "abcdefghijklmnop");
        assert_eq!(f.imap, GMAIL_IMAP);
        let PageCall::Setup(f) =
            setup(r#""mail":"a@b.example","pw":"abcdefghij","imap":"Mail.B.Example:993""#)
        else {
            panic!("not a form");
        };
        assert_eq!(f.imap, "mail.b.example:993");
    }

    #[test]
    fn a_wrong_field_says_which() {
        for (fields, why) in [
            (
                r#""mail":"nobody","pw":"abcdefghij""#,
                "this is not a mail address",
            ),
            (
                r#""mail":"a@b","pw":"abcdefghij""#,
                "this is not a mail address",
            ),
            (
                r#""mail":"a b@c.d","pw":"abcdefghij""#,
                "this is not a mail address",
            ),
            (
                r#""mail":"a@b.c","pw":"abc""#,
                "an app password has 16 letters; paste it again",
            ),
            (
                r#""mail":"a@b.c""#,
                "enter the mail address and its app password",
            ),
            (
                r#""mail":"a@b.c","pw":"abcdefghij","imap":"localhost""#,
                "the IMAP server must be HOST:PORT",
            ),
            (
                r#""mail":"a@b.c","pw":"abcdefghij","imap":"a.b:x""#,
                "the IMAP server must be HOST:PORT",
            ),
        ] {
            assert_eq!(setup(fields), PageCall::Bad(why), "{fields}");
        }
    }

    #[test]
    fn only_a_look_and_the_form_are_open_to_someone_without_a_setup() {
        assert_eq!(parse(r#"{"v":2,"op":"devices"}"#, Lang::En), PageCall::Look);
        assert_eq!(parse(r#"{"v":2,"op":"ping"}"#, Lang::En), PageCall::Look);
        for a in [
            r#"{"v":2,"op":"pair"}"#,
            r#"{"v":2,"op":"devices","mail":"a@b.c"}"#,
            r#"{"v":1,"op":"devices"}"#,
            r#"{"v":2,"op":"setup","mail":"a@b.c","pw":"abcdefghij","x":1}"#,
            "x",
        ] {
            assert_eq!(parse(a, Lang::En), PageCall::Other, "{a}");
        }
        assert_eq!(op(r#"{"v":2,"op":"setup"}"#).as_deref(), Some("setup"));
        assert_eq!(op("x"), None);
    }
}
