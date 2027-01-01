//! Scheduled commands (`/schedule`) and the owner's time zone for them (`/timezone`). Bot-side
//! only: at the set time the bot sends the same signed command that the owner would type, on
//! the same path, so the device and its agent see nothing new. The main tick
//! ([`Bot::schedule_checks`]) sends what is due. The time zone is a fixed offset from UTC:
//! summer time does not move it.

use crate::i18n::Lang;
use crate::registry::AuthState;
use crate::text::{ru_plural, shown};
use crate::{Bot, BotError, CONFIRM_TTL_MS, Keys};
use devicemesh_protocol::{DeviceId, Op};
use serde::{Deserialize, Serialize};

/// The most schedules one setup keeps.
pub const MAX_SCHEDULES: usize = 20;
/// A run this much later than its time (the bot was off) is not sent late.
pub const MISSED_MS: u64 = 10 * 60 * 1000;
const MINUTE_MS: i64 = 60 * 1000;
const DAY_MS: i64 = 24 * 60 * MINUTE_MS;
/// Time zone offsets, in minutes from UTC.
const TZ_MIN: i16 = -12 * 60;
const TZ_MAX: i16 = 14 * 60;

/// The commands that a schedule can send.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Planned {
    Restart,
    Shutdown,
    /// To the newest release that the bot knows at that time.
    Update,
    Status,
    Uptime,
}

impl Planned {
    pub fn parse(word: &str) -> Option<Self> {
        Some(match word.to_ascii_lowercase().as_str() {
            "restart" => Self::Restart,
            "shutdown" => Self::Shutdown,
            "update" => Self::Update,
            "status" => Self::Status,
            "uptime" => Self::Uptime,
            _ => return None,
        })
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Restart => "restart",
            Self::Shutdown => "shutdown",
            Self::Update => "update",
            Self::Status => "status",
            Self::Uptime => "uptime",
        }
    }

    /// These change the device: the bot asks once before it keeps the schedule.
    pub fn asks_first(self) -> bool {
        matches!(self, Self::Restart | Self::Shutdown | Self::Update)
    }
}

/// One schedule, saved in the state file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    /// The number the owner cancels it by.
    pub id: u32,
    /// The device. For a group schedule the nil ID ([`no_device`]), so that a bot before 1.10.0
    /// reads the state file and sends nothing for it.
    pub device: DeviceId,
    /// A group schedule (`/schedule group LABEL ...`): the label, as the group spelled it. Each
    /// run sends the command to every approved device that has this label then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub op: Planned,
    /// Minutes after midnight, in the owner's time zone.
    pub at: u16,
    /// Every day; otherwise once.
    #[serde(default, skip_serializing_if = "is_false")]
    pub daily: bool,
    /// When it is due next, in UTC milliseconds.
    pub next: u64,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// The device of a group schedule: no device.
pub fn no_device() -> DeviceId {
    DeviceId(Default::default())
}

/// What a schedule sends its command to.
#[derive(Clone, PartialEq, Eq)]
enum Target {
    Device(DeviceId),
    /// The label as the group spells it.
    Group(String),
}

impl Target {
    fn same(&self, s: &Schedule) -> bool {
        match (self, &s.group) {
            (Self::Device(id), None) => s.device == *id,
            (Self::Group(g), Some(o)) => g.to_lowercase() == o.to_lowercase(),
            _ => false,
        }
    }
}

/// The open question before a restart, shutdown or update schedule. In memory: a bot restart
/// asks again.
pub(crate) struct ScheduleAsk {
    target: Target,
    op: Planned,
    at: u16,
    daily: bool,
    expires: u64,
}

/// The next time after `now_ms` (UTC) at which the owner's clock, `tz` minutes from UTC, shows
/// `at` minutes after midnight. Exactly `now_ms` counts as passed.
pub fn next_at(now_ms: u64, at: u16, tz: i16) -> u64 {
    let off = i64::from(tz) * MINUTE_MS;
    let local = i64::try_from(now_ms).unwrap_or(i64::MAX - DAY_MS) + off;
    let mut next = local - local.rem_euclid(DAY_MS) + i64::from(at) * MINUTE_MS;
    if next <= local {
        next += DAY_MS;
    }
    u64::try_from(next - off).unwrap_or(0)
}

/// `HH:MM` or `H:MM`, 00:00 to 23:59, as minutes after midnight.
pub fn parse_time(s: &str) -> Option<u16> {
    let (h, m) = s.split_once(':')?;
    let digits =
        |p: &str, n: usize| (1..=n).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit());
    if !digits(h, 2) || m.len() != 2 || !digits(m, 2) {
        return None;
    }
    let (h, m) = (h.parse::<u16>().ok()?, m.parse::<u16>().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// A UTC offset as `+04:00`, `-3:30`, `+4`, `+0530`, `UTC+4` or `0`, in minutes. From -12:00 to
/// +14:00, in steps of 15 minutes.
pub fn parse_offset(s: &str) -> Option<i16> {
    let s = s.trim();
    let upper = s.to_ascii_uppercase();
    let s = upper
        .strip_prefix("UTC")
        .or_else(|| upper.strip_prefix("GMT"))
        .unwrap_or(&upper);
    if matches!(s, "" | "0" | "Z" | "00:00" | "+00:00" | "-00:00") {
        return Some(0);
    }
    let (sign, rest) = match s.as_bytes().first()? {
        b'+' => (1, &s[1..]),
        b'-' => (-1, &s[1..]),
        _ => return None,
    };
    let (h, m) = match rest.split_once(':') {
        Some((h, m)) => (h, m),
        None if rest.len() == 4 => rest.split_at(2),
        None => (rest, "0"),
    };
    let ok = |p: &str| (1..=2).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit());
    if !ok(h) || !ok(m) {
        return None;
    }
    let (h, m) = (h.parse::<i16>().ok()?, m.parse::<i16>().ok()?);
    if h > 14 || m % 15 != 0 || m >= 60 {
        return None;
    }
    let total = sign * (h * 60 + m);
    (TZ_MIN..=TZ_MAX).contains(&total).then_some(total)
}

/// `UTC+04:00`.
pub fn zone(tz: i16) -> String {
    let sign = if tz < 0 { '-' } else { '+' };
    let a = tz.unsigned_abs();
    format!("UTC{sign}{:02}:{:02}", a / 60, a % 60)
}

/// `03:00`.
pub fn clock(at: u16) -> String {
    format!("{:02}:{:02}", at / 60, at % 60)
}

/// The Azerbaijani locative ending of a clock time, as it is read: 03:00 "sıfır" -da, 03:15 "on
/// beş" -də, 03:30 "otuz" -da.
fn az_locative(at: u16) -> &'static str {
    let m = at % 60;
    let back = match (m / 10, m % 10) {
        (_, 6 | 9) => true,
        (_, 1..=8) => false,
        (0, _) => true,         // sıfır
        (1 | 3 | 4, _) => true, // on, otuz, qırx
        _ => false,             // iyirmi, əlli
    };
    if back { "da" } else { "də" }
}

/// When a schedule runs, in a sentence: "every day at 03:00 (UTC+04:00)".
#[derive(Clone, Copy)]
enum Day {
    Daily,
    Today,
    Tomorrow,
}

fn when(l: Lang, day: Day, at: u16, tz: i16) -> String {
    let (time, zone) = (clock(at), zone(tz));
    let da = az_locative(at);
    match day {
        Day::Daily => t!(
            l,
            "every day at {time} ({zone})",
            "hər gün {time}-{da} ({zone})",
            "каждый день в {time} ({zone})",
        ),
        Day::Today => t!(
            l,
            "today at {time} ({zone})",
            "bu gün {time}-{da} ({zone})",
            "сегодня в {time} ({zone})",
        ),
        Day::Tomorrow => t!(
            l,
            "tomorrow at {time} ({zone})",
            "sabah {time}-{da} ({zone})",
            "завтра в {time} ({zone})",
        ),
    }
}

/// What the schedule does, in one sentence.
fn sentence(l: Lang, name: &str, op: Planned, when: &str) -> String {
    match op {
        Planned::Restart => t!(
            l,
            "{name} will be restarted {when}.",
            "{name} {when} yenidən başladılacaq.",
            "Я перезагружу {name} {when}.",
        ),
        Planned::Shutdown => t!(
            l,
            "{name} will be shut down {when}.",
            "{name} {when} söndürüləcək.",
            "Я выключу {name} {when}.",
        ),
        Planned::Update => t!(
            l,
            "{name} will be updated to the newest release {when}.",
            "{name} {when} ən yeni buraxılışa yenilənəcək.",
            "Я обновлю {name} до новейшего выпуска {when}.",
        ),
        Planned::Status => t!(
            l,
            "I will ask {name} for its status {when}.",
            "{name} cihazının vəziyyəti {when} soruşulacaq.",
            "Я запрошу состояние {name} {when}.",
        ),
        Planned::Uptime => t!(
            l,
            "I will ask {name} for its uptime {when}.",
            "{name} cihazının işləmə müddəti {when} soruşulacaq.",
            "Я запрошу время работы {name} {when}.",
        ),
    }
}

/// What a group schedule does, in one sentence. Russian takes the imperfective for every day
/// and the perfective for once.
fn group_sentence(l: Lang, label: &str, op: Planned, daily: bool, when: &str) -> String {
    match op {
        Planned::Restart => {
            let ru = if daily {
                "будут перезагружаться"
            } else {
                "будут перезагружены"
            };
            t!(
                l,
                "The devices in the group {label} will be restarted {when}.",
                "{label} qrupundakı cihazlar {when} yenidən başladılacaq.",
                "Устройства группы «{label}» {ru} {when}.",
            )
        }
        Planned::Shutdown => {
            let ru = if daily {
                "будут выключаться"
            } else {
                "будут выключены"
            };
            t!(
                l,
                "The devices in the group {label} will be shut down {when}.",
                "{label} qrupundakı cihazlar {when} söndürüləcək.",
                "Устройства группы «{label}» {ru} {when}.",
            )
        }
        Planned::Update => {
            let ru = if daily {
                "будут обновляться"
            } else {
                "будут обновлены"
            };
            t!(
                l,
                "The devices in the group {label} will be updated to the newest release {when}.",
                "{label} qrupundakı cihazlar {when} ən yeni buraxılışa yenilənəcək.",
                "Устройства группы «{label}» {ru} до новейшего выпуска {when}.",
            )
        }
        Planned::Status => {
            let ru = if daily {
                "Я буду запрашивать"
            } else {
                "Я запрошу"
            };
            t!(
                l,
                "I will ask each device in the group {label} for its status {when}.",
                "{label} qrupundakı hər cihazın vəziyyəti {when} soruşulacaq.",
                "{ru} состояние каждого устройства группы «{label}» {when}.",
            )
        }
        Planned::Uptime => {
            let ru = if daily {
                "Я буду запрашивать"
            } else {
                "Я запрошу"
            };
            t!(
                l,
                "I will ask each device in the group {label} for its uptime {when}.",
                "{label} qrupundakı hər cihazın işləmə müddəti {when} soruşulacaq.",
                "{ru} время работы каждого устройства группы «{label}» {when}.",
            )
        }
    }
}

/// A group schedule reads its group at each run.
fn group_rule(l: Lang) -> &'static str {
    ts!(
        l,
        "The group is read at each run: a device put in the group later gets the command too, \
         and a device taken out does not.",
        "Qrupun cihazları hər dəfə əmr göndəriləndə yoxlanılır: qrupa sonradan əlavə edilən cihaz \
         da əmri alacaq, qrupdan çıxarılan cihaz isə almayacaq.",
        "Состав группы проверяется при каждом запуске: устройство, добавленное в группу позже, \
         тоже получит команду, а убранное из группы — нет.",
    )
}

/// What `/schedule` was asked to do.
enum Ask {
    List,
    Cancel(String),
    Add {
        /// `group LABEL` was asked.
        group: bool,
        name: String,
        op: Planned,
        at: u16,
        daily: bool,
        confirm: bool,
    },
}

/// Why a `/schedule` line does not read.
enum Bad {
    Usage,
    Time,
    Command,
}

fn parse_ask(arg: &str) -> Result<Ask, Bad> {
    let mut words: Vec<&str> = arg.split_whitespace().collect();
    match words.as_slice() {
        [] => return Ok(Ask::List),
        [c, id] if c.eq_ignore_ascii_case("cancel") => return Ok(Ask::Cancel((*id).to_owned())),
        _ => {}
    }
    let confirm = words
        .last()
        .is_some_and(|w| w.eq_ignore_ascii_case("confirm"));
    if confirm {
        words.pop();
    }
    let [name @ .., time, cmd] = words.as_slice() else {
        return Err(Bad::Usage);
    };
    let (name, daily) = match name {
        [name @ .., d] if d.eq_ignore_ascii_case("daily") => (name, true),
        name => (name, false),
    };
    let (group, name) = match name {
        [g, label @ ..] if g.eq_ignore_ascii_case("group") && !label.is_empty() => (true, label),
        name => (false, name),
    };
    if name.is_empty() {
        return Err(Bad::Usage);
    }
    let at = parse_time(time).ok_or(Bad::Time)?;
    let op = Planned::parse(cmd).ok_or(Bad::Command)?;
    Ok(Ask::Add {
        group,
        name: name.join(" "),
        op,
        at,
        daily,
        confirm,
    })
}

impl Bot {
    /// The owner's time zone for schedules, in minutes from UTC.
    pub fn time_zone(&self) -> i16 {
        self.state.tz_minutes
    }

    /// The schedules of `id`, in time order: its own, and those of its group.
    pub fn schedules_of(&self, id: DeviceId) -> Vec<&Schedule> {
        let group = self
            .state
            .registry
            .get(id)
            .and_then(|d| d.group.as_ref())
            .map(|g| g.to_lowercase());
        let mut list: Vec<&Schedule> = self
            .state
            .schedules
            .iter()
            .filter(|s| match &s.group {
                None => s.device == id,
                Some(g) => group.as_deref() == Some(g.to_lowercase().as_str()),
            })
            .collect();
        list.sort_by_key(|s| (s.at, s.id));
        list
    }

    /// The sentence for one schedule, as of `now_ms`.
    fn schedule_sentence(&self, s: &Schedule, now_ms: u64) -> String {
        let (l, tz) = (self.lang(), self.time_zone());
        let day = if s.daily {
            Day::Daily
        } else if local_day(s.next, tz) > local_day(now_ms, tz) {
            Day::Tomorrow
        } else {
            Day::Today
        };
        let when = when(l, day, s.at, tz);
        match &s.group {
            Some(g) => group_sentence(l, &shown(g), s.op, s.daily, &when),
            None => sentence(l, &self.name(s.device), s.op, &when),
        }
    }

    /// The approved devices in the group `label` now, by name, and the label as the group
    /// spells it.
    fn group_members(&self, label: &str) -> (Vec<DeviceId>, Option<String>) {
        let mut ids: Vec<DeviceId> = self
            .state
            .registry
            .in_group(label)
            .into_iter()
            .filter(|id| self.auth(*id) == Some(AuthState::Authorized))
            .collect();
        ids.sort_by_cached_key(|id| (self.name(*id).to_lowercase(), *id));
        let spelled = ids
            .first()
            .and_then(|id| self.state.registry.get(*id))
            .and_then(|d| d.group.clone());
        (ids, spelled)
    }

    /// The command line that a schedule sends, as the owner would type it. For a group
    /// schedule as a whole, what it sends to whom.
    fn schedule_line(&self, s: &Schedule, version: Option<devicemesh_release::Version>) -> String {
        if let Some(g) = &s.group {
            let (l, op, g) = (self.lang(), s.op.word(), shown(g));
            return t!(
                l,
                "{op} for the devices in the group {g}",
                "{g} qrupundakı cihazlar üçün {op}",
                "{op} для устройств группы «{g}»",
            );
        }
        self.device_line(s.op, s.device, version)
    }

    /// The command line for one device, as the owner would type it.
    fn device_line(
        &self,
        op: Planned,
        id: DeviceId,
        version: Option<devicemesh_release::Version>,
    ) -> String {
        let name = self.name(id);
        match version {
            Some(v) => format!("/{} {name} {v}", op.word()),
            None => format!("/{} {name}", op.word()),
        }
    }

    /// `/schedule`, `/schedule cancel ID`, `/schedule DEVICE [daily] HH:MM COMMAND`.
    pub(crate) fn schedule_command(&mut self, arg: &str, now_ms: u64) -> Result<String, BotError> {
        let l = self.lang();
        let asked = self.schedule_ask.take();
        let (group, name, op, at, daily, confirm) = match parse_ask(arg) {
            Ok(Ask::List) => return Ok(self.schedule_list(now_ms)),
            Ok(Ask::Cancel(id)) => return self.schedule_cancel(&id),
            Ok(Ask::Add {
                group,
                name,
                op,
                at,
                daily,
                confirm,
            }) => (group, name, op, at, daily, confirm),
            Err(Bad::Usage) => return Ok(self.schedule_usage()),
            Err(Bad::Time) => {
                return Ok(ts!(
                    l,
                    "Send the time as HH:MM, from 00:00 to 23:59, for example /schedule NAME \
                     03:00 restart.",
                    "Vaxtı SS:DD şəklində, 00:00-dan 23:59-a qədər göndərin, məsələn: /schedule \
                     AD 03:00 restart.",
                    "Отправьте время в виде ЧЧ:ММ, от 00:00 до 23:59, например /schedule ИМЯ \
                     03:00 restart.",
                )
                .into());
            }
            Err(Bad::Command) => {
                return Ok(ts!(
                    l,
                    "A schedule sends one of these commands: restart, shutdown, update, status, \
                     uptime.",
                    "Plan bu əmrlərdən birini göndərir: restart, shutdown, update, status, uptime.",
                    "Расписание отправляет одну из этих команд: restart, shutdown, update, status, \
                     uptime.",
                )
                .into());
            }
        };
        let target = if group {
            let (members, spelled) = self.group_members(&name);
            match spelled {
                Some(label) if !members.is_empty() => Target::Group(label),
                _ => {
                    let label = shown(&name);
                    return Ok(t!(
                        l,
                        "No approved device is in the group {label}. /group lists the groups.",
                        "{label} qrupunda təsdiqlənmiş cihaz yoxdur. Qrupları /group əmri \
                         göstərir.",
                        "В группе «{label}» нет одобренных устройств. Группы показывает /group.",
                    ));
                }
            }
        } else {
            match self.resolve("/schedule", &name) {
                Ok(id) => Target::Device(id),
                Err(why) => return Ok(why),
            }
        };
        if let Some(same) = self
            .state
            .schedules
            .iter()
            .find(|s| target.same(s) && s.op == op && s.at == at && s.daily == daily)
        {
            let n = same.id;
            return Ok(t!(
                l,
                "This schedule already exists: #{n}. /schedule lists the schedules.",
                "Bu plan artıq var: #{n}. Planları /schedule göstərir.",
                "Такое расписание уже есть: #{n}. /schedule показывает расписания.",
            ));
        }
        if self.state.schedules.len() >= MAX_SCHEDULES {
            return Ok(t!(
                l,
                "You have {MAX_SCHEDULES} schedules, the most there can be. Remove one first with \
                 /schedule cancel ID.",
                "Artıq {MAX_SCHEDULES} planınız var; bu, ən çox ola biləcək saydır. Əvvəlcə \
                 /schedule cancel ID ilə birini silin.",
                "У вас уже {MAX_SCHEDULES} расписаний, больше нельзя. Сначала удалите одно: \
                 /schedule cancel ID.",
            ));
        }
        let tz = self.time_zone();
        let next = next_at(now_ms, at, tz);
        let confirmed = confirm
            && asked.is_some_and(|a| {
                a.target == target
                    && a.op == op
                    && a.at == at
                    && a.daily == daily
                    && now_ms <= a.expires
            });
        if op.asks_first() && !confirmed {
            return Ok(self.schedule_question(target, op, at, daily, now_ms));
        }
        let n = self.state.schedules.iter().map(|s| s.id).max().unwrap_or(0) + 1;
        let s = planned(n, target, op, at, daily, next);
        let mut said = self.schedule_sentence(&s, now_ms);
        if s.group.is_some() {
            said.push(' ');
            said.push_str(group_rule(l));
        }
        self.state.schedules.push(s);
        self.state.save(&self.paths)?;
        self.sync_settings()?;
        Ok(t!(
            l,
            "Added schedule #{n}. {said}\n/schedule lists the schedules; /schedule cancel {n} \
             removes this one.",
            "#{n} planı əlavə edildi. {said}\nPlanları /schedule göstərir; bu planı /schedule \
             cancel {n} silir.",
            "Расписание #{n} добавлено. {said}\n/schedule показывает расписания; /schedule \
             cancel {n} удаляет это.",
        ))
    }

    /// The one question before a restart, shutdown or update schedule. The confirm names the
    /// full Device ID and works for [`CONFIRM_TTL_MS`].
    fn schedule_question(
        &mut self,
        target: Target,
        op: Planned,
        at: u16,
        daily: bool,
        now_ms: u64,
    ) -> String {
        let l = self.lang();
        self.schedule_ask = Some(ScheduleAsk {
            target: target.clone(),
            op,
            at,
            daily,
            expires: now_ms + CONFIRM_TTL_MS,
        });
        let every = if daily { " daily" } else { "" };
        let whom = match &target {
            Target::Device(id) => id.to_string(),
            Target::Group(g) => format!("group {g}"),
        };
        let confirm = format!(
            "/schedule {whom}{every} {} {} confirm",
            clock(at),
            op.word()
        );
        self.keys = Keys::Commands(vec![confirm.clone()]);
        let next = next_at(now_ms, at, self.time_zone());
        let s = planned(0, target, op, at, daily, next);
        let said = self.schedule_sentence(&s, now_ms);
        if let Some(label) = &s.group {
            return self.group_question(label, op, &said, &confirm);
        }
        let id = s.device;
        let warn = match op {
            Planned::Update => ts!(
                l,
                "At that time I send the newest release that I know of. A device that already \
                 runs it gets nothing.",
                "O vaxt bildiyim ən yeni buraxılışı göndərəcəyəm. Artıq onu işlədən cihaza heç nə \
                 göndərilməyəcək.",
                "В это время я отправлю новейший известный мне выпуск. Если устройство уже на нём, \
                 ничего не отправлю.",
            ),
            Planned::Shutdown => ts!(
                l,
                "At that time open apps on it close without saving. It stays off until someone \
                 turns it on.",
                "O vaxt cihazdakı açıq proqramlar yadda saxlanmadan bağlanacaq. Kimsə cihazı \
                 yandırana qədər o sönük qalacaq.",
                "В это время открытые программы на нём закроются без сохранения. Оно останется \
                 выключенным, пока его не включат.",
            ),
            _ => ts!(
                l,
                "At that time open apps on it close without saving.",
                "O vaxt cihazdakı açıq proqramlar yadda saxlanmadan bağlanacaq.",
                "В это время открытые программы на нём закроются без сохранения.",
            ),
        };
        t!(
            l,
            "Add this schedule?\n{said}\nDevice ID: {id}\n\n{warn}\nTo confirm in the next 2 \
             minutes, tap or send:\n{confirm}",
            "Bu plan əlavə edilsin?\n{said}\nDevice ID: {id}\n\n{warn}\nTəsdiqləmək üçün 2 dəqiqə \
             ərzində bu əmrə toxunun və ya onu göndərin:\n{confirm}",
            "Добавить это расписание?\n{said}\nDevice ID: {id}\n\n{warn}\nЧтобы подтвердить в \
             течение 2 минут, нажмите или отправьте:\n{confirm}",
        )
    }

    /// The question before a group schedule: the devices in the group now, and what the
    /// command does to them.
    fn group_question(&self, label: &str, op: Planned, said: &str, confirm: &str) -> String {
        let l = self.lang();
        let (members, _) = self.group_members(label);
        let (n, names, g) = (members.len(), self.names(&members), shown(label));
        let now = if n == 1 {
            t!(
                l,
                "The group {g} has 1 device now: {names}.",
                "Hazırda {g} qrupunda 1 cihaz var: {names}.",
                "Сейчас в группе «{g}» 1 устройство: {names}.",
            )
        } else {
            let dev = ru_plural(n, "устройство", "устройства", "устройств");
            t!(
                l,
                "The group {g} has {n} devices now: {names}.",
                "Hazırda {g} qrupunda {n} cihaz var: {names}.",
                "Сейчас в группе «{g}» {n} {dev}: {names}.",
            )
        };
        let warn = match op {
            Planned::Update => ts!(
                l,
                "At that time I send each device the newest release that I know of. A device \
                 that already runs it gets nothing.",
                "O vaxt hər cihaza bildiyim ən yeni buraxılışı göndərəcəyəm. Artıq onu işlədən \
                 cihaza heç nə göndərilməyəcək.",
                "В это время я отправлю каждому устройству новейший известный мне выпуск. \
                 Устройство, которое уже на нём, ничего не получит.",
            ),
            Planned::Shutdown => ts!(
                l,
                "At that time open apps on these devices close without saving. They stay off \
                 until someone turns them on.",
                "O vaxt bu cihazlardakı açıq proqramlar yadda saxlanmadan bağlanacaq. Kimsə \
                 cihazları yandırana qədər onlar sönük qalacaq.",
                "В это время открытые программы на этих устройствах закроются без сохранения. \
                 Устройства останутся выключенными, пока их не включат.",
            ),
            _ => ts!(
                l,
                "At that time open apps on these devices close without saving.",
                "O vaxt bu cihazlardakı açıq proqramlar yadda saxlanmadan bağlanacaq.",
                "В это время открытые программы на этих устройствах закроются без сохранения.",
            ),
        };
        let rule = group_rule(l);
        t!(
            l,
            "Add this schedule?\n{said}\n{now}\n\n{warn}\n{rule}\nTo confirm in the next 2 \
             minutes, tap or send:\n{confirm}",
            "Bu plan əlavə edilsin?\n{said}\n{now}\n\n{warn}\n{rule}\nTəsdiqləmək üçün 2 \
             dəqiqə ərzində bu əmrə toxunun və ya onu göndərin:\n{confirm}",
            "Добавить это расписание?\n{said}\n{now}\n\n{warn}\n{rule}\nЧтобы подтвердить в \
             течение 2 минут, нажмите или отправьте:\n{confirm}",
        )
    }

    /// `/schedule` alone: every schedule with its number, or how to add one.
    fn schedule_list(&self, now_ms: u64) -> String {
        if self.state.schedules.is_empty() {
            let l = self.lang();
            let none = ts!(
                l,
                "No schedules yet.",
                "Hələ plan yoxdur.",
                "Расписаний пока нет."
            );
            return format!("{none}\n{}", self.schedule_usage());
        }
        let mut all: Vec<&Schedule> = self.state.schedules.iter().collect();
        all.sort_by_key(|s| s.id);
        let l = self.lang();
        let mut text = String::from(ts!(l, "Schedules:", "Planlar:", "Расписания:"));
        for s in all {
            text.push_str(&format!(
                "\n#{}: {}",
                s.id,
                self.schedule_sentence(s, now_ms)
            ));
        }
        text.push('\n');
        text.push_str(ts!(
            l,
            "/schedule cancel ID removes one. /schedule NAME daily 03:00 restart adds one.",
            "/schedule cancel ID planı silir. /schedule AD daily 03:00 restart plan əlavə edir.",
            "/schedule cancel ID удаляет расписание. /schedule ИМЯ daily 03:00 restart добавляет.",
        ));
        text
    }

    fn schedule_usage(&self) -> String {
        let (l, zone) = (self.lang(), zone(self.time_zone()));
        t!(
            l,
            "A schedule sends a command at a set time, as if you typed it then.\n\
             /schedule NAME 03:00 restart: once, at the next 03:00.\n\
             /schedule NAME daily 03:00 restart: every day.\n\
             /schedule group LABEL daily 03:00 restart: every approved device in the group \
             (/group) at that time.\n\
             Commands: restart, shutdown, update (to the newest release), status, uptime. For \
             restart, shutdown and update the bot asks first.\n\
             Times are in {zone}; /timezone changes it.\n\
             The command goes out within 2 minutes after that time. If the bot is off then, it \
             is not sent late.\n\
             /schedule lists the schedules; /schedule cancel ID removes one. Up to \
             {MAX_SCHEDULES} schedules.",
            "Plan əmri təyin olunmuş vaxtda göndərir, sanki onu həmin vaxt özünüz yazmısınız.\n\
             /schedule AD 03:00 restart: bir dəfə, növbəti 03:00-da.\n\
             /schedule AD daily 03:00 restart: hər gün.\n\
             /schedule group QRUP daily 03:00 restart: həmin vaxt qrupdakı (/group) bütün \
             təsdiqlənmiş cihazlar.\n\
             Əmrlər: restart, shutdown, update (ən yeni buraxılışa), status, uptime. restart, \
             shutdown və update üçün bot əvvəlcə soruşur.\n\
             Vaxtlar {zone} ilədir; /timezone bunu dəyişir.\n\
             Əmr həmin vaxtdan sonra 2 dəqiqə ərzində göndərilir. Bot o vaxt işləmirsə, əmr \
             gecikmə ilə göndərilmir.\n\
             /schedule planları göstərir; /schedule cancel ID planı silir. Ən çox \
             {MAX_SCHEDULES} plan ola bilər.",
            "Расписание отправляет команду в заданное время, как будто вы ввели её сами.\n\
             /schedule ИМЯ 03:00 restart: один раз, в ближайшие 03:00.\n\
             /schedule ИМЯ daily 03:00 restart: каждый день.\n\
             /schedule group ГРУППА daily 03:00 restart: все одобренные устройства группы \
             (/group) на тот момент.\n\
             Команды: restart, shutdown, update (до новейшего выпуска), status, uptime. Для \
             restart, shutdown и update бот сначала спрашивает.\n\
             Время указано по {zone}; /timezone его меняет.\n\
             Команда уходит в течение 2 минут после этого времени. Если бот тогда не работает, \
             она не отправляется с опозданием.\n\
             /schedule показывает расписания; /schedule cancel ID удаляет одно. Не больше \
             {MAX_SCHEDULES} расписаний.",
        )
    }

    /// `/schedule cancel ID`.
    fn schedule_cancel(&mut self, id: &str) -> Result<String, BotError> {
        let l = self.lang();
        let n = id.trim_start_matches('#');
        let found = n
            .parse::<u32>()
            .ok()
            .and_then(|n| self.state.schedules.iter().position(|s| s.id == n));
        let Some(i) = found else {
            let n = crate::text::shown(n);
            return Ok(t!(
                l,
                "There is no schedule #{n}. /schedule lists them with their numbers.",
                "#{n} planı yoxdur. Planları nömrələri ilə /schedule göstərir.",
                "Расписания #{n} нет. /schedule показывает их с номерами.",
            ));
        };
        let n = self.state.schedules.remove(i).id;
        self.state.save(&self.paths)?;
        self.sync_settings()?;
        Ok(t!(
            l,
            "Removed schedule #{n}. Nothing more is sent for it.",
            "#{n} planı silindi. Onun üçün daha heç nə göndərilməyəcək.",
            "Расписание #{n} удалено. По нему больше ничего не отправится.",
        ))
    }

    /// `/timezone` shows the zone; `/timezone +04:00` sets it. The schedules keep their clock
    /// times and move to the new zone.
    pub(crate) fn timezone_command(&mut self, arg: &str, now_ms: u64) -> Result<String, BotError> {
        let l = self.lang();
        if arg.trim().is_empty() {
            let zone = zone(self.time_zone());
            return Ok(t!(
                l,
                "Time zone for schedules: {zone}. To change it, send your offset from UTC, for \
                 example /timezone +04:00. It is a fixed offset: summer time does not move it, \
                 so change it yourself when the clocks change.",
                "Planlar üçün saat qurşağı: {zone}. Dəyişmək üçün UTC-yə görə fərqi göndərin, \
                 məsələn: /timezone +04:00. Bu, sabit fərqdir: yay vaxtına keçid onu dəyişmir. \
                 Saatlar dəyişəndə onu özünüz dəyişin.",
                "Часовой пояс для расписаний: {zone}. Чтобы изменить его, отправьте смещение от \
                 UTC, например /timezone +04:00. Смещение постоянное: переход на летнее время \
                 его не меняет, поэтому при смене времени измените его сами.",
            ));
        }
        let Some(tz) = parse_offset(arg) else {
            return Ok(ts!(
                l,
                "The time zone was not changed. Send the offset from UTC, for example /timezone \
                 +04:00 or /timezone -05:00. It is from -12:00 to +14:00, in steps of 15 minutes.",
                "Saat qurşağı dəyişdirilmədi. UTC-yə görə fərqi göndərin, məsələn: /timezone \
                 +04:00 və ya /timezone -05:00. Fərq -12:00 ilə +14:00 arasında, 15 dəqiqəlik \
                 addımlarla olur.",
                "Часовой пояс не изменён. Отправьте смещение от UTC, например /timezone +04:00 \
                 или /timezone -05:00. Оно от -12:00 до +14:00, с шагом 15 минут.",
            )
            .into());
        };
        self.state.tz_minutes = tz;
        for s in &mut self.state.schedules {
            s.next = next_at(now_ms, s.at, tz);
        }
        self.state.save(&self.paths)?;
        self.sync_settings()?;
        let zone = zone(tz);
        let mut text = t!(
            l,
            "The time zone for schedules is now {zone}.",
            "Planlar üçün yeni saat qurşağı: {zone}.",
            "Часовой пояс для расписаний теперь {zone}.",
        );
        if !self.state.schedules.is_empty() {
            text.push(' ');
            text.push_str(ts!(
                l,
                "The schedules keep their clock times in it.",
                "Planlar öz saatlarını bu qurşaqda saxlayır.",
                "Расписания сохраняют своё время в этом поясе.",
            ));
            text.push('\n');
            text.push_str(&self.schedule_list(now_ms));
        }
        Ok(text)
    }

    /// From the main tick: send what is due, like the owner typing it, and move or drop each
    /// schedule. A run missed by more than [`MISSED_MS`] (the bot was off) is not sent late:
    /// the owner gets a note instead. Returns the notes for the chat; the dials are queued.
    pub fn schedule_checks(&mut self, now_ms: u64) -> Result<Vec<(i64, String)>, BotError> {
        let Some(chat) = self.owner_user else {
            return Ok(Vec::new());
        };
        let due: Vec<Schedule> = self
            .state
            .schedules
            .iter()
            .filter(|s| s.next <= now_ms)
            .cloned()
            .collect();
        if due.is_empty() {
            return Ok(Vec::new());
        }
        // The schedules move on before any dial is journaled: a crash in between loses one run
        // and never sends one twice.
        for s in &mut self.state.schedules {
            while s.daily && s.next <= now_ms {
                s.next += DAY_MS as u64;
            }
        }
        self.state.schedules.retain(|s| s.daily || s.next > now_ms);
        self.state.save(&self.paths)?;
        self.sync_settings()?;
        let (l, zone) = (self.lang(), zone(self.time_zone()));
        let mut notes = Vec::new();
        for s in due {
            let (n, time) = (s.id, clock(s.at));
            if now_ms > s.next + MISSED_MS {
                let line = self.schedule_line(&s, None);
                let mut text = t!(
                    l,
                    "Missed (#{n}, {time} {zone}): {line}. The bot was not running then, so it \
                     is not sent late.",
                    "Buraxıldı (#{n}, {time} {zone}): {line}. Bot o vaxt işləmirdi, ona görə \
                     əmr gecikmə ilə göndərilmir.",
                    "Пропущено (#{n}, {time} {zone}): {line}. Бот тогда не работал, поэтому \
                     команда не отправляется с опозданием.",
                );
                text.push(' ');
                text.push_str(if s.daily {
                    ts!(
                        l,
                        "The daily schedule stays.",
                        "Gündəlik plan qalır.",
                        "Ежедневное расписание остаётся.",
                    )
                } else {
                    ts!(
                        l,
                        "This one-time schedule is removed.",
                        "Bu birdəfəlik plan silindi.",
                        "Это разовое расписание удалено.",
                    )
                });
                notes.push((chat, text));
                continue;
            }
            let head = t!(
                l,
                "Scheduled (#{n}, {time} {zone})",
                "Plan üzrə (#{n}, {time} {zone})",
                "По расписанию (#{n}, {time} {zone})",
            );
            let Some(label) = s.group.clone() else {
                let said = self.run_planned(s.op, s.device, chat, now_ms)?;
                notes.push((chat, format!("{head}: {said}")));
                continue;
            };
            // The group as it is now: one command per approved device in it.
            let (members, _) = self.group_members(&label);
            let g = shown(&label);
            if members.is_empty() {
                let line = self.schedule_line(&s, None);
                notes.push((
                    chat,
                    t!(
                        l,
                        "{head}: {line}. Not sent: no approved device is in the group {g} now.",
                        "{head}: {line}. Göndərilmədi: {g} qrupunda indi təsdiqlənmiş cihaz yoxdur.",
                        "{head}: {line}. Не отправлено: в группе «{g}» сейчас нет одобренных \
                         устройств.",
                    ),
                ));
                continue;
            }
            let mut text = t!(
                l,
                "{head}, group {g}:",
                "{head}, {g} qrupu:",
                "{head}, группа «{g}»:",
            );
            for id in members {
                text.push('\n');
                text.push_str(&self.run_planned(s.op, id, chat, now_ms)?);
            }
            notes.push((chat, text));
        }
        Ok(notes)
    }

    /// Send one planned command to `id`, the same way as the typed command, whose reply comes
    /// to the chat. Returns the line for the owner: the command sent, or why it was not.
    fn run_planned(
        &mut self,
        planned: Planned,
        id: DeviceId,
        chat: i64,
        now_ms: u64,
    ) -> Result<String, BotError> {
        let (l, name) = (self.lang(), self.name(id));
        let line = self.device_line(planned, id, None);
        if self.auth(id) != Some(AuthState::Authorized) {
            return Ok(t!(
                l,
                "{line}. Not sent: {name} is not an approved device now.",
                "{line}. Göndərilmədi: {name} indi təsdiqlənmiş cihaz deyil.",
                "{line}. Не отправлено: {name} сейчас не одобренное устройство.",
            ));
        }
        let op = match planned {
            Planned::Restart => Op::Restart,
            Planned::Shutdown => Op::Shutdown,
            Planned::Status => Op::Status,
            Planned::Uptime => Op::Uptime,
            Planned::Update => {
                let Some(latest) = self.latest_release else {
                    return Ok(t!(
                        l,
                        "{line}. Not sent: the newest release is not known yet. Send /update \
                         {name} X.Y.Z yourself.",
                        "{line}. Göndərilmədi: ən yeni buraxılış hələ məlum deyil. /update \
                         {name} X.Y.Z əmrini özünüz göndərin.",
                        "{line}. Не отправлено: новейший выпуск пока неизвестен. Отправьте \
                         /update {name} X.Y.Z сами.",
                    ));
                };
                let running = self
                    .state
                    .registry
                    .get(id)
                    .and_then(|d| d.agent_version.as_ref())
                    .and_then(|f| devicemesh_release::Version::parse(&f.value));
                if let Some(v) = running.filter(|r| *r >= latest) {
                    return Ok(t!(
                        l,
                        "{line}. Not sent: {name} already runs {v}, the newest release.",
                        "{line}. Göndərilmədi: {name} cihazında artıq ən yeni buraxılış, {v} \
                         işləyir.",
                        "{line}. Не отправлено: на {name} уже работает новейший выпуск {v}.",
                    ));
                }
                Op::Update(latest)
            }
        };
        let version = match op {
            Op::Update(v) => Some(v),
            _ => None,
        };
        let update_id = self.last_update_id.unwrap_or(0);
        self.queue_dial(update_id, chat, op, id, now_ms, false)?;
        Ok(self.device_line(planned, id, version))
    }

    /// The device left the registry: its schedules and an open question about it go.
    pub(crate) fn forget_schedules(&mut self, id: DeviceId) {
        self.state
            .schedules
            .retain(|s| s.group.is_some() || s.device != id);
        if self
            .schedule_ask
            .as_ref()
            .is_some_and(|a| a.target == Target::Device(id))
        {
            self.schedule_ask = None;
        }
    }
}

/// A schedule for `target`.
fn planned(id: u32, target: Target, op: Planned, at: u16, daily: bool, next: u64) -> Schedule {
    let (device, group) = match target {
        Target::Device(id) => (id, None),
        Target::Group(g) => (no_device(), Some(g)),
    };
    Schedule {
        id,
        device,
        group,
        op,
        at,
        daily,
        next,
    }
}

/// The owner's calendar day of a UTC time, as a day count.
fn local_day(utc_ms: u64, tz: i16) -> i64 {
    let local = i64::try_from(utc_ms).unwrap_or(i64::MAX - DAY_MS) + i64::from(tz) * MINUTE_MS;
    local.div_euclid(DAY_MS)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_group_rule_reads_as_one_sentence() {
        for l in Lang::ALL {
            let text = group_rule(l);
            assert!(!text.contains("  ") && !text.contains('\n'), "{text}");
        }
    }

    #[test]
    fn the_azerbaijani_ending_follows_the_minutes_as_they_are_read() {
        let at = |h: u16, m: u16| az_locative(h * 60 + m);
        assert_eq!(at(3, 0), "da"); // sıfır
        assert_eq!(at(3, 10), "da"); // on
        assert_eq!(at(3, 15), "də"); // on beş
        assert_eq!(at(3, 20), "də"); // iyirmi
        assert_eq!(at(3, 30), "da"); // otuz
        assert_eq!(at(3, 40), "da"); // qırx
        assert_eq!(at(3, 45), "də"); // qırx beş
        assert_eq!(at(3, 46), "da"); // qırx altı
        assert_eq!(at(3, 49), "da"); // qırx doqquz
        assert_eq!(at(3, 50), "də"); // əlli
        assert_eq!(at(3, 7), "də"); // yeddi
    }
}
