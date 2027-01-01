//! Disk, memory, CPU and battery alerts for watched devices (`/alert`). While `/watch` is on, the
//! 10-minute check asks for the status, and the bot reads the agent's `Memory:` and `Disk:` lines
//! (agents [`HEALTH_AGENT_VERSION`] and newer), its `CPU:` and `Battery:` lines and a
//! `Disk C:` line for each fixed disk (agents [`LOAD_AGENT_VERSION`] and newer). It tells the
//! owner once when a disk is almost full (agents before 1.10.0: the main disk),
//! memory is almost all in use, the CPU is busy at two checks in a row or the battery runs low
//! while the device runs on it, and once when it is back to normal. An older agent sends no such
//! lines: then nothing is said.

use crate::{Bot, BotError};
use devicemesh_protocol::DeviceId;
use serde::{Deserialize, Serialize};

/// The first agent whose status has the `Memory:` and `Disk:` lines.
pub const HEALTH_AGENT_VERSION: &str = "1.8.0";
/// The first agent whose status has the `CPU:` line, and the `Battery:` line on a device with a
/// battery.
pub const LOAD_AGENT_VERSION: &str = crate::FEATURES_1_10_AGENT;
/// Alert when less than this percent of the main disk is free.
pub const DISK_FREE_MIN: u8 = 10;
/// Alert when more than this percent of the memory is in use.
pub const MEMORY_USED_MAX: u8 = 90;
/// Alert when more than this percent of the CPU is in use at two checks in a row.
pub const CPU_USED_MAX: u8 = 90;
/// Alert when the battery is below this percent while the device runs on it.
pub const BATTERY_MIN: u8 = 15;
/// Back to normal only this many points away from the threshold, so a value that hovers around
/// it does not send a note at every check.
const MARGIN: f64 = 2.0;

/// The values of one status, as the agent wrote them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Health {
    /// In use and in all, in GB.
    pub memory: Option<(f64, f64)>,
    /// Free and in all, of the main disk, in GB: the `Disk:` line without a name.
    pub disk: Option<(f64, f64)>,
    /// The name (`C:`, `/home`), free and in all in GB, of each `Disk NAME:` line (agents since
    /// 1.10.0), in the agent's order: the system disk first.
    pub disks: Vec<(String, f64, f64)>,
    /// Percent of the CPU in use.
    pub cpu: Option<f64>,
    /// Percent of charge and where the power comes from.
    pub battery: Option<(f64, Power)>,
}

/// Where the power comes from, as the agent's `Battery:` line says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    Charging,
    OnBattery,
    Full,
    PluggedIn,
    /// The line says nothing about it.
    Unknown,
}

impl Power {
    /// The words of the agent's `Battery:` line, in brackets after the percent.
    pub fn parse(words: &str) -> Option<Self> {
        Some(match words {
            "" => Self::Unknown,
            "(charging)" => Self::Charging,
            "(on battery)" => Self::OnBattery,
            "(full)" => Self::Full,
            "(plugged in)" => Self::PluggedIn,
            _ => return None,
        })
    }
}

/// `N% in use` of the agent's `CPU:` line and `N% (charging)` of its `Battery:` line: the percent
/// from 0 to 100 and the rest of the line.
pub(crate) fn percent_of(text: &str) -> Option<(f64, &str)> {
    let (n, rest) = text.trim().split_once('%')?;
    let n = n.trim().replace(',', ".").parse::<f64>().ok()?;
    (0.0..=100.0).contains(&n).then_some((n, rest.trim()))
}

/// At most this many named disks are read from one status.
pub const MAX_DISKS: usize = 8;

/// `C: 39.7 GB free of 270.0 GB` after `Disk ` (agents since 1.10.0): the name (`C:`, `/`,
/// `/Volumes/My Data`), the free and the whole text of the size. A drive letter keeps its colon;
/// any other name is followed by one (`Disk /home: ...`). See `apps/agent/src/disks.rs`.
pub(crate) fn named_disk(rest: &str) -> Option<(String, &str, &str)> {
    let (head, total) = rest.trim().rsplit_once(" GB free of ")?;
    let total = total.trim().strip_suffix(" GB")?;
    let (head, free) = head.trim_end().rsplit_once(' ')?;
    let name = head.strip_suffix(':')?;
    let name = if is_drive(&format!("{name}:")) {
        format!("{name}:")
    } else {
        name.to_owned()
    };
    (!name.trim().is_empty()).then_some((name, free, total))
}

/// `C:`: one ASCII letter and a colon.
fn is_drive(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

/// The disk's name as the agent's line writes it, before the numbers: `C:` as it is, `/home:`.
pub(crate) fn disk_head(name: &str) -> String {
    if is_drive(name) {
        name.to_owned()
    } else {
        format!("{name}:")
    }
}

/// Read `Memory: X of Y GB in use`, `Disk: X GB free of Y GB`, `Disk C: X GB free of Y GB`,
/// `CPU: N% in use` and `Battery: N% (charging)` from the agent's English status output
/// (`apps/agent/src/ops.rs`). A line that is missing or does not read well gives None.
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
        } else if let Some((name, free, total)) = line.strip_prefix("Disk ").and_then(named_disk) {
            if let Some((free, total)) = pair(free, total)
                && h.disks.len() < MAX_DISKS
                && !h.disks.iter().any(|d| d.0 == name)
            {
                h.disks.push((name, free, total));
            }
        } else if let Some(rest) = line.strip_prefix("CPU:") {
            h.cpu = percent_of(rest)
                .filter(|(_, rest)| *rest == "in use")
                .map(|(n, _)| n);
        } else if let Some(rest) = line.strip_prefix("Battery:") {
            h.battery = percent_of(rest).and_then(|(n, rest)| Some((n, Power::parse(rest)?)));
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
    /// The owner was told that the disk is almost full: the main disk of an agent before 1.10.0
    /// (its `Disk:` line without a name).
    #[serde(default, skip_serializing_if = "is_false")]
    pub disk_low: bool,
    /// The disks (`C:`, `/home`) the owner was told are almost full (agents since 1.10.0).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disks_low: Vec<String>,
    /// The owner was told that memory is almost all in use.
    #[serde(default, skip_serializing_if = "is_false")]
    pub memory_high: bool,
    /// Percent of the CPU in use above which the owner is told. None: [`CPU_USED_MAX`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<u8>,
    /// Percent of charge below which the owner is told. None: [`BATTERY_MIN`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery: Option<u8>,
    /// The last check found the CPU above the limit: one more such check sends the alert.
    #[serde(default, skip_serializing_if = "is_false")]
    pub cpu_busy: bool,
    /// The owner was told that the CPU is busy.
    #[serde(default, skip_serializing_if = "is_false")]
    pub cpu_high: bool,
    /// The owner was told that the battery is low.
    #[serde(default, skip_serializing_if = "is_false")]
    pub battery_low: bool,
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

    pub fn cpu_max(&self) -> u8 {
        self.cpu.unwrap_or(CPU_USED_MAX)
    }

    pub fn battery_min(&self) -> u8 {
        self.battery.unwrap_or(BATTERY_MIN)
    }

    /// Forget the alerts sent and the busy CPU seen; the limits stay.
    fn forget_alerts(&mut self) {
        self.disk_low = false;
        self.disks_low.clear();
        self.memory_high = false;
        self.cpu_busy = false;
        self.cpu_high = false;
        self.battery_low = false;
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
    Cpu(u8),
    Battery(u8),
}

/// The kinds of `/alert NAME KIND PERCENT`.
const KINDS: [&str; 4] = ["disk", "memory", "cpu", "battery"];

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
        // An agent since 1.10.0 names each disk; its `Disk:` line without a name is the first
        // one again, for older bots. An older agent has only that line: the disk without a name.
        let disks: Vec<(String, f64, f64)> = if h.disks.is_empty() {
            h.disk
                .map(|(f, t)| (String::new(), f, t))
                .into_iter()
                .collect()
        } else {
            // The agent was updated: the alert of the main disk is the system disk's now, and a
            // disk that is gone is forgotten.
            if std::mem::take(&mut a.disk_low) && !a.disks_low.contains(&h.disks[0].0) {
                a.disks_low.push(h.disks[0].0.clone());
            }
            a.disks_low
                .retain(|d| h.disks.iter().any(|(n, _, _)| n == d));
            h.disks.clone()
        };
        let min = f64::from(a.disk_min());
        for (disk, free, total) in disks {
            let pct = free / total * 100.0;
            let (free, total) = (gb(free), gb(total));
            let mut low = if disk.is_empty() {
                a.disk_low
            } else {
                a.disks_low.contains(&disk)
            };
            let changed = change(&mut low, pct < min, pct >= min + MARGIN);
            if disk.is_empty() {
                a.disk_low = low;
            } else if low && !a.disks_low.contains(&disk) {
                a.disks_low.push(disk.clone());
            } else if !low {
                a.disks_low.retain(|d| *d != disk);
            }
            match (changed, disk.is_empty()) {
                (Some(Change::Alert), true) => {
                    alerted = true;
                    notes.push(crate::t!(
                        l,
                        "{name}: the disk is almost full: {free} GB free of {total} GB.",
                        "{name}: diskdə yer az qalıb: {total} GB-dan {free} GB boşdur.",
                        "{name}: на диске мало места: свободно {free} из {total} ГБ.",
                    ));
                }
                (Some(Change::Alert), false) => {
                    alerted = true;
                    notes.push(crate::t!(
                        l,
                        "{name}: disk {disk} is almost full: {free} GB free of {total} GB.",
                        "{name}: {disk} diskində yer az qalıb: {total} GB-dan {free} GB boşdur.",
                        "{name}: на диске {disk} мало места: свободно {free} из {total} ГБ.",
                    ));
                }
                (Some(Change::Normal), true) => notes.push(crate::t!(
                    l,
                    "{name}: the disk has room again: {free} GB free of {total} GB.",
                    "{name}: diskdə yenə yer var: {total} GB-dan {free} GB boşdur.",
                    "{name}: на диске снова есть место: свободно {free} из {total} ГБ.",
                )),
                (Some(Change::Normal), false) => notes.push(crate::t!(
                    l,
                    "{name}: disk {disk} has room again: {free} GB free of {total} GB.",
                    "{name}: {disk} diskində yenə yer var: {total} GB-dan {free} GB boşdur.",
                    "{name}: на диске {disk} снова есть место: свободно {free} из {total} ГБ.",
                )),
                (None, _) => {}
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
        // A check without the line (an older agent, a failed read) ends a busy streak.
        let cpu = h.cpu.unwrap_or(0.0);
        let max = f64::from(a.cpu_max());
        let busy_twice = a.cpu_busy && cpu > max;
        a.cpu_busy = cpu > max;
        if let Some(cpu) = h.cpu {
            let p = format!("{cpu:.0}");
            match change(&mut a.cpu_high, busy_twice, cpu <= max - MARGIN) {
                Some(Change::Alert) => {
                    alerted = true;
                    notes.push(crate::t!(
                        l,
                        "{name}: the CPU is very busy: {p}% in use, and above the limit at two \
                         checks in a row.",
                        "{name}: prosessor çox yüklənib: {p}% istifadədədir. Ardıcıl iki yoxlamada \
                         həddən yuxarı olub.",
                        "{name}: процессор сильно загружен: занято {p}%, и выше порога две \
                         проверки подряд.",
                    ));
                }
                Some(Change::Normal) => notes.push(crate::t!(
                    l,
                    "{name}: CPU use is back to normal: {p}% in use.",
                    "{name}: prosessorun yüklənməsi normala qayıtdı: {p}% istifadədədir.",
                    "{name}: загрузка процессора снова в норме: занято {p}%.",
                )),
                None => {}
            }
        }
        if let Some((charge, power)) = h.battery {
            let min = f64::from(a.battery_min());
            let p = format!("{charge:.0}");
            let on_battery = power == Power::OnBattery;
            let low = on_battery && charge < min;
            match change(
                &mut a.battery_low,
                low,
                !on_battery || charge >= min + MARGIN,
            ) {
                Some(Change::Alert) => {
                    alerted = true;
                    notes.push(crate::t!(
                        l,
                        "{name}: the battery is low: {p}%. The device runs on battery.",
                        "{name}: batareyanın enerjisi azalıb: {p}%. Cihaz batareyadan işləyir.",
                        "{name}: батарея почти разряжена: {p}%. Устройство работает от батареи.",
                    ));
                }
                Some(Change::Normal) if on_battery => notes.push(crate::t!(
                    l,
                    "{name}: the battery is no longer low: {p}%.",
                    "{name}: batareyada yenə kifayət qədər enerji var: {p}%.",
                    "{name}: батарея больше не разряжена: {p}%.",
                )),
                Some(Change::Normal) => notes.push(crate::t!(
                    l,
                    "{name}: the device is on power again. The battery is at {p}%.",
                    "{name}: cihaz yenidən elektrik şəbəkəsinə qoşulub. Batareyada {p}% enerji \
                     var.",
                    "{name}: устройство снова подключено к сети. Заряд батареи: {p}%.",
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
            a.forget_alerts();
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
                "Health alerts tell you when a watched device has little room on one of its disks, \
                 uses almost all of its memory, keeps its CPU busy or runs low on battery.\n/alert \
                 NAME shows the limits.\n/alert NAME disk 15: tell me when less than 15% of a \
                 disk is free (the default is {DISK_FREE_MIN}%).\n/alert NAME memory 85: tell me \
                 when more than 85% of memory is in use (the default is {MEMORY_USED_MAX}%).\n\
                 /alert NAME cpu 85: tell me when more than 85% of the CPU is in use at two checks \
                 in a row (the default is {CPU_USED_MAX}%).\n/alert NAME battery 20: tell me when \
                 the battery is below 20% while the device runs on it (the default is \
                 {BATTERY_MIN}%).\n/alert NAME off stops them, /alert NAME on starts them again.",
                "Vəziyyət xəbərdarlığı izlənən cihazın disklərindən birində yer az qalanda, yaddaşı \
                 demək olar ki, tam istifadədə olanda, prosessoru uzun müddət çox yüklənəndə və ya \
                 batareyasının enerjisi azalanda sizə xəbər verir.\n/alert AD hədləri \
                 göstərir.\n/alert AD disk 15: hər hansı diskin 15%-dən azı boş qalanda xəbər verir \
                 (standart: {DISK_FREE_MIN}%).\n/alert AD memory 85: yaddaşın 85%-dən çoxu \
                 istifadədə olanda xəbər verir (standart: {MEMORY_USED_MAX}%).\n/alert AD cpu 85: \
                 ardıcıl iki yoxlamada prosessorun 85%-dən çoxu istifadədə olanda xəbər verir \
                 (standart: {CPU_USED_MAX}%).\n/alert AD battery 20: cihaz batareyadan işləyərkən \
                 batareyanın enerjisi 20%-dən aşağı düşəndə xəbər verir (standart: \
                 {BATTERY_MIN}%).\n/alert AD off bunları dayandırır, /alert AD on yenidən \
                 başladır.",
                "Оповещения о состоянии сообщают, когда на одном из дисков отслеживаемого \
                 устройства мало места, почти вся память занята, процессор долго сильно загружен \
                 или батарея разряжается.\n/alert ИМЯ показывает пороги.\n/alert ИМЯ disk 15: \
                 сообщить, когда на диске свободно меньше 15% (по умолчанию {DISK_FREE_MIN}%).\n\
                 /alert ИМЯ memory 85: сообщить, когда занято больше 85% памяти (по умолчанию \
                 {MEMORY_USED_MAX}%).\n/alert ИМЯ cpu 85: сообщить, когда процессор загружен \
                 больше чем на 85% две проверки подряд (по умолчанию {CPU_USED_MAX}%).\n/alert ИМЯ \
                 battery 20: сообщить, когда заряд батареи ниже 20%, а устройство работает от неё \
                 (по умолчанию {BATTERY_MIN}%).\n/alert ИМЯ off отключает их, /alert ИМЯ on \
                 включает снова.",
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
            [name @ .., kind, n] if !name.is_empty() && KINDS.iter().any(|k| is(kind, k)) => {
                let Some(p) = percent(n) else {
                    return Ok(crate::ts!(
                        l,
                        "Send a whole percent from 1 to 99, for example /alert NAME disk 15.",
                        "1-dən 99-a qədər tam faiz göndərin, məsələn: /alert AD disk 15.",
                        "Отправьте целый процент от 1 до 99, например /alert ИМЯ disk 15.",
                    )
                    .to_owned());
                };
                let ask = match kind.to_ascii_lowercase().as_str() {
                    "disk" => Ask::Disk(p),
                    "memory" => Ask::Memory(p),
                    "cpu" => Ask::Cpu(p),
                    _ => Ask::Battery(p),
                };
                (name, ask)
            }
            [.., last] if KINDS.iter().any(|k| is(last, k)) => return Ok(usage()),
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
                    a.forget_alerts();
                }
                Ask::Disk(p) => {
                    a.off = false;
                    a.disk = (p != DISK_FREE_MIN).then_some(p);
                }
                Ask::Memory(p) => {
                    a.off = false;
                    a.memory = (p != MEMORY_USED_MAX).then_some(p);
                }
                Ask::Cpu(p) => {
                    a.off = false;
                    a.cpu = (p != CPU_USED_MAX).then_some(p);
                }
                Ask::Battery(p) => {
                    a.off = false;
                    a.battery = (p != BATTERY_MIN).then_some(p);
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
                "Health alerts for {name} are off. The offline alert stays as it is. Send /alert \
                 {name} on to turn them on again.",
                "{name} üçün vəziyyət xəbərdarlığı söndürülüb. Cavab verməmə xəbərdarlığı olduğu \
                 kimi qalır. Yenidən yandırmaq üçün /alert {name} on göndərin.",
                "Оповещения о состоянии {name} выключены. Оповещение об отключении не меняется. \
                 Чтобы включить их снова, отправьте /alert {name} on.",
            );
        }
        let (d, m, c, b) = (a.disk_min(), a.memory_max(), a.cpu_max(), a.battery_min());
        let mut text = crate::t!(
            l,
            "Health alerts for {name}: I tell you when less than {d}% of a disk is free, \
             more than {m}% of memory is in use, more than {c}% of the CPU is in use at two checks \
             in a row, or the battery is below {b}% while the device runs on it. I tell you again \
             when it is back to normal. Change: /alert {name} disk 15, /alert {name} memory 85, \
             /alert {name} cpu 85 or /alert {name} battery 20. Stop: /alert {name} off.",
            "{name} üçün vəziyyət xəbərdarlığı: hər hansı diskin {d}%-dən azı boş qalanda, yaddaşın \
             {m}%-dən çoxu istifadədə olanda, ardıcıl iki yoxlamada prosessorun {c}%-dən çoxu \
             istifadədə olanda və ya cihaz batareyadan işləyərkən batareyanın enerjisi {b}%-dən \
             aşağı düşəndə sizə xəbər verəcəyəm. Vəziyyət normala qayıdanda da xəbər verəcəyəm. \
             Dəyişmək üçün: /alert {name} disk 15, /alert {name} memory 85, /alert {name} cpu 85 \
             və ya /alert {name} battery 20. Dayandırmaq üçün: /alert {name} off.",
            "Оповещения о состоянии {name}: я сообщу, когда на одном из дисков свободно меньше \
             {d}%, занято больше {m}% памяти, процессор загружен больше чем на {c}% две проверки \
             подряд или заряд батареи ниже {b}%, а устройство работает от неё. Я сообщу ещё раз, \
             когда всё вернётся в норму. Изменить: /alert {name} disk 15, /alert {name} memory \
             85, /alert {name} cpu 85 или /alert {name} battery 20. Отключить: /alert {name} off.",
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
        if let Some(v) = running.filter(|_| !self.agent_at_least(id, LOAD_AGENT_VERSION)) {
            let update = self.latest_release.map_or_else(
                || format!("/update {name} X.Y.Z"),
                |r| format!("/update {name} {r}"),
            );
            text.push('\n');
            text += &if self.agent_at_least(id, HEALTH_AGENT_VERSION) {
                crate::t!(
                    l,
                    "{name} runs agent {v}, which does not report the CPU and the battery. Send \
                     {update} to update it.",
                    "{name} cihazında agentin {v} versiyası işləyir; bu versiya prosessor və \
                     batareya haqqında məlumat vermir. Agenti yeniləmək üçün {update} göndərin.",
                    "На {name} работает агент {v}, он не сообщает о процессоре и батарее. \
                     Отправьте {update}, чтобы обновить его.",
                )
            } else {
                crate::t!(
                    l,
                    "{name} runs agent {v}, which does not report memory, disk, CPU and battery. \
                     Send {update} to update it.",
                    "{name} cihazında agentin {v} versiyası işləyir; bu versiya yaddaş, disk, \
                     prosessor və batareya haqqında məlumat vermir. Agenti yeniləmək üçün \
                     {update} göndərin.",
                    "На {name} работает агент {v}, он не сообщает о памяти, диске, процессоре и \
                     батарее. Отправьте {update}, чтобы обновить его.",
                )
            };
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
                ..Health::default()
            }
        );
        // Windows line ends and spaces around the lines.
        let crlf = "  Memory: 15.0 of 16.0 GB in use\r\n Disk: 0.0 GB free of 250.0 GB \r\n";
        assert_eq!(
            parse_health(crlf),
            Health {
                memory: Some((15.0, 16.0)),
                disk: Some((0.0, 250.0)),
                ..Health::default()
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
            "CPU: 35%",
            "CPU: 135% in use",
            "CPU: -1% in use",
            "CPU: lots% in use",
            "Battery: 80 (charging)",
            "Battery: 80% (on fire)",
            "Battery: 101% (full)",
        ] {
            assert_eq!(parse_health(odd), Health::default(), "{odd}");
        }
        // One good line, one bad one.
        assert_eq!(
            parse_health("Memory: x of 1 GB in use\nDisk: 1.5 GB free of 3.0 GB"),
            Health {
                memory: None,
                disk: Some((1.5, 3.0)),
                ..Health::default()
            }
        );
    }

    #[test]
    fn the_cpu_and_battery_lines_of_an_agent_since_1_10_0_read_well() {
        let out = "PC: online\nAgent: 1.10.0\nMemory: 6.1 of 16.0 GB in use\n\
                   Disk: 120.4 GB free of 500.1 GB\nCPU: 35% in use\nBattery: 80% (charging)\n\
                   Addresses: 2";
        assert_eq!(
            parse_health(out),
            Health {
                memory: Some((6.1, 16.0)),
                disk: Some((120.4, 500.1)),
                cpu: Some(35.0),
                battery: Some((80.0, Power::Charging)),
                disks: Vec::new(),
            }
        );
        for (line, power) in [
            ("Battery: 7% (on battery)\r", Power::OnBattery),
            ("Battery: 100% (full)", Power::Full),
            ("Battery: 80% (plugged in)", Power::PluggedIn),
            (" Battery: 7% ", Power::Unknown),
        ] {
            let charge = if power == Power::Full {
                100.0
            } else if power == Power::PluggedIn {
                80.0
            } else {
                7.0
            };
            assert_eq!(parse_health(line).battery, Some((charge, power)), "{line}");
        }
        assert_eq!(parse_health("CPU: 0% in use").cpu, Some(0.0));
        assert_eq!(parse_health("CPU: 100% in use\r\n").cpu, Some(100.0));
    }

    /// The status of a 1.10.0 agent on a Windows PC with two disks.
    const TWO_DISKS: &str = "PC: online\nAgent: 1.10.0\nMemory: 6.1 of 16.0 GB in use\n\
        Disk: 39.7 GB free of 270.0 GB\nDisk C: 39.7 GB free of 270.0 GB\n\
        Disk D: 800.1 GB free of 1000.2 GB\r\nCPU: 35% in use\nAddresses: 4";

    #[test]
    fn the_disk_lines_of_an_agent_since_1_10_0_name_each_disk() {
        let h = parse_health(TWO_DISKS);
        assert_eq!(h.disk, Some((39.7, 270.0)));
        assert_eq!(
            h.disks,
            [
                ("C:".to_owned(), 39.7, 270.0),
                ("D:".to_owned(), 800.1, 1000.2)
            ]
        );
        let mac = "Disk: 120.0 GB free of 494.4 GB\nDisk /: 120.0 GB free of 494.4 GB\n\
                   Disk /Volumes/My Data: 1.5 GB free of 2000.0 GB\nDisk /home: 1 GB free of 2 GB";
        assert_eq!(
            parse_health(mac).disks,
            [
                ("/".to_owned(), 120.0, 494.4),
                ("/Volumes/My Data".to_owned(), 1.5, 2000.0),
                ("/home".to_owned(), 1.0, 2.0),
            ]
        );
        // Odd or repeated lines are left out; at most eight disks.
        for odd in [
            "Disk C 1.0 GB free of 2.0 GB",
            "Disk : 1.0 GB free of 2.0 GB",
            "Disk C: 3.0 GB free of 2.0 GB",
            "Disk C: x GB free of 2.0 GB",
            "Disk C: 1.0 GB free of 2.0 TB",
            "Disk C:",
        ] {
            assert!(parse_health(odd).disks.is_empty(), "{odd}");
        }
        assert_eq!(
            parse_health("Disk C: 1.0 GB free of 2.0 GB\nDisk C: 0.5 GB free of 2.0 GB").disks,
            [("C:".to_owned(), 1.0, 2.0)]
        );
        let many: String = (0..12)
            .map(|i| format!("Disk /mnt/d{i}: 1.0 GB free of 2.0 GB\n"))
            .collect();
        assert_eq!(parse_health(&many).disks.len(), MAX_DISKS);
        assert_eq!(disk_head("C:"), "C:");
        assert_eq!(disk_head("/home"), "/home:");
    }

    /// `parse_health` of the 1.9.0 bot, as it was released.
    fn parse_health_1_9_0(output: &str) -> Option<(f64, f64)> {
        let num = |s: &str| {
            s.trim()
                .replace(',', ".")
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v >= 0.0)
        };
        let pair = |part: &str, total: &str| {
            let (part, total) = (num(part)?, num(total)?);
            (total > 0.0 && part <= total).then_some((part, total))
        };
        let mut disk = None;
        for line in output.lines().map(str::trim) {
            if let Some(rest) = line.strip_prefix("Disk:") {
                disk = rest
                    .split_once("GB free of")
                    .and_then(|(free, total)| pair(free, total.trim().strip_suffix("GB")?));
            }
        }
        disk
    }

    /// The disk line of `line_text` of the 1.9.0 bot (`agent_text.rs`): Some for a line it
    /// translates.
    fn disk_text_1_9_0(line: &str) -> Option<(&str, &str)> {
        line.strip_prefix("Disk: ")
            .and_then(|r| r.strip_suffix(" GB"))
            .and_then(|r| r.split_once(" GB free of "))
    }

    #[test]
    fn a_1_9_0_bot_reads_the_main_disk_of_a_new_agent_and_skips_the_named_lines() {
        assert_eq!(parse_health_1_9_0(TWO_DISKS), Some((39.7, 270.0)));
        assert_eq!(
            disk_text_1_9_0("Disk: 39.7 GB free of 270.0 GB"),
            Some(("39.7", "270.0"))
        );
        for named in [
            "Disk C: 39.7 GB free of 270.0 GB",
            "Disk /: 120.0 GB free of 494.4 GB",
            "Disk /Volumes/My Data: 1.5 GB free of 2000.0 GB",
        ] {
            // The old bot shows such a line as the agent wrote it, and its alert keeps the
            // main disk's numbers.
            assert_eq!(disk_text_1_9_0(named), None, "{named}");
            let out = format!("Disk: 39.7 GB free of 270.0 GB\n{named}");
            assert_eq!(parse_health_1_9_0(&out), Some((39.7, 270.0)), "{named}");
        }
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
        assert!(a.disks_low.is_empty(), "saved by a bot before 1.10.0");
        assert_eq!(
            (a.disk_min(), a.memory_max(), a.off),
            (15, MEMORY_USED_MAX, false)
        );
        // Settings saved by a bot before 1.10.0 read with the CPU and battery defaults.
        assert_eq!(
            (
                a.cpu_max(),
                a.battery_min(),
                a.cpu_busy,
                a.cpu_high,
                a.battery_low
            ),
            (CPU_USED_MAX, BATTERY_MIN, false, false, false)
        );
    }
}
