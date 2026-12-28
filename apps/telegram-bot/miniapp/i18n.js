"use strict";
// The page's texts in English, Azerbaijani and Russian, side by side: [en, az, ru].
// {name} takes a value; **word** is bold in the texts that index.html marks data-i18n-rich.
// Text goes in with textContent only, never as HTML.

const LANGS = ["az", "ru", "en"];
const LANG_NAME = { az: "AZ", ru: "RU", en: "EN" };

const S = {
  // Page
  title: ["Your devices", "Cihazlarınız", "Устройства"],
  lang: ["Language", "Dil", "Язык"],
  noData: ["No data", "Məlumat yoxdur", "Нет данных"],
  loading: ["Loading…", "Yüklənir…", "Загрузка…"],
  updated: ["Updated {ago}", "Yeniləndi: {ago}", "Обновлено {ago}"],
  justNow: ["just now", "indicə", "только что"],
  minAgo: ["{n} min ago", "{n} dəq əvvəl", "{n} мин назад"],
  hAgo: ["{n} h ago", "{n} saat əvvəl", "{n} ч назад"],

  // Opened where it cannot act
  launchTitle: ["Your devices are in the bot chat", "Cihazlarınız bot çatındadır", "Ваши устройства — в чате бота"],
  launchLead: [
    "This window cannot reach your bot, so it shows no devices and sends no actions.",
    "Bu pəncərə botunuza çata bilmir, ona görə cihaz göstərmir və əməliyyat göndərmir.",
    "Это окно не связано с вашим ботом, поэтому не показывает устройства и не отправляет действия.",
  ],
  demoMessage: ["Message", "Mesaj", "Сообщение"],
  launchStep1: ["Open the DeviceMesh bot chat.", "DeviceMesh bot çatını açın.", "Откройте чат бота DeviceMesh."],
  launchStep2: [
    "Tap **DeviceMesh** next to the message field.",
    "Mesaj sahəsinin yanındakı **DeviceMesh** düyməsinə basın.",
    "Нажмите **DeviceMesh** рядом с полем сообщения.",
  ],
  launchStep3: ["No button there? Send /start to the bot.", "Düymə yoxdur? Bota /start göndərin.", "Кнопки нет? Отправьте боту /start."],
  launchNote: ["That button opens your devices, with every action.", "O düymə cihazlarınızı bütün əməliyyatlarla açır.", "Эта кнопка открывает ваши устройства со всеми действиями."],
  launchClose: ["Close and go to the chat", "Bağla və çata keç", "Закрыть и перейти в чат"],
  homeAdd: ["Add to Home Screen", "Əsas ekrana əlavə et", "Добавить на главный экран"],
  homeAdded: ["DeviceMesh is on your Home Screen.", "DeviceMesh əsas ekranınızdadır.", "DeviceMesh на вашем главном экране."],

  // Setup for an account without one
  setupTitle: ["Set up your devices", "Cihazlarınızı quraşdırın", "Настройте свои устройства"],
  setupLead: [
    "Your computers send their mail through a Gmail account of yours. The bot reads only DeviceMesh mail in it.",
    "Kompüterləriniz məktublarını sizin Gmail hesabınızla göndərir. Bot orada yalnız DeviceMesh məktublarını oxuyur.",
    "Ваши компьютеры отправляют письма через ваш аккаунт Gmail. Бот читает в нём только письма DeviceMesh.",
  ],
  setupMail: ["Gmail address", "Gmail ünvanı", "Адрес Gmail"],
  setupPw: ["App password", "Tətbiq şifrəsi", "Пароль приложения"],
  setupPwHint: [
    "16 letters from Google, not your Gmail password. It needs 2-Step Verification.",
    "Google-un verdiyi 16 hərf, Gmail şifrəniz deyil. 2 addımlı doğrulama lazımdır.",
    "16 букв от Google, не пароль Gmail. Нужна двухэтапная проверка.",
  ],
  setupHowto: ["Make an app password", "Tətbiq şifrəsi yarat", "Создать пароль приложения"],
  setupNotGmail: ["Not Gmail?", "Gmail deyil?", "Не Gmail?"],
  setupImap: ["IMAP server", "IMAP serveri", "IMAP-сервер"],
  setupGo: ["Set up", "Quraşdır", "Настроить"],
  setupChecking: ["Checking your mailbox…", "Poçt qutunuz yoxlanılır…", "Проверяем почтовый ящик…"],
  setupNote: [
    "The password is kept on the server that runs this bot, and the person who runs it can see what the bot sees. To delete your setup, send /leave in the chat.",
    "Şifrə bu botu işlədən serverdə saxlanılır və onu işlədən şəxs botun gördüyünü görə bilər. Quraşdırmanı silmək üçün çatda /leave göndərin.",
    "Пароль хранится на сервере, где работает бот, и тот, кто им управляет, видит то же, что и бот. Чтобы удалить настройку, отправьте /leave в чате.",
  ],
  setupFull: ["This bot has no room for another setup right now.", "Bu botda hazırda yeni quraşdırma üçün yer yoxdur.", "Сейчас у этого бота нет места для новой настройки."],
  setupNeedMail: ["Enter your Gmail address.", "Gmail ünvanınızı daxil edin.", "Введите адрес Gmail."],
  setupNeedPw: ["Paste the 16-letter app password from Google.", "Google-un 16 hərfli tətbiq şifrəsini yapışdırın.", "Вставьте 16-буквенный пароль приложения от Google."],
  setupReady: ["Your DeviceMesh is ready.", "DeviceMesh-iniz hazırdır.", "Ваш DeviceMesh готов."],
  setupFailed: ["Not set up: {why}", "Quraşdırılmadı: {why}", "Не настроено: {why}"],

  // Load error, bot update, pairing banner
  loadErrorTitle: ["Could not reach your bot", "Bota çatmaq olmadı", "Не удалось связаться с ботом"],
  loadErrorText: [
    "{why}. Check that the bot is running and that its live link is on.",
    "{why}. Botun işlədiyini və canlı linkinin açıq olduğunu yoxlayın.",
    "{why}. Проверьте, что бот работает и его живая ссылка включена.",
  ],
  tryAgain: ["Try again", "Yenidən cəhd et", "Попробовать снова"],
  botUpdateTitle: ["Bot release {v} is out", "Botun {v} buraxılışı çıxıb", "Вышел выпуск бота {v}"],
  botUpdateSub: [
    "The bot downloads the signed release, checks it and restarts. It tells you in the chat when it is done.",
    "Bot imzalı buraxılışı yükləyir, yoxlayır və yenidən başlayır. Bitəndə çatda xəbər verir.",
    "Бот скачает подписанный выпуск, проверит его и перезапустится. Когда закончит, напишет в чат.",
  ],
  botUpdateGo: ["Update the bot", "Botu yenilə", "Обновить бота"],
  botUpdateAsk: ["Update the bot to {v} now? It restarts, and the page closes.", "Bot indi {v} versiyasına yenilənsin? Yenidən başlayacaq, səhifə bağlanacaq.", "Обновить бота до {v} сейчас? Он перезапустится, страница закроется."],
  // QR pairing in the page
  joinEyebrow: ["Pairing", "Qoşulma", "Подключение"],
  joinTitle: ["{name} · {os}", "{name} · {os}", "{name} · {os}"],
  joinLead: ["Type this code on the computer", "Bu kodu kompüterdə yazın", "Введите этот код на компьютере"],
  joinWaiting: ["Waiting for the code on the computer…", "Kompüterdə kodun yazılması gözlənilir…", "Ждём, пока код введут на компьютере…"],
  joinWrong: [
    "The code typed on the computer was wrong. {n} tries left.",
    "Kompüterdə kod səhv yazıldı. {n} cəhd qalıb.",
    "На компьютере введён неверный код. Осталось попыток: {n}.",
  ],
  joinDone: ["{name} is paired", "{name} qoşuldu", "{name} подключено"],
  joinDoneSub: ["It is in your device list now.", "Artıq cihaz siyahınızdadır.", "Оно уже в списке устройств."],
  joinClosing: ["This window closes in 2 seconds.", "Bu pəncərə 2 saniyəyə bağlanır.", "Это окно закроется через 2 секунды."],
  joinSetup: [
    "Set up DeviceMesh below first. The code shows here right after.",
    "Əvvəlcə aşağıda DeviceMesh-i quraşdırın. Kod dərhal sonra burada görünəcək.",
    "Сначала настройте DeviceMesh ниже. Код появится здесь сразу после этого.",
  ],
  joinTaken: [
    "Another Telegram account opened this QR code first. Run devicemesh-pair on the computer again.",
    "Bu QR kodu əvvəlcə başqa Telegram hesabı açıb. Kompüterdə devicemesh-pair-i yenidən işlədin.",
    "Этот QR-код первым открыл другой аккаунт Telegram. Снова запустите devicemesh-pair на компьютере.",
  ],
  joinGone: [
    "This QR code has expired. Run devicemesh-pair on the computer again.",
    "Bu QR kodunun vaxtı bitib. Kompüterdə devicemesh-pair-i yenidən işlədin.",
    "Срок этого QR-кода истёк. Снова запустите devicemesh-pair на компьютере.",
  ],
  joinNotGmail: [
    "QR pairing needs a Gmail mailbox. Pair with devicemesh-pair --code.",
    "QR ilə qoşulma üçün Gmail poçtu lazımdır. devicemesh-pair --code ilə qoşun.",
    "Для подключения по QR нужен ящик Gmail. Подключите через devicemesh-pair --code.",
  ],
  joinTooMany: [
    "Too many wrong codes. Run devicemesh-pair on the computer again.",
    "Çox səhv kod yazıldı. Kompüterdə devicemesh-pair-i yenidən işlədin.",
    "Слишком много неверных кодов. Снова запустите devicemesh-pair на компьютере.",
  ],
  joinRefused: ["Pairing was refused: {why}", "Qoşulma rədd edildi: {why}", "Подключение отклонено: {why}"],
  joinNoLive: [
    "This page cannot show the code. On the computer, open the second link that devicemesh-pair shows.",
    "Bu səhifə kodu göstərə bilmir. Kompüterdə devicemesh-pair-in göstərdiyi ikinci linki açın.",
    "Эта страница не может показать код. На компьютере откройте вторую ссылку, которую показывает devicemesh-pair.",
  ],
  joinNoAnswer: ["No answer from the bot: {why}. Trying again.", "Botdan cavab yoxdur: {why}. Yenidən yoxlanılır.", "Бот не отвечает: {why}. Пробуем снова."],
  joinClose: ["Close", "Bağla", "Закрыть"],
  pairingTitle: ["A pairing code is open", "Qoşulma kodu açıqdır", "Код подключения активен"],
  pairingText: [
    "Enter it on the new device by {until} ({left} min left). The device shows here in about 2 minutes.",
    "Onu yeni cihazda {until}-dək daxil edin ({left} dəq qalıb). Cihaz təxminən 2 dəqiqəyə burada görünəcək.",
    "Введите его на новом устройстве до {until} (осталось {left} мин). Устройство появится здесь примерно через 2 минуты.",
  ],
  pairingMail: [" Mail checked at {at}.", " Son poçt yoxlanışı: {at}.", " Почта проверена в {at}."],

  // List
  filter: ["Filter devices", "Cihazları süz", "Фильтр устройств"],
  all: ["All", "Hamısı", "Все"],
  active: ["Active", "Aktiv", "Активные"],
  pending: ["Pending", "Gözləyir", "Ожидают"],
  devices: ["Devices", "Cihazlar", "Устройства"],
  stateActive: ["Active", "Aktiv", "Активно"],
  statePending: ["Pending", "Gözləyir", "Ожидает"],
  unknownOs: ["Unknown OS", "Naməlum ƏS", "Неизвестная ОС"],
  screen: ["screen", "ekran var", "есть экран"],
  noScreen: ["no screen", "ekran yoxdur", "нет экрана"],
  seen: ["seen {ago}", "görüldü {ago}", "был {ago}"],
  openActions: ["{name}, {state}, {os}. Open actions.", "{name}, {state}, {os}. Əməliyyatları aç.", "{name}, {state}, {os}. Открыть действия."],
  emptyTitle: ["No devices yet", "Hələ cihaz yoxdur", "Устройств пока нет"],
  emptyText: ["Install DeviceMesh Agent on a computer, then pair it with this bot.", "Kompüterə DeviceMesh Agent qurun, sonra onu bu bota qoşun.", "Установите DeviceMesh Agent на компьютер и подключите его к этому боту."],
  emptyHow: ["How to add a device", "Cihazı necə əlavə etmək olar", "Как добавить устройство"],
  nothingHere: ["Nothing here", "Burada heç nə yoxdur", "Здесь пусто"],
  noneInGroup: ["No device is in this group.", "Bu qrupda cihaz yoxdur.", "В этой группе нет устройств."],
  refresh: ["Refresh", "Yenilə", "Обновить"],
  pairDevice: ["Pair a device", "Cihaz qoş", "Подключить устройство"],
  // The Telegram button under the page has room for one or two words.
  pairShort: ["Pair a device", "Cihaz qoş", "Подключить"],

  // Operations and results
  opStatus: ["Status", "Vəziyyət", "Состояние"],
  opUptime: ["Uptime", "İşləmə müddəti", "Время работы"],
  opNetdiag: ["Network", "Şəbəkə", "Сеть"],
  opPublicip: ["Public IP", "Açıq IP", "Публичный IP"],
  opRestart: ["Restart", "Yenidən başlat", "Перезагрузить"],
  opShutdown: ["Shut down", "Söndür", "Выключить"],
  opRotatekey: ["New key", "Yeni açar", "Новый ключ"],
  opDelete: ["Delete", "Sil", "Удалить"],
  opUpdate: ["Update", "Yeniləmə", "Обновление"],
  opDesktop: ["Remote desktop", "Uzaq masaüstü", "Удалённый рабочий стол"],
  opDesktopStop: ["End session", "Sessiyanı bitir", "Завершить сеанс"],
  opFile: ["file", "fayl", "файл"],
  opFiles: ["files", "fayllar", "файлы"],
  opGetFile: ["get file", "fayl götür", "получить файл"],
  opFileGrant: ["file permission", "fayl icazəsi", "разрешение на файл"],
  opSendFile: ["file to device", "cihaza fayl", "файл на устройство"],
  getFile: ["Files on device", "Cihazdakı fayllar", "Файлы на устройстве"],
  filesInChat: ["The device's Downloads list comes here and in the chat.", "Cihazın Downloads siyahısı burada və çatda görünəcək.", "Список «Загрузок» устройства появится здесь и в чате."],
  sendFile: ["Send from phone", "Telefondan göndər", "Отправить с телефона"],
  filesHead: ["Downloads on this device", "Bu cihazın Downloads qovluğu", "«Загрузки» на этом устройстве"],
  fhelpHead: ["How files move", "Fayllar necə gedir", "Как перемещаются файлы"],
  fhelpPhone: ["This phone", "Bu telefon", "Этот телефон"],
  fhelpThis: ["This device", "Bu cihaz", "Это устройство"],
  fhelpList: ["The list", "Siyahı", "Список"],
  fhelpChat: ["The chat", "Çat", "Чат"],
  fhelpOther: ["Another device", "Başqa cihaz", "Другое устройство"],
  fhelpSend: [
    "Pick files on this phone. They go through your bot and land in this device's Downloads folder. Up to 500 MB each.",
    "Bu telefonda fayl seçin. Fayllar botunuz vasitəsilə gedir və bu cihazın Downloads qovluğuna düşür. Hər biri 500 MB-a qədər.",
    "Выберите файлы на этом телефоне. Они идут через ваш бот и попадают в папку «Загрузки» этого устройства. До 500 МБ каждый.",
  ],
  fhelpGet: [
    "Shows the files in this device's Downloads folder here. Nothing moves yet: each file then gets the three buttons below.",
    "Bu cihazın Downloads qovluğundakı faylları burada göstərir. Hələ heç nə köçmür: sonra hər faylın aşağıdakı üç düyməsi olur.",
    "Показывает здесь файлы из папки «Загрузки» этого устройства. Пока ничего не перемещается: у каждого файла появятся три кнопки ниже.",
  ],
  fhelpDown: ["Saves the file on this phone. Up to 500 MB.", "Faylı bu telefonda saxlayır. 500 MB-a qədər.", "Сохраняет файл на этом телефоне. До 500 МБ."],
  fhelpToChat: [
    "Sends the file to this chat as a message, up to 50 MB. Buttons under it send it on to your other devices (up to 20 MB).",
    "Faylı bu çata mesaj kimi göndərir, 50 MB-a qədər. Altındakı düymələr onu digər cihazlarınıza göndərir (20 MB-a qədər).",
    "Отправляет файл в этот чат сообщением, до 50 МБ. Кнопки под ним отправят его на другие ваши устройства (до 20 МБ).",
  ],
  fhelpPeer: [
    "Copies the file straight to another of your devices, into its Downloads folder. The bot only gives permission; the file does not pass through it. Nobody is asked on either device.",
    "Faylı birbaşa başqa cihazınızın Downloads qovluğuna köçürür. Bot yalnız icazə verir; fayl botdan keçmir. Heç bir cihazda sual verilmir.",
    "Копирует файл напрямую на другое ваше устройство, в его «Загрузки». Бот только даёт разрешение; файл через него не идёт. Ни на одном устройстве ничего не спрашивают.",
  ],
  fhelpMenu: [
    "On a computer you can also right-click files and pick Send with DeviceMesh (version 1.1.19 or newer).",
    "Kompüterdə faylların üzərində sağ klik edib \"Send with DeviceMesh\" seçə də bilərsiniz (1.1.19 və ya daha yeni versiya).",
    "На компьютере можно также нажать на файлы правой кнопкой и выбрать «Send with DeviceMesh» (версия 1.1.19 или новее).",
  ],
  filesEmpty: ["The Downloads folder has no files.", "Downloads qovluğunda fayl yoxdur.", "В папке «Загрузки» нет файлов."],
  fileDownload: ["To phone", "Telefona", "На телефон"],
  fileToChat: ["To chat", "Çata", "В чат"],
  fileToDev: ["To device", "Cihaza", "На устройство"],
  filePickDev: ["Send {file} to:", "{file} faylını hara göndərək:", "Куда отправить {file}:"],
  fileNeedsUpdate: ["Over 50 MB: update this device to 1.1.18 or newer.", "50 MB-dan böyükdür: bu cihazı 1.1.18 və ya daha yeni versiyaya yeniləyin.", "Больше 50 МБ: обновите это устройство до 1.1.18 или новее."],
  fileCancel: ["Cancel", "Ləğv et", "Отмена"],
  fileDownloading: ["Telegram saves {file} on this phone.", "Telegram {file} faylını bu telefonda saxlayır.", "Telegram сохраняет {file} на этом телефоне."],
  fileDownloadOld: ["Update Telegram to download here; the file opens in the browser now.", "Burada endirmək üçün Telegram-ı yeniləyin; fayl indi brauzerdə açılır.", "Обновите Telegram, чтобы скачивать здесь; сейчас файл откроется в браузере."],
  fileDeclined: ["Not downloaded.", "Endirilmədi.", "Не скачано."],
  fileEmpty: ["This file is empty.", "Bu fayl boşdur.", "Этот файл пустой."],
  fileTooBig: ["A file can be at most 500 MB.", "Fayl ən çox 500 MB ola bilər.", "Файл может быть не больше 500 МБ."],
  fileUploading: ["Uploading to the bot: {p}%", "Bota yüklənir: {p}%", "Загрузка в бот: {p}%"],
  fileToDevice: ["Sending to {name}…", "{name} cihazına göndərilir…", "Отправляется на {name}…"],
  fileCount: ["{i} / {n}: {file}", "{i} / {n}: {file}", "{i} / {n}: {file}"],
  filesDone: ["{ok} of {n} files saved on {name}.", "{name} cihazında {n} fayldan {ok}-i saxlandı.", "На {name} сохранено файлов: {ok} из {n}."],
  fileSkipped: ["{file}: {why}", "{file}: {why}", "{file}: {why}"],
  fileStillWorking: ["The bot is still working on the file; the result comes in the chat.", "Bot hələ faylla işləyir; nəticə çata gələcək.", "Бот ещё работает с файлом; результат придёт в чат."],
  approve: ["Approve", "Təsdiqlə", "Одобрить"],
  reject: ["Reject", "Rədd et", "Отклонить"],
  view: ["View", "Bax", "Смотреть"],
  control: ["Control", "İdarə et", "Управлять"],
  viewScreen: ["View screen", "Ekrana bax", "Смотреть экран"],
  updateTo: ["Update to {v}", "{v} versiyasına yenilə", "Обновить до {v}"],
  resultOk: ["done", "hazırdır", "готово"],
  resultFailed: ["failed", "alınmadı", "ошибка"],
  resultRejected: ["refused", "rədd edildi", "отклонено"],
  resultUnreachable: ["not reached", "çatmadı", "недоступно"],
  resultUncertain: ["uncertain", "bəlli deyil", "неизвестно"],
  resultExecuting: ["started", "başladı", "началось"],

  // Confirm questions
  warnApprove: [
    "Approve {name}?\n\nFingerprint: {fp}\nApprove only if it is the same as the fingerprint on the device screen.",
    "{name} təsdiqlənsin?\n\nBarmaq izi: {fp}\nYalnız cihazın ekranındakı barmaq izi ilə eynidirsə təsdiqləyin.",
    "Одобрить {name}?\n\nОтпечаток: {fp}\nОдобряйте, только если он совпадает с отпечатком на экране устройства.",
  ],
  warnReject: [
    "Reject {name}? It is deleted from the bot and must pair again.",
    "{name} rədd edilsin? O, botdan silinəcək və yenidən qoşulmalı olacaq.",
    "Отклонить {name}? Оно будет удалено из бота, и его придётся подключить заново.",
  ],
  warnDelete: [
    "Delete {name} from the bot? If it is online, it forgets this pairing too; to pair again, run devicemesh-pair on it. If offline, run devicemesh-pair --reset on it. The chat shows the full command.",
    "{name} botdan silinsin? Şəbəkədədirsə, bu qoşulmanı o da unudacaq: yenidən qoşmaq üçün orada devicemesh-pair işlədin. Şəbəkədə deyilsə, orada devicemesh-pair --reset işlədin. Tam əmr çatda olacaq.",
    "Удалить {name} из бота? Если он в сети, то тоже забудет подключение; для нового подключения выполните на нём devicemesh-pair. Если не в сети: devicemesh-pair --reset. Полная команда будет в чате.",
  ],
  warnRestart: ["Restart {name} now? Open apps on it close without saving.", "{name} indi yenidən başladılsın? Açıq proqramlar yadda saxlanmadan bağlanacaq.", "Перезагрузить {name} сейчас? Открытые программы закроются без сохранения."],
  warnShutdown: [
    "Shut down {name} now? Open apps on it close without saving. It stays off until someone turns it on.",
    "{name} indi söndürülsün? Açıq proqramlar yadda saxlanmadan bağlanacaq. Kimsə yandırana qədər sönülü qalacaq.",
    "Выключить {name} сейчас? Открытые программы закроются без сохранения. Оно останется выключенным, пока его не включат.",
  ],
  warnRotatekey: [
    "Give {name} a new device key? It must be online now. Its Device ID and history stay; its fingerprint changes.",
    "{name} cihazına yeni açar verilsin? İndi şəbəkədə olmalıdır. Device ID və tarixçə qalır; barmaq izi dəyişir.",
    "Выдать {name} новый ключ? Оно должно быть в сети. Device ID и история сохранятся; отпечаток изменится.",
  ],
  warnUpdate: [
    "Update {name} to {v}? It must be online now. It downloads the signed release, checks it and installs it; the agent restarts.",
    "{name} {v} versiyasına yenilənsin? İndi şəbəkədə olmalıdır. İmzalı buraxılışı yükləyir, yoxlayır və qurur; agent yenidən başlayır.",
    "Обновить {name} до {v}? Оно должно быть в сети. Оно скачает подписанный выпуск, проверит и установит; агент перезапустится.",
  ],
  warnDesktopControl: [
    "Open a control session on {name}? The viewer can use its mouse and keyboard. The person at the device may be asked to allow it. The link comes in the chat.",
    "{name} üzərində idarə sessiyası açılsın? Viewer onun siçanını və klaviaturasını işlədə bilər. Cihazın yanındakı şəxsdən icazə soruşula bilər. Link çata gələcək.",
    "Открыть сеанс управления на {name}? Программа просмотра сможет управлять мышью и клавиатурой. У человека у устройства могут спросить разрешение. Ссылка придёт в чат.",
  ],
  warnDesktopStop: ["End the remote desktop session on {name}?", "{name} üzərində uzaq masaüstü sessiyası bitirilsin?", "Завершить сеанс удалённого рабочего стола на {name}?"],
  warnScreenControl: [
    "Control {name} from here? You use its mouse and keyboard. A notice shows on its screen.",
    "{name} buradan idarə edilsin? Onun siçanını və klaviaturasını işlədəcəksiniz. Ekranında bildiriş görünəcək.",
    "Управлять {name} отсюда? Вы будете использовать его мышь и клавиатуру. На его экране появится уведомление.",
  ],
  unknown: ["unknown", "naməlum", "неизвестно"],

  // Device sheet
  close: ["Close", "Bağla", "Закрыть"],
  factId: ["Device ID", "Device ID", "Device ID"],
  factSeen: ["Last seen", "Son görülmə", "Последний раз"],
  factFp: ["Fingerprint", "Barmaq izi", "Отпечаток"],
  factDisplay: ["Display", "Ekran", "Экран"],
  factLast: ["Last action", "Son əməliyyat", "Последнее действие"],
  factLastText: ["{op}: {r} at {at}", "{op}: {r}, {at}", "{op}: {r} в {at}"],
  checks: ["Checks", "Yoxlamalar", "Проверки"],
  checksUpdate: ["Checks and update", "Yoxlamalar və yeniləmə", "Проверки и обновление"],
  power: ["Power and access", "Enerji və giriş", "Питание и доступ"],
  hintSend: ["The answer comes as a message in the chat. The page closes after each action.", "Cavab çatda mesaj kimi gəlir. Hər əməliyyatdan sonra səhifə bağlanır.", "Ответ придёт сообщением в чат. После каждого действия страница закрывается."],
  hintLive: ["The answer shows here and in the chat.", "Cavab burada və çatda görünür.", "Ответ появится здесь и в чате."],
  deskTitle: ["Remote desktop", "Uzaq masaüstü", "Удалённый рабочий стол"],
  deskViewer: ["Viewer", "Viewer", "Программа"],
  deskLive: [
    "The screen opens here. A notice shows on the device while you watch or control it.",
    "Ekran burada açılır. Baxdığınız və ya idarə etdiyiniz müddətdə cihazda bildiriş görünür.",
    "Экран открывается здесь. Пока вы смотрите или управляете, на устройстве видно уведомление.",
  ],
  deskMac: [
    "**Mac:** once, in System Settings > Privacy & Security, turn on **devicemesh-desktop** under Screen Recording and under Accessibility. If it is missing, press +, then Cmd+Shift+G, and open **/Library/Application Support/DeviceMesh/bin/devicemesh-desktop**. Without them the screen stays black and input does nothing.",
    "**Mac:** bir dəfə System Settings > Privacy & Security bölməsində Screen Recording və Accessibility altında **devicemesh-desktop**-u yandırın. Yoxdursa, + düyməsinə, sonra Cmd+Shift+G basın və bunu açın: **/Library/Application Support/DeviceMesh/bin/devicemesh-desktop**. Bunlarsız ekran qara qalır, idarə işləmir.",
    "**Mac:** один раз в System Settings > Privacy & Security включите **devicemesh-desktop** в разделах Screen Recording и Accessibility. Если его нет, нажмите +, затем Cmd+Shift+G и откройте **/Library/Application Support/DeviceMesh/bin/devicemesh-desktop**. Без этого экран будет чёрным, а ввод не сработает.",
  ],
  deskNone: [
    "**No viewer yet.** View screen and Control show here once you add the computer you connect from.",
    "**Hələ viewer yoxdur.** Qoşulduğunuz kompüteri əlavə edəndən sonra Ekrana bax və İdarə et burada görünəcək.",
    "**Программы просмотра пока нет.** Кнопки Смотреть экран и Управлять появятся, когда вы добавите компьютер, с которого подключаетесь.",
  ],
  deskNone1: ["On that computer, open **DeviceMesh Viewer**. It shows a code.", "O kompüterdə **DeviceMesh Viewer**-i açın. Kod göstərəcək.", "На том компьютере откройте **DeviceMesh Viewer**. Он покажет код."],
  deskNone2: ["In the bot chat, send **/viewer add CODE** and confirm.", "Bot çatında **/viewer add KOD** göndərin və təsdiqləyin.", "В чате бота отправьте **/viewer add КОД** и подтвердите."],
  deskNone3: ["Open this page again from the chat.", "Bu səhifəni çatdan yenidən açın.", "Откройте эту страницу снова из чата."],
  deskNeedsOn: ["This device also needs remote desktop turned on.", "Bu cihazda uzaq masaüstü də açıq olmalıdır.", "На этом устройстве также должен быть включён удалённый рабочий стол."],
  deskCmds: ["Turn on or off on the device", "Cihazda aç və ya bağla", "Включить или выключить на устройстве"],
  cmdsWindows: ["In PowerShell as administrator, on the device:", "Cihazda PowerShell-i administrator kimi açıb:", "На устройстве, в PowerShell от имени администратора:"],
  cmdsUnix: ["In a terminal on the device:", "Cihazda terminalda:", "В терминале на устройстве:"],
  rdAllow: ["On, no question", "Açıq, sualsız", "Вкл., без вопроса"],
  rdAsk: ["On, ask each time", "Açıq, hər dəfə soruş", "Вкл., спрашивать каждый раз"],
  rdOff: ["Off", "Bağlı", "Выкл."],
  linuxSignin: [
    "If you turned remote desktop on, sign out and in again, so the screen helper starts.",
    "Uzaq masaüstünü açmısınızsa, ekran köməkçisi başlasın deyə hesabdan çıxıb yenidən daxil olun.",
    "Если вы включили удалённый рабочий стол, выйдите из системы и войдите снова, чтобы запустился помощник экрана.",
  ],
  viewersTitle: ["Remote desktop viewers", "Uzaq masaüstü viewer-ləri", "Программы просмотра"],
  viewersNone: [
    "No viewer is added yet. Open DeviceMesh Viewer on the computer you want to use, then send **/viewer add CODE** in the chat with the code it shows. Adding a viewer stays in the chat, where you compare its fingerprint.",
    "Hələ viewer əlavə edilməyib. İstifadə etmək istədiyiniz kompüterdə DeviceMesh Viewer-i açın, sonra onun göstərdiyi kodla çatda **/viewer add KOD** göndərin. Viewer çatda əlavə olunur, barmaq izini orada müqayisə edirsiniz.",
    "Программа просмотра ещё не добавлена. Откройте DeviceMesh Viewer на нужном компьютере и отправьте в чат **/viewer add КОД** с показанным кодом. Добавление идёт в чате, где вы сверяете отпечаток.",
  ],
  viewersShow: ["Show the bot key in the chat", "Bot açarını çatda göstər", "Показать ключ бота в чате"],
  viewerAdded: [" · added {ago}", " · əlavə edilib {ago}", " · добавлена {ago}"],
  viewerRemove: ["Remove", "Sil", "Удалить"],
  viewerRemoveAsk: [
    "Remove viewer {fp}? New sessions never name it. A link sent in the last 10 minutes can still open one session.",
    "{fp} viewer-i silinsin? Yeni sessiyalar onu daxil etməyəcək. Son 10 dəqiqədə göndərilən link hələ bir sessiya aça bilər.",
    "Удалить программу просмотра {fp}? Новые сеансы её не назовут. Ссылка за последние 10 минут ещё может открыть один сеанс.",
  ],
  diag: ["Diagnostics", "Diaqnostika", "Диагностика"],
  ping: ["Send test data", "Test məlumatı göndər", "Отправить тестовые данные"],

  // Pair guide
  guideSub: ["Which system is the new device on?", "Yeni cihazda hansı sistem var?", "Какая система на новом устройстве?"],
  guidePick: ["System of the new device", "Yeni cihazın sistemi", "Система нового устройства"],
  guideNone: ["Pick a system to see its steps.", "Addımları görmək üçün sistemi seçin.", "Выберите систему, чтобы увидеть шаги."],
  guideGo: ["Get a pairing code", "Qoşulma kodu al", "Получить код подключения"],
  guideNote: ["The code comes in the chat. It works once, for 10 minutes.", "Kod çata gəlir. Bir dəfə, 10 dəqiqə işləyir.", "Код придёт в чат. Он работает один раз, 10 минут."],
  guideOlder: ["Older agent? Get a pairing code", "Köhnə agent? Qoşulma kodu al", "Старый агент? Получить код подключения"],
  openReleases: ["Open releases", "Buraxılışları aç", "Открыть выпуски"],
  pairAsks: [
    "It asks for the code, the Gmail address of your DeviceMesh and its app password.",
    "Kodu, DeviceMesh-inizin Gmail ünvanını və onun tətbiq şifrəsini soruşacaq.",
    "Он спросит код, адрес Gmail вашего DeviceMesh и пароль приложения.",
  ],
  approveStep: [
    "Back here, the device shows as pending. Compare its fingerprint with the one the device showed, then tap Approve.",
    "Burada cihaz gözləyən kimi görünəcək. Barmaq izini cihazın göstərdiyi ilə müqayisə edin, sonra Təsdiqlə düyməsinə basın.",
    "Здесь устройство появится как ожидающее. Сравните его отпечаток с тем, что показало устройство, и нажмите Одобрить.",
  ],
  winStep1: [
    "Download devicemesh-agent-VERSION-setup.exe and open it. Windows asks for permission: click Yes.",
    "devicemesh-agent-VERSION-setup.exe faylını yükləyib açın. Windows icazə soruşacaq: Yes düyməsinə basın.",
    "Скачайте devicemesh-agent-VERSION-setup.exe и откройте его. Windows спросит разрешение: нажмите Yes.",
  ],
  winStep2: [
    "On the last page, keep Pair this device now ticked. Tap Get a pairing code below, then click Finish.",
    "Son səhifədə Pair this device now işarəli qalsın. Aşağıdakı Qoşulma kodu al düyməsinə basın, sonra Finish-ə basın.",
    "На последней странице оставьте отмеченным Pair this device now. Нажмите Получить код подключения ниже, затем Finish.",
  ],
  winLater: [
    "To pair later or again, open PowerShell as administrator and run:",
    "Sonra və ya yenidən qoşmaq üçün PowerShell-i administrator kimi açıb bunu işlədin:",
    "Чтобы подключить позже или заново, откройте PowerShell от имени администратора и выполните:",
  ],
  macStep1: [
    "Download the .pkg (arm64 for Apple silicon, x86_64 for Intel) and open it.",
    ".pkg faylını yükləyin (Apple silicon üçün arm64, Intel üçün x86_64) və açın.",
    "Скачайте .pkg (arm64 для Apple silicon, x86_64 для Intel) и откройте его.",
  ],
  // macOS Sequoia and later: Gatekeeper has no Control-click override, only Open Anyway.
  macBlocked: [
    "If macOS says the .pkg was “Not Opened”",
    "macOS .pkg faylını açmasa (“Not Opened”)",
    "Если macOS не открывает .pkg (“Not Opened”)",
  ],
  macBlockedWhy: [
    "The package is not notarized by Apple, so macOS asks you to allow it once:",
    "Paket Apple tərəfindən notarizasiya olunmayıb, ona görə macOS bir dəfə icazə istəyir:",
    "Пакет не нотаризован Apple, поэтому macOS один раз просит разрешение:",
  ],
  macBlocked1: ["Press Done, not Move to Trash.", "Done-a basın, Move to Trash-a yox.", "Нажмите Done, а не Move to Trash."],
  macBlocked2: [
    "Open System Settings > Privacy & Security and scroll down to Security.",
    "System Settings > Privacy & Security bölməsini açın və Security hissəsinə qədər aşağı sürüşdürün.",
    "Откройте System Settings > Privacy & Security и прокрутите вниз до Security.",
  ],
  macBlocked3: [
    "Next to the file name, press Open Anyway and enter your Mac password.",
    "Fayl adının yanında Open Anyway-ə basın və Mac şifrənizi yazın.",
    "Рядом с именем файла нажмите Open Anyway и введите пароль Mac.",
  ],
  macBlocked4: [
    "In the window that opens, press Open Anyway again. The installer starts.",
    "Açılan pəncərədə yenə Open Anyway-ə basın. Quraşdırıcı başlayır.",
    "В открывшемся окне снова нажмите Open Anyway. Запустится установщик.",
  ],
  macStep2: ["Tap Get a pairing code below, then run this in Terminal:", "Aşağıdakı Qoşulma kodu al düyməsinə basın, sonra Terminal-da bunu işlədin:", "Нажмите Получить код подключения ниже и выполните в Терминале:"],
  macScreen: [
    "On the Mac, once: in System Settings > Privacy & Security, turn on devicemesh-desktop under Screen Recording and under Accessibility. If it is not in the list, press +, then Cmd+Shift+G, and open /Library/Application Support/DeviceMesh/bin/devicemesh-desktop. Without this, the screen stays black.",
    "Mac-də bir dəfə: System Settings > Privacy & Security bölməsində Screen Recording və Accessibility altında devicemesh-desktop-u yandırın. Siyahıda yoxdursa, + düyməsinə, sonra Cmd+Shift+G basın və bunu açın: /Library/Application Support/DeviceMesh/bin/devicemesh-desktop. Bunsuz ekran qara qalır.",
    "На Mac один раз: в System Settings > Privacy & Security включите devicemesh-desktop в Screen Recording и Accessibility. Если его нет в списке, нажмите +, затем Cmd+Shift+G и откройте /Library/Application Support/DeviceMesh/bin/devicemesh-desktop. Без этого экран будет чёрным.",
  ],
  linuxStep1: ["Download the .deb (Ubuntu, Debian) or .rpm (Fedora, RHEL) for your processor.", "Prosessorunuz üçün .deb (Ubuntu, Debian) və ya .rpm (Fedora, RHEL) faylını yükləyin.", "Скачайте .deb (Ubuntu, Debian) или .rpm (Fedora, RHEL) для вашего процессора."],
  linuxStep2: ["Install it from the folder you downloaded it to:", "Yüklədiyiniz qovluqdan qurun:", "Установите его из папки, куда скачали:"],
  linuxStep3: ["Tap Get a pairing code below, then run:", "Aşağıdakı Qoşulma kodu al düyməsinə basın, sonra işlədin:", "Нажмите Получить код подключения ниже и выполните:"],
  // Pair guide with QR pairing (the snapshot has `jp`)
  qrWin2: [
    "On the last page, keep Pair this device now ticked and click Finish. A window shows a QR code: scan it with your phone camera.",
    "Son səhifədə Pair this device now işarəli qalsın və Finish-ə basın. Pəncərədə QR kod görünəcək: onu telefonun kamerası ilə skan edin.",
    "На последней странице оставьте отмеченным Pair this device now и нажмите Finish. В окне появится QR-код: отсканируйте его камерой телефона.",
  ],
  qrCodeWin: [
    "Telegram shows a 6-digit code. Type it in that window and press Enter.",
    "Telegram 6 rəqəmli kod göstərəcək. Onu həmin pəncərədə yazıb Enter basın.",
    "Telegram покажет код из 6 цифр. Введите его в этом окне и нажмите Enter.",
  ],
  qrMacRun: [
    "Run this in Terminal. A QR code appears: scan it with your phone camera.",
    "Terminal-da bunu işlədin. QR kod görünəcək: onu telefonun kamerası ilə skan edin.",
    "Выполните это в Терминале. Появится QR-код: отсканируйте его камерой телефона.",
  ],
  qrLinuxRun: [
    "Run this. A QR code appears: scan it with your phone camera.",
    "Bunu işlədin. QR kod görünəcək: onu telefonun kamerası ilə skan edin.",
    "Выполните это. Появится QR-код: отсканируйте его камерой телефона.",
  ],
  qrCodeTerm: [
    "Telegram shows a 6-digit code. Type it in the terminal and press Enter.",
    "Telegram 6 rəqəmli kod göstərəcək. Onu terminalda yazıb Enter basın.",
    "Telegram покажет код из 6 цифр. Введите его в терминале и нажмите Enter.",
  ],

  // Copy and toasts
  copy: ["Copy", "Kopyala", "Копировать"],
  copyAria: ["Copy: {text}", "Kopyala: {text}", "Копировать: {text}"],
  copied: ["Copied.", "Kopyalandı.", "Скопировано."],
  copyFailed: ["Copy did not work. Select the text and copy it.", "Kopyalanmadı. Mətni seçib kopyalayın.", "Не удалось скопировать. Выделите текст и скопируйте."],
  copyNone: ["Copy is not available here. Select the text and copy it.", "Burada kopyalamaq olmur. Mətni seçib kopyalayın.", "Копирование здесь недоступно. Выделите текст и скопируйте."],
  listUpdated: ["List updated.", "Siyahı yeniləndi.", "Список обновлён."],
  listNotLoaded: ["List not loaded: {why}", "Siyahı yüklənmədi: {why}", "Список не загружен: {why}"],
  botUpdating: ["The bot is updating. It tells you in the chat when it is done.", "Bot yenilənir. Bitəndə çatda xəbər verəcək.", "Бот обновляется. Когда закончит, напишет в чат."],
  sentTo: ["Sent to {name}. Waiting for the answer…", "{name} cihazına göndərildi. Cavab gözlənilir…", "Отправлено на {name}. Ждём ответ…"],
  theDevice: ["the device", "cihaz", "устройство"],
  resultToast: ["{name}, {op}: {r}. Details are in the chat.", "{name}, {op}: {r}. Ətraflısı çatdadır.", "{name}, {op}: {r}. Подробности — в чате."],
  noResultYet: ["No result yet. The bot sends it to the chat when it comes.", "Hələ nəticə yoxdur. Gələndə bot onu çata göndərəcək.", "Результата пока нет. Бот пришлёт его в чат, когда он придёт."],
  notDone: ["Not done: {why}", "Edilmədi: {why}", "Не выполнено: {why}"],
  botAnswered: ["the bot answered {status}", "bot {status} cavabı verdi", "бот ответил {status}"],

  // Screen
  stop: ["Stop", "Dayandır", "Стоп"],
  screenCanvas: ["The device's screen", "Cihazın ekranı", "Экран устройства"],
  screenWaitNote: [
    "If the device asks each time, the person at it has 30 seconds to allow the session.",
    "Cihaz hər dəfə soruşursa, yanındakı şəxsin sessiyaya icazə vermək üçün 30 saniyəsi var.",
    "Если устройство спрашивает каждый раз, у человека рядом есть 30 секунд, чтобы разрешить сеанс.",
  ],
  openAgain: ["Open again", "Yenidən aç", "Открыть снова"],
  keyType: ["Type", "Yaz", "Ввод"],
  keyHide: ["Hide the keyboard", "Klaviaturanı bağla", "Скрыть клавиатуру"],
  keyBackspace: ["Backspace", "Backspace", "Backspace"],
  keyLock: ["Lock", "Kilid", "Блок."],
  keyLockAria: ["Lock the screen", "Ekranı kilidlə", "Заблокировать экран"],
  keyLeft: ["Left", "Sola", "Влево"],
  keyUp: ["Up", "Yuxarı", "Вверх"],
  keyDown: ["Down", "Aşağı", "Вниз"],
  keyRight: ["Right", "Sağa", "Вправо"],
  zoom: ["Zoom", "Böyütmə", "Масштаб"],
  zoomOut: ["Zoom out", "Kiçilt", "Уменьшить"],
  zoomFit: ["Fit the screen", "Ekrana sığdır", "Вписать в экран"],
  zoomIn: ["Zoom in", "Böyüt", "Увеличить"],
  hand: ["Move the picture", "Şəkli sürüşdür", "Двигать картинку"],
  handTitle: ["Move the picture: drag with the mouse or a finger", "Şəkli sürüşdür: siçan və ya barmaqla çəkin", "Двигать картинку: тяните мышью или пальцем"],
  monitor: ["Screen of the device", "Cihazın ekranı", "Экран устройства"],
  screenN: ["Screen {n}", "Ekran {n}", "Экран {n}"],
  screenMain: ["main", "əsas", "основной"],
  screenChosen: ["chosen at the device", "cihazda seçilir", "выбирается на устройстве"],
  typeOn: ["Type on the device", "Cihazda yaz", "Ввод на устройстве"],
  modeControl: ["Control", "İdarə", "Управление"],
  modeView: ["View only", "Yalnız baxış", "Только просмотр"],
  noScreenSession: ["the bot gave no screen session", "bot ekran sessiyası vermədi", "бот не дал сеанс экрана"],
  askingDevice: ["Asking the device…", "Cihaz soruşulur…", "Запрос к устройству…"],
  botConnEnded: ["The connection to the bot ended.", "Botla bağlantı bitdi.", "Соединение с ботом прервалось."],
  screenStopped: ["The screen stopped: {why}.", "Ekran dayandı: {why}.", "Экран остановился: {why}."],
  sessionEnded: ["The session ended.", "Sessiya bitdi.", "Сеанс завершён."],
  waitingPicture: ["Connected. Waiting for the picture…", "Qoşuldu. Şəkil gözlənilir…", "Подключено. Ждём картинку…"],
  connecting: ["Connecting…", "Qoşulur…", "Подключение…"],
  noChanges: ["no changes", "dəyişiklik yoxdur", "без изменений"],
  switching: ["Switching the screen…", "Ekran dəyişdirilir…", "Переключение экрана…"],
  macNoPicture: [
    "No picture from the Mac yet. On the Mac, turn on devicemesh-desktop in System Settings, Privacy & Security, Screen Recording, then press Stop and open the screen again.",
    "Mac-dən hələ şəkil gəlmir. Mac-də System Settings, Privacy & Security, Screen Recording bölməsində devicemesh-desktop-u yandırın, sonra Dayandır-a basıb ekranı yenidən açın.",
    "С Mac пока нет картинки. На Mac включите devicemesh-desktop в System Settings, Privacy & Security, Screen Recording, затем нажмите Стоп и откройте экран снова.",
  ],
  tooMuchInput: ["Too much input at once; slow down a little.", "Eyni anda çox giriş var; bir az yavaşlayın.", "Слишком много ввода сразу; помедленнее."],
  clickNothing: [
    "Nothing changed after the click. If clicks do nothing, turn on devicemesh-desktop under Accessibility in System Settings > Privacy & Security on the Mac.",
    "Klikdən sonra heç nə dəyişmədi. Kliklər işləmirsə, Mac-də System Settings > Privacy & Security-də Accessibility altında devicemesh-desktop-u yandırın.",
    "После клика ничего не изменилось. Если клики не работают, включите devicemesh-desktop в Accessibility в System Settings > Privacy & Security на Mac.",
  ],
};

// The language: the bot's choice once a list came (snapshot `lg`), before that the last one this
// device showed, then Telegram's.
const LANG_KEY = "devicemesh.lang";
function startLang() {
  let kept = "";
  try {
    kept = localStorage.getItem(LANG_KEY) || "";
  } catch {
    /* private mode */
  }
  if (LANGS.includes(kept)) return kept;
  const tgw = window.Telegram && window.Telegram.WebApp;
  const code = String((tgw && tgw.initDataUnsafe && tgw.initDataUnsafe.user && tgw.initDataUnsafe.user.language_code) || navigator.language || "");
  const base = code.toLowerCase().split(/[-_]/)[0];
  return LANGS.includes(base) ? base : "en";
}
let LANG = startLang();
const COL = () => ({ en: 0, az: 1, ru: 2 })[LANG];

function t(key, vars) {
  const row = S[key];
  let text = row ? row[COL()] : key;
  if (vars) for (const [k, v] of Object.entries(vars)) text = text.split(`{${k}}`).join(String(v));
  return text;
}

// The locale for dates and times.
function locale() {
  return LANG === "en" ? undefined : LANG;
}

// Fill an element with text where **word** is bold.
function rich(el, text) {
  el.replaceChildren();
  text.split("**").forEach((part, i) => {
    if (!part) return;
    if (i % 2) {
      const b = document.createElement("b");
      b.textContent = part;
      el.append(b);
    } else {
      el.append(part);
    }
  });
}

// Static texts: data-i18n (text), data-i18n-rich (text with bold), data-i18n-aria, -title.
function applyStatic() {
  document.documentElement.lang = LANG;
  for (const e of document.querySelectorAll("[data-i18n]")) e.textContent = t(e.dataset.i18n);
  for (const e of document.querySelectorAll("[data-i18n-rich]")) rich(e, t(e.dataset.i18nRich));
  for (const e of document.querySelectorAll("[data-i18n-aria]")) e.setAttribute("aria-label", t(e.dataset.i18nAria));
  for (const e of document.querySelectorAll("[data-i18n-title]")) e.setAttribute("title", t(e.dataset.i18nTitle));
}

// Set the language. `keep`: remember it on this device.
function setLang(code, keep) {
  if (!LANGS.includes(code)) return false;
  const changed = code !== LANG;
  LANG = code;
  if (keep) {
    try {
      localStorage.setItem(LANG_KEY, code);
    } catch {
      /* private mode: not kept */
    }
  }
  applyStatic();
  return changed;
}
