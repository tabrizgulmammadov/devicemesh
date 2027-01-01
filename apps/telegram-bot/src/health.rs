//! Disk and memory alerts for watched devices (`/alert`). While `/watch` is on, the 10-minute
//! check asks for the status, and the bot reads the agent's `Memory:` and `Disk:` lines (agents
//! [`HEALTH_AGENT_VERSION`] and newer). It tells the owner once when the main disk is almost full
//! or memory is almost all in use, and once when it is back to normal. An older agent sends no
//! such lines: then nothing is said. The agent reports no CPU load and no battery.

use crate::{Bot, BotError};
use devicemesh_protocol::DeviceId;
use serde::{Deserialize, Serialize};

/// The first agent whose status has the `Memory:` and `Disk:` lines.
pub const HEALTH_AGENT_VERSION: &str = "1.8.0";
/// Alert when less than this percent of the main disk is free.
pub const DISK_FREE_MIN: u8 = 10;
/// Alert when more than this percent of the memory is in use.
pub const MEMORY_USED_MAX: u8 = 90;
/// Back to normal only this many points away from the threshold, so a value that hovers around
/// it does not send a note at every check.
const MARGIN: f64 = 2.0;

/// The values of one status, in GB, as the agent wrote them.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Health {
    /// In use and in all.
    pub memory: Option<(f64, f64)>,
    /// Free and in all, of the main disk.
    pub disk: Option<(f64, f64)>,
}

/// Read `Memory: X of Y GB in use` and `Disk: X GB free of Y GB` from the agent's English status
/// output (`apps/agent/src/ops.rs`). A line that is missing or does not read well gives None.
pub fn parse_health(output: &str) -> Health {
    let num = |s: &str| {
        s.trim()
            .replace(',', ".")
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v >= 0.0)
    };
    // A part of a total: both numbers, the total above zero and the part not above it.
    let pair = |part: &str, total: &str| {
        let (part, total) = (num(part)?, num(total)?);
        (total > 0.0 && part <= total).then_some((part, total))
    };
    let mut h = Health::default();
    for line in output.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("Memory:") {
            h.memory = rest
                .trim()
                .strip_suffix("GB in use")
                .and_then(|r| r.split_once(" of "))
                .and_then(|(used, total)| pair(used, total));
        } else if let Some(rest) = line.strip_prefix("Disk:") {
            h.disk = rest
                .split_once("GB free of")
                .and_then(|(free, total)| pair(free, total.trim().strip_suffix("GB")?));
        }
    }
    h
}

/// The health alert settings of one device and the alerts the owner has now. Saved in the state
/// file, so a restart neither repeats an alert nor misses the note that it is over.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthAlert {
    /// `/alert NAME off`: no health alerts; the offline alert stays.
    #[serde(default, skip_serializing_if = "is_false")]
    pub off: bool,
    /// Percent of the disk free below which the owner is told. None: [`DISK_FREE_MIN`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk: Option<u8>,
    /// Percent of memory in use above which the owner is told. None: [`MEMORY_USED_MAX`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<u8>,
    /// The owner was told that the disk is almost full.
    #[serde(default, skip_serializing_if = "is_false")]
    pub disk_low: bool,
    /// The owner was told that memory is almost all in use.
    #[serde(default, skip_serializing_if = "is_false")]
    pub memory_high: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl HealthAlert {
    pub fn disk_min(&self) -> u8 {
        self.disk.unwrap_or(DISK_FREE_MIN)
    }

    pub fn memory_max(&self) -> u8 {
        self.memory.unwrap_or(MEMORY_USED_MAX)
    }
}

/// What a check found for one kind.
#[derive(Debug, PartialEq, Eq)]
enum Change {
    Alert,
    Normal,
}

/// `now` is in the alert range; `back` is far enough on the normal side.
fn change(alerted: &mut bool, now: bool, back: bool) -> Option<Change> {
    if !*alerted && now {
        *alerted = true;
        Some(Change::Alert)
    } else if *alerted && back {
        *alerted = false;
        Some(Change::Normal)
    } else {
        None
    }
}

/// What `/alert` was asked to do.
enum Ask {
    Show,
    On,
    Off,
    Disk(u8),
    Memory(u8),
}

impl Bot {
    /// Disk and memory alerts run for `id`: it is watched and the owner did not turn them off.
    pub fn health_on(&self, id: DeviceId) -> bool {
        self.watched(id) && !self.state.health.get(&id).is_some_and(|h| h.off)
    }

    /// The settings of `id` (the defaults when none were saved).
    pub fn health_alert(&self, id: DeviceId) -> HealthAlert {
        self.state.health.get(&id).cloned().unwrap_or_default()
    }

    /// A watch check's status output: the note for the owner, if one is due.
    pub(crate) fn health_answer(
        &mut self,
        id: DeviceId,
        output: &str,
    ) -> Result<Option<String>, BotError> {
        if !self.health_on(id) {
            return Ok(None);
        }
        let h = parse_health(output);
        let (name, l) = (self.name(id), self.lang());
        let a = self.state.health.entry(id).or_default();
        let before = a.clone();
        let gb = |v: f64| format!("{v:.1}");
        let mut notes = Vec::new();
        let mut alerted = false;
        if let Some((free, total)) = h.disk {
            let pct = free / total * 100.0;
            let min = f64::from(a.disk_min());
            let (free, total) = (gb(free), gb(total));
            match change(&mut a.disk_low, pct < min, pct >= min + MARGIN) {
                Some(Change::Alert) => {
                    alerted = true;
                    notes.push(crate::t!(
                        l,
                        "{name}: the disk is almost full: {free} GB free of {total} GB.",
                        "{name}: diskdə yer az qalıb: {total} GB-dan {free} GB boşdur.",
                        "{name}: на диске мало места: свободно {free} из {total} ГБ.",
                    ));
                }
                Some(Change::Normal) => notes.push(crate::t!(
                    l,
                    "{name}: the disk has room again: {free} GB free of {total} GB.",
                    "{name}: diskdə yenə yer var: {total} GB-dan {free} GB boşdur.",
                    "{name}: на диске снова есть место: свободно {free} из {total} ГБ.",
                )),
                None => {}
            }
        }
        if let Some((used, total)) = h.memory {
            let pct = used / total * 100.0;
            let max = f64::from(a.memory_max());
            let (used, total) = (gb(used), gb(total));
            match change(&mut a.memory_high, pct > max, pct <= max - MARGIN) {
                Some(Change::Alert) => {
                    alerted = true;
                    notes.push(crate::t!(
                        l,
                        "{name}: memory is almost full: {used} of {total} GB in use.",
                        "{name}: yaddaş demək olar ki, doludur: {total} GB-dan {used} GB \
                         istifadədədir.",
                        "{name}: память почти заполнена: занято {used} из {total} ГБ.",
                    ));
                }
                Some(Change::Normal) => notes.push(crate::t!(
                    l,
                    "{name}: memory use is back to normal: {used} of {total} GB in use.",
                    "{name}: yaddaş istifadəsi normala qayıtdı: {total} GB-dan {used} GB \
                     istifadədədir.",
                    "{name}: использование памяти снова в норме: занято {used} из {total} ГБ.",
                )),
                None => {}
            }
        }
        let (changed, empty) = (*a != before, *a == HealthAlert::default());
        if empty {
            self.state.health.remove(&id);
        }
        if changed {
            self.state.save(&self.paths)?;
        }
        if alerted {
            notes.push(crate::t!(
                l,
                "Send /alert {name} off to stop these notes.",
                "Bu bildirişləri dayandırmaq üçün /alert {name} off göndərin.",
                "Чтобы отключить эти сообщения, отправьте /alert {name} off.",
            ));
        }
        Ok((!notes.is_empty()).then(|| notes.join("\n")))
    }

    /// The watch is turned off: forget the alerts sent, so a later watch starts anew. The
    /// thresholds stay.
    pub(crate) fn health_reset(&mut self, id: DeviceId) {
        if let Some(a) = self.state.health.get_mut(&id) {
            a.disk_low = false;
            a.memory_high = false;
            if *a == HealthAlert::default() {
                self.state.health.remove(&id);
            }
        }
    }

    /// `/alert NAME`, `/alert NAME disk|memory PERCENT`, `/alert NAME on|off`.
    pub(crate) fn alert_command(&mut self, arg: &str) -> Result<String, BotError> {
        let l = self.lang();
        let usage = || {
            crate::t!(
                l,
                "Disk and memory alerts tell you when the main disk of a watched device is almost \
                 full or its memory is almost all in use.\n/alert NAME shows the limits.\n/alert NAME \
                 disk 15: tell me when less than 15% of the disk is free (the default is \
                 {DISK_FREE_MIN}%).\n/alert NAME memory 85: tell me when more than 85% of memory \
                 is in use (the default is {MEMORY_USED_MAX}%).\n/alert NAME off stops them, \
                 /alert NAME on starts them again.",
                "Disk və yaddaş xəbərdarlığı izlənən cihazın əsas diskində yer az qalanda və ya \
                 yaddaşı demək olar ki, tam istifadədə olanda sizə xəbər verir.\n/alert AD \
                 hədləri göstərir.\n/alert AD disk 15: diskin 15%-dən azı boş qalanda xəbər \
                 verir (standart: {DISK_FREE_MIN}%).\n/alert AD memory 85: yaddaşın 85%-dən çoxu \
                 istifadədə olanda xəbər verir (standart: {MEMORY_USED_MAX}%).\n/alert AD off \
                 bunları dayandırır, /alert AD on yenidən başladır.",
                "Оповещения о диске и памяти сообщают, когда на основном диске отслеживаемого \
                 устройства мало места или почти вся память занята.\n/alert ИМЯ показывает \
                 пороги.\n/alert ИМЯ disk 15: сообщить, когда свободно меньше 15% диска (по \
                 умолчанию {DISK_FREE_MIN}%).\n/alert ИМЯ memory 85: сообщить, когда занято \
                 больше 85% памяти (по умолчанию {MEMORY_USED_MAX}%).\n/alert ИМЯ off \
                 отключает их, /alert ИМЯ on включает снова.",
            )
        };
        let words: Vec<&str> = arg.split_whitespace().collect();
        let is = |w: &str, k: &str| w.eq_ignore_ascii_case(k);
        let percent = |w: &str| {
            w.strip_suffix('%')
                .unwrap_or(w)
                .parse::<u8>()
                .ok()
                .filter(|p| (1..=99).contains(p))
        };
        let (name, ask) = match words.as_slice() {
            [] => return Ok(usage()),
            [name @ .., last] if !name.is_empty() && is(last, "off") => (name, Ask::Off),
            [name @ .., last] if !name.is_empty() && is(last, "on") => (name, Ask::On),
            [name @ .., kind, n]
                if !name.is_empty() && (is(kind, "disk") || is(kind, "memory")) =>
            {
                let Some(p) = percent(n) else {
                    return Ok(crate::ts!(
                        l,
                        "Send a whole percent from 1 to 99, for example /alert NAME disk 15.",
                        "1-dən 99-a qədər tam faiz göndərin, məsələn: /alert AD disk 15.",
                        "Отправьте целый процент от 1 до 99, например /alert ИМЯ disk 15.",
                    )
                    .to_owned());
                };
                (
                    name,
                    if is(kind, "disk") {
                        Ask::Disk(p)
                    } else {
                        Ask::Memory(p)
                    },
                )
            }
            [.., last] if is(last, "disk") || is(last, "memory") => return Ok(usage()),
            name => (name, Ask::Show),
        };
        let id = match self.resolve("/alert", &name.join(" ")) {
            Ok(id) => id,
            Err(why) => return Ok(why),
        };
        if !matches!(ask, Ask::Show) {
            let a = self.state.health.entry(id).or_default();
            match ask {
                Ask::Show => {}
                Ask::On => a.off = false,
                // The limits stay for a later `on`; the alerts sent are forgotten.
                Ask::Off => {
                    a.off = true;
                    a.disk_low = false;
                    a.memory_high = false;
                }
                Ask::Disk(p) => {
                    a.off = false;
                    a.disk = (p != DISK_FREE_MIN).then_some(p);
                }
                Ask::Memory(p) => {
                    a.off = false;
                    a.memory = (p != MEMORY_USED_MAX).then_some(p);
                }
            }
            if self.state.health.get(&id) == Some(&HealthAlert::default()) {
                self.state.health.remove(&id);
            }
            self.state.save(&self.paths)?;
            self.sync_settings()?;
        }
        Ok(self.alert_text(id))
    }

    /// What `/alert NAME` shows: the limits, or that the alerts are off, and what else is needed.
    fn alert_text(&self, id: DeviceId) -> String {
        let (name, l, a) = (self.name(id), self.lang(), self.health_alert(id));
        if a.off {
            return crate::t!(
                l,
                "Disk and memory alerts for {name} are off. The offline alert stays as it is. Send \
                 /alert {name} on to turn them on again.",
                "{name} üçün disk və yaddaş xəbərdarlığı söndürülüb. Cavab verməmə xəbərdarlığı olduğu \
                 kimi qalır. Yenidən yandırmaq üçün /alert {name} on göndərin.",
                "Оповещения о диске и памяти {name} выключены. Оповещение об отключении не меняется. \
                 Чтобы включить их снова, отправьте /alert {name} on.",
            );
        }
        let (d, m) = (a.disk_min(), a.memory_max());
        let mut text = crate::t!(
            l,
            "Disk and memory alerts for {name}: I tell you when less than {d}% of the main disk is \
             free or more than {m}% of memory is in use. I tell you again when it is back to normal. \
             Change: /alert {name} disk 15 or /alert {name} memory 85. Stop: /alert {name} off.",
            "{name} üçün disk və yaddaş xəbərdarlığı: əsas diskin {d}%-dən azı boş qalanda və ya \
             yaddaşın {m}%-dən çoxu istifadədə olanda sizə xəbər verəcəyəm. Vəziyyət normala \
             qayıdanda da xəbər verəcəyəm. Dəyişmək üçün: /alert {name} disk 15 və ya /alert \
             {name} memory 85. Dayandırmaq üçün: /alert {name} off.",
            "Оповещения о диске и памяти {name}: я сообщу, когда на основном диске свободно меньше \
             {d}% или занято больше {m}% памяти. Я сообщу ещё раз, когда всё вернётся в норму. \
             Изменить: /alert {name} disk 15 или /alert {name} memory 85. Отключить: /alert \
             {name} off.",
        );
        text.push('\n');
        text += &if self.watched(id) {
            crate::t!(
                l,
                "{name} is checked every 10 minutes.",
                "{name} hər 10 dəqiqədən bir yoxlanılır.",
                "{name} проверяется каждые 10 минут.",
            )
        } else {
            crate::t!(
                l,
                "Offline alerts are off for {name}, so it is not checked now. Send /watch {name} \
                 on to check it every 10 minutes.",
                "{name} üçün cavab verməmə xəbərdarlığı söndürülüb, ona görə cihaz indi \
                 yoxlanılmır. Cihazı hər 10 dəqiqədən bir yoxlamaq üçün /watch {name} on \
                 göndərin.",
                "Оповещения об отключении {name} выключены, поэтому устройство сейчас не \
                 проверяется. Отправьте /watch {name} on, чтобы проверять его каждые 10 минут.",
            )
        };
        let running = self
            .state
            .registry
            .get(id)
            .and_then(|d| d.agent_version.as_ref())
            .map(|f| f.value.clone());
        if let Some(v) = running.filter(|_| !self.agent_at_least(id, HEALTH_AGENT_VERSION)) {
            let update = self.latest_release.map_or_else(
                || format!("/update {name} X.Y.Z"),
                |r| format!("/update {name} {r}"),
            );
            text.push('\n');
            text += &crate::t!(
                l,
                "{name} runs agent {v}, which does not report memory and disk. Send {update} to \
                 update it.",
                "{name} cihazında agentin {v} versiyası işləyir; bu versiya yaddaş və disk \
                 haqqında məlumat vermir. Agenti yeniləmək üçün {update} göndərin.",
                "На {name} работает агент {v}, он не сообщает о памяти и диске. Отправьте \
                 {update}, чтобы обновить его.",
            );
        }
        text
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn the_status_lines_of_an_agent_since_1_8_0_give_memory_and_disk() {
        let out = "PC: online\nOS: Linux 6.1\nAgent: 1.8.0\nUptime: 3 h 4 m\n\
                   Memory: 6.1 of 16.0 GB in use\nDisk: 120.4 GB free of 500.1 GB\n\
                   Addresses: 2\nDisplay: 1 screen\nRemote desktop: off";
        assert_eq!(
            parse_health(out),
            Health {
                memory: Some((6.1, 16.0)),
                disk: Some((120.4, 500.1)),
            }
        );
        // Windows line ends and spaces around the lines.
        let crlf = "  Memory: 15.0 of 16.0 GB in use\r\n Disk: 0.0 GB free of 250.0 GB \r\n";
        assert_eq!(
            parse_health(crlf),
            Health {
                memory: Some((15.0, 16.0)),
                disk: Some((0.0, 250.0)),
            }
        );
    }

    #[test]
    fn an_older_agent_or_odd_lines_give_nothing() {
        let old = "PC: online\nOS: Windows 11\nAgent: 1.7.2\nUptime: 1 d 0 h 2 m\nAddresses: 1";
        assert_eq!(parse_health(old), Health::default());
        assert_eq!(parse_health(""), Health::default());
        for odd in [
            "Memory: lots of 16.0 GB in use",
            "Memory: 6.1 of 0.0 GB in use",
            "Memory: 17.0 of 16.0 GB in use",
            "Memory: 6.1 of 16.0 GB",
            "Memory: -1.0 of 16.0 GB in use",
            "Memory: NaN of 16.0 GB in use",
            "Disk: 10 GB free",
            "Disk: 600.0 GB free of 500.0 GB",
            "Disk: 1.0 GB free of inf GB",
            "Disk: 1.0 GB free of 2.0 TB",
            "Battery: 80%",
        ] {
            assert_eq!(parse_health(odd), Health::default(), "{odd}");
        }
        // One good line, one bad one.
        assert_eq!(
            parse_health("Memory: x of 1 GB in use\nDisk: 1.5 GB free of 3.0 GB"),
            Health {
                memory: None,
                disk: Some((1.5, 3.0)),
            }
        );
    }

    #[test]
    fn an_alert_comes_once_and_the_normal_note_only_past_the_margin() {
        let mut alerted = false;
        assert_eq!(change(&mut alerted, true, false), Some(Change::Alert));
        assert_eq!(change(&mut alerted, true, false), None);
        assert_eq!(
            change(&mut alerted, false, false),
            None,
            "inside the margin"
        );
        assert_eq!(change(&mut alerted, false, true), Some(Change::Normal));
        assert_eq!(change(&mut alerted, false, true), None);
        assert!(!alerted);
    }

    #[test]
    fn default_settings_are_not_written() {
        assert_eq!(
            serde_json::to_string(&HealthAlert::default()).unwrap(),
            "{}"
        );
        let a: HealthAlert = serde_json::from_str(r#"{"disk":15}"#).unwrap();
        assert_eq!(
            (a.disk_min(), a.memory_max(), a.off),
            (15, MEMORY_USED_MAX, false)
        );
    }
}
