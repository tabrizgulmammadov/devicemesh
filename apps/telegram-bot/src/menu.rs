//! The button menu in the chat (ADR 0025). Inline buttons edit one menu message, so every
//! action works by taps without the Mini App, a public endpoint or a typed Device ID.
//! A button press is a `callback_query`; its data is untrusted and parsed strictly.

use crate::i18n::Lang;
use crate::pairing::no_pending;
use crate::registry::{AuthState, DeviceRecord};
use crate::telegram::CallbackQuery;
use crate::text::{
    ago, alias, display_summary, op_label, outcome_label, remote_desktop_line, screen_marker, shown,
};
use crate::{Bot, BotError, CONFIRM_TTL_MS, Keys};
use devicemesh_protocol::{
    DeviceId, Folder, Op, VerifyingKey, fingerprint, key_from_text, key_to_text,
};
use devicemesh_release::Version;

/// Most device buttons on the first view; `/devices` lists all.
pub const MAX_DEVICE_BUTTONS: usize = 30;

/// A step that runs only after a second tap on its Yes button.
// `Op` holds a relay URL inline (ADR 0032); a few hundred bytes on the stack is fine here.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Power(Op),
    Approve,
    /// Delete an approved device, or reject a pending one.
    Delete,
}

/// What one button press asks for. Callback data holds at most 64 bytes (Bot API).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tap {
    Home,
    Pair,
    Device(DeviceId),
    /// The device page's Refresh: `status` now, then the page again with its answer.
    Refresh(DeviceId),
    /// A read-only command. `true`: the connection test, which shows the path.
    Read(Op, bool, DeviceId),
    Ask(Act, DeviceId),
    Yes(Act, DeviceId),
    /// Remote desktop, view only, with the one stored viewer (ADR 0026).
    Desktop(DeviceId),
    /// Yes to a `/desktop NAME control` question: the device and the viewer's fingerprint as a number.
    DesktopYes(DeviceId, u64),
    DesktopNo,
    /// Yes to a `/viewer add` question, for this viewer key.
    ViewerYes(VerifyingKey),
    ViewerNo,
    /// Update the bot itself to this release (ADR 0024, bot self-update). The button carries the
    /// version, so a press runs exactly what the button showed.
    BotUpdate(Version),
    /// The chat and page language (`/lang`).
    Lang(Lang),
    /// A document from the chat (by its message) goes to this device: None asks for the folder
    /// next (an agent from 1.10.0), Some is the owner's folder.
    FileTo(i64, DeviceId, Option<Folder>),
    /// Get this file (by its place in the device's last listing) from the device: the listing's
    /// folder and page, so a button of an older listing gets nothing.
    FileFrom(u8, Folder, u16, DeviceId),
    /// List this page (from 0) of this folder of the device.
    Folder(Folder, u16, DeviceId),
    /// A file the bot sent to the chat (by its message) goes on to this device, in the folder as
    /// for [`Tap::FileTo`].
    FileOn(i64, DeviceId, Option<Folder>),
    /// One picture of the device's screen to the chat ([`Op::Screenshot`]).
    Screenshot(DeviceId),
    /// The screen that the owner picked for a screenshot ([`Op::ScreenshotOf`]).
    Shot(DeviceId, devicemesh_protocol::ShotPick),
    /// Wake this device through a neighbour in its network ([`Op::Wake`], `/wake`).
    Wake(DeviceId),
}

const READS: [(&str, Op, bool); 5] = [
    ("s", Op::Status, false),
    ("u", Op::Uptime, false),
    ("n", Op::NetDiag, false),
    ("i", Op::PublicIp, false),
    ("c", Op::Uptime, true),
];

const ACTS: [(&str, Act); 5] = [
    ("r", Act::Power(Op::Restart)),
    ("h", Act::Power(Op::Shutdown)),
    ("k", Act::Power(Op::RotateKey)),
    ("a", Act::Approve),
    // "v" since revoke, so a menu sent before the rename still works.
    ("v", Act::Delete),
];

impl Tap {
    /// The callback data for this button.
    pub fn data(self) -> String {
        let read = |op, probe| {
            READS
                .iter()
                .find(|r| (r.1, r.2) == (op, probe))
                .map(|r| r.0)
        };
        let act_code = |a| match a {
            // The button carries its version, so the Yes runs exactly what the question showed.
            Act::Power(Op::Update(v)) => format!("u{v}"),
            _ => ACTS
                .iter()
                .find(|x| x.1 == a)
                .map_or("?".into(), |x| x.0.into()),
        };
        match self {
            Self::Home => "m".into(),
            Self::Pair => "p".into(),
            Self::Device(id) => format!("d:{id}"),
            Self::Refresh(id) => format!("f:{id}"),
            Self::Read(op, probe, id) => format!("r:{}:{id}", read(op, probe).unwrap_or("?")),
            Self::Ask(a, id) => format!("a:{}:{id}", act_code(a)),
            Self::Yes(a, id) => format!("y:{}:{id}", act_code(a)),
            Self::Desktop(id) => format!("x:{id}"),
            Self::DesktopYes(id, print) => format!("xy:{id}:{print:016x}"),
            Self::DesktopNo => "xn".into(),
            Self::ViewerYes(key) => format!("vy:{}", key_to_text(&key)),
            Self::ViewerNo => "vn".into(),
            Self::BotUpdate(v) => format!("b:{v}"),
            Self::Lang(l) => format!("l:{}", l.code()),
            Self::FileTo(tag, id, folder) => format!("g:{}:{id}", file_tag(tag, folder)),
            // Downloads, page 1: the form of buttons before folders.
            Self::FileFrom(n, Folder::Downloads, 0, id) => format!("h:{n}:{id}"),
            Self::FileFrom(n, f, page, id) => format!("h:{n}.{}.{page}:{id}", f.code()),
            Self::Folder(f, page, id) => format!("fo:{}.{page}:{id}", f.code()),
            Self::FileOn(tag, id, folder) => format!("j:{}:{id}", file_tag(tag, folder)),
            Self::Screenshot(id) => format!("sc:{id}"),
            Self::Shot(id, pick) => format!("sc:{id}:{}", crate::shot::pick_text(pick)),
            Self::Wake(id) => format!("wk:{id}"),
        }
    }

    /// The exact form [`Tap::data`] writes, or None.
    pub fn parse(data: &str) -> Option<Self> {
        let device = |s: &str| {
            let id: DeviceId = serde_json::from_value(serde_json::Value::from(s)).ok()?;
            (id.to_string() == s).then_some(id)
        };
        let mut parts = data.splitn(3, ':');
        Some(match (parts.next()?, parts.next(), parts.next()) {
            ("m", None, None) => Self::Home,
            ("p", None, None) => Self::Pair,
            ("x", Some(id), None) => Self::Desktop(device(id)?),
            ("xy", Some(id), Some(print)) => {
                let tag = u64::from_str_radix(print, 16).ok()?;
                (format!("{tag:016x}") == print).then_some(())?;
                Self::DesktopYes(device(id)?, tag)
            }
            ("xn", None, None) => Self::DesktopNo,
            ("vy", Some(key), None) => {
                let k = key_from_text(key).ok()?;
                (key_to_text(&k) == key).then_some(())?;
                Self::ViewerYes(k)
            }
            ("vn", None, None) => Self::ViewerNo,
            ("b", Some(v), None) => Self::BotUpdate(Version::parse(v)?),
            ("l", Some(l), None) => Self::Lang(Lang::parse(l)?),
            ("d", Some(id), None) => Self::Device(device(id)?),
            ("sc", Some(id), None) => Self::Screenshot(device(id)?),
            ("sc", Some(id), Some(at)) => {
                let tap = Self::Shot(device(id)?, crate::shot::parse_pick(at)?);
                (tap.data() == data).then_some(tap)?
            }
            ("wk", Some(id), None) => Self::Wake(device(id)?),
            ("h", Some(at), Some(id)) => {
                let mut parts = at.split('.');
                let n: u8 = parts.next()?.parse().ok()?;
                let (folder, page) = match (parts.next(), parts.next(), parts.next()) {
                    (None, None, None) => (Folder::Downloads, 0),
                    (Some(f), Some(p), None) => (Folder::parse(f)?, p.parse().ok()?),
                    _ => return None,
                };
                let tap = Self::FileFrom(n, folder, page, device(id)?);
                (tap.data() == data).then_some(tap)?
            }
            ("fo", Some(at), Some(id)) => {
                let (f, p) = at.split_once('.')?;
                let tap = Self::Folder(Folder::parse(f)?, p.parse().ok()?, device(id)?);
                (tap.data() == data).then_some(tap)?
            }
            ("g", Some(tag), Some(id)) => {
                let (t, folder) = parse_file_tag(tag)?;
                Self::FileTo(t, device(id)?, folder)
            }
            ("j", Some(tag), Some(id)) => {
                let (t, folder) = parse_file_tag(tag)?;
                Self::FileOn(t, device(id)?, folder)
            }
            ("f", Some(id), None) => Self::Refresh(device(id)?),
            ("r", Some(code), Some(id)) => {
                let (_, op, probe) = READS.iter().find(|r| r.0 == code)?;
                Self::Read(*op, *probe, device(id)?)
            }
            ("a" | "y", Some(code), Some(id)) => {
                let act = match code.strip_prefix('u') {
                    Some(v) => Act::Power(Op::Update(Version::parse(v)?)),
                    None => ACTS.iter().find(|x| x.0 == code)?.1,
                };
                if data.starts_with('a') {
                    Self::Ask(act, device(id)?)
                } else {
                    Self::Yes(act, device(id)?)
                }
            }
            _ => return None,
        })
    }
}

/// The message of a file and, once picked, its folder by its place in [`Folder::ALL`]:
/// `123` or `123.2`. Short, so a long message number and a Device ID fit in 64 bytes.
fn file_tag(tag: i64, folder: Option<Folder>) -> String {
    match folder.and_then(|f| Folder::ALL.iter().position(|x| *x == f)) {
        None => tag.to_string(),
        Some(i) => format!("{tag}.{i}"),
    }
}

/// The exact form [`file_tag`] writes.
fn parse_file_tag(text: &str) -> Option<(i64, Option<Folder>)> {
    let (tag, folder) = match text.split_once('.') {
        None => (text, None),
        Some((tag, i)) => {
            let i: usize = i.parse().ok()?;
            (tag, Some(*Folder::ALL.get(i)?))
        }
    };
    let t: i64 = tag.parse().ok()?;
    (file_tag(t, folder) == text).then_some((t, folder))
}

/// A menu message edit and the short note that answers the press, for the caller to send.
#[derive(Debug, PartialEq, Eq)]
pub struct TapAnswer {
    pub callback_id: String,
    /// Shown for a moment on top of the chat.
    pub notice: Option<String>,
    pub view: Option<MenuView>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct MenuView {
    pub chat_id: i64,
    pub message_id: i64,
    pub text: String,
    pub keys: Keys,
}

type Rows = Vec<Vec<(String, String)>>;

fn button(text: &str, tap: Tap) -> (String, String) {
    (text.into(), tap.data())
}

fn state_line(d: &DeviceRecord, now_ms: u64, l: Lang) -> String {
    match d.auth {
        AuthState::Authorized => {
            let screen = d
                .display
                .as_ref()
                .and_then(|s| screen_marker(&s.info, l))
                .map(|m| format!(" · {m}"))
                .unwrap_or_default();
            let seen = ago(now_ms, d.last_seen_at, l);
            t!(
                l,
                "seen {seen}{screen}",
                "son görülmə: {seen}{screen}",
                "был {seen}{screen}"
            )
        }
        AuthState::Pending => auth_word(d.auth, l).into(),
    }
}

/// The device state in a text.
pub(crate) fn auth_word(auth: AuthState, l: Lang) -> &'static str {
    match auth {
        AuthState::Authorized => ts!(l, "approved", "təsdiqlənib", "одобрено"),
        AuthState::Pending => ts!(
            l,
            "waiting for approval",
            "təsdiq gözləyir",
            "ждёт одобрения"
        ),
    }
}

/// The notice for a button this bot no longer offers.
fn older_menu(l: Lang) -> &'static str {
    ts!(
        l,
        "This button is from an older menu.",
        "Bu düymə köhnə menyudandır.",
        "Эта кнопка из старого меню.",
    )
}

/// What one press gives: a new chat message, a short notice on the press, and the menu's new
/// page. Each is optional.
#[derive(Default)]
struct Press {
    reply: Option<String>,
    notice: Option<String>,
    view: Option<(String, Keys)>,
}

impl Press {
    fn page(view: (String, Keys)) -> Self {
        Self {
            view: Some(view),
            ..Self::default()
        }
    }

    fn with_notice(mut self, notice: impl Into<String>) -> Self {
        self.notice = Some(notice.into());
        self
    }
}

/// The reply when a confirmed step no longer fits the device's state.
fn not_now(l: Lang) -> &'static str {
    ts!(
        l,
        "This step does not fit the device now.",
        "Bu addım cihazın hazırkı vəziyyətinə uyğun deyil.",
        "Этот шаг сейчас не подходит устройству.",
    )
}

fn allowed(act: Act, auth: AuthState) -> bool {
    match act {
        Act::Power(_) => auth == AuthState::Authorized,
        Act::Approve => auth == AuthState::Pending,
        Act::Delete => true,
    }
}

impl Bot {
    /// The first view: one button per device, then Pair and Refresh.
    pub(crate) fn menu_home(&self, now_ms: u64) -> (String, Keys) {
        // By group label, then the devices without one (`/group`).
        let devices: Vec<&DeviceRecord> = self.in_list_order();
        let pending = devices
            .iter()
            .filter(|d| d.auth == AuthState::Pending)
            .count();
        let l = self.lang();
        let mut text = match devices.len() {
            0 => ts!(
                l,
                "No devices yet. Tap Pair a device.",
                "Hələ cihaz yoxdur. \"Cihaz qoş\" düyməsinə basın.",
                "Устройств пока нет. Нажмите Подключить устройство.",
            )
            .to_string(),
            n => t!(
                l,
                "DeviceMesh: {n} devices, {pending} waiting for approval. Tap a device.",
                "DeviceMesh: {n} cihaz, onlardan {pending} təsdiq gözləyir. Cihazı seçin.",
                "DeviceMesh: устройств {n}, ждут одобрения {pending}. Нажмите на устройство.",
            ),
        };
        if devices.len() > MAX_DEVICE_BUTTONS {
            text.push_str(&t!(
                l,
                "\nThe first {MAX_DEVICE_BUTTONS} are shown; /devices lists all.",
                "\nYalnız ilk {MAX_DEVICE_BUTTONS} cihaz göstərilir; hamısını görmək üçün /devices \
                    göndərin.",
                "\nПоказаны первые {MAX_DEVICE_BUTTONS}; все — в /devices.",
            ));
        }
        let mut rows: Rows = devices
            .iter()
            .take(MAX_DEVICE_BUTTONS)
            .map(|d| {
                let group = d
                    .group
                    .as_deref()
                    .map(|g| format!("[{}] ", shown(g)))
                    .unwrap_or_default();
                let label = format!("{group}{} · {}", alias(d), state_line(d, now_ms, l));
                vec![button(&label, Tap::Device(d.device_id))]
            })
            .collect();
        rows.push(vec![button(
            ts!(l, "Pair a device", "Cihaz qoş", "Подключить устройство"),
            Tap::Pair,
        )]);
        if let Some(v) = self.bot_update_offer() {
            let running = crate::selfupdate::BOT_VERSION;
            text.push_str(&t!(
                l,
                "\nThe bot runs {running}; release {v} is out.",
                "\nBotda {running} versiyası işləyir; yeni {v} buraxılışı çıxıb.",
                "\nБот работает на {running}; вышел выпуск {v}.",
            ));
            rows.push(vec![button(
                &t!(
                    l,
                    "Update the bot to {v}",
                    "Botu {v} versiyasına yenilə",
                    "Обновить бота до {v}"
                ),
                Tap::BotUpdate(v),
            )]);
        }
        rows.push(vec![button(
            ts!(l, "Refresh", "Yenilə", "Обновить"),
            Tap::Home,
        )]);
        (text, Keys::Inline(rows))
    }

    /// One device: its details and the buttons its state allows. `head` goes on top.
    pub(crate) fn menu_device(
        &self,
        id: DeviceId,
        head: Option<String>,
        now_ms: u64,
    ) -> (String, Keys) {
        let l = self.lang();
        let Some(d) = self.state.registry.get(id) else {
            let (text, keys) = self.menu_home(now_ms);
            // A delete just took it: its reply says so, on top of the list.
            let gone = head.unwrap_or_else(|| {
                ts!(
                    l,
                    "This device is no longer in the list.",
                    "Bu cihaz artıq siyahıda yoxdur.",
                    "Этого устройства больше нет в списке.",
                )
                .into()
            });
            return (format!("{gone}\n\n{text}"), keys);
        };
        let field = |f: &Option<crate::registry::Field<String>>| {
            f.as_ref().map_or("?".into(), |f| shown(&f.value))
        };
        let mut text = head.map(|h| format!("{h}\n\n")).unwrap_or_default();
        let (name, os, os_version, agent) = (
            alias(d),
            field(&d.os),
            field(&d.os_version),
            field(&d.agent_version),
        );
        let (state, seen) = (auth_word(d.auth, l), ago(now_ms, d.last_seen_at, l));
        // A newer release shows next to the agent's version, at the top of the page.
        let offer = (d.auth == AuthState::Authorized)
            .then(|| self.update_offer(d))
            .flatten();
        let agent = match offer {
            Some(v) => t!(
                l,
                "{agent} ({v} is out)",
                "{agent} ({v} çıxıb)",
                "{agent} (вышла {v})"
            ),
            None => agent,
        };
        // The version already names the system ("Windows 11 Pro", "macOS 27.0.1").
        let os = if os_version == "?" || os_version.is_empty() {
            os
        } else {
            os_version
        };
        text.push_str(&t!(
            l,
            "{name}\nOS: {os}\nAgent: {agent}\nState: {state}\nLast seen: {seen}",
            "{name}\nƏS: {os}\nAgent: {agent}\nVəziyyət: {state}\nSon görülmə: {seen}",
            "{name}\nОС: {os}\nАгент: {agent}\nСостояние: {state}\nПоследний раз: {seen}",
        ));
        if d.name.is_some() {
            let reported = crate::text::agent_alias(d);
            text.push_str(&t!(
                l,
                "\nName on the device: {reported}",
                "\nCihazdakı ad: {reported}",
                "\nИмя на устройстве: {reported}",
            ));
        }
        if let Some(group) = d.group.as_deref().map(shown) {
            text.push_str(&t!(
                l,
                "\nGroup: {group}",
                "\nQrup: {group}",
                "\nГруппа: {group}",
            ));
        }
        if let Some(last) = self.last.get(&id) {
            let (op, outcome, at) = (
                op_label(last.op, l),
                outcome_label(last.outcome, l),
                ago(now_ms, last.at, l),
            );
            text.push_str(&t!(
                l,
                "\nLast command: {op}: {outcome}, {at}",
                "\nSon əmr: {op}: {outcome}, {at}",
                "\nПоследняя команда: {op}: {outcome}, {at}",
            ));
        }
        if d.auth == AuthState::Authorized {
            text.push_str(&match &d.display {
                Some(s) => {
                    let (summary, at, desk) = (
                        display_summary(&s.info, l),
                        ago(now_ms, s.at, l),
                        remote_desktop_line(&s.info, l),
                    );
                    t!(
                        l,
                        "\nDisplay: {summary}, seen {at}\n{desk}",
                        "\nEkran: {summary}; son yoxlama: {at}\n{desk}",
                        "\nЭкран: {summary}, данные {at}\n{desk}",
                    )
                }
                None => ts!(
                    l,
                    "\nDisplay: not reported yet. Tap Refresh.",
                    "\nEkran: məlumat hələ gəlməyib. \"Yenilə\" düyməsinə basın.",
                    "\nЭкран: пока не сообщён. Нажмите Обновить.",
                )
                .into(),
            });
        }
        text.push_str(&format!("\nDevice ID: {id}"));
        if d.auth == AuthState::Pending {
            let fp = key_from_text(&d.public_key).map_or_else(|_| "?".into(), |k| fingerprint(&k));
            text.push_str(&t!(
                l,
                "\nFingerprint: {fp}",
                "\nBarmaq izi: {fp}",
                "\nОтпечаток: {fp}"
            ));
        }
        let read = |label, op, probe| button(label, Tap::Read(op, probe, id));
        let ask = |label, act| button(label, Tap::Ask(act, id));
        let mut rows: Rows = match d.auth {
            AuthState::Authorized => vec![
                vec![
                    read(ts!(l, "Status", "Vəziyyət", "Состояние"), Op::Status, false),
                    read(
                        ts!(l, "Uptime", "İşləmə müddəti", "Время работы"),
                        Op::Uptime,
                        false,
                    ),
                ],
                vec![
                    read(ts!(l, "Network", "Şəbəkə", "Сеть"), Op::NetDiag, false),
                    read(
                        ts!(l, "Public IP", "Açıq IP", "Публичный IP"),
                        Op::PublicIp,
                        false,
                    ),
                ],
                vec![
                    read(
                        ts!(l, "Connection test", "Bağlantı testi", "Проверка связи"),
                        Op::Uptime,
                        true,
                    ),
                    button(
                        ts!(l, "View screen", "Ekrana bax", "Смотреть экран"),
                        Tap::Desktop(id),
                    ),
                ],
                vec![button(
                    ts!(l, "Screenshot", "Ekran şəkli", "Снимок экрана"),
                    Tap::Screenshot(id),
                )],
                vec![
                    ask(
                        ts!(l, "Restart", "Yenidən başlat", "Перезагрузить"),
                        Act::Power(Op::Restart),
                    ),
                    ask(
                        ts!(l, "Shut down", "Söndür", "Выключить"),
                        Act::Power(Op::Shutdown),
                    ),
                ],
                vec![
                    ask(
                        ts!(l, "New key", "Yeni açar", "Новый ключ"),
                        Act::Power(Op::RotateKey),
                    ),
                    ask(ts!(l, "Delete", "Sil", "Удалить"), Act::Delete),
                ],
            ],
            AuthState::Pending => vec![vec![
                ask(ts!(l, "Approve", "Təsdiqlə", "Одобрить"), Act::Approve),
                ask(ts!(l, "Reject", "Rədd et", "Отклонить"), Act::Delete),
            ]],
        };
        // A newer release: the first row, not under Delete.
        if let Some(v) = offer {
            rows.insert(
                0,
                vec![button(
                    &t!(
                        l,
                        "Update to {v}",
                        "{v} versiyasına yenilə",
                        "Обновить до {v}"
                    ),
                    Tap::Ask(Act::Power(Op::Update(v)), id),
                )],
            );
        }
        // Not heard from lately and a known network card: Wake first.
        if self.wake_offered(id, now_ms) {
            rows.insert(
                0,
                vec![button(ts!(l, "Wake", "Oyat", "Разбудить"), Tap::Wake(id))],
            );
        }
        let mut last = vec![button(
            ts!(l, "« All devices", "« Bütün cihazlar", "« Все устройства"),
            Tap::Home,
        )];
        if d.auth == AuthState::Authorized {
            last.insert(
                0,
                button(ts!(l, "Refresh", "Yenilə", "Обновить"), Tap::Refresh(id)),
            );
        }
        rows.push(last);
        (text, Keys::Inline(rows))
    }

    /// The newest release, if it is newer than the agent the device last reported.
    pub(crate) fn update_offer(&self, d: &DeviceRecord) -> Option<Version> {
        let latest = self.latest_release?;
        let running = d
            .agent_version
            .as_ref()
            .and_then(|f| Version::parse(&f.value));
        // Callback data holds 64 bytes: "y:u" + version + ":" + Device ID.
        let fits = latest.to_string().len() <= 24;
        (fits && running.is_none_or(|r| latest > r)).then_some(latest)
    }

    /// The question before a step that needs a second tap.
    fn menu_confirm(&self, act: Act, id: DeviceId) -> (String, Keys) {
        let name = self.name(id);
        let l = self.lang();
        let (text, yes) = match act {
            Act::Power(op) => (
                format!(
                    "{}{}",
                    self.power_question(op, id),
                    ts!(
                        l,
                        "This question works for 2 minutes.",
                        "Bu sual 2 dəqiqə qüvvədədir.",
                        "Этот вопрос действует 2 минуты.",
                    )
                ),
                match op {
                    Op::Shutdown => ts!(l, "Yes, shut down", "Bəli, söndür", "Да, выключить"),
                    Op::RotateKey => ts!(l, "Yes, new key", "Bəli, yeni açar", "Да, новый ключ"),
                    Op::Update(_) => ts!(l, "Yes, update", "Bəli, yenilə", "Да, обновить"),
                    _ => ts!(
                        l,
                        "Yes, restart",
                        "Bəli, yenidən başlat",
                        "Да, перезагрузить"
                    ),
                },
            ),
            Act::Approve => {
                let fp = self
                    .state
                    .registry
                    .get(id)
                    .and_then(|d| key_from_text(&d.public_key).ok())
                    .map_or_else(|| "?".into(), |k| fingerprint(&k));
                (
                    t!(
                        l,
                        "Approve {name}?\nDevice ID: {id}\n\nCompare this fingerprint with the \
                         one the device printed:\n{fp}\nApprove only if they are the same.",
                        "{name} təsdiqlənsin?\nDevice ID: {id}\n\nBu barmaq izini cihazın \
                         göstərdiyi ilə müqayisə edin:\n{fp}\nYalnız eynidirsə təsdiqləyin.",
                        "Одобрить {name}?\nDevice ID: {id}\n\nСравните этот отпечаток с тем, \
                         что показало устройство:\n{fp}\nОдобряйте, только если они совпадают.",
                    ),
                    ts!(l, "Yes, approve", "Bəli, təsdiqlə", "Да, одобрить"),
                )
            }
            Act::Delete if self.auth(id) == Some(AuthState::Pending) => (
                t!(
                    l,
                    "Reject {name}?\nDevice ID: {id}\n\nIt is deleted from the bot. To use it, \
                     pair it again.",
                    "{name} rədd edilsin?\nDevice ID: {id}\n\nCihaz botdan silinəcək. Ondan \
                     istifadə etmək üçün onu yenidən qoşmalısınız.",
                    "Отклонить {name}?\nDevice ID: {id}\n\nОно будет удалено из бота. Чтобы \
                     пользоваться им, подключите его заново.",
                ),
                ts!(l, "Yes, reject", "Bəli, rədd et", "Да, отклонить"),
            ),
            Act::Delete => (
                t!(
                    l,
                    "Delete {name}?\nDevice ID: {id}\n\nIt is removed from the bot: no commands \
                     reach it, and its events are rejected. If it is online, the computer also \
                     forgets this pairing. To use it again, here or with another Telegram account, \
                     pair it again.",
                    "{name} silinsin?\nDevice ID: {id}\n\nCihaz botdan silinəcək: ona əmrlər \
                     çatmayacaq, onun hadisələri isə rədd ediləcək. Kompüter şəbəkədədirsə, o da \
                     bu qoşulmanı unudacaq. Ondan yenidən istifadə etmək üçün (burada və ya başqa \
                     Telegram hesabı ilə) onu yenidən qoşun.",
                    "Удалить {name}?\nDevice ID: {id}\n\nОно будет удалено из бота: команды до него \
                     не дойдут, а его события будут отклоняться. Если компьютер в сети, он тоже \
                     забудет это подключение. Чтобы снова пользоваться им, здесь или с другим \
                     аккаунтом Telegram, подключите его заново.",
                ),
                ts!(l, "Yes, delete", "Bəli, sil", "Да, удалить"),
            ),
        };
        let rows = vec![
            vec![button(yes, Tap::Yes(act, id))],
            vec![button(
                ts!(l, "Cancel", "Ləğv et", "Отмена"),
                Tap::Device(id),
            )],
        ];
        (text, Keys::Inline(rows))
    }

    /// One button press from the owner. Returns a chat reply for a new message, if any;
    /// the menu edit and the press answer wait in [`Bot::take_taps`].
    pub(crate) fn tap(
        &mut self,
        update_id: i64,
        q: &CallbackQuery,
        now_ms: u64,
    ) -> Result<Option<(i64, String)>, BotError> {
        let Some(msg) = &q.message else {
            return Ok(self.ignore());
        };
        // Only the owner's private chat with the bot (ADR 0009).
        if msg.chat.kind != "private"
            || msg.chat.id != q.from.id
            || self.owner_user != Some(q.from.id)
        {
            return Ok(self.ignore());
        }
        let chat = msg.chat.id;
        let press = match q.data.as_deref().and_then(Tap::parse) {
            None => Press::page(self.menu_home(now_ms)).with_notice(older_menu(self.lang())),
            Some(tap) => self.press(update_id, (chat, msg.message_id), tap, now_ms)?,
        };
        self.taps.push(TapAnswer {
            callback_id: q.id.clone(),
            notice: press.notice,
            view: press.view.map(|(text, keys)| MenuView {
                chat_id: chat,
                message_id: msg.message_id,
                text,
                keys,
            }),
        });
        Ok(press.reply.map(|t| (chat, t)))
    }

    /// What one known button does. `menu`: the chat and the message of the menu pressed.
    fn press(
        &mut self,
        update_id: i64,
        menu: (i64, i64),
        tap: Tap,
        now_ms: u64,
    ) -> Result<Press, BotError> {
        let chat = menu.0;
        let l = self.lang();
        Ok(match tap {
            Tap::Home => Press::page(self.menu_home(now_ms)),
            Tap::FileFrom(n, folder, page, id) => Press {
                notice: Some(self.file_from_tap(update_id, chat, n, (folder, page), id, now_ms)?),
                ..Press::default()
            },
            Tap::Folder(folder, page, id) => Press {
                notice: Some(self.folder_tap(update_id, chat, folder, page, id, now_ms)?),
                ..Press::default()
            },
            // The file keeps its caption and buttons: it can go to another device too. The
            // folder question, if any, comes as a new message.
            Tap::FileOn(tag, id, folder) => {
                match self.chat_file_on(chat, tag, id, folder, now_ms) {
                    crate::chatfile::Picked::Note(note) => Press {
                        notice: Some(note),
                        ..Press::default()
                    },
                    crate::chatfile::Picked::Folder(text, keys) => {
                        self.keys = keys;
                        Press {
                            reply: Some(text),
                            ..Press::default()
                        }
                    }
                }
            }
            Tap::FileTo(tag, id, folder) => {
                // The question becomes the folder question, or the note without buttons, so it
                // is not pressed twice.
                let view = match self.chat_file_to(chat, tag, id, folder, now_ms) {
                    crate::chatfile::Picked::Note(note) => (note, Keys::Inline(Vec::new())),
                    crate::chatfile::Picked::Folder(text, keys) => (text, keys),
                };
                Press {
                    view: Some(view),
                    ..Press::default()
                }
            }
            Tap::Lang(lang) => {
                self.set_lang(lang, true)?;
                self.lang_changed = true;
                Press {
                    view: Some((self.lang_text(), self.lang_keys())),
                    ..Press::default()
                }
            }
            Tap::BotUpdate(v) => {
                let notice = if self.bot_update_offer() == Some(v) {
                    self.self_update = Some(v);
                    t!(
                        l,
                        "Updating the bot to {v}. It restarts and tells you here.",
                        "Bot {v} versiyasına yenilənir. O, yenidən başlayacaq və burada xəbər \
                            verəcək.",
                        "Бот обновляется до {v}. Он перезапустится и сообщит здесь.",
                    )
                } else {
                    older_menu(l).into()
                };
                // After the choice: the home page shows the update that runs now.
                Press::page(self.menu_home(now_ms)).with_notice(notice)
            }
            Tap::Pair => Press {
                reply: Some(self.open_pairing(now_ms)?),
                notice: Some(
                    ts!(
                        l,
                        "The pairing steps are in a new message.",
                        "Qoşma addımları yeni mesajda göndərildi.",
                        "Шаги подключения — в новом сообщении.",
                    )
                    .into(),
                ),
                view: None,
            },
            Tap::Device(id) => Press::page(self.menu_device(id, None, now_ms)),
            Tap::Refresh(id) => self.press_refresh(update_id, menu, id, now_ms)?,
            t @ (Tap::Desktop(_)
            | Tap::DesktopYes(..)
            | Tap::DesktopNo
            | Tap::ViewerYes(_)
            | Tap::ViewerNo) => {
                let (reply, notice, view) = self.desktop_tap(update_id, chat, t, now_ms)?;
                Press {
                    reply,
                    notice,
                    view,
                }
            }
            // The text names the neighbour that sends the signal, or why none can: a message.
            Tap::Wake(id) => Press {
                reply: Some(self.wake(update_id, chat, id, now_ms)?),
                ..Press::default()
            },
            t @ (Tap::Screenshot(_) | Tap::Shot(..)) => {
                let (id, pick) = match t {
                    Tap::Shot(id, pick) => (id, Some(pick)),
                    Tap::Screenshot(id) => (id, None),
                    _ => unreachable!(),
                };
                let name = self.name(id);
                match self.screenshot(update_id, chat, id, pick, now_ms)? {
                    // Can be longer than a notice holds: a message.
                    Some(why) => Press {
                        reply: Some(why),
                        ..Press::default()
                    },
                    None => Press::default().with_notice(t!(
                        l,
                        "Asking {name} for a picture of its screen. It comes as a new message.",
                        "{name} cihazından ekranın şəkli istənilir. Şəkil yeni mesajda gələcək.",
                        "Запрос снимка экрана у {name}. Он придёт новым сообщением.",
                    )),
                }
            }
            Tap::Read(op, probe, id) => {
                if self.auth(id) == Some(AuthState::Authorized) {
                    self.queue_dial(update_id, chat, op, id, now_ms, probe)?;
                    let name = self.name(id);
                    Press::default().with_notice(t!(
                        l,
                        "Asking {name}. The answer comes as a new message.",
                        "{name} cihazına sorğu göndərilir. Cavab yeni mesajda gələcək.",
                        "Запрос к {name}. Ответ придёт новым сообщением.",
                    ))
                } else {
                    Press::page(
                        self.menu_device(
                            id,
                            Some(
                                ts!(
                                    l,
                                    "Only an approved device gets commands.",
                                    "Əmrləri yalnız təsdiqlənmiş cihaz alır.",
                                    "Команды получает только одобренное устройство.",
                                )
                                .into(),
                            ),
                            now_ms,
                        ),
                    )
                }
            }
            Tap::Ask(act, id) => Press::page(match self.auth(id) {
                Some(a) if allowed(act, a) => {
                    self.tap_confirm = Some((act, id, now_ms + CONFIRM_TTL_MS));
                    self.menu_confirm(act, id)
                }
                _ => self.menu_device(id, Some(not_now(l).into()), now_ms),
            }),
            Tap::Yes(act, id) => {
                let head = self.confirmed(update_id, menu, act, id, now_ms)?;
                Press::page(self.menu_device(id, Some(head), now_ms))
            }
        })
    }

    /// Refresh: ask an approved device for its status; the page updates when it answers.
    fn press_refresh(
        &mut self,
        update_id: i64,
        (chat, message_id): (i64, i64),
        id: DeviceId,
        now_ms: u64,
    ) -> Result<Press, BotError> {
        if self.auth(id) != Some(AuthState::Authorized) {
            return Ok(Press::page(self.menu_device(id, None, now_ms)));
        }
        self.queue_dial(update_id, chat, Op::Status, id, now_ms, false)?;
        if let Some(d) = self.dials.last_mut() {
            d.menu = Some((chat, message_id));
        }
        let name = self.name(id);
        let l = self.lang();
        let head = t!(
            l,
            "Asking {name}…",
            "{name} cihazına sorğu göndərilir…",
            "Запрос к {name}…"
        );
        let page = self.menu_device(id, Some(head), now_ms);
        Ok(Press::page(page).with_notice(t!(
            l,
            "Asking {name}. This page updates when it answers.",
            "{name} cihazına sorğu göndərilir. Cihaz cavab verəndə bu səhifə yenilənəcək.",
            "Запрос к {name}. Страница обновится, когда придёт ответ.",
        )))
    }

    /// The owner pressed Yes: run the step only for the last question, for this device and step,
    /// in time, and while it still fits the device (T1, T12). Returns the device page's head line.
    /// A delete that asks the device first redraws `menu` when it ends.
    fn confirmed(
        &mut self,
        update_id: i64,
        menu: (i64, i64),
        act: Act,
        id: DeviceId,
        now_ms: u64,
    ) -> Result<String, BotError> {
        let chat = menu.0;
        let asked = self.tap_confirm.take();
        let fresh = asked.is_some_and(|(a, d, exp)| a == act && d == id && now_ms <= exp);
        let l = self.lang();
        Ok(match self.auth(id) {
            Some(a) if fresh && allowed(act, a) => match act {
                Act::Power(op) => {
                    self.queue_dial(update_id, chat, op, id, now_ms, false)?;
                    let name = self.name(id);
                    t!(
                        l,
                        "Sent to {name}. The result comes as a new message.",
                        "{name} cihazına göndərildi. Nəticə yeni mesajda gələcək.",
                        "Отправлено на {name}. Результат придёт новым сообщением.",
                    )
                }
                Act::Approve => self
                    .approve(id, now_ms)?
                    .unwrap_or_else(|| no_pending(l).into()),
                Act::Delete => {
                    let queued = self.dials.len();
                    let head = self
                        .delete(update_id, chat, id, now_ms)?
                        .unwrap_or_else(|| not_now(l).into());
                    if self.dials.len() > queued
                        && let Some(d) = self.dials.last_mut()
                    {
                        d.menu = Some(menu);
                    }
                    head
                }
            },
            _ if fresh => not_now(l).into(),
            _ => ts!(
                l,
                "This question expired or was replaced. Tap the step again.",
                "Bu sualın vaxtı bitib və ya onu yeni sual əvəz edib. Həmin addımın düyməsinə \
                    yenidən basın.",
                "Этот вопрос истёк или заменён. Нажмите шаг ещё раз.",
            )
            .into(),
        })
    }

    /// The `/lang` question and its answer after a press.
    pub(crate) fn lang_text(&self) -> String {
        let name = self.lang().name();
        t!(
            self.lang(),
            "Language: {name}. Pick the language of this chat and of the DeviceMesh app.",
            "Dil: {name}. Bu söhbətin və DeviceMesh tətbiqinin dilini seçin.",
            "Язык: {name}. Выберите язык этого чата и приложения DeviceMesh.",
        )
    }

    /// One button per language; the current one has a mark.
    pub(crate) fn lang_keys(&self) -> Keys {
        let row = Lang::ALL
            .iter()
            .map(|&l| {
                let mark = if l == self.lang() { "✓ " } else { "" };
                button(&format!("{mark}{}", l.name()), Tap::Lang(l))
            })
            .collect();
        Keys::Inline(vec![row])
    }

    /// Menu edits and press answers for the caller to send.
    pub fn take_taps(&mut self) -> Vec<TapAnswer> {
        std::mem::take(&mut self.taps)
    }
}
