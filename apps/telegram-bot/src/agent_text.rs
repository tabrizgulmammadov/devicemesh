//! The agent's English output in the chat's language. Every agent, old ones too, writes its
//! results in English, so the bot rewrites the lines it knows. A line it does not know stays as
//! the agent wrote it, so nothing is lost when a new agent adds a line.

use crate::i18n::Lang;
use crate::text::display_summary;
use devicemesh_protocol::{DisplayInfo, Op};

/// The output of a completed operation, line by line. `display` is the device's newest display
/// report: when the agent's `Display:` line is that report, the bot's own words replace it.
/// An agent since 1.10.0 names each disk (`Disk C: ...`) and repeats the main one first as
/// `Disk: ...` for older bots: that line is left out then.
pub(crate) fn output(op: Op, out: &str, display: Option<&DisplayInfo>, l: Lang) -> String {
    let named = |line: &str| {
        line.trim()
            .strip_prefix("Disk ")
            .and_then(crate::health::named_disk)
            .is_some()
    };
    let lines: Vec<&str> = if out.split('\n').any(named) {
        out.split('\n')
            .filter(|line| !line.trim_start().starts_with("Disk:"))
            .collect()
    } else if l == Lang::En {
        return out.to_owned();
    } else {
        out.split('\n').collect()
    };
    if l == Lang::En {
        return lines.join("\n");
    }
    lines
        .into_iter()
        .map(|line| line_text(op, line, display, l).unwrap_or_else(|| line.to_owned()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The reason of a failed operation. Only reasons a person can act on are known.
pub(crate) fn reason(reason: &str, l: Lang) -> String {
    if l == Lang::En {
        return reason.to_owned();
    }
    let known = match reason {
        "another update is running" => Some(ts!(
            l,
            "",
            "başqa yeniləmə hələ gedir",
            "уже идёт другое обновление"
        )),
        "no release file is built for this device" => Some(ts!(
            l,
            "",
            "bu cihaz üçün buraxılış faylı yoxdur",
            "для этого устройства нет файла выпуска"
        )),
        "devicemesh-agent was not installed from a release package" => Some(ts!(
            l,
            "",
            "agent buraxılış paketindən quraşdırılmayıb",
            "агент установлен не из пакета выпуска"
        )),
        "another key rotation is still sending its result" => Some(ts!(
            l,
            "",
            "əvvəlki açar dəyişməsinin nəticəsi hələ göndərilir",
            "результат прошлой смены ключа ещё отправляется"
        )),
        "no STUN server configured and no public IPv6" => Some(ts!(
            l,
            "",
            "STUN serveri təyin olunmayıb və açıq IPv6 ünvanı yoxdur",
            "STUN-сервер не задан и публичного IPv6 нет"
        )),
        "remote desktop is off on this device" => Some(ts!(
            l,
            "",
            "bu cihazda uzaq masaüstü söndürülüb",
            "на этом устройстве выключен удалённый рабочий стол"
        )),
        "no graphical session: nobody is signed in on a screen, or the desktop helper does not run" => {
            Some(ts!(
                l,
                "",
                "qrafik sessiya yoxdur: ya ekranda heç kim hesaba daxil olmayıb, ya da masaüstü \
                 köməkçisi işləmir",
                "графического сеанса нет: на экране никто не вошёл в систему, или помощник рабочего \
                 стола не запущен"
            ))
        }
        "only the sign-in screen is there, and this device asks before it shares the screen" => {
            Some(ts!(
                l,
                "",
                "ekranda yalnız giriş pəncərəsi var, bu cihaz isə ekranı paylaşmazdan əvvəl icazə \
                 soruşur",
                "на экране только окно входа, а это устройство спрашивает разрешение, прежде чем \
                 показать экран"
            ))
        }
        "a desktop session already runs" => Some(ts!(
            l,
            "",
            "uzaq masaüstü sessiyası artıq gedir",
            "сеанс удалённого рабочего стола уже идёт"
        )),
        "the desktop helper stopped before the picture was taken" => Some(ts!(
            l,
            "",
            "masaüstü köməkçisi şəkli çəkmədən dayandı",
            "помощник рабочего стола остановился до снимка"
        )),
        "no picture came from the desktop helper in 75 seconds" => Some(ts!(
            l,
            "",
            "masaüstü köməkçisi 75 saniyə ərzində şəkil göndərmədi",
            "помощник рабочего стола не прислал снимок за 75 секунд"
        )),
        "the picture of the screen is too large" => Some(ts!(
            l,
            "",
            "ekranın şəkli çox böyükdür",
            "снимок экрана слишком большой"
        )),
        "the person at the device said no" => Some(ts!(
            l,
            "",
            "cihazın yanındakı şəxs icazə vermədi",
            "человек у устройства отказал"
        )),
        "nobody answered the question at the device in 30 seconds" => Some(ts!(
            l,
            "",
            "cihazdakı suala 30 saniyə ərzində heç kim cavab vermədi",
            "на вопрос на устройстве никто не ответил за 30 секунд"
        )),
        "the person at the device stopped it" => Some(ts!(
            l,
            "",
            "cihazın yanındakı şəxs onu dayandırdı",
            "человек у устройства остановил его"
        )),
        "it was stopped from Telegram" => Some(ts!(
            l,
            "",
            "Telegram-dan dayandırıldı",
            "его остановили из Telegram"
        )),
        "this desktop has no screen sharing portal" => Some(ts!(
            l,
            "",
            "bu masaüstündə ekranı paylaşmaq üçün portal yoxdur",
            "у этого рабочего стола нет портала для показа экрана"
        )),
        "that screen is not there now: the monitors or the sign-ins changed; ask for the screenshot again" => {
            Some(ts!(
                l,
                "",
                "həmin ekran indi yoxdur: monitorlar və ya daxil olan istifadəçilər dəyişib. \
                 Ekran şəklini yenidən istəyin",
                "этого экрана сейчас нет: изменились мониторы или вошедшие пользователи. \
                 Запросите снимок ещё раз"
            ))
        }
        _ => None,
    };
    if let Some(text) = known {
        return text.to_owned();
    }
    if let Some(rest) = reason.strip_prefix("no answer: ") {
        return t!(l, "", "cavab gəlmədi: {rest}", "ответа нет: {rest}");
    }
    if let Some(text) = folder_reason(reason, l) {
        return text;
    }
    if let Some(size) = reason
        .strip_prefix("all screens together are too large for one picture (")
        .and_then(|r| r.strip_suffix("); take one screen at a time"))
    {
        return t!(
            l,
            "",
            "bütün ekranlar birlikdə bir şəkil üçün çox böyükdür ({size}). Ekranları bir-bir çəkin",
            "все экраны вместе слишком велики для одного снимка ({size}). Снимайте экраны по одному",
        );
    }
    if let Some((version, running)) = reason
        .strip_prefix("version ")
        .and_then(|r| r.split_once(" is not newer than "))
    {
        return t!(
            l,
            "",
            "{version} versiyası işləyən {running} versiyasından yeni deyil",
            "версия {version} не новее работающей {running}",
        );
    }
    reason.to_owned()
}

/// The reasons about folders other than Downloads (agent 1.9.0); None for another reason.
fn folder_reason(reason: &str, l: Lang) -> Option<String> {
    use devicemesh_protocol::Folder;
    let named = |title: &str| Folder::parse(title).map(|f| crate::folders::folder_name(l, f));
    if reason
        == "the desktop helper on the device is older than the agent and knows only Downloads; sign out and in, or restart the device"
    {
        return Some(
            ts!(
                l,
                "",
                "cihazdakı masaüstü köməkçisi agentdən köhnədir və yalnız Downloads qovluğunu \
                 tanıyır; hesabdan çıxıb yenidən daxil olun və ya cihazı yenidən başladın",
                "помощник рабочего стола на устройстве старее агента и знает только «Загрузки»; \
                 выйдите из системы и войдите снова или перезагрузите устройство"
            )
            .to_owned(),
        );
    }
    // Agents from 1.10.0 say "uses": the setting covers files that come there too.
    if let Some(folder) = reason
        .strip_prefix(
            "this device uses only Downloads: extra_folders = false in its config.toml turns ",
        )
        .and_then(|r| r.strip_suffix(" off"))
        .and_then(named)
    {
        return Some(t!(
            l,
            "",
            "bu cihaz yalnız Downloads qovluğundan istifadə edir: onun config.toml faylındakı \
             extra_folders = false sətri {folder} qovluğunu bağlayır",
            "это устройство использует только «Загрузки»: строка extra_folders = false в его \
             config.toml закрывает папку «{folder}»",
        ));
    }
    if let Some(folder) = reason
        .strip_prefix(
            "this device lists only Downloads: extra_folders = false in its config.toml turns ",
        )
        .and_then(|r| r.strip_suffix(" off"))
        .and_then(named)
    {
        return Some(t!(
            l,
            "",
            "bu cihaz yalnız Downloads qovluğunu göstərir: onun config.toml faylındakı \
             extra_folders = false sətri {folder} qovluğunu bağlayır",
            "это устройство показывает только «Загрузки»: строка extra_folders = false в его \
             config.toml закрывает папку «{folder}»",
        ));
    }
    if let Some(folder) = reason
        .strip_prefix("this user has no ")
        .and_then(|r| r.strip_suffix(" folder"))
        .and_then(named)
    {
        return Some(t!(
            l,
            "",
            "bu istifadəçinin {folder} qovluğu yoxdur",
            "у этого пользователя нет папки «{folder}»",
        ));
    }
    if let Some((name, folder)) = reason.rsplit_once(" is not in ")
        && let Some(folder) = named(folder)
    {
        return Some(t!(
            l,
            "",
            "{name} faylı {folder} qovluğunda yoxdur",
            "{name} нет в папке «{folder}»",
        ));
    }
    None
}

/// One known line in the chat's language; None for a line the bot does not know.
fn line_text(op: Op, line: &str, display: Option<&DisplayInfo>, l: Lang) -> Option<String> {
    let none = |v: &str| match v {
        "none" => ts!(l, "", "yoxdur", "нет").to_owned(),
        "unknown" => ts!(l, "", "naməlum", "неизвестно").to_owned(),
        v => v.to_owned(),
    };
    if let Some(alias) = line.strip_suffix(": online")
        && op == Op::Status
    {
        return Some(t!(l, "", "{alias}: onlayndır", "{alias}: в сети"));
    }
    if let Some(os) = line.strip_prefix("OS: ") {
        return Some(t!(l, "", "Əməliyyat sistemi: {os}", "ОС: {os}"));
    }
    if let Some(v) = line.strip_prefix("Agent: ") {
        return Some(t!(l, "", "Agent versiyası: {v}", "Версия агента: {v}"));
    }
    if let Some(up) = line.strip_prefix("Uptime: ") {
        let up = duration(up, l).unwrap_or_else(|| none(up));
        return Some(t!(l, "", "İşləmə müddəti: {up}", "Время работы: {up}"));
    }
    if let Some((used, total)) = line
        .strip_prefix("Memory: ")
        .and_then(|r| r.strip_suffix(" GB in use"))
        .and_then(|r| r.split_once(" of "))
    {
        return Some(t!(
            l,
            "",
            "Yaddaş: {total} GB-dan {used} GB istifadədədir",
            "Память: занято {used} из {total} ГБ",
        ));
    }
    if let Some((free, total)) = line
        .strip_prefix("Disk: ")
        .and_then(|r| r.strip_suffix(" GB"))
        .and_then(|r| r.split_once(" GB free of "))
    {
        return Some(t!(
            l,
            "",
            "Disk: {total} GB-dan {free} GB boşdur",
            "Диск: свободно {free} из {total} ГБ",
        ));
    }
    // Agents since 1.10.0.
    if let Some((disk, free, total)) = line
        .strip_prefix("Disk ")
        .and_then(crate::health::named_disk)
    {
        let (free, total) = (free.trim(), total.trim());
        let disk = crate::health::disk_head(&disk);
        return Some(t!(
            l,
            "",
            "Disk {disk} {total} GB-dan {free} GB boşdur",
            "Диск {disk} свободно {free} из {total} ГБ",
        ));
    }
    if let Some(n) = line
        .strip_prefix("CPU: ")
        .and_then(|r| r.strip_suffix("% in use"))
    {
        return Some(t!(
            l,
            "",
            "Prosessor: {n}% istifadədədir",
            "Процессор: занято {n}%",
        ));
    }
    if let Some((n, power)) = line
        .strip_prefix("Battery: ")
        .and_then(|r| r.split_once('%'))
    {
        use crate::health::Power;
        let power = match Power::parse(power.trim())? {
            Power::Unknown => "",
            Power::Charging => ts!(l, "", " (doldurulur)", " (заряжается)"),
            Power::OnBattery => ts!(l, "", " (batareyadan işləyir)", " (работает от батареи)"),
            Power::Full => ts!(l, "", " (doludur)", " (заряжена)"),
            Power::PluggedIn => ts!(
                l,
                "",
                " (elektrikə qoşulub, doldurulmur)",
                " (от сети, не заряжается)"
            ),
        };
        return Some(t!(l, "", "Batareya: {n}%{power}", "Батарея: {n}%{power}"));
    }
    if let Some(n) = line.strip_prefix("Addresses: ") {
        return Some(t!(l, "", "Ünvanlar: {n}", "Адресов: {n}"));
    }
    if let Some(summary) = line.strip_prefix("Display: ") {
        let summary = match display {
            Some(info) if info.summary() == summary => display_summary(info, l),
            _ => summary.to_owned(),
        };
        return Some(t!(l, "", "Ekran: {summary}", "Экран: {summary}"));
    }
    match line {
        "Remote desktop: on" => {
            return Some(
                ts!(
                    l,
                    "",
                    "Uzaq masaüstü: açıq",
                    "Удалённый рабочий стол: включён"
                )
                .into(),
            );
        }
        "Remote desktop: off" => {
            return Some(
                ts!(
                    l,
                    "",
                    "Uzaq masaüstü: bağlı",
                    "Удалённый рабочий стол: выключен"
                )
                .into(),
            );
        }
        "Relay: off" => return Some(ts!(l, "", "Relay: bağlı", "Relay: выключен").into()),
        "relay off" => return Some(ts!(l, "", "Relay söndürüldü.", "Relay выключен.").into()),
        "unpaired" => return Some(ts!(l, "", "Cihaz silindi.", "Устройство удалено.").into()),
        _ => {}
    }
    if let Some((up, boot)) = line
        .strip_prefix("Up ")
        .and_then(|r| r.strip_suffix(")."))
        .and_then(|r| r.split_once(" (boot at Unix time "))
    {
        let up = duration(up, l)?;
        let boot = utc_time(boot.parse().ok()?);
        return Some(t!(
            l,
            "",
            "İşləmə müddəti: {up}. Açılış vaxtı: {boot} UTC.",
            "Время работы: {up}. Включён: {boot} UTC.",
        ));
    }
    if let Some(bound) = line.strip_prefix("Bound: ") {
        let bound = none(bound);
        return Some(t!(
            l,
            "",
            "Dinlənilən ünvanlar: {bound}",
            "Прослушиваемые адреса: {bound}"
        ));
    }
    if let Some(direct) = line.strip_prefix("Direct addresses: ") {
        let direct = none(direct);
        return Some(t!(
            l,
            "",
            "Birbaşa ünvanlar: {direct}",
            "Прямые адреса: {direct}"
        ));
    }
    if let Some(v4) = line.strip_prefix("IPv4: ") {
        let v4 = match v4.strip_suffix(')').and_then(|r| r.split_once(" (from ")) {
            Some((ip, server)) => t!(l, "", "{ip} (server: {server})", "{ip} (сервер: {server})"),
            None => none(v4),
        };
        return Some(format!("IPv4: {v4}"));
    }
    if let Some(v6) = line.strip_prefix("IPv6: ") {
        return Some(format!("IPv6: {}", none(v6)));
    }
    if let Some(v) = line.strip_prefix("already runs ") {
        return Some(t!(
            l,
            "",
            "Artıq {v} versiyası işləyir.",
            "Уже работает версия {v}."
        ));
    }
    if let Some(v) = line
        .strip_prefix("installing ")
        .and_then(|r| r.strip_suffix("; the agent restarts when the installer is done"))
    {
        return Some(t!(
            l,
            "",
            "{v} versiyası quraşdırılır. Quraşdırma bitəndə agent yenidən başlayacaq.",
            "Устанавливается версия {v}. Агент перезапустится, когда установка закончится.",
        ));
    }
    None
}

/// `3 d 4 h 5 m` (the agent's duration) in the chat's language; None for another text.
fn duration(text: &str, l: Lang) -> Option<String> {
    let words: Vec<&str> = text.split(' ').collect();
    if words.is_empty() || !words.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::new();
    for pair in words.chunks(2) {
        let n: u64 = pair[0].parse().ok()?;
        let unit = match pair[1] {
            "d" => ts!(l, "d", "gün", "д"),
            "h" => ts!(l, "h", "saat", "ч"),
            "m" => ts!(l, "m", "dəq", "мин"),
            _ => return None,
        };
        out.push(format!("{n} {unit}"));
    }
    Some(out.join(" "))
}

/// `2026-12-31 09:41` for seconds since 1970 (UTC). The civil date is Howard Hinnant's
/// `civil_from_days`.
fn utc_time(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let (hour, minute) = (secs % 86_400 / 3_600, secs % 3_600 / 60);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year}-{month:02}-{day:02} {hour:02}:{minute:02}")
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    const STATUS: &str = "PC: online\nOS: Windows 11 Pro\nAgent: 1.8.0\nUptime: 2 d 3 h 4 m\n\
        Memory: 6.1 of 16.0 GB in use\nDisk: 120.4 GB free of 500.1 GB\nAddresses: 3\n\
        Display: no graphical session with a helper now\nRemote desktop: on";

    #[test]
    fn english_stays_as_the_agent_wrote_it() {
        assert_eq!(output(Op::Status, STATUS, None, Lang::En), STATUS);
        assert_eq!(
            reason("another update is running", Lang::En),
            "another update is running"
        );
    }

    #[test]
    fn status_reads_in_azerbaijani() {
        let info = DisplayInfo {
            remote_desktop: true,
            ..DisplayInfo::default()
        };
        let az = output(Op::Status, STATUS, Some(&info), Lang::Az);
        assert_eq!(
            az,
            "PC: onlayndır\nƏməliyyat sistemi: Windows 11 Pro\nAgent versiyası: 1.8.0\n\
             İşləmə müddəti: 2 gün 3 saat 4 dəq\nYaddaş: 16.0 GB-dan 6.1 GB istifadədədir\n\
             Disk: 500.1 GB-dan 120.4 GB boşdur\nÜnvanlar: 3\n\
             Ekran: hazırda köməkçisi olan qrafik sessiya yoxdur\nUzaq masaüstü: açıq"
        );
        let ru = output(Op::Status, STATUS, None, Lang::Ru);
        assert!(ru.contains("Время работы: 2 д 3 ч 4 мин"), "{ru}");
        assert!(ru.contains("Память: занято 6.1 из 16.0 ГБ"), "{ru}");
    }

    #[test]
    fn each_disk_of_an_agent_since_1_10_0_reads_in_its_own_line() {
        let out = "PC: online\nMemory: 6.1 of 16.0 GB in use\nDisk: 39.7 GB free of 270.0 GB\n\
                   Disk C: 39.7 GB free of 270.0 GB\nDisk D: 800.1 GB free of 1000.2 GB\n\
                   Disk /Volumes/My Data: 1.5 GB free of 2.0 GB\nAddresses: 4";
        // The line without a name repeats the main disk for older bots: it is left out.
        assert_eq!(
            output(Op::Status, out, None, Lang::En),
            "PC: online\nMemory: 6.1 of 16.0 GB in use\nDisk C: 39.7 GB free of 270.0 GB\n\
             Disk D: 800.1 GB free of 1000.2 GB\nDisk /Volumes/My Data: 1.5 GB free of 2.0 GB\n\
             Addresses: 4"
        );
        assert_eq!(
            output(Op::Status, out, None, Lang::Az),
            "PC: onlayndır\nYaddaş: 16.0 GB-dan 6.1 GB istifadədədir\n\
             Disk C: 270.0 GB-dan 39.7 GB boşdur\nDisk D: 1000.2 GB-dan 800.1 GB boşdur\n\
             Disk /Volumes/My Data: 2.0 GB-dan 1.5 GB boşdur\nÜnvanlar: 4"
        );
        let ru = output(Op::Status, out, None, Lang::Ru);
        assert!(ru.contains("\nДиск C: свободно 39.7 из 270.0 ГБ\n"), "{ru}");
        assert!(!ru.contains("Диск: "), "{ru}");
        // An agent before 1.10.0: its one line stays.
        assert_eq!(output(Op::Status, STATUS, None, Lang::En), STATUS);
    }

    #[test]
    fn cpu_and_battery_lines_of_agents_since_1_10_0_read_in_azerbaijani_and_russian() {
        let out = "PC: online\nCPU: 35% in use\nBattery: 80% (charging)";
        assert_eq!(
            output(Op::Status, out, None, Lang::Az),
            "PC: onlayndır\nProsessor: 35% istifadədədir\nBatareya: 80% (doldurulur)"
        );
        assert_eq!(
            output(Op::Status, out, None, Lang::Ru),
            "PC: в сети\nПроцессор: занято 35%\nБатарея: 80% (заряжается)"
        );
        assert_eq!(output(Op::Status, out, None, Lang::En), out);
        for (line, az, ru) in [
            (
                "Battery: 12% (on battery)",
                "Batareya: 12% (batareyadan işləyir)",
                "Батарея: 12% (работает от батареи)",
            ),
            (
                "Battery: 100% (full)",
                "Batareya: 100% (doludur)",
                "Батарея: 100% (заряжена)",
            ),
            (
                "Battery: 80% (plugged in)",
                "Batareya: 80% (elektrikə qoşulub, doldurulmur)",
                "Батарея: 80% (от сети, не заряжается)",
            ),
            ("Battery: 55%", "Batareya: 55%", "Батарея: 55%"),
        ] {
            assert_eq!(output(Op::Status, line, None, Lang::Az), az);
            assert_eq!(output(Op::Status, line, None, Lang::Ru), ru);
        }
    }

    #[test]
    fn a_line_the_bot_does_not_know_stays() {
        let out = output(Op::Status, "PC: online\nFan: 1200 rpm", None, Lang::Az);
        assert_eq!(out, "PC: onlayndır\nFan: 1200 rpm");
        let odd = output(Op::Status, "Battery: 80% (on fire)", None, Lang::Az);
        assert_eq!(odd, "Battery: 80% (on fire)");
        assert_eq!(
            output(Op::Uptime, "Up soon (later).", None, Lang::Az),
            "Up soon (later)."
        );
    }

    #[test]
    fn uptime_netdiag_ip_and_update_read_in_azerbaijani() {
        let up = output(
            Op::Uptime,
            "Up 1 h 2 m (boot at Unix time 1798709460).",
            None,
            Lang::Az,
        );
        assert_eq!(
            up,
            "İşləmə müddəti: 1 saat 2 dəq. Açılış vaxtı: 2026-12-31 09:31 UTC."
        );
        let net = output(
            Op::NetDiag,
            "Bound: none\nDirect addresses: 1.2.3.4:5\nRelay: off",
            None,
            Lang::Az,
        );
        assert_eq!(
            net,
            "Dinlənilən ünvanlar: yoxdur\nBirbaşa ünvanlar: 1.2.3.4:5\nRelay: bağlı"
        );
        let ip = output(
            Op::PublicIp,
            "IPv4: 5.6.7.8 (from stun.example:3478)\nIPv6: none",
            None,
            Lang::Az,
        );
        assert_eq!(
            ip,
            "IPv4: 5.6.7.8 (server: stun.example:3478)\nIPv6: yoxdur"
        );
        let update = "installing 1.8.1; the agent restarts when the installer is done";
        assert_eq!(
            output(
                Op::Update(devicemesh_release_version()),
                update,
                None,
                Lang::Az
            ),
            "1.8.1 versiyası quraşdırılır. Quraşdırma bitəndə agent yenidən başlayacaq."
        );
    }

    #[test]
    fn known_reasons_read_in_azerbaijani() {
        assert_eq!(
            reason("another update is running", Lang::Az),
            "başqa yeniləmə hələ gedir"
        );
        assert_eq!(
            reason("version 1.7.0 is not newer than 1.8.0", Lang::Az),
            "1.7.0 versiyası işləyən 1.8.0 versiyasından yeni deyil"
        );
        assert_eq!(reason("no answer: a; b", Lang::Ru), "ответа нет: a; b");
        assert_eq!(reason("disk full", Lang::Az), "disk full");
    }

    #[test]
    fn utc_time_is_a_civil_date() {
        assert_eq!(utc_time(0), "1970-01-01 00:00");
        assert_eq!(utc_time(951_782_400), "2000-02-29 00:00");
    }

    fn devicemesh_release_version() -> devicemesh_release::Version {
        devicemesh_release::Version::parse("1.8.1").expect("version")
    }

    #[test]
    fn the_folder_reasons_read_in_every_language() {
        let off = "this device lists only Downloads: extra_folders = false in its config.toml turns Documents off";
        assert_eq!(reason(off, Lang::En), off);
        let az = reason(off, Lang::Az);
        assert!(
            az.contains("Sənədlər (Documents) qovluğunu bağlayır"),
            "{az}"
        );
        assert!(reason(off, Lang::Ru).contains("«Документы (Documents)»"));
        // The words of an agent from 1.10.0, which also keeps files that come to Downloads.
        let uses = "this device uses only Downloads: extra_folders = false in its config.toml turns Pictures off";
        let az = reason(uses, Lang::Az);
        assert!(
            az.contains("istifadə edir") && az.contains("Şəkillər (Pictures) qovluğunu bağlayır"),
            "{az}"
        );
        assert!(reason(uses, Lang::Ru).contains("использует только"));
        assert_eq!(
            reason("this user has no Pictures folder", Lang::Az),
            "bu istifadəçinin Şəkillər (Pictures) qovluğu yoxdur"
        );
        assert_eq!(
            reason("a b.txt is not in Desktop", Lang::Az),
            "a b.txt faylı Masaüstü (Desktop) qovluğunda yoxdur"
        );
        let old = "the desktop helper on the device is older than the agent and knows only Downloads; sign out and in, or restart the device";
        assert!(reason(old, Lang::Ru).starts_with("помощник рабочего стола"));
        // Anything else stays as the agent wrote it.
        for other in [
            "this user has no home folder",
            "a is not in Music",
            "x folder",
        ] {
            assert_eq!(reason(other, Lang::Az), other);
        }
    }
}
