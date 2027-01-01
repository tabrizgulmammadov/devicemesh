//! Folders other than Downloads, and pages of a listing: `/files NAME [FOLDER] [PAGE]`, the
//! folder and page buttons above and below a listing in the chat, and the Mini App's folder
//! picker. The bot names one folder of a fixed set ([`Folder`]), never a path; the device's
//! desktop helper finds the real folder. Agents from [`crate::FEATURES_1_9_AGENT`] list a page
//! of any of the four folders (`file_list_in`); an older agent lists only the newest files of
//! Downloads (`file_list`), and the bot says that the device needs an update for the rest.
//!
//! A file that the owner sends goes to Downloads, or to another folder of the same set on an
//! agent from [`crate::FEATURES_1_10_AGENT`]: the chat asks for the folder after the device, and
//! the Mini App has a folder picker beside Send from phone and To device ([`Bot::put_folder_gate`]).

use crate::{Bot, BotError, Keys};
use devicemesh_protocol::{
    DeviceId, FileEntry, FileName, FilePage, Folder, FolderPage, MAX_LISTING, MAX_PAGE, Op,
};

/// The last listing of one device, for its buttons. In memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileListing {
    pub folder: Folder,
    /// From 0.
    pub page: u16,
    /// Files in the folder on every page; None from an agent before 1.9.0, which lists only the
    /// newest [`MAX_LISTING`].
    pub total: Option<u32>,
    pub files: Vec<FileEntry>,
    pub at_ms: u64,
}

impl FileListing {
    /// Pages, at least one.
    pub fn pages(&self) -> u16 {
        self.page_info().map_or(1, |p| p.pages())
    }

    pub fn has_next(&self) -> bool {
        self.page_info().is_some_and(|p| p.has_next())
    }

    fn page_info(&self) -> Option<FilePage> {
        Some(FilePage {
            folder: self.folder,
            page: self.page,
            total: self.total?,
            files: Vec::new(),
        })
    }
}

/// The folder's name for people, in the chat's language. Azerbaijani and Russian keep the
/// English name in brackets, as the folder is called on many devices.
pub(crate) fn folder_name(l: crate::i18n::Lang, f: Folder) -> &'static str {
    use crate::i18n::Lang;
    match (l, f) {
        (Lang::En, _) => f.title(),
        (Lang::Az, Folder::Downloads) => "Downloads",
        (Lang::Az, Folder::Desktop) => "Masaüstü (Desktop)",
        (Lang::Az, Folder::Documents) => "Sənədlər (Documents)",
        (Lang::Az, Folder::Pictures) => "Şəkillər (Pictures)",
        (Lang::Ru, Folder::Downloads) => "Загрузки (Downloads)",
        (Lang::Ru, Folder::Desktop) => "Рабочий стол (Desktop)",
        (Lang::Ru, Folder::Documents) => "Документы (Documents)",
        (Lang::Ru, Folder::Pictures) => "Изображения (Pictures)",
    }
}

/// The short name on a folder button.
fn folder_button(l: crate::i18n::Lang, f: Folder) -> &'static str {
    use crate::i18n::Lang;
    match (l, f) {
        (Lang::En, _) | (Lang::Az, Folder::Downloads) => f.title(),
        (Lang::Az, Folder::Desktop) => "Masaüstü",
        (Lang::Az, Folder::Documents) => "Sənədlər",
        (Lang::Az, Folder::Pictures) => "Şəkillər",
        (Lang::Ru, Folder::Downloads) => "Загрузки",
        (Lang::Ru, Folder::Desktop) => "Рабочий стол",
        (Lang::Ru, Folder::Documents) => "Документы",
        (Lang::Ru, Folder::Pictures) => "Изображения",
    }
}

/// `NAME [FOLDER] [PAGE]` of `/files`: the device name and what to list. The page is counted
/// from 1 by people and from 0 on the wire. A last word is a folder or a page only when a name is
/// left before it, so a device named "Desktop" still works.
pub(crate) fn files_arg(arg: &str) -> Result<(&str, FolderPage), ()> {
    let mut name = arg.trim();
    let mut page = 0u16;
    let mut folder = Folder::Downloads;
    if let Some((rest, last)) = name.rsplit_once(char::is_whitespace)
        && !rest.trim().is_empty()
        && last.chars().all(|c| c.is_ascii_digit())
    {
        let n: u16 = last.parse().map_err(|_| ())?;
        if n == 0 || n > MAX_PAGE + 1 {
            return Err(());
        }
        page = n - 1;
        name = rest.trim_end();
    }
    if let Some((rest, last)) = name.rsplit_once(char::is_whitespace)
        && !rest.trim().is_empty()
        && let Some(f) = Folder::parse(last)
    {
        folder = f;
        name = rest.trim_end();
    }
    let at = FolderPage::new(folder, page).map_err(|_| ())?;
    Ok((name, at))
}

/// The op that gets `name` from `folder`: `file_get` for Downloads, which every agent knows.
pub(crate) fn get_op(folder: Folder, name: FileName) -> Op {
    if folder.is_downloads() {
        Op::FileGet(name)
    } else {
        Op::FileGetIn(devicemesh_protocol::FolderFile { folder, name })
    }
}

impl Bot {
    /// The chat text of a finished listing dial, with its buttons kept for the reply. None: the
    /// dial is not a listing, or it did not complete.
    pub(crate) fn listing_text(
        &mut self,
        dial: &crate::Dial,
        result: &Result<devicemesh_protocol::OpResult, String>,
        now_ms: u64,
    ) -> Option<String> {
        let Ok(r) = result else {
            return None;
        };
        let devicemesh_protocol::OpState::Completed { output: Some(json) } = &r.state else {
            return None;
        };
        let id = dial.target.device_id;
        let listing = match dial.op {
            Op::FileList => FileListing {
                folder: Folder::Downloads,
                page: 0,
                total: None,
                files: serde_json::from_str(json).unwrap_or_default(),
                at_ms: now_ms,
            },
            Op::FileListIn(asked) => match Self::folder_page(asked, json) {
                Some(p) => FileListing {
                    folder: p.folder,
                    page: p.page,
                    total: Some(p.total),
                    files: p.files,
                    at_ms: now_ms,
                },
                None => {
                    let device = self.name(id);
                    return Some(t!(
                        self.lang(),
                        "{device} sent a list that the bot cannot read. Try again.",
                        "{device} cihazı botun oxuya bilmədiyi siyahı göndərdi. Yenidən cəhd edin.",
                        "{device} прислал список, который бот не может прочитать. Попробуйте ещё раз.",
                    ));
                }
            },
            _ => return None,
        };
        let (text, keys) = self.file_menu(id, listing);
        self.result_keys.push((dial.command_id, keys));
        Some(text)
    }

    /// Does this device's agent list other folders and pages (1.9.0)?
    pub(crate) fn folders_ok(&self, id: DeviceId) -> bool {
        let version = self
            .state
            .registry
            .get(id)
            .and_then(|d| d.agent_version.as_ref())
            .map(|f| f.value.as_str())
            .unwrap_or_default();
        crate::updates::version_at_least(version, crate::FEATURES_1_9_AGENT)
    }

    /// Does this device's agent save a file that the owner sends in another folder (1.10.0)?
    pub(crate) fn put_folders_ok(&self, id: DeviceId) -> bool {
        self.agent_at_least(id, crate::FEATURES_1_10_AGENT)
    }

    /// Why a file cannot go to `folder` on this device, or Ok: Downloads always, another folder
    /// only on an agent from 1.10.0 and once the bot polled Telegram. The agent checks again
    /// (`extra_folders`).
    pub(crate) fn put_folder_gate(&self, id: DeviceId, folder: Folder) -> Result<(), String> {
        if folder.is_downloads() {
            return Ok(());
        }
        // A `file_put` with a folder is a journal line that a bot before 1.10.0 cannot read.
        if self.rollback_possible() {
            return Err(self.just_started());
        }
        if self.put_folders_ok(id) {
            return Ok(());
        }
        let l = self.lang();
        let device = self.name(id);
        let place = folder_name(l, folder);
        let first = crate::FEATURES_1_10_AGENT;
        Err(t!(
            l,
            "{device} saves files only in Downloads. For {place} it needs DeviceMesh {first} or newer: tap its update button, or send /update {device} X.Y.Z.",
            "{device} cihazı faylları yalnız Downloads qovluğunda saxlayır. {place} qovluğu üçün \
                cihazda DeviceMesh {first} və ya daha yeni versiya olmalıdır. Onun yeniləmə \
                düyməsinə basın və ya /update {device} X.Y.Z göndərin.",
            "{device} сохраняет файлы только в «Загрузках». Для папки «{place}» нужен DeviceMesh {first} или новее: нажмите кнопку обновления устройства или отправьте /update {device} X.Y.Z.",
        ))
    }

    /// The folder question after the owner picked a device for a file: one button per folder,
    /// Downloads first. `tap` makes a button's data from the folder.
    pub(crate) fn put_folder_keys(&self, tap: impl Fn(Folder) -> crate::menu::Tap) -> Keys {
        let l = self.lang();
        let buttons: Vec<(String, String)> = Folder::ALL
            .into_iter()
            .map(|f| (folder_button(l, f).to_owned(), tap(f).data()))
            .collect();
        let (a, b) = buttons.split_at(2);
        Keys::Inline(vec![a.to_vec(), b.to_vec()])
    }

    /// Why this listing cannot be asked of this device now, or Ok.
    fn folder_gate(&self, id: DeviceId, at: FolderPage) -> Result<(), String> {
        self.file_get_gate(id)?;
        if (at.folder.is_downloads() && at.page == 0) || self.folders_ok(id) {
            return Ok(());
        }
        let l = self.lang();
        let device = self.name(id);
        let first = crate::FEATURES_1_9_AGENT;
        Err(t!(
            l,
            "{device} lists only the newest files in Downloads. For Desktop, Documents, Pictures and more pages it needs DeviceMesh {first} or newer: tap its update button, or send /update {device} X.Y.Z.",
            "{device} cihazı yalnız Downloads qovluğundakı ən yeni faylları göstərir. Masaüstü, \
                Sənədlər, Şəkillər qovluqları və digər səhifələr üçün cihazda DeviceMesh {first} \
                və ya daha yeni versiya olmalıdır. Onun yeniləmə düyməsinə basın və ya \
                /update {device} X.Y.Z göndərin.",
            "{device} показывает только новые файлы в «Загрузках». Для рабочего стола, документов, изображений и других страниц нужен DeviceMesh {first} или новее: нажмите кнопку обновления устройства или отправьте /update {device} X.Y.Z.",
        ))
    }

    /// Ask the device for one page of one folder; the list comes in the chat with its buttons.
    /// None: it went out. Some: why not.
    pub(crate) fn list_files(
        &mut self,
        update_id: i64,
        chat_id: i64,
        id: DeviceId,
        at: FolderPage,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        if let Err(why) = self.folder_gate(id, at) {
            return Ok(Some(why));
        }
        // An older agent cannot parse `file_list_in`: it closes the connection.
        let op = if self.folders_ok(id) {
            Op::FileListIn(at)
        } else {
            Op::FileList
        };
        self.queue_dial(update_id, chat_id, op, id, now_ms, false)?;
        Ok(None)
    }

    /// `/files NAME [FOLDER] [PAGE]`.
    pub(crate) fn files_command(
        &mut self,
        update_id: i64,
        chat_id: i64,
        arg: &str,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        let l = self.lang();
        let usage = || {
            ts!(
                l,
                "Send /files NAME, or /files NAME FOLDER PAGE: FOLDER is Downloads, Desktop, Documents or Pictures, PAGE is 1 to 100. The files come here, newest first, 40 a page.",
                "/files AD və ya /files AD QOVLUQ SƏHİFƏ göndərin. QOVLUQ: Downloads, Desktop \
                    (Masaüstü), Documents (Sənədlər) və ya Pictures (Şəkillər). SƏHİFƏ: 1-dən \
                    100-ə qədər. Fayllar bura gələcək: ən yenisi yuxarıda, hər səhifədə 40 fayl.",
                "Отправьте /files ИМЯ или /files ИМЯ ПАПКА СТРАНИЦА: ПАПКА — Downloads, Desktop, Documents или Pictures, СТРАНИЦА — от 1 до 100. Файлы придут сюда, новые сверху, по 40 на странице.",
            )
            .to_owned()
        };
        let Ok((name, at)) = files_arg(arg) else {
            return Ok(Some(usage()));
        };
        if name.is_empty() {
            return Ok(Some(usage()));
        }
        match self.resolve("/files", name) {
            Ok(id) => self.list_files(update_id, chat_id, id, at, now_ms),
            Err(text) => Ok(Some(text)),
        }
    }

    /// The listing in a `file_list_in` result, checked: the folder and page that the bot asked
    /// for, at most [`MAX_LISTING`] files, each with a name that a get can carry back.
    pub(crate) fn folder_page(asked: FolderPage, json: &str) -> Option<FilePage> {
        let mut page: FilePage = serde_json::from_str(json).ok()?;
        if page.folder != asked.folder || page.page != asked.page {
            return None;
        }
        page.files.truncate(MAX_LISTING);
        page.files.retain(|f| FileName::new(&f.name).is_ok());
        Some(page)
    }

    /// The folder buttons above a listing (an agent from 1.9.0 only) and Back and Next below
    /// it, around `rows`.
    pub(crate) fn listing_keys(
        &self,
        id: DeviceId,
        listing: &FileListing,
        rows: Vec<Vec<(String, String)>>,
    ) -> Keys {
        use crate::menu::Tap;
        let l = self.lang();
        let mut all = Vec::new();
        if self.folders_ok(id) {
            let folders: Vec<(String, String)> = Folder::ALL
                .into_iter()
                .map(|f| {
                    let name = folder_button(l, f);
                    let label = if f == listing.folder {
                        format!("• {name}")
                    } else {
                        name.to_owned()
                    };
                    (label, Tap::Folder(f, 0, id).data())
                })
                .collect();
            let (a, b) = folders.split_at(2);
            all.push(a.to_vec());
            all.push(b.to_vec());
        }
        all.extend(rows);
        let mut nav = Vec::new();
        if listing.page > 0 {
            let back = ts!(l, "‹ Back", "‹ Geri", "‹ Назад");
            nav.push((
                back.to_owned(),
                Tap::Folder(listing.folder, listing.page - 1, id).data(),
            ));
        }
        if listing.has_next() {
            let next = ts!(l, "Next ›", "İrəli ›", "Далее ›");
            nav.push((
                next.to_owned(),
                Tap::Folder(listing.folder, listing.page + 1, id).data(),
            ));
        }
        if !nav.is_empty() {
            all.push(nav);
        }
        Keys::Inline(all)
    }

    /// A folder or page button under a listing: ask the device for that page.
    pub(crate) fn folder_tap(
        &mut self,
        update_id: i64,
        chat_id: i64,
        folder: Folder,
        page: u16,
        id: DeviceId,
        now_ms: u64,
    ) -> Result<String, BotError> {
        let l = self.lang();
        let Ok(at) = FolderPage::new(folder, page) else {
            return Ok(ts!(
                l,
                "No such page.",
                "Belə səhifə yoxdur.",
                "Нет такой страницы."
            )
            .into());
        };
        if let Some(why) = self.list_files(update_id, chat_id, id, at, now_ms)? {
            return Ok(why);
        }
        let (device, name, n) = (self.name(id), folder_name(l, folder), page + 1);
        Ok(t!(
            l,
            "Listing {name} on {device}, page {n}…",
            "{device} cihazında {name} qovluğu açılır (səhifə {n})…",
            "{device}: открывается {name}, страница {n}…",
        ))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::chatfile::tests::{NOW, bot_with, press, text};
    use crate::menu::Tap;
    use devicemesh_protocol::{OpResult, OpState};

    fn at(f: Folder, page: u16) -> FolderPage {
        FolderPage::new(f, page).unwrap()
    }

    #[test]
    fn files_arg_reads_a_folder_and_a_page_from_the_end() {
        assert_eq!(files_arg("PC"), Ok(("PC", FolderPage::default())));
        assert_eq!(
            files_arg("PC Documents"),
            Ok(("PC", at(Folder::Documents, 0)))
        );
        assert_eq!(
            files_arg("Home PC pictures 3"),
            Ok(("Home PC", at(Folder::Pictures, 2)))
        );
        assert_eq!(files_arg("PC 2"), Ok(("PC", at(Folder::Downloads, 1))));
        assert_eq!(files_arg("PC 100"), Ok(("PC", at(Folder::Downloads, 99))));
        // A device named after a folder or a number is still a name.
        assert_eq!(files_arg("Desktop"), Ok(("Desktop", FolderPage::default())));
        assert_eq!(files_arg("42"), Ok(("42", FolderPage::default())));
        assert_eq!(
            files_arg("Desktop Desktop"),
            Ok(("Desktop", at(Folder::Desktop, 0)))
        );
        // Paths and other folders are part of the name, which then matches no device.
        assert_eq!(files_arg("PC ../etc").unwrap().1, FolderPage::default());
        assert_eq!(files_arg("PC Music").unwrap().0, "PC Music");
        for bad in ["PC 0", "PC 101", "PC Documents 99999"] {
            assert_eq!(files_arg(bad), Err(()), "{bad}");
        }
    }

    fn set_version(bot: &mut Bot, id: DeviceId, v: &str) {
        bot.state.registry.accept_hello(id, u64::MAX - 500, v);
    }

    #[test]
    fn an_older_agent_lists_downloads_and_is_told_to_update_for_more() {
        let (mut bot, _) = bot_with("macos", true);
        let reply = bot.handle(&text(10, "/files Mac"), NOW).unwrap();
        assert!(reply.is_none(), "{reply:?}");
        assert_eq!(bot.take_dials()[0].op, Op::FileList);
        for (i, cmd) in [
            "/files Mac Documents",
            "/files Mac 2",
            "/files Mac Pictures 1",
        ]
        .into_iter()
        .enumerate()
        {
            let update = text(11 + i64::try_from(i).unwrap(), cmd);
            let (_, reply) = bot.handle(&update, NOW).unwrap().unwrap();
            assert!(
                reply.contains("1.9.0") && reply.contains("/update Mac"),
                "{reply}"
            );
            assert!(bot.take_dials().is_empty(), "{cmd}");
        }
        let (_, reply) = bot.handle(&text(20, "/files"), NOW).unwrap().unwrap();
        assert!(reply.contains("/files NAME"), "{reply}");
        let (_, reply) = bot.handle(&text(21, "/files Mac 0"), NOW).unwrap().unwrap();
        assert!(reply.contains("1 to 100"), "{reply}");
    }

    #[test]
    fn a_new_agent_gets_a_folder_and_a_page() {
        let (mut bot, id) = bot_with("macos", true);
        set_version(&mut bot, id, "1.9.0");
        assert!(bot.handle(&text(10, "/files Mac"), NOW).unwrap().is_none());
        assert_eq!(
            bot.take_dials()[0].op,
            Op::FileListIn(FolderPage::default())
        );
        assert!(
            bot.handle(&text(11, "/files Mac documents 3"), NOW)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            bot.take_dials()[0].op,
            Op::FileListIn(at(Folder::Documents, 2))
        );
    }

    fn entries(n: usize) -> Vec<FileEntry> {
        (0..n)
            .map(|i| FileEntry {
                name: format!("f{i}.txt"),
                size: 10,
                modified: 1,
            })
            .collect()
    }

    /// The result of a `file_list_in` dial for page `page` of `folder`: the chat text and keys.
    fn listed(
        bot: &mut Bot,
        id: DeviceId,
        folder: Folder,
        page: u16,
        total: u32,
    ) -> (String, Keys) {
        let asked = at(folder, page);
        bot.list_files(1, 111, id, asked, NOW).unwrap();
        let dial = bot.take_dials().remove(0);
        assert_eq!(dial.op, Op::FileListIn(asked));
        let files = entries(
            usize::try_from(total)
                .unwrap()
                .saturating_sub(usize::from(page) * 40)
                .min(40),
        );
        let out = FilePage {
            folder,
            page,
            total,
            files,
        };
        let r = OpResult {
            command_id: dial.command_id,
            device_id: id,
            op: dial.op,
            seq: 1,
            state: OpState::Completed {
                output: Some(serde_json::to_string(&out).unwrap()),
            },
            at: NOW,
            run_id: None,
            output_cut: None,
        };
        let text = bot.listing_text(&dial, &Ok(r), NOW).unwrap();
        let keys = bot.take_result_keys(dial.command_id).unwrap();
        (text, keys)
    }

    fn datas(keys: &Keys) -> Vec<String> {
        let Keys::Inline(rows) = keys else {
            panic!("{keys:?}");
        };
        rows.iter().flatten().map(|(_, d)| d.clone()).collect()
    }

    #[test]
    fn a_listing_has_folder_buttons_and_back_and_next() {
        let (mut bot, id) = bot_with("macos", true);
        set_version(&mut bot, id, "1.9.0");
        let (text, keys) = listed(&mut bot, id, Folder::Documents, 1, 85);
        assert!(
            text.contains("Documents") && text.contains("Page 2 of 3"),
            "{text}"
        );
        let d = datas(&keys);
        for f in Folder::ALL {
            assert!(d.contains(&Tap::Folder(f, 0, id).data()), "{f:?}");
        }
        assert!(d.contains(&Tap::Folder(Folder::Documents, 0, id).data()));
        assert!(d.contains(&Tap::Folder(Folder::Documents, 2, id).data()));
        assert!(d.contains(&Tap::FileFrom(0, Folder::Documents, 1, id).data()));
        // The last page has Back only.
        let (_, keys) = listed(&mut bot, id, Folder::Documents, 2, 85);
        let d = datas(&keys);
        assert!(d.contains(&Tap::Folder(Folder::Documents, 1, id).data()));
        assert!(!d.contains(&Tap::Folder(Folder::Documents, 3, id).data()));
        // One page: neither.
        let (text, keys) = listed(&mut bot, id, Folder::Pictures, 0, 3);
        assert!(!text.contains("Page"), "{text}");
        assert_eq!(datas(&keys).len(), 4 + 3);
        // An empty folder still has the folder buttons.
        let (text, keys) = listed(&mut bot, id, Folder::Desktop, 0, 0);
        assert!(text.contains("Desktop folder has no files"), "{text}");
        assert_eq!(datas(&keys).len(), 4);
    }

    #[test]
    fn a_file_button_gets_the_file_from_its_own_folder_or_says_the_list_is_old() {
        let (mut bot, id) = bot_with("macos", true);
        set_version(&mut bot, id, "1.9.0");
        listed(&mut bot, id, Folder::Pictures, 1, 50);
        let tap = Tap::FileFrom(2, Folder::Pictures, 1, id).data();
        bot.handle(&press(20, &tap), NOW).unwrap();
        let dials = bot.take_dials();
        assert_eq!(
            dials[0].op,
            Op::FileGetIn(devicemesh_protocol::FolderFile {
                folder: Folder::Pictures,
                name: FileName::new("f2.txt").unwrap(),
            })
        );
        // A button of an older list of another folder gets nothing.
        let old = Tap::FileFrom(2, Folder::Downloads, 0, id).data();
        bot.handle(&press(21, &old), NOW).unwrap();
        assert!(bot.take_dials().is_empty());
        let notice = bot.take_taps().pop().unwrap().notice.unwrap();
        assert!(notice.contains("This list is old"), "{notice}");
        // A folder button asks for that folder.
        bot.handle(&press(22, &Tap::Folder(Folder::Desktop, 0, id).data()), NOW)
            .unwrap();
        assert_eq!(
            bot.take_dials()[0].op,
            Op::FileListIn(at(Folder::Desktop, 0))
        );
        let notice = bot.take_taps().pop().unwrap().notice.unwrap();
        assert!(
            notice.contains("Desktop") && notice.contains("page 1"),
            "{notice}"
        );
    }

    #[test]
    fn a_listing_for_another_folder_or_page_than_asked_is_dropped() {
        let asked = at(Folder::Documents, 1);
        let page = |f: Folder, p: u16| {
            serde_json::to_string(&FilePage {
                folder: f,
                page: p,
                total: 41,
                files: entries(1),
            })
            .unwrap()
        };
        assert!(Bot::folder_page(asked, &page(Folder::Documents, 1)).is_some());
        assert!(Bot::folder_page(asked, &page(Folder::Desktop, 1)).is_none());
        assert!(Bot::folder_page(asked, &page(Folder::Documents, 0)).is_none());
        let mut many = FilePage {
            folder: Folder::Documents,
            page: 1,
            total: 900,
            files: entries(60),
        };
        many.files[0].name = "../x".into();
        let got = Bot::folder_page(asked, &serde_json::to_string(&many).unwrap()).unwrap();
        assert_eq!(got.files.len(), 39, "cut to 40, the bad name dropped");
    }

    #[test]
    fn the_page_asks_for_a_folder_and_a_page_and_sees_where_the_list_is() {
        use crate::app::AppAction;
        let (mut bot, id) = bot_with("macos", true);
        let p = |j: String| AppAction::parse(&j);
        assert_eq!(
            p(format!(r#"{{"v":2,"op":"filelist","dev":"{id}"}}"#)),
            Some(AppAction::FileList(id, FolderPage::default()))
        );
        assert_eq!(
            p(format!(
                r#"{{"v":2,"op":"filelist","dev":"{id}","folder":"pictures","page":3}}"#
            )),
            Some(AppAction::FileList(id, at(Folder::Pictures, 3)))
        );
        for bad in [
            format!(r#"{{"v":2,"op":"filelist","dev":"{id}","folder":"Pictures"}}"#),
            format!(r#"{{"v":2,"op":"filelist","dev":"{id}","folder":"../.."}}"#),
            format!(r#"{{"v":2,"op":"filelist","dev":"{id}","page":100}}"#),
            format!(r#"{{"v":2,"op":"fileget","dev":"{id}","n":0,"folder":"desktop"}}"#),
            format!(r#"{{"v":2,"op":"status","dev":"{id}","page":1}}"#),
        ] {
            assert_eq!(p(bad.clone()), None, "{bad}");
        }
        // The snapshot: the picker for an agent from 1.9.0 in live mode, and the listing's place.
        bot.live_page = Some("https://example.org/app".into());
        let dev = |bot: &Bot| bot.app_snapshot(NOW + 1)["d"][0].clone();
        assert!(dev(&bot).get("fx").is_none(), "older agent: no picker");
        set_version(&mut bot, id, "1.9.0");
        assert_eq!(dev(&bot)["fx"], 1);
        assert!(dev(&bot).get("fw").is_none());
        listed(&mut bot, id, Folder::Documents, 1, 85);
        let d = dev(&bot);
        assert_eq!(
            d["fw"],
            serde_json::json!({ "f": "documents", "p": 1, "n": 3 })
        );
        assert_eq!(d["fl"].as_array().unwrap().len(), 40);
    }

    #[test]
    fn the_page_sends_a_file_to_another_folder_only_on_an_agent_from_1_10() {
        use crate::app::Live;
        use std::sync::Arc;
        let (mut bot, id) = bot_with("macos", true);
        bot.live_page = Some("https://example.org/app".into());
        let dir = std::env::temp_dir().join(format!(
            "dm-folders-{}",
            devicemesh_protocol::Uuid::new_v4().simple()
        ));
        let slots = Arc::new(crate::upload::Slots::default());
        let owner = bot.owner_user.unwrap();
        let send = |bot: &mut Bot, folder: Folder| {
            let (upload, _) =
                crate::upload::Upload::create(&dir, slots.take(owner).unwrap()).unwrap();
            let offer =
                devicemesh_protocol::FileOffer::new(FileName::new("a.pdf").unwrap(), 3, [0; 32])
                    .unwrap()
                    .in_folder(folder);
            let call = crate::live::FileCall {
                device: id,
                offer,
                upload,
            };
            bot.live_file(owner, call, NOW).unwrap()
        };
        let dev = |bot: &Bot| bot.app_snapshot(NOW)["d"][0].clone();
        // An agent before 1.10.0: no folder picker, and a folder other than Downloads is refused.
        set_version(&mut bot, id, "1.9.0");
        assert!(dev(&bot).get("fp").is_none());
        let Live::Denied(409, why) = send(&mut bot, Folder::Desktop) else {
            panic!("not refused");
        };
        assert!(
            why.contains("1.10.0") && why.contains("/update Mac"),
            "{why}"
        );
        assert!(bot.take_dials().is_empty());
        let Live::Done { text, .. } = send(&mut bot, Folder::Downloads) else {
            panic!("refused");
        };
        assert!(text.unwrap().contains("Downloads folder of Mac"));
        assert_eq!(
            bot.take_dials()[0].op,
            Op::FilePut(
                devicemesh_protocol::FileOffer::new(FileName::new("a.pdf").unwrap(), 3, [0; 32])
                    .unwrap()
            )
        );
        // From 1.10.0: the picker, and the offer names the folder.
        bot.state
            .registry
            .accept_hello(id, u64::MAX - 400, crate::FEATURES_1_10_AGENT);
        assert_eq!(dev(&bot)["fp"], 1);
        // Before the bot's first good poll a rollback to 1.9.0 is still possible, and it could
        // not read a `file_put` with a folder in its journal: the folder waits, Downloads not.
        bot.hold_settings();
        let Live::Denied(409, why) = send(&mut bot, Folder::Pictures) else {
            panic!("not refused");
        };
        assert!(why.contains("just started"), "{why}");
        assert!(bot.take_dials().is_empty());
        assert!(matches!(
            send(&mut bot, Folder::Downloads),
            Live::Done { .. }
        ));
        bot.take_dials();
        bot.release_settings().unwrap();
        let Live::Done { text, .. } = send(&mut bot, Folder::Pictures) else {
            panic!("refused");
        };
        assert!(text.unwrap().contains("Pictures folder of Mac"));
        let Op::FilePut(offer) = bot.take_dials()[0].op else {
            panic!();
        };
        assert_eq!(offer.folder, Folder::Pictures);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
