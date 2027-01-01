//! A file that the owner sends in the chat (a Telegram document) for one device.
//!
//! The bot asks which device takes it, with a button for each device that takes files now
//! ([`Bot::file_gate`]), then, for an agent from [`crate::FEATURES_1_10_AGENT`], which folder
//! (Downloads first). On a press the main loop downloads the file from Telegram (Bot API
//! `getFile`, at most 20 MB) into `uploads/`, hashes it, and hands it to [`Bot::live_file`]
//! like a file from the Mini App.

use crate::menu::Tap;
use crate::registry::AuthState;
use crate::text::alias;
use crate::{Bot, Keys};
use devicemesh_protocol::{DeviceId, Folder};

/// A bot downloads files of at most 20 MB (Bot API `getFile`).
pub const CHAT_FILE_MAX: u64 = 20 * 1024 * 1024;
/// A question about a file is answered within this, or the file must be sent again.
pub(crate) const ASK_TTL_MS: u64 = 30 * 60 * 1000;
/// Files kept for a pick at once (questions and files the bot sent); the oldest goes first.
const KEPT: usize = 10;

/// A document from the chat that waits for the owner's pick. In memory: after a restart the
/// owner sends the file again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatFile {
    /// The chat message of the document, which names it in the buttons' data.
    pub tag: i64,
    pub file_id: String,
    pub name: String,
    pub size: u64,
    pub at_ms: u64,
}

/// A picked file for the main loop to download and send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatDownload {
    pub user: i64,
    pub device: DeviceId,
    pub file_id: String,
    pub name: String,
    pub size: u64,
    /// Where the file goes on the device.
    pub folder: Folder,
}

/// What a press on a device button for a file did.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Picked {
    /// The file is on its way, or why not.
    Note(String),
    /// Which folder on the device? The text and its buttons.
    Folder(String, Keys),
}

/// The size as people read it.
pub fn size_text(size: u64) -> String {
    if size >= 1024 * 1024 {
        format!("{:.1} MB", size as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KB", size.div_ceil(1024))
    }
}

impl Bot {
    /// The owner sent a document: ask which device takes it. Returns the reply text; the
    /// buttons are in [`Bot::take_keys`].
    pub(crate) fn chat_file(
        &mut self,
        tag: i64,
        doc: &crate::telegram::Document,
        now_ms: u64,
    ) -> String {
        let l = self.lang();
        let name = doc.file_name.clone().unwrap_or_else(|| "file".into());
        let Some(size) = doc.file_size.filter(|s| *s > 0) else {
            return t!(
                l,
                "{name}: Telegram did not give its size, so the bot cannot take it. Use Send from phone in the app.",
                "{name}: Telegram faylın ölçüsünü bildirmədi, ona görə bot onu qəbul edə bilmir. \
                    Tətbiqdəki \"Telefondan göndər\" düyməsindən istifadə edin.",
                "{name}: Telegram не сообщил размер, бот не может принять файл. Используйте «Отправить с телефона» в приложении.",
            );
        };
        if size > CHAT_FILE_MAX {
            let shown = size_text(size);
            return t!(
                l,
                "{name} is {shown}: the chat takes files up to 20 MB. Send it with Send from phone in the app, up to 500 MB.",
                "{name} faylının ölçüsü {shown}, söhbət isə yalnız 20 MB-a qədər faylları qəbul \
                    edir. Onu tətbiqdəki \"Telefondan göndər\" düyməsi ilə göndərin (500 MB-a qədər).",
                "{name}: {shown}, а чат принимает файлы до 20 МБ. Отправьте его через «Отправить с телефона» в приложении, до 500 МБ.",
            );
        }
        let ready: Vec<_> = self
            .state
            .registry
            .devices()
            .filter(|d| d.auth == AuthState::Authorized)
            .map(|d| (d.device_id, alias(d)))
            .filter(|(id, _)| self.file_gate(*id).is_ok())
            .collect();
        if ready.is_empty() {
            let min = crate::MIN_AGENT;
            return t!(
                l,
                "No device takes files now. A device needs DeviceMesh {min} or newer, remote desktop on, and someone signed in at the screen.",
                "Hazırda heç bir cihaz fayl qəbul etmir. Bunun üçün cihazda DeviceMesh {min} və \
                    ya daha yeni versiya olmalı, uzaq masaüstü açıq olmalı və ekranda bir istifadəçi \
                    daxil olmalıdır.",
                "Сейчас ни одно устройство не принимает файлы. Нужны DeviceMesh {min} или новее, включённый удалённый рабочий стол и вошедший пользователь.",
            );
        }
        self.keep_chat_file(ChatFile {
            tag,
            file_id: doc.file_id.clone(),
            name: name.clone(),
            size,
            at_ms: now_ms,
        });
        let folders = ready.iter().any(|(id, _)| self.put_folders_ok(*id));
        self.keys = Keys::Inline(
            ready
                .into_iter()
                .map(|(id, a)| vec![(a, Tap::FileTo(tag, id, None).data())])
                .collect(),
        );
        let shown = size_text(size);
        if folders {
            return t!(
                l,
                "Which device gets {name} ({shown})? It is saved for the person signed in there: in Downloads, or in another folder that you pick next.",
                "{name} ({shown}) hansı cihaza göndərilsin? Fayl orada daxil olmuş istifadəçi \
                    üçün saxlanacaq: Downloads qovluğunda və ya növbəti addımda seçdiyiniz başqa \
                    qovluqda.",
                "На какое устройство отправить {name} ({shown})? Он сохранится у вошедшего там пользователя: в «Загрузках» или в другой папке, которую вы выберете дальше.",
            );
        }
        t!(
            l,
            "Which device gets {name} ({shown})? It is saved in the Downloads folder of the person signed in there.",
            "{name} ({shown}) hansı cihaza göndərilsin? Fayl orada daxil olmuş istifadəçinin \
                Downloads qovluğunda saxlanacaq.",
            "На какое устройство отправить {name} ({shown})? Он сохранится в папке «Загрузки» вошедшего пользователя.",
        )
    }

    /// The bot sent `doc`, a file from device `from`, to the chat as message `tag`: buttons to
    /// send it on to each other device that takes files now, with no forward. None: it is over
    /// 20 MB (the bot cannot get it back from Telegram) or no other device takes files.
    pub fn offer_sent_file(
        &mut self,
        tag: i64,
        from: DeviceId,
        doc: &crate::telegram::Document,
        now_ms: u64,
    ) -> Option<Keys> {
        let size = doc.file_size.filter(|s| (1..=CHAT_FILE_MAX).contains(s))?;
        let l = self.lang();
        let rows: Vec<_> = self
            .state
            .registry
            .devices()
            .filter(|d| d.auth == AuthState::Authorized && d.device_id != from)
            .filter(|d| self.file_gate(d.device_id).is_ok())
            .map(|d| {
                let name = alias(d);
                let label = t!(l, "➜ To {name}", "➜ {name} cihazına", "➜ На {name}");
                vec![(label, Tap::FileOn(tag, d.device_id, None).data())]
            })
            .collect();
        if rows.is_empty() {
            return None;
        }
        self.keep_chat_file(ChatFile {
            tag,
            file_id: doc.file_id.clone(),
            name: doc.file_name.clone().unwrap_or_else(|| "file".into()),
            size,
            at_ms: now_ms,
        });
        Some(Keys::Inline(rows))
    }

    fn keep_chat_file(&mut self, f: ChatFile) {
        let now_ms = f.at_ms;
        self.chat_files
            .retain(|x| now_ms.saturating_sub(x.at_ms) < ASK_TTL_MS && x.tag != f.tag);
        if self.chat_files.len() >= KEPT {
            self.chat_files.remove(0);
        }
        self.chat_files.push(f);
    }

    /// The owner picked a device for a document, and then maybe its folder.
    pub(crate) fn chat_file_to(
        &mut self,
        user: i64,
        tag: i64,
        id: DeviceId,
        folder: Option<Folder>,
        now_ms: u64,
    ) -> Picked {
        self.pick_chat_file(user, (tag, id, folder), now_ms, false)
    }

    /// The owner sends a file that the bot sent on to device `id`, and then maybe its folder. The
    /// file stays, so it can go to another device too.
    pub(crate) fn chat_file_on(
        &mut self,
        user: i64,
        tag: i64,
        id: DeviceId,
        folder: Option<Folder>,
        now_ms: u64,
    ) -> Picked {
        self.pick_chat_file(user, (tag, id, folder), now_ms, true)
    }

    fn pick_chat_file(
        &mut self,
        user: i64,
        (tag, id, folder): (i64, DeviceId, Option<Folder>),
        now_ms: u64,
        keep: bool,
    ) -> Picked {
        let l = self.lang();
        let pos = self
            .chat_files
            .iter()
            .position(|f| f.tag == tag && now_ms.saturating_sub(f.at_ms) < ASK_TTL_MS);
        let Some(pos) = pos else {
            return Picked::Note(
                if keep {
                    ts!(
                        l,
                        "This file is older than 30 minutes: get it from the device again.",
                        "Bu fayl 30 dəqiqədən köhnədir: onu cihazdan yenidən alın.",
                        "Этому файлу больше 30 минут: получите его с устройства ещё раз.",
                    )
                } else {
                    ts!(
                        l,
                        "This question is old: send the file again.",
                        "Bu sual köhnədir: faylı yenidən göndərin.",
                        "Этот вопрос устарел: отправьте файл ещё раз.",
                    )
                }
                .into(),
            );
        };
        if let Err(why) = self.file_gate(id) {
            return Picked::Note(why);
        }
        let device = self.name(id);
        let folder = match folder {
            Some(f) => {
                if let Err(why) = self.put_folder_gate(id, f) {
                    return Picked::Note(why);
                }
                f
            }
            // A device that can take another folder: ask which.
            None if self.put_folders_ok(id) => {
                let (name, shown) = (
                    self.chat_files[pos].name.clone(),
                    size_text(self.chat_files[pos].size),
                );
                let text = t!(
                    l,
                    "Which folder on {device} gets {name} ({shown})? It is saved there for the person signed in.",
                    "{name} ({shown}) {device} cihazında hansı qovluğa göndərilsin? Fayl orada \
                        daxil olmuş istifadəçinin həmin qovluğunda saxlanacaq.",
                    "В какую папку на {device} отправить {name} ({shown})? Файл сохранится там у вошедшего пользователя.",
                );
                let keys = self.put_folder_keys(|f| {
                    if keep {
                        Tap::FileOn(tag, id, Some(f))
                    } else {
                        Tap::FileTo(tag, id, Some(f))
                    }
                });
                return Picked::Folder(text, keys);
            }
            None => Folder::Downloads,
        };
        // Said only in the question's place, where a long text fits; a press's note is short.
        let older = (folder.is_downloads() && !keep && !self.put_folders_ok(id)).then(|| {
            let first = crate::FEATURES_1_10_AGENT;
            t!(
                l,
                "\nOther folders than Downloads need DeviceMesh {first} or newer on {device}: send /update {device} X.Y.Z.",
                "\nDownloads-dan başqa qovluqlar üçün {device} cihazında DeviceMesh {first} və ya \
                    daha yeni versiya olmalıdır: /update {device} X.Y.Z göndərin.",
                "\nДля других папок, кроме «Загрузок», на {device} нужен DeviceMesh {first} или новее: отправьте /update {device} X.Y.Z.",
            )
        });
        let f = if keep {
            self.chat_files[pos].clone()
        } else {
            self.chat_files.remove(pos)
        };
        let name = f.name.clone();
        self.downloads.push(ChatDownload {
            user,
            device: id,
            file_id: f.file_id,
            name: f.name,
            size: f.size,
            folder,
        });
        let place = crate::folders::folder_name(l, folder);
        let mut note = t!(
            l,
            "Getting {name} for the {place} folder of {device}…",
            "{name} {device} cihazının {place} qovluğu üçün yüklənir…",
            "{name} загружается для папки «{place}» на {device}…",
        );
        note.push_str(&older.unwrap_or_default());
        Picked::Note(note)
    }

    /// The text and buttons for a device's listing (`file_list` or `file_list_in`), kept for the
    /// presses: folder buttons above it (an agent from 1.9.0), a button per file, and Back and
    /// Next below it.
    pub(crate) fn file_menu(
        &mut self,
        id: DeviceId,
        listing: crate::folders::FileListing,
    ) -> (String, Keys) {
        let l = self.lang();
        let device = self.name(id);
        let place = crate::folders::folder_name(l, listing.folder);
        let pages = listing.pages();
        let page_line = (pages > 1).then(|| {
            let (p, n) = (listing.page + 1, pages);
            t!(
                l,
                " Page {p} of {n}.",
                " Səhifə: {p}/{n}.",
                " Страница {p} из {n}.",
            )
        });
        if listing.files.is_empty() {
            let mut text = t!(
                l,
                "{device}: the {place} folder has no files.",
                "{device}: {place} qovluğunda fayl yoxdur.",
                "{device}: в папке «{place}» нет файлов.",
            );
            if listing.page > 0 {
                text = t!(
                    l,
                    "{device}: this page of the {place} folder has no files.",
                    "{device}: {place} qovluğunun bu səhifəsində fayl yoxdur.",
                    "{device}: на этой странице папки «{place}» нет файлов.",
                );
            }
            let keys = if self.folders_ok(id) || listing.page > 0 {
                self.listing_keys(id, &listing, Vec::new())
            } else {
                Keys::App
            };
            self.file_lists.insert(id, listing);
            return (text, keys);
        }
        let (folder, page) = (listing.folder, listing.page);
        let rows: Vec<Vec<(String, String)>> = listing
            .files
            .iter()
            .enumerate()
            .filter(|(_, f)| f.size <= crate::bigfile::TELEGRAM_SEND_MAX)
            .filter_map(|(i, f)| {
                let n = u8::try_from(i).ok()?;
                let label = format!("{} · {}", f.name, size_text(f.size));
                Some(vec![(label, Tap::FileFrom(n, folder, page, id).data())])
            })
            .collect();
        let big = listing.files.len() - rows.len();
        let mut text = t!(
            l,
            "{device}: files in {place}, newest first. Tap one and it comes to this chat, with a button for each of your other devices that sends it on there. In the app, Files on device can also save a file on your phone.",
            "{device}: {place} qovluğundakı fayllar (ən yenisi yuxarıda). Fayla toxunun, o bu \
                söhbətə gələcək; altındakı düymələrlə onu digər cihazlarınıza göndərə bilərsiniz. \
                Tətbiqdəki \"Cihazdakı fayllar\" bölməsi faylı telefona da saxlaya bilər.",
            "{device}: файлы в папке «{place}», новые сверху. Нажмите на файл, и он придёт в этот чат; кнопки под ним отправят его на другие ваши устройства. В приложении «Файлы на устройстве» могут также сохранить файл на телефон.",
        );
        if let Some(line) = page_line {
            text.push_str(&line);
        }
        if big > 0 {
            text.push_str(&t!(
                l,
                "\nNot shown: {big} over 50 MB. Telegram takes up to 50 MB from a bot; in the app, use To phone instead (up to 500 MB).",
                "\n50 MB-dan böyük {big} fayl göstərilmir. Telegram botdan yalnız 50 MB-a qədər \
                    fayl qəbul edir; onları tətbiqdəki \"Telefona\" düyməsi ilə yükləyin (500 MB-a \
                    qədər).",
                "\nНе показано: {big} больше 50 МБ. Telegram принимает от бота до 50 МБ; в приложении используйте «На телефон» (до 500 МБ).",
            ));
        }
        let keys = self.listing_keys(id, &listing, rows);
        self.file_lists.insert(id, listing);
        (text, keys)
    }

    /// A file button of a listing in the chat: only while that listing is the device's last one.
    pub(crate) fn file_from_tap(
        &mut self,
        update_id: i64,
        chat_id: i64,
        n: u8,
        (folder, page): (devicemesh_protocol::Folder, u16),
        id: DeviceId,
        now_ms: u64,
    ) -> Result<String, crate::BotError> {
        let same = self
            .file_lists
            .get(&id)
            .is_some_and(|f| f.folder == folder && f.page == page);
        if !same {
            let device = self.name(id);
            return Ok(t!(
                self.lang(),
                "This list is old: send /files {device} again, or tap a folder button of the newest list.",
                "Bu siyahı köhnədir: /files {device} əmrini yenidən göndərin və ya ən yeni \
                    siyahının qovluq düyməsinə toxunun.",
                "Этот список устарел: отправьте /files {device} ещё раз или нажмите кнопку папки в новом списке.",
            ));
        }
        self.file_from(update_id, chat_id, n, id, now_ms)
    }

    /// The owner pressed a file of a listing: get it from the device. Returns the note.
    pub(crate) fn file_from(
        &mut self,
        update_id: i64,
        chat_id: i64,
        n: u8,
        id: DeviceId,
        now_ms: u64,
    ) -> Result<String, crate::BotError> {
        let l = self.lang();
        let (folder, entry) = match self.listed(id, n, now_ms) {
            Ok(e) => e,
            Err(why) => return Ok(why),
        };
        if entry.size > crate::bigfile::TELEGRAM_SEND_MAX {
            return Ok(ts!(
                l,
                "Telegram takes up to 50 MB from a bot. In the app, use To phone for this file instead.",
                "Telegram botdan yalnız 50 MB-a qədər fayl qəbul edir. Bu faylı tətbiqdəki \
                    \"Telefona\" düyməsi ilə yükləyin.",
                "Telegram принимает от бота до 50 МБ. Для этого файла используйте «На телефон» в приложении.",
            )
            .into());
        }
        let name = devicemesh_protocol::FileName::new(&entry.name)
            .map_err(|e| crate::BotError::Usage(e.to_string()))?;
        if let Err(why) = self.file_get_gate(id) {
            return Ok(why);
        }
        self.queue_dial(
            update_id,
            chat_id,
            crate::folders::get_op(folder, name),
            id,
            now_ms,
            false,
        )?;
        let device = self.name(id);
        Ok(t!(
            l,
            "Getting {name} from {device}…",
            "{name} {device} cihazından alınır…",
            "{name} загружается с {device}…",
        ))
    }

    /// Buttons for the reply of this finished dial, if it has any.
    pub fn take_result_keys(&mut self, id: devicemesh_protocol::CommandId) -> Option<Keys> {
        let i = self.result_keys.iter().position(|(c, _)| *c == id)?;
        Some(self.result_keys.remove(i).1)
    }

    /// Picked files for the main loop to download.
    pub fn take_downloads(&mut self) -> Vec<ChatDownload> {
        std::mem::take(&mut self.downloads)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
pub(crate) mod tests {
    use super::*;
    use crate::telegram::Update;
    use crate::{InitInput, Paths, init};
    use devicemesh_protocol::*;

    pub(crate) const NOW: u64 = 1_800_000_000_000;
    const OWNER: i64 = 111;

    fn update(id: i64, body: serde_json::Value) -> Update {
        let mut u = serde_json::json!({ "update_id": id });
        for (k, v) in body.as_object().unwrap() {
            u[k] = v.clone();
        }
        serde_json::from_value(u).unwrap()
    }

    pub(crate) fn text(id: i64, text: &str) -> Update {
        update(
            id,
            serde_json::json!({ "message": {
                "message_id": id, "from": { "id": OWNER },
                "chat": { "id": OWNER, "type": "private" }, "text": text
            }}),
        )
    }

    fn document(id: i64, name: &str, size: u64) -> Update {
        update(
            id,
            serde_json::json!({ "message": {
                "message_id": 500 + id, "from": { "id": OWNER },
                "chat": { "id": OWNER, "type": "private" },
                "document": { "file_id": format!("F{id}"), "file_name": name, "file_size": size }
            }}),
        )
    }

    pub(crate) fn press(id: i64, data: &str) -> Update {
        update(
            id,
            serde_json::json!({ "callback_query": {
                "id": format!("cb{id}"), "from": { "id": OWNER },
                "message": { "message_id": 9, "chat": { "id": OWNER, "type": "private" }, "date": 0 },
                "data": data
            }}),
        )
    }

    /// Pair and approve one more device of `os` (updates `first`, `first + 1`); `ready`: it
    /// reports [`crate::MIN_AGENT`] and remote desktop on.
    pub(crate) fn add_device(bot: &mut Bot, os: &str, ready: bool, first: i64) -> DeviceId {
        let key = generate_signing_key().unwrap();
        let id = DeviceId::new();
        let req = PairRequest {
            pairing_id: devicemesh_protocol::PairingId::new(),
            owner_id: bot.owner_id,
            device_id: id,
            device_public_key: key_to_text(&key.verifying_key()),
            alias: if first == 2 {
                "Mac".into()
            } else {
                format!("PC{first}")
            },
            os: os.into(),
            os_version: String::new(),
            agent_version: "1.1.14".into(),
            addresses: Addresses::default(),
            created_at: NOW,
            mac: String::new(),
        };
        bot.pair_for_tests(&req, NOW + 1).unwrap().unwrap();
        bot.handle(&text(first + 1, &format!("/approve {id}")), NOW)
            .unwrap();
        if ready {
            bot.state
                .registry
                .accept_hello(id, u64::MAX - 1000, crate::MIN_AGENT);
            let info = DisplayInfo {
                remote_desktop: true,
                ..DisplayInfo::default()
            };
            bot.state
                .registry
                .accept_display(id, u64::MAX - 1, info, NOW);
        }
        id
    }

    /// A bot with one approved Mac; `ready`: it reports [`crate::MIN_AGENT`] and remote desktop on.
    fn bot_with_mac(ready: bool) -> (Bot, DeviceId) {
        bot_with("macos", ready)
    }

    /// A bot with one approved device of `os`; `ready`: it reports [`crate::MIN_AGENT`] and remote desktop on.
    pub(crate) fn bot_with(os: &str, ready: bool) -> (Bot, DeviceId) {
        let dir = std::env::temp_dir().join(format!("dm-chatfile-{}", Uuid::new_v4().simple()));
        let paths = Paths::new(dir);
        let out = init(
            &paths,
            InitInput {
                bot_username: "devicemesh_test_bot",
                bot_token: "123:token".into(),
                now_ms: NOW,
            },
        )
        .unwrap();
        let token = out.start_link.rsplit_once("?start=").unwrap().1.to_owned();
        let mut bot = Bot::open(&paths).unwrap();
        bot.handle(&text(1, &format!("/start {token}")), NOW)
            .unwrap();
        let id = add_device(&mut bot, os, ready, 2);
        bot.take_keys();
        if ready && os == "macos" {
            assert_eq!(bot.file_gate(id), Ok(()));
        }
        (bot, id)
    }

    #[test]
    fn a_document_asks_for_a_device_and_a_press_hands_it_to_the_main_loop() {
        let (mut bot, id) = bot_with_mac(true);
        let reply = bot
            .handle(&document(10, "hesabat.pdf", 3000), NOW)
            .unwrap()
            .unwrap()
            .1;
        assert!(reply.contains("hesabat.pdf (3 KB)"), "{reply}");
        let Keys::Inline(rows) = bot.take_keys() else {
            panic!("no buttons");
        };
        assert_eq!(rows, vec![vec![("Mac".into(), format!("g:510:{id}"))]]);
        assert_eq!(
            Tap::parse(&format!("g:510:{id}")),
            Some(Tap::FileTo(510, id, None))
        );

        bot.handle(&press(11, &format!("g:510:{id}")), NOW + 5)
            .unwrap();
        let taps = bot.take_taps();
        let view = taps[0].view.as_ref().unwrap();
        assert!(view.text.contains("hesabat.pdf"), "{}", view.text);
        assert_eq!(view.keys, Keys::Inline(Vec::new()), "no second press");
        assert_eq!(
            bot.take_downloads(),
            vec![ChatDownload {
                user: OWNER,
                device: id,
                file_id: "F10".into(),
                name: "hesabat.pdf".into(),
                size: 3000,
                folder: Folder::Downloads,
            }]
        );
        // The same button again: the question is gone.
        bot.handle(&press(12, &format!("g:510:{id}")), NOW + 6)
            .unwrap();
        let taps = bot.take_taps();
        assert!(taps[0].view.as_ref().unwrap().text.contains("old"));
        assert!(bot.take_downloads().is_empty());
    }

    #[test]
    fn a_device_from_1_10_asks_for_the_folder_then_sends_it_there() {
        let (mut bot, id) = bot_with_mac(true);
        bot.state
            .registry
            .accept_hello(id, u64::MAX - 500, crate::FEATURES_1_10_AGENT);
        let reply = bot
            .handle(&document(10, "hesabat.pdf", 3000), NOW)
            .unwrap()
            .unwrap()
            .1;
        assert!(reply.contains("another folder"), "{reply}");
        bot.take_keys();
        // The device: the question becomes the folder question, Downloads first.
        bot.handle(&press(11, &format!("g:510:{id}")), NOW + 5)
            .unwrap();
        let taps = bot.take_taps();
        let view = taps[0].view.as_ref().unwrap();
        assert!(view.text.contains("Which folder on Mac"), "{}", view.text);
        let Keys::Inline(rows) = &view.keys else {
            panic!("{:?}", view.keys);
        };
        let datas: Vec<&str> = rows.iter().flatten().map(|(_, d)| d.as_str()).collect();
        assert_eq!(
            datas,
            vec![
                format!("g:510.0:{id}"),
                format!("g:510.1:{id}"),
                format!("g:510.2:{id}"),
                format!("g:510.3:{id}"),
            ]
        );
        assert_eq!(rows[0][0].0, "Downloads");
        assert!(bot.take_downloads().is_empty(), "not before the folder");
        assert_eq!(
            Tap::parse(&format!("g:510.2:{id}")),
            Some(Tap::FileTo(510, id, Some(Folder::Documents)))
        );
        // The folder: the download, for Documents.
        bot.handle(&press(12, &format!("g:510.2:{id}")), NOW + 6)
            .unwrap();
        let taps = bot.take_taps();
        let view = taps[0].view.as_ref().unwrap();
        assert!(
            view.text.contains("Documents folder of Mac"),
            "{}",
            view.text
        );
        assert_eq!(view.keys, Keys::Inline(Vec::new()));
        let got = bot.take_downloads();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].folder, Folder::Documents);
        // Used once.
        bot.handle(&press(13, &format!("g:510.1:{id}")), NOW + 7)
            .unwrap();
        bot.take_taps();
        assert!(bot.take_downloads().is_empty());
        // Odd folder data is not a button.
        for bad in [
            "g:510.4:",
            "g:510.:",
            "g:510.02:",
            "g:510.-1:",
            "g:510.1.1:",
        ] {
            assert_eq!(Tap::parse(&format!("{bad}{id}")), None, "{bad}");
        }
        // The longest message number still fits in 64 bytes.
        let long = Tap::FileOn(i64::MAX, id, Some(Folder::Pictures)).data();
        assert!(long.len() <= 64, "{long}");
    }

    #[test]
    fn a_device_before_1_10_gets_the_file_in_downloads_and_the_update_hint() {
        let (mut bot, id) = bot_with_mac(true);
        bot.handle(&document(10, "hesabat.pdf", 3000), NOW).unwrap();
        bot.take_keys();
        bot.handle(&press(11, &format!("g:510:{id}")), NOW + 5)
            .unwrap();
        let taps = bot.take_taps();
        let text = &taps[0].view.as_ref().unwrap().text;
        assert!(
            text.contains("Downloads folder of Mac") && text.contains("1.10.0"),
            "{text}"
        );
        assert!(text.contains("/update Mac"), "{text}");
        assert_eq!(bot.take_downloads()[0].folder, Folder::Downloads);
        // A folder button made up for an older agent: refused with the update text.
        bot.handle(&document(20, "b.pdf", 3000), NOW).unwrap();
        bot.take_keys();
        bot.handle(&press(21, &format!("g:520.3:{id}")), NOW + 5)
            .unwrap();
        let taps = bot.take_taps();
        let text = &taps[0].view.as_ref().unwrap().text;
        assert!(
            text.contains("only in Downloads") && text.contains("1.10.0"),
            "{text}"
        );
        assert!(bot.take_downloads().is_empty());
        // Versions compare as numbers.
        assert!(crate::updates::version_at_least("1.10.0", "1.9.0"));
        assert!(!crate::updates::version_at_least("1.9.0", "1.10.0"));
    }

    #[test]
    fn a_big_file_or_no_ready_device_gets_its_reason_and_no_buttons() {
        let (mut bot, _) = bot_with_mac(true);
        let reply = bot
            .handle(&document(10, "film.mkv", CHAT_FILE_MAX + 1), NOW)
            .unwrap()
            .unwrap()
            .1;
        assert!(
            reply.contains("20 MB") && reply.contains("500 MB"),
            "{reply}"
        );
        assert!(!matches!(bot.take_keys(), Keys::Inline(r) if !r.is_empty()));

        let (mut bot, _) = bot_with_mac(false);
        let reply = bot
            .handle(&document(10, "a.txt", 10), NOW)
            .unwrap()
            .unwrap()
            .1;
        assert!(reply.contains("No device takes files now"), "{reply}");
    }

    #[test]
    fn an_agent_older_than_the_floor_takes_no_files() {
        let (mut bot, id) = bot_with("windows", true);
        assert_eq!(bot.file_gate(id), Ok(()));
        bot.state.registry.accept_hello(id, u64::MAX - 500, "1.3.9");
        assert!(bot.file_gate(id).unwrap_err().contains(crate::MIN_AGENT));
        bot.state
            .registry
            .accept_hello(id, u64::MAX, crate::MIN_AGENT);
        assert_eq!(bot.file_gate(id), Ok(()));
    }

    #[test]
    fn an_old_question_asks_for_the_file_again() {
        let (mut bot, id) = bot_with_mac(true);
        bot.handle(&document(10, "a.txt", 10), NOW).unwrap();
        bot.handle(&press(11, &format!("g:510:{id}")), NOW + ASK_TTL_MS + 1)
            .unwrap();
        assert!(
            bot.take_taps()[0]
                .view
                .as_ref()
                .unwrap()
                .text
                .contains("send the file again")
        );
        assert!(bot.take_downloads().is_empty());
    }

    #[test]
    fn sizes_read_as_kb_and_mb() {
        assert_eq!(size_text(1), "1 KB");
        assert_eq!(size_text(1536), "2 KB");
        assert_eq!(size_text(3 * 1024 * 1024 + 512 * 1024), "3.5 MB");
    }

    #[test]
    fn a_listing_gives_a_button_per_file_and_a_press_queues_the_copy() {
        let (mut bot, id) = bot_with_mac(true);
        // An agent older than the floor lists nothing.
        bot.state.registry.accept_hello(id, u64::MAX - 500, "1.3.9");
        assert!(bot.file_get_gate(id).is_err());
        bot.state
            .registry
            .accept_hello(id, u64::MAX, crate::MIN_AGENT);
        assert_eq!(bot.file_get_gate(id), Ok(()));
        let entry = |name: &str, size| FileEntry {
            name: name.into(),
            size,
            modified: NOW,
        };
        let files = vec![
            entry("a.txt", 10),
            entry("film.mp4", MAX_GET_BYTES + 1),
            entry("b.pdf", 2048),
        ];
        let listing = crate::folders::FileListing {
            folder: devicemesh_protocol::Folder::Downloads,
            page: 0,
            total: None,
            files,
            at_ms: NOW,
        };
        let (text, keys) = bot.file_menu(id, listing);
        assert!(text.contains("Not shown: 1 over 50 MB"), "{text}");
        assert_eq!(
            keys,
            Keys::Inline(vec![
                vec![("a.txt · 1 KB".into(), format!("h:0:{id}"))],
                vec![("b.pdf · 2 KB".into(), format!("h:2:{id}"))],
            ])
        );
        assert_eq!(
            Tap::parse(&format!("h:2:{id}")),
            Some(Tap::FileFrom(2, Folder::Downloads, 0, id))
        );

        bot.handle(&press(20, &format!("h:2:{id}")), NOW + 5)
            .unwrap();
        let dials = bot.take_dials();
        assert_eq!(dials.len(), 1);
        assert_eq!(dials[0].op, Op::FileGet(FileName::new("b.pdf").unwrap()));
        // An old list asks for a new one.
        bot.handle(&press(21, &format!("h:0:{id}")), NOW + ASK_TTL_MS + 1)
            .unwrap();
        assert!(bot.take_dials().is_empty());
    }

    /// A file from one device in the chat gets a button for each other device that takes files;
    /// a press sends it on, and the file stays for another device.
    #[test]
    fn a_device_file_in_the_chat_goes_on_to_another_device() {
        let (mut bot, mac) = bot_with_mac(true);
        // An agent older than the floor takes no files.
        let lin = add_device(&mut bot, "linux", true, 30);
        let old = add_device(&mut bot, "windows", true, 40);
        bot.state
            .registry
            .accept_hello(old, u64::MAX - 500, "1.3.9");
        let doc = |size| crate::telegram::Document {
            file_id: "FD".into(),
            file_name: Some("photo.jpg".into()),
            file_size: Some(size),
        };
        // Over 20 MB: the bot cannot get it back from Telegram.
        assert!(
            bot.offer_sent_file(900, mac, &doc(CHAT_FILE_MAX + 1), NOW)
                .is_none()
        );
        let Some(Keys::Inline(rows)) = bot.offer_sent_file(900, mac, &doc(4000), NOW) else {
            panic!("no buttons");
        };
        // Not the device it came from, not a device that takes no files.
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0][0].1, format!("j:900:{lin}"));
        assert!(rows[0][0].0.contains(&bot.name(lin)), "{:?}", rows[0][0].0);
        assert_eq!(Tap::parse(&rows[0][0].1), Some(Tap::FileOn(900, lin, None)));
        assert!(
            !rows
                .iter()
                .flatten()
                .any(|(_, d)| d.contains(&old.to_string()))
        );

        // A press: a note, no edit of the file's message, and the download for Linux.
        bot.handle(&press(50, &format!("j:900:{lin}")), NOW + 5)
            .unwrap();
        let taps = bot.take_taps();
        assert!(
            taps[0].view.is_none(),
            "the file keeps its caption and buttons"
        );
        assert!(taps[0].notice.as_deref().unwrap().contains("photo.jpg"));
        let want = ChatDownload {
            user: OWNER,
            device: lin,
            file_id: "FD".into(),
            name: "photo.jpg".into(),
            size: 4000,
            folder: Folder::Downloads,
        };
        assert_eq!(bot.take_downloads(), vec![want.clone()]);
        // The file stays: a second press sends it again.
        bot.handle(&press(51, &format!("j:900:{lin}")), NOW + 6)
            .unwrap();
        bot.take_taps();
        assert_eq!(bot.take_downloads(), vec![want]);
        // After 30 minutes it is gone.
        bot.handle(&press(52, &format!("j:900:{lin}")), NOW + ASK_TTL_MS + 1)
            .unwrap();
        let taps = bot.take_taps();
        assert!(taps[0].notice.as_deref().unwrap().contains("30"));
        assert!(bot.take_downloads().is_empty());
    }

    #[test]
    fn a_file_sent_on_to_a_device_from_1_10_asks_for_the_folder_in_a_new_message() {
        let (mut bot, mac) = bot_with_mac(true);
        let lin = add_device(&mut bot, "linux", true, 20);
        bot.state
            .registry
            .accept_hello(lin, u64::MAX - 500, crate::FEATURES_1_10_AGENT);
        let doc = crate::telegram::Document {
            file_id: "FD".into(),
            file_name: Some("photo.jpg".into()),
            file_size: Some(4000),
        };
        bot.offer_sent_file(900, mac, &doc, NOW).unwrap();
        let reply = bot
            .handle(&press(50, &format!("j:900:{lin}")), NOW + 5)
            .unwrap()
            .unwrap()
            .1;
        assert!(reply.contains("Which folder on"), "{reply}");
        let Keys::Inline(rows) = bot.take_keys() else {
            panic!("no folder buttons");
        };
        assert_eq!(rows[1][1].1, format!("j:900.3:{lin}"));
        let taps = bot.take_taps();
        assert!(taps[0].view.is_none(), "the file keeps its buttons");
        assert!(bot.take_downloads().is_empty());
        bot.handle(&press(51, &format!("j:900.3:{lin}")), NOW + 6)
            .unwrap();
        let notice = bot.take_taps().remove(0).notice.unwrap();
        assert!(notice.contains("Pictures"), "{notice}");
        assert_eq!(bot.take_downloads()[0].folder, Folder::Pictures);
        // It stays for another device or folder.
        bot.handle(&press(52, &format!("j:900.0:{lin}")), NOW + 7)
            .unwrap();
        bot.take_taps();
        assert_eq!(bot.take_downloads()[0].folder, Folder::Downloads);
    }

    #[test]
    fn a_device_file_with_no_other_device_gets_no_buttons() {
        let (mut bot, mac) = bot_with_mac(true);
        let doc = crate::telegram::Document {
            file_id: "FD".into(),
            file_name: Some("a.txt".into()),
            file_size: Some(10),
        };
        assert!(bot.offer_sent_file(901, mac, &doc, NOW).is_none());
    }
}
