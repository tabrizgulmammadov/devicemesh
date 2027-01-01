//! Actions from the Mini App, by `sendData` or the live endpoint (ADR 0011, ADR 0021), and the
//! snapshot the page shows.

use crate::i18n::Lang;
use crate::pairing::no_pending;
use crate::registry::AuthState;
use crate::text::{alias, op_name, shown};
use crate::{Bot, BotError, MIN_AGENT, desktop, live};
use devicemesh_protocol::{DeviceId, Op, ViewerLink, bytes_to_text, fingerprint, key_from_text};
use serde::Deserialize;

/// The answer to a live page request.
#[derive(Debug)]
pub enum Live {
    /// HTTP status and the reason, for the page.
    Denied(u16, String),
    /// `text` goes to the page, `chat` to the owner's chat, `snapshot` is the fresh list.
    Done {
        text: Option<String>,
        chat: Option<(i64, String)>,
        snapshot: serde_json::Value,
        /// The Mini App screen of this device was asked for (ADR 0031).
        screen: Option<DeviceId>,
    },
}

/// A grant to the Mini App screen that finished (ADR 0031).
#[derive(Debug)]
pub enum WebEvent {
    /// The link, and what the device's agent reads.
    Granted(Box<ViewerLink>, crate::screen::Knows),
    Failed(DeviceId, String),
}

/// One action from the Mini App. The page is untrusted (ADR 0011, T24): the page asks before
/// approve and delete (ADR 0018), and the bot checks the state again.
#[derive(Debug, PartialEq, Eq)]
// `Op` is `Copy` and holds a device-to-device target inline; one action at a time, so its size is
// not worth a box.
#[allow(clippy::large_enum_variant)]
pub enum AppAction {
    Devices,
    Pair,
    Approve(DeviceId),
    /// Delete a device from the bot, or reject a pending one. Wire name `revoke`, which the page
    /// still sends so that older bots understand it, or `delete`.
    Delete(DeviceId),
    /// An operation on an authorized device. The page confirmed restart and shutdown (ADR 0018).
    Run(Op, DeviceId),
    /// Spike check: the bot received `sendData`.
    Ping,
    /// Update the bot to this release, the one the page showed (ADR 0030).
    BotUpdate(devicemesh_release::Version),
    /// A remote desktop grant for a viewer the owner added in the chat, picked by its
    /// fingerprint when there are more than one. The page confirmed control (ADR 0030).
    Desktop(DeviceId, desktop::DesktopMode, Option<String>),
    /// End the remote desktop session on a device.
    DesktopStop(DeviceId),
    /// The device's screen in the page itself (ADR 0031). The page confirmed control.
    Screen(DeviceId, desktop::DesktopMode),
    /// The viewer list and the bot key, in the chat only (T31).
    Viewers,
    /// Remove the viewer with this fingerprint. The page confirmed it.
    ViewerRevoke(String),
    /// The language of the chat and the page.
    Lang(Lang),
    /// List one page of one folder of the device in the chat, with a button per file
    /// (`file_list`, or `file_list_in` for an agent from 1.9.0).
    FileList(DeviceId, devicemesh_protocol::FolderPage),
    /// Entry `n` of the device's last listing to the chat (up to 50 MB).
    FileGet(DeviceId, u8),
    /// Entry `n` to this phone: a one-time download address (up to 500 MB).
    Download(DeviceId, u8),
    /// Entry `n` of the first device straight to the second, into this folder there.
    PeerSend(DeviceId, DeviceId, u8, devicemesh_protocol::Folder),
    /// Turn the offline alert of a device on or off (`/watch`).
    Watch(DeviceId, bool),
    /// The owner's own name for a device (`/rename`); empty: back to the agent's alias.
    Rename(DeviceId, String),
    /// The group label of a device (`/group`); empty: no group.
    Group(DeviceId, String),
    /// One picture of the device's screen to the chat (`/screenshot`), of the screen the page
    /// picked (an agent from 1.10.0) or the default one.
    Screenshot(DeviceId, Option<devicemesh_protocol::ShotPick>),
    /// The device's ready actions to the chat and the page (`/action NAME`).
    Actions(DeviceId),
    /// Run this ready action of the device with these values (an agent from 1.11.0). The page
    /// confirmed it, as a restart, unless the action has `confirm = false`.
    RunAction(
        DeviceId,
        devicemesh_protocol::ActionName,
        Vec<devicemesh_protocol::ActionValue>,
    ),
    /// Wake the device through a neighbour in its network (`/wake`).
    Wake(DeviceId),
}

impl AppAction {
    /// `{"v":2,"op":"...","dev":"<Device ID>"}`, `dev` only where the action needs it,
    /// `"name"` only with `rename`, `"label"` only with `group` (both may be empty: clear),
    /// `"folder"` and `"page"` (both optional) only with `filelist`, `"into"` (optional) only with
    /// `peersend`, `"scr"` (optional) only with `screenshot`,
    /// `"ver":"X.Y.Z"` only with `update` and `updatebot`, `"mode":"view|control"` only with
    /// `desktop`, and `"fp":"<viewer fingerprint>"` only with `desktop` and `viewerrevoke`.
    /// Version 1 pages asked only; they get no action, so a cached old page cannot act without a warning.
    /// Anything else, extra fields included, is None.
    pub fn parse(data: &str) -> Option<Self> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            v: u32,
            op: String,
            dev: Option<DeviceId>,
            /// Only with `update` and `updatebot`: the version the page showed.
            ver: Option<devicemesh_release::Version>,
            /// Only with `desktop`.
            mode: Option<String>,
            /// Only with `desktop` (optional) and `viewerrevoke` (required).
            fp: Option<String>,
            /// Only with `lang`: "en", "az" or "ru".
            lang: Option<String>,
            /// Only with `fileget`, `download` and `peersend`: the entry of the device's listing.
            n: Option<u8>,
            /// Only with `peersend`: the device that gets the file.
            to: Option<DeviceId>,
            /// Only with `watch`: on or off.
            on: Option<bool>,
            /// Only with `rename`: the new name, empty to clear it.
            name: Option<String>,
            /// Only with `group`: the group label, empty to clear it.
            label: Option<String>,
            /// Only with `filelist` (optional): `downloads`, `desktop`, `documents` or `pictures`.
            folder: Option<String>,
            /// Only with `filelist` (optional): the page, from 0.
            page: Option<u16>,
            /// Only with `peersend` (optional): the receiver's folder, as `folder`.
            into: Option<String>,
            /// Only with `runaction`: the name of the device's ready action.
            act: Option<String>,
            /// Only with `runaction` (optional): the values, `[{"k": key, "v": value}]`.
            vals: Option<Vec<WireValue>>,
            /// Only with `screenshot` (optional): the screen, `SESSION.MONITOR` or `SESSION.a`.
            scr: Option<String>,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct WireValue {
            k: String,
            v: String,
        }
        // Telegram limits sendData to 4096 bytes; do not trust that here.
        if data.len() > 4096 {
            return None;
        }
        let w: Wire = serde_json::from_str(data).ok()?;
        let op = w.op.as_str();
        if w.v != 2
            || (w.ver.is_some() && !matches!(op, "update" | "updatebot"))
            || (w.mode.is_some() && !matches!(op, "desktop" | "screen"))
            || (w.fp.is_some() && !matches!(op, "desktop" | "viewerrevoke"))
            || (w.lang.is_some() != (op == "lang"))
            || (w.n.is_some() != matches!(op, "fileget" | "download" | "peersend"))
            || (w.to.is_some() != (op == "peersend"))
            || (w.on.is_some() != (op == "watch"))
            || (w.name.is_some() != (op == "rename"))
            || (w.label.is_some() != (op == "group"))
            || ((w.folder.is_some() || w.page.is_some()) && op != "filelist")
            || (w.into.is_some() && op != "peersend")
            || (w.act.is_some() != (op == "runaction"))
            || (w.vals.is_some() && op != "runaction")
            || (w.scr.is_some() && op != "screenshot")
        {
            return None;
        }
        let fp = match w.fp {
            Some(f) => {
                let f = f.to_ascii_lowercase();
                desktop::looks_like_fingerprint(&f).then_some(f)?.into()
            }
            None => None,
        };
        // The wire name only, as the page writes it.
        let folder = |f: Option<&str>| match f {
            None => Some(devicemesh_protocol::Folder::Downloads),
            Some(f) => devicemesh_protocol::Folder::ALL
                .into_iter()
                .find(|x| x.code() == f),
        };
        Some(match (op, w.dev) {
            ("devices", None) => Self::Devices,
            ("pair", None) => Self::Pair,
            ("ping", None) => Self::Ping,
            ("approve", Some(id)) => Self::Approve(id),
            ("revoke" | "delete", Some(id)) => Self::Delete(id),
            ("status", Some(id)) => Self::Run(Op::Status, id),
            ("uptime", Some(id)) => Self::Run(Op::Uptime, id),
            ("netdiag", Some(id)) => Self::Run(Op::NetDiag, id),
            ("publicip", Some(id)) => Self::Run(Op::PublicIp, id),
            ("restart", Some(id)) => Self::Run(Op::Restart, id),
            ("shutdown", Some(id)) => Self::Run(Op::Shutdown, id),
            ("rotatekey", Some(id)) => Self::Run(Op::RotateKey, id),
            ("update", Some(id)) => Self::Run(Op::Update(w.ver?), id),
            ("updatebot", None) => Self::BotUpdate(w.ver?),
            ("desktop", Some(id)) => Self::Desktop(id, page_mode(&w.mode?)?, fp),
            ("screen", Some(id)) => Self::Screen(id, page_mode(&w.mode?)?),
            ("desktopstop", Some(id)) => Self::DesktopStop(id),
            ("viewers", None) => Self::Viewers,
            ("viewerrevoke", None) => Self::ViewerRevoke(fp?),
            ("lang", None) => Self::Lang(Lang::parse(w.lang.as_deref()?)?),
            ("filelist", Some(id)) => {
                let folder = folder(w.folder.as_deref())?;
                let at = devicemesh_protocol::FolderPage::new(folder, w.page.unwrap_or(0)).ok()?;
                Self::FileList(id, at)
            }
            ("fileget", Some(id)) => Self::FileGet(id, w.n?),
            ("download", Some(id)) => Self::Download(id, w.n?),
            ("peersend", Some(id)) => Self::PeerSend(id, w.to?, w.n?, folder(w.into.as_deref())?),
            ("watch", Some(id)) => Self::Watch(id, w.on?),
            ("rename", Some(id)) => Self::Rename(id, w.name?),
            ("group", Some(id)) => Self::Group(id, w.label?),
            ("screenshot", Some(id)) => match w.scr.as_deref() {
                None => Self::Screenshot(id, None),
                Some(at) => Self::Screenshot(id, Some(crate::shot::parse_pick(at)?)),
            },
            ("actions", Some(id)) => Self::Actions(id),
            ("wake", Some(id)) => Self::Wake(id),
            ("runaction", Some(id)) => {
                let values: Vec<devicemesh_protocol::ActionValue> = w
                    .vals
                    .unwrap_or_default()
                    .into_iter()
                    .map(|x| devicemesh_protocol::ActionValue::new(x.k, x.v))
                    .collect();
                if !devicemesh_protocol::values_within_limits(&values) {
                    return None;
                }
                Self::RunAction(
                    id,
                    devicemesh_protocol::ActionName::new(&w.act?).ok()?,
                    values,
                )
            }
            _ => return None,
        })
    }
}

/// The page's `"mode"`: `view` or `control`.
fn page_mode(mode: &str) -> Option<desktop::DesktopMode> {
    match mode {
        "view" => Some(desktop::DesktopMode::View),
        "control" => Some(desktop::DesktopMode::Control),
        _ => None,
    }
}

impl Bot {
    /// One Mini App action from the owner, by `sendData` or the live endpoint.
    pub(crate) fn app_action(
        &mut self,
        update_id: i64,
        chat_id: i64,
        data: &str,
        now_ms: u64,
    ) -> Result<Option<(i64, String)>, BotError> {
        let l = self.lang();
        let open = crate::open_app(self.live_page.is_some(), l);
        let reply = match AppAction::parse(data) {
            Some(AppAction::Devices) => {
                let n = self.state.registry.devices().count();
                t!(
                    l,
                    "List updated: {n} devices. To see them, {open}.",
                    "Siyahı yeniləndi: {n} cihaz. Görmək üçün {open}.",
                    "Список обновлён: устройств {n}. Чтобы увидеть их, {open}.",
                )
            }
            Some(AppAction::Lang(lang)) => {
                self.lang_changed |= self.set_lang(lang, true)?;
                let name = lang.name();
                t!(
                    lang,
                    "Language: {name}.",
                    "Dil: {name}.",
                    "Язык: {name}.",
                )
            }
            Some(AppAction::Pair) => self.open_pairing(now_ms)?,
            // The owner confirmed in the page; the bot checks the state again (ADR 0018).
            Some(AppAction::Approve(id)) => self
                .approve(id, now_ms)?
                .unwrap_or_else(|| no_pending(l).into()),
            Some(AppAction::Delete(id)) => self.delete(update_id, chat_id, id, now_ms)?.unwrap_or_else(|| {
                t!(
                    l,
                    "No device has this Device ID; it may be deleted already. To see the devices, {open}.",
                    "Bu Device ID ilə cihaz yoxdur; ola bilsin, artıq silinib. Cihazları görmək \
                        üçün {open}.",
                    "Нет устройства с таким Device ID; возможно, оно уже удалено. Чтобы увидеть устройства, {open}.",
                )
            }),
            Some(AppAction::FileList(id, at)) => {
                match self.list_files(update_id, chat_id, id, at, now_ms)? {
                    Some(why) => why,
                    None => return Ok(None),
                }
            }
            Some(AppAction::FileGet(id, n)) => self.file_from(update_id, chat_id, n, id, now_ms)?,
            Some(AppAction::Download(id, n)) => match self.file_download(id, n, now_ms) {
                // The page gets the address; the chat gets the result when the file went.
                Ok(()) => return Ok(None),
                Err(why) => why,
            },
            Some(AppAction::PeerSend(from, to, n, into)) => {
                self.peer_send(update_id, chat_id, (from, n), (to, into), now_ms)?
            }
            Some(AppAction::Screenshot(id, pick)) => match self.screenshot(update_id, chat_id, id, pick, now_ms)? {
                Some(why) => why,
                None => return Ok(None),
            },
            Some(AppAction::Actions(id)) => match self.action_list(update_id, chat_id, id, now_ms)? {
                Some(why) => why,
                None => return Ok(None),
            },
            Some(AppAction::RunAction(id, name, values)) => {
                match self.run_action_from_page(update_id, chat_id, id, name, values, now_ms)? {
                    Some(why) => why,
                    None => return Ok(None),
                }
            }
            Some(AppAction::Wake(id)) => self.wake(update_id, chat_id, id, now_ms)?,
            Some(AppAction::Watch(id, on)) => {
                self.watch_command(&format!("{id} {}", if on { "on" } else { "off" }))?
            }
            Some(AppAction::Rename(id, name)) => self.rename(id, &name)?,
            Some(AppAction::Group(id, label)) => self.set_group(id, &label)?,
            Some(AppAction::Run(op, id)) => {
                let cmd = format!("/{}", op_name(op));
                let reply = self.command(update_id, chat_id, op, &cmd, &id.to_string(), now_ms)?;
                return Ok(reply.map(|t| (chat_id, t)));
            }
            Some(AppAction::Ping) => {
                let n = data.len();
                t!(
                    l,
                    "Mini App data received: {n} bytes.",
                    "Mini App məlumatı alındı: {n} bayt.",
                    "Данные Mini App получены: {n} байт.",
                )
            }
            Some(AppAction::BotUpdate(v)) => {
                // The page's version must still be the one on offer: the caller says
                // "Updating the bot to X" (ADR 0024).
                if self.bot_update_offer() == Some(v) {
                    self.self_update = Some(v);
                    return Ok(None);
                }
                match self.ask_self_update() {
                    None => {
                        self.self_update = None;
                        t!(
                            l,
                            "The page showed an older release. For the new list, {open}.",
                            "Səhifədə köhnə versiya göstərilirdi. Yeni siyahını görmək üçün \
                                {open}.",
                            "Страница показала старый выпуск. Для нового списка {open}.",
                        )
                    }
                    Some(text) => text,
                }
            }
            Some(AppAction::Desktop(id, mode, fp)) => {
                match self.desktop_from_page(update_id, chat_id, id, mode, fp.as_deref(), now_ms)? {
                    Some(text) => text,
                    None => return Ok(None),
                }
            }
            Some(AppAction::Screen(id, mode)) => {
                match self.screen_from_page(update_id, chat_id, id, mode, now_ms)? {
                    Some(text) => text,
                    None => return Ok(None),
                }
            }
            Some(AppAction::DesktopStop(id)) => {
                if self.auth(id) != Some(AuthState::Authorized) {
                    ts!(
                        l,
                        "Only an approved device gets commands.",
                        "Əmrləri yalnız təsdiqlənmiş cihaz alır.",
                        "Команды получает только одобренное устройство.",
                    )
                    .into()
                } else {
                    self.queue_dial(update_id, chat_id, Op::DesktopStop, id, now_ms, false)?;
                    return Ok(None);
                }
            }
            Some(AppAction::Viewers) => self.viewer_list(now_ms),
            Some(AppAction::ViewerRevoke(fp)) => self.revoke_viewer(&fp, now_ms)?,
            None => ts!(
                l,
                "The Mini App sent an action that this bot does not know. \
                 Open the page again or use a text command.",
                "Mini App bu botun tanımadığı bir əməliyyat göndərdi. Səhifəni yenidən açın və ya \
                 mətn əmrindən istifadə edin.",
                "Mini App отправило действие, которое бот не знает. \
                 Откройте страницу заново или используйте текстовую команду.",
            )
            .into(),
        };
        Ok(Some((chat_id, reply)))
    }

    /// One action from the live page (ADR 0021). The `initData` signature proves that
    /// Telegram opened the page for this user; only the owner acts. The chat gets the
    /// same reply as with `sendData`, except for the list refresh, which only the page needs.
    pub fn live(
        &mut self,
        bot_token: &str,
        init_data: &str,
        action: &str,
        now_ms: u64,
    ) -> Result<Live, BotError> {
        let user = match live::verify_init_data(init_data, bot_token, now_ms) {
            Ok(u) => u,
            Err(e) => return Ok(Live::Denied(401, e.to_string())),
        };
        if self.owner_user != Some(user) {
            return Ok(Live::Denied(
                403,
                ts!(
                    self.lang(),
                    "this Telegram account is not the owner",
                    "bu Telegram hesabı botun sahibi deyil",
                    "этот аккаунт Telegram не владелец",
                )
                .into(),
            ));
        }
        let parsed = AppAction::parse(action);
        let quiet = matches!(
            parsed,
            Some(AppAction::Devices | AppAction::Ping | AppAction::Screen(..))
        );
        let screen = match parsed {
            Some(AppAction::Screen(id, _)) => Some(id),
            _ => None,
        };
        // The pairing steps go to the chat.
        let pair = matches!(parsed, Some(AppAction::Pair));
        // The bot key to compare with the viewer is read in the chat only (T31).
        let viewers = matches!(parsed, Some(AppAction::Viewers));
        // Not a Telegram update: the command record keeps the current read position.
        let update_id = self.last_update_id.unwrap_or(0);
        let reply = self.app_action(update_id, user, action, now_ms)?;
        Ok(Live::Done {
            text: reply.as_ref().map(|(_, t)| {
                let l = self.lang();
                if pair {
                    ts!(
                        l,
                        "The pairing steps are in the chat.",
                        "Qoşma addımları söhbətdə göndərildi.",
                        "Шаги подключения — в чате.",
                    )
                    .into()
                } else if viewers {
                    ts!(
                        l,
                        "The viewer list and the bot key are in the chat.",
                        "Baxış proqramlarının siyahısı və bot açarı söhbətdə göndərildi.",
                        "Список программ просмотра и ключ бота — в чате.",
                    )
                    .into()
                } else {
                    t.clone()
                }
            }),
            // The page opens the screen only when the grant went out (no reply).
            screen: screen.filter(|_| reply.is_none()),
            chat: reply.filter(|_| !quiet),
            snapshot: self.app_snapshot(now_ms),
        })
    }

    /// Why this device cannot take a file now, or Ok. The agent checks again: this is what the
    /// bot knows from the newest `Hello`.
    /// Can the bot list this device's Downloads and get a file from it now? The same as
    /// [`Bot::file_gate`].
    pub(crate) fn file_get_gate(&self, id: DeviceId) -> Result<(), String> {
        let l = self.lang();
        let version = self
            .state
            .registry
            .get(id)
            .and_then(|d| d.agent_version.as_ref())
            .map(|f| f.value.as_str())
            .unwrap_or_default();
        if !crate::updates::version_at_least(version, MIN_AGENT) {
            let first = MIN_AGENT;
            return Err(t!(
                l,
                "To get files from this device, update it to DeviceMesh {first} or newer.",
                "Bu cihazdan fayl almaq üçün onu DeviceMesh {first} və ya daha yeni versiyaya \
                    yeniləyin.",
                "Чтобы получать файлы с этого устройства, обновите его до DeviceMesh {first} или новее.",
            ));
        }
        self.file_gate(id)
    }

    pub(crate) fn file_gate(&self, id: DeviceId) -> Result<(), String> {
        let l = self.lang();
        let d = self.state.registry.get(id).ok_or_else(|| {
            ts!(
                l,
                "This device is not in the list.",
                "Bu cihaz siyahıda yoxdur.",
                "Этого устройства нет в списке."
            )
            .to_owned()
        })?;
        if d.auth != AuthState::Authorized {
            return Err(ts!(
                l,
                "Only an approved device gets files.",
                "Faylı yalnız təsdiqlənmiş cihaz alır.",
                "Файлы получает только одобренное устройство.",
            )
            .into());
        }
        let os =
            d.os.as_ref()
                .map(|f| f.value.to_ascii_lowercase())
                .unwrap_or_default();
        if !(os.contains("windows") || os.contains("mac") || os.contains("linux")) {
            return Err(ts!(
                l,
                "Files go to Windows, macOS and Linux only.",
                "Fayllar yalnız Windows, macOS və Linux cihazlarına göndərilə bilər.",
                "Файлы можно отправлять только на Windows, macOS и Linux.",
            )
            .into());
        }
        let version = d
            .agent_version
            .as_ref()
            .map(|f| f.value.as_str())
            .unwrap_or_default();
        let first = MIN_AGENT;
        if !crate::updates::version_at_least(version, first) {
            return Err(t!(
                l,
                "This device needs DeviceMesh {first} or newer for files; update it first.",
                "Fayl göndərmək üçün bu cihazda DeviceMesh {first} və ya daha yeni versiya \
                    olmalıdır; əvvəlcə onu yeniləyin.",
                "Для файлов на устройстве нужен DeviceMesh {first} или новее; сначала обновите его.",
            ));
        }
        if !d.display.as_ref().is_some_and(|s| s.info.remote_desktop) {
            return Err(ts!(
                l,
                "Files go through remote desktop, which is off on this device.",
                "Fayllar uzaq masaüstü vasitəsilə göndərilir, bu cihazda isə uzaq masaüstü \
                    söndürülüb.",
                "Файлы идут через удалённый рабочий стол, а он на устройстве выключен.",
            )
            .into());
        }
        Ok(())
    }

    /// A file that the owner uploaded from the live page for one device. The endpoint checked
    /// the `initData` when the upload began; here only the account is compared, so a long
    /// upload is not refused at its end.
    pub fn live_file(
        &mut self,
        user: i64,
        file: crate::live::FileCall,
        now_ms: u64,
    ) -> Result<Live, BotError> {
        if self.owner_user != Some(user) {
            return Ok(Live::Denied(
                403,
                "this Telegram account is not the owner".into(),
            ));
        }
        let id = file.device;
        if let Err(why) = self
            .file_gate(id)
            .and_then(|()| self.put_folder_gate(id, file.offer.folder))
        {
            return Ok(Live::Denied(409, why));
        }
        let l = self.lang();
        let (name, shown) = (self.name(id), file.offer.name.to_string());
        let place = crate::folders::folder_name(l, file.offer.folder);
        let update_id = self.last_update_id.unwrap_or(0);
        self.queue_dial(update_id, user, Op::FilePut(file.offer), id, now_ms, false)?;
        if let Some(d) = self.dials.last_mut() {
            d.file = Some(file.upload);
        }
        let text = t!(
            l,
            "Sending {shown} to the {place} folder of {name}…",
            "{shown} {name} cihazının {place} qovluğuna göndərilir…",
            "{shown} отправляется в папку «{place}» на {name}…",
        );
        Ok(Live::Done {
            text: Some(text.clone()),
            chat: Some((user, text)),
            snapshot: self.app_snapshot(now_ms),
            screen: None,
        })
    }

    /// The Mini App address with a display snapshot in the fragment (ADR 0011).
    /// The fragment never reaches the static host.
    pub fn app_url(&self, base: &str, now_ms: u64) -> String {
        let snap = self.app_snapshot(now_ms);
        format!("{base}#s={}", bytes_to_text(snap.to_string().as_bytes()))
    }

    /// What the page shows: devices and last results.
    pub fn app_snapshot(&self, now_ms: u64) -> serde_json::Value {
        let devices: Vec<_> = self
            .state
            .registry
            .devices()
            .map(|d| {
                let mut j = serde_json::json!({
                    "id": d.device_id,
                    "a": alias(d),
                    "o": d.os.as_ref().map_or("?".into(), |f| shown(&f.value)),
                    "s": format!("{:?}", d.auth).to_lowercase(),
                    // When the bot last heard from the device; the page shows "seen 5 min ago".
                    "w": (d.last_seen_at > 0).then_some(d.last_seen_at),
                    // Shown in the page's Approve warning. A public key hash, not a secret.
                    "f": (d.auth == AuthState::Pending).then(|| {
                        key_from_text(&d.public_key).map_or_else(|_| "?".into(), |k| fingerprint(&k))
                    }),
                    // "screen" or "no screen" from the newest Hello; absent when not known.
                    "x": d.display.as_ref().and_then(|s| s.info.marker()),
                    "l": self.last.get(&d.device_id).map(|l| serde_json::json!({
                        "op": op_name(l.op),
                        "r": l.outcome,
                        "t": l.at,
                    })),
                });
                if self.watched(d.device_id) {
                    j["wt"] = 1.into();
                }
                // Health alerts (`/alert`): the limits for disk free and memory in use, in
                // percent, and apart from them, so that an older page still reads `ha`, the
                // limits for CPU in use and battery charge.
                if self.health_on(d.device_id) {
                    let a = self.health_alert(d.device_id);
                    j["ha"] = serde_json::json!([a.disk_min(), a.memory_max()]);
                    j["hc"] = serde_json::json!([a.cpu_max(), a.battery_min()]);
                }
                // Scheduled commands (`/schedule`), read-only in the Power tab: [number, every day
                // (1) or once (0), the owner's clock time, the command], and the group label for
                // a schedule of the device's group.
                let plans = self.schedules_of(d.device_id);
                if !plans.is_empty() {
                    j["pl"] = plans
                        .iter()
                        .map(|s| {
                            let mut p = serde_json::json!([
                                s.id,
                                u8::from(s.daily),
                                crate::schedule::clock(s.at),
                                s.op.word()
                            ]);
                            // A group schedule: its label, fifth.
                            if let (Some(g), Some(a)) = (&s.group, p.as_array_mut()) {
                                a.push(shown(g).into());
                            }
                            p
                        })
                        .collect();
                }
                // The group label (`/group`); the page lists the devices under it.
                if let Some(g) = &d.group {
                    j["g"] = shown(g).into();
                }
                // The page shows "Send file" (live mode only); the agent decides in the end.
                if self.file_gate(d.device_id).is_ok() {
                    j["fs"] = 1.into();
                }
                if self.file_get_gate(d.device_id).is_ok() {
                    j["fg"] = 1.into();
                }
                // The page shows Screenshot where remote desktop is on; for an older agent the
                // bot answers that the device needs an update first.
                if d.auth == AuthState::Authorized
                    && d.display.as_ref().is_some_and(|s| s.info.remote_desktop && !s.info.headless)
                {
                    j["sc"] = 1.into();
                    // The screens for the selector beside Screenshot: an agent from 1.10.0 with
                    // more than one, as `[session, monitor or null, width, height, primary]`.
                    if self.agent_at_least(d.device_id, crate::shot::PICK_AGENT_VERSION) {
                        let choices = self.shot_choices(d.device_id);
                        if choices.len() > 1 {
                            j["sp"] = choices
                                .iter()
                                .map(|c| {
                                    let (w, h) = c.size.unwrap_or((0, 0));
                                    serde_json::json!([
                                        c.pick.session,
                                        c.pick.monitor,
                                        w,
                                        h,
                                        u8::from(c.primary)
                                    ])
                                })
                                .collect();
                        }
                    }
                    // The screen's Paste text and Copy from device (control mode): the agent
                    // reads them from 1.9.0; an older one would end the session on them.
                    if self.agent_at_least(d.device_id, crate::FEATURES_1_9_AGENT) {
                        j["tx"] = 1.into();
                    }
                }
                // Not heard from lately, with a known network card: Wake in the Power tab.
                if self.wake_offered(d.device_id, now_ms) {
                    j["wk"] = 1.into();
                }
                // The ready actions of the device's last listing, as the Power tab's buttons:
                // `ac` the names (as older pages read them), `acx` in the same order whether each
                // asks first and needs values. Live mode also gets `acd` (descriptions and
                // parameters, for the form) and `ah` (the last runs).
                if d.auth == AuthState::Authorized
                    && let Some(names) = self.page_actions(d.device_id)
                {
                    j["ac"] = names;
                    if let Some(flags) = self.page_action_flags(d.device_id) {
                        j["acx"] = flags;
                    }
                    if self.live_page.is_some()
                        && let Some(details) = self.page_action_details(d.device_id)
                    {
                        j["acd"] = details;
                    }
                }
                if d.auth == AuthState::Authorized
                    && self.live_page.is_some()
                    && let Some(runs) = self.page_action_history(d.device_id)
                {
                    j["ah"] = runs;
                }
                // Over 50 MB and to other devices (live mode only: the page needs the endpoint).
                if self.live_page.is_some() {
                    if self.big_file_gate(d.device_id).is_ok() {
                        j["fb"] = 1.into();
                    }
                    if let Some(list) = self.page_listing(d.device_id, now_ms) {
                        j["fl"] = list;
                    }
                    // The listing's folder and page, and the folder picker for an agent that
                    // lists other folders (1.9.0).
                    if let Some(place) = self.page_listing_place(d.device_id, now_ms) {
                        j["fw"] = place;
                    }
                    if self.file_get_gate(d.device_id).is_ok() && self.folders_ok(d.device_id) {
                        j["fx"] = 1.into();
                    }
                    // The folder picker beside Send from phone and To device: an agent that saves
                    // a file in another folder than Downloads (1.10.0).
                    if self.file_gate(d.device_id).is_ok() && self.put_folders_ok(d.device_id) {
                        j["fp"] = 1.into();
                    }
                }
                // A newer release for the page's update button (ADR 0024). Absent otherwise,
                // so the fragment stays short.
                if d.auth == AuthState::Authorized
                    && let Some(v) = self.update_offer(d)
                {
                    j["u"] = v.to_string().into();
                }
                j
            })
            .collect();
        let mut snap = serde_json::json!({
            "v": 1, "t": now_ms, "d": devices,
            // The page speaks the chat's language.
            "lg": self.lang().code(),
        });
        // QR pairing (join) in live mode, with a relay: the page shows its steps with these
        // commands.
        if self.live_page.is_some()
            && self.relay_text().is_some()
            && let Some(api_url) = &self.join_url
        {
            snap["jp"] = crate::join::snapshot_commands(api_url);
        }
        // The time zone of the schedules, for the Power tab's list.
        if !self.state.schedules.is_empty() {
            snap["tz"] = crate::schedule::zone(self.time_zone()).into();
        }
        // A newer bot release for the page's "Update the bot" button (ADR 0030).
        if let Some(v) = self.bot_update_offer() {
            snap["b"] = v.to_string().into();
        }
        // Viewer fingerprints, to pick one for a session and to remove one (ADR 0030). A
        // fingerprint is a hash of a public key. The bot key stays in the chat (T31).
        if !self.state.viewers.is_empty() {
            snap["vw"] = self
                .state
                .viewers
                .iter()
                .map(|v| serde_json::json!({ "f": v.fingerprint(), "t": v.added_at }))
                .collect();
        }
        snap
    }
}
