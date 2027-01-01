//! `devicemesh-bot`: the owner's Telegram bot and controller.

// First, so its t! and ts! macros reach every module below.
#[macro_use]
pub mod i18n;
pub mod action;
mod agent_text;
mod app;
pub mod ask;
pub mod backup;
pub mod bigfile;
pub mod chatfile;
mod commands;
mod controller_key;
pub mod desktop;
pub mod dial;
pub mod events;
mod folders;
pub mod join;
mod journal;
pub mod live;
pub mod menu;
pub mod outbox;
mod pairing;
pub use pairing::{PairingGap, cannot_pair_here, pairing_gap_text};
pub mod health;
pub mod registry;
mod relay;
pub mod relay_access;
pub mod release;
mod rename;
mod results;
pub mod schedule;
pub mod screen;
pub mod selfupdate;
mod setup;
pub mod shot;
pub mod signup;
mod state;
pub mod telegram;
mod text;
mod updates;
pub mod upload;
mod wake;
mod watch;

pub use app::{AppAction, Live, WebEvent};
pub(crate) use journal::Record;
pub use setup::*;
pub use state::{STATE_SCHEMA_VERSION, State};
pub use watch::{WATCH_EVERY_MS, WATCH_MISSES};

use devicemesh_protocol::{
    CommandId, DeviceId, Op, OwnerId, SigningKey, VerifyingKey, key_from_text,
};
use devicemesh_store::Journal;
use i18n::Lang;
use journal::snapshot;
use registry::AuthState;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use text::alias;

/// The `/start` link works once and for this long (ADR 0004).
pub const START_TOKEN_TTL_MS: u64 = 10 * 60 * 1000;

/// The oldest agent that the bot serves since 1.8.0. Pairing needs it (no mail settings, 1.4.0),
/// and everything older agents lacked is in it: `set_relay` (0.1.8), video (0.1.15), the Mini App
/// QR (1.1.11), files (1.1.15, Windows 1.1.17), listings (1.1.17) and big files (1.1.18). An older
/// agent is told to update first. Newer features still check their own version.
pub const MIN_AGENT: &str = "1.4.0";

/// The first agent with the 1.9.0 features: `screenshot` ([`shot`]), `file_list_in` and
/// `file_get_in` (folders other than Downloads, pages of a listing), and the owner's ready actions
/// ([`action`]). An older one fails to parse those ops and closes the connection, so the bot does
/// not send them there and tells the owner to update the device first.
pub const FEATURES_1_9_AGENT: &str = "1.9.0";

/// The first agent with the 1.10.0 features: a file that the owner sends goes to another folder
/// than Downloads (`folder` on `file_put` and `file_grant`, see [`folders`]), a screenshot of a
/// picked screen (`screenshot_of`, see [`shot`]), and the `CPU:` and `Battery:` lines of the
/// status, which the health alerts read ([`health::LOAD_AGENT_VERSION`]). An older agent refuses
/// or skips what it does not know, so the bot sends those only here and tells the owner to update
/// the device first. Versions compare as numbers: 1.10.0 is after 1.9.0.
pub const FEATURES_1_10_AGENT: &str = "1.10.0";

/// The first agent with the 1.11.0 features: values for the parameters of a ready action
/// (`Command::values`), its description and `confirm` setting in the listing, and the whole
/// output of a run (`action_output`, see [`action`]). An older agent ignores values and would run
/// the entry as written, so the bot sends them only here and tells the owner to update first.
pub const FEATURES_1_11_AGENT: &str = "1.11.0";

/// Devices that one setup on someone else's bot may pair (the owner's own setup has no limit),
/// so a guest cannot fill the host or the relay's allow list.
pub const GUEST_MAX_DEVICES: usize = 20;

/// Viewer keys that one setup on someone else's bot may add, for the same reason.
pub const GUEST_MAX_VIEWERS: usize = 5;

/// How long a restart or shutdown question waits for the owner's confirm tap.
pub const CONFIRM_TTL_MS: u64 = 2 * 60 * 1000;

/// After an update, the bot reads the agent version this often (ADR 0024).
pub const UPDATE_CHECK_MS: u64 = 3 * 60 * 1000;

/// No `Hello` with the new version this long after the update: the bot says so (ADR 0024).
pub const UPDATE_WAIT_MS: u64 = 20 * 60 * 1000;

/// The help text. `live`: the chat menu button opens the page (ADR 0035); otherwise the keyboard
/// button under the message field does.
/// `join`: devices pair with a QR code (live mode with `api_url`); `/pair` shows how.
pub fn help(live: bool, join: bool, l: Lang) -> String {
    let open = open_app(live, l);
    let pair = if join {
        ts!(
            l,
            "/pair: how to pair a new device: run devicemesh-pair on it, scan the QR code with \
             your phone camera, type the 6-digit code that Telegram shows on the computer",
            "/pair: yeni cihaz necə qoşulur: cihazda devicemesh-pair işlədin, QR kodu telefonun \
             kamerası ilə skan edin, Telegram-ın göstərdiyi 6 rəqəmli kodu kompüterdə daxil edin",
            "/pair: как подключить новое устройство: запустите на нём devicemesh-pair, \
             отсканируйте QR-код камерой телефона, введите на компьютере 6-значный код, который покажет Telegram",
        )
    } else {
        ts!(
            l,
            "/pair: what this bot needs before devices can pair",
            "/pair: cihazları qoşmaq üçün bu bota nə lazımdır",
            "/pair: что нужно этому боту, чтобы подключать устройства",
        )
    };
    t!(
        l,
        "DeviceMesh bot. Everything is in the app: {open}. If the page is down, send /menu: every \
         action is a button there.\n\
         Text commands also work:\n\
         /menu: buttons for every device and action, in this chat\n\
         {pair}\n\
         /approve DEVICE-ID: approve a paired device after you compare the fingerprint\n\
         /devices: list the devices\n\
         /status NAME, /uptime NAME, /netdiag NAME, /publicip NAME: ask the device directly\n\
         /connect NAME: open a connection and show its path and round-trip time\n\
         /restart NAME, /shutdown NAME: the bot asks first, then you tap the confirm button\n\
         /wake NAME: another device of yours in the same network sends the Wake-on-LAN signal \
         that turns it on\n\
         /rotatekey NAME: give a device a new key; the bot asks first\n\
         /update NAME X.Y.Z: install a signed release on a device; the bot asks first\n\
         /updatebot: update this bot to the newest release now\n\
         /update group LABEL X.Y.Z: update every device in a group; the bot asks first\n\
         /rename NAME NEW NAME: show a device under your own name; /rename NAME goes back to the name the device reported\n\
         /group NAME LABEL: put a device in a group, such as Home; /group lists the groups\n\
         /delete NAME: delete a device from the bot, so it can pair again (also /revoke)\n\
         /viewer: list your remote desktop viewers; /viewer add CODE, /viewer revoke FINGERPRINT\n\
         /desktop NAME: view the screen in DeviceMesh Viewer; /desktop NAME control asks first, \
         /desktop NAME stop ends a session\n\
         /screenshot NAME [N|all]: one picture of the device's screen, here in the chat; it \
         asks the person at the device first, like a view session; with several screens it asks \
         which one, or send the number or all\n\
         /files NAME [FOLDER] [PAGE]: the files in Downloads, Desktop, Documents or Pictures, \
         newest first, 40 a page; tap one and it comes here\n\
         /action NAME: the ready actions in the device's own config.toml, as buttons; \
         /action NAME ACTION key=value runs one after you confirm; /action NAME --history shows \
         the last runs\n\
         /watch NAME on: tell me when a device stops answering; /watch NAME off stops it\n\
         /alert NAME: for a watched device, tell me when its disk is almost full, its memory \
         almost all in use, its CPU busy or its battery low; /alert NAME disk 15, /alert NAME \
         memory 85, /alert NAME cpu 85, /alert NAME battery 20, /alert NAME off\n\
         /schedule NAME daily 03:00 restart: send a command at a set time, once or every day \
         (restart, shutdown, update, status, uptime); /schedule group LABEL daily 03:00 restart \
         does it for a group; /schedule lists them, /schedule cancel ID removes one\n\
         /timezone +04:00: your time zone for schedules, as an offset from UTC\n\
         /lang: change the language\n\
         /help: show this text",
        "DeviceMesh botu. Hər şey tətbiqdədir: {open}. Səhifə açılmasa, /menu göndərin: orada hər \
         əməliyyat üçün düymə var.\nMətn əmrləri də işləyir:\n/menu: bu söhbətdə hər cihaz və \
         əməliyyat üçün düymələr\n{pair}\n/approve DEVICE-ID: barmaq izini müqayisə etdikdən sonra \
         qoşulmuş cihazı təsdiqləyir\n/devices: cihazların siyahısını göstərir\n/status AD, \
         /uptime AD, /netdiag AD, /publicip AD: məlumatı birbaşa cihazdan soruşur\n/connect AD: \
         bağlantı açır, onun yolunu və gediş-gəliş vaxtını göstərir\n/restart AD, /shutdown AD: \
         bot əvvəlcə soruşur, sonra siz təsdiq düyməsinə basırsınız\n/wake AD: eyni şəbəkədəki \
         başqa cihazınız onu yandıran Wake-on-LAN siqnalını göndərir\n/rotatekey AD: cihaza yeni \
         açar verir; bot əvvəlcə soruşur\n/update AD X.Y.Z: cihaza imzalı buraxılışı quraşdırır; \
         bot əvvəlcə soruşur\n/update group QRUP X.Y.Z: qrupdakı bütün cihazları yeniləyir; bot \
         əvvəlcə soruşur\n/rename AD YENİ AD: cihazı sizin verdiyiniz adla göstərir; /rename AD \
         cihazın bildirdiyi adı qaytarır\n/group AD QRUP: cihazı qrupa salır, məsələn Ev; /group \
         qrupları göstərir\n/updatebot: bu botu dərhal ən yeni buraxılışa yeniləyir\n/delete AD: \
         cihazı botdan silir ki, onu yenidən qoşmaq mümkün olsun (/revoke da işləyir)\n/viewer: \
         uzaq masaüstü üçün baxış proqramlarınız; /viewer add KOD, /viewer revoke \
         BARMAQ-İZİ\n/desktop AD: ekrana DeviceMesh Viewer-də baxmaq; /desktop AD control əvvəlcə \
         soruşur, /desktop AD stop sessiyanı bitirir\n/screenshot AD [N|all]: cihazın ekranının bir \
         şəklini bu söhbətə göndərir; baxış sessiyası kimi, əvvəlcə cihazın yanındakı şəxsdən \
         soruşur; bir neçə ekran varsa, hansını istədiyinizi soruşur, nömrəni və ya all sözünü \
         özünüz də yaza bilərsiniz\n/files AD [QOVLUQ] [SƏHİFƏ]: Downloads, Desktop (Masaüstü), Documents \
         (Sənədlər) və ya Pictures (Şəkillər) qovluğundakı faylları göstərir; ən yenisi yuxarıda, \
         hər səhifədə 40 fayl. Fayla toxunsanız, o bura gələcək\n/action AD: cihazın öz config.toml faylındakı hazır \
         əməliyyatları düymələrlə göstərir; /action AD ƏMƏLİYYAT key=dəyər siz təsdiqlədikdən \
         sonra birini icra edir; /action AD --history son icraları göstərir\n/watch AD on: cihaz cavab verməyəndə \
         xəbər verir; /watch AD off dayandırır\n/alert AD: izlənən cihazın diskində yer az \
         qalanda, yaddaşı demək olar ki, dolanda, prosessoru çox yüklənəndə və ya batareyasının \
         enerjisi azalanda xəbər verir; /alert AD disk 15, /alert AD memory 85, /alert AD cpu 85, \
         /alert AD battery 20, /alert AD off\n/schedule AD daily 03:00 restart: əmri təyin olunmuş \
         vaxtda, bir dəfə və ya hər gün göndərir (restart, shutdown, update, status, uptime); \
         /schedule group QRUP daily 03:00 restart bunu qrup üçün edir; /schedule planları \
         göstərir, /schedule cancel ID planı silir\n/timezone +04:00: planlar \
         üçün saat qurşağınız, UTC-yə görə fərq kimi\n/lang: dili dəyişir\n/help: bu mətni \
         göstərir",
        "Бот DeviceMesh. Всё есть в приложении: {open}. Если страница не открывается, отправьте \
         /menu: там каждое действие — кнопка.\n\
         Текстовые команды тоже работают:\n\
         /menu: кнопки для каждого устройства и действия, в этом чате\n\
         {pair}\n\
         /approve DEVICE-ID: одобрить подключённое устройство после сверки отпечатка\n\
         /devices: список устройств\n\
         /status ИМЯ, /uptime ИМЯ, /netdiag ИМЯ, /publicip ИМЯ: спросить устройство напрямую\n\
         /connect ИМЯ: открыть соединение и показать его путь и время отклика\n\
         /restart ИМЯ, /shutdown ИМЯ: бот сначала спрашивает, затем вы нажимаете кнопку подтверждения\n\
         /wake ИМЯ: другое ваше устройство в той же сети отправит сигнал Wake-on-LAN, который \
         его включит\n\
         /rotatekey ИМЯ: выдать устройству новый ключ; бот сначала спрашивает\n\
         /update ИМЯ X.Y.Z: установить на устройство подписанный выпуск; бот сначала спрашивает\n\
         /update group ГРУППА X.Y.Z: обновить все устройства группы; бот сначала спрашивает\n\
         /rename ИМЯ НОВОЕ ИМЯ: показывать устройство под вашим именем; /rename ИМЯ возвращает имя, которое сообщило устройство\n\
         /group ИМЯ ГРУППА: добавить устройство в группу, например Дом; /group показывает группы\n\
         /updatebot: обновить этого бота до новейшего выпуска сейчас\n\
         /delete ИМЯ: удалить устройство из бота, чтобы его можно было подключить заново (также /revoke)\n\
         /viewer: ваши программы просмотра; /viewer add КОД, /viewer revoke ОТПЕЧАТОК\n\
         /desktop ИМЯ: смотреть экран в DeviceMesh Viewer; /desktop ИМЯ control сначала \
         спрашивает, /desktop ИМЯ stop завершает сеанс\n\
         /screenshot ИМЯ [N|all]: один снимок экрана устройства, сюда в чат; как и сеанс \
         просмотра, сначала спрашивает человека у устройства; если экранов несколько, спросит \
         какой, или укажите номер или all\n\
         /files ИМЯ [ПАПКА] [СТРАНИЦА]: файлы в Downloads, Desktop, Documents или Pictures, \
         новые сверху, по 40 на странице; нажмите на файл, и он придёт сюда\n\
         /action ИМЯ: готовые действия из config.toml самого устройства, кнопками; \
         /action ИМЯ ДЕЙСТВИЕ key=значение запускает одно после вашего подтверждения; \
         /action ИМЯ --history показывает последние запуски\n\
         /watch ИМЯ on: сообщить, когда устройство перестанет отвечать; /watch ИМЯ off отключает\n\
         /alert ИМЯ: для отслеживаемого устройства сообщить, когда диск почти заполнен, почти \
         вся память занята, процессор сильно загружен или батарея разряжается; /alert ИМЯ disk \
         15, /alert ИМЯ memory 85, /alert ИМЯ cpu 85, /alert ИМЯ battery 20, /alert ИМЯ off\n\
         /schedule ИМЯ daily 03:00 restart: отправить команду в заданное время, один раз или \
         каждый день (restart, shutdown, update, status, uptime); /schedule group ГРУППА daily \
         03:00 restart делает это для группы; /schedule показывает список, /schedule cancel ID \
         удаляет\n\
         /timezone +04:00: ваш часовой пояс для расписаний, как смещение от UTC\n\
         /lang: сменить язык\n\
         /help: показать этот текст",
    )
}

/// Where the page opens: the menu button in live mode, the keyboard button otherwise.
pub fn open_app(live: bool, l: Lang) -> &'static str {
    if live {
        ts!(
            l,
            "tap DeviceMesh next to the message field",
            "mesaj sahəsinin yanındakı DeviceMesh düyməsinə basın",
            "нажмите DeviceMesh рядом с полем сообщения",
        )
    } else {
        ts!(
            l,
            "tap Open DeviceMesh under the message field",
            "mesaj sahəsinin altındakı Open DeviceMesh düyməsinə basın",
            "нажмите Open DeviceMesh под полем сообщения",
        )
    }
}

/// The answer to `/start` and to any text that is not a command, when a Mini App page is set
/// (ADR 0030). Telegram cannot open the page without a tap, so the text points to the button.
pub fn app_only(live: bool, l: Lang) -> String {
    let open = open_app(live, l);
    t!(
        l,
        "Everything is in the DeviceMesh app: {open}.",
        "Hər şey DeviceMesh tətbiqindədir: {open}.",
        "Всё есть в приложении DeviceMesh: {open}.",
    )
}

/// The answer to page data sent with a keyboard button while live mode is on (ADR 0035).
pub fn live_only(l: Lang) -> &'static str {
    ts!(
        l,
        "Nothing was done. Open DeviceMesh from the button next to the message field: only that \
         page can act while the live link is on.",
        "Heç nə edilmədi. DeviceMesh-i mesaj sahəsinin yanındakı düymə ilə açın: canlı keçid açıq \
         olduqca əməliyyatları yalnız həmin səhifə icra edə bilər.",
        "Ничего не сделано. Откройте DeviceMesh кнопкой рядом с полем сообщения: пока включена \
         живая ссылка, действовать может только эта страница.",
    )
}

/// ADR 0031: macOS lets only its owner allow screen capture and input.
pub fn mac_screen_note(l: Lang) -> &'static str {
    ts!(
        l,
        "\n\nFor the screen on this Mac: once, in System Settings > Privacy & Security, turn on \
         devicemesh-desktop under Screen Recording and under Accessibility. If it is not in the \
         list, press +, then Cmd+Shift+G, and open \
         /Library/Application Support/DeviceMesh/bin/devicemesh-desktop",
        "\n\nBu Mac-in ekranı üçün bir dəfə System Settings > Privacy & Security bölməsində Screen \
         Recording və Accessibility altında devicemesh-desktop-u yandırın. O siyahıda yoxdursa, + \
         düyməsinə, sonra Cmd+Shift+G basın və bu faylı açın: /Library/Application \
         Support/DeviceMesh/bin/devicemesh-desktop",
        "\n\nДля экрана этого Mac: один раз в System Settings > Privacy & Security включите \
         devicemesh-desktop в разделах Screen Recording и Accessibility. Если его нет в списке, \
         нажмите +, затем Cmd+Shift+G и откройте \
         /Library/Application Support/DeviceMesh/bin/devicemesh-desktop",
    )
}

/// Bot profile. Limits from the Bot API: name 64, short 120, description 512.
pub const PROFILE_NAME: &str = "DeviceMesh";

pub fn profile_short(l: Lang) -> &'static str {
    ts!(
        l,
        "Manage your own Windows, macOS and Linux computers from Telegram: checks, restart, updates and the screen.",
        "Windows, macOS və Linux kompüterlərinizi Telegram-dan idarə edin: yoxlama, yenidən başlatma, yeniləmə və ekran.",
        "Управляйте своими компьютерами на Windows, macOS и Linux из Telegram: проверки, перезагрузка, обновления и экран.",
    )
}

pub fn profile_description(l: Lang) -> &'static str {
    ts!(
        l,
        "DeviceMesh. Connect. Control. Anywhere.\n\n\
         Manage your own Windows, macOS and Linux computers from this chat: status, uptime, network \
         checks, public IP, restart, shutdown, updates and the screen. Each computer runs the DeviceMesh \
         agent. Commands are signed and go straight to the computer.\n\n\
         Tap Start to set up your own DeviceMesh. Your devices stay yours.",
        "DeviceMesh. Qoş. İdarə et. Hər yerdən.\n\nWindows, macOS və Linux kompüterlərinizi bu \
         söhbətdən idarə edin: vəziyyət, işləmə müddəti, şəbəkə yoxlanışı, açıq IP, yenidən \
         başlatma, söndürmə, yeniləmə və ekran. Hər kompüterdə DeviceMesh agenti işləyir. Əmrlər \
         imzalanır və birbaşa kompüterə göndərilir.\n\nÖz DeviceMesh-inizi quraşdırmaq üçün Start \
         düyməsinə basın. Cihazlarınız yalnız sizin nəzarətinizdə qalır.",
        "DeviceMesh. Подключай. Управляй. Откуда угодно.\n\n\
         Управляйте своими компьютерами на Windows, macOS и Linux из этого чата: состояние, время \
         работы, проверка сети, публичный IP, перезагрузка, выключение, обновления и экран. На каждом \
         компьютере работает агент DeviceMesh. Команды подписаны и идут прямо на компьютер.\n\n\
         Нажмите Start, чтобы настроить свой DeviceMesh. Ваши устройства остаются вашими.",
    )
}

/// Command menu, shown only in the owner's chat. Every entry is a command that `handle` knows.
pub const COMMAND_NAMES: [&str; 29] = [
    "menu",
    "devices",
    "status",
    "uptime",
    "netdiag",
    "publicip",
    "connect",
    "restart",
    "shutdown",
    "wake",
    "rotatekey",
    "update",
    "updatebot",
    "pair",
    "approve",
    "rename",
    "group",
    "delete",
    "desktop",
    "screenshot",
    "files",
    "action",
    "viewer",
    "watch",
    "alert",
    "schedule",
    "timezone",
    "lang",
    "help",
];

/// The command menu in one language: [`COMMAND_NAMES`] with their descriptions.
pub fn commands(l: Lang) -> Vec<(&'static str, &'static str)> {
    let desc: [&str; 29] = match l {
        Lang::En => [
            "Buttons for every device and action",
            "List your devices",
            "Status of a device: /status NAME",
            "Uptime of a device: /uptime NAME",
            "Network diagnostics: /netdiag NAME",
            "Public IP of a device: /publicip NAME",
            "Test the connection path: /connect NAME",
            "Restart a device (asks to confirm)",
            "Shut down a device (asks to confirm)",
            "Turn a device on with Wake-on-LAN: /wake NAME",
            "Give a device a new key (asks to confirm)",
            "Update a device: /update NAME X.Y.Z (asks to confirm)",
            "Update this bot to the newest release",
            "Steps to pair a new device with a QR code",
            "Approve a paired device: /approve DEVICE-ID",
            "Your own name for a device: /rename NAME NEW NAME",
            "Put a device in a group: /group NAME LABEL",
            "Delete a device from the bot: /delete NAME",
            "Remote desktop: /desktop NAME [view|control|stop]",
            "A picture of the screen: /screenshot NAME",
            "Files on a device: /files NAME [FOLDER] [PAGE]",
            "Ready actions from the device's config: /action NAME",
            "Your viewers: /viewer, /viewer add CODE",
            "Tell me when a device stops answering: /watch NAME on",
            "Disk, memory, CPU and battery alerts: /alert NAME",
            "Send a command at a set time: /schedule",
            "Time zone for schedules: /timezone +04:00",
            "Change the language",
            "Show help",
        ],
        Lang::Az => [
            "Hər cihaz və əməliyyat üçün düymələr",
            "Cihazlarınızın siyahısı",
            "Cihazın vəziyyəti: /status AD",
            "Cihazın işləmə müddəti: /uptime AD",
            "Şəbəkə yoxlanışı: /netdiag AD",
            "Cihazın açıq IP-si: /publicip AD",
            "Bağlantı yolunu yoxla: /connect AD",
            "Cihazı yenidən başlat (təsdiq soruşur)",
            "Cihazı söndür (təsdiq soruşur)",
            "Cihazı Wake-on-LAN ilə yandır: /wake AD",
            "Cihaza yeni açar ver (təsdiq soruşur)",
            "Cihazı yenilə: /update AD X.Y.Z (təsdiq soruşur)",
            "Bu botu ən yeni buraxılışa yenilə",
            "Yeni cihazı QR kodla qoşmaq üçün addımlar",
            "Qoşulan cihazı təsdiqlə: /approve DEVICE-ID",
            "Cihaza öz adınızı verin: /rename AD YENİ AD",
            "Cihazı qrupa salın: /group AD QRUP",
            "Cihazı botdan sil: /delete AD",
            "Uzaq masaüstü: /desktop AD [view|control|stop]",
            "Ekranın şəkli: /screenshot AD",
            "Cihazdakı fayllar: /files AD [QOVLUQ] [SƏHİFƏ]",
            "Cihazın config faylındakı hazır əməliyyatlar: /action AD",
            "Baxış proqramlarınız: /viewer, /viewer add KOD",
            "Cihaz cavab verməyəndə xəbər: /watch AD on",
            "Disk, yaddaş, prosessor və batareya xəbərdarlığı: /alert AD",
            "Əmri təyin olunmuş vaxtda göndər: /schedule",
            "Planlar üçün saat qurşağı: /timezone +04:00",
            "Dili dəyiş",
            "Köməyi göstər",
        ],
        Lang::Ru => [
            "Кнопки для каждого устройства и действия",
            "Список ваших устройств",
            "Состояние устройства: /status ИМЯ",
            "Время работы устройства: /uptime ИМЯ",
            "Диагностика сети: /netdiag ИМЯ",
            "Публичный IP устройства: /publicip ИМЯ",
            "Проверить путь соединения: /connect ИМЯ",
            "Перезагрузить устройство (с подтверждением)",
            "Выключить устройство (с подтверждением)",
            "Включить устройство через Wake-on-LAN: /wake ИМЯ",
            "Выдать устройству новый ключ (с подтверждением)",
            "Обновить устройство: /update ИМЯ X.Y.Z (с подтверждением)",
            "Обновить этого бота до новейшего выпуска",
            "Шаги подключения нового устройства по QR-коду",
            "Одобрить подключённое устройство: /approve DEVICE-ID",
            "Своё имя для устройства: /rename ИМЯ НОВОЕ ИМЯ",
            "Добавить устройство в группу: /group ИМЯ ГРУППА",
            "Удалить устройство из бота: /delete ИМЯ",
            "Удалённый рабочий стол: /desktop ИМЯ [view|control|stop]",
            "Снимок экрана: /screenshot ИМЯ",
            "Файлы на устройстве: /files ИМЯ [ПАПКА] [СТРАНИЦА]",
            "Готовые действия из конфига устройства: /action ИМЯ",
            "Программы просмотра: /viewer, /viewer add КОД",
            "Сообщить, когда устройство не отвечает: /watch ИМЯ on",
            "Оповещения о диске, памяти, процессоре и батарее: /alert ИМЯ",
            "Отправить команду в заданное время: /schedule",
            "Часовой пояс для расписаний: /timezone +04:00",
            "Сменить язык",
            "Справка",
        ],
    };
    COMMAND_NAMES.into_iter().zip(desc).collect()
}

pub fn install_crypto() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

/// One command to send after [`Bot::handle`]: the dial is async and can take
/// [`dial::TIMEOUT`], so the caller runs it and returns the outcome to [`Bot::finish_dial`].
pub struct Dial {
    pub chat_id: i64,
    pub command_id: CommandId,
    pub op: Op,
    pub target: dial::Target,
    /// Results from this device that the journal now holds; the device drops them from `Hello`.
    pub ack: Vec<CommandId>,
    /// From `/connect`: a read-only `uptime` whose reply shows the path, not the uptime.
    pub probe: bool,
    /// A quiet `uptime` that only reads the agent version after an update (ADR 0024).
    pub version_check: bool,
    /// A quiet `uptime` for an offline alert (`/watch`): only its answer or its absence counts.
    pub watch_check: bool,
    /// The controller key the device pins: the caller dials with this key.
    pub controller: VerifyingKey,
    /// Some: a controller key change is open and the device still pins `controller`. The caller
    /// first moves it to this key, then dials with it (ADR 0019).
    pub switch_to: Option<VerifyingKey>,
    /// From the device page's Refresh: the menu message (chat, message) that shows the answer,
    /// redrawn in place of a new message.
    pub menu: Option<(i64, i64)>,
    /// `file_put`: the uploaded file to send after the command; deleted when the dial is dropped.
    pub file: Option<upload::Upload>,
    /// `run_action` to an agent from 1.11.0: the values for the action's parameters, signed with
    /// the command.
    pub values: Vec<devicemesh_protocol::ActionValue>,
}

/// An update the device took and has not shown in `Hello` yet (ADR 0024).
struct PendingUpdate {
    version: devicemesh_release::Version,
    chat_id: i64,
    next_check: u64,
    give_up: u64,
    /// A version check dial is out: no second one, and no give-up before it ends.
    checking: bool,
}

/// A new text for an operation message, after [`Bot::finish_dial`] or [`Bot::late_results`].
#[derive(Debug, PartialEq, Eq)]
pub struct Edit {
    pub chat_id: i64,
    pub message_id: i64,
    pub text: String,
}

/// Buttons under one reply (ADR 0013, ADR 0018).
#[derive(Debug, PartialEq, Eq)]
pub enum Keys {
    /// The Mini App button only.
    App,
    /// Reply keyboard buttons that send these exact commands, above the Mini App button.
    /// The confirm step of a typed restart or shutdown (the text fallback, ADR 0018).
    Commands(Vec<String>),
    /// Menu buttons (ADR 0025): rows of `(label, callback data)`.
    Inline(Vec<Vec<(String, String)>>),
}

/// The outcome of the last command to one device, for the Mini App snapshot.
/// The output stays in the chat: the page gets display fields only (ADR 0011).
struct LastResult {
    op: Op,
    outcome: &'static str,
    at: u64,
}

/// The bot's view of its journal (owner binding, Telegram read position,
/// device decisions) and the device state.
pub struct Bot {
    journal: Journal,
    paths: Paths,
    controller_key: VerifyingKey,
    /// The new controller key while a change is open (ADR 0019).
    new_controller: Option<VerifyingKey>,
    /// Devices that could not take the new controller key at this bot run: told once.
    switch_failed: HashSet<DeviceId>,
    pub owner_id: OwnerId,
    pub owner_user: Option<i64>,
    /// The viewer key of the Mini App screen (ADR 0031), set when the live endpoint runs.
    pub web_viewer: Option<String>,
    /// Grants to the Mini App screen that finished, for the main loop.
    web_events: Vec<WebEvent>,
    /// Hash and expiry of the open `/start` token.
    start: Option<(String, u64)>,
    last_update_id: Option<i64>,
    /// Updates from anyone but the owner in a private chat. Logged as a number only.
    pub ignored: u64,
    pub state: State,
    /// True if both state files were damaged and the state came from the journal only.
    pub rebuilt: bool,
    dials: Vec<Dial>,
    keys: Keys,
    last: HashMap<DeviceId, LastResult>,
    /// Restart and shutdown without a final result: a later result from `Hello` or an event closes them.
    open_power: HashMap<CommandId, (DeviceId, Op)>,
    /// Key rotations the bot sent and has not applied: only these may change a device key (ADR 0019).
    rotations: HashMap<CommandId, DeviceId>,
    /// Deletes whose `unpair` dial is out: the record goes when it ends. In memory: after a bot
    /// stop, [`Bot::interrupted`] finishes the delete of an `unpair` without an answer.
    unpairing: HashMap<CommandId, DeviceId>,
    /// The message that shows each open restart or shutdown: `(chat, message ID)`. From the journal.
    op_messages: HashMap<CommandId, (i64, i64)>,
    /// Operation messages to edit with their final result. The caller takes them.
    edits: Vec<Edit>,
    /// Results each device sent in `Hello` and the journal holds, for the next `Ack`.
    to_ack: HashMap<DeviceId, Vec<CommandId>>,
    /// Commands sent before the last bot stop that have no `CommandDone`: the stop cut their dial.
    unfinished: Vec<(CommandId, DeviceId, Op)>,
    /// Updates the bot sent whose new version no `Hello` showed yet (ADR 0024). In memory:
    /// a bot restart forgets them, and the next answer of the device still shows its version.
    updates: HashMap<DeviceId, PendingUpdate>,
    /// Offline alerts: the checks of each watched device (`/watch`). In memory.
    watch: HashMap<DeviceId, watch::Watch>,
    /// The last restart or shutdown question and its expiry. In memory: a bot restart asks again.
    confirm: Option<(DeviceId, Op, Vec<devicemesh_protocol::ActionValue>, u64)>,
    /// The last question from a menu button and its expiry (ADR 0025). In memory too.
    tap_confirm: Option<(menu::Act, DeviceId, u64)>,
    /// The last `/viewer add` question: the viewer key and its expiry. In memory.
    viewer_ask: Option<(String, u64)>,
    /// The last `/desktop NAME control` question: device, viewer key, expiry. In memory.
    desktop_ask: Option<(DeviceId, String, u64)>,
    /// The last `/update group` question. In memory.
    group_ask: Option<rename::GroupAsk>,
    /// The last question before a restart, shutdown or update schedule. In memory.
    schedule_ask: Option<schedule::ScheduleAsk>,
    /// The newest release the bot saw in `devicemesh-releases` ([`release::latest`]).
    pub latest_release: Option<devicemesh_release::Version>,
    /// The owner asked the bot to update itself to this version; the caller takes it
    /// ([`Bot::take_self_update`]).
    self_update: Option<devicemesh_release::Version>,
    /// Menu edits and press answers for the caller.
    taps: Vec<menu::TapAnswer>,
    /// Documents from the chat that wait for the owner's pick of a device. In memory.
    chat_files: Vec<chatfile::ChatFile>,
    /// Picked documents for the caller to download ([`Bot::take_downloads`]).
    downloads: Vec<chatfile::ChatDownload>,
    /// The last listing of each device (one page of one folder), for its buttons. In memory.
    file_lists: HashMap<DeviceId, folders::FileListing>,
    /// The ready actions of each device's last `action_list`, and when it came (in memory, for the
    /// page's buttons; a bot restart lists them again).
    action_lists: HashMap<DeviceId, (Vec<devicemesh_protocol::ActionInfo>, u64)>,
    /// An `/action` line that waits for a fresh listing of its device (an agent from 1.11.0):
    /// the action, its values and when it came. One per device, in memory.
    action_pending: HashMap<
        DeviceId,
        (
            devicemesh_protocol::ActionName,
            Vec<devicemesh_protocol::ActionValue>,
            u64,
        ),
    >,
    /// `run_action` dials that are out: the action, when it went and the values in short, for
    /// the run history ([`action::ActionRun`]). In memory.
    action_runs: HashMap<CommandId, (DeviceId, devicemesh_protocol::ActionName, u64, String)>,
    /// Wakes in progress (`/wake`), by the sleeping device. In memory.
    wakes: HashMap<DeviceId, wake::PendingWake>,
    /// Buttons for the reply of a finished dial ([`Bot::take_result_keys`]).
    result_keys: Vec<(CommandId, Keys)>,
    /// The download address that the page's last "Download" made, for the main loop.
    dl_minted: Option<bigfile::DownloadTicket>,
    /// Where a download dial sends its bytes, and their number.
    sinks: HashMap<CommandId, (bigfile::Sink, u64)>,
    /// Device-to-device copies whose grant is on its way. In memory: after a restart the grant
    /// expires unused.
    peer_sends: HashMap<CommandId, bigfile::PeerSend>,
    /// The receiver's folder of a device-to-device copy, by its `file_send_to` dial, for the
    /// chat text of its result (not Downloads only).
    peer_folders: HashMap<CommandId, devicemesh_protocol::Folder>,
    /// Answers for devices' send requests (`Ask::Send`), taken by the main loop.
    agent_replies: Vec<(CommandId, devicemesh_protocol::AskReply, Option<String>)>,
    /// Copies that a device started and got `Go` for, until their `Sent`.
    go_sent: HashMap<devicemesh_protocol::Uuid, bigfile::GoSent>,
    /// Times of each device's recent requests, by kind (list, send), for the rate limit.
    ask_times: HashMap<(DeviceId, u8), Vec<u64>>,
    /// The owner picked another language: the caller sets the chat's command list again.
    pub lang_changed: bool,
    /// Menu messages to redraw after a dial (the device page's Refresh).
    redraws: Vec<menu::MenuView>,
    /// The owner's opt-in relay from the config. Set: each reply names the path, direct or relay.
    pub relay: Option<iroh::RelayUrl>,
    /// Devices that got `set_relay` since the bot started, so each gets it once (ADR 0032).
    relay_pushed: HashSet<DeviceId>,
    /// Another Telegram account's setup on this host, not the host owner's own bot. It
    /// cannot update the bot; the host does.
    pub guest: bool,
    /// A Mini App page is set (`miniapp_url`): the chat shows only its button (ADR 0030).
    pub app: bool,
    /// Live mode (ADR 0021): the address of the page that the bot serves itself, with its key
    /// (ADR 0035). The chat menu button opens it. Holds the page key: never log it.
    pub live_page: Option<String>,
    /// The live API address (`api_url`) in live mode: devices pair with a QR code there.
    pub join_url: Option<String>,
    /// The controller signing keys, to sign viewer links (threat T31). In memory only: the caller
    /// sets them from the secret file with [`Bot::set_link_keys`].
    link_keys: Vec<SigningKey>,
    /// The owner's settings as the journal holds them; [`Bot::sync_settings`] adds the rest.
    journaled: journal::Settings,
    /// Settings are not journaled yet: [`Bot::hold_settings`].
    settings_held: bool,
}

impl Bot {
    /// The language of this setup's chat and page.
    pub fn lang(&self) -> i18n::Lang {
        self.state.lang.unwrap_or_default()
    }

    /// Keep a language that the owner picked, or the one of their Telegram app (`picked`
    /// false) when none is kept yet. `true`: the language changed.
    pub fn set_lang(&mut self, lang: i18n::Lang, picked: bool) -> Result<bool, BotError> {
        if self.state.lang == Some(lang) || (!picked && self.state.lang.is_some()) {
            return Ok(false);
        }
        self.state.lang = Some(lang);
        self.state.save(&self.paths)?;
        Ok(true)
    }

    /// Replay the journal. A damaged journal stops the bot (ADR 0008).
    pub fn open(paths: &Paths) -> Result<Self, BotError> {
        let (journal, lines) = Journal::open::<journal::Line>(&paths.journal())?;
        let r = journal::replay(journal::known(lines));
        let (Some(owner_id), Some(controller)) = (r.owner_id, r.controller) else {
            return Err(BotError::Usage(
                "no bot identity; run `devicemesh-bot init` first".into(),
            ));
        };
        let (mut state, source) = State::load(paths, owner_id)?;
        journal::apply_decisions(r.decisions, &mut state);
        // `state.json` is saved before a setting is journaled, so only an older file or none
        // takes the settings from the journal.
        if source != state::Source::File {
            r.settings.restore(&mut state);
        }
        let rebuilt = source == state::Source::Damaged;
        // Commands of a deleted device have no device to answer them any more.
        let known = |id: &DeviceId| state.registry.get(*id).is_some();
        let (mut open_power, mut rotations) = (r.open_power, r.rotations);
        open_power.retain(|_, (id, _)| known(id));
        rotations.retain(|_, id| known(id));
        let mut op_messages = r.op_messages;
        op_messages.retain(|c, _| open_power.contains_key(c));
        let mut bot = Self {
            journal,
            paths: Paths::new(paths.dir.clone()),
            controller_key: key_from_text(&controller)?,
            new_controller: r.new_controller.as_deref().map(key_from_text).transpose()?,
            switch_failed: HashSet::new(),
            link_keys: Vec::new(),
            owner_id,
            owner_user: r.owner_user,
            web_viewer: None,
            web_events: Vec::new(),
            start: r.start,
            last_update_id: r.last_update_id,
            ignored: 0,
            state,
            rebuilt,
            dials: Vec::new(),
            keys: Keys::App,
            last: HashMap::new(),
            open_power,
            rotations,
            unpairing: HashMap::new(),
            op_messages,
            edits: Vec::new(),
            to_ack: HashMap::new(),
            unfinished: r.unfinished,
            confirm: None,
            tap_confirm: None,
            viewer_ask: None,
            desktop_ask: None,
            group_ask: None,
            schedule_ask: None,
            latest_release: None,
            self_update: None,
            updates: HashMap::new(),
            watch: HashMap::new(),
            taps: Vec::new(),
            chat_files: Vec::new(),
            downloads: Vec::new(),
            file_lists: HashMap::new(),
            action_lists: HashMap::new(),
            action_pending: HashMap::new(),
            action_runs: HashMap::new(),
            wakes: HashMap::new(),
            result_keys: Vec::new(),
            dl_minted: None,
            sinks: HashMap::new(),
            peer_sends: HashMap::new(),
            peer_folders: HashMap::new(),
            agent_replies: Vec::new(),
            go_sent: HashMap::new(),
            ask_times: HashMap::new(),
            lang_changed: false,
            redraws: Vec::new(),
            relay: None,
            relay_pushed: HashSet::new(),
            app: false,
            live_page: None,
            join_url: None,
            guest: false,
            journaled: r.settings,
            settings_held: false,
        };
        bot.rotate_if_full()?;
        Ok(bot)
    }

    /// Rotate the journal at 1 MiB (ADR 0008). The new file starts with the records that
    /// [`Bot::open`] still needs, so the old files are for the audit only.
    fn rotate_if_full(&mut self) -> Result<(), BotError> {
        if !self.journal.is_full()? {
            return Ok(());
        }
        let (_, lines) = Journal::open::<journal::Line>(self.journal.path())?;
        self.journal.rotate(&snapshot(lines))?;
        Ok(())
    }

    /// Buttons for the reply that [`Bot::handle`] or [`Bot::accept_pair`] just returned.
    pub fn take_keys(&mut self) -> Keys {
        std::mem::replace(&mut self.keys, Keys::App)
    }

    /// The device's authorization, or None for a device the registry does not know.
    pub(crate) fn auth(&self, id: DeviceId) -> Option<AuthState> {
        self.state.registry.get(id).map(|d| d.auth)
    }

    /// Drop what the bot keeps for a device that left the registry: its last result, open
    /// commands, questions, update watch, queued dials, its offline and health alerts, its
    /// schedules and its last file listing.
    pub(crate) fn forget(&mut self, id: DeviceId) {
        self.last.remove(&id);
        let gone: Vec<CommandId> = self
            .open_power
            .iter()
            .filter(|(_, (d, _))| *d == id)
            .map(|(c, _)| *c)
            .collect();
        for c in &gone {
            self.open_power.remove(c);
            self.op_messages.remove(c);
        }
        self.rotations.retain(|_, d| *d != id);
        self.unpairing.retain(|_, d| *d != id);
        self.to_ack.remove(&id);
        self.updates.remove(&id);
        self.state.health.remove(&id);
        self.state.watched.remove(&id);
        self.watch.remove(&id);
        self.file_lists.remove(&id);
        self.ask_times.retain(|(d, _), _| *d != id);
        self.forget_schedules(id);
        self.journaled.forget(id);
        self.dials.retain(|d| d.target.device_id != id);
        self.relay_pushed.remove(&id);
        self.action_lists.remove(&id);
        self.action_pending.remove(&id);
        self.action_runs.retain(|_, (d, ..)| *d != id);
        self.forget_wake(id);
        self.switch_failed.remove(&id);
        if self.confirm.as_ref().is_some_and(|(d, ..)| *d == id) {
            self.confirm = None;
        }
        if self.tap_confirm.is_some_and(|(_, d, _)| d == id) {
            self.tap_confirm = None;
        }
        if self.desktop_ask.as_ref().is_some_and(|(d, ..)| *d == id) {
            self.desktop_ask = None;
        }
        self.forget_in_group_ask(id);
    }

    /// True if the registry holds this device (pending or approved).
    pub fn knows(&self, id: DeviceId) -> bool {
        self.state.registry.get(id).is_some()
    }

    /// The device reports macOS (its `Hello` or pairing OS field).
    pub fn on_mac(&self, id: DeviceId) -> bool {
        self.state
            .registry
            .get(id)
            .and_then(|d| d.os.as_ref())
            .is_some_and(|f| f.value.to_ascii_lowercase().contains("mac"))
    }

    /// The device's newest display report.
    fn display(&self, id: DeviceId) -> Option<&devicemesh_protocol::DisplayInfo> {
        let seen = self.state.registry.get(id)?.display.as_ref()?;
        Some(&seen.info)
    }

    pub fn name(&self, id: DeviceId) -> String {
        self.state
            .registry
            .get(id)
            .map_or_else(|| id.to_string(), alias)
    }
}

pub fn default_dir() -> PathBuf {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .unwrap_or_default();
    Path::new(&home).join(".config").join("devicemesh-bot")
}
