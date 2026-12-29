//! `/mailoff`: the owner turns mail off for good on this bot. Devices on 1.3.0 or newer send their
//! events straight to the bot (crate::events), and agents of 1.4.0 or newer pair by QR without
//! mail (crate::join), so the bot no longer needs to read the mailbox or keep its app password.
//! The confirm hands the change to the caller, which owns the secret file and the IMAP tasks.

use crate::registry::AuthState;
use crate::{Bot, Keys};

/// How long the confirm of `/mailoff` stays valid.
pub const CONFIRM_MS: u64 = 5 * 60 * 1000;
/// The first agent whose events reach the bot without mail.
const FIRST_DIRECT_AGENT: &str = "1.3.0";

impl Bot {
    /// `/mailoff` and `/mailoff confirm`.
    pub(crate) fn mail_off_command(&mut self, arg: &str, now_ms: u64) -> String {
        let l = self.lang();
        if self.guest {
            return ts!(
                l,
                "Only the person who runs this bot can turn its mail off.",
                "Bu botun poçtunu yalnız onu işlədən şəxs söndürə bilər.",
                "Отключить почту этого бота может только тот, кто его запускает.",
            )
            .into();
        }
        if self.mail_off {
            return ts!(
                l,
                "Mail is already off: the bot does not read the mailbox and keeps no app password.",
                "Poçt artıq sönülüdür: bot poçt qutusunu oxumur və app parolu saxlamır.",
                "Почта уже отключена: бот не читает ящик и не хранит пароль приложения.",
            )
            .into();
        }
        if self.relay.is_none() || self.join_url.is_none() {
            return ts!(
                l,
                "Mail cannot be turned off here: without the bot's relay and its QR pairing page, \
                 mail is the devices' only way to report and to pair.",
                "Poçtu burada söndürmək olmaz: botun relay-i və QR qoşulma səhifəsi olmadan cihazlar \
                 yalnız poçtla xəbər verə və qoşula bilir.",
                "Здесь почту отключить нельзя: без ретранслятора бота и страницы подключения по QR \
                 устройства могут сообщать о себе и подключаться только по почте.",
            )
            .into();
        }
        if arg == "confirm" && self.mail_off_asked.is_some_and(|until| now_ms <= until) {
            self.mail_off_asked = None;
            self.mail_off_now = true;
            return ts!(
                l,
                "Turning mail off…",
                "Poçt söndürülür…",
                "Отключаю почту…"
            )
            .into();
        }
        self.mail_off_asked = Some(now_ms + CONFIRM_MS);
        self.keys = Keys::Commands(vec!["/mailoff confirm".into()]);
        let old: Vec<String> = self
            .state
            .registry
            .devices()
            .filter(|d| d.auth == AuthState::Authorized)
            .filter(|d| {
                d.agent_version
                    .as_ref()
                    .is_none_or(|v| !crate::updates::version_at_least(&v.value, FIRST_DIRECT_AGENT))
            })
            .map(|d| {
                let v = d
                    .agent_version
                    .as_ref()
                    .map_or_else(|| "?".to_owned(), |v| v.value.clone());
                format!("{} ({v})", self.name(d.device_id))
            })
            .collect();
        let warn = if old.is_empty() {
            String::new()
        } else {
            let list = old.join(", ");
            t!(
                l,
                "\n\nThese devices run an agent older than 1.3.0 and would stop reporting: {list}. \
                 Update them first.",
                "\n\nBu cihazlarda agent 1.3.0-dan köhnədir və xəbər verməyi dayandıracaq: {list}. \
                 Əvvəlcə onları yeniləyin.",
                "\n\nНа этих устройствах агент старше 1.3.0, и они перестанут сообщать о себе: \
                 {list}. Сначала обновите их.",
            )
        };
        let what = ts!(
            l,
            "Turn mail off? The bot stops reading the mailbox and deletes its app password from \
             its files. Devices then report straight to the bot, and new devices pair by QR code \
             with agent 1.4.0 or newer. To turn it back on later, run set-mail-password on the \
             bot host. Send /mailoff confirm within 5 minutes.",
            "Poçt söndürülsün? Bot poçt qutusunu oxumağı dayandırır və app parolunu öz fayllarından \
             silir. Sonra cihazlar birbaşa bota xəbər verir, yeni cihazlar isə agent 1.4.0 və ya \
             daha yenisi ilə QR kodla qoşulur. Sonra yenidən açmaq üçün bot hostunda \
             set-mail-password işlədin. 5 dəqiqə ərzində /mailoff confirm göndərin.",
            "Отключить почту? Бот перестанет читать ящик и удалит пароль приложения из своих \
             файлов. Устройства будут сообщать о себе напрямую боту, а новые устройства \
             подключатся по QR-коду с агентом 1.4.0 или новее. Чтобы включить почту снова, \
             запустите set-mail-password на хосте бота. Отправьте /mailoff confirm в течение \
             5 минут.",
        );
        format!("{what}{warn}")
    }

    /// The owner confirmed `/mailoff`: true once. The caller deletes the password from the secret
    /// file, stops the mailbox reads, sets [`Bot::mail_off`] and tells the owner.
    pub fn take_mail_off(&mut self) -> bool {
        std::mem::take(&mut self.mail_off_now)
    }

    /// The owner's note once mail is off.
    pub fn mail_off_done(&self) -> String {
        ts!(
            self.lang(),
            "Mail is off: the bot no longer reads the mailbox, and its app password is deleted \
             from the bot. You can also delete that app password in your Google account.",
            "Poçt söndürüldü: bot artıq poçt qutusunu oxumur və app parolu botdan silindi. Həmin \
             app parolunu Google hesabınızda da silə bilərsiniz.",
            "Почта отключена: бот больше не читает ящик, и пароль приложения удалён из бота. \
             Этот пароль можно удалить и в аккаунте Google.",
        )
        .into()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::chatfile::tests::{NOW, bot_with};

    fn ready() -> Bot {
        let (mut bot, _) = bot_with("linux", false);
        bot.relay = Some("https://relay.example.com/".parse().unwrap());
        bot.join_url = Some("https://bot.example.com".into());
        bot
    }

    #[test]
    fn the_confirm_turns_mail_off_once_and_only_in_time() {
        let mut bot = ready();
        let ask = bot.mail_off_command("", NOW);
        assert!(ask.contains("/mailoff confirm"), "{ask}");
        // The device of bot_with reports 1.1.14: it is named as one that would stop reporting.
        assert!(ask.contains("1.1.14"), "{ask}");
        assert_eq!(
            bot.take_keys(),
            Keys::Commands(vec!["/mailoff confirm".into()])
        );
        assert!(!bot.take_mail_off());
        // Too late: asks again.
        let late = bot.mail_off_command("confirm", NOW + CONFIRM_MS + 1);
        assert!(late.contains("/mailoff confirm"), "{late}");
        assert!(!bot.take_mail_off());
        bot.mail_off_command("confirm", NOW + CONFIRM_MS + 2);
        assert!(bot.take_mail_off());
        assert!(!bot.take_mail_off(), "once");
        bot.mail_off = true;
        assert!(bot.mail_off_command("", NOW).contains("already"));
    }

    #[test]
    fn with_mail_off_pair_shows_only_the_qr_steps() {
        let mut bot = ready();
        bot.mail_off = true;
        let text = bot.open_pairing(NOW).unwrap();
        assert!(text.contains("QR"), "{text}");
        assert!(!text.contains("dm1-") && !text.contains("dm2-"), "{text}");
        assert!(bot.pairing.is_empty(), "no code is opened");
    }

    #[test]
    fn a_guest_or_a_bot_without_relay_or_qr_page_cannot_turn_mail_off() {
        let mut bot = ready();
        bot.guest = true;
        bot.mail_off_command("", NOW);
        assert!(!bot.mail_off_command("confirm", NOW).contains('…'));
        assert!(!bot.take_mail_off());
        let mut bot = ready();
        bot.relay = None;
        assert!(bot.mail_off_command("", NOW).contains("relay"));
        let mut bot = ready();
        bot.join_url = None;
        bot.mail_off_command("", NOW);
        assert!(!bot.take_mail_off());
    }
}
