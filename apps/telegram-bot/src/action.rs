//! The owner's ready actions: `/action NAME` lists the actions in the device's own `config.toml`
//! as buttons ([`Op::ActionList`]); `/action NAME ACTION` asks once, as `/restart` does, and then
//! runs it ([`Op::RunAction`]). The Mini App has the same in its Power tab, where the page asks.
//! The bot sends a name, and for an agent from 1.11.0 values for the parameters that the entry
//! declares (`key=value` words): the device runs only a program that its own file names, and it
//! alone checks each value against its own rules. `/action NAME ACTION --output RUN_ID` gets the
//! whole output of a run ([`Op::ActionOutput`]); `/action NAME --history` shows the last runs.

use crate::i18n::Lang;
use crate::journal::Record;
use crate::registry::AuthState;
use crate::{Bot, BotError, CONFIRM_TTL_MS, Keys};
use devicemesh_protocol::{
    ActionInfo, ActionListing, ActionName, ActionValue, CommandId, DeviceId, MAX_ACTION_OUTPUT,
    MAX_DESCRIPTION, Op, OpResult, OpState, ParamKind, resolve_values, valid_param_key,
    values_within_limits,
};
use serde::{Deserialize, Serialize};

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
    if let Some(said) = describe_output(name, r, l) {
        return Some(said);
    }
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

/// The chat text of an `action_output` result. None: not such a result.
fn describe_output(name: &str, r: &OpResult, l: Lang) -> Option<(&'static str, String)> {
    let Op::ActionOutput(action, _) = r.op else {
        return None;
    };
    Some(match &r.state {
        OpState::Completed { .. } => (
            "ok",
            t!(
                l,
                "{name}: the whole output of {action}.",
                "{name}: {action} əməliyyatının tam çıxışı.",
                "{name}: полный вывод {action}.",
            ),
        ),
        OpState::Failed { reason } if reason == GONE => (
            "failed",
            t!(
                l,
                "{name} no longer keeps the whole output of this run of {action}. It keeps only \
                 the last run of each action, for 30 minutes. Run the action again.",
                "{name} cihazı {action} əməliyyatının bu icrasının tam çıxışını artıq saxlamır. \
                 Cihaz hər əməliyyatın yalnız son icrasını 30 dəqiqə saxlayır. Əməliyyatı yenidən \
                 icra edin.",
                "{name} больше не хранит полный вывод этого запуска {action}. Оно хранит только \
                 последний запуск каждого действия, 30 минут. Запустите действие снова.",
            ),
        ),
        OpState::Failed { reason } => {
            let why = crate::text::shown_text(reason);
            (
                "failed",
                t!(
                    l,
                    "The whole output of {action} did not come from {name}: {why}",
                    "{action} əməliyyatının tam çıxışı {name} cihazından gəlmədi: {why}",
                    "Полный вывод {action} не пришёл с {name}: {why}",
                ),
            )
        }
        _ => return None,
    })
}

/// The first agent that takes values, lists descriptions and `confirm`, and keeps the whole
/// output of a run ([`Op::ActionOutput`]).
pub const VALUES_AGENT_VERSION: &str = crate::FEATURES_1_11_AGENT;
/// The agent's reason when the kept output of a run is gone.
const GONE: &str = "this output is gone; run the action again";
/// A listing of an agent from 1.11.0 is used for this long; after it the bot asks again.
pub(crate) const LISTING_FRESH_MS: u64 = 10 * 60 * 1000;
/// An `/action` line that waits for a listing waits this long.
const PENDING_TTL_MS: u64 = 2 * 60 * 1000;
/// Runs in the history of one device.
pub const HISTORY_RUNS: usize = 20;
/// A reply keyboard with a button per choice: at most this many.
const MAX_CHOICE_BUTTONS: usize = 8;
/// A run ID is the run's start time; outside these years the bot names the file by its own time.
const RUN_ID_FROM: u64 = 1_577_836_800_000;
const RUN_ID_TO: u64 = 4_102_444_800_000;

/// One run of a ready action in a device's history, as the bot saw it. No output and no person.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ActionRun {
    /// The action.
    pub a: ActionName,
    /// When the bot sent it, unix ms.
    pub t: u64,
    /// From the send to the result, ms.
    pub d: u64,
    /// `exit N`, `signal N`, `stopped at time limit`, `failed: …`, `refused: …` or
    /// `result unknown`.
    pub o: String,
    /// The values in short: choices and numbers as sent, a text as `key=(text)`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub v: String,
}

/// The outcome of a run for its history (the bot's own words, not the output).
pub(crate) fn outcome(result: &Result<OpResult, String>) -> String {
    let Ok(r) = result else {
        return "result unknown".into();
    };
    match &r.state {
        OpState::Completed { .. } => "exit 0".into(),
        OpState::Failed { reason } => {
            let (head, _) = head_and_body(reason);
            let mut words = head.split(' ');
            let number = |w: &str| w.parse::<i64>().is_ok();
            match (words.next(), words.next(), words.next()) {
                (Some("exit"), Some(code), None) if number(code) => format!("exit {code}"),
                (Some("signal"), Some(n), None) if number(n) => format!("signal {n}"),
                (Some("timeout"), Some(n), None) if number(n) => "stopped at time limit".into(),
                _ => {
                    let line: String = crate::text::shown_text(head).chars().take(100).collect();
                    format!("failed: {line}")
                }
            }
        }
        OpState::Rejected { reason } => {
            let why = serde_json::to_value(reason)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default();
            format!("refused: {why}")
        }
        _ => "result unknown".into(),
    }
}

/// The outcome of a history entry in the owner's language.
fn outcome_text(o: &str, l: Lang) -> String {
    let o = crate::text::shown_text(o);
    if o == "stopped at time limit" {
        return ts!(
            l,
            "stopped at the time limit",
            "vaxt həddində dayandırıldı",
            "остановлено по лимиту времени"
        )
        .into();
    }
    if o == "result unknown" {
        return ts!(
            l,
            "result unknown",
            "nəticə bilinmir",
            "результат неизвестен"
        )
        .into();
    }
    if let Some(why) = o.strip_prefix("failed: ") {
        return t!(l, "failed: {why}", "alınmadı: {why}", "не удалось: {why}");
    }
    if let Some(why) = o.strip_prefix("refused: ") {
        return t!(
            l,
            "refused: {why}",
            "rədd edildi: {why}",
            "отклонено: {why}"
        );
    }
    if let Some(code) = o.strip_prefix("exit ") {
        return t!(
            l,
            "exit code {code}",
            "çıxış kodu {code}",
            "код выхода {code}"
        );
    }
    if let Some(n) = o.strip_prefix("signal ") {
        return t!(l, "signal {n}", "{n} siqnalı", "сигнал {n}");
    }
    o
}

/// `1.2 s`, `2 min 5 s`.
fn duration_text(ms: u64) -> String {
    if ms < 100_000 {
        format!("{}.{} s", ms / 1000, (ms % 1000) / 100)
    } else {
        format!("{} min {} s", ms / 60_000, (ms % 60_000) / 1000)
    }
}

/// Year, month, day, hour, minute and second of `ms` in the zone `tz` (minutes east of UTC).
fn local_time(ms: u64, tz: i16) -> (i64, u32, u32, u32, u32, u32) {
    let secs = (ms / 1000) as i64 + i64::from(tz) * 60;
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's days_from_civil, backwards.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    let rest = rest as u32;
    (year, month, day, rest / 3600, rest / 60 % 60, rest % 60)
}

/// `01.01 14:05:10` in the zone `tz`.
fn clock_text(ms: u64, tz: i16) -> String {
    let (_, mo, d, h, mi, s) = local_time(ms, tz);
    format!("{d:02}.{mo:02} {h:02}:{mi:02}:{s:02}")
}

/// The name of the file with the whole output: `ACTION-YYYYMMDD-HHMMSS.txt`, the run's start in
/// the owner's zone. A run ID outside 2020 to 2100 is not a time: then the bot's own.
pub(crate) fn output_file_name(action: ActionName, run_id: u64, now_ms: u64, tz: i16) -> String {
    let at = if (RUN_ID_FROM..RUN_ID_TO).contains(&run_id) {
        run_id
    } else {
        now_ms
    };
    let (y, mo, d, h, mi, s) = local_time(at, tz);
    format!("{action}-{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}.txt")
}

/// One word of an `/action` line: as typed, and the value if it is `key=value`.
#[derive(Debug, PartialEq, Eq)]
struct Word {
    text: String,
    value: Option<ActionValue>,
}

/// The `=` of a word that starts with a parameter key.
fn key_end(word: &str) -> Option<usize> {
    let i = word.find('=')?;
    valid_param_key(&word[..i]).then_some(i)
}

/// The words of an `/action` line, split at spaces. `key="…"` holds spaces, with `\"` and `\\`
/// as its only escapes. None: a broken quote, or a `"` in a bare value.
fn words(line: &str) -> Option<Vec<Word>> {
    let mut out = Vec::new();
    let mut chars = line.chars().peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        if chars.peek().is_none() {
            return Some(out);
        }
        let mut text = String::new();
        let mut quoted = None;
        while let Some(c) = chars.next_if(|c| !c.is_whitespace()) {
            if c == '"' && key_end(&text).is_some_and(|i| i + 1 == text.len()) {
                let mut v = String::new();
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.next()? {
                            c @ ('"' | '\\') => v.push(c),
                            _ => return None,
                        },
                        c => v.push(c),
                    }
                }
                if chars.peek().is_some_and(|c| !c.is_whitespace()) {
                    return None;
                }
                quoted = Some(v);
                break;
            }
            text.push(c);
        }
        let value = match key_end(&text) {
            Some(i) => {
                let value = match quoted {
                    Some(q) => q,
                    None if text[i + 1..].contains('"') => return None,
                    None => text[i + 1..].to_owned(),
                };
                Some(ActionValue::new(&text[..i], value))
            }
            None => None,
        };
        out.push(Word { text, value });
    }
}

/// An `/action` line with an action: `DEVICE ACTION [key=value …] [confirm]` or
/// `DEVICE ACTION --output RUN_ID`.
#[derive(Debug, PartialEq, Eq)]
struct ActionLine {
    device: String,
    action: String,
    values: Vec<ActionValue>,
    confirm: bool,
    output: Option<u64>,
}

/// Why a line is not an [`ActionLine`].
#[derive(Debug, PartialEq, Eq)]
enum LineError {
    /// A broken quote, an unknown `--` word or values with `--output`.
    Malformed,
    /// No action word, or no device before it.
    NoAction,
}

/// Read an `/action` line: drop a last `confirm`, take `--output RUN_ID` right after the action,
/// take the `key=value` words at the end; the last other word is the action, the rest the device.
fn parse_line(arg: &str) -> Result<ActionLine, LineError> {
    let mut words = words(arg).ok_or(LineError::Malformed)?;
    let confirm = words
        .last()
        .is_some_and(|w| w.value.is_none() && w.text == "confirm");
    if confirm {
        words.pop();
    }
    let mut output = None;
    if words.len() >= 2 && words[words.len() - 2].text == "--output" {
        let id = words.pop().map(|w| w.text).unwrap_or_default();
        words.pop();
        if id.is_empty() || id.len() > 20 || !id.bytes().all(|b| b.is_ascii_digit()) {
            return Err(LineError::Malformed);
        }
        output = Some(id.parse::<u64>().map_err(|_| LineError::Malformed)?);
    }
    let mut values = Vec::new();
    while let Some(v) = words.last().and_then(|w| w.value.clone()) {
        words.pop();
        values.insert(0, v);
    }
    let action = words.pop().ok_or(LineError::NoAction)?.text;
    // A word that starts with `--` is an option; an action name never does (agents from 1.11).
    if action.starts_with("--") || (output.is_some() && (confirm || !values.is_empty())) {
        return Err(LineError::Malformed);
    }
    if words.is_empty() {
        return Err(LineError::NoAction);
    }
    let device = words
        .iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    Ok(ActionLine {
        device,
        action,
        values,
        confirm,
        output,
    })
}

/// A value as a word of a line: in double quotes when it holds a space, a quote or a backslash.
pub(crate) fn quote(value: &str) -> String {
    if value.is_empty() || value.contains(['"', '\\']) || value.chars().any(char::is_whitespace) {
        format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        value.to_owned()
    }
}

/// ` key=value key2="a b"`: the values as words of a line.
fn value_words(values: &[ActionValue]) -> String {
    values
        .iter()
        .map(|v| format!(" {}={}", v.key, quote(&v.value)))
        .collect()
}

/// A choice that the chat and the page may offer as it is: no character that [`shown_text`]
/// would change, so what the owner sees is what goes to the device.
///
/// [`shown_text`]: crate::text::shown_text
pub(crate) fn offered_choice(v: &str) -> bool {
    !v.contains('\n') && crate::text::shown_text(v) == v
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

    /// Why values (or the whole output of a run) do not go to this device: an agent before
    /// 1.11.0 would ignore the values and run the entry as written.
    fn values_gate(&self, id: DeviceId) -> Result<(), String> {
        if self.agent_at_least(id, VALUES_AGENT_VERSION) {
            return Ok(());
        }
        let (device, first) = (self.name(id), VALUES_AGENT_VERSION);
        Err(t!(
            self.lang(),
            "{device} needs DeviceMesh {first} or newer for values and the whole output of ready \
             actions. Update the device first: tap its update button, or send /update {device} \
             X.Y.Z.",
            "Hazır əməliyyatların dəyərləri və tam çıxışı üçün {device} cihazında DeviceMesh \
             {first} və ya daha yeni versiya olmalıdır. Əvvəlcə cihazı yeniləyin: onun yeniləmə \
             düyməsinə basın və ya /update {device} X.Y.Z göndərin.",
            "Для значений и полного вывода готовых действий на {device} нужен DeviceMesh {first} \
             или новее. Сначала обновите устройство: нажмите его кнопку обновления или отправьте \
             /update {device} X.Y.Z.",
        ))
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

    /// Run an action that the owner confirmed (the chat's confirm line, the page's question, or
    /// an action with `confirm = false`), with the values for its parameters.
    pub(crate) fn run_action(
        &mut self,
        update_id: i64,
        chat_id: i64,
        id: DeviceId,
        name: ActionName,
        values: Vec<ActionValue>,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        if let Err(why) = self.action_gate(id) {
            return Ok(Some(why));
        }
        if !values.is_empty()
            && let Err(why) = self.values_gate(id)
        {
            return Ok(Some(why));
        }
        if !values_within_limits(&values) {
            return Ok(Some(self.values_limits_text()));
        }
        let summary = self.values_summary(id, name, &values);
        let command_id = self.queue_dial_with(
            update_id,
            chat_id,
            Op::RunAction(name),
            id,
            now_ms,
            false,
            values,
        )?;
        self.action_runs
            .insert(command_id, (id, name, now_ms, summary));
        Ok(None)
    }

    /// The page's run: the values checked against the last listing where the bot has one (the
    /// agent checks them again), the defaults filled in.
    pub(crate) fn run_action_from_page(
        &mut self,
        update_id: i64,
        chat_id: i64,
        id: DeviceId,
        name: ActionName,
        values: Vec<ActionValue>,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        let known = self
            .action_lists
            .get(&id)
            .and_then(|(infos, _)| infos.iter().find(|a| a.name == name))
            .filter(|a| !a.params.is_empty())
            .cloned();
        let values = match known {
            Some(info) if self.agent_at_least(id, VALUES_AGENT_VERSION) => {
                match resolve_values(&info.params, &values) {
                    Ok(v) => v.into_iter().map(|(k, v)| ActionValue::new(k, v)).collect(),
                    Err(why) => return Ok(Some(self.refused_text(id, name, &why))),
                }
            }
            _ => values,
        };
        self.run_action(update_id, chat_id, id, name, values, now_ms)
    }

    fn values_limits_text(&self) -> String {
        ts!(
            self.lang(),
            "At most 5 values, each name up to 32 bytes and each value up to 200 bytes.",
            "Ən çoxu 5 dəyər ola bilər. Hər adın uzunluğu 32 baytdan, hər dəyərin uzunluğu 200 \
             baytdan çox olmamalıdır.",
            "Не больше 5 значений: имя до 32 байт, значение до 200 байт.",
        )
        .into()
    }

    /// The values in short for the history: a text parameter's value stays out.
    fn values_summary(&self, id: DeviceId, name: ActionName, values: &[ActionValue]) -> String {
        let info = self
            .action_lists
            .get(&id)
            .and_then(|(infos, _)| infos.iter().find(|a| a.name == name));
        values
            .iter()
            .map(|v| {
                let shown = info
                    .and_then(|a| a.params.iter().find(|p| p.key == v.key))
                    .is_some_and(|p| !matches!(p.kind, ParamKind::Text { .. }));
                if shown {
                    format!("{}={}", v.key, quote(&v.value))
                } else {
                    format!("{}=(text)", v.key)
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// `/action NAME`, `/action NAME --history`, `/action NAME ACTION [key=value …]`, its confirm
    /// line `/action DEVICE-ID ACTION [key=value …] confirm`, and
    /// `/action NAME ACTION --output RUN_ID`.
    pub(crate) fn action_command(
        &mut self,
        update_id: i64,
        chat_id: i64,
        arg: &str,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        let l = self.lang();
        let arg = arg.trim();
        if arg.is_empty() {
            return Ok(Some(
                ts!(
                    l,
                    "Send /action NAME: the device lists the ready actions in its own config.toml, \
                     with a button for each. /action NAME ACTION runs one after you confirm. \
                     /action NAME --history shows the last runs.",
                    "/action AD göndərin: cihaz öz config.toml faylındakı hazır əməliyyatları \
                     göstərəcək, hər biri üçün bir düymə olacaq. /action AD ƏMƏLİYYAT siz \
                     təsdiqlədikdən sonra birini icra edir. /action AD --history son icraları \
                     göstərir.",
                    "Отправьте /action ИМЯ: устройство покажет готовые действия из своего \
                     config.toml, с кнопкой для каждого. /action ИМЯ ДЕЙСТВИЕ запускает одно \
                     после вашего подтверждения. /action ИМЯ --history показывает последние \
                     запуски.",
                )
                .into(),
            ));
        }
        // The whole text names a device: its list.
        if let Ok(id) = self.resolve("/action", arg) {
            return self.action_list(update_id, chat_id, id, now_ms);
        }
        // `DEVICE --history`: the runs that the bot saw.
        if let Some(rest) = arg.strip_suffix("--history")
            && rest.ends_with(char::is_whitespace)
            && let Ok(id) = self.resolve("/action", rest.trim_end())
        {
            return Ok(Some(self.action_history_text(id)));
        }
        let line = match parse_line(arg) {
            Ok(line) => line,
            Err(LineError::Malformed) => return Ok(Some(self.action_usage(arg))),
            Err(LineError::NoAction) => {
                return Ok(Some(match self.resolve("/action", arg) {
                    Ok(_) => self.action_usage(arg),
                    Err(text) => text,
                }));
            }
        };
        let Ok(name) = ActionName::new(&line.action) else {
            return Ok(Some(match self.resolve("/action", arg) {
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
        let id = match self.resolve("/action", &line.device) {
            Ok(id) => id,
            Err(text) => return Ok(Some(text)),
        };
        if let Err(why) = self.action_gate(id) {
            return Ok(Some(why));
        }
        if let Some(run_id) = line.output {
            if let Err(why) = self.values_gate(id) {
                return Ok(Some(why));
            }
            self.queue_dial(
                update_id,
                chat_id,
                Op::ActionOutput(name, run_id),
                id,
                now_ms,
                false,
            )?;
            return Ok(None);
        }
        if !values_within_limits(&line.values) {
            return Ok(Some(self.values_limits_text()));
        }
        if !line.values.is_empty()
            && let Err(why) = self.values_gate(id)
        {
            return Ok(Some(why));
        }
        // The confirm line acts only right after the bot asked about this device, action and
        // these values.
        let asked = self.confirm.take();
        if line.confirm
            && let Some((d, o, values, exp)) = asked
            && d == id
            && o == Op::RunAction(name)
            && values == line.values
            && now_ms <= exp
        {
            return self.run_action(update_id, chat_id, id, name, values, now_ms);
        }
        self.action_request(update_id, chat_id, id, name, line.values, now_ms)
    }

    /// A run that the owner asked for and has not confirmed: with a fresh listing of an agent
    /// from 1.11.0 ask for values, ask once or run at once; an older agent asks once, as before.
    fn action_request(
        &mut self,
        update_id: i64,
        chat_id: i64,
        id: DeviceId,
        name: ActionName,
        values: Vec<ActionValue>,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        if !self.agent_at_least(id, VALUES_AGENT_VERSION) {
            return Ok(Some(self.ask_action(id, name, &[], None, now_ms)));
        }
        let fresh = self
            .action_lists
            .get(&id)
            .filter(|(_, at)| now_ms.saturating_sub(*at) <= LISTING_FRESH_MS)
            .map(|(infos, _)| infos.clone());
        let Some(infos) = fresh else {
            // The listing first; the line goes on when it comes ([`Bot::action_listed`]).
            self.action_pending.insert(id, (name, values, now_ms));
            self.queue_dial(update_id, chat_id, Op::ActionList, id, now_ms, false)?;
            return Ok(None);
        };
        self.action_continue(update_id, chat_id, id, name, values, &infos, now_ms)
    }

    /// [`Bot::action_request`] with the device's listing.
    #[allow(clippy::too_many_arguments)]
    fn action_continue(
        &mut self,
        update_id: i64,
        chat_id: i64,
        id: DeviceId,
        name: ActionName,
        values: Vec<ActionValue>,
        infos: &[ActionInfo],
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        let l = self.lang();
        let Some(info) = infos.iter().find(|a| a.name == name).cloned() else {
            let device = self.name(id);
            let (menu, keys) = self.menu_of(id, infos, &[]);
            self.keys = keys;
            let no = t!(
                l,
                "{device} has no action named {name} in its config.toml.",
                "{device} cihazının config.toml faylında {name} adlı əməliyyat yoxdur.",
                "В config.toml устройства {device} нет действия {name}.",
            );
            return Ok(Some(format!("{no}\n\n{menu}")));
        };
        let missing = info
            .params
            .iter()
            .any(|p| !p.kind.has_default() && !values.iter().any(|v| v.key == p.key));
        if missing {
            return Ok(Some(self.ask_values(id, &info)));
        }
        let values: Vec<ActionValue> = match resolve_values(&info.params, &values) {
            Ok(v) => v.into_iter().map(|(k, v)| ActionValue::new(k, v)).collect(),
            Err(why) => {
                let text = self.refused_text(id, name, &why);
                let help = self.params_text(id, &info);
                return Ok(Some(format!("{text}\n\n{help}")));
            }
        };
        if !info.confirm {
            return self.run_action(update_id, chat_id, id, name, values, now_ms);
        }
        Ok(Some(self.ask_action(
            id,
            name,
            &values,
            Some(&info),
            now_ms,
        )))
    }

    fn refused_text(&self, id: DeviceId, name: ActionName, why: &str) -> String {
        let (device, why) = (self.name(id), crate::text::shown_text(why));
        t!(
            self.lang(),
            "{device}: {name} did not start: {why}",
            "{device}: {name} işə salınmadı: {why}",
            "{device}: {name} не запущено: {why}",
        )
    }

    /// The listing of the device came, for an `/action` line that waited for it: the line goes
    /// on as if it came now. None: no line waited. The text and buttons of the answer.
    pub(crate) fn action_listed(
        &mut self,
        update_id: i64,
        chat_id: i64,
        id: DeviceId,
        now_ms: u64,
    ) -> Result<Option<(String, Keys)>, BotError> {
        let Some((name, values, at)) = self.action_pending.remove(&id) else {
            return Ok(None);
        };
        if now_ms.saturating_sub(at) > PENDING_TTL_MS {
            return Ok(None);
        }
        let Some((infos, _)) = self.action_lists.get(&id).cloned() else {
            return Ok(None);
        };
        self.keys = Keys::App;
        let text = self
            .action_continue(update_id, chat_id, id, name, values, &infos, now_ms)?
            .unwrap_or_default();
        Ok(Some((text, self.take_keys())))
    }

    /// The listing did not come: a line that waited for it is dropped.
    pub(crate) fn action_list_failed(&mut self, id: DeviceId) {
        self.action_pending.remove(&id);
    }

    /// The parameters of an action, and the exact line to send, with a button per choice when
    /// there is one parameter of a few choices.
    fn ask_values(&mut self, id: DeviceId, info: &ActionInfo) -> String {
        let (device, action) = (self.name(id), info.name);
        let head = t!(
            self.lang(),
            "{device}: {action} needs values.",
            "{device}: {action} əməliyyatı üçün dəyərlər lazımdır.",
            "{device}: для {action} нужны значения.",
        );
        let help = self.params_text(id, info);
        if let [p] = info.params.as_slice()
            && let ParamKind::Choice { values, .. } = &p.kind
            && values.len() <= MAX_CHOICE_BUTTONS
        {
            let device_ref = self.action_ref(id);
            let lines: Vec<String> = values
                .iter()
                .filter(|v| offered_choice(v))
                .map(|v| format!("/action {device_ref} {action} {}={}", p.key, quote(v)))
                .collect();
            if !lines.is_empty() {
                self.keys = Keys::Commands(lines);
            }
        }
        format!("{head}\n{help}")
    }

    /// The description, each parameter, and an example line.
    fn params_text(&self, id: DeviceId, info: &ActionInfo) -> String {
        let l = self.lang();
        let mut text = String::new();
        if let Some(d) = &info.description {
            let d: String = crate::text::shown_text(d)
                .replace('\n', " ")
                .chars()
                .take(MAX_DESCRIPTION)
                .collect();
            text.push_str(&format!("{d}\n"));
        }
        for p in &info.params {
            let (label, key) = (crate::text::shown_text(&p.label), &p.key);
            let what = match &p.kind {
                ParamKind::Choice { values, default } => {
                    let list = values
                        .iter()
                        .map(|v| crate::text::shown_text(v))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let mut w = t!(
                        l,
                        "one of: {list}",
                        "bunlardan biri: {list}",
                        "одно из: {list}"
                    );
                    if let Some(d) = default {
                        let d = crate::text::shown_text(d);
                        w += &t!(
                            l,
                            "; default {d}",
                            "; standart dəyər: {d}",
                            "; по умолчанию {d}"
                        );
                    }
                    w
                }
                ParamKind::Int { min, max, default } => {
                    let mut w = t!(
                        l,
                        "a whole number from {min} to {max}",
                        "{min} ilə {max} arasında tam ədəd",
                        "целое число от {min} до {max}",
                    );
                    if let Some(d) = default {
                        w += &t!(
                            l,
                            "; default {d}",
                            "; standart dəyər: {d}",
                            "; по умолчанию {d}"
                        );
                    }
                    w
                }
                ParamKind::Text {
                    max_len,
                    hint,
                    default,
                } => {
                    let mut w = t!(
                        l,
                        "text of up to {max_len} bytes",
                        "ən çoxu {max_len} baytlıq mətn",
                        "текст до {max_len} байт",
                    );
                    if let Some(h) = hint {
                        let h = crate::text::shown_text(h);
                        w += &t!(l, ", e.g. {h}", ", məsələn, {h}", ", например {h}");
                    }
                    if let Some(d) = default {
                        let d = crate::text::shown_text(d);
                        w += &t!(
                            l,
                            "; default {d}",
                            "; standart dəyər: {d}",
                            "; по умолчанию {d}"
                        );
                    }
                    w
                }
            };
            text.push_str(&format!("- {label} ({key}): {what}\n"));
        }
        let example: Vec<ActionValue> = info
            .params
            .iter()
            .filter(|p| !p.kind.has_default())
            .map(|p| {
                let v = match &p.kind {
                    ParamKind::Choice { values, .. } => {
                        values.iter().find(|v| offered_choice(v)).cloned()
                    }
                    ParamKind::Int { min, .. } => Some(min.to_string()),
                    ParamKind::Text { hint, .. } => hint.clone().filter(|h| offered_choice(h)),
                }
                .unwrap_or_else(|| ts!(l, "VALUE", "DƏYƏR", "ЗНАЧЕНИЕ").into());
                ActionValue::new(p.key.clone(), v)
            })
            .collect();
        let line = format!(
            "/action {} {}{}",
            self.action_ref(id),
            info.name,
            value_words(&example)
        );
        text.push_str(&t!(
            l,
            "The device checks each value against its own rules. Send the line with your \
             values; put a value with spaces in double quotes (key=\"a b\"). For example:\n{line}",
            "Cihaz hər dəyəri öz qaydaları ilə yoxlayır. Sətri öz dəyərlərinizlə göndərin. \
             Boşluğu olan dəyəri qoşa dırnağa alın (key=\"a b\"). Məsələn:\n{line}",
            "Устройство проверяет каждое значение по своим правилам. Отправьте строку со своими \
             значениями; значение с пробелами возьмите в двойные кавычки (key=\"a b\"). \
             Например:\n{line}",
        ));
        text
    }

    /// A line that the bot does not read: how to write one, with the action's parameters when
    /// the bot knows them.
    fn action_usage(&self, arg: &str) -> String {
        let l = self.lang();
        let mut text: String = ts!(
            l,
            "Write it as /action NAME ACTION key=value. A value with spaces goes in double \
             quotes: key=\"a b\"; inside them write \\\" for a quote and \\\\ for a backslash. \
             /action NAME ACTION --output RUN_ID gets the whole output of a run, and \
             /action NAME --history the last runs.",
            "Belə yazın: /action AD ƏMƏLİYYAT key=dəyər. Boşluğu olan dəyər qoşa dırnaqda \
             yazılır: key=\"a b\". Dırnaq içində dırnaq üçün \\\", tərs xətt üçün \\\\ yazın. \
             /action AD ƏMƏLİYYAT --output RUN_ID icranın tam çıxışını, /action AD --history \
             isə son icraları göndərir.",
            "Пишите так: /action ИМЯ ДЕЙСТВИЕ key=значение. Значение с пробелами берите в \
             двойные кавычки: key=\"a b\"; внутри пишите \\\" для кавычки и \\\\ для обратной \
             косой черты. /action ИМЯ ДЕЙСТВИЕ --output RUN_ID присылает полный вывод запуска, \
             а /action ИМЯ --history — последние запуски.",
        )
        .into();
        // The device and the action, if the first words name them.
        let plain: Vec<&str> = arg.split_whitespace().collect();
        for i in 1..plain.len() {
            let Ok(id) = self.resolve("/action", &plain[..i].join(" ")) else {
                continue;
            };
            let info = ActionName::new(plain[i]).ok().and_then(|n| {
                self.action_lists
                    .get(&id)
                    .and_then(|(infos, _)| infos.iter().find(|a| a.name == n).cloned())
            });
            if let Some(info) = info.filter(|a| !a.params.is_empty()) {
                text.push_str("\n\n");
                text.push_str(&self.params_text(id, &info));
            }
            break;
        }
        text
    }

    /// The one question before an action runs, with its confirm line as a button.
    fn ask_action(
        &mut self,
        id: DeviceId,
        action: ActionName,
        values: &[ActionValue],
        info: Option<&ActionInfo>,
        now_ms: u64,
    ) -> String {
        let l = self.lang();
        self.confirm = Some((
            id,
            Op::RunAction(action),
            values.to_vec(),
            now_ms + CONFIRM_TTL_MS,
        ));
        let confirm = format!("/action {id} {action}{} confirm", value_words(values));
        self.keys = Keys::Commands(vec![confirm.clone()]);
        let name = self.name(id);
        let mut extra = String::new();
        if let Some(d) = info.and_then(|i| i.description.as_deref()) {
            let d: String = crate::text::shown_text(d)
                .replace('\n', " ")
                .chars()
                .take(MAX_DESCRIPTION)
                .collect();
            extra.push_str(&format!("\n{d}"));
        }
        if !values.is_empty() {
            let shown = crate::text::shown_text(value_words(values).trim_start());
            extra.push_str(&t!(
                l,
                "\nValues: {shown}\nThe device checks each value against its own rules.",
                "\nDəyərlər: {shown}\nCihaz hər dəyəri öz qaydaları ilə yoxlayır.",
                "\nЗначения: {shown}\nУстройство проверяет каждое значение по своим правилам.",
            ));
        }
        t!(
            l,
            "Run {action} on {name}?\nDevice ID: {id}{extra}\n\nThe device runs the program that \
             its own config.toml names for {action}, as the agent's account. It stops the program \
             after the time limit in that file. I send the exit code and the end of the output.\n\
             To confirm in the next 2 minutes, tap or send:\n{confirm}",
            "{name} cihazında {action} icra olunsun?\nDevice ID: {id}{extra}\n\nCihaz öz \
             config.toml faylında {action} üçün yazılmış proqramı agentin hesabı ilə işə salacaq. \
             Həmin faylda yazılmış vaxt bitəndə proqramı dayandıracaq. Çıxış kodunu və çıxışın \
             sonunu göndərəcəyəm.\nTəsdiqləmək üçün 2 dəqiqə ərzində bu əmrə toxunun və ya onu \
             göndərin:\n{confirm}",
            "Выполнить {action} на {name}?\nDevice ID: {id}{extra}\n\nУстройство запустит \
             программу, которую его собственный config.toml указывает для {action}, от имени \
             учётной записи агента. Оно остановит программу по истечении времени из этого файла. \
             Я пришлю код выхода и конец вывода.\nЧтобы подтвердить в течение 2 минут, нажмите \
             или отправьте:\n{confirm}",
        )
    }

    /// How a button names the device: its name where that finds it alone, else its Device ID.
    fn action_ref(&self, id: DeviceId) -> String {
        let name = self.name(id);
        if !name.chars().any(char::is_whitespace)
            && !name.contains(['"', '=', '\\'])
            && !name.starts_with("--")
            && self.resolve("/action", &name) == Ok(id)
        {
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
        // A 1.11 listing describes each name; one that does not match its names is not used.
        let mut infos = listing.infos();
        if infos.len() != listing.names.len()
            || infos.iter().zip(&listing.names).any(|(a, n)| a.name != *n)
        {
            infos = listing
                .names
                .iter()
                .map(|n| ActionInfo::plain(*n))
                .collect();
        }
        self.action_lists.insert(id, (infos.clone(), now_ms));
        self.menu_of(id, &infos, &listing.bad)
    }

    /// The menu of these actions: a button for each, and History.
    fn menu_of(&self, id: DeviceId, infos: &[ActionInfo], bad: &[String]) -> (String, Keys) {
        let l = self.lang();
        let device = self.name(id);
        let mut text = if infos.is_empty() {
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
        // Descriptions and which ones run at once, from a 1.11 agent.
        for a in infos {
            let d = a.description.as_deref().map(|d| {
                crate::text::shown_text(d)
                    .replace('\n', " ")
                    .chars()
                    .take(MAX_DESCRIPTION)
                    .collect::<String>()
            });
            let at_once = (!a.confirm).then_some(ts!(
                l,
                "runs at once, without a question",
                "soruşmadan dərhal icra olunur",
                "запускается сразу, без вопроса"
            ));
            let parts: Vec<String> = d.into_iter().chain(at_once.map(String::from)).collect();
            if !parts.is_empty() {
                text.push_str(&format!("\n- {}: {}", a.name, parts.join("; ")));
            }
        }
        if !bad.is_empty() {
            text.push_str(ts!(
                l,
                "\nLeft out, because these entries of config.toml are not valid:",
                "\nconfig.toml faylındakı bu yazılar düzgün olmadığı üçün göstərilmir:",
                "\nПропущены неверные записи config.toml:",
            ));
            for b in bad.iter().take(MAX_BAD_SHOWN) {
                let b: String = crate::text::shown_text(b)
                    .replace('\n', " ")
                    .chars()
                    .take(MAX_BAD_LEN)
                    .collect();
                text.push_str(&format!("\n- {b}"));
            }
        }
        if infos.is_empty() {
            return (text, Keys::App);
        }
        let device_ref = self.action_ref(id);
        let mut keys: Vec<String> = infos
            .iter()
            .map(|a| format!("/action {device_ref} {}", a.name))
            .collect();
        text.push_str(ts!(
            l,
            "\nThe last button shows the last runs.",
            "\nSon düymə son icraları göstərir.",
            "\nПоследняя кнопка показывает последние запуски.",
        ));
        keys.push(format!("/action {device_ref} --history"));
        (text, Keys::Commands(keys))
    }

    /// The page's action buttons: the names of the device's last listing, if one came.
    pub(crate) fn page_actions(&self, id: DeviceId) -> Option<serde_json::Value> {
        let (infos, _) = self.action_lists.get(&id)?;
        Some(infos.iter().map(|a| a.name.as_str()).collect())
    }

    /// For each of [`Bot::page_actions`], in the same order: `c` 1 when it asks first, `v` 1
    /// when it needs a value that has no default.
    pub(crate) fn page_action_flags(&self, id: DeviceId) -> Option<serde_json::Value> {
        let (infos, _) = self.action_lists.get(&id)?;
        Some(
            infos
                .iter()
                .map(|a| {
                    serde_json::json!({"c": u8::from(a.confirm), "v": u8::from(a.needs_values())})
                })
                .collect(),
        )
    }

    /// For each of [`Bot::page_actions`] (live mode): `d` its description and `p` its parameters,
    /// the texts from the device cleaned. A choice that the page cannot show as it is stays out.
    pub(crate) fn page_action_details(&self, id: DeviceId) -> Option<serde_json::Value> {
        let (infos, _) = self.action_lists.get(&id)?;
        let clean = |s: &str| crate::text::shown_text(s).replace('\n', " ");
        Some(
            infos
                .iter()
                .map(|a| {
                    let params: Vec<serde_json::Value> = a
                        .params
                        .iter()
                        .map(|p| {
                            let mut p = p.clone();
                            p.label = clean(&p.label);
                            if let ParamKind::Choice { values, default } = &mut p.kind {
                                values.retain(|v| offered_choice(v));
                                if default.as_deref().is_some_and(|d| !offered_choice(d)) {
                                    *default = None;
                                }
                            }
                            if let ParamKind::Text { hint, .. } = &mut p.kind {
                                *hint = hint.as_deref().map(clean);
                            }
                            serde_json::to_value(&p).unwrap_or_default()
                        })
                        .collect();
                    let mut j = serde_json::json!({ "p": params });
                    if let Some(d) = &a.description {
                        let d: String = clean(d).chars().take(MAX_DESCRIPTION).collect();
                        j["d"] = d.into();
                    }
                    j
                })
                .collect(),
        )
    }

    /// The device's last runs for the page (live mode): `a`, `t`, `d`, `o`, newest first.
    pub(crate) fn page_action_history(&self, id: DeviceId) -> Option<serde_json::Value> {
        let runs = self
            .journaled
            .histories
            .get(&id)
            .filter(|r| !r.is_empty())?;
        Some(
            runs.iter()
                .rev()
                .map(|r| serde_json::json!({"a": r.a.as_str(), "t": r.t, "d": r.d, "o": r.o}))
                .collect(),
        )
    }

    /// A `run_action` dial ended: its run goes to the device's history, the last
    /// [`HISTORY_RUNS`], as one journal record.
    pub(crate) fn record_action_run(
        &mut self,
        command_id: CommandId,
        id: DeviceId,
        result: &Result<OpResult, String>,
        now_ms: u64,
    ) -> Result<(), BotError> {
        let Some((_, name, sent, v)) = self.action_runs.remove(&command_id) else {
            return Ok(());
        };
        if !self.knows(id) {
            return Ok(());
        }
        let mut runs = self
            .journaled
            .histories
            .get(&id)
            .cloned()
            .unwrap_or_default();
        runs.push(ActionRun {
            a: name,
            t: sent,
            d: now_ms.saturating_sub(sent),
            o: outcome(result),
            v,
        });
        let over = runs.len().saturating_sub(HISTORY_RUNS);
        runs.drain(..over);
        let record = Record::ActionHistory {
            device_id: id,
            runs,
        };
        self.journal.append(&record)?;
        self.journaled.apply(&record);
        Ok(())
    }

    /// `/action NAME --history`: the runs of ready actions that the bot saw, newest first.
    fn action_history_text(&self, id: DeviceId) -> String {
        let (l, device) = (self.lang(), self.name(id));
        let runs = self
            .journaled
            .histories
            .get(&id)
            .cloned()
            .unwrap_or_default();
        if runs.is_empty() {
            return t!(
                l,
                "{device} has no runs of ready actions yet.",
                "{device} cihazında hələ hazır əməliyyat icra olunmayıb.",
                "На {device} ещё не было запусков готовых действий.",
            );
        }
        let tz = self.time_zone();
        let zone = crate::schedule::zone(tz);
        let mut text = t!(
            l,
            "{device}: the last runs of ready actions, newest first. Times are in {zone}.",
            "{device}: hazır əməliyyatların son icraları, ən yenisi birinci. Vaxt {zone} ilə \
             göstərilib.",
            "{device}: последние запуски готовых действий, сначала новые. Время — {zone}.",
        );
        for r in runs.iter().rev() {
            let values = if r.v.is_empty() {
                String::new()
            } else {
                format!(" {}", crate::text::shown_text(&r.v))
            };
            text.push_str(&format!(
                "\n{} {}{values}: {}, {}",
                clock_text(r.t, tz),
                r.a,
                outcome_text(&r.o, l),
                duration_text(r.d)
            ));
        }
        text
    }

    /// The full-output line and button under the result of a run whose output was cut.
    pub(crate) fn output_offer(&self, r: &OpResult) -> Option<(String, Keys)> {
        let Op::RunAction(action) = r.op else {
            return None;
        };
        let run_id = r.run_id.filter(|_| r.output_cut == Some(true))?;
        let line = format!(
            "/action {} {action} --output {run_id}",
            self.action_ref(r.device_id)
        );
        let text = ts!(
            self.lang(),
            "The output was longer; the whole text is in the file. For the full output, tap the \
             button below.",
            "Çıxış daha uzun idi; bütün mətn fayldadır. Tam çıxış üçün aşağıdakı düyməyə \
             toxunun.",
            "Вывод был длиннее; весь текст — в файле. Для полного вывода нажмите кнопку ниже.",
        );
        Some((text.into(), Keys::Commands(vec![line])))
    }

    /// The name of the file that came for `op` on a stream: a file's own name, or
    /// `ACTION-YYYYMMDD-HHMMSS.txt` for the whole output of a run.
    pub fn fetched_file_name(&self, op: Op, now_ms: u64) -> Option<String> {
        if let Some((_, name)) = op.file_to_get() {
            return Some(name.to_string());
        }
        match op {
            Op::ActionOutput(action, run_id) => {
                Some(output_file_name(action, run_id, now_ms, self.time_zone()))
            }
            _ => None,
        }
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
                "/action Mac clear-cache".into(),
                "/action Mac --history".into()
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
            Some(crate::AppAction::RunAction(id, web(), Vec::new()))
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

    // ---- 1.11: values, confirm, full output, history ----

    use crate::dial::{Answer, Path};

    fn v11(bot: &mut Bot, id: DeviceId) {
        bot.state
            .registry
            .accept_hello(id, u64::MAX - 800, VALUES_AGENT_VERSION);
    }

    fn answer(r: OpResult, version: &str) -> Answer {
        Answer {
            seq: u64::MAX - 10,
            agent_version: version.into(),
            result: r,
            unacked: Vec::new(),
            display: None,
            relay_url: None,
            nics: Vec::new(),
            path: Path::Unknown,
            rtt_ms: 3,
        }
    }

    fn done(bot: &mut Bot, d: &crate::Dial, state: OpState, at: u64) -> String {
        let mut r = result(d.op, state);
        r.command_id = d.command_id;
        r.device_id = d.target.device_id;
        bot.finish_dial(d, Ok(answer(r, VALUES_AGENT_VERSION)), at)
            .unwrap()
    }

    /// The listing of the README's examples and a plain action, as a 1.11 agent sends it.
    const LISTING: &str = r#"{"names":["ping","restart-service","restart-web","tail-log"],"actions":[
        {"name":"ping","confirm":false,"params":[{"key":"host","label":"host","kind":"text","max_len":200,"hint":"example.com"}]},
        {"name":"restart-service","description":"Restart one of the web services","confirm":true,"params":[{"key":"unit","label":"Service","kind":"choice","values":["nginx.service","php-fpm.service"]}]},
        {"name":"restart-web","confirm":true},
        {"name":"tail-log","confirm":false,"params":[{"key":"lines","label":"lines","kind":"int","min":1,"max":2000,"default":100}]}]}"#;

    fn listed(bot: &mut Bot, id: DeviceId) {
        let (_, keys) = bot.action_menu(id, LISTING, NOW);
        assert!(matches!(keys, Keys::Commands(_)));
    }

    fn vals(pairs: &[(&str, &str)]) -> Vec<ActionValue> {
        pairs
            .iter()
            .map(|(k, v)| ActionValue::new(*k, *v))
            .collect()
    }

    #[test]
    fn the_line_reads_quotes_confirm_output_and_values() {
        let line = |s: &str| parse_line(s);
        assert_eq!(
            line("Mac restart-service unit=nginx.service").unwrap(),
            ActionLine {
                device: "Mac".into(),
                action: "restart-service".into(),
                values: vals(&[("unit", "nginx.service")]),
                confirm: false,
                output: None,
            }
        );
        let l = line(r#"My  Mac   ping host="a b \"c\" \\d" n=3 confirm"#).unwrap();
        assert_eq!(l.device, "My Mac", "the rest joined by single spaces");
        assert_eq!(l.action, "ping");
        assert_eq!(l.values, vals(&[("host", r#"a b "c" \d"#), ("n", "3")]));
        assert!(l.confirm);
        let l = line("Mac tail-log --output 1767225600000").unwrap();
        assert_eq!(
            (l.action.as_str(), l.output),
            ("tail-log", Some(1_767_225_600_000))
        );
        // Empty and `=` inside a value; a key word in the middle is part of the device.
        assert_eq!(line("Mac a k=").unwrap().values, vals(&[("k", "")]));
        assert_eq!(line("Mac a k=x=y").unwrap().values, vals(&[("k", "x=y")]));
        assert_eq!(line("Mac k=1 act").unwrap().device, "Mac k=1");
        // A quote only starts a value right after `key=`; elsewhere it is part of a word.
        assert_eq!(line(r#"Ma"c act"#).unwrap().device, r#"Ma"c"#);
        for bad in [
            r#"Mac a k="open"#,
            r#"Mac a k="x"y"#,
            r#"Mac a k=x"y"#,
            r#"Mac a k="bad \n escape""#,
            "Mac a --output",
            "Mac a --output x1",
            "Mac a --output 1 confirm",
            "Mac a k=1 --output 1",
            "Mac --bogus",
            "Mac a --history",
        ] {
            assert_eq!(line(bad), Err(LineError::Malformed), "{bad}");
        }
        assert_eq!(line("restart-web"), Err(LineError::NoAction));
        assert_eq!(line("k=1"), Err(LineError::NoAction));
        // What the bot writes reads back the same.
        let v = vals(&[
            ("a", "x y"),
            ("b", r#"q"u\o"#),
            ("c", "plain"),
            ("d", "tab\tx"),
        ]);
        let text = format!("Mac act{} confirm", value_words(&v));
        assert_eq!(line(&text).unwrap().values, v, "{text}");
        assert_eq!(quote("nginx.service"), "nginx.service");
        assert_eq!(quote("a b"), "\"a b\"");
        assert_eq!(quote(r#"a"\"#), r#""a\"\\""#);
    }

    #[test]
    fn an_action_with_one_choice_offers_a_button_per_choice() {
        let (mut bot, id) = old_agent();
        v11(&mut bot, id);
        listed(&mut bot, id);
        let r = reply(&mut bot, 20, "/action Mac restart-service").unwrap();
        assert!(r.contains("Mac: restart-service needs values."), "{r}");
        assert!(r.contains("Restart one of the web services"), "{r}");
        assert!(
            r.contains("- Service (unit): one of: nginx.service, php-fpm.service"),
            "{r}"
        );
        assert!(
            r.contains("/action Mac restart-service unit=nginx.service"),
            "{r}"
        );
        assert_eq!(
            bot.take_keys(),
            Keys::Commands(vec![
                "/action Mac restart-service unit=nginx.service".into(),
                "/action Mac restart-service unit=php-fpm.service".into(),
            ])
        );
        assert!(bot.take_dials().is_empty());
        // A text parameter gets no buttons, and its help shows the hint.
        let r = reply(&mut bot, 21, "/action Mac ping").unwrap();
        assert!(
            r.contains("- host (host): text of up to 200 bytes, e.g. example.com"),
            "{r}"
        );
        assert!(r.contains("/action Mac ping host=example.com"), "{r}");
        assert_eq!(bot.take_keys(), Keys::App);
        for (n, l, word) in [
            (22, Lang::Az, "əməliyyatı üçün dəyərlər lazımdır"),
            (23, Lang::Ru, "нужны значения"),
        ] {
            bot.set_lang(l, true).unwrap();
            let r = reply(&mut bot, n, "/action Mac restart-service").unwrap();
            assert!(r.contains(word), "{r}");
        }
    }

    #[test]
    fn the_confirm_line_holds_the_values_and_another_value_asks_again() {
        let (mut bot, id) = old_agent();
        v11(&mut bot, id);
        listed(&mut bot, id);
        let q = reply(
            &mut bot,
            20,
            "/action Mac restart-service unit=nginx.service",
        )
        .unwrap();
        let confirm = format!("/action {id} restart-service unit=nginx.service confirm");
        assert!(
            q.contains(&confirm) && q.contains("Values: unit=nginx.service"),
            "{q}"
        );
        assert!(q.contains("Restart one of the web services"), "{q}");
        assert_eq!(bot.take_keys(), Keys::Commands(vec![confirm.clone()]));
        // Another value than the question's: a new question, no run.
        let other = format!("/action {id} restart-service unit=php-fpm.service confirm");
        let again = reply(&mut bot, 21, &other).unwrap();
        assert!(again.contains("unit=php-fpm.service confirm"), "{again}");
        assert!(bot.take_dials().is_empty());
        // The line of the last question runs it, with its values, once.
        assert_eq!(reply(&mut bot, 22, &other), None);
        let dials = bot.take_dials();
        assert_eq!(dials.len(), 1);
        assert_eq!(
            dials[0].op,
            Op::RunAction(ActionName::new("restart-service").unwrap())
        );
        assert_eq!(dials[0].values, vals(&[("unit", "php-fpm.service")]));
        // Without values where the question had them: asks for values again.
        let r = reply(
            &mut bot,
            23,
            &format!("/action {id} restart-service confirm"),
        )
        .unwrap();
        assert!(r.contains("needs values"), "{r}");
        assert!(bot.take_dials().is_empty());
        // The values go to the journal with the command.
        let journal = std::fs::read_to_string(bot.paths.journal()).unwrap();
        assert!(
            journal.contains(r#""values":[{"k":"unit","v":"php-fpm.service"}]"#),
            "{journal}"
        );
        // Values that the bot can check against the listing are refused before the question.
        let r = reply(
            &mut bot,
            24,
            "/action Mac restart-service unit=sshd.service",
        )
        .unwrap();
        assert!(
            r.contains("restart-service did not start: value for unit: not one of the choices"),
            "{r}"
        );
        let r = reply(&mut bot, 25, "/action Mac tail-log lines=+5").unwrap();
        assert!(
            r.contains("value for lines: must be a whole number from 1 to 2000"),
            "{r}"
        );
        let r = reply(&mut bot, 26, "/action Mac tail-log lines=5 bogus=1").unwrap();
        assert!(r.contains("unknown value name bogus"), "{r}");
        let six = "/action Mac tail-log a=1 b=1 c=1 d=1 e=1 f=1";
        assert!(
            reply(&mut bot, 27, six)
                .unwrap()
                .contains("At most 5 values")
        );
        let long = format!("/action Mac ping host={}", "h".repeat(201));
        assert!(
            reply(&mut bot, 28, &long)
                .unwrap()
                .contains("At most 5 values")
        );
        assert!(bot.take_dials().is_empty());
        // A malformed line: how to write one, with the action's parameters.
        let r = reply(&mut bot, 29, "/action Mac restart-service unit=\"open").unwrap();
        assert!(
            r.contains("Write it as /action NAME ACTION key=value"),
            "{r}"
        );
        assert!(r.contains("- Service (unit)"), "{r}");
    }

    #[test]
    fn confirm_false_runs_at_once_with_its_defaults() {
        let (mut bot, id) = old_agent();
        v11(&mut bot, id);
        listed(&mut bot, id);
        assert_eq!(reply(&mut bot, 20, "/action Mac tail-log"), None);
        let dials = bot.take_dials();
        assert_eq!(dials.len(), 1, "no question");
        assert_eq!(
            dials[0].op,
            Op::RunAction(ActionName::new("tail-log").unwrap())
        );
        assert_eq!(
            dials[0].values,
            vals(&[("lines", "100")]),
            "the default, sent"
        );
        assert_eq!(reply(&mut bot, 21, "/action Mac tail-log lines=007"), None);
        assert_eq!(bot.take_dials()[0].values, vals(&[("lines", "7")]));
        assert_eq!(
            reply(&mut bot, 22, "/action Mac ping host=\"example.com\""),
            None
        );
        assert_eq!(bot.take_dials()[0].values, vals(&[("host", "example.com")]));
        // The list says which ones run at once.
        let (text, _) = bot.action_menu(id, LISTING, NOW);
        assert!(
            text.contains("- tail-log: runs at once, without a question"),
            "{text}"
        );
        assert!(
            text.contains("- restart-service: Restart one of the web services"),
            "{text}"
        );
    }

    #[test]
    fn an_older_agent_gets_no_values_and_no_output_request() {
        let (mut bot, id) = old_agent();
        for (n, version) in [
            (20, ACTIONS_AGENT_VERSION),
            (30, crate::FEATURES_1_10_AGENT),
        ] {
            bot.state
                .registry
                .accept_hello(id, u64::MAX - 900 + n as u64, version);
            let r = reply(&mut bot, n, "/action Mac restart-web unit=x").unwrap();
            assert!(
                r.contains("needs DeviceMesh 1.11.0 or newer for values")
                    && r.contains("/update Mac"),
                "{r}"
            );
            let r = reply(
                &mut bot,
                n + 1,
                "/action Mac restart-web --output 1767225600000",
            )
            .unwrap();
            assert!(r.contains("1.11.0"), "{r}");
            assert!(bot.take_dials().is_empty());
            // Without values: as before, one question and the name only.
            let q = reply(&mut bot, n + 2, "/action Mac restart-web").unwrap();
            assert!(q.contains("Run restart-web on Mac?"), "{q}");
            assert!(bot.take_dials().is_empty(), "no listing first");
            assert_eq!(
                reply(
                    &mut bot,
                    n + 3,
                    &format!("/action {id} restart-web confirm")
                ),
                None
            );
            let d = bot.take_dials();
            assert_eq!((d[0].op, d[0].values.len()), (Op::RunAction(web()), 0));
        }
        bot.set_lang(Lang::Az, true).unwrap();
        let r = reply(&mut bot, 40, "/action Mac restart-web a=1").unwrap();
        assert!(r.contains("dəyərləri və tam çıxışı üçün"), "{r}");
        // The page's values too.
        let run = format!(
            r#"{{"v":2,"op":"runaction","dev":"{id}","act":"restart-web","vals":[{{"k":"a","v":"1"}}]}}"#
        );
        let said = bot.app_action(41, 111, &run, NOW).unwrap().unwrap().1;
        assert!(said.contains("1.11.0"), "{said}");
        assert!(bot.take_dials().is_empty());
    }

    #[test]
    fn a_1_11_agent_lists_first_and_the_line_goes_on_when_the_list_comes() {
        let (mut bot, id) = old_agent();
        v11(&mut bot, id);
        // No listing yet: the bot asks for it and keeps the line.
        assert_eq!(reply(&mut bot, 20, "/action Mac tail-log lines=5"), None);
        let dials = bot.take_dials();
        assert_eq!(dials.len(), 1);
        assert_eq!(dials[0].op, Op::ActionList);
        let said = done(
            &mut bot,
            &dials[0],
            OpState::Completed {
                output: Some(LISTING.into()),
            },
            NOW + 20,
        );
        // tail-log has confirm = false: it runs now; the listing's message stays quiet.
        assert_eq!(said, "");
        let run = bot.take_dials();
        assert_eq!(run.len(), 1);
        assert_eq!(run[0].values, vals(&[("lines", "5")]));
        // Later lines use the listing for 10 minutes, then ask again.
        let q = reply(&mut bot, 21, "/action Mac restart-web").unwrap();
        assert!(q.contains("Run restart-web on Mac?"), "{q}");
        let late = bot
            .handle(
                &text(22, "/action Mac restart-web"),
                NOW + 21 + LISTING_FRESH_MS,
            )
            .unwrap();
        assert_eq!(late, None);
        let list = bot.take_dials();
        assert_eq!(list[0].op, Op::ActionList);
        // The list came without the action: that says so, with the menu.
        let missing = r#"{"names":["other"],"actions":[{"name":"other","confirm":true}]}"#;
        let text = done(
            &mut bot,
            &list[0],
            OpState::Completed {
                output: Some(missing.into()),
            },
            NOW + LISTING_FRESH_MS + 5,
        );
        assert!(
            text.starts_with("Mac has no action named restart-web")
                && text.contains("ready actions from its config.toml"),
            "{text}"
        );
        assert_eq!(
            bot.take_result_keys(list[0].command_id),
            Some(Keys::Commands(vec![
                "/action Mac other".into(),
                "/action Mac --history".into()
            ]))
        );
        // A question that waits for the list: the answer is the question.
        bot.action_lists.clear();
        assert_eq!(reply(&mut bot, 23, "/action Mac restart-service"), None);
        let list = bot.take_dials();
        let said = done(
            &mut bot,
            &list[0],
            OpState::Completed {
                output: Some(LISTING.into()),
            },
            NOW + 30,
        );
        assert!(said.contains("restart-service needs values"), "{said}");
        assert!(
            matches!(bot.take_result_keys(list[0].command_id), Some(Keys::Commands(k)) if k.len() == 2)
        );
        // The list failed: the line is dropped.
        bot.action_lists.clear();
        assert_eq!(reply(&mut bot, 24, "/action Mac tail-log"), None);
        let list = bot.take_dials();
        done(
            &mut bot,
            &list[0],
            OpState::Failed {
                reason: "config.toml: broken".into(),
            },
            NOW + 40,
        );
        assert!(bot.action_pending.is_empty());
        assert!(bot.take_dials().is_empty());
    }

    #[test]
    fn a_cut_output_offers_the_whole_text_as_a_file_named_in_the_owners_zone() {
        let (mut bot, id) = old_agent();
        v11(&mut bot, id);
        listed(&mut bot, id);
        reply(&mut bot, 20, "/action Mac tail-log");
        let d = bot.take_dials().remove(0);
        let mut r = result(
            d.op,
            OpState::Completed {
                output: Some("exit 0\n…last lines".into()),
            },
        );
        (r.command_id, r.device_id) = (d.command_id, id);
        r.run_id = Some(1_767_225_600_000);
        r.output_cut = Some(true);
        let said = bot
            .finish_dial(&d, Ok(answer(r, VALUES_AGENT_VERSION)), NOW + 1500)
            .unwrap();
        assert!(
            said.contains("The output was longer; the whole text is in the file.")
                && said.contains("tap the button below"),
            "{said}"
        );
        let line = "/action Mac tail-log --output 1767225600000";
        assert_eq!(
            bot.take_result_keys(d.command_id),
            Some(Keys::Commands(vec![line.into()]))
        );
        // The button gets the output like a file.
        assert_eq!(reply(&mut bot, 21, line), None);
        let out = bot.take_dials().remove(0);
        assert_eq!(
            out.op,
            Op::ActionOutput(ActionName::new("tail-log").unwrap(), 1_767_225_600_000)
        );
        assert_eq!(crate::dial::time_limit(out.op), crate::dial::FILE_TIMEOUT);
        // 2026-01-01 00:00:00 UTC is 04:00 in Baku.
        bot.handle(&text(22, "/timezone +04:00"), NOW).unwrap();
        assert_eq!(
            bot.fetched_file_name(out.op, NOW).as_deref(),
            Some("tail-log-20260101-040000.txt")
        );
        // A run ID that is not a time: the bot's own time.
        let odd = Op::ActionOutput(ActionName::new("tail-log").unwrap(), 7);
        assert_eq!(
            bot.fetched_file_name(odd, NOW).as_deref(),
            Some("tail-log-20270115-120000.txt")
        );
        // The file's caption, and a gone output in the owner's words.
        let sent = result(
            out.op,
            OpState::Completed {
                output: Some("sent 5 ab".into()),
            },
        );
        assert_eq!(
            describe("Mac", &sent, Lang::En).unwrap().1,
            "Mac: the whole output of tail-log."
        );
        let gone = result(
            out.op,
            OpState::Failed {
                reason: GONE.into(),
            },
        );
        let (o, t) = describe("Mac", &gone, Lang::Az).unwrap();
        assert!(o == "failed" && t.contains("30 dəqiqə saxlayır"), "{t}");
        // A result that was not cut offers nothing.
        let mut whole = result(
            Op::RunAction(web()),
            OpState::Completed {
                output: Some("exit 0".into()),
            },
        );
        whole.run_id = Some(1);
        whole.output_cut = Some(false);
        assert!(bot.output_offer(&whole).is_none());
    }

    #[test]
    fn the_history_keeps_the_last_twenty_runs_in_one_record_and_goes_with_the_device() {
        let (mut bot, id) = old_agent();
        v11(&mut bot, id);
        listed(&mut bot, id);
        let r = reply(&mut bot, 19, "/action Mac --history").unwrap();
        assert!(r.contains("no runs of ready actions yet"), "{r}");
        for i in 0..25u64 {
            reply(
                &mut bot,
                20 + i as i64,
                &format!("/action Mac tail-log lines={}", i + 1),
            );
            let d = bot.take_dials().remove(0);
            let state = if i == 24 {
                OpState::Failed {
                    reason: "timeout 60\nwaited".into(),
                }
            } else {
                OpState::Completed {
                    output: Some("exit 0".into()),
                }
            };
            done(&mut bot, &d, state, NOW + 10 + 1200);
        }
        // The text of a run with a text value stays out.
        reply(&mut bot, 50, "/action Mac ping host=secret.example");
        let d = bot.take_dials().remove(0);
        bot.finish_dial(
            &d,
            Err(crate::dial::DialError::Unreachable("x".into())),
            NOW + 2000,
        )
        .unwrap();
        let runs = bot.journaled.histories.get(&id).unwrap().clone();
        assert_eq!(runs.len(), HISTORY_RUNS);
        assert_eq!(runs[0].v, "lines=7", "the oldest five went");
        assert_eq!(runs[18].o, "stopped at time limit");
        assert_eq!(
            (runs[19].v.as_str(), runs[19].o.as_str()),
            ("host=(text)", "result unknown")
        );
        assert_eq!(runs[18].d, 1200);
        let r = reply(&mut bot, 51, "/action Mac --history").unwrap();
        assert!(
            r.starts_with(
                "Mac: the last runs of ready actions, newest first. Times are in UTC+00:00."
            ),
            "{r}"
        );
        let lines: Vec<&str> = r.lines().collect();
        assert!(
            lines[1].ends_with("ping host=(text): result unknown, 1.9 s"),
            "{}",
            lines[1]
        );
        assert!(
            lines[2].contains("tail-log lines=25: stopped at the time limit, 1.2 s"),
            "{}",
            lines[2]
        );
        assert!(
            lines[3].ends_with("tail-log lines=24: exit code 0, 1.2 s"),
            "{}",
            lines[3]
        );
        assert!(!r.contains("secret"));
        // The page gets display fields only, in live mode.
        assert!(
            bot.app_snapshot(NOW)["d"][0].get("ah").is_none(),
            "not without the live page"
        );
        assert_eq!(
            bot.page_action_history(id).unwrap()[0],
            serde_json::json!({"a": "ping", "t": NOW + 10, "d": 1990, "o": "result unknown"})
        );
        // One record per device after the journal's compaction.
        let (_, lines) =
            devicemesh_store::Journal::open::<crate::journal::Line>(bot.journal.path()).unwrap();
        let count = |lines: &Vec<crate::journal::Line>| {
            lines
                .iter()
                .filter(|l| matches!(l, crate::journal::Line::Known(Record::ActionHistory { .. })))
                .count()
        };
        assert_eq!(count(&lines), 26);
        let kept = crate::journal::snapshot(lines);
        assert_eq!(count(&kept), 1);
        // The journal's replay restores it.
        let reopened = Bot::open(&bot.paths).unwrap();
        assert_eq!(reopened.journaled.histories.get(&id), Some(&runs));
        // Delete the device: its history goes, in memory and at the next compaction.
        bot.delete(60, 111, id, NOW + 3000).unwrap();
        for d in bot.take_dials() {
            bot.finish_dial(
                &d,
                Err(crate::dial::DialError::Unreachable("x".into())),
                NOW + 3001,
            )
            .unwrap();
        }
        assert!(!bot.journaled.histories.contains_key(&id));
        let (_, lines) =
            devicemesh_store::Journal::open::<crate::journal::Line>(bot.journal.path()).unwrap();
        assert_eq!(count(&crate::journal::snapshot(lines)), 0);
        assert!(
            Bot::open(&bot.paths)
                .unwrap()
                .journaled
                .histories
                .is_empty()
        );
    }

    #[test]
    fn outcomes_read_as_the_design_says() {
        let r = |state| Ok(result(Op::RunAction(web()), state));
        let failed = |reason: &str| {
            r(OpState::Failed {
                reason: reason.into(),
            })
        };
        assert_eq!(outcome(&r(OpState::Completed { output: None })), "exit 0");
        assert_eq!(outcome(&failed("exit 3\nout")), "exit 3");
        assert_eq!(outcome(&failed("signal 9")), "signal 9");
        assert_eq!(outcome(&failed("timeout 60\nx")), "stopped at time limit");
        assert_eq!(
            outcome(&failed("value for x: too long")),
            "failed: value for x: too long"
        );
        let long = format!("{}\nmore", "w".repeat(300));
        assert_eq!(
            outcome(&failed(&long)),
            format!("failed: {}", "w".repeat(100))
        );
        assert_eq!(outcome(&failed("exit x")), "failed: exit x");
        assert_eq!(
            outcome(&r(OpState::Rejected {
                reason: devicemesh_protocol::Reject::Malformed
            })),
            "refused: malformed"
        );
        assert_eq!(outcome(&r(OpState::Uncertain)), "result unknown");
        assert_eq!(outcome(&r(OpState::Interrupted)), "result unknown");
        assert_eq!(outcome(&Err("no answer".into())), "result unknown");
        assert_eq!(local_time(0, 0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(local_time(951_782_400_000, 0), (2000, 2, 29, 0, 0, 0));
        assert_eq!(local_time(1_767_225_599_000, 0), (2025, 12, 31, 23, 59, 59));
        assert_eq!(local_time(0, -60), (1969, 12, 31, 23, 0, 0));
        assert_eq!(duration_text(1234), "1.2 s");
        assert_eq!(duration_text(125_000), "2 min 5 s");
    }

    #[test]
    fn the_page_gets_flags_details_and_sends_values() {
        let (mut bot, id) = old_agent();
        v11(&mut bot, id);
        // An older agent's names only: flags say "asks first, no values", as today.
        bot.action_menu(id, r#"{"names":["restart-web"]}"#, NOW);
        let snap = bot.app_snapshot(NOW);
        assert_eq!(snap["d"][0]["ac"], serde_json::json!(["restart-web"]));
        assert_eq!(snap["d"][0]["acx"], serde_json::json!([{"c": 1, "v": 0}]));
        assert!(
            snap["d"][0].get("acd").is_none(),
            "details in live mode only"
        );
        listed(&mut bot, id);
        assert_eq!(
            bot.page_action_flags(id).unwrap(),
            serde_json::json!([{"c":0,"v":1},{"c":1,"v":1},{"c":1,"v":0},{"c":0,"v":0}])
        );
        let details = bot.page_action_details(id).unwrap();
        assert_eq!(details[1]["d"], "Restart one of the web services");
        assert_eq!(
            details[1]["p"][0]["values"],
            serde_json::json!(["nginx.service", "php-fpm.service"])
        );
        assert_eq!(details[3]["p"][0]["default"], 100);
        // Values from the page: checked against the listing, the defaults filled in.
        let run = |vals: &str| {
            format!(r#"{{"v":2,"op":"runaction","dev":"{id}","act":"tail-log","vals":{vals}}}"#)
        };
        assert_eq!(
            bot.app_action(30, 111, &run(r#"[{"k":"lines","v":"12"}]"#), NOW)
                .unwrap(),
            None
        );
        assert_eq!(bot.take_dials()[0].values, vals(&[("lines", "12")]));
        let no = bot
            .app_action(31, 111, &run(r#"[{"k":"lines","v":"9999"}]"#), NOW)
            .unwrap()
            .unwrap()
            .1;
        assert!(
            no.contains("value for lines: must be a whole number from 1 to 2000"),
            "{no}"
        );
        let plain = format!(r#"{{"v":2,"op":"runaction","dev":"{id}","act":"tail-log"}}"#);
        assert_eq!(bot.app_action(32, 111, &plain, NOW).unwrap(), None);
        assert_eq!(bot.take_dials()[0].values, vals(&[("lines", "100")]));
        // The wire: values only with runaction, at most 5, with known fields.
        let six: Vec<String> = (0..6)
            .map(|i| format!(r#"{{"k":"k{i}","v":"1"}}"#))
            .collect();
        for bad in [
            run(&format!("[{}]", six.join(","))),
            run(r#"[{"k":"lines","v":"1","x":1}]"#),
            run(&format!(r#"[{{"k":"lines","v":"{}"}}]"#, "9".repeat(201))),
            format!(r#"{{"v":2,"op":"status","dev":"{id}","vals":[]}}"#),
        ] {
            assert_eq!(crate::AppAction::parse(&bad), None, "{bad}");
        }
    }

    #[test]
    fn device_text_in_the_listing_is_cleaned_and_odd_choices_are_not_offered() {
        let (mut bot, id) = old_agent();
        v11(&mut bot, id);
        let odd = r#"{"names":["pick"],"actions":[{"name":"pick","description":"Go\u202e ahead","confirm":true,
            "params":[{"key":"c","label":"Ch\u0007oice","kind":"choice","values":["ok","b\u202ead"]}]}]}"#;
        bot.action_menu(id, odd, NOW);
        let r = reply(&mut bot, 20, "/action Mac pick").unwrap();
        assert!(r.contains("Go? ahead") && r.contains("Ch?oice"), "{r}");
        assert_eq!(
            bot.take_keys(),
            Keys::Commands(vec!["/action Mac pick c=ok".into()]),
            "only the choice that shows as it is"
        );
        let details = bot.page_action_details(id).unwrap();
        assert_eq!(details[0]["p"][0]["values"], serde_json::json!(["ok"]));
        assert_eq!(details[0]["d"], "Go? ahead");
    }

    /// The longest values that the page sends fit Telegram's 4096 bytes and the bot reads them.
    #[test]
    fn the_longest_page_values_fit_and_read() {
        let id = DeviceId::new();
        let vals: Vec<String> = (0..5)
            .map(|i| {
                format!(
                    r#"{{"k":"{}","v":"{}"}}"#,
                    format!("{i}").repeat(32),
                    "v".repeat(200)
                )
            })
            .collect();
        let wire = format!(
            r#"{{"v":2,"op":"runaction","dev":"{id}","act":"{}","vals":[{}]}}"#,
            "a".repeat(32),
            vals.join(",")
        );
        assert!(wire.len() <= 4096, "{}", wire.len());
        let Some(crate::AppAction::RunAction(_, _, values)) = crate::AppAction::parse(&wire) else {
            panic!("not read");
        };
        assert_eq!(values.len(), 5);
    }

    /// A `CommandSent` of a 1.10 bot (no values) still reads, and one with values writes them.
    #[test]
    fn a_command_record_with_and_without_values_reads() {
        let old = serde_json::json!({"rec": "command_sent", "update_id": 1,
            "command_id": CommandId::new(), "device_id": DeviceId::new(),
            "op": {"run_action": "restart-web"}, "at": 5});
        let r: Record = serde_json::from_value(old.clone()).unwrap();
        let Record::CommandSent { values, .. } = &r else {
            panic!("not a command record");
        };
        assert!(values.is_empty());
        assert_eq!(serde_json::to_value(&r).unwrap(), old, "written as before");
    }
}
