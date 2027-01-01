//! Texts for the owner: names and output from devices made safe to show, and result replies.

use crate::dial;
use crate::i18n::Lang;
use crate::registry::DeviceRecord;
use devicemesh_protocol::{
    DisplayInfo, DisplayKind, DisplaySession, Op, OpResult, OpState, Reject,
};

/// Alias and OS come from the device: keep plain characters only, so they cannot
/// add a line (a fake fingerprint) or reorder text in a Telegram message. A slash is kept
/// inside a name ("tabriz/macbook") but not first, where Telegram would show a command.
pub(crate) fn shown(text: &str) -> String {
    text.chars()
        .take(32)
        .enumerate()
        .map(|(i, c)| {
            if c.is_alphanumeric() || " -_.()".contains(c) || (c == '/' && i > 0) {
                c
            } else {
                '?'
            }
        })
        .collect()
}

/// Command output from the device: printable characters and line breaks only, at most 2000 characters.
pub(crate) fn shown_text(text: &str) -> String {
    text.chars()
        .take(2000)
        .map(|c| {
            // Bidi and zero-width marks are not control characters but can reorder or hide text.
            let hidden = matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}');
            if c == '\n' || !(c.is_control() || hidden) {
                c
            } else {
                '?'
            }
        })
        .collect()
}

/// The `/connect` reply: where the connection went and how long a round trip took.
pub(crate) fn describe_path(name: &str, path: dial::Path, rtt_ms: u64, l: Lang) -> String {
    match path {
        dial::Path::Direct(addr) => t!(
            l,
            "{name}: connected directly to {addr}. Round trip: {rtt_ms} ms.",
            "{name}: birbaşa {addr} ünvanına qoşuldu. Gediş-gəliş vaxtı: {rtt_ms} ms.",
            "{name}: подключено напрямую к {addr}. Время отклика: {rtt_ms} мс.",
        ),
        dial::Path::Relay => t!(
            l,
            "{name}: connected through the relay. Round trip: {rtt_ms} ms. \
             No direct path was found during this connection.",
            "{name}: relay vasitəsilə qoşuldu. Gediş-gəliş vaxtı: {rtt_ms} ms. Bu bağlantı zamanı \
             birbaşa yol tapılmadı.",
            "{name}: подключено через relay. Время отклика: {rtt_ms} мс. \
             Прямой путь при этом соединении не найден.",
        ),
        dial::Path::Unknown => t!(
            l,
            "{name}: connected. Round trip: {rtt_ms} ms.",
            "{name}: qoşuldu. Gediş-gəliş vaxtı: {rtt_ms} ms.",
            "{name}: подключено. Время отклика: {rtt_ms} мс.",
        ),
    }
}

pub(crate) fn describe_no_answer(
    name: &str,
    op: Op,
    e: &dial::DialError,
    l: Lang,
) -> (&'static str, String) {
    match e {
        dial::DialError::Unreachable(e) => (
            "unreachable",
            t!(
                l,
                "{name} is unreachable: {e}",
                "{name} əlçatan deyil: {e}",
                "{name} недоступно: {e}",
            ),
        ),
        dial::DialError::NoResult(e) => {
            let next = if op.is_power() {
                ts!(
                    l,
                    "If the device acts on it, I report the result after it starts again.",
                    "Cihaz əmri icra etsə, yenidən açıldıqdan sonra nəticəni bildirəcəyəm.",
                    "Если устройство выполнит команду, я сообщу результат после его запуска.",
                )
            } else if matches!(op, Op::Update(_)) {
                ts!(
                    l,
                    "If it installs, the next answer of the device shows the new version.",
                    "Yeniləmə quraşdırılsa, cihazın növbəti cavabında yeni versiya görünəcək.",
                    "Если установка пройдёт, следующий ответ устройства покажет новую версию.",
                )
            } else if op == Op::RotateKey {
                ts!(
                    l,
                    "If the device changed its key, its email brings the new key.",
                    "Cihaz açarını dəyişibsə, yeni açar onun məktubu ilə gələcək.",
                    "Если устройство сменило ключ, его письмо принесёт новый ключ.",
                )
            } else {
                ts!(
                    l,
                    "Send it again to see the result.",
                    "Nəticəni görmək üçün yenidən göndərin.",
                    "Отправьте ещё раз, чтобы увидеть результат.",
                )
            };
            let op = op_label(op, l);
            (
                "uncertain",
                t!(
                    l,
                    "{name} {op}: result uncertain. The command was sent, then no result came ({e}). {next}",
                    "{name} {op}: nəticə bəlli deyil. Əmr göndərildi, sonra nəticə gəlmədi ({e}). {next}",
                    "{name} {op}: результат неизвестен. Команда отправлена, но результат не пришёл ({e}). {next}",
                ),
            )
        }
    }
}

pub(crate) fn reject_text(reason: Reject, l: Lang) -> &'static str {
    match reason {
        Reject::Expired | Reject::ClockSkew => ts!(
            l,
            "its clock and the clock of this computer differ by more than 30 seconds. \
             Check the clock on both devices",
            "onun saatı ilə bu kompüterin saatı 30 saniyədən çox fərqlənir. \
             Hər iki cihazın saatını yoxlayın",
            "его часы и часы этого компьютера расходятся больше чем на 30 секунд. \
             Проверьте часы на обоих устройствах",
        ),
        Reject::BadNonce => ts!(
            l,
            "the connection changed before the command arrived. Send it again",
            "əmr çatmazdan əvvəl bağlantı dəyişdi. Əmri yenidən göndərin",
            "соединение сменилось до прихода команды. Отправьте её ещё раз",
        ),
        Reject::WrongTarget => ts!(
            l,
            "the command names another device or owner",
            "əmr başqa cihaza və ya sahibə aiddir",
            "команда указывает другое устройство или владельца",
        ),
        Reject::Malformed => ts!(
            l,
            "the command is not valid",
            "əmr düzgün deyil",
            "команда недействительна",
        ),
    }
}

/// The outcome word for the Mini App and the reply text for one result (ADR 0006, "One state table").
/// `display` is the device's newest display report, for the agent's `Display:` line.
pub(crate) fn describe(
    name: &str,
    r: &OpResult,
    display: Option<&DisplayInfo>,
    l: Lang,
) -> (&'static str, String) {
    if let Some(said) = crate::action::describe(name, r, l) {
        return said;
    }
    let op = op_label(r.op, l);
    match &r.state {
        OpState::Completed { output: Some(out) }
            if matches!(r.op, Op::FilePut(_)) && out.starts_with("saved ") =>
        {
            let file = shown_text(&out["saved ".len()..]);
            let folder = match r.op {
                Op::FilePut(offer) => offer.folder,
                _ => devicemesh_protocol::Folder::Downloads,
            };
            let place = crate::folders::folder_name(l, folder);
            (
                "ok",
                t!(
                    l,
                    "{name}: the file is saved in the {place} folder as {file}.",
                    "{name}: fayl {place} qovluğunda {file} adı ilə saxlanıldı.",
                    "{name}: файл сохранён в папке «{place}» как {file}.",
                ),
            )
        }
        OpState::Completed { output: Some(out) }
            if r.op.file_to_get().is_some() && out.starts_with("sent ") =>
        {
            let Some((folder, file)) = r.op.file_to_get() else {
                unreachable!()
            };
            let place = crate::folders::folder_name(l, folder);
            (
                "ok",
                t!(
                    l,
                    "{name}: {file} from the {place} folder.",
                    "{name}: {place} qovluğundan {file}.",
                    "{name}: {file} из папки «{place}».",
                ),
            )
        }
        OpState::Completed { output: Some(out) } if r.op.is_screenshot() => {
            let size = crate::shot::screen_size(out)
                .map(|(w, h)| format!(", {w} × {h}"))
                .unwrap_or_default();
            (
                "ok",
                t!(
                    l,
                    "{name}: the screen{size}.",
                    "{name}: ekranın şəkli{size}.",
                    "{name}: снимок экрана{size}.",
                ),
            )
        }
        OpState::Completed { output: Some(out) } => {
            let out = crate::agent_text::output(r.op, &shown_text(out), display, l);
            ("ok", format!("{name} {op}:\n{out}"))
        }
        OpState::Completed { output: None } => (
            "ok",
            t!(
                l,
                "{name} {op}: completed.",
                "{name} {op}: tamamlandı.",
                "{name} {op}: выполнено.",
            ),
        ),
        OpState::Failed { reason } => {
            let reason = crate::agent_text::reason(&shown_text(reason), l);
            (
                "failed",
                t!(
                    l,
                    "{name} {op} failed: {reason}",
                    "{name} {op} alınmadı: {reason}",
                    "{name} {op}: ошибка: {reason}",
                ),
            )
        }
        OpState::Rejected { reason } => {
            let why = reject_text(*reason, l);
            (
                "rejected",
                t!(
                    l,
                    "{name} rejected {op}: {why}.",
                    "{name} {op} əmrini rədd etdi: {why}.",
                    "{name} отклонило {op}: {why}.",
                ),
            )
        }
        OpState::Executing if r.op == Op::Shutdown => (
            "executing",
            t!(
                l,
                "{name} shutdown: started. The device goes offline, as expected.",
                "{name} söndürmə: başladı. Gözlənildiyi kimi, cihaz şəbəkədən çıxır.",
                "{name} выключение: началось. Устройство уходит из сети, как и ожидалось.",
            ),
        ),
        OpState::Executing => (
            "executing",
            t!(
                l,
                "{name} {op}: started. I report the result after the device starts again.",
                "{name} {op}: başladı. Cihaz yenidən açıldıqdan sonra nəticəni bildirəcəyəm.",
                "{name} {op}: началось. Я сообщу результат после запуска устройства.",
            ),
        ),
        OpState::Accepted => (
            "executing",
            t!(
                l,
                "{name} {op}: accepted.",
                "{name} {op}: qəbul edildi.",
                "{name} {op}: принято.",
            ),
        ),
        OpState::KeyRotated { .. } => (
            "ok",
            t!(
                l,
                "{name} {op}: done.",
                "{name} {op}: icra edildi.",
                "{name} {op}: готово."
            ),
        ),
        OpState::Interrupted => (
            "failed",
            t!(
                l,
                "{name} {op} failed: the agent restarted, the machine did not.",
                "{name} {op} alınmadı: yalnız agent yenidən başladı, kompüter isə yox.",
                "{name} {op}: ошибка: перезапустился агент, а не компьютер.",
            ),
        ),
        OpState::Uncertain if r.op.is_power() => (
            "uncertain",
            t!(
                l,
                "{name} {op}: result uncertain. The device started again, \
                 maybe not because of this command.",
                "{name} {op}: nəticə bəlli deyil. Cihaz yenidən açıldı, amma bu, bu əmrə görə \
                 olmaya da bilər.",
                "{name} {op}: результат неизвестен. Устройство снова запустилось, \
                 но, возможно, не из-за этой команды.",
            ),
        ),
        OpState::Uncertain => (
            "uncertain",
            t!(
                l,
                "{name} {op}: result uncertain. The agent stopped while it ran the command.",
                "{name} {op}: nəticə bəlli deyil. Agent əmri icra edərkən dayandı.",
                "{name} {op}: результат неизвестен. Агент остановился во время выполнения команды.",
            ),
        ),
    }
}

pub(crate) fn update_usage(l: Lang) -> &'static str {
    ts!(
        l,
        "Send /update NAME X.Y.Z, for example /update laptop 1.1.3. \
         The version is a release in devicemesh-releases.",
        "/update AD X.Y.Z göndərin, məsələn: /update laptop 1.1.3. Versiya \
         devicemesh-releases-dəki buraxılışlardan biri olmalıdır.",
        "Отправьте /update ИМЯ X.Y.Z, например /update laptop 1.1.3. \
         Версия — это выпуск в devicemesh-releases.",
    )
}

/// `NAME X.Y.Z [confirm]` as the update operation and `NAME [confirm]`, the form of the other
/// commands that ask first.
pub(crate) fn update_arg(arg: &str) -> Option<(Op, String)> {
    let arg = arg.trim();
    let (rest, confirm) = match arg.strip_suffix(" confirm") {
        Some(rest) => (rest.trim_end(), " confirm"),
        None => (arg, ""),
    };
    let (name, version) = rest.rsplit_once(char::is_whitespace)?;
    let version = devicemesh_release::Version::parse(version)?;
    Some((Op::Update(version), format!("{}{confirm}", name.trim_end())))
}

pub(crate) fn op_name(op: Op) -> &'static str {
    match op {
        Op::Status => "status",
        Op::Uptime => "uptime",
        Op::NetDiag => "netdiag",
        Op::PublicIp => "publicip",
        Op::Restart => "restart",
        Op::Shutdown => "shutdown",
        Op::RotateKey => "rotatekey",
        Op::Update(_) => "update",
        Op::DesktopGrant(_) => "desktop",
        Op::DesktopStop => "desktop stop",
        Op::SetRelay(_) => "setrelay",
        Op::Unpair => "delete",
        Op::FilePut(_) => "file",
        Op::FileList | Op::FileListIn(_) => "files",
        Op::FileGet(_) | Op::FileGetIn(_) => "getfile",
        Op::FileGrant(_) => "filegrant",
        Op::FileSendTo(_) => "sendfile",
        Op::Screenshot | Op::ScreenshotOf(_) => "screenshot",
        Op::ActionList => "actions",
        Op::RunAction(_) => "action",
        Op::ActionOutput(..) => "action output",
        Op::Wake { .. } => "wake",
    }
}

/// The operation's name in a text: the command name in English, a word in the others.
pub(crate) fn op_label(op: Op, l: Lang) -> &'static str {
    match l {
        Lang::En => op_name(op),
        Lang::Az => match op {
            Op::Status => "vəziyyət",
            Op::Uptime => "işləmə müddəti",
            Op::NetDiag => "şəbəkə yoxlanışı",
            Op::PublicIp => "açıq IP",
            Op::Restart => "yenidən başlatma",
            Op::Shutdown => "söndürmə",
            Op::RotateKey => "yeni açar",
            Op::Update(_) => "yeniləmə",
            Op::DesktopGrant(_) => "uzaq masaüstü",
            Op::DesktopStop => "sessiyanın bitməsi",
            Op::SetRelay(_) => "relay",
            Op::Unpair => "silinmə",
            Op::FilePut(_) => "fayl",
            Op::FileList | Op::FileListIn(_) => "fayllar",
            Op::FileGet(_) | Op::FileGetIn(_) => "faylın alınması",
            Op::FileGrant(_) => "fayl icazəsi",
            Op::FileSendTo(_) => "cihaza fayl göndərmə",
            Op::Screenshot | Op::ScreenshotOf(_) => "ekran şəkli",
            Op::ActionList => "hazır əməliyyatlar",
            Op::RunAction(_) => "hazır əməliyyat",
            Op::ActionOutput(..) => "hazır əməliyyatın tam çıxışı",
            Op::Wake { .. } => "Wake-on-LAN siqnalı",
        },
        Lang::Ru => match op {
            Op::Status => "состояние",
            Op::Uptime => "время работы",
            Op::NetDiag => "проверка сети",
            Op::PublicIp => "публичный IP",
            Op::Restart => "перезагрузка",
            Op::Shutdown => "выключение",
            Op::RotateKey => "новый ключ",
            Op::Update(_) => "обновление",
            Op::DesktopGrant(_) => "удалённый рабочий стол",
            Op::DesktopStop => "завершение сеанса",
            Op::SetRelay(_) => "relay",
            Op::Unpair => "удаление",
            Op::FilePut(_) => "файл",
            Op::FileList | Op::FileListIn(_) => "файлы",
            Op::FileGet(_) | Op::FileGetIn(_) => "получить файл",
            Op::FileGrant(_) => "разрешение на файл",
            Op::FileSendTo(_) => "файл на устройство",
            Op::Screenshot | Op::ScreenshotOf(_) => "снимок экрана",
            Op::ActionList => "готовые действия",
            Op::RunAction(_) => "готовое действие",
            Op::ActionOutput(..) => "полный вывод действия",
            Op::Wake { .. } => "сигнал Wake-on-LAN",
        },
    }
}

/// "screen" or "no screen" for a device line, in the chat's language.
pub(crate) fn screen_marker(info: &DisplayInfo, l: Lang) -> Option<&'static str> {
    let has = info.marker()? == "screen";
    Some(match (has, l) {
        (true, Lang::En) => "screen",
        (true, Lang::Az) => "ekran var",
        (true, Lang::Ru) => "есть экран",
        (false, Lang::En) => "no screen",
        (false, Lang::Az) => "ekran yoxdur",
        (false, Lang::Ru) => "нет экрана",
    })
}

/// `Remote desktop: on` or `off`, in the chat's language.
pub(crate) fn remote_desktop_line(info: &DisplayInfo, l: Lang) -> &'static str {
    match (info.remote_desktop, l) {
        (true, Lang::En) => "Remote desktop: on",
        (true, Lang::Az) => "Uzaq masaüstü: açıq",
        (true, Lang::Ru) => "Удалённый рабочий стол: включён",
        (false, Lang::En) => "Remote desktop: off",
        (false, Lang::Az) => "Uzaq masaüstü: bağlı",
        (false, Lang::Ru) => "Удалённый рабочий стол: выключен",
    }
}

/// The text after `Display: `, one line, in the chat's language. The English text is the
/// protocol's own [`DisplayInfo::summary`].
pub(crate) fn display_summary(info: &DisplayInfo, l: Lang) -> String {
    if l == Lang::En {
        return info.summary();
    }
    let az = l == Lang::Az;
    let pick = |a: &'static str, r: &'static str| if az { a } else { r };
    if !info.sessions.is_empty() {
        let list: Vec<String> = info.sessions.iter().map(|s| session_text(s, az)).collect();
        let n = info.sessions.len();
        let what = if az {
            "ekranlı sessiya"
        } else {
            ru_plural(n, "сеанс", "сеанса", "сеансов")
        };
        let tail = if az { "" } else { " с экраном" };
        return format!("{n} {what}{tail} ({})", list.join("; "));
    }
    if info.headless {
        return pick(
            "yoxdur (ekransız cihaz: qrafik sessiya, qrafik qurğu və monitor yoxdur)",
            "нет (без экрана: нет графического сеанса, видеоустройства и монитора)",
        )
        .into();
    }
    let why = if info.remote_desktop {
        pick(
            "hazırda köməkçisi olan qrafik sessiya yoxdur",
            "сейчас нет графического сеанса с помощником",
        )
    } else {
        pick(
            "uzaq masaüstü bağlı olduğu üçün sessiyalar məlum deyil",
            "сеансы неизвестны, потому что удалённый рабочий стол выключен",
        )
    };
    let count = |n: Option<u32>| {
        n.map_or(pick("naməlum", "неизвестно").into(), |n| {
            n.to_string()
        })
    };
    match (info.drm_cards, info.connected_outputs) {
        (None, None) => why.into(),
        (cards, outputs) => format!(
            "{why}; {} {}, {} {}",
            pick("qrafik qurğular:", "видеоустройств:"),
            count(cards),
            pick("qoşulu monitorlar:", "подключённых мониторов:"),
            count(outputs)
        ),
    }
}

/// One session of [`display_summary`] in Azerbaijani (`az`) or Russian.
fn session_text(s: &DisplaySession, az: bool) -> String {
    let kind = s.kind.name();
    let pick = |a: &'static str, r: &'static str| if az { a } else { r };
    match (s.monitors, s.largest) {
        (0, _) if s.kind == DisplayKind::Wayland => format!(
            "{kind}: {}",
            pick(
                "ekranlar cihazda seçilir",
                "экраны выбираются на устройстве"
            )
        ),
        (0, _) => format!(
            "{kind}: {}",
            pick("monitor bildirilməyib", "монитор не указан")
        ),
        (n, Some(z)) => format!(
            "{kind}: {n} {}, {} {}x{}",
            monitors(n, az),
            pick("ən böyüyü", "крупнейший"),
            z.width,
            z.height
        ),
        (n, None) => format!("{kind}: {n} {}", monitors(n, az)),
    }
}

/// "monitor" after a count, in Azerbaijani (`az`) or Russian.
fn monitors(n: u32, az: bool) -> &'static str {
    if az {
        "monitor"
    } else {
        ru_plural(n as usize, "монитор", "монитора", "мониторов")
    }
}

/// The Russian noun form for a count: 1 сеанс, 2 сеанса, 5 сеансов, 11 сеансов, 21 сеанс.
pub(crate) fn ru_plural(
    n: usize,
    one: &'static str,
    few: &'static str,
    many: &'static str,
) -> &'static str {
    match (n % 10, n % 100) {
        (1, r) if r != 11 => one,
        (2..=4, r) if !(12..=14).contains(&r) => few,
        _ => many,
    }
}

/// "5 min ago". 0 is "never".
pub(crate) fn ago(now_ms: u64, at: u64, l: Lang) -> String {
    if at == 0 {
        return ts!(l, "never", "heç vaxt", "никогда").into();
    }
    let s = now_ms.saturating_sub(at) / 1000;
    let (m, h, d) = (s / 60, s / 3600, s / 86_400);
    match s {
        0..60 => ts!(l, "just now", "indicə", "только что").into(),
        60..3600 => t!(l, "{m} min ago", "{m} dəq əvvəl", "{m} мин назад"),
        3600..86_400 => t!(l, "{h} h ago", "{h} saat əvvəl", "{h} ч назад"),
        _ => t!(l, "{d} days ago", "{d} gün əvvəl", "{d} дн назад"),
    }
}

/// The outcome word of a result ("ok", "failed") in a text.
pub(crate) fn outcome_label(outcome: &str, l: Lang) -> &str {
    match (outcome, l) {
        (o, Lang::En) => o,
        ("ok", Lang::Az) => "uğurlu",
        ("failed", Lang::Az) => "alınmadı",
        ("rejected", Lang::Az) => "rədd edildi",
        ("unreachable", Lang::Az) => "əlçatan deyil",
        ("uncertain", Lang::Az) => "bəlli deyil",
        ("executing", Lang::Az) => "icra olunur",
        ("ok", Lang::Ru) => "успешно",
        ("failed", Lang::Ru) => "ошибка",
        ("rejected", Lang::Ru) => "отклонено",
        ("unreachable", Lang::Ru) => "недоступно",
        ("uncertain", Lang::Ru) => "неизвестно",
        ("executing", Lang::Ru) => "выполняется",
        (o, _) => o,
    }
}

/// The name the bot shows for a device: the owner's own name (`/rename`), else the agent's alias.
pub(crate) fn alias(d: &DeviceRecord) -> String {
    match &d.name {
        Some(name) => shown(name),
        None => agent_alias(d),
    }
}

/// The alias the agent reported at pairing.
pub(crate) fn agent_alias(d: &DeviceRecord) -> String {
    d.alias.as_ref().map_or("?".into(), |f| shown(&f.value))
}

/// The longest name `/rename` takes, as [`shown`] shows at most this many characters.
pub(crate) const MAX_NAME: usize = 32;
/// The longest group label `/group` takes.
pub(crate) const MAX_GROUP: usize = 16;

/// A name or label the owner typed, with its spaces made single, if [`shown`] would show it
/// unchanged and it has at most `max` characters. None: empty, too long or a character that
/// is not plain.
pub(crate) fn plain_label(text: &str, max: usize) -> Option<String> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let fits = !text.is_empty() && text.chars().count() <= max;
    (fits && shown(&text) == text).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::{plain_label, ru_plural, shown};

    #[test]
    fn a_label_must_be_plain_and_short() {
        assert_eq!(plain_label("  Home   PC ", 32).as_deref(), Some("Home PC"));
        assert_eq!(plain_label("İş", 16).as_deref(), Some("İş"));
        assert_eq!(plain_label("", 32), None);
        assert_eq!(plain_label("a<b>", 32), None);
        assert_eq!(plain_label("/start", 32), None);
        assert_eq!(plain_label("\u{202e}x", 32), None);
        assert_eq!(plain_label(&"x".repeat(17), 16), None);
        assert_eq!(
            plain_label(&"x".repeat(16), 16).as_deref(),
            Some("xxxxxxxxxxxxxxxx")
        );
    }

    #[test]
    fn russian_counts_take_the_right_noun_form() {
        let form = |n| ru_plural(n, "сеанс", "сеанса", "сеансов");
        assert_eq!(form(1), "сеанс");
        assert_eq!(form(2), "сеанса");
        assert_eq!(form(5), "сеансов");
        assert_eq!(form(11), "сеансов");
        assert_eq!(form(12), "сеансов");
        assert_eq!(form(21), "сеанс");
        assert_eq!(form(24), "сеанса");
    }

    #[test]
    fn a_slash_inside_a_name_is_kept_but_not_first() {
        assert_eq!(shown("tabriz/macbook"), "tabriz/macbook");
        assert_eq!(shown("/start"), "?start");
        assert_eq!(shown("a\nb\u{202e}c"), "a?b?c");
    }
}
