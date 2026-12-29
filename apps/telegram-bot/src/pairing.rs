//! Pairing codes, pairing requests, approve and delete (ADR 0004).

use crate::i18n::Lang;
use crate::registry::AuthState;
use crate::text::shown;
use crate::{Bot, BotError, Keys, PAIRING_TTL_MS, Record, mac_screen_note};
use devicemesh_protocol::Error as ProtocolError;
use devicemesh_protocol::{
    CommandId, DeviceId, Envelope, Op, OpResult, OpState, PairRequest, PairingCode, PairingId,
    VerifyingKey, fingerprint, key_from_text, random_bytes,
};

/// What the computer did with its own pairing before its delete.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Forgot {
    /// A pending device: not asked.
    NotAsked,
    /// The agent answered `unpair`: it deleted its pairing.
    Yes,
    /// No answer, a refusal, or an older agent: the computer still holds its pairing.
    No,
}

/// The reply when an approve finds no pending device with that Device ID.
pub(crate) fn no_pending(l: Lang) -> &'static str {
    ts!(
        l,
        "No pending device has this Device ID. Send /devices to see them.",
        "Bu Device ID ilə təsdiq gözləyən cihaz yoxdur. Görmək üçün /devices göndərin.",
        "Нет ожидающего устройства с таким Device ID. Отправьте /devices, чтобы увидеть их.",
    )
}

/// The note when a pairing request reaches this mailbox but no open code of this chat matches
/// it. The request came from the mailbox itself (the search reads only mail from it), so whoever
/// sent it has the mailbox; the note names nothing from the request.
pub fn unmatched_pair(l: Lang) -> &'static str {
    ts!(
        l,
        "A pairing request reached this mailbox, but no open code of this chat matches it. \
         Its code may come from another Telegram account or chat, be used already, or be older \
         than the bot's last restart. Send /pair here, then run the pair command on the device \
         again with this chat's Gmail.",
        "Bu poçt qutusuna qoşulma sorğusu gəldi, amma bu çatın açıq kodlarından heç biri ona \
         uyğun gəlmir. Kod başqa Telegram hesabından və ya çatdan ola, artıq işlədilə və ya \
         botun son yenidən başlamasından köhnə ola bilər. Burada /pair göndərin, sonra cihazda \
         qoşulma əmrini bu çatın Gmail-i ilə yenidən işlədin.",
        "В этот почтовый ящик пришёл запрос на подключение, но ни один открытый код этого чата \
         ему не подходит. Код может быть из другого аккаунта Telegram или чата, уже \
         использован или старше последнего перезапуска бота. Отправьте здесь /pair и снова \
         запустите команду подключения на устройстве с Gmail этого чата.",
    )
}

impl Bot {
    /// The reply with the newest pairing code went out as this message.
    pub fn code_sent(&mut self, chat: i64, message_id: i64) {
        if let Some(c) = self.pairing.last() {
            self.code_messages.push((c.pairing_id, chat, message_id));
        }
    }

    /// Messages that show a code that no longer works (used or expired), to delete once.
    pub fn take_closed_codes(&mut self, now_ms: u64) -> Vec<(i64, i64)> {
        let open = |id: &PairingId| {
            self.pairing
                .iter()
                .any(|c| c.pairing_id == *id && c.expires_at >= now_ms)
        };
        let (keep, closed): (Vec<_>, Vec<_>) = std::mem::take(&mut self.code_messages)
            .into_iter()
            .partition(|(id, ..)| open(id));
        self.code_messages = keep;
        closed
            .into_iter()
            .map(|(_, chat, msg)| (chat, msg))
            .collect()
    }

    pub(crate) fn open_pairing(&mut self, now_ms: u64) -> Result<String, BotError> {
        self.pairing.retain(|c| c.expires_at >= now_ms);
        // Mail is off (crate::mailoff): a code would come back by mail, so only QR pairing works.
        if self.mail_off
            && let Some(api_url) = self.join_url.as_deref()
        {
            return Ok(mailfree_pair_text(api_url, self.lang()));
        }
        let code = PairingCode {
            pairing_id: PairingId::new(),
            secret: random_bytes()?,
            owner_id: self.owner_id,
            // A new device gets the new key at once while a change is open (ADR 0019).
            controller_key: self.new_controller.unwrap_or(self.controller_key),
            expires_at: now_ms + PAIRING_TTL_MS,
            // With a relay the code is dm2- and the device starts on it (ADR 0032).
            relay_url: self.relay_text(),
        };
        let encoded = code.encode();
        let l = self.lang();
        let mailbox = self.mailbox.as_deref().unwrap_or(ts!(
            l,
            "the Gmail address of this bot",
            "bu botun Gmail ünvanı",
            "адрес Gmail этого бота",
        ));
        let text = match self.join_url.as_deref() {
            Some(api_url) => join_pair_text(&encoded, mailbox, api_url, l),
            None => code_pair_text(&encoded, mailbox, l),
        };
        self.pairing.push(code);
        self.keys = Keys::Copy(encoded);
        Ok(text)
    }

    /// Pairing path (ADR 0004): a `PAIR_REQUEST` that matches an open code adds
    /// the device as pending and closes the code. `Ok(Ok(text))` is for the owner: the
    /// message that asks to approve, or why a request with a correct MAC was refused, once
    /// per code. `Ok(Err(reason))` is only logged, so mail from someone without a code
    /// cannot reach the owner.
    pub fn accept_pair(
        &mut self,
        env: &Envelope,
        now_ms: u64,
    ) -> Result<Result<String, String>, BotError> {
        let Some((i, checked)) = self.pairing.iter().enumerate().find_map(|(i, c)| {
            match c.verify_request(env, now_ms) {
                Err(ProtocolError::PairingExpired) => Some((i, None)),
                r => Some((i, Some(r.ok()?))),
            }
        }) else {
            return Ok(Err(
                "no pairing code of this bot process matches (wrong MAC, used, or the bot restarted)"
                    .into(),
            ));
        };
        let code_key = self.pairing.remove(i).controller_key;
        self.keys = Keys::App;
        let l = self.lang();
        let Some(req) = checked else {
            return Ok(Ok(ts!(
                l,
                "A pairing request came after its code expired. I read mail every 2 minutes. \
                 Get a new code, then run the pair command on the device again.",
                "Qoşulma sorğusu kodun vaxtı bitəndən sonra gəldi. Poçtu hər 2 dəqiqədən bir oxuyuram. \
                 Yeni kod alın, sonra cihazda qoşulma əmrini yenidən işlədin.",
                "Запрос на подключение пришёл после истечения кода. Я читаю почту каждые 2 минуты. \
                 Получите новый код и снова запустите команду подключения на устройстве.",
            )
            .into()));
        };
        let alias = shown(&req.alias);
        let refused = |why: String| {
            Ok(Ok(t!(
                l,
                "Pairing request from {alias} refused: {why}. Send /devices to see the known devices.",
                "{alias} cihazının qoşulma sorğusu rədd edildi: {why}. Məlum cihazlar üçün /devices göndərin.",
                "Запрос на подключение от {alias} отклонён: {why}. Отправьте /devices, чтобы увидеть известные устройства.",
            )))
        };
        let print = match key_from_text(&req.device_public_key) {
            Ok(k) => fingerprint(&k),
            Err(e) => return refused(e.to_string()),
        };
        if let Err(e) = self.take_device(&req, &code_key, now_ms)? {
            return refused(e);
        }
        let id = req.device_id;
        let (alias, os) = (shown(&req.alias), shown(&req.os));
        let open = crate::open_app(self.live_page.is_some(), l);
        Ok(Ok(t!(
            l,
            "Pairing request\nDevice: {alias} ({os})\nDevice ID: {id}\nFingerprint: {print}\n\n\
             To check it, {open}. Compare the fingerprint with the one on the device screen, \
             then tap Approve, or Reject if they differ.\n\
             Without the app, send:\n/approve {id}\nor\n/delete {id}",
            "Qoşulma sorğusu\nCihaz: {alias} ({os})\nDevice ID: {id}\nBarmaq izi: {print}\n\n\
             Yoxlamaq üçün {open}. Barmaq izini cihazın ekranındakı ilə müqayisə edin, \
             sonra Təsdiqlə, fərqlidirsə Rədd et düyməsinə basın.\n\
             Tətbiqsiz bunu göndərin:\n/approve {id}\nvə ya\n/delete {id}",
            "Запрос на подключение\nУстройство: {alias} ({os})\nDevice ID: {id}\nОтпечаток: {print}\n\n\
             Чтобы проверить, {open}. Сравните отпечаток с тем, что на экране устройства, \
             затем нажмите Одобрить, или Отклонить, если они различаются.\n\
             Без приложения отправьте:\n/approve {id}\nили\n/delete {id}",
        )))
    }

    /// The steps of every pairing once the request is known to be the owner's (a pairing
    /// request with the right MAC, or a join with the right code): the device becomes pending,
    /// the journal holds it, and a device that got the new controller key during a change pins
    /// it (ADR 0019). `Ok(Err(why))`: the registry refused it, nothing changed.
    pub(crate) fn take_device(
        &mut self,
        req: &PairRequest,
        controller: &VerifyingKey,
        now_ms: u64,
    ) -> Result<Result<(), String>, BotError> {
        if let Err(e) = self.state.registry.add_pending(req) {
            return Ok(Err(e));
        }
        self.journal.append(&Record::DevicePending {
            request: Box::new(req.clone()),
            at: now_ms,
        })?;
        if *controller != self.controller_key {
            self.controller_switched_to(req.device_id, controller, now_ms)?;
        }
        Ok(Ok(()))
    }

    /// A device by its full Device ID, so a similar alias can never be approved or deleted by mistake.
    pub(crate) fn find(&self, arg: &str, auth: impl Fn(AuthState) -> bool) -> Option<DeviceId> {
        let arg = arg.to_ascii_lowercase();
        self.state
            .registry
            .devices()
            .find(|d| d.device_id.to_string() == arg && auth(d.auth))
            .map(|d| d.device_id)
    }

    /// `/approve ID`: the text must be the full Device ID of a pending device.
    pub(crate) fn approve_command(&mut self, arg: &str, now_ms: u64) -> Result<String, BotError> {
        let id = self.find(arg, |a| a == AuthState::Pending);
        match id.map(|id| self.approve(id, now_ms)).transpose()? {
            Some(Some(reply)) => Ok(reply),
            _ => Ok(no_pending(self.lang()).into()),
        }
    }

    /// Approve a pending device. `None`: the device is not pending (or not known), nothing changed.
    pub(crate) fn approve(
        &mut self,
        id: DeviceId,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        if self.auth(id) != Some(AuthState::Pending) {
            return Ok(None);
        }
        self.journal.append(&Record::DeviceApproved {
            device_id: id,
            at: now_ms,
        })?;
        self.state
            .registry
            .approve(id, now_ms)
            .map_err(BotError::Usage)?;
        self.state.save(&self.paths)?;
        let l = self.lang();
        let note = if self.on_mac(id) {
            mac_screen_note(l)
        } else {
            ""
        };
        let name = self.name(id);
        Ok(Some(t!(
            l,
            "Approved {name}.{note}",
            "{name} təsdiqləndi.{note}",
            "{name} одобрено.{note}",
        )))
    }

    /// `/delete` (and `/revoke`, its older name), two steps: a name gives the full Device ID to
    /// send; the full Device ID deletes.
    pub(crate) fn delete_command(
        &mut self,
        update_id: i64,
        chat_id: i64,
        arg: &str,
        now_ms: u64,
    ) -> Result<String, BotError> {
        if let Some(id) = self.find(arg, |_| true)
            && let Some(reply) = self.delete(update_id, chat_id, id, now_ms)?
        {
            return Ok(reply);
        }
        let found = self.state.registry.resolve(arg);
        let l = self.lang();
        if found.is_empty() {
            return Ok(ts!(
                l,
                "No device matches. Send /devices to see them.",
                "Uyğun cihaz yoxdur. Görmək üçün /devices göndərin.",
                "Подходящих устройств нет. Отправьте /devices, чтобы увидеть их.",
            )
            .into());
        }
        let mut text = String::from(ts!(
            l,
            "To delete, send the full Device ID. A computer that is online also forgets this \
             pairing, so it pairs again with a plain devicemesh-pair:",
            "Silmək üçün tam Device ID göndərin. Şəbəkədə olan kompüter bu qoşulmanı da unudur \
             və sadə devicemesh-pair ilə yenidən qoşulur:",
            "Чтобы удалить, отправьте полный Device ID. Компьютер в сети тоже забудет это \
             подключение, и его можно будет снова подключить обычным devicemesh-pair:",
        ));
        for id in found {
            text.push_str(&format!("\n/delete {id}   {}", self.name(id)));
        }
        Ok(text)
    }

    /// Delete a device after the owner confirmed. An approved device is first asked to forget its
    /// pairing (`unpair`, journaled like every command): the record goes when that dial ends, in
    /// every outcome ([`Bot::unpaired`]). A pending one goes at once. Returns the reply; `None`:
    /// the device is not known, nothing changed.
    pub(crate) fn delete(
        &mut self,
        update_id: i64,
        chat_id: i64,
        id: DeviceId,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        match self.auth(id) {
            None => Ok(None),
            Some(AuthState::Pending) => self.delete_now(id, Forgot::NotAsked, now_ms).map(Some),
            Some(AuthState::Authorized) => {
                let l = self.lang();
                let name = self.name(id);
                if self.unpairing.values().any(|d| *d == id) {
                    return Ok(Some(t!(
                        l,
                        "Already deleting {name}: waiting for the computer to answer (up to 30 seconds).",
                        "{name} artıq silinir: kompüterin cavabı gözlənilir (30 saniyəyədək).",
                        "{name} уже удаляется: жду ответа компьютера (до 30 секунд).",
                    )));
                }
                self.queue_dial(update_id, chat_id, Op::Unpair, id, now_ms, false)?;
                if let Some(d) = self.dials.last() {
                    self.unpairing.insert(d.command_id, id);
                }
                Ok(Some(t!(
                    l,
                    "Deleting {name}. First the computer is asked to forget this pairing; the \
                     result comes in a moment (up to 30 seconds).",
                    "{name} silinir. Əvvəlcə kompüterdən bu qoşulmanı unutması istənilir; nəticə \
                     bir azdan gələcək (30 saniyəyədək).",
                    "Удаляю {name}. Сначала компьютер просят забыть это подключение; результат \
                     придёт через несколько секунд (до 30 секунд).",
                )))
            }
        }
    }

    /// The `unpair` dial of a delete ended, or the bot stopped during it (`answer` None): delete the
    /// device now. The journal gets the delete before the command's `CommandDone`, so a stop
    /// between the two still deletes it at the next start. Returns the reply.
    pub(crate) fn unpaired(
        &mut self,
        command_id: CommandId,
        device: DeviceId,
        answer: Option<Result<OpResult, String>>,
        now_ms: u64,
    ) -> Result<String, BotError> {
        self.unpairing.remove(&command_id);
        let forgot = match &answer {
            Some(Ok(r))
                if r.op == Op::Unpair
                    && r.device_id == device
                    && matches!(r.state, OpState::Completed { .. }) =>
            {
                Forgot::Yes
            }
            _ => Forgot::No,
        };
        let text = if self.knows(device) {
            self.delete_now(device, forgot, now_ms)?
        } else {
            String::new()
        };
        self.journal.append(&Record::CommandDone {
            command_id,
            result: answer
                .unwrap_or_else(|| Err("the bot stopped during the dial".into()))
                .map(Box::new),
            at: now_ms,
        })?;
        Ok(text)
    }

    /// Delete a device (or reject a pending one): the journal holds the decision first, then the
    /// device and everything the bot keeps for it go (ADR 0008). Its events then come from an
    /// unknown key, and the same device may pair again with a new code or QR join, here or with
    /// another account. `forgot` says what the computer did with its own pairing.
    fn delete_now(
        &mut self,
        id: DeviceId,
        forgot: Forgot,
        now_ms: u64,
    ) -> Result<String, BotError> {
        let name = self.name(id);
        self.journal.append(&Record::DeviceDeleted {
            device_id: id,
            at: now_ms,
        })?;
        self.state.registry.delete(id).map_err(BotError::Usage)?;
        self.forget(id);
        self.state.save(&self.paths)?;
        let l = self.lang();
        if forgot == Forgot::Yes {
            let (windows, unix) = self.pair_again_commands();
            return Ok(t!(
                l,
                "Deleted {name}. The computer forgot this pairing too. To pair it again, here or \
                 with another Telegram account, run on it: {unix}\n\
                 Windows, in PowerShell as administrator: {windows}",
                "{name} silindi. Kompüter də bu qoşulmanı unutdu. Onu yenidən qoşmaq üçün (burada \
                 və ya başqa Telegram hesabı ilə) kompüterdə bunu işlədin: {unix}\n\
                 Windows-da PowerShell-i administrator kimi açın və bunu işlədin: {windows}",
                "{name} удалено. Компьютер тоже забыл это подключение. Чтобы снова подключить его, \
                 здесь или с другим аккаунтом Telegram, выполните на нём: {unix}\n\
                 Windows, в PowerShell от имени администратора: {windows}",
            ));
        }
        let held = if forgot == Forgot::No {
            ts!(
                l,
                " The computer did not confirm that it forgot this pairing (it may be offline or \
                 run an older agent), so it still holds it.",
                " Kompüter bu qoşulmanı unutduğunu təsdiqləmədi (şəbəkədə olmaya və ya köhnə \
                 agent işlədə bilər), ona görə qoşulma onda hələ qalır.",
                " Компьютер не подтвердил, что забыл это подключение (возможно, он не в сети или \
                 там старый агент), поэтому оно у него ещё осталось.",
            )
        } else {
            ""
        };
        let (windows, unix) = self.reset_commands();
        Ok(t!(
            l,
            "Deleted {name} from the bot. It can no longer be controlled from here.{held} To pair \
             this computer again, here or with another Telegram account, run on it: {unix}\n\
             Windows, in PowerShell as administrator: {windows}\n\
             If the device is lost, also change the mailbox app password.",
            "{name} botdan silindi. Artıq buradan idarə edilə bilməz.{held} Bu kompüteri yenidən \
             qoşmaq üçün (burada və ya başqa Telegram hesabı ilə) kompüterdə bunu işlədin: {unix}\n\
             Windows-da PowerShell-i administrator kimi açın və bunu işlədin: {windows}\n\
             Cihaz itibsə, poçt qutusunun tətbiq şifrəsini də dəyişin.",
            "{name} удалено из бота. Управлять им отсюда больше нельзя.{held} Чтобы снова подключить \
             этот компьютер, здесь или с другим аккаунтом Telegram, выполните на нём: {unix}\n\
             Windows, в PowerShell от имени администратора: {windows}\n\
             Если устройство потеряно, смените также пароль приложения почтового ящика.",
        ))
    }

    /// The pair commands for a computer without a pairing, the way this bot pairs: with QR pairing
    /// in live mode, else with a code.
    fn pair_again_commands(&self) -> (String, String) {
        match self.join_url.as_deref() {
            Some(api_url) => {
                let c = crate::join::pair_commands(api_url);
                (c.windows, c.unix)
            }
            None => (
                r#"powershell -ExecutionPolicy Bypass -File "C:\Program Files\DeviceMesh\devicemesh-pair.ps1" -Code"#
                    .into(),
                "sudo devicemesh-pair --code".into(),
            ),
        }
    }

    /// The pair commands that give a paired computer a new identity and pair it again
    /// (`--reset`), the way this bot pairs: with QR pairing in live mode, else with a code.
    fn reset_commands(&self) -> (String, String) {
        let (windows, unix) = self.pair_again_commands();
        (format!("{windows} -Reset"), format!("{unix} --reset"))
    }
}

/// The `/pair` text without QR pairing: the code and how to use it.
fn code_pair_text(encoded: &str, mailbox: &str, l: Lang) -> String {
    t!(
        l,
        "Pairing code for one new device. It works once, for 10 minutes:\n\n{encoded}\n\n\
         Tap Copy code. Then, on the new device:\n\
         Windows: in PowerShell as administrator, run devicemesh-pair.ps1 -Code from the \
         DeviceMesh folder in Program Files. With a setup before 1.1.7, keep \"Pair this device \
         now\" ticked on its last page and click Finish.\n\
         macOS, Linux: in Terminal, run sudo devicemesh-pair --code (before 1.1.7: sudo \
         devicemesh-pair)\n\
         If macOS does not open the .pkg (\"Not Opened\"): press Done, then in System \
         Settings > Privacy & Security press Open Anyway.\n\n\
         Paste the code when it asks. It also asks for {mailbox} and its app password.\n\n\
         The device shows up here in about 2 minutes. Compare its fingerprint with the one \
         on the device, then approve it.",
        "Bir yeni cihaz üçün qoşulma kodu. Bir dəfə, 10 dəqiqə işləyir:\n\n{encoded}\n\n\
         Kodu kopyala düyməsinə basın. Sonra yeni cihazda:\n\
         Windows: PowerShell-i administrator kimi açın və Program Files-dakı DeviceMesh \
         qovluğundan devicemesh-pair.ps1 -Code işlədin. 1.1.7-dən əvvəlki quraşdırıcıda son \
         səhifədə \"Pair this device now\" işarəli qalsın və Finish-ə basın.\n\
         macOS, Linux: Terminal-da sudo devicemesh-pair --code işlədin (1.1.7-dən əvvəl: sudo \
         devicemesh-pair)\n\
         macOS .pkg-ni açmasa (\"Not Opened\"): Done-a basın, sonra System Settings > \
         Privacy & Security-də Open Anyway-ə basın.\n\n\
         Soruşanda kodu yapışdırın. O, həmçinin {mailbox} və onun tətbiq şifrəsini soruşacaq.\n\n\
         Cihaz təxminən 2 dəqiqəyə burada görünəcək. Barmaq izini cihazdakı ilə müqayisə \
         edin, sonra təsdiqləyin.",
        "Код подключения одного нового устройства. Работает один раз, 10 минут:\n\n{encoded}\n\n\
         Нажмите Копировать код. Затем на новом устройстве:\n\
         Windows: в PowerShell от имени администратора выполните devicemesh-pair.ps1 -Code из \
         папки DeviceMesh в Program Files. В установщике до 1.1.7 оставьте отмеченным \"Pair \
         this device now\" на последней странице и нажмите Finish.\n\
         macOS, Linux: в Терминале выполните sudo devicemesh-pair --code (до 1.1.7: sudo \
         devicemesh-pair)\n\
         Если macOS не открывает .pkg (\"Not Opened\"): нажмите Done, затем в System \
         Settings > Privacy & Security нажмите Open Anyway.\n\n\
         Вставьте код, когда он спросит. Также он спросит {mailbox} и пароль приложения.\n\n\
         Примерно через 2 минуты устройство появится здесь. Сравните его отпечаток с тем, \
         что на устройстве, и одобрите его.",
    )
}

/// The `/pair` text once mail is off: QR pairing only, with agent 1.4.0 or newer.
fn mailfree_pair_text(api_url: &str, l: Lang) -> String {
    let crate::join::PairCommands { windows, unix } = crate::join::pair_commands(api_url);
    t!(
        l,
        "Pair a new device (agent 1.4.0 or newer):\n\
         1. On the device: Windows: run the DeviceMesh setup; on its last page keep \"Pair this \
         device now\" ticked and click Finish (later: {windows}). macOS, Linux: in Terminal, run \
         {unix}\n\
         2. A QR code shows on the computer. Scan it with your phone camera: Telegram opens and \
         shows a 6-digit code.\n\
         3. Type that code on the computer. The device is paired at once.\n\
         Mail is off on this bot, so older agents cannot pair: install the latest release first.",
        "Yeni cihazı qoşun (agent 1.4.0 və ya daha yenisi):\n\
         1. Cihazda: Windows: DeviceMesh quraşdırmasını işlədin; son səhifəsində \"Pair this \
         device now\" işarəli qalsın və Finish-ə basın (sonra: {windows}). macOS, Linux: \
         Terminal-da {unix} işlədin\n\
         2. Kompüterdə QR kod görünəcək. Onu telefon kamerası ilə skan edin: Telegram açılacaq \
         və 6 rəqəmli kod göstərəcək.\n\
         3. Həmin kodu kompüterdə yazın. Cihaz dərhal qoşulacaq.\n\
         Bu botda poçt sönülüdür, ona görə köhnə agentlər qoşula bilməz: əvvəlcə son buraxılışı \
         quraşdırın.",
        "Подключите новое устройство (агент 1.4.0 или новее):\n\
         1. На устройстве: Windows: запустите установку DeviceMesh; на её последней странице \
         оставьте отмеченным \"Pair this device now\" и нажмите Finish (позже: {windows}). \
         macOS, Linux: в Терминале выполните {unix}\n\
         2. На компьютере появится QR-код. Отсканируйте его камерой телефона: откроется \
         Telegram и покажет 6-значный код.\n\
         3. Введите этот код на компьютере. Устройство подключится сразу.\n\
         Почта на этом боте отключена, поэтому старые агенты подключиться не могут: сначала \
         установите последний выпуск.",
    )
}

/// The `/pair` text in live mode (QR pairing): the QR steps first, then the code for agents
/// before QR pairing.
fn join_pair_text(encoded: &str, mailbox: &str, api_url: &str, l: Lang) -> String {
    let crate::join::PairCommands { windows, unix } = crate::join::pair_commands(api_url);
    t!(
        l,
        "Pair a new device:\n\
         1. On the device: Windows: run the DeviceMesh setup; on its last page keep \"Pair this \
         device now\" ticked and click Finish (later: {windows}). macOS, Linux: in Terminal, run \
         {unix}\n\
         2. A QR code shows on the computer. Scan it with your phone camera: Telegram opens and \
         shows a 6-digit code.\n\
         3. Type that code on the computer. The device is paired at once.\n\
         If macOS does not open the .pkg (\"Not Opened\"): press Done, then in System Settings > \
         Privacy & Security press Open Anyway.\n\n\
         Older agent without a QR code? Use this pairing code instead. It works once, for 10 \
         minutes:\n\n{encoded}\n\n\
         Tap Copy code and paste it when the pair command asks (on this release, add --code, \
         Windows -Code). It also asks for {mailbox} and its app password. The device shows up \
         here in about 2 minutes; compare its fingerprint, then approve it.",
        "Yeni cihazı qoşun:\n\
         1. Cihazda: Windows: DeviceMesh quraşdırmasını işlədin; son səhifəsində \"Pair this \
         device now\" işarəli qalsın və Finish-ə basın (sonra: {windows}). macOS, Linux: \
         Terminal-da {unix} işlədin\n\
         2. Kompüterdə QR kod görünəcək. Onu telefon kamerası ilə skan edin: Telegram açılacaq \
         və 6 rəqəmli kod göstərəcək.\n\
         3. Həmin kodu kompüterdə yazın. Cihaz dərhal qoşulacaq.\n\
         macOS .pkg-ni açmasa (\"Not Opened\"): Done-a basın, sonra System Settings > Privacy & \
         Security-də Open Anyway-ə basın.\n\n\
         QR kodu olmayan köhnə agent? Onda bu qoşulma kodundan istifadə edin. Bir dəfə, 10 \
         dəqiqə işləyir:\n\n{encoded}\n\n\
         Kodu kopyala düyməsinə basın və qoşulma əmri soruşanda yapışdırın (bu buraxılışda \
         --code, Windows-da -Code əlavə edin). O, həmçinin {mailbox} və onun tətbiq şifrəsini \
         soruşacaq. Cihaz təxminən 2 dəqiqəyə burada görünəcək; barmaq izini müqayisə edin, \
         sonra təsdiqləyin.",
        "Подключите новое устройство:\n\
         1. На устройстве: Windows: запустите установку DeviceMesh; на её последней странице \
         оставьте отмеченным \"Pair this device now\" и нажмите Finish (позже: {windows}). macOS, \
         Linux: в Терминале выполните {unix}\n\
         2. На компьютере появится QR-код. Отсканируйте его камерой телефона: откроется \
         Telegram и покажет 6-значный код.\n\
         3. Введите этот код на компьютере. Устройство подключится сразу.\n\
         Если macOS не открывает .pkg (\"Not Opened\"): нажмите Done, затем в System Settings > \
         Privacy & Security нажмите Open Anyway.\n\n\
         Старый агент без QR-кода? Тогда используйте этот код подключения. Работает один раз, \
         10 минут:\n\n{encoded}\n\n\
         Нажмите Копировать код и вставьте его, когда команда подключения спросит (в этом \
         выпуске добавьте --code, в Windows -Code). Также она спросит {mailbox} и пароль \
         приложения. Примерно через 2 минуты устройство появится здесь; сравните отпечаток и \
         одобрите его.",
    )
}
