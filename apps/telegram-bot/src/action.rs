//! The owner's ready actions: `/action NAME` lists the actions in the device's own `config.toml`
//! as buttons ([`Op::ActionList`]); `/action NAME ACTION` asks once, as `/restart` does, and then
//! runs it ([`Op::RunAction`]). The Mini App has the same in its Power tab, where the page asks.
//! The bot sends a name only: the device runs only a program that its own file names.

use crate::i18n::Lang;
use crate::registry::AuthState;
use crate::{Bot, BotError, CONFIRM_TTL_MS, Keys};
use devicemesh_protocol::{
    ActionListing, ActionName, DeviceId, MAX_ACTION_OUTPUT, Op, OpResult, OpState,
};

/// The first agent that knows [`Op::ActionList`] and [`Op::RunAction`]. An older one fails to
/// parse them and closes the connection, so the bot does not send them there.
pub const ACTIONS_AGENT_VERSION: &str = crate::FEATURES_1_9_AGENT;

/// The agent's reasons that the bot puts in its own words (`apps/agent/src/action.rs`).
const UNKNOWN: &str = "no action of this name in the device's config.toml";
/// The README's section on ready actions: what they are and how to add one.
pub(crate) const GUIDE: &str = "https://github.com/tabrizgulmammadov/devicemesh#ready-actions";
const RUNNING: &str = "this action is still running";

/// Reasons for left-out entries shown in the chat, and the length of each.
const MAX_BAD_SHOWN: usize = 5;
const MAX_BAD_LEN: usize = 160;

/// The device's output for the chat: printable characters and line breaks only, its last
/// [`MAX_ACTION_OUTPUT`] characters. The agent already cut it; a changed agent is not trusted.
fn output_text(text: &str) -> String {
    let clean: String = text
        .chars()
        .filter(|c| *c != '\r')
        .map(|c| {
            let hidden = matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}');
            match c {
                '\n' => c,
                '\t' => ' ',
                _ if c.is_control() || hidden => '?',
                _ => c,
            }
        })
        .collect();
    let n = clean.chars().count();
    if n <= MAX_ACTION_OUTPUT {
        return clean;
    }
    clean.chars().skip(n - MAX_ACTION_OUTPUT).collect()
}

/// What set-user-ID programs print when the agent's Linux service (`NoNewPrivileges=yes`) starts
/// them: sudo from 1.9.9 and sudo-rs, older sudo, and pkexec. The kernel ignores their set-user-ID
/// bit there, so they cannot get root rights.
const NO_NEW_PRIVS: [&str; 3] = [
    "\"no new privileges\" flag is set",
    "effective uid is not 0",
    "pkexec must be setuid root",
];

/// Why the program could not get root rights, when its output shows it. None: not that.
fn privilege_hint(body: &str, l: Lang) -> Option<&'static str> {
    NO_NEW_PRIVS.iter().any(|m| body.contains(m)).then_some(ts!(
        l,
        "The agent's service runs with NoNewPrivileges, so sudo and other set-user-ID programs \
         cannot get root rights there. Run /usr/bin/systemctl directly and allow that one \
         command with a polkit rule. The README's Ready actions section shows how.",
        "Agent xidməti NoNewPrivileges ilə işləyir, ona görə sudo və digər set-user-ID \
         proqramları orada root hüquqları ala bilmir. /usr/bin/systemctl proqramını birbaşa \
         işə salın və yalnız bu əmrə polkit qaydası ilə icazə verin. Bunun necə edildiyi \
         README faylının Ready actions bölməsində göstərilib.",
        "Служба агента работает с NoNewPrivileges, поэтому sudo и другие программы с \
         set-user-ID не могут получить там права root. Запускайте /usr/bin/systemctl \
         напрямую и разрешите только эту команду правилом polkit. Как это сделать, показано \
         в разделе Ready actions файла README.",
    ))
}

/// The first line of an action's output or reason, and the rest.
fn head_and_body(text: &str) -> (&str, &str) {
    text.split_once('\n').unwrap_or((text, ""))
}

fn with_output(text: String, body: &str, l: Lang) -> String {
    let body = output_text(body);
    if body.trim().is_empty() {
        return text;
    }
    let label = ts!(
        l,
        "Its output (the end):",
        "Çıxışın sonu:",
        "Его вывод (конец):"
    );
    format!("{text}\n{label}\n{body}")
}

/// The chat text of a `run_action` result. None: not such a result.
pub(crate) fn describe(name: &str, r: &OpResult, l: Lang) -> Option<(&'static str, String)> {
    let Op::RunAction(action) = r.op else {
        return None;
    };
    Some(match &r.state {
        OpState::Completed { output } => {
            let (_, body) = head_and_body(output.as_deref().unwrap_or_default());
            let text = t!(
                l,
                "{name}: {action} finished with exit code 0.",
                "{name}: {action} əməliyyatı 0 çıxış kodu ilə başa çatdı.",
                "{name}: {action} завершилось с кодом выхода 0.",
            );
            ("ok", with_output(text, body, l))
        }
        OpState::Failed { reason } => {
            let (head, body) = head_and_body(reason);
            let mut words = head.split(' ');
            let text = match (words.next(), words.next(), words.next()) {
                (Some("exit"), Some(code), None) => {
                    let code = crate::text::shown(code);
                    t!(
                        l,
                        "{name}: {action} ended with exit code {code}.",
                        "{name}: {action} əməliyyatı {code} çıxış kodu ilə başa çatdı.",
                        "{name}: {action} завершилось с кодом выхода {code}.",
                    )
                }
                (Some("signal"), Some(n), None) => {
                    let n = crate::text::shown(n);
                    t!(
                        l,
                        "{name}: {action} was stopped by signal {n}.",
                        "{name}: {action} əməliyyatını {n} siqnalı dayandırdı.",
                        "{name}: {action} остановлено сигналом {n}.",
                    )
                }
                (Some("timeout"), Some(secs), None) => {
                    let secs = crate::text::shown(secs);
                    t!(
                        l,
                        "{name}: {action} ran longer than {secs} seconds, so the device stopped it.",
                        "{name}: {action} əməliyyatı {secs} saniyədən çox çəkdi. Cihaz onu dayandırdı.",
                        "{name}: {action} работало дольше {secs} секунд, поэтому устройство его остановило.",
                    )
                }
                _ if reason == UNKNOWN => {
                    return Some((
                        "failed",
                        t!(
                            l,
                            "{name} has no action named {action} in its config.toml. Send /action {name} for the list.",
                            "{name} cihazının config.toml faylında {action} adlı əməliyyat yoxdur. Siyahı üçün /action {name} göndərin.",
                            "В config.toml устройства {name} нет действия {action}. Список: /action {name}.",
                        ),
                    ));
                }
                _ if reason == RUNNING => {
                    return Some((
                        "failed",
                        t!(
                            l,
                            "{name}: {action} is still running from an earlier start. Wait for its result.",
                            "{name}: {action} əməliyyatının əvvəlki icrası hələ bitməyib. Onun nəticəsini gözləyin.",
                            "{name}: {action} ещё выполняется с прошлого запуска. Дождитесь его результата.",
                        ),
                    ));
                }
                _ => {
                    let why = crate::text::shown_text(reason);
                    return Some((
                        "failed",
                        t!(
                            l,
                            "{name}: {action} did not run: {why}",
                            "{name}: {action} icra olunmadı: {why}",
                            "{name}: {action} не выполнено: {why}",
                        ),
                    ));
                }
            };
            let text = match privilege_hint(body, l) {
                Some(hint) => format!("{text}\n{hint}"),
                None => text,
            };
            ("failed", with_output(text, body, l))
        }
        _ => return None,
    })
}

impl Bot {
    /// Why the bot does not send this device an action command now, or Ok. The agent checks the
    /// name again in its own file.
    pub(crate) fn action_gate(&self, id: DeviceId) -> Result<(), String> {
        let l = self.lang();
        let device = self.name(id);
        let Some(d) = self.state.registry.get(id) else {
            return Err(ts!(
                l,
                "This device is not in the list.",
                "Bu cihaz siyahıda yoxdur.",
                "Этого устройства нет в списке."
            )
            .into());
        };
        if d.auth != AuthState::Authorized {
            return Err(ts!(
                l,
                "Only an approved device runs ready actions.",
                "Hazır əməliyyatları yalnız təsdiqlənmiş cihaz icra edir.",
                "Готовые действия выполняет только одобренное устройство.",
            )
            .into());
        }
        if !self.agent_at_least(id, ACTIONS_AGENT_VERSION) {
            let first = ACTIONS_AGENT_VERSION;
            return Err(t!(
                l,
                "{device} needs DeviceMesh {first} or newer for ready actions. Update the device \
                 first: tap its update button, or send /update {device} X.Y.Z.",
                "Hazır əməliyyatlar üçün {device} cihazında DeviceMesh {first} və ya daha yeni \
                 versiya olmalıdır. Əvvəlcə cihazı yeniləyin: onun yeniləmə düyməsinə basın və ya \
                 /update {device} X.Y.Z göndərin.",
                "Для готовых действий на {device} нужен DeviceMesh {first} или новее. Сначала \
                 обновите устройство: нажмите его кнопку обновления или отправьте /update \
                 {device} X.Y.Z.",
            ));
        }
        Ok(())
    }

    /// Ask the device for its ready actions. None: it went out, and the list comes from
    /// [`Bot::finish_dial`]. Some: why not.
    pub(crate) fn action_list(
        &mut self,
        update_id: i64,
        chat_id: i64,
        id: DeviceId,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        if let Err(why) = self.action_gate(id) {
            return Ok(Some(why));
        }
        self.queue_dial(update_id, chat_id, Op::ActionList, id, now_ms, false)?;
        Ok(None)
    }

    /// Run an action that the owner confirmed (the chat's confirm line or the page's question).
    pub(crate) fn run_action(
        &mut self,
        update_id: i64,
        chat_id: i64,
        id: DeviceId,
        name: ActionName,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        if let Err(why) = self.action_gate(id) {
            return Ok(Some(why));
        }
        self.queue_dial(update_id, chat_id, Op::RunAction(name), id, now_ms, false)?;
        Ok(None)
    }

    /// `/action NAME`, `/action NAME ACTION` and its confirm line `/action DEVICE-ID ACTION confirm`.
    pub(crate) fn action_command(
        &mut self,
        update_id: i64,
        chat_id: i64,
        arg: &str,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        let l = self.lang();
        let arg = arg.trim();
        let (rest, confirm) = match arg.strip_suffix(" confirm") {
            Some(rest) => (rest.trim_end(), true),
            None => (arg, false),
        };
        if rest.is_empty() {
            return Ok(Some(
                ts!(
                    l,
                    "Send /action NAME: the device lists the ready actions in its own config.toml, \
                     with a button for each. /action NAME ACTION runs one after you confirm.",
                    "/action AD göndərin: cihaz öz config.toml faylındakı hazır əməliyyatları \
                     göstərəcək, hər biri üçün bir düymə olacaq. /action AD ƏMƏLİYYAT siz \
                     təsdiqlədikdən sonra birini icra edir.",
                    "Отправьте /action ИМЯ: устройство покажет готовые действия из своего \
                     config.toml, с кнопкой для каждого. /action ИМЯ ДЕЙСТВИЕ запускает одно \
                     после вашего подтверждения.",
                )
                .into(),
            ));
        }
        // The whole text names a device: its list.
        if !confirm && let Ok(id) = self.resolve("/action", rest) {
            return self.action_list(update_id, chat_id, id, now_ms);
        }
        // Otherwise the last word is the action.
        let split = rest
            .rsplit_once(char::is_whitespace)
            .and_then(|(d, a)| Some((d.trim_end(), ActionName::new(a).ok()?)));
        let Some((device, name)) = split else {
            return Ok(Some(match self.resolve("/action", rest) {
                Ok(_) => ts!(
                    l,
                    "An action name has 1 to 32 characters: a-z, 0-9 and -.",
                    "Əməliyyatın adı 1-32 simvoldan ibarətdir: a-z, 0-9 və -.",
                    "Имя действия — от 1 до 32 символов: a-z, 0-9 и -.",
                )
                .into(),
                Err(text) => text,
            }));
        };
        let id = match self.resolve("/action", device) {
            Ok(id) => id,
            Err(text) => return Ok(Some(text)),
        };
        if let Err(why) = self.action_gate(id) {
            return Ok(Some(why));
        }
        // The confirm line acts only right after the bot asked about this device and action.
        let asked = self.confirm.take();
        if confirm
            && asked.is_some_and(|(d, o, exp)| d == id && o == Op::RunAction(name) && now_ms <= exp)
        {
            return self.run_action(update_id, chat_id, id, name, now_ms);
        }
        Ok(Some(self.ask_action(id, name, now_ms)))
    }

    /// The one question before an action runs, with its confirm line as a button.
    fn ask_action(&mut self, id: DeviceId, action: ActionName, now_ms: u64) -> String {
        self.confirm = Some((id, Op::RunAction(action), now_ms + CONFIRM_TTL_MS));
        let confirm = format!("/action {id} {action} confirm");
        self.keys = Keys::Commands(vec![confirm.clone()]);
        let name = self.name(id);
        t!(
            self.lang(),
            "Run {action} on {name}?\nDevice ID: {id}\n\nThe device runs the program that its own \
             config.toml names for {action}, as the agent's account. It stops the program after \
             the time limit in that file. I send the exit code and the end of the output.\n\
             To confirm in the next 2 minutes, tap or send:\n{confirm}",
            "{name} cihazında {action} icra olunsun?\nDevice ID: {id}\n\nCihaz öz config.toml \
             faylında {action} üçün yazılmış proqramı agentin hesabı ilə işə salacaq. Həmin \
             faylda yazılmış vaxt bitəndə proqramı dayandıracaq. Çıxış kodunu və çıxışın sonunu \
             göndərəcəyəm.\nTəsdiqləmək üçün 2 dəqiqə ərzində bu əmrə toxunun və ya onu \
             göndərin:\n{confirm}",
            "Выполнить {action} на {name}?\nDevice ID: {id}\n\nУстройство запустит программу, \
             которую его собственный config.toml указывает для {action}, от имени учётной записи \
             агента. Оно остановит программу по истечении времени из этого файла. Я пришлю код \
             выхода и конец вывода.\nЧтобы подтвердить в течение 2 минут, нажмите или \
             отправьте:\n{confirm}",
        )
    }

    /// How a button names the device: its name where that finds it alone, else its Device ID.
    fn action_ref(&self, id: DeviceId) -> String {
        let name = self.name(id);
        if !name.chars().any(char::is_whitespace) && self.resolve("/action", &name) == Ok(id) {
            name
        } else {
            id.to_string()
        }
    }

    /// The text and the buttons of a device's `action_list` answer. The list stays for the page.
    pub(crate) fn action_menu(&mut self, id: DeviceId, json: &str, now_ms: u64) -> (String, Keys) {
        let l = self.lang();
        let device = self.name(id);
        let Ok(listing) = serde_json::from_str::<ActionListing>(json) else {
            return (
                t!(
                    l,
                    "{device} sent a list of actions that this bot does not read.",
                    "{device} bu botun oxuya bilmədiyi əməliyyat siyahısı göndərdi.",
                    "{device} прислало список действий, который бот не может прочитать.",
                ),
                Keys::App,
            );
        };
        self.action_lists
            .insert(id, (listing.names.clone(), now_ms));
        let mut text = if listing.names.is_empty() {
            let guide = GUIDE;
            t!(
                l,
                "{device} has no ready actions. Someone at the device adds them to the [actions] \
                 table of its config.toml; the README shows how.\nGuide: {guide}",
                "{device} cihazında hazır əməliyyat yoxdur. Onları cihazın yanındakı şəxs \
                 config.toml faylının [actions] bölməsinə əlavə edir. Necə ediləcəyi README-də \
                 göstərilib.\nTəlimat: {guide}",
                "На {device} нет готовых действий. Их добавляет человек у устройства в таблицу \
                 [actions] файла config.toml; как — показано в README.\nРуководство: {guide}",
            )
        } else {
            t!(
                l,
                "{device}: ready actions from its config.toml. Tap one; I ask before it runs.",
                "{device}: config.toml faylındakı hazır əməliyyatlar. Birinə toxunun; icra \
                 etməzdən əvvəl soruşacağam.",
                "{device}: готовые действия из его config.toml. Нажмите на одно; я спрошу перед \
                 запуском.",
            )
        };
        if !listing.bad.is_empty() {
            text.push_str(ts!(
                l,
                "\nLeft out, because these entries of config.toml are not valid:",
                "\nconfig.toml faylındakı bu yazılar düzgün olmadığı üçün göstərilmir:",
                "\nПропущены неверные записи config.toml:",
            ));
            for b in listing.bad.iter().take(MAX_BAD_SHOWN) {
                let b: String = crate::text::shown_text(b)
                    .replace('\n', " ")
                    .chars()
                    .take(MAX_BAD_LEN)
                    .collect();
                text.push_str(&format!("\n- {b}"));
            }
        }
        if listing.names.is_empty() {
            return (text, Keys::App);
        }
        let device_ref = self.action_ref(id);
        let keys = listing
            .names
            .iter()
            .map(|n| format!("/action {device_ref} {n}"))
            .collect();
        (text, Keys::Commands(keys))
    }

    /// The page's action buttons: the names of the device's last listing, if one came.
    pub(crate) fn page_actions(&self, id: DeviceId) -> Option<serde_json::Value> {
        let (names, _) = self.action_lists.get(&id)?;
        Some(names.iter().map(|n| n.as_str()).collect())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::chatfile::tests::{NOW, bot_with, text};
    use devicemesh_protocol::CommandId;

    fn old_agent() -> (Bot, DeviceId) {
        let (mut bot, id) = bot_with("linux", true);
        bot.take_dials();
        (bot, id)
    }

    fn new_agent(bot: &mut Bot, id: DeviceId) {
        bot.state
            .registry
            .accept_hello(id, u64::MAX - 900, ACTIONS_AGENT_VERSION);
    }

    fn reply(bot: &mut Bot, n: i64, msg: &str) -> Option<String> {
        bot.handle(&text(n, msg), NOW + 10).unwrap().map(|r| r.1)
    }

    fn result(op: Op, state: OpState) -> OpResult {
        OpResult {
            command_id: CommandId::new(),
            device_id: DeviceId::new(),
            op,
            seq: 1,
            state,
            at: NOW,
            run_id: None,
            output_cut: None,
        }
    }

    fn web() -> ActionName {
        ActionName::new("restart-web").unwrap()
    }

    #[test]
    fn an_older_agent_is_told_to_update_and_gets_no_command() {
        let (mut bot, _) = old_agent();
        let r = reply(&mut bot, 20, "/action Mac").unwrap();
        assert!(
            r.contains("1.9.0") && r.contains("Update the device first"),
            "{r}"
        );
        let r = reply(&mut bot, 21, "/action Mac restart-web").unwrap();
        assert!(r.contains("1.9.0"), "{r}");
        assert!(
            bot.take_dials().is_empty(),
            "an old agent would drop the connection"
        );
        bot.set_lang(Lang::Az, true).unwrap();
        let r = reply(&mut bot, 22, "/action Mac").unwrap();
        assert!(r.contains("Əvvəlcə cihazı yeniləyin"), "{r}");
        bot.set_lang(Lang::Ru, true).unwrap();
        let r = reply(&mut bot, 23, "/action Mac").unwrap();
        assert!(r.contains("Сначала обновите устройство"), "{r}");
    }

    #[test]
    fn the_list_comes_as_buttons_that_ask_before_the_run() {
        let (mut bot, id) = old_agent();
        new_agent(&mut bot, id);
        // The list.
        assert_eq!(reply(&mut bot, 20, "/action Mac"), None);
        let dials = bot.take_dials();
        assert_eq!(
            (dials[0].op, dials[0].target.device_id),
            (Op::ActionList, id)
        );
        let (text, keys) = bot.action_menu(
            id,
            r#"{"names":["restart-web","clear-cache"],"bad":["Bad: the name must be 1 to 32 characters"]}"#,
            NOW,
        );
        assert!(text.contains("Tap one; I ask before it runs."), "{text}");
        assert!(text.contains("- Bad: the name"), "{text}");
        assert_eq!(
            keys,
            Keys::Commands(vec![
                "/action Mac restart-web".into(),
                "/action Mac clear-cache".into()
            ])
        );
        assert_eq!(
            bot.page_actions(id),
            Some(serde_json::json!(["restart-web", "clear-cache"]))
        );

        // A button press asks once and gets no command yet.
        let q = reply(&mut bot, 21, "/action Mac restart-web").unwrap();
        assert!(
            q.contains("Run restart-web on Mac?") && q.contains("exit code"),
            "{q}"
        );
        let confirm = format!("/action {id} restart-web confirm");
        assert!(q.contains(&confirm), "{q}");
        assert_eq!(bot.take_keys(), Keys::Commands(vec![confirm.clone()]));
        assert!(bot.take_dials().is_empty());
        // The confirm line runs it once; a second press only asks again.
        assert_eq!(reply(&mut bot, 22, &confirm), None);
        let dials = bot.take_dials();
        assert_eq!(dials.len(), 1);
        assert_eq!(dials[0].op, Op::RunAction(web()));
        let again = reply(&mut bot, 23, &confirm).unwrap();
        assert!(again.contains("Run restart-web on Mac?"), "{again}");
        assert!(bot.take_dials().is_empty());
    }

    #[test]
    fn a_confirm_for_another_action_or_too_late_does_not_run() {
        let (mut bot, id) = old_agent();
        new_agent(&mut bot, id);
        reply(&mut bot, 20, "/action Mac restart-web").unwrap();
        // Another name than the question's.
        let r = reply(&mut bot, 21, &format!("/action {id} clear-cache confirm")).unwrap();
        assert!(r.contains("Run clear-cache on Mac?"), "{r}");
        assert!(bot.take_dials().is_empty());
        // Too late.
        bot.handle(&text(22, "/action Mac restart-web"), NOW)
            .unwrap();
        let late = bot
            .handle(
                &text(23, &format!("/action {id} restart-web confirm")),
                NOW + CONFIRM_TTL_MS + 1,
            )
            .unwrap()
            .unwrap()
            .1;
        assert!(late.contains("Run restart-web"), "{late}");
        assert!(bot.take_dials().is_empty());
    }

    #[test]
    fn bad_names_and_devices_get_a_reason() {
        let (mut bot, id) = old_agent();
        new_agent(&mut bot, id);
        let r = reply(&mut bot, 20, "/action").unwrap();
        assert!(r.contains("/action NAME"), "{r}");
        let r = reply(&mut bot, 21, "/action Nobody").unwrap();
        assert!(r.contains("No approved device"), "{r}");
        let r = reply(&mut bot, 22, "/action Mac Restart_Web").unwrap();
        assert!(r.contains("No approved device"), "{r}");
        let r = reply(&mut bot, 23, "/action Nobody restart-web").unwrap();
        assert!(r.contains("No approved device"), "{r}");
        assert!(bot.take_dials().is_empty());
        let (text, keys) = bot.action_menu(id, r#"{"names":[]}"#, NOW);
        assert!(text.contains("has no ready actions"), "{text}");
        assert!(
            text.ends_with(
                "\nGuide: https://github.com/tabrizgulmammadov/devicemesh#ready-actions"
            ),
            "{text}"
        );
        assert_eq!(keys, Keys::App);
        bot.set_lang(Lang::Az, true).unwrap();
        let (text, _) = bot.action_menu(id, r#"{"names":[]}"#, NOW);
        assert!(text.ends_with(&format!("\nTəlimat: {GUIDE}")), "{text}");
        bot.set_lang(Lang::Ru, true).unwrap();
        let (text, _) = bot.action_menu(id, r#"{"names":[]}"#, NOW);
        assert!(text.ends_with(&format!("\nРуководство: {GUIDE}")), "{text}");
        bot.set_lang(Lang::En, true).unwrap();
        let (text, _) = bot.action_menu(id, "not json", NOW);
        assert!(text.contains("does not read"), "{text}");
    }

    #[test]
    fn results_say_what_happened_in_each_language() {
        let ok = result(
            Op::RunAction(web()),
            OpState::Completed {
                output: Some("exit 0\nreloaded".into()),
            },
        );
        let (o, t) = describe("Mac", &ok, Lang::En).unwrap();
        assert_eq!(o, "ok");
        assert_eq!(
            t,
            "Mac: restart-web finished with exit code 0.\nIts output (the end):\nreloaded"
        );
        let quiet = result(
            Op::RunAction(web()),
            OpState::Completed {
                output: Some("exit 0".into()),
            },
        );
        assert_eq!(
            describe("Mac", &quiet, Lang::En).unwrap().1,
            "Mac: restart-web finished with exit code 0."
        );
        let failed = |reason: &str| {
            result(
                Op::RunAction(web()),
                OpState::Failed {
                    reason: reason.into(),
                },
            )
        };
        let (o, t) = describe("Mac", &failed("exit 3\nno such unit\tx"), Lang::En).unwrap();
        assert_eq!(o, "failed");
        assert!(
            t.starts_with("Mac: restart-web ended with exit code 3.")
                && t.ends_with("no such unit x"),
            "{t}"
        );
        // sudo under the Linux unit's NoNewPrivileges: the answer says why and what to do.
        let sudo = "exit 1\nsudo: The \"no new privileges\" flag is set, which prevents sudo \
                    from running as root.";
        for l in [Lang::En, Lang::Az, Lang::Ru] {
            let t = describe("Pi", &failed(sudo), l).unwrap().1;
            assert!(
                t.contains("NoNewPrivileges") && t.contains("polkit") && t.ends_with("as root."),
                "{t}"
            );
        }
        let old_sudo = "exit 1\nsudo: effective uid is not 0, is /usr/bin/sudo on a file system \
                        with the 'nosuid' option set or an NFS file system without root privileges?";
        let t = describe("Pi", &failed(old_sudo), Lang::En).unwrap().1;
        assert!(t.contains("NoNewPrivileges"), "{t}");
        let t = describe("Mac", &failed("exit 3\nno such unit"), Lang::En)
            .unwrap()
            .1;
        assert!(!t.contains("NoNewPrivileges"), "{t}");
        let t = describe("Mac", &failed("timeout 60\nwaiting"), Lang::Az)
            .unwrap()
            .1;
        assert!(
            t.contains("60 saniyədən çox çəkdi") && t.contains("Çıxışın sonu:"),
            "{t}"
        );
        let t = describe("Mac", &failed("signal 9"), Lang::Ru).unwrap().1;
        assert!(t.contains("остановлено сигналом 9"), "{t}");
        let t = describe("Mac", &failed(UNKNOWN), Lang::En).unwrap().1;
        assert!(t.contains("has no action named restart-web"), "{t}");
        let t = describe("Mac", &failed(RUNNING), Lang::Az).unwrap().1;
        assert!(t.contains("əvvəlki icrası hələ bitməyib"), "{t}");
        let t = describe(
            "Mac",
            &failed("the program did not start: denied"),
            Lang::En,
        )
        .unwrap()
        .1;
        assert!(t.contains("did not run: the program did not start"), "{t}");
        assert!(
            describe(
                "Mac",
                &result(Op::Status, OpState::Completed { output: None }),
                Lang::En
            )
            .is_none()
        );
        // A long output keeps its end.
        let long = format!("exit 0\n{}END", "z".repeat(5000));
        let t = describe(
            "Mac",
            &result(
                Op::RunAction(web()),
                OpState::Completed { output: Some(long) },
            ),
            Lang::En,
        )
        .unwrap()
        .1;
        assert!(
            t.ends_with("END") && t.chars().count() < 3700,
            "{}",
            t.len()
        );
    }

    #[test]
    fn the_page_runs_an_action_it_confirmed_and_lists_them() {
        let (mut bot, id) = old_agent();
        new_agent(&mut bot, id);
        let list = format!(r#"{{"v":2,"op":"actions","dev":"{id}"}}"#);
        assert_eq!(
            crate::AppAction::parse(&list),
            Some(crate::AppAction::Actions(id))
        );
        assert_eq!(bot.app_action(30, 111, &list, NOW).unwrap(), None);
        assert_eq!(bot.take_dials()[0].op, Op::ActionList);
        let run = format!(r#"{{"v":2,"op":"runaction","dev":"{id}","act":"restart-web"}}"#);
        assert_eq!(
            crate::AppAction::parse(&run),
            Some(crate::AppAction::RunAction(id, web()))
        );
        assert_eq!(bot.app_action(31, 111, &run, NOW).unwrap(), None);
        assert_eq!(bot.take_dials()[0].op, Op::RunAction(web()));
        // A bad name, a name with another action, or no name: not an action.
        for bad in [
            format!(r#"{{"v":2,"op":"runaction","dev":"{id}","act":"../x"}}"#),
            format!(r#"{{"v":2,"op":"runaction","dev":"{id}"}}"#),
            format!(r#"{{"v":2,"op":"status","dev":"{id}","act":"restart-web"}}"#),
        ] {
            assert_eq!(crate::AppAction::parse(&bad), None, "{bad}");
        }
        // The page's buttons come from the last listing.
        assert!(bot.app_snapshot(NOW)["d"][0].get("ac").is_none());
        bot.action_menu(id, r#"{"names":["restart-web"]}"#, NOW);
        assert_eq!(
            bot.app_snapshot(NOW)["d"][0]["ac"],
            serde_json::json!(["restart-web"])
        );
    }
}
