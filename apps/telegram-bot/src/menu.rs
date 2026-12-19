//! The button menu in the chat (ADR 0025). Inline buttons edit one menu message, so every
//! action works by taps without the Mini App, a public endpoint or a typed Device ID.
//! A button press is a `callback_query`; its data is untrusted and parsed strictly.

use crate::pairing::NO_PENDING;
use crate::registry::{AuthState, DeviceRecord};
use crate::telegram::CallbackQuery;
use crate::text::{alias, op_name, shown};
use crate::{Bot, BotError, CONFIRM_TTL_MS, Keys};
use devicemesh_protocol::{DeviceId, Op, VerifyingKey, fingerprint, key_from_text, key_to_text};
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
    Revoke,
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
    ("v", Act::Revoke),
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
            ("d", Some(id), None) => Self::Device(device(id)?),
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

/// "5 min ago". 0 is "never".
pub(crate) fn ago(now_ms: u64, at: u64) -> String {
    if at == 0 {
        return "never".into();
    }
    let s = now_ms.saturating_sub(at) / 1000;
    match s {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", s / 60),
        3600..86_400 => format!("{} h ago", s / 3600),
        _ => format!("{} days ago", s / 86_400),
    }
}

fn state_line(d: &DeviceRecord, now_ms: u64) -> String {
    match d.auth {
        AuthState::Authorized => {
            let screen = d
                .display
                .as_ref()
                .and_then(|s| s.info.marker())
                .map(|m| format!(" · {m}"))
                .unwrap_or_default();
            format!("seen {}{screen}", ago(now_ms, d.last_seen_at))
        }
        AuthState::Pending => "waiting for approval".into(),
        AuthState::Revoked => "revoked".into(),
    }
}

/// The notice for a button this bot no longer offers.
const OLDER_MENU: &str = "This button is from an older menu.";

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
const NOT_NOW: &str = "This step does not fit the device now.";

fn allowed(act: Act, auth: AuthState) -> bool {
    match act {
        Act::Power(_) => auth == AuthState::Authorized,
        Act::Approve => auth == AuthState::Pending,
        Act::Revoke => auth != AuthState::Revoked,
    }
}

impl Bot {
    /// The first view: one button per device, then Pair and Refresh.
    pub(crate) fn menu_home(&self, now_ms: u64) -> (String, Keys) {
        let devices: Vec<&DeviceRecord> = self.state.registry.devices().collect();
        let pending = devices
            .iter()
            .filter(|d| d.auth == AuthState::Pending)
            .count();
        let mut text = match devices.len() {
            0 => "No devices yet. Tap Pair a device.".to_string(),
            n => format!("DeviceMesh: {n} devices, {pending} waiting for approval. Tap a device."),
        };
        if devices.len() > MAX_DEVICE_BUTTONS {
            text.push_str(&format!(
                "\nThe first {MAX_DEVICE_BUTTONS} are shown; /devices lists all."
            ));
        }
        let mut rows: Rows = devices
            .iter()
            .take(MAX_DEVICE_BUTTONS)
            .map(|d| {
                let label = format!("{} · {}", alias(d), state_line(d, now_ms));
                vec![button(&label, Tap::Device(d.device_id))]
            })
            .collect();
        rows.push(vec![button("Pair a device", Tap::Pair)]);
        if let Some(v) = self.bot_update_offer() {
            text.push_str(&format!(
                "\nThe bot runs {}; release {v} is out.",
                crate::selfupdate::BOT_VERSION
            ));
            rows.push(vec![button(
                &format!("Update the bot to {v}"),
                Tap::BotUpdate(v),
            )]);
        }
        rows.push(vec![button("Refresh", Tap::Home)]);
        (text, Keys::Inline(rows))
    }

    /// One device: its details and the buttons its state allows. `head` goes on top.
    pub(crate) fn menu_device(
        &self,
        id: DeviceId,
        head: Option<String>,
        now_ms: u64,
    ) -> (String, Keys) {
        let Some(d) = self.state.registry.get(id) else {
            let (text, keys) = self.menu_home(now_ms);
            return (
                format!("This device is no longer in the list.\n\n{text}"),
                keys,
            );
        };
        let field = |f: &Option<crate::registry::Field<String>>| {
            f.as_ref().map_or("?".into(), |f| shown(&f.value))
        };
        let mut text = head.map(|h| format!("{h}\n\n")).unwrap_or_default();
        text.push_str(&format!(
            "{}\nOS: {} {}\nAgent: {}\nState: {}\nLast seen: {}",
            alias(d),
            field(&d.os),
            field(&d.os_version),
            field(&d.agent_version),
            match d.auth {
                AuthState::Authorized => "approved",
                AuthState::Pending => "waiting for approval",
                AuthState::Revoked => "revoked",
            },
            ago(now_ms, d.last_seen_at),
        ));
        if let Some(l) = self.last.get(&id) {
            text.push_str(&format!(
                "\nLast command: {} {}, {}",
                op_name(l.op),
                l.outcome,
                ago(now_ms, l.at)
            ));
        }
        if d.auth == AuthState::Authorized {
            text.push_str(&match &d.display {
                Some(s) => format!(
                    "\nDisplay: {}, seen {}\n{}",
                    s.info.summary(),
                    ago(now_ms, s.at),
                    s.info.remote_desktop_line()
                ),
                None => "\nDisplay: not reported yet. Tap Refresh; older agents do not report it."
                    .into(),
            });
        }
        text.push_str(&format!("\nDevice ID: {id}"));
        if d.auth == AuthState::Pending {
            let fp = key_from_text(&d.public_key).map_or_else(|_| "?".into(), |k| fingerprint(&k));
            text.push_str(&format!("\nFingerprint: {fp}"));
        }
        let read = |label, op, probe| button(label, Tap::Read(op, probe, id));
        let ask = |label, act| button(label, Tap::Ask(act, id));
        let mut rows: Rows = match d.auth {
            AuthState::Authorized => vec![
                vec![
                    read("Status", Op::Status, false),
                    read("Uptime", Op::Uptime, false),
                ],
                vec![
                    read("Net diag", Op::NetDiag, false),
                    read("Public IP", Op::PublicIp, false),
                ],
                vec![
                    read("Connection test", Op::Uptime, true),
                    button("Remote desktop", Tap::Desktop(id)),
                ],
                vec![
                    ask("Restart", Act::Power(Op::Restart)),
                    ask("Shut down", Act::Power(Op::Shutdown)),
                ],
                vec![
                    ask("New key", Act::Power(Op::RotateKey)),
                    ask("Revoke", Act::Revoke),
                ],
            ],
            AuthState::Pending => vec![vec![
                ask("Approve", Act::Approve),
                ask("Reject", Act::Revoke),
            ]],
            AuthState::Revoked => Vec::new(),
        };
        if d.auth == AuthState::Authorized
            && let Some(v) = self.update_offer(d)
        {
            rows.push(vec![button(
                &format!("Update to {v}"),
                Tap::Ask(Act::Power(Op::Update(v)), id),
            )]);
        }
        let mut last = vec![button("« All devices", Tap::Home)];
        if d.auth == AuthState::Authorized {
            last.insert(0, button("Refresh", Tap::Refresh(id)));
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
        let (text, yes) = match act {
            Act::Power(op) => (
                format!(
                    "{}This question works for 2 minutes.",
                    self.power_question(op, id)
                ),
                match op {
                    Op::Shutdown => "Yes, shut down",
                    Op::RotateKey => "Yes, new key",
                    Op::Update(_) => "Yes, update",
                    _ => "Yes, restart",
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
                    format!(
                        "Approve {name}?\nDevice ID: {id}\n\nCompare this fingerprint with the \
                         one the device printed:\n{fp}\nApprove only if they are the same."
                    ),
                    "Yes, approve",
                )
            }
            Act::Revoke => (
                format!(
                    "Revoke {name}?\nDevice ID: {id}\n\nIts events are rejected from now on. \
                     To use it again, pair it again."
                ),
                "Yes, revoke",
            ),
        };
        let rows = vec![
            vec![button(yes, Tap::Yes(act, id))],
            vec![button("Cancel", Tap::Device(id))],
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
            None => Press::page(self.menu_home(now_ms)).with_notice(OLDER_MENU),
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
        Ok(match tap {
            Tap::Home => Press::page(self.menu_home(now_ms)),
            Tap::BotUpdate(v) => {
                let notice = if self.bot_update_offer() == Some(v) {
                    self.self_update = Some(v);
                    format!("Updating the bot to {v}. It restarts and tells you here.")
                } else {
                    OLDER_MENU.into()
                };
                // After the choice: the home page shows the update that runs now.
                Press::page(self.menu_home(now_ms)).with_notice(notice)
            }
            Tap::Pair => Press {
                reply: Some(self.open_pairing(now_ms)?),
                notice: Some("The pairing code is in a new message.".into()),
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
            Tap::Read(op, probe, id) => {
                if self.auth(id) == Some(AuthState::Authorized) {
                    self.queue_dial(update_id, chat, op, id, now_ms, probe)?;
                    Press::default().with_notice(format!(
                        "Asking {}. The answer comes as a new message.",
                        self.name(id)
                    ))
                } else {
                    Press::page(self.menu_device(
                        id,
                        Some("Only an approved device gets commands.".into()),
                        now_ms,
                    ))
                }
            }
            Tap::Ask(act, id) => Press::page(match self.auth(id) {
                Some(a) if allowed(act, a) => {
                    self.tap_confirm = Some((act, id, now_ms + CONFIRM_TTL_MS));
                    self.menu_confirm(act, id)
                }
                _ => self.menu_device(id, Some(NOT_NOW.into()), now_ms),
            }),
            Tap::Yes(act, id) => {
                let head = self.confirmed(update_id, chat, act, id, now_ms)?;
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
        let page = self.menu_device(id, Some(format!("Asking {name}…")), now_ms);
        Ok(Press::page(page)
            .with_notice(format!("Asking {name}. This page updates when it answers.")))
    }

    /// The owner pressed Yes: run the step only for the last question, for this device and step,
    /// in time, and while it still fits the device (T1, T12). Returns the device page's head line.
    fn confirmed(
        &mut self,
        update_id: i64,
        chat: i64,
        act: Act,
        id: DeviceId,
        now_ms: u64,
    ) -> Result<String, BotError> {
        let asked = self.tap_confirm.take();
        let fresh = asked.is_some_and(|(a, d, exp)| a == act && d == id && now_ms <= exp);
        Ok(match self.auth(id) {
            Some(a) if fresh && allowed(act, a) => match act {
                Act::Power(op) => {
                    self.queue_dial(update_id, chat, op, id, now_ms, false)?;
                    format!(
                        "Sent to {}. The result comes as a new message.",
                        self.name(id)
                    )
                }
                Act::Approve => self
                    .approve(id, now_ms)?
                    .unwrap_or_else(|| NO_PENDING.into()),
                Act::Revoke => self.revoke(id, now_ms)?.unwrap_or_else(|| NOT_NOW.into()),
            },
            _ if fresh => NOT_NOW.into(),
            _ => "This question expired or was replaced. Tap the step again.".into(),
        })
    }

    /// Menu edits and press answers for the caller to send.
    pub fn take_taps(&mut self) -> Vec<TapAnswer> {
        std::mem::take(&mut self.taps)
    }
}
