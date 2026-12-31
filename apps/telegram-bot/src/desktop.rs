//! Remote desktop in the chat (ADR 0026, Decisions 3, 4 and 9): `/viewer` adds, lists and removes
//! the owner's viewer apps, and `/desktop` sends a grant for one stored viewer and answers with the
//! viewer link. A grant only ever names a viewer key that the owner added with a Yes.

use crate::i18n::Lang;
use crate::menu::Tap;
use crate::registry::AuthState;
use crate::text::ago;
use crate::text::shown_text;
use crate::{Bot, BotError, CONFIRM_TTL_MS, Dial, Keys};
pub use devicemesh_protocol::DesktopMode;
use devicemesh_protocol::{
    DesktopGrant, DeviceId, GRANT_TTL_MS, Op, OpResult, OpState, Reject, Uuid, VerifyingKey,
    ViewerKey, ViewerLink, fingerprint, key_from_text, key_to_text,
};
use serde::{Deserialize, Serialize};

/// The grant ends this much before [`GRANT_TTL_MS`] after the decision, so the agent, which
/// counts from the later `issued_at` of the dial, never finds it too long.
pub const GRANT_MARGIN_MS: u64 = 5_000;

/// One viewer app the owner added (`/viewer add`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Viewer {
    /// The viewer's public key, base64url, as the viewer shows it.
    pub key: String,
    pub added_at: u64,
}

impl Viewer {
    pub fn fingerprint(&self) -> String {
        key_from_text(&self.key).map_or_else(|_| "?".into(), |k| fingerprint(&k))
    }
}

fn viewer_usage(l: Lang) -> &'static str {
    ts!(
        l,
        "Send /viewer to list your viewers, /viewer add CODE with the code that DeviceMesh \
         Viewer shows, or /viewer revoke FINGERPRINT to remove one.",
        "Baxış proqramlarının siyahısı üçün /viewer, DeviceMesh Viewer-in göstərdiyi kodu əlavə \
         etmək üçün /viewer add KOD, birini silmək üçün /viewer revoke BARMAQ-İZİ göndərin.",
        "Отправьте /viewer для списка программ просмотра, /viewer add КОД с кодом, который \
         показывает DeviceMesh Viewer, или /viewer revoke ОТПЕЧАТОК, чтобы удалить одну.",
    )
}

fn desktop_usage(l: Lang) -> &'static str {
    ts!(
        l,
        "Send /desktop NAME to view the screen of a device, /desktop NAME control to also use \
         its mouse and keyboard, or /desktop NAME stop to end a session.",
        "Cihazın ekranına baxmaq üçün /desktop AD, onun siçan və klaviaturasından da istifadə \
         etmək üçün /desktop AD control, sessiyanı bitirmək üçün /desktop AD stop göndərin.",
        "Отправьте /desktop ИМЯ, чтобы смотреть экран устройства, /desktop ИМЯ control, чтобы \
         также управлять мышью и клавиатурой, или /desktop ИМЯ stop, чтобы завершить сеанс.",
    )
}

fn no_viewer(l: Lang) -> &'static str {
    ts!(
        l,
        "No viewer is added yet. Open DeviceMesh Viewer on the computer you want to use, then \
         send /viewer add CODE with the code it shows.",
        "Hələ heç bir baxış proqramı əlavə edilməyib. İstifadə etmək istədiyiniz kompüterdə \
         DeviceMesh Viewer-i açın, sonra onun göstərdiyi kodla /viewer add KOD göndərin.",
        "Программа просмотра ещё не добавлена. Откройте DeviceMesh Viewer на компьютере, \
         которым хотите пользоваться, и отправьте /viewer add КОД с показанным кодом.",
    )
}

/// What a session needs at the device (ADR 0026, Decision 9).
fn needs_at_device(l: Lang) -> &'static str {
    ts!(
        l,
        "On macOS the screen needs Screen Recording and Accessibility; on Wayland the prompt at \
         the device must be accepted.",
        "macOS-da ekran üçün Screen Recording və Accessibility icazələri lazımdır; Wayland-də isə \
         cihazda çıxan sorğu qəbul edilməlidir.",
        "На macOS для экрана нужны разрешения Screen Recording и Accessibility; на Wayland \
         запрос на устройстве нужно принять.",
    )
}

fn only_approved(l: Lang) -> &'static str {
    ts!(
        l,
        "Only an approved device gets commands.",
        "Əmrləri yalnız təsdiqlənmiş cihaz alır.",
        "Команды получает только одобренное устройство.",
    )
}

fn no_such_viewer(l: Lang) -> &'static str {
    ts!(
        l,
        "No viewer has this fingerprint. Send /viewer to list them.",
        "Bu barmaq izi ilə baxış proqramı yoxdur. Siyahını görmək üçün /viewer göndərin.",
        "Нет программы просмотра с таким отпечатком. Отправьте /viewer для списка.",
    )
}

/// The fingerprint as a number, for button data: 16 hex digits, dashes left out.
pub fn fingerprint_tag(print: &str) -> Option<u64> {
    let hex: String = print.chars().filter(|c| *c != '-').collect();
    if hex.len() != 16 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(&hex, 16).ok()
}

/// `a1b2-c3d4-e5f6-0718`: the form [`fingerprint`] writes.
pub(crate) fn looks_like_fingerprint(word: &str) -> bool {
    let parts: Vec<&str> = word.split('-').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|p| p.len() == 4 && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn mode_word(mode: DesktopMode) -> &'static str {
    match mode {
        DesktopMode::View => "view",
        DesktopMode::Control => "control",
    }
}

/// What `/desktop` asks for.
#[derive(Debug, PartialEq, Eq)]
enum Want {
    Open(DesktopMode),
    Stop,
}

/// `NAME [view|control|stop] [FINGERPRINT]`, the last two in either order.
fn desktop_args(arg: &str) -> (String, Want, Option<String>) {
    let mut words: Vec<&str> = arg.split_whitespace().collect();
    let (mut want, mut print) = (None, None);
    for _ in 0..2 {
        match words.last().map(|w| w.to_ascii_lowercase()) {
            Some(w) if want.is_none() && w == "view" => want = Some(Want::Open(DesktopMode::View)),
            Some(w) if want.is_none() && w == "control" => {
                want = Some(Want::Open(DesktopMode::Control));
            }
            Some(w) if want.is_none() && w == "stop" => want = Some(Want::Stop),
            Some(w) if print.is_none() && looks_like_fingerprint(&w) => print = Some(w),
            _ => break,
        }
        words.pop();
    }
    (
        words.join(" "),
        want.unwrap_or(Want::Open(DesktopMode::View)),
        print,
    )
}

/// After a press: the chat reply, the press notice and the new text of the pressed message.
pub(crate) type TapOutcome = (Option<String>, Option<String>, Option<(String, Keys)>);

impl Bot {
    /// `/viewer`, `/viewer add CODE`, `/viewer revoke FINGERPRINT`.
    pub(crate) fn viewer_command(&mut self, arg: &str, now_ms: u64) -> Result<String, BotError> {
        let (sub, rest) = arg.split_once(char::is_whitespace).unwrap_or((arg, ""));
        let rest = rest.trim();
        match sub.to_ascii_lowercase().as_str() {
            "" => Ok(self.viewer_list(now_ms)),
            "add" if !rest.is_empty() => Ok(self.ask_viewer(rest, now_ms)),
            "revoke" | "remove" if !rest.is_empty() => self.revoke_viewer(rest, now_ms),
            _ => Ok(viewer_usage(self.lang()).into()),
        }
    }

    pub(crate) fn viewer_list(&self, now_ms: u64) -> String {
        let bot_key = self.bot_key_line();
        let l = self.lang();
        if self.state.viewers.is_empty() {
            return format!("{}\n\n{bot_key}", no_viewer(l));
        }
        let n = self.state.viewers.len();
        let mut text = t!(
            l,
            "Viewers: {n}",
            "Baxış proqramları: {n}",
            "Программы просмотра: {n}"
        );
        for v in &self.state.viewers {
            let (print, at) = (v.fingerprint(), ago(now_ms, v.added_at, l));
            text.push_str(&t!(
                l,
                "\n{print}   added {at}",
                "\n{print}   əlavə edilib: {at}",
                "\n{print}   добавлена {at}",
            ));
        }
        text.push_str(ts!(
            l,
            "\n\nTo remove one, send /viewer revoke FINGERPRINT.\n\n",
            "\n\nBirini silmək üçün /viewer revoke BARMAQ-İZİ göndərin.\n\n",
            "\n\nЧтобы удалить одну, отправьте /viewer revoke ОТПЕЧАТОК.\n\n",
        ));
        text.push_str(&bot_key);
        text
    }

    /// The fingerprint of the key that signs viewer links, for the owner to compare with the one
    /// the viewer shows the first time (threat T31).
    fn bot_key_line(&self) -> String {
        let (current, _) = self.controller_keys();
        let key = fingerprint(&current);
        t!(
            self.lang(),
            "Bot key: {key}. The first time DeviceMesh Viewer opens a link from this bot, it shows \
             a bot key: trust it only if it is the same.",
            "Bot açarı: {key}. DeviceMesh Viewer bu botdan gələn keçidi ilk dəfə açanda bot açarını \
             göstərir: ona yalnız açarlar eynidirsə etibar edin.",
            "Ключ бота: {key}. Когда DeviceMesh Viewer впервые открывает ссылку от этого бота, \
             он показывает ключ бота: доверяйте ему, только если он совпадает.",
        )
    }

    /// Show the fingerprint and ask. Only Yes stores the key (ADR 0026, Decision 3).
    fn ask_viewer(&mut self, code: &str, now_ms: u64) -> String {
        let l = self.lang();
        let Ok(key) = key_from_text(code) else {
            return ts!(
                l,
                "This is not a viewer code. DeviceMesh Viewer shows a code of 43 letters, \
                 digits, - and _. Copy all of it, then send /viewer add CODE.",
                "Bu, baxış proqramının kodu deyil. DeviceMesh Viewer hərf, rəqəm, - və _ \
                 işarələrindən ibarət 43 simvollu kod göstərir. Onu tam kopyalayın, sonra /viewer \
                 add KOD göndərin.",
                "Это не код программы просмотра. DeviceMesh Viewer показывает код из 43 букв, \
                 цифр, - и _. Скопируйте его целиком и отправьте /viewer add КОД.",
            )
            .into();
        };
        let text = key_to_text(&key);
        let print = fingerprint(&key);
        if self.state.viewers.iter().any(|v| v.key == text) {
            return already_added(&print, l);
        }
        if self.guest && self.state.viewers.len() >= crate::GUEST_MAX_VIEWERS {
            let max = crate::GUEST_MAX_VIEWERS;
            return t!(
                l,
                "A setup on someone else's bot takes at most {max} viewers. Remove one with \
                 /viewer remove FINGERPRINT first.",
                "Başqasının botundakı quraşdırmaya ən çox {max} baxış proqramı əlavə etmək olar. \
                 Əvvəlcə birini /viewer remove BARMAQ_İZİ ilə silin.",
                "В настройку на чужом боте можно добавить не больше {max} программ просмотра. \
                 Сначала удалите одну командой /viewer remove ОТПЕЧАТОК.",
            );
        }
        self.viewer_ask = Some((text, now_ms + CONFIRM_TTL_MS));
        self.keys = Keys::Inline(vec![
            vec![(
                ts!(l, "Yes, add viewer", "Bəli, əlavə et", "Да, добавить").into(),
                Tap::ViewerYes(key).data(),
            )],
            vec![(
                ts!(l, "Cancel", "Ləğv et", "Отмена").into(),
                Tap::ViewerNo.data(),
            )],
        ]);
        t!(
            l,
            "Add this viewer?\nFingerprint: {print}\n\n\
             Compare it with the fingerprint that DeviceMesh Viewer shows. Add it only if they \
             are the same. A viewer opens a session only after you send /desktop. \
             This question works for 2 minutes.",
            "Bu baxış proqramı əlavə edilsin?\nBarmaq izi: {print}\n\nOnu DeviceMesh Viewer-in \
             göstərdiyi barmaq izi ilə müqayisə edin. Yalnız eynidirsə əlavə edin. Baxış proqramı \
             sessiyanı yalnız siz /desktop göndərdikdən sonra aça bilər. Bu sual 2 dəqiqə \
             qüvvədədir.",
            "Добавить эту программу просмотра?\nОтпечаток: {print}\n\n\
             Сравните его с отпечатком, который показывает DeviceMesh Viewer. Добавляйте, только \
             если они совпадают. Сеанс открывается только после того, как вы отправите /desktop. \
             Этот вопрос действует 2 минуты.",
        )
    }

    fn add_viewer(&mut self, key: &str, now_ms: u64) -> Result<(), BotError> {
        self.journal.append(&crate::Record::ViewerAdded {
            key: key.to_owned(),
            at: now_ms,
        })?;
        self.state.add_viewer(key, now_ms);
        self.state.save(&self.paths)
    }

    pub(crate) fn revoke_viewer(&mut self, print: &str, now_ms: u64) -> Result<String, BotError> {
        let print = print.trim().to_ascii_lowercase();
        let Some(v) = self
            .state
            .viewers
            .iter()
            .find(|v| v.fingerprint() == print)
            .cloned()
        else {
            return Ok(no_such_viewer(self.lang()).into());
        };
        self.journal.append(&crate::Record::ViewerRevoked {
            key: v.key.clone(),
            at: now_ms,
        })?;
        self.state.remove_viewer(&v.key);
        self.state.save(&self.paths)?;
        Ok(t!(
            self.lang(),
            "Removed viewer {print}. New grants never name it. A link sent in the last \
             10 minutes can still open one session: send /desktop NAME stop to end it.",
            "{print} baxış proqramı silindi. Yeni icazələr artıq ona verilməyəcək. Son 10 dəqiqədə \
             göndərilən keçid hələ bir sessiya aça bilər: onu bitirmək üçün /desktop AD stop \
             göndərin.",
            "Программа просмотра {print} удалена. Новые разрешения её не называют. Ссылка за \
             последние 10 минут ещё может открыть один сеанс: отправьте /desktop ИМЯ stop.",
        ))
    }

    /// `/desktop NAME [view|control|stop] [FINGERPRINT]`. None: a command was queued and its
    /// answer comes from [`Bot::finish_dial`].
    pub(crate) fn desktop_command(
        &mut self,
        update_id: i64,
        chat_id: i64,
        arg: &str,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        let (name, want, print) = desktop_args(arg);
        if name.is_empty() {
            return Ok(Some(desktop_usage(self.lang()).into()));
        }
        let id = match self.resolve("/desktop", &name) {
            Ok(id) => id,
            Err(text) => return Ok(Some(text)),
        };
        match want {
            Want::Stop => {
                self.queue_dial(update_id, chat_id, Op::DesktopStop, id, now_ms, false)?;
                Ok(None)
            }
            Want::Open(mode) => {
                self.desktop_start(update_id, chat_id, id, mode, print.as_deref(), now_ms)
            }
        }
    }

    /// One stored viewer for the grant, or the reply that says why not. A key the owner did
    /// not add can never get here: only a stored viewer's fingerprint matches.
    fn pick_viewer(
        &mut self,
        id: DeviceId,
        mode: DesktopMode,
        print: Option<&str>,
    ) -> Result<Viewer, String> {
        if let Some(print) = print {
            return self
                .state
                .viewers
                .iter()
                .find(|v| v.fingerprint() == print)
                .cloned()
                .ok_or_else(|| no_such_viewer(self.lang()).into());
        }
        match self.state.viewers.as_slice() {
            [] => Err(no_viewer(self.lang()).into()),
            [one] => Ok(one.clone()),
            many => {
                let lines: Vec<String> = many
                    .iter()
                    .map(|v| format!("/desktop {id} {} {}", mode_word(mode), v.fingerprint()))
                    .collect();
                let list = lines.join("\n");
                let text = t!(
                    self.lang(),
                    "Which viewer should open the session? Send one of:\n{list}",
                    "Sessiyanı hansı baxış proqramı açsın? Bunlardan birini göndərin:\n{list}",
                    "Какая программа просмотра откроет сеанс? Отправьте одно из:\n{list}",
                );
                self.keys = Keys::Commands(lines);
                Err(text)
            }
        }
    }

    /// View starts at once; control asks Yes or Cancel first, like a restart.
    pub(crate) fn desktop_start(
        &mut self,
        update_id: i64,
        chat_id: i64,
        id: DeviceId,
        mode: DesktopMode,
        print: Option<&str>,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        let viewer = match self.pick_viewer(id, mode, print) {
            Ok(v) => v,
            Err(text) => return Ok(Some(text)),
        };
        match mode {
            DesktopMode::View => {
                self.queue_grant(update_id, chat_id, id, &viewer, mode, now_ms)?;
                Ok(None)
            }
            DesktopMode::Control => {
                let l = self.lang();
                let print = viewer.fingerprint();
                let Some(tag) = fingerprint_tag(&print) else {
                    return Ok(Some(
                        ts!(
                            l,
                            "This viewer key is damaged. Add the viewer again.",
                            "Bu baxış proqramının açarı zədələnib. Baxış proqramını yenidən əlavə \
                                edin.",
                            "Ключ программы просмотра повреждён. Добавьте её заново.",
                        )
                        .into(),
                    ));
                };
                self.desktop_ask = Some((id, viewer.key, now_ms + CONFIRM_TTL_MS));
                self.keys = Keys::Inline(vec![
                    vec![(
                        ts!(
                            l,
                            "Yes, allow control",
                            "Bəli, idarəetməyə icazə ver",
                            "Да, разрешить управление"
                        )
                        .into(),
                        Tap::DesktopYes(id, tag).data(),
                    )],
                    vec![(
                        ts!(l, "Cancel", "Ləğv et", "Отмена").into(),
                        Tap::DesktopNo.data(),
                    )],
                ]);
                let name = self.name(id);
                Ok(Some(t!(
                    l,
                    "Open a control session on {name}?\nDevice ID: {id}\nViewer: {print}\n\n\
                     The viewer can use the mouse and keyboard of this device. The person at \
                     the device may be asked to allow it. This question works for 2 minutes.",
                    "{name} cihazında idarəetmə sessiyası açılsın?\nDevice ID: {id}\nBaxış \
                     proqramı: {print}\n\nBaxış proqramı bu cihazın siçanından və klaviaturasından \
                     istifadə edə biləcək. Cihazın yanındakı şəxsdən icazə istənilə bilər. Bu sual \
                     2 dəqiqə qüvvədədir.",
                    "Открыть сеанс управления на {name}?\nDevice ID: {id}\nПрограмма: {print}\n\n\
                     Она сможет управлять мышью и клавиатурой этого устройства. У человека у \
                     устройства могут спросить разрешение. Этот вопрос действует 2 минуты.",
                )))
            }
        }
    }

    /// A session asked from the Mini App (ADR 0030). The page showed the warning for control,
    /// as for a restart (ADR 0018), so control does not ask again here. The grant still names
    /// only a viewer that the owner added in the chat with Yes, so an altered page (T24) cannot
    /// open a session for a viewer of its own.
    pub(crate) fn desktop_from_page(
        &mut self,
        update_id: i64,
        chat_id: i64,
        id: DeviceId,
        mode: DesktopMode,
        print: Option<&str>,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        if self.auth(id) != Some(AuthState::Authorized) {
            return Ok(Some(only_approved(self.lang()).into()));
        }
        let viewer = match self.pick_viewer(id, mode, print) {
            Ok(v) => v,
            Err(text) => return Ok(Some(text)),
        };
        self.queue_grant(update_id, chat_id, id, &viewer, mode, now_ms)?;
        Ok(None)
    }

    /// The device's screen in the Mini App (ADR 0031): a grant to the bot's own viewer key. The
    /// page showed the warning for control. None: the grant went out.
    pub(crate) fn screen_from_page(
        &mut self,
        update_id: i64,
        chat_id: i64,
        id: DeviceId,
        mode: DesktopMode,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        if self.auth(id) != Some(AuthState::Authorized) {
            return Ok(Some(only_approved(self.lang()).into()));
        }
        let Some(key) = self.web_viewer.clone() else {
            return Ok(Some(
                ts!(
                    self.lang(),
                    "The screen needs the live link (api_url in the bot config).",
                    "Ekran üçün canlı keçid lazımdır (botun konfiqurasiyasında api_url).",
                    "Для экрана нужна живая ссылка (api_url в config бота).",
                )
                .into(),
            ));
        };
        let viewer = Viewer {
            key,
            added_at: now_ms,
        };
        self.queue_grant(update_id, chat_id, id, &viewer, mode, now_ms)?;
        Ok(None)
    }

    /// A grant to the Mini App screen's viewer key.
    pub(crate) fn is_web_grant(&self, op: Op) -> bool {
        let Op::DesktopGrant(g) = op else {
            return false;
        };
        self.web_viewer
            .as_deref()
            .and_then(|k| key_from_text(k).ok())
            .is_some_and(|k| k.to_bytes() == g.viewer_key.0)
    }

    /// Grants to the Mini App screen that finished since the last call.
    pub fn take_web_events(&mut self) -> Vec<crate::WebEvent> {
        std::mem::take(&mut self.web_events)
    }

    /// Journal and queue the grant. The session ID is new for each grant.
    fn queue_grant(
        &mut self,
        update_id: i64,
        chat_id: i64,
        id: DeviceId,
        viewer: &Viewer,
        mode: DesktopMode,
        now_ms: u64,
    ) -> Result<(), BotError> {
        let key = key_from_text(&viewer.key)?;
        let grant = DesktopGrant {
            viewer_key: ViewerKey(key.to_bytes()),
            mode,
            expires_at: now_ms + GRANT_TTL_MS - GRANT_MARGIN_MS,
            session_id: Uuid::new_v4(),
        };
        self.queue_dial(
            update_id,
            chat_id,
            Op::DesktopGrant(grant),
            id,
            now_ms,
            false,
        )
        .map(|_| ())
    }

    /// A press on a viewer or desktop button.
    pub(crate) fn desktop_tap(
        &mut self,
        update_id: i64,
        chat: i64,
        tap: Tap,
        now_ms: u64,
    ) -> Result<TapOutcome, BotError> {
        let done = |text: String| Some((text, Keys::Inline(Vec::new())));
        let l = self.lang();
        let expired = |again: &str| {
            t!(
                l,
                "This question expired or was replaced. Send {again} again.",
                "Bu sualın vaxtı bitib və ya onu yeni sual əvəz edib. {again} əmrini yenidən \
                    göndərin.",
                "Этот вопрос истёк или заменён. Отправьте {again} ещё раз.",
            )
        };
        Ok(match tap {
            Tap::ViewerYes(key) => {
                let key = key_to_text(&key);
                // Only the last question, for this key, and only in time (T1, T12).
                let asked = self.viewer_ask.take();
                let fresh = asked.is_some_and(|(k, exp)| k == key && now_ms <= exp);
                let print = key_from_text(&key).map_or_else(|_| "?".into(), |k| fingerprint(&k));
                let text = if !fresh {
                    expired(ts!(
                        l,
                        "/viewer add CODE",
                        "/viewer add KOD",
                        "/viewer add КОД"
                    ))
                } else if self.state.viewers.iter().any(|v| v.key == key) {
                    already_added(&print, l)
                } else {
                    self.add_viewer(&key, now_ms)?;
                    t!(
                        l,
                        "Viewer added. Fingerprint: {print}\nSend /desktop NAME to open a session.",
                        "Baxış proqramı əlavə edildi. Barmaq izi: {print}\nSessiya açmaq üçün \
                            /desktop AD göndərin.",
                        "Программа просмотра добавлена. Отпечаток: {print}\nОтправьте /desktop ИМЯ, чтобы открыть сеанс.",
                    )
                };
                (None, None, done(text))
            }
            Tap::ViewerNo => {
                self.viewer_ask = None;
                (
                    None,
                    None,
                    done(
                        ts!(
                            l,
                            "Cancelled. No viewer was added.",
                            "Ləğv edildi. Baxış proqramı əlavə edilmədi.",
                            "Отменено. Программа просмотра не добавлена.",
                        )
                        .into(),
                    ),
                )
            }
            Tap::DesktopNo => {
                self.desktop_ask = None;
                (
                    None,
                    None,
                    done(
                        ts!(
                            l,
                            "Cancelled. No session was asked for.",
                            "Ləğv edildi. Sessiya sorğusu göndərilmədi.",
                            "Отменено. Сеанс не запрошен.",
                        )
                        .into(),
                    ),
                )
            }
            Tap::DesktopYes(id, tag) => {
                let asked = self.desktop_ask.take();
                let viewer = asked
                    .filter(|(d, key, exp)| {
                        *d == id
                            && now_ms <= *exp
                            && key_from_text(key)
                                .is_ok_and(|k| fingerprint_tag(&fingerprint(&k)) == Some(tag))
                    })
                    .and_then(|(_, key, _)| {
                        self.state.viewers.iter().find(|v| v.key == key).cloned()
                    });
                let approved = self.auth(id) == Some(AuthState::Authorized);
                let text = match viewer {
                    Some(v) if approved => {
                        self.queue_grant(update_id, chat, id, &v, DesktopMode::Control, now_ms)?;
                        let name = self.name(id);
                        t!(
                            l,
                            "Sent to {name}. The link comes as a new message.",
                            "{name} cihazına göndərildi. Keçid yeni mesajda gələcək.",
                            "Отправлено на {name}. Ссылка придёт новым сообщением.",
                        )
                    }
                    Some(_) => only_approved(l).into(),
                    None => expired(ts!(
                        l,
                        "/desktop NAME control",
                        "/desktop AD control",
                        "/desktop ИМЯ control",
                    )),
                };
                (None, None, done(text))
            }
            Tap::Desktop(id) => {
                if self.auth(id) != Some(AuthState::Authorized) {
                    let view = self.menu_device(id, Some(only_approved(l).into()), now_ms);
                    return Ok((None, None, Some(view)));
                }
                match self.desktop_start(update_id, chat, id, DesktopMode::View, None, now_ms)? {
                    Some(reply) => (
                        Some(reply),
                        Some(
                            ts!(
                                l,
                                "The answer is in a new message.",
                                "Cavab yeni mesajdadır.",
                                "Ответ — в новом сообщении.",
                            )
                            .into(),
                        ),
                        None,
                    ),
                    None => {
                        let name = self.name(id);
                        (
                            None,
                            Some(t!(
                                l,
                                "Asking {name}. The link comes as a new message.",
                                "{name} cihazına sorğu göndərilir. Keçid yeni mesajda gələcək.",
                                "Запрос к {name}. Ссылка придёт новым сообщением.",
                            )),
                            None,
                        )
                    }
                }
            }
            _ => (None, None, None),
        })
    }

    /// The reply to a desktop command, in place of the plain result text. None: the usual text.
    pub(crate) fn desktop_answer(&mut self, dial: &Dial, r: &OpResult) -> Option<String> {
        let name = self.name(dial.target.device_id);
        if self.is_web_grant(dial.op) {
            return Some(self.web_answer(dial, r));
        }
        let l = self.lang();
        match (dial.op, &r.state) {
            (Op::DesktopGrant(g), OpState::Completed { .. }) => {
                let Some(signer) = self.link_key() else {
                    return Some(t!(
                        l,
                        "{name} is ready for remote desktop, but the bot could not sign the \
                         viewer link: its controller key is not loaded. Restart the bot, then \
                         send /desktop again.",
                        "{name} uzaq masaüstü üçün hazırdır, amma bot baxış proqramı üçün keçidi \
                         imzalaya bilmədi: idarəçi açarı yüklənməyib. Botu yenidən başladın, sonra \
                         /desktop əmrini yenidən göndərin.",
                        "{name} готово к удалённому рабочему столу, но бот не смог подписать \
                         ссылку: ключ контроллера не загружен. Перезапустите бота и снова \
                         отправьте /desktop.",
                    ));
                };
                let link = ViewerLink {
                    device_id: dial.target.device_id,
                    device_key: dial.target.key,
                    session_id: g.session_id,
                    mode: g.mode,
                    addrs: dial.target.addrs.clone(),
                    relay: dial.target.relay.as_ref().map(ToString::to_string),
                    name: name.clone(),
                    expires_at: g.expires_at,
                }
                .sign(signer);
                let bot_key = fingerprint(&signer.verifying_key());
                let viewer = VerifyingKey::from_bytes(&g.viewer_key.0)
                    .map_or_else(|_| "?".into(), |k| fingerprint(&k));
                let mode = match g.mode {
                    DesktopMode::View => ts!(l, "view only", "yalnız baxış", "только просмотр"),
                    DesktopMode::Control => {
                        ts!(
                            l,
                            "view and control",
                            "baxış və idarəetmə",
                            "просмотр и управление"
                        )
                    }
                };
                let (url, needs) = (link.to_url(), needs_at_device(l));
                Some(t!(
                    l,
                    "{name} is ready for remote desktop, {mode}. Open this link in DeviceMesh \
                     Viewer {viewer}. It works once, within 10 minutes:\n\n{url}\n\n\
                     The viewer names the device and the mode and asks before it connects. \
                     Bot key: {bot_key}. The first time, the viewer shows a bot key: trust it \
                     only if it is the same.\n\n\
                     The device may ask the person there to allow it. {needs}",
                    "{name} uzaq masaüstü üçün hazırdır, rejim: {mode}. Bu keçidi DeviceMesh \
                     Viewer-də açın (baxış proqramı: {viewer}). Keçid bir dəfə və 10 dəqiqə ərzində \
                     işləyir:\n\n{url}\n\nBaxış proqramı cihazın adını və rejimi göstərir və \
                     qoşulmazdan əvvəl sizdən soruşur. Bot açarı: {bot_key}. İlk dəfə baxış \
                     proqramı bot açarını göstərəcək: ona yalnız açarlar eynidirsə etibar \
                     edin.\n\nCihaz yanındakı şəxsdən icazə istəyə bilər. {needs}",
                    "{name} готово к удалённому рабочему столу: {mode}. Откройте эту ссылку в \
                     DeviceMesh Viewer {viewer}. Она работает один раз, в течение 10 минут:\n\n{url}\n\n\
                     Программа показывает устройство и режим и спрашивает перед подключением. \
                     Ключ бота: {bot_key}. В первый раз программа покажет ключ бота: доверяйте \
                     ему, только если он совпадает.\n\n\
                     Устройство может спросить разрешение у человека рядом. {needs}",
                ))
            }
            (Op::DesktopGrant(_), OpState::Failed { reason }) => {
                let why = shown_text(reason);
                let why = why.trim_end_matches('.');
                Some(t!(
                    l,
                    "{name} did not open remote desktop: {why}.",
                    "{name} uzaq masaüstünü açmadı: {why}.",
                    "{name} не открыло удалённый рабочий стол: {why}.",
                ))
            }
            (Op::DesktopStop, OpState::Completed { output: Some(out) }) if out == "stopped" => {
                Some(t!(
                    l,
                    "Stopped the remote desktop session on {name}.",
                    "{name} cihazında uzaq masaüstü sessiyası dayandırıldı.",
                    "Сеанс удалённого рабочего стола на {name} завершён.",
                ))
            }
            (Op::DesktopStop, OpState::Completed { output: Some(out) }) if out == "no session" => {
                Some(t!(
                    l,
                    "{name} has no remote desktop session.",
                    "{name} cihazında uzaq masaüstü sessiyası yoxdur.",
                    "На {name} нет сеанса удалённого рабочего стола.",
                ))
            }
            (
                Op::DesktopGrant(_) | Op::DesktopStop,
                OpState::Rejected {
                    reason: Reject::Malformed,
                },
            ) => Some(t!(
                l,
                "{name} did not take the remote desktop command. Update its agent, then try again.",
                "{name} uzaq masaüstü əmrini qəbul etmədi. Cihazın agentini yeniləyin, sonra \
                    yenidən cəhd edin.",
                "{name} не приняло команду удалённого рабочего стола. Обновите его агент и попробуйте снова.",
            )),
            _ => None,
        }
    }
}

impl Bot {
    /// The Mini App screen's grant finished: hand the session to the main loop. The chat stays
    /// quiet; the page shows the screen or why not.
    fn web_answer(&mut self, dial: &Dial, r: &OpResult) -> String {
        let id = dial.target.device_id;
        let l = self.lang();
        let event = match (dial.op, &r.state) {
            (Op::DesktopGrant(g), OpState::Completed { .. }) => {
                let knows = crate::screen::Knows {
                    video: self.agent_at_least(id, crate::MIN_AGENT),
                    quality: self.agent_at_least(id, crate::screen::QUALITY_AGENT_VERSION),
                    text: self.agent_at_least(id, crate::FEATURES_1_9_AGENT),
                };
                crate::WebEvent::Granted(
                    Box::new(ViewerLink {
                        device_id: id,
                        device_key: dial.target.key,
                        session_id: g.session_id,
                        mode: g.mode,
                        addrs: dial.target.addrs.clone(),
                        relay: dial.target.relay.as_ref().map(ToString::to_string),
                        name: self.name(id),
                        expires_at: g.expires_at,
                    }),
                    knows,
                )
            }
            (
                _,
                OpState::Rejected {
                    reason: Reject::Malformed,
                },
            ) => crate::WebEvent::Failed(
                id,
                ts!(
                    l,
                    "The device did not take the screen command. Update its agent first.",
                    "Cihaz ekran əmrini qəbul etmədi. Əvvəlcə cihazın agentini yeniləyin.",
                    "Устройство не приняло команду экрана. Сначала обновите его агент.",
                )
                .into(),
            ),
            (_, OpState::Failed { reason }) => {
                let why = shown_text(reason);
                let why = why.trim_end_matches('.');
                crate::WebEvent::Failed(
                    id,
                    t!(
                        l,
                        "The device did not open the screen: {why}.",
                        "Cihaz ekranı açmadı: {why}.",
                        "Устройство не открыло экран: {why}.",
                    ),
                )
            }
            (_, other) => crate::WebEvent::Failed(
                id,
                t!(
                    l,
                    "The device answered {other:?}.",
                    "Cihaz belə cavab verdi: {other:?}.",
                    "Устройство ответило: {other:?}.",
                ),
            ),
        };
        self.web_events.push(event);
        String::new()
    }
}

fn already_added(print: &str, l: Lang) -> String {
    t!(
        l,
        "This viewer is already added. Fingerprint: {print}",
        "Bu baxış proqramı artıq əlavə edilib. Barmaq izi: {print}",
        "Эта программа просмотра уже добавлена. Отпечаток: {print}",
    )
}

impl crate::State {
    pub(crate) fn add_viewer(&mut self, key: &str, now_ms: u64) {
        if !self.viewers.iter().any(|v| v.key == key) {
            self.viewers.push(Viewer {
                key: key.to_owned(),
                added_at: now_ms,
            });
        }
    }

    pub(crate) fn remove_viewer(&mut self, key: &str) {
        self.viewers.retain(|v| v.key != key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_take_mode_and_fingerprint_from_the_end() {
        let fp = "a1b2-c3d4-e5f6-0718";
        assert_eq!(
            desktop_args("OFFICE PC"),
            ("OFFICE PC".into(), Want::Open(DesktopMode::View), None)
        );
        assert_eq!(
            desktop_args(&format!("office control {fp}")),
            (
                "office".into(),
                Want::Open(DesktopMode::Control),
                Some(fp.into())
            )
        );
        assert_eq!(
            desktop_args(&format!("office {fp} CONTROL")),
            (
                "office".into(),
                Want::Open(DesktopMode::Control),
                Some(fp.into())
            )
        );
        assert_eq!(
            desktop_args("office stop"),
            ("office".into(), Want::Stop, None)
        );
        assert_eq!(desktop_args("stop"), (String::new(), Want::Stop, None));
        assert_eq!(fingerprint_tag(fp), Some(0xa1b2_c3d4_e5f6_0718));
        assert_eq!(fingerprint_tag("a1b2"), None);
    }
}
