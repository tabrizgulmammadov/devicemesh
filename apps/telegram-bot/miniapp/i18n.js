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
  minAgo: ["{n} min ago", "{n} dəqiqə əvvəl", "{n} мин назад"],
  hAgo: ["{n} h ago", "{n} saat əvvəl", "{n} ч назад"],

  // Opened where it cannot act
  launchTitle: ["Your devices are in the bot chat", "Cihazlarınız bot söhbətində açılır", "Ваши устройства — в чате бота"],
  launchLead: [
    "This window cannot reach your bot, so it shows no devices and sends no actions.",
    "Bu pəncərə botunuzla əlaqə qura bilmir. Ona görə də burada cihazlar görünmür və əməliyyat göndərilmir.",
    "Это окно не связано с вашим ботом, поэтому не показывает устройства и не отправляет действия.",
  ],
  demoMessage: ["Message", "Mesaj", "Сообщение"],
  launchStep1: ["Open the DeviceMesh bot chat.", "DeviceMesh botu ilə söhbəti açın.", "Откройте чат бота DeviceMesh."],
  launchStep2: [
    "Tap **DeviceMesh** next to the message field.",
    "Mesaj sahəsinin yanındakı **DeviceMesh** düyməsinə toxunun.",
    "Нажмите **DeviceMesh** рядом с полем сообщения.",
  ],
  launchStep3: ["No button there? Send /start to the bot.", "Düymə görünmürsə, bota /start göndərin.", "Кнопки нет? Отправьте боту /start."],
  launchNote: ["That button opens your devices, with every action.", "Həmin düymə cihazlarınızı bütün əməliyyatlarla birlikdə açır.", "Эта кнопка открывает ваши устройства со всеми действиями."],
  launchClose: ["Close and go to the chat", "Bağla və söhbətə qayıt", "Закрыть и перейти в чат"],
  homeAdd: ["Add to Home Screen", "Əsas ekrana əlavə et", "Добавить на главный экран"],
  homeAdded: ["DeviceMesh is on your Home Screen.", "DeviceMesh əsas ekranınıza əlavə olundu.", "DeviceMesh на вашем главном экране."],

  // Setup for an account without one
  setupTitle: ["Set up your devices", "Cihazlarınızı quraşdırın", "Настройте свои устройства"],
  setupLead: [
    "Your own DeviceMesh on this bot: your computers, your controller key. Nothing else is needed.",
    "Bu botda sizin öz DeviceMesh-iniz olacaq: öz kompüterləriniz və öz idarəetmə açarınız. Başqa heç nə lazım deyil.",
    "Ваш собственный DeviceMesh в этом боте: ваши компьютеры, ваш ключ управления. Больше ничего не нужно.",
  ],
  setupGo: ["Set up", "Quraşdır", "Настроить"],
  setupChecking: ["Setting up…", "Quraşdırılır…", "Настраиваем…"],
  setupNote: [
    "The person who runs the server of this bot can see what the bot sees. To delete your setup, send /leave in the chat.",
    "Bu botun serverini idarə edən şəxs botun gördüyü hər şeyi görə bilər. Quraşdırmanı silmək üçün söhbətdə /leave göndərin.",
    "Тот, кто управляет сервером этого бота, видит то же, что и бот. Чтобы удалить настройку, отправьте /leave в чате.",
  ],
  setupFull: ["This bot takes no new setups.", "Bu bot yeni quraşdırma qəbul etmir.", "Этот бот не принимает новые настройки."],
  setupReady: ["Your DeviceMesh is ready.", "DeviceMesh-iniz hazırdır.", "Ваш DeviceMesh готов."],
  setupFailed: ["Not set up: {why}", "Quraşdırma alınmadı: {why}", "Не настроено: {why}"],

  // Load error, bot update, pairing banner
  loadErrorTitle: ["Could not reach your bot", "Botunuzla əlaqə qurulmadı", "Не удалось связаться с ботом"],
  loadErrorText: [
    "{why}. Check that the bot is running and that its live link is on.",
    "{why}. Botun işlədiyini və canlı keçidinin açıq olduğunu yoxlayın.",
    "{why}. Проверьте, что бот работает и его живая ссылка включена.",
  ],
  tryAgain: ["Try again", "Yenidən cəhd et", "Попробовать снова"],
  botUpdateTitle: ["Bot release {v} is out", "Botun {v} versiyası çıxıb", "Вышел выпуск бота {v}"],
  botUpdateSub: [
    "The bot downloads the signed release, checks it and restarts. It tells you in the chat when it is done.",
    "Bot imzalı versiyanı endirir, yoxlayır və yenidən başlayır. Yeniləmə bitəndə söhbətdə sizə xəbər verəcək.",
    "Бот скачает подписанный выпуск, проверит его и перезапустится. Когда закончит, напишет в чат.",
  ],
  botUpdateGo: ["Update the bot", "Botu yenilə", "Обновить бота"],
  botUpdateAsk: ["Update the bot to {v} now? It restarts and tells you in the chat when it is done.", "Bot indi {v} versiyasına yenilənsin? Bot yenidən başlayacaq və yeniləmə bitəndə söhbətdə xəbər verəcək.", "Обновить бота до {v} сейчас? Он перезапустится и напишет в чат, когда закончит."],
  // QR pairing in the page
  joinEyebrow: ["Pairing", "Qoşulma", "Подключение"],
  joinTitle: ["{name} · {os}", "{name} · {os}", "{name} · {os}"],
  joinLead: ["Type this code on the computer", "Bu kodu kompüterdə yazın", "Введите этот код на компьютере"],
  joinWaiting: ["Waiting for the code on the computer…", "Kodun kompüterdə yazılması gözlənilir…", "Ждём, пока код введут на компьютере…"],
  joinWrong: [
    "The code typed on the computer was wrong. {n} tries left.",
    "Kompüterdə yazılan kod səhvdir. {n} cəhdiniz qalıb.",
    "На компьютере введён неверный код. Осталось попыток: {n}.",
  ],
  joinDone: ["{name} is paired", "{name} qoşuldu", "{name} подключено"],
  joinDoneSub: ["It is in your device list now.", "Cihaz artıq siyahınızdadır.", "Оно уже в списке устройств."],
  joinClosing: ["This window closes in 2 seconds.", "Bu pəncərə 2 saniyəyə bağlanır.", "Это окно закроется через 2 секунды."],
  joinSetup: [
    "Set up DeviceMesh below first. The code shows here right after.",
    "Əvvəlcə aşağıda DeviceMesh-i quraşdırın. Kod bundan dərhal sonra burada görünəcək.",
    "Сначала настройте DeviceMesh ниже. Код появится здесь сразу после этого.",
  ],
  joinTaken: [
    "Another Telegram account opened this QR code first. Run devicemesh-pair on the computer again.",
    "Bu QR kodunu sizdən əvvəl başqa Telegram hesabı açıb. Kompüterdə devicemesh-pair əmrini yenidən işlədin.",
    "Этот QR-код первым открыл другой аккаунт Telegram. Снова запустите devicemesh-pair на компьютере.",
  ],
  joinGone: [
    "This QR code has expired. The computer shows a new one: scan it. If it shows none, run devicemesh-pair again.",
    "Bu QR kodunun vaxtı bitib. Kompüter yeni QR kod göstərir: onu skan edin. Yeni kod görünmürsə, devicemesh-pair əmrini yenidən işlədin.",
    "Срок этого QR-кода истёк. Компьютер покажет новый: отсканируйте его. Если нового нет, снова запустите devicemesh-pair.",
  ],
  joinNoRelay: [
    "This bot has no relay, so a device cannot reach it. Send /pair in the chat to see what it needs.",
    "Bu botun relay serveri yoxdur, ona görə də cihaz bota qoşula bilmir. Nəyin çatışmadığını öyrənmək üçün söhbətdə /pair göndərin.",
    "У этого бота нет relay, поэтому устройство не может до него достучаться. Отправьте /pair в чате, чтобы узнать, что нужно.",
  ],
  joinTooMany: [
    "Too many wrong codes. Run devicemesh-pair on the computer again.",
    "Səhv kod həddən artıq çox yazıldı. Kompüterdə devicemesh-pair əmrini yenidən işlədin.",
    "Слишком много неверных кодов. Снова запустите devicemesh-pair на компьютере.",
  ],
  joinRefused: ["Pairing was refused: {why}", "Qoşulma rədd edildi: {why}", "Подключение отклонено: {why}"],
  joinNoLive: [
    "This page cannot show the code. Open the second link that devicemesh-pair shows on the computer: the code then comes in the chat.",
    "Bu səhifə kodu göstərə bilmir. devicemesh-pair əmrinin kompüterdə göstərdiyi ikinci keçidi açın: kod söhbətə gələcək.",
    "Эта страница не может показать код. Откройте вторую ссылку, которую devicemesh-pair показывает на компьютере: код придёт в чат.",
  ],
  joinNoAnswer: ["No answer from the bot: {why}. Trying again.", "Bot cavab vermir: {why}. Yenidən yoxlanılır.", "Бот не отвечает: {why}. Пробуем снова."],
  joinClose: ["Close", "Bağla", "Закрыть"],

  // List
  devices: ["Devices", "Cihazlar", "Устройства"],
  pendingOne: ["1 device waits for approval", "1 cihaz təsdiqinizi gözləyir", "1 устройство ждёт одобрения"],
  pendingMany: ["{n} devices wait for approval", "{n} cihaz təsdiqinizi gözləyir", "Ждут одобрения: {n}"],
  showAll: ["Show all", "Hamısını göstər", "Показать все"],
  statePending: ["Pending", "Təsdiq gözləyir", "Ждёт одобрения"],
  online: ["Online", "Şəbəkədə", "В сети"],
  unknownOs: ["Unknown OS", "Naməlum sistem", "Неизвестная ОС"],
  screen: ["screen", "ekran var", "есть экран"],
  noScreen: ["no screen", "ekran yoxdur", "нет экрана"],
  seen: ["seen {ago}", "{ago} görülüb", "был в сети {ago}"],
  openActions: ["{name}, {state}, {os}. Open actions.", "{name}, {state}, {os}. Əməliyyatlar üçün açın.", "{name}, {state}, {os}. Открыть действия."],
  emptyTitle: ["No devices yet", "Hələ cihaz yoxdur", "Устройств пока нет"],
  emptyText: ["Install DeviceMesh Agent on a computer, then pair it with this bot.", "Kompüterə DeviceMesh Agent proqramını quraşdırın, sonra onu bu bota qoşun.", "Установите DeviceMesh Agent на компьютер и подключите его к этому боту."],
  emptyHow: ["How to add a device", "Cihaz necə əlavə olunur", "Как добавить устройство"],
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
  moreOps: ["More", "Digər əməliyyatlar", "Ещё"],
  opRename: ["Rename", "Adını dəyiş", "Переименовать"],
  opGroup: ["Group", "Qrup", "Группа"],
  renameLabel: ["New name for {name}", "{name} üçün yeni ad", "Новое имя для {name}"],
  renameHint: [
    "Up to 32 characters: letters, digits, spaces and - _ . ( ) /. Only the bot shows this name; the device keeps its own. Leave it empty to go back to the device's own name.",
    "Ən çox 32 simvol: hərflər, rəqəmlər, boşluq və - _ . ( ) /. Bu adı yalnız bot göstərir, cihazın öz adı dəyişmir. Cihazın öz adına qayıtmaq üçün sahəni boş saxlayın.",
    "До 32 символов: буквы, цифры, пробелы и - _ . ( ) /. Это имя показывает только бот, у устройства остаётся своё. Оставьте поле пустым, чтобы вернуть имя устройства.",
  ],
  groupLabel: ["Group for {name}", "{name} üçün qrup", "Группа для {name}"],
  groupHint: [
    "Up to 16 characters, for example Home or Work. The list shows the device under this group. Leave it empty to take the device out of its group.",
    "Ən çox 16 simvol, məsələn Ev və ya İş. Siyahıda cihaz bu qrupun altında görünür. Cihazı qrupdan çıxarmaq üçün sahəni boş saxlayın.",
    "До 16 символов, например Дом или Работа. В списке устройство будет показано в этой группе. Оставьте поле пустым, чтобы убрать устройство из группы.",
  ],
  editSave: ["Save", "Yadda saxla", "Сохранить"],
  editCancel: ["Cancel", "Ləğv et", "Отмена"],
  noGroup: ["No group", "Qrupsuz", "Без группы"],
  watchOn: ["Tell me when it goes offline", "Cavab verməyəndə mənə xəbər ver", "Сообщать, если не отвечает"],
  watchOff: ["Stop offline alerts", "Xəbərdarlığı dayandır", "Не сообщать об отключении"],
  opUpdate: ["Update", "Yeniləmə", "Обновление"],
  opDesktop: ["Remote desktop", "Uzaq masaüstü", "Удалённый рабочий стол"],
  opDesktopStop: ["End session", "Sessiyanı bitir", "Завершить сеанс"],
  opFile: ["file", "fayl göndərilməsi", "файл"],
  opFiles: ["files", "fayl siyahısı", "файлы"],
  opGetFile: ["get file", "faylın alınması", "получить файл"],
  opFileGrant: ["file permission", "fayl icazəsi", "разрешение на файл"],
  opSendFile: ["file to device", "cihaza fayl göndərilməsi", "файл на устройство"],
  getFile: ["Files on device", "Cihazdakı fayllar", "Файлы на устройстве"],
  opScreenshot: ["screenshot", "ekran şəkli", "снимок экрана"],
  screenshot: ["Screenshot", "Ekran şəkli", "Снимок экрана"],
  opActions: ["ready actions", "hazır əməliyyatlar", "готовые действия"],
  opWake: ["Wake-on-LAN signal", "Wake-on-LAN siqnalı", "сигнал Wake-on-LAN"],
  wake: ["Wake", "Oyat", "Разбудить"],
  wakeHint: [
    "This device has not answered lately. Wake asks another device in its network to send the Wake-on-LAN signal that turns it on.",
    "Bu cihaz son vaxtlar cavab vermir. \"Oyat\" düyməsi onun şəbəkəsindəki başqa cihazdan onu yandıran Wake-on-LAN siqnalını göndərməyi xahiş edir.",
    "Это устройство давно не отвечало. «Разбудить» просит другое устройство в его сети отправить сигнал Wake-on-LAN, который его включит.",
  ],
  opAction: ["ready action", "hazır əməliyyat", "готовое действие"],
  actionsHead: [
    "Ready actions: programs that this device's own config.toml names. Each asks before it runs.",
    "Hazır əməliyyatlar: bu cihazın öz config.toml faylında yazılmış proqramlar. Hər biri icra olunmazdan əvvəl soruşur.",
    "Готовые действия: программы, которые указаны в config.toml самого устройства. Перед запуском каждое спрашивает.",
  ],
  actionsShow: ["Show ready actions", "Hazır əməliyyatları göstər", "Показать готовые действия"],
  actionsAgain: ["Ask the device again", "Cihazdan yenidən soruş", "Спросить устройство снова"],
  actionsInChat: ["The list of ready actions comes here and in the chat.", "Hazır əməliyyatların siyahısı burada və söhbətdə görünəcək.", "Список готовых действий появится здесь и в чате."],
  actionsNone: ["This device has no ready actions in its config.toml.", "Bu cihazın config.toml faylında hazır əməliyyat yoxdur.", "В config.toml этого устройства нет готовых действий."],
  ahelpOpen: ["What ready actions are and how to add one", "Hazır əməliyyatlar nədir və necə əlavə olunur", "Что такое готовые действия и как их добавить"],
  ahelpHead: ["About ready actions", "Hazır əməliyyatlar haqqında", "О готовых действиях"],
  ahelpWhat: [
    "A ready action is a program that the device's owner lists in the device's config.toml. The bot sends only its name. No shell is used.",
    "Hazır əməliyyat cihazın config.toml faylında sahibin yazdığı proqramdır. Bot yalnız onun adını göndərir. Shell istifadə olunmur.",
    "Готовое действие — это программа, которую владелец устройства указал в его config.toml. Бот отправляет только её название. Оболочка (shell) не используется.",
  ],
  ahelpRun: [
    "When you tap one, you confirm first. Then the device runs it, and its exit code and output come back in the chat. The device stops it after its time limit: 60 seconds unless config.toml sets another.",
    "Birinə toxunanda əvvəlcə təsdiq istənilir. Sonra cihaz onu icra edir, çıxış kodu və nəticəsi söhbətə gəlir. Vaxt limiti bitəndə cihaz onu dayandırır. config.toml başqa vaxt yazmayıbsa, limit 60 saniyədir.",
    "Когда вы нажимаете на одно, сначала нужно подтвердить. Затем устройство запускает его, а код выхода и вывод приходят в чат. По истечении лимита времени устройство его останавливает: 60 секунд, если в config.toml не указано другое.",
  ],
  ahelpAdd: [
    "To add one, edit config.toml on the device: a table [actions.NAME] with program, args and timeout_secs. The agent reads the file each time, so no restart is needed. An action can also ask for values, and the device checks each value against its own rules.",
    "Yenisini əlavə etmək üçün cihazdakı config.toml faylına [actions.AD] bölməsi yazın: program, args və timeout_secs. Agent faylı hər dəfə yenidən oxuyur, ona görə yenidən başlatmaq lazım deyil. Hazır əməliyyat dəyər də istəyə bilər, cihaz isə hər dəyəri öz qaydaları ilə yoxlayır.",
    "Чтобы добавить действие, измените config.toml на устройстве: таблица [actions.ИМЯ] с program, args и timeout_secs. Агент читает файл каждый раз, перезапуск не нужен. Действие может также просить значения, и устройство проверяет каждое из них по своим правилам.",
  ],
  ahelpGuide: ["Full guide on GitHub", "GitHub-da ətraflı təlimat", "Полное руководство на GitHub"],
  actionsNeedChat: [
    "This action needs values: run it with /action in the chat.",
    "Bu əməliyyat dəyər istəyir: söhbətdə /action ilə işə salın.",
    "Этому действию нужны значения: запустите его командой /action в чате.",
  ],
  actionFormHead: ["Values for {action}", "{action} üçün dəyərlər", "Значения для {action}"],
  actionFormCheck: [
    "The device checks each value against its own rules.",
    "Cihaz hər dəyəri öz qaydaları ilə yoxlayır.",
    "Устройство проверяет каждое значение по своим правилам.",
  ],
  actionFormRun: ["Run", "İcra et", "Запустить"],
  actionValueChoice: ["{name}: pick one of the choices.", "{name}: seçimlərdən birini seçin.", "{name}: выберите один из вариантов."],
  actionValueRange: ["{name}: a whole number from {min} to {max}.", "{name}: {min} ilə {max} arasında tam ədəd yazın.", "{name}: целое число от {min} до {max}."],
  actionValueText: [
    "{name}: write a value without line breaks that does not start with -.",
    "{name}: sətir keçidi olmayan və - ilə başlamayan dəyər yazın.",
    "{name}: введите значение без переносов строк, не начинающееся с -.",
  ],
  actionValueLong: ["{name}: at most {n} bytes.", "{name}: ən çoxu {n} bayt.", "{name}: не больше {n} байт."],
  actionsRecent: ["Recent runs", "Son icralar", "Последние запуски"],
  actionSecs: ["{n} s", "{n} san", "{n} с"],
  outcomeExit: ["exit code {code}", "çıxış kodu {code}", "код выхода {code}"],
  outcomeSignal: ["signal {n}", "{n} siqnalı", "сигнал {n}"],
  outcomeTime: ["stopped at the time limit", "vaxt həddində dayandırıldı", "остановлено по лимиту времени"],
  outcomeUnknown: ["result unknown", "nəticə bilinmir", "результат неизвестен"],
  outcomeFailed: ["failed: {why}", "alınmadı: {why}", "не удалось: {why}"],
  outcomeRefused: ["refused: {why}", "rədd edildi: {why}", "отклонено: {why}"],
  shotPickLabel: ["Screen for the screenshot", "Ekran şəkli üçün ekran", "Экран для снимка"],
  shotScreen: ["Screen {n} ({w}×{h})", "Ekran {n} ({w}×{h})", "Экран {n} ({w}×{h})"],
  shotScreenPrimary: ["Screen {n} ({w}×{h}, primary)", "Ekran {n} ({w}×{h}, əsas)", "Экран {n} ({w}×{h}, основной)"],
  shotScreenIn: ["Screen {n} ({w}×{h}, session {k})", "Ekran {n} ({w}×{h}, sessiya {k})", "Экран {n} ({w}×{h}, сеанс {k})"],
  shotScreenPrimaryIn: ["Screen {n} ({w}×{h}, primary, session {k})", "Ekran {n} ({w}×{h}, əsas, sessiya {k})", "Экран {n} ({w}×{h}, основной, сеанс {k})"],
  shotAll: ["All screens", "Bütün ekranlar", "Все экраны"],
  shotAllOf: ["All screens of session {k}", "Sessiya {k}: bütün ekranlar", "Все экраны сеанса {k}"],
  shotInChat: ["The picture of the screen comes in the chat.", "Ekranın şəkli söhbətə gələcək.", "Снимок экрана придёт в чат."],
  filesInChat: ["The device's Downloads list comes here and in the chat.", "Cihazın Downloads qovluğundakı faylların siyahısı burada və söhbətdə görünəcək.", "Список «Загрузок» устройства появится здесь и в чате."],
  sendFile: ["Send from phone", "Telefondan göndər", "Отправить с телефона"],
  filesHead: ["Downloads on this device", "Bu cihazın Downloads qovluğu", "«Загрузки» на этом устройстве"],
  fhelpHead: ["How files move", "Fayllar necə ötürülür", "Как перемещаются файлы"],
  fhelpPhone: ["This phone", "Bu telefon", "Этот телефон"],
  fhelpThis: ["This device", "Bu cihaz", "Это устройство"],
  fhelpList: ["The list", "Siyahı", "Список"],
  fhelpChat: ["The chat", "Söhbət", "Чат"],
  fhelpOther: ["Another device", "Başqa cihaz", "Другое устройство"],
  fhelpSend: [
    "Pick files on this phone. They go through your bot and land in this device's Downloads folder, or in the folder picked above. Up to 500 MB each.",
    "Bu telefonda fayl seçin. Fayllar botunuz vasitəsilə bu cihazın Downloads qovluğuna və ya yuxarıda seçdiyiniz qovluğa gedir. Hər faylın həcmi 500 MB-a qədər ola bilər.",
    "Выберите файлы на этом телефоне. Они идут через ваш бот и попадают в папку «Загрузки» этого устройства или в папку, выбранную выше. До 500 МБ каждый.",
  ],
  fhelpGet: [
    "Shows the files in this device's Downloads folder here. Nothing moves yet: each file then gets the buttons below.",
    "Bu cihazın Downloads qovluğundakı faylları burada göstərir. Hələ heç nə köçürülmür: sonra hər faylın altında aşağıdakı düymələr görünür.",
    "Показывает здесь файлы из папки «Загрузки» этого устройства. Пока ничего не перемещается: у каждого файла появятся кнопки ниже.",
  ],
  fhelpDown: ["Saves the file on this phone. Up to 500 MB.", "Faylı bu telefonda saxlayır. Faylın həcmi 500 MB-a qədər ola bilər.", "Сохраняет файл на этом телефоне. До 500 МБ."],
  fhelpToChat: [
    "Sends the file to this chat as a message, up to 50 MB. Buttons under it send it on to your other devices (up to 20 MB).",
    "Faylı bu söhbətə mesaj kimi göndərir (50 MB-a qədər). Mesajın altındakı düymələr onu digər cihazlarınıza göndərir (20 MB-a qədər).",
    "Отправляет файл в этот чат сообщением, до 50 МБ. Кнопки под ним отправят его на другие ваши устройства (до 20 МБ).",
  ],
  fhelpPeer: [
    "Copies the file straight to another of your devices, into its Downloads folder or the folder you pick. The bot only gives permission; the file does not pass through it. Nobody is asked on either device.",
    "Faylı birbaşa başqa cihazınızın Downloads qovluğuna və ya seçdiyiniz qovluğa köçürür. Bot yalnız icazə verir, fayl botdan keçmir. Heç bir cihazda təsdiq soruşulmur.",
    "Копирует файл напрямую на другое ваше устройство, в его «Загрузки» или в выбранную папку. Бот только даёт разрешение; файл через него не идёт. Ни на одном устройстве ничего не спрашивают.",
  ],
  fhelpMenu: [
    "On a computer you can also right-click files and pick Send with DeviceMesh.",
    "Kompüterdə faylların üzərinə sağ düymə ilə basıb “Send with DeviceMesh” seçə də bilərsiniz.",
    "На компьютере можно также нажать на файлы правой кнопкой и выбрать «Send with DeviceMesh».",
  ],
  filesEmpty: ["The Downloads folder has no files.", "Downloads qovluğunda fayl yoxdur.", "В папке «Загрузки» нет файлов."],
  filesEmptyIn: ["The {folder} folder has no files.", "{folder} qovluğunda fayl yoxdur.", "В папке «{folder}» нет файлов."],
  filesHeadIn: ["{folder} on this device", "Bu cihazın {folder} qovluğu", "«{folder}» на этом устройстве"],
  filesInChatIn: ["The device's {folder} list comes here and in the chat.", "Cihazın {folder} qovluğundakı faylların siyahısı burada və söhbətdə görünəcək.", "Список папки «{folder}» устройства появится здесь и в чате."],
  foldersLabel: ["Folders", "Qovluqlar", "Папки"],
  folderDownloads: ["Downloads", "Downloads", "Загрузки"],
  folderDesktop: ["Desktop", "Masaüstü", "Рабочий стол"],
  folderDocuments: ["Documents", "Sənədlər", "Документы"],
  folderPictures: ["Pictures", "Şəkillər", "Изображения"],
  filesPage: ["Page {p} of {n}", "Səhifə: {p}/{n}", "Страница {p} из {n}"],
  filesBack: ["Back", "Geri", "Назад"],
  filesNext: ["Next", "İrəli", "Далее"],
  fileDownload: ["To phone", "Telefona", "На телефон"],
  fileToChat: ["To chat", "Söhbətə", "В чат"],
  fileToDev: ["To device", "Cihaza", "На устройство"],
  filePickDev: ["Send {file} to:", "{file} faylını hansı cihaza göndərək?", "Куда отправить {file}:"],
  filePickFolder: ["Which folder on {name} gets {file}?", "{file} faylı {name} cihazında hansı qovluğa göndərilsin?", "В какую папку на {name} отправить {file}?"],
  sendToHead: ["Save sent files in:", "Göndərilən faylları bu qovluqda saxla:", "Сохранять отправленные файлы в:"],
  sendToLabel: ["Folder for sent files", "Göndərilən fayllar üçün qovluq", "Папка для отправленных файлов"],
  fileToDeviceIn: ["Sending to the {folder} folder of {name}…", "{name} cihazının {folder} qovluğuna göndərilir…", "Отправляется в папку «{folder}» на {name}…"],
  fileNeedsUpdate: ["Over 50 MB: update this device to DeviceMesh 1.4.0 or newer.", "Fayl 50 MB-dan böyükdür: bu cihazı DeviceMesh 1.4.0 və ya daha yeni versiyaya yeniləyin.", "Больше 50 МБ: обновите это устройство до DeviceMesh 1.4.0 или новее."],
  fileCancel: ["Cancel", "Ləğv et", "Отмена"],
  fileDownloading: ["Telegram saves {file} on this phone.", "Telegram {file} faylını bu telefonda saxlayır.", "Telegram сохраняет {file} на этом телефоне."],
  fileDownloadOld: ["Update Telegram to download here; the file opens in the browser now.", "Faylı burada endirmək üçün Telegram-ı yeniləyin. İndi fayl brauzerdə açılacaq.", "Обновите Telegram, чтобы скачивать здесь; сейчас файл откроется в браузере."],
  fileDeclined: ["Not downloaded.", "Fayl endirilmədi.", "Не скачано."],
  fileEmpty: ["This file is empty.", "Bu fayl boşdur.", "Этот файл пустой."],
  fileTooBig: ["A file can be at most 500 MB.", "Faylın həcmi ən çox 500 MB ola bilər.", "Файл может быть не больше 500 МБ."],
  fileUploading: ["Uploading to the bot: {p}%", "Bota yüklənir: {p}%", "Загрузка в бот: {p}%"],
  fileToDevice: ["Sending to {name}…", "{name} cihazına göndərilir…", "Отправляется на {name}…"],
  fileCount: ["{i} / {n}: {file}", "{i} / {n}: {file}", "{i} / {n}: {file}"],
  filesDone: ["{ok} of {n} files saved on {name}.", "{name} cihazında {n} fayldan {ok} fayl saxlanıldı.", "На {name} сохранено файлов: {ok} из {n}."],
  fileSkipped: ["{file}: {why}", "{file}: {why}", "{file}: {why}"],
  fileStillWorking: ["The bot is still working on the file; the result comes in the chat.", "Bot hələ faylla işləyir. Nəticə söhbətə gələcək.", "Бот ещё работает с файлом; результат придёт в чат."],
  approve: ["Approve", "Təsdiqlə", "Одобрить"],
  reject: ["Reject", "Rədd et", "Отклонить"],
  view: ["View", "Bax", "Смотреть"],
  control: ["Control", "İdarə et", "Управлять"],
  viewScreen: ["View screen", "Ekrana bax", "Смотреть экран"],
  updateTo: ["Update to {v}", "{v} versiyasına yenilə", "Обновить до {v}"],
  updateLine: ["A newer agent is out for this device.", "Bu cihaz üçün agentin yeni versiyası çıxıb.", "Для этого устройства вышла новая версия агента."],
  updateStarted: [
    "The update to {v} has started. The device shows the new version when it answers again.",
    "{v} versiyasına yeniləmə başladı. Cihaz yenidən cavab verəndə yeni versiyanı göstərəcək.",
    "Обновление до {v} началось. Устройство покажет новую версию, когда снова ответит.",
  ],
  badgeNew: ["New", "Yeni", "Новое"],
  resultOk: ["done", "uğurlu", "готово"],
  resultFailed: ["failed", "alınmadı", "ошибка"],
  resultRejected: ["refused", "rədd edildi", "отклонено"],
  resultUnreachable: ["not reached", "cihaza çatmadı", "недоступно"],
  resultUncertain: ["uncertain", "nəticə bəlli deyil", "неизвестно"],
  resultExecuting: ["started", "başladı", "началось"],

  // Confirm questions
  warnApprove: [
    "Approve {name}?\n\nFingerprint: {fp}\nApprove only if it is the same as the fingerprint on the device screen.",
    "{name} təsdiqlənsin?\n\nBarmaq izi: {fp}\nYalnız bu barmaq izi cihazın ekranındakı ilə eynidirsə təsdiqləyin.",
    "Одобрить {name}?\n\nОтпечаток: {fp}\nОдобряйте, только если он совпадает с отпечатком на экране устройства.",
  ],
  warnReject: [
    "Reject {name}? It is deleted from the bot and must pair again.",
    "{name} rədd edilsin? Cihaz botdan silinəcək və onu yenidən qoşmaq lazım olacaq.",
    "Отклонить {name}? Оно будет удалено из бота, и его придётся подключить заново.",
  ],
  warnDelete: [
    "Delete {name} from the bot? To pair it again, run devicemesh-pair on it, or devicemesh-pair --reset if it was offline. The chat shows the full command.",
    "{name} botdan silinsin? Yenidən qoşmaq üçün cihazda devicemesh-pair, cihaz şəbəkədə deyildisə devicemesh-pair --reset əmrini işlədin. Tam əmr söhbətdə olacaq.",
    "Удалить {name} из бота? Чтобы подключить его заново, выполните на нём devicemesh-pair (если оно было не в сети — devicemesh-pair --reset). Полная команда — в чате.",
  ],
  warnActionValues: [
    "Run {action} on {name} now with {vals}? The device checks each value, then runs the program that its own config.toml names for it.",
    "{name} cihazında {action} indi bu dəyərlərlə icra olunsun: {vals}? Cihaz hər dəyəri yoxlayacaq, sonra öz config.toml faylında onun üçün yazılmış proqramı işə salacaq.",
    "Выполнить {action} на {name} сейчас со значениями {vals}? Устройство проверит каждое значение и запустит программу, которую для него указывает его config.toml.",
  ],
  warnAction: [
    "Run {action} on {name} now? The device runs the program that its own config.toml names for it.",
    "{name} cihazında {action} indi icra olunsun? Cihaz öz config.toml faylında onun üçün yazılmış proqramı işə salacaq.",
    "Выполнить {action} на {name} сейчас? Устройство запустит программу, которую для него указывает его config.toml.",
  ],
  warnRestart: ["Restart {name} now? Open apps on it close without saving.", "{name} indi yenidən başladılsın? Açıq proqramlar yadda saxlanmadan bağlanacaq.", "Перезагрузить {name} сейчас? Открытые программы закроются без сохранения."],
  warnShutdown: [
    "Shut down {name} now? Open apps on it close without saving. It stays off until someone turns it on.",
    "{name} indi söndürülsün? Açıq proqramlar yadda saxlanmadan bağlanacaq. Kimsə yandırana qədər cihaz sönük qalacaq.",
    "Выключить {name} сейчас? Открытые программы закроются без сохранения. Оно останется выключенным, пока его не включат.",
  ],
  warnRotatekey: [
    "Give {name} a new device key? It must be online now. Its Device ID and history stay; its fingerprint changes.",
    "{name} cihazına yeni açar verilsin? Cihaz indi şəbəkədə olmalıdır. Cihaz ID-si və tarixçə qalır, barmaq izi isə dəyişir.",
    "Выдать {name} новый ключ? Оно должно быть в сети. Device ID и история сохранятся; отпечаток изменится.",
  ],
  warnUpdate: [
    "Update {name} to {v}? It must be online now. It downloads the signed release, checks it and installs it; the agent restarts.",
    "{name} {v} versiyasına yenilənsin? Cihaz indi şəbəkədə olmalıdır. O, imzalı versiyanı endirib yoxlayacaq və quraşdıracaq, agent yenidən başlayacaq.",
    "Обновить {name} до {v}? Оно должно быть в сети. Оно скачает подписанный выпуск, проверит и установит; агент перезапустится.",
  ],
  warnDesktopControl: [
    "Open a control session on {name}? The viewer gets its mouse and keyboard. The person at the device may be asked to allow it. The link comes in the chat.",
    "{name} üçün idarəetmə sessiyası açılsın? Baxış proqramı onun siçanını və klaviaturasını işlədəcək. Cihazın yanındakı şəxsdən icazə istənə bilər. Keçid söhbətə gələcək.",
    "Открыть сеанс управления на {name}? Программа просмотра получит его мышь и клавиатуру. У человека у устройства могут спросить разрешение. Ссылка придёт в чат.",
  ],
  warnDesktopStop: ["End the remote desktop session on {name}?", "{name} üzərində uzaq masaüstü sessiyası bitirilsin?", "Завершить сеанс удалённого рабочего стола на {name}?"],
  warnScreenControl: [
    "Control {name} from here? You use its mouse and keyboard. A notice shows on its screen.",
    "{name} buradan idarə edilsin? Onun siçanı və klaviaturasından siz istifadə edəcəksiniz. Cihazın ekranında bildiriş görünəcək.",
    "Управлять {name} отсюда? Вы будете использовать его мышь и клавиатуру. На его экране появится уведомление.",
  ],
  unknown: ["unknown", "naməlum", "неизвестно"],

  // Device sheet
  close: ["Close", "Bağla", "Закрыть"],
  factId: ["Device ID", "Cihaz ID-si", "ID устройства"],
  factSeen: ["Last seen", "Son dəfə görülüb", "Был в сети"],
  factFp: ["Fingerprint", "Barmaq izi", "Отпечаток"],
  factDisplay: ["Display", "Ekran", "Экран"],
  factLast: ["Last action", "Son əməliyyat", "Последнее действие"],
  factLastText: ["{op}: {r} at {at}", "{op}: {r}, {at}", "{op}: {r} в {at}"],
  plansHead: ["Schedules", "Planlar", "Расписания"],
  plansHint: [
    "/schedule in the chat adds and removes schedules.",
    "Planları söhbətdəki /schedule əmri əlavə edir və silir.",
    "Команда /schedule в чате добавляет и удаляет расписания.",
  ],
  planDaily: ["#{n} Every day at {at} ({tz}): {op}", "#{n} Hər gün, {at} ({tz}): {op}", "#{n} Каждый день в {at} ({tz}): {op}"],
  planOnce: ["#{n} Once at {at} ({tz}): {op}", "#{n} Bir dəfə, {at} ({tz}): {op}", "#{n} Один раз в {at} ({tz}): {op}"],
  planGroup: ["{plan} (group {g})", "{plan} ({g} qrupu)", "{plan} (группа «{g}»)"],
  planRestart: ["restart", "yenidən başlatma", "перезагрузка"],
  planShutdown: ["shut down", "söndürmə", "выключение"],
  planUpdate: ["update to the newest release", "ən yeni buraxılışa yeniləmə", "обновление до новейшего выпуска"],
  planStatus: ["status", "vəziyyət sorğusu", "запрос состояния"],
  planUptime: ["uptime", "işləmə müddəti sorğusu", "запрос времени работы"],
  factHealth: ["Disk and memory alerts", "Disk və yaddaş xəbərdarlığı", "Оповещения о диске и памяти"],
  factHealthText: [
    "When less than {d}% of the disk is free or more than {m}% of memory is in use. /alert in the chat changes this.",
    "Diskin {d}%-dən azı boş qalanda və ya yaddaşın {m}%-dən çoxu istifadədə olanda. Söhbətdəki /alert əmri bunu dəyişir.",
    "Когда на диске свободно меньше {d}% или занято больше {m}% памяти. Команда /alert в чате это меняет.",
  ],
  factHealthAll: ["Health alerts", "Vəziyyət xəbərdarlığı", "Оповещения о состоянии"],
  factHealthAllText: [
    "When less than {d}% of the disk is free, more than {m}% of memory is in use, more than {c}% of the CPU is in use at two checks in a row, or the battery is below {b}% while the device runs on it. /alert in the chat changes this.",
    "Diskin {d}%-dən azı boş qalanda, yaddaşın {m}%-dən çoxu istifadədə olanda, ardıcıl iki yoxlamada prosessorun {c}%-dən çoxu istifadədə olanda və ya cihaz batareyadan işləyərkən batareyanın enerjisi {b}%-dən aşağı düşəndə. Söhbətdəki /alert əmri bunu dəyişir.",
    "Когда на диске свободно меньше {d}%, занято больше {m}% памяти, процессор загружен больше чем на {c}% две проверки подряд или заряд батареи ниже {b}%, а устройство работает от неё. Команда /alert в чате это меняет.",
  ],
  tabsLabel: ["Device sections", "Cihaz bölmələri", "Разделы устройства"],
  tabFiles: ["Files", "Fayllar", "Файлы"],
  tabChecks: ["Checks", "Yoxlamalar", "Проверки"],
  tabPower: ["Power", "Enerji", "Питание"],
  hintSend: ["The answer comes as a message in the chat. The page closes after each action.", "Cavab söhbətə mesaj kimi gəlir. Hər əməliyyatdan sonra səhifə bağlanır.", "Ответ придёт сообщением в чат. После каждого действия страница закрывается."],
  hintLive: ["The result shows here; the full answer comes in the chat.", "Nəticə burada görünür, tam cavab isə söhbətə gəlir.", "Итог появится здесь, полный ответ придёт в чат."],
  deskViewer: ["Viewer", "Baxış proqramı", "Программа просмотра"],
  deskLive: [
    "The screen opens here. A notice shows on the device while you watch or control it.",
    "Ekran burada açılır. Siz baxdığınız və ya idarə etdiyiniz müddətdə cihazda bildiriş görünür.",
    "Экран открывается здесь. Пока вы смотрите или управляете, на устройстве видно уведомление.",
  ],
  deskMac: [
    "**Mac:** once, in System Settings > Privacy & Security, turn on **devicemesh-desktop** under Screen Recording and under Accessibility. If it is missing, press +, then Cmd+Shift+G, and open **/Library/Application Support/DeviceMesh/bin/devicemesh-desktop**. Without them the screen stays black and input does nothing.",
    "**Mac:** bir dəfə System Settings > Privacy & Security bölməsində Screen Recording və Accessibility siyahılarında **devicemesh-desktop** proqramını aktiv edin. Proqram siyahıda yoxdursa, + düyməsinə, sonra Cmd+Shift+G düymələrinə basın və bu faylı açın: **/Library/Application Support/DeviceMesh/bin/devicemesh-desktop**. Bu icazələr olmadan ekran qara qalır və idarəetmə işləmir.",
    "**Mac:** один раз в System Settings > Privacy & Security включите **devicemesh-desktop** в разделах Screen Recording и Accessibility. Если его нет, нажмите +, затем Cmd+Shift+G и откройте **/Library/Application Support/DeviceMesh/bin/devicemesh-desktop**. Без этого экран будет чёрным, а ввод не сработает.",
  ],
  deskNone: [
    "**No viewer yet.** View screen and Control show here once you add the computer you connect from.",
    "**Hələ baxış proqramı yoxdur.** Qoşulacağınız kompüteri əlavə etdikdən sonra “Ekrana bax” və “İdarə et” düymələri burada görünəcək.",
    "**Программы просмотра пока нет.** Кнопки Смотреть экран и Управлять появятся, когда вы добавите компьютер, с которого подключаетесь.",
  ],
  deskNone1: ["On that computer, open **DeviceMesh Viewer**. It shows a code.", "Həmin kompüterdə **DeviceMesh Viewer** proqramını açın. Proqram kod göstərəcək.", "На том компьютере откройте **DeviceMesh Viewer**. Он покажет код."],
  deskNone2: ["In the bot chat, send **/viewer add CODE** and confirm.", "Bot söhbətində **/viewer add KOD** göndərin və təsdiqləyin.", "В чате бота отправьте **/viewer add КОД** и подтвердите."],
  deskNone3: ["Open this page again from the chat.", "Bu səhifəni söhbətdən yenidən açın.", "Откройте эту страницу снова из чата."],
  deskNeedsOn: ["This device also needs remote desktop turned on.", "Bu cihazda uzaq masaüstü də aktiv olmalıdır.", "На этом устройстве также должен быть включён удалённый рабочий стол."],
  deskCmds: ["Turn on or off on the device", "Cihazda aktiv və ya deaktiv edin", "Включить или выключить на устройстве"],
  cmdsWindows: ["In PowerShell as administrator, on the device:", "Cihazda PowerShell-i administrator kimi açın və bu əmrlərdən birini işlədin:", "На устройстве, в PowerShell от имени администратора:"],
  cmdsUnix: ["In a terminal on the device:", "Cihazda terminalı açın və bu əmrlərdən birini işlədin:", "В терминале на устройстве:"],
  rdAllow: ["On, no question", "Aktiv, soruşmadan", "Включено, без запроса"],
  rdAsk: ["On, ask each time", "Aktiv, hər dəfə soruşmaqla", "Включено, спрашивать каждый раз"],
  rdOff: ["Off", "Deaktiv", "Выключено"],
  linuxSignin: [
    "If you turned remote desktop on, sign out and in again, so the screen helper starts.",
    "Uzaq masaüstünü aktiv etmisinizsə, ekran köməkçisinin işə düşməsi üçün hesabdan çıxıb yenidən daxil olun.",
    "Если вы включили удалённый рабочий стол, выйдите из системы и войдите снова, чтобы запустился помощник экрана.",
  ],
  viewersTitle: ["Remote desktop viewers", "Uzaq masaüstü üçün baxış proqramları", "Программы просмотра"],
  viewersNone: [
    "No viewer is added yet. Open DeviceMesh Viewer on the computer you want to use, then send **/viewer add CODE** in the chat with the code it shows. Adding a viewer stays in the chat, where you compare its fingerprint.",
    "Hələ heç bir baxış proqramı əlavə edilməyib. İstifadə edəcəyiniz kompüterdə DeviceMesh Viewer proqramını açın, sonra onun göstərdiyi kodla söhbətdə **/viewer add KOD** göndərin. Baxış proqramı söhbətdə əlavə olunur, barmaq izini də orada müqayisə edirsiniz.",
    "Программа просмотра ещё не добавлена. Откройте DeviceMesh Viewer на нужном компьютере и отправьте в чат **/viewer add КОД** с показанным кодом. Добавление идёт в чате, где вы сверяете отпечаток.",
  ],
  viewersShow: ["Show the bot key in the chat", "Bot açarını söhbətdə göstər", "Показать ключ бота в чате"],
  viewerAdded: [" · added {ago}", " · {ago} əlavə edilib", " · добавлена {ago}"],
  viewerRemove: ["Remove", "Sil", "Удалить"],
  viewerRemoveAsk: [
    "Remove viewer {fp}? New sessions never name it. A link sent in the last 10 minutes can still open one session.",
    "{fp} baxış proqramı silinsin? Yeni sessiyalarda o istifadə olunmayacaq. Son 10 dəqiqədə göndərilmiş keçid hələ bir sessiya aça bilər.",
    "Удалить программу просмотра {fp}? Новые сеансы её не используют. Ссылка, отправленная за последние 10 минут, ещё может открыть один сеанс.",
  ],
  diag: ["Diagnostics", "Diaqnostika", "Диагностика"],
  ping: ["Send test data", "Sınaq məlumatı göndər", "Отправить тестовые данные"],

  // Pair guide
  guideSub: ["Which system is the new device on?", "Yeni cihazda hansı əməliyyat sistemi var?", "Какая система на новом устройстве?"],
  guidePick: ["System of the new device", "Yeni cihazın əməliyyat sistemi", "Система нового устройства"],
  guideNone: ["Pick a system to see its steps.", "Addımları görmək üçün əməliyyat sistemini seçin.", "Выберите систему, чтобы увидеть шаги."],
  guideGo: ["Show what the bot needs", "Botun nəyə ehtiyacı olduğunu göstər", "Показать, что нужно боту"],
  pairNeedsBot: [
    "This bot cannot pair a device yet: it needs a relay and a public page. Tap the button below, and the bot says in the chat what it lacks.",
    "Bu bot hələ cihaz qoşa bilmir: ona relay serveri və açıq səhifə lazımdır. Aşağıdakı düyməyə basın, bot nəyin çatışmadığını söhbətdə yazacaq.",
    "Этот бот пока не может подключить устройство: ему нужны relay и открытая страница. Нажмите кнопку ниже, и бот напишет в чате, чего не хватает.",
  ],
  openReleases: ["Open releases", "Yükləmə səhifəsini aç", "Открыть выпуски"],
  winStep1: [
    "Download devicemesh-agent-VERSION-setup.exe and open it. Windows asks for permission: click Yes.",
    "devicemesh-agent-VERSION-setup.exe faylını endirib açın. Windows icazə istəyəcək: Yes (Bəli) düyməsinə basın.",
    "Скачайте devicemesh-agent-VERSION-setup.exe и откройте его. Windows спросит разрешение: нажмите Yes.",
  ],
  winLater: [
    "To pair later or again, open PowerShell as administrator and run:",
    "Cihazı sonra və ya yenidən qoşmaq üçün PowerShell-i administrator kimi açın və bu əmri işlədin:",
    "Чтобы подключить позже или заново, откройте PowerShell от имени администратора и выполните:",
  ],
  macStep1: [
    "Download the .pkg (arm64 for Apple silicon, x86_64 for Intel) and open it.",
    ".pkg faylını endirin (Apple silicon üçün arm64, Intel üçün x86_64) və açın.",
    "Скачайте .pkg (arm64 для Apple silicon, x86_64 для Intel) и откройте его.",
  ],
  // macOS Sequoia and later: Gatekeeper has no Control-click override, only Open Anyway.
  macBlocked: [
    "If macOS says the .pkg was “Not Opened”",
    "macOS .pkg faylının açılmadığını (“Not Opened”) bildirirsə",
    "Если macOS не открывает .pkg (“Not Opened”)",
  ],
  macBlockedWhy: [
    "The package is not notarized by Apple, so macOS asks you to allow it once:",
    "Paket Apple tərəfindən notarizasiya olunmayıb, ona görə də macOS bir dəfə icazə istəyir:",
    "Пакет не нотаризован Apple, поэтому macOS один раз просит разрешение:",
  ],
  macBlocked1: ["Press Done, not Move to Trash.", "Move to Trash yox, Done düyməsinə basın.", "Нажмите Done, а не Move to Trash."],
  macBlocked2: [
    "Open System Settings > Privacy & Security and scroll down to Security.",
    "System Settings > Privacy & Security bölməsini açın və aşağıda Security hissəsinə keçin.",
    "Откройте System Settings > Privacy & Security и прокрутите вниз до Security.",
  ],
  macBlocked3: [
    "Next to the file name, press Open Anyway and enter your Mac password.",
    "Fayl adının yanında Open Anyway düyməsinə basın və Mac şifrənizi daxil edin.",
    "Рядом с именем файла нажмите Open Anyway и введите пароль Mac.",
  ],
  macBlocked4: [
    "In the window that opens, press Open Anyway again. The installer starts.",
    "Açılan pəncərədə yenidən Open Anyway düyməsinə basın. Quraşdırma proqramı başlayacaq.",
    "В открывшемся окне снова нажмите Open Anyway. Запустится установщик.",
  ],
  macScreen: [
    "On the Mac, once: in System Settings > Privacy & Security, turn on devicemesh-desktop under Screen Recording and under Accessibility. If it is not in the list, press +, then Cmd+Shift+G, and open /Library/Application Support/DeviceMesh/bin/devicemesh-desktop. Without this, the screen stays black.",
    "Mac-də bir dəfə System Settings > Privacy & Security bölməsində Screen Recording və Accessibility siyahılarında devicemesh-desktop proqramını aktiv edin. Proqram siyahıda yoxdursa, + düyməsinə, sonra Cmd+Shift+G düymələrinə basın və bu faylı açın: /Library/Application Support/DeviceMesh/bin/devicemesh-desktop. Bu icazələr olmadan ekran qara qalır.",
    "На Mac один раз: в System Settings > Privacy & Security включите devicemesh-desktop в Screen Recording и Accessibility. Если его нет в списке, нажмите +, затем Cmd+Shift+G и откройте /Library/Application Support/DeviceMesh/bin/devicemesh-desktop. Без этого экран будет чёрным.",
  ],
  linuxStep1: ["Download the .deb (Ubuntu, Debian) or .rpm (Fedora, RHEL) for your processor.", "Prosessorunuza uyğun .deb (Ubuntu, Debian) və ya .rpm (Fedora, RHEL) faylını endirin.", "Скачайте .deb (Ubuntu, Debian) или .rpm (Fedora, RHEL) для вашего процессора."],
  linuxStep2: ["Install it from the folder you downloaded it to:", "Endirdiyiniz qovluqda sisteminizə uyğun əmrlə quraşdırın:", "Установите его из папки, куда скачали:"],
  // Pair guide with QR pairing (the snapshot has `jp`)
  qrWin2: [
    "On the last page, keep Pair this device now ticked and click Finish. A window shows a QR code: scan it with your phone camera.",
    "Son səhifədə Pair this device now seçimini işarəli saxlayın və Finish düyməsinə basın. Pəncərədə QR kod görünəcək: onu telefonun kamerası ilə skan edin.",
    "На последней странице оставьте отмеченным Pair this device now и нажмите Finish. В окне появится QR-код: отсканируйте его камерой телефона.",
  ],
  qrCodeWin: [
    "Telegram shows a 6-digit code. Type it in that window and press Enter.",
    "Telegram 6 rəqəmli kod göstərəcək. Kodu həmin pəncərəyə yazın və Enter düyməsinə basın.",
    "Telegram покажет код из 6 цифр. Введите его в этом окне и нажмите Enter.",
  ],
  qrMacRun: [
    "Run this in Terminal. A QR code appears: scan it with your phone camera.",
    "Terminal-da bu əmri işlədin. QR kod görünəcək: onu telefonun kamerası ilə skan edin.",
    "Выполните это в Терминале. Появится QR-код: отсканируйте его камерой телефона.",
  ],
  qrLinuxRun: [
    "Run this. A QR code appears: scan it with your phone camera.",
    "Bu əmri işlədin. QR kod görünəcək: onu telefonun kamerası ilə skan edin.",
    "Выполните это. Появится QR-код: отсканируйте его камерой телефона.",
  ],
  qrCodeTerm: [
    "Telegram shows a 6-digit code. Type it in the terminal and press Enter.",
    "Telegram 6 rəqəmli kod göstərəcək. Kodu terminala yazın və Enter düyməsinə basın.",
    "Telegram покажет код из 6 цифр. Введите его в терминале и нажмите Enter.",
  ],

  // Copy and toasts
  copy: ["Copy", "Kopyala", "Копировать"],
  copyAria: ["Copy: {text}", "Kopyala: {text}", "Копировать: {text}"],
  copied: ["Copied.", "Kopyalandı.", "Скопировано."],
  copyFailed: ["Copy did not work. Select the text and copy it.", "Kopyalamaq alınmadı. Mətni seçib özünüz kopyalayın.", "Не удалось скопировать. Выделите текст и скопируйте."],
  copyNone: ["Copy is not available here. Select the text and copy it.", "Burada kopyalamaq mümkün deyil. Mətni seçib özünüz kopyalayın.", "Копирование здесь недоступно. Выделите текст и скопируйте."],
  listUpdated: ["List updated.", "Siyahı yeniləndi.", "Список обновлён."],
  listNotLoaded: ["List not loaded: {why}", "Siyahı yüklənmədi: {why}", "Список не загружен: {why}"],
  botUpdating: ["The bot is updating. It tells you in the chat when it is done.", "Bot yenilənir. Yeniləmə bitəndə söhbətdə sizə xəbər verəcək.", "Бот обновляется. Когда закончит, напишет в чат."],
  sentTo: ["Sent to {name}. Waiting for the answer…", "{name}: əmr göndərildi. Cavab gözlənilir…", "Отправлено на {name}. Ждём ответ…"],
  theDevice: ["the device", "cihaz", "устройство"],
  resultToast: ["{name}, {op}: {r}. Details are in the chat.", "{name}, {op}: {r}. Ətraflı məlumat söhbətdədir.", "{name}, {op}: {r}. Подробности — в чате."],
  noResultYet: ["No result yet. The bot sends it to the chat when it comes.", "Hələ nəticə yoxdur. Nəticə gələndə bot onu söhbətə göndərəcək.", "Результата пока нет. Бот пришлёт его в чат, когда он придёт."],
  notDone: ["Not done: {why}", "Alınmadı: {why}", "Не выполнено: {why}"],
  botAnswered: ["the bot answered {status}", "bot {status} kodu ilə cavab verdi", "бот ответил {status}"],

  // Screen
  stop: ["Stop", "Dayandır", "Стоп"],
  screenCanvas: ["The device's screen", "Cihazın ekranı", "Экран устройства"],
  screenWaitNote: [
    "If the device asks each time, the person at it has 30 seconds to allow the session.",
    "Cihaz hər dəfə icazə soruşursa, onun yanındakı şəxsin sessiyaya icazə verməsi üçün 30 saniyə vaxtı var.",
    "Если устройство спрашивает каждый раз, у человека рядом есть 30 секунд, чтобы разрешить сеанс.",
  ],
  openAgain: ["Open again", "Yenidən aç", "Открыть снова"],
  keyType: ["Type", "Mətn yaz", "Ввод"],
  keyHide: ["Hide the keyboard", "Klaviaturanı gizlət", "Скрыть клавиатуру"],
  keyBackspace: ["Backspace", "Backspace", "Backspace"],
  keyLock: ["Lock", "Kilid", "Блокировка"],
  keyLockAria: ["Lock the screen", "Ekranı kilidlə", "Заблокировать экран"],
  keyLeft: ["Left", "Sola", "Влево"],
  keyUp: ["Up", "Yuxarı", "Вверх"],
  keyDown: ["Down", "Aşağı", "Вниз"],
  keyRight: ["Right", "Sağa", "Вправо"],
  zoom: ["Zoom", "Miqyas", "Масштаб"],
  zoomOut: ["Zoom out", "Kiçilt", "Уменьшить"],
  zoomFit: ["Fit the screen", "Ekrana sığdır", "Вписать в экран"],
  zoomIn: ["Zoom in", "Böyüt", "Увеличить"],
  hand: ["Move the picture", "Şəkli sürüşdür", "Двигать картинку"],
  handTitle: ["Move the picture: drag with the mouse or a finger", "Şəkli sürüşdürmək üçün siçanla və ya barmaqla çəkin", "Двигать картинку: тяните мышью или пальцем"],
  monitor: ["Screen of the device", "Cihazın ekranı", "Экран устройства"],
  quality: ["Picture quality", "Görüntü keyfiyyəti", "Качество изображения"],
  qualityFast: ["Fast", "Sürətli", "Быстро"],
  qualityBalanced: ["Balanced", "Orta", "Баланс"],
  qualitySharp: ["Sharp", "Aydın", "Чётко"],
  screenN: ["Screen {n}", "Ekran {n}", "Экран {n}"],
  screenMain: ["main", "əsas", "основной"],
  screenChosen: ["chosen at the device", "cihazda seçilir", "выбирается на устройстве"],
  typeOn: ["Type on the device", "Cihazda yazmaq", "Ввод на устройстве"],
  // Paste text and Copy from device (control mode)
  pasteText: ["Paste text", "Mətni yapışdır", "Вставить текст"],
  copyFromDevice: ["Copy from device", "Cihazdan kopyala", "Копировать с устройства"],
  textField: ["Text for the device", "Cihaz üçün mətn", "Текст для устройства"],
  pasteNote: [
    "Paste or type up to {n} characters. Send types them on the device, where its cursor is.",
    "{n} simvola qədər mətn yapışdırın və ya yazın. «Göndər» düyməsi mətni cihazda kursorun olduğu yerə yazır.",
    "Вставьте или введите до {n} символов. «Отправить» напечатает их на устройстве, там где стоит курсор.",
  ],
  textCount: ["{n} / {max}", "{n} / {max}", "{n} / {max}"],
  sendText: ["Send", "Göndər", "Отправить"],
  pasteEmpty: ["There is no text to send.", "Göndəriləcək mətn yoxdur.", "Нет текста для отправки."],
  pasteTyping: ["The device is typing the text…", "Cihaz mətni yazır…", "Устройство печатает текст…"],
  pasteDone: ["The text was typed on the device.", "Mətn cihazda yazıldı.", "Текст напечатан на устройстве."],
  copyAsking: ["Reading the device's clipboard…", "Cihazın mübadilə buferi oxunur…", "Читаем буфер обмена устройства…"],
  copyReady: [
    "This is the text on the device's clipboard. The device's clipboard stays as it is.",
    "Bu, cihazın mübadilə buferindəki mətndir. Cihazın mübadilə buferi dəyişmir.",
    "Это текст из буфера обмена устройства. Буфер обмена устройства не меняется.",
  ],
  copyCut: [
    "The device's clipboard holds more text. Here are its first {n} characters.",
    "Cihazın mübadilə buferində daha çox mətn var. Burada onun ilk {n} simvolu göstərilir.",
    "В буфере обмена устройства больше текста. Здесь первые {n} символов.",
  ],
  copyEmpty: ["The device's clipboard has no text.", "Cihazın mübadilə buferində mətn yoxdur.", "В буфере обмена устройства нет текста."],
  copyUnsupported: [
    "This device cannot read its clipboard here, for example on Wayland.",
    "Bu cihaz burada mübadilə buferini oxuya bilmir, məsələn, Wayland-də.",
    "Это устройство не может здесь прочитать буфер обмена, например в Wayland.",
  ],
  pasteUnsupported: [
    "This device cannot type a text this way here.",
    "Bu cihaz burada mətni bu üsulla yaza bilmir.",
    "Это устройство не может здесь напечатать текст таким способом.",
  ],
  textOldHelper: [
    "The desktop helper on the device is too old. Send /update to the device, then open the screen again.",
    "Cihazdakı masaüstü köməkçisi köhnədir. Cihaza /update göndərin, sonra ekranı yenidən açın.",
    "Помощник рабочего стола на устройстве устарел. Отправьте устройству /update и откройте экран снова.",
  ],
  textFailed: ["The device could not do it. Try again.", "Cihaz bunu edə bilmədi. Yenidən cəhd edin.", "Устройство не смогло это сделать. Попробуйте ещё раз."],
  textNoAnswer: ["The device did not answer. Try again.", "Cihaz cavab vermədi. Yenidən cəhd edin.", "Устройство не ответило. Попробуйте ещё раз."],
  copySelected: [
    "The text is selected. Copy it with your phone's menu.",
    "Mətn seçildi. Onu telefonunuzun menyusu ilə kopyalayın.",
    "Текст выделен. Скопируйте его через меню телефона.",
  ],
  modeControl: ["Control", "İdarəetmə", "Управление"],
  modeView: ["View only", "Yalnız baxış", "Только просмотр"],
  noScreenSession: ["the bot gave no screen session", "bot ekran sessiyası açmadı", "бот не дал сеанс экрана"],
  askingDevice: ["Asking the device…", "Cihazdan soruşulur…", "Запрос к устройству…"],
  botConnEnded: ["The connection to the bot ended.", "Botla əlaqə kəsildi.", "Соединение с ботом прервалось."],
  screenStopped: ["The screen stopped: {why}.", "Ekran yayımı dayandı: {why}.", "Экран остановился: {why}."],
  sessionEnded: ["The session ended.", "Sessiya bitdi.", "Сеанс завершён."],
  waitingPicture: ["Connected. Waiting for the picture…", "Qoşuldu. Görüntü gözlənilir…", "Подключено. Ждём картинку…"],
  connecting: ["Connecting…", "Qoşulur…", "Подключение…"],
  noChanges: ["no changes", "dəyişiklik yoxdur", "без изменений"],
  switching: ["Switching the screen…", "Ekran dəyişdirilir…", "Переключение экрана…"],
  macNoPicture: [
    "No picture from the Mac yet. On the Mac, turn on devicemesh-desktop in System Settings, Privacy & Security, Screen Recording, then press Stop and open the screen again.",
    "Mac-dən hələ görüntü gəlmir. Mac-də System Settings > Privacy & Security > Screen Recording bölməsində devicemesh-desktop proqramını aktiv edin, sonra “Dayandır” düyməsinə basıb ekranı yenidən açın.",
    "С Mac пока нет картинки. На Mac включите devicemesh-desktop в System Settings, Privacy & Security, Screen Recording, затем нажмите Стоп и откройте экран снова.",
  ],
  tooMuchInput: ["Too much input at once; slow down a little.", "Eyni anda çox əmr göndərilir. Bir az yavaş edin.", "Слишком много ввода сразу; помедленнее."],
  clickNothing: [
    "Nothing changed after the click. If clicks do nothing, turn on devicemesh-desktop under Accessibility in System Settings > Privacy & Security on the Mac.",
    "Klikdən sonra heç nə dəyişmədi. Kliklər işləmirsə, Mac-də System Settings > Privacy & Security bölməsində Accessibility siyahısında devicemesh-desktop proqramını aktiv edin.",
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
