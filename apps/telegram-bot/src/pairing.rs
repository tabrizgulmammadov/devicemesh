//! Pairing requests (QR pairing, crate::join), approve and delete (ADR 0004).

use crate::i18n::Lang;
use crate::registry::AuthState;
use crate::{Bot, BotError, Record, mac_screen_note};
use devicemesh_protocol::{CommandId, DeviceId, Op, OpResult, OpState, PairRequest, VerifyingKey};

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

impl Bot {
    /// `/pair` and the page's Pair: the QR steps, or what this bot lacks to pair
    /// ([`Bot::pairing_gap`]). Pairing by code left with mail in 1.5.0.
    pub(crate) fn open_pairing(&mut self, _now_ms: u64) -> Result<String, BotError> {
        let l = self.lang();
        if let Some(gap) = self.pairing_gap() {
            return Ok(if self.guest {
                cannot_pair_here(l).into()
            } else {
                pairing_gap_text(gap, l).into()
            });
        }
        let api_url = self.join_url.as_deref().unwrap_or_default();
        Ok(pair_text(api_url, l))
    }

    /// What this bot lacks to pair devices, if anything: a relay (devices report and pair only
    /// through it), then a live page (the QR pairing API).
    pub fn pairing_gap(&self) -> Option<PairingGap> {
        if self.relay_text().is_none() {
            Some(PairingGap::NoRelay)
        } else if self.join_url.is_none() {
            Some(PairingGap::NoLivePage)
        } else {
            None
        }
    }

    /// For tests only: the controller key a new device pins now ([`Bot::pair_for_tests`]).
    #[doc(hidden)]
    pub fn pairing_key_for_tests(&self) -> VerifyingKey {
        self.pairing_controller()
    }

    /// For tests only: add `req` as a pending device, the way QR pairing does
    /// ([`Bot::take_device`]), with the key a new device pins now. Sends no text.
    #[doc(hidden)]
    pub fn pair_for_tests(
        &mut self,
        req: &PairRequest,
        now_ms: u64,
    ) -> Result<Result<VerifyingKey, String>, BotError> {
        let controller = self.pairing_controller();
        Ok(self
            .take_device(req, &controller, now_ms)?
            .map(|()| controller))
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
        if self.guest
            && self.state.registry.devices().count() >= crate::GUEST_MAX_DEVICES
            && !self
                .state
                .registry
                .devices()
                .any(|d| d.device_id == req.device_id)
        {
            return Ok(Err(format!(
                "a setup on someone else's bot takes at most {} devices",
                crate::GUEST_MAX_DEVICES
            )));
        }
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
            "Silmək üçün tam Device ID göndərin. Kompüter şəbəkədədirsə, o da bu qoşulmanı \
             unudacaq və onu adi devicemesh-pair əmri ilə yenidən qoşmaq olacaq:",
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
                     bir azdan bəlli olacaq (30 saniyəyədək).",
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
                 və ya başqa Telegram hesabı ilə) kompüterdə bu əmri işlədin: {unix}\nWindows-da \
                 PowerShell-i administrator kimi açıb bu əmri işlədin: {windows}",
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
                " Kompüter bu qoşulmanı unutduğunu təsdiqləmədi (ola bilsin, şəbəkədə deyil və ya \
                 köhnə agentlə işləyir), ona görə qoşulma onda hələ saxlanılır.",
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
             Windows, in PowerShell as administrator: {windows}",
            "{name} botdan silindi. Onu artıq buradan idarə etmək olmaz.{held} Bu kompüteri \
             yenidən qoşmaq üçün (burada və ya başqa Telegram hesabı ilə) kompüterdə bu əmri \
             işlədin: {unix}\nWindows-da PowerShell-i administrator kimi açıb bu əmri işlədin: \
             {windows}",
            "{name} удалено из бота. Управлять им отсюда больше нельзя.{held} Чтобы снова подключить \
             этот компьютер, здесь или с другим аккаунтом Telegram, выполните на нём: {unix}\n\
             Windows, в PowerShell от имени администратора: {windows}",
        ))
    }

    /// The pair commands for a computer without a pairing: QR pairing with this bot's address,
    /// or without one where the bot has no live page.
    fn pair_again_commands(&self) -> (String, String) {
        match self.join_url.as_deref() {
            Some(api_url) => {
                let c = crate::join::pair_commands(api_url);
                (c.windows, c.unix)
            }
            None => (
                r#"powershell -ExecutionPolicy Bypass -File "C:\Program Files\DeviceMesh\devicemesh-pair.ps1""#
                    .into(),
                "sudo devicemesh-pair".into(),
            ),
        }
    }

    /// The pair commands that give a paired computer a new identity and pair it again
    /// (`--reset`).
    fn reset_commands(&self) -> (String, String) {
        let (windows, unix) = self.pair_again_commands();
        (format!("{windows} -Reset"), format!("{unix} --reset"))
    }
}

/// What a bot lacks to pair devices ([`Bot::pairing_gap`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairingGap {
    NoRelay,
    NoLivePage,
}

/// The owner's note for a [`PairingGap`]: at start, and as the `/pair` reply.
pub fn pairing_gap_text(gap: PairingGap, l: Lang) -> &'static str {
    match gap {
        PairingGap::NoRelay => ts!(
            l,
            "This bot has no relay, so devices cannot pair or report. Set relay_url in \
             config.toml and restart.",
            "Bu botda relay yoxdur, ona görə cihazlar nə qoşula, nə də məlumat göndərə bilər. \
             config.toml faylında relay_url dəyərini yazın və botu yenidən başladın.",
            "У этого бота нет ретранслятора, поэтому устройства не могут ни подключиться, ни \
             сообщать о себе. Укажите relay_url в config.toml и перезапустите бота.",
        ),
        PairingGap::NoLivePage => ts!(
            l,
            "This bot has no live page, so new devices cannot pair. Set api_url and api_listen \
             in config.toml and restart.",
            "Bu botun canlı səhifəsi yoxdur, ona görə yeni cihazlar qoşula bilməz. config.toml \
             faylında api_url və api_listen dəyərlərini yazın və botu yenidən başladın.",
            "У этого бота нет живой страницы, поэтому новые устройства не могут подключиться. \
             Укажите api_url и api_listen в config.toml и перезапустите бота.",
        ),
    }
}

/// The `/pair` reply of another account's setup when the host cannot pair.
pub fn cannot_pair_here(l: Lang) -> &'static str {
    ts!(
        l,
        "This bot cannot pair devices right now. Ask the person who runs it.",
        "Bu bot hazırda cihaz qoşa bilmir. Botu işlədən şəxsə müraciət edin.",
        "Этот бот сейчас не может подключать устройства. Спросите того, кто его запускает.",
    )
}

/// The `/pair` text: QR pairing, with agent 1.4.0 or newer.
fn pair_text(api_url: &str, l: Lang) -> String {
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
         If macOS does not open the .pkg (\"Not Opened\"): press Done, then in System Settings > \
         Privacy & Security press Open Anyway.\n\
         An older agent cannot pair: install the latest release first.",
        "Yeni cihazı qoşun (agent 1.4.0 və ya daha yeni versiya):\n1. Cihazda: Windows-da \
         DeviceMesh quraşdırma proqramını işlədin; son səhifədə \"Pair this device now\" seçimini \
         işarəli saxlayın və Finish düyməsinə basın (sonradan: {windows}). macOS və Linux-da \
         Terminal-da bu əmri işlədin: {unix}\n2. Kompüterdə QR kod görünəcək. Onu telefonun \
         kamerası ilə skan edin: Telegram açılacaq və 6 rəqəmli kod göstərəcək.\n3. Həmin kodu \
         kompüterdə daxil edin. Cihaz dərhal qoşulacaq.\nmacOS .pkg faylını açmasa (\"Not \
         Opened\"): Done düyməsinə, sonra System Settings > Privacy & Security bölməsində Open \
         Anyway düyməsinə basın.\nKöhnə agent qoşula bilməz: əvvəlcə son buraxılışı quraşdırın.",
        "Подключите новое устройство (агент 1.4.0 или новее):\n\
         1. На устройстве: Windows: запустите установку DeviceMesh; на её последней странице \
         оставьте отмеченным \"Pair this device now\" и нажмите Finish (позже: {windows}). \
         macOS, Linux: в Терминале выполните {unix}\n\
         2. На компьютере появится QR-код. Отсканируйте его камерой телефона: откроется \
         Telegram и покажет 6-значный код.\n\
         3. Введите этот код на компьютере. Устройство подключится сразу.\n\
         Если macOS не открывает .pkg (\"Not Opened\"): нажмите Done, затем в System Settings > \
         Privacy & Security нажмите Open Anyway.\n\
         Старый агент подключиться не может: сначала установите последний выпуск.",
    )
}
