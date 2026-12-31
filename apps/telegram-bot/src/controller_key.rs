//! Device key rotation and the controller key change (ADR 0019), and the keys that sign viewer
//! links (threat T31).

use crate::{Bot, BotError, Record, dial};
use devicemesh_protocol::{
    DeviceId, KeyRotation, SigningKey, VerifyingKey, fingerprint, key_from_text, key_to_text,
};

impl Bot {
    /// A device reports a new key, in a result or a `KEY_ROTATED` email, signed by its current key.
    /// It changes the key only if this bot journaled the `rotate_key` command and the proof of the
    /// new key holds (ADR 0019). None: already applied.
    pub fn key_rotated(
        &mut self,
        device: DeviceId,
        rotation: &KeyRotation,
        seq: u64,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        let name = self.name(device);
        let l = self.lang();
        let Some(rec) = self.state.registry.get(device) else {
            return Ok(None);
        };
        if rec.public_key == rotation.new_key {
            return Ok(None);
        }
        if self.rotations.get(&rotation.command_id) != Some(&device) {
            return Ok(Some(t!(
                l,
                "Security note: {name} reports a new key, but this bot did not ask for one. \
                 Nothing changed. If you did not start a key rotation, delete the device and pair it again.",
                "Təhlükəsizlik qeydi: {name} yeni açarı olduğunu bildirir, amma bot yeni açar \
                 istəməyib. Heç nə dəyişmədi. Açarın dəyişdirilməsini siz başlatmamısınızsa, \
                 cihazı silin və yenidən qoşun.",
                "Замечание о безопасности: {name} сообщает о новом ключе, но бот его не запрашивал. \
                 Ничего не изменилось. Если вы не начинали смену ключа, удалите устройство и подключите заново.",
            )));
        }
        let checked = key_from_text(&rec.public_key)
            .and_then(|old| rotation.verify(device, &old))
            .map_err(|e| e.to_string());
        let new = match checked {
            Ok(new) => new,
            Err(e) => {
                return Ok(Some(t!(
                    l,
                    "Security note: {name} sent a new key that does not verify ({e}). Nothing changed.",
                    "Təhlükəsizlik qeydi: {name} yoxlamadan keçməyən yeni bir açar göndərdi ({e}). \
                        Heç nə dəyişmədi.",
                    "Замечание о безопасности: {name} прислало новый ключ, который не проходит проверку ({e}). Ничего не изменилось.",
                )));
            }
        };
        self.journal.append(&Record::KeyRotated {
            device_id: device,
            rotation: Box::new(rotation.clone()),
            seq,
            at: now_ms,
        })?;
        self.state
            .registry
            .rotate_key(device, rotation, seq)
            .map_err(BotError::Usage)?;
        self.rotations.remove(&rotation.command_id);
        self.state.save(&self.paths)?;
        let print = fingerprint(&new);
        Ok(Some(t!(
            l,
            "{name} has a new key. Fingerprint: {print}\n\
             The Device ID and the history stay. To check, run `devicemesh-agent id` on the device.",
            "{name} cihazının yeni açarı var. Barmaq izi: {print}\nDevice ID və tarixçə \
             saxlanılıb. Yoxlamaq üçün cihazda `devicemesh-agent id` əmrini işlədin.",
            "У {name} новый ключ. Отпечаток: {print}\n\
             Device ID и история сохранены. Для проверки выполните на устройстве `devicemesh-agent id`.",
        )))
    }

    /// The controller keys: the current one, and the new one while a change is open (ADR 0019).
    pub fn controller_keys(&self) -> (VerifyingKey, Option<VerifyingKey>) {
        (self.controller_key, self.new_controller)
    }

    /// Give the bot the controller signing keys of the secret file, so it can sign viewer links
    /// (threat T31). It signs with the current controller key; after a controller key change
    /// ends, the new key is current, so pass both while a change is open.
    pub fn set_link_keys(&mut self, keys: Vec<SigningKey>) {
        self.link_keys = keys;
    }

    /// The key that signs viewer links: the current controller key, if the caller gave it.
    pub(crate) fn link_key(&self) -> Option<&SigningKey> {
        self.link_keys
            .iter()
            .find(|k| k.verifying_key() == self.controller_key)
    }

    pub(crate) fn controller_switched_to(
        &mut self,
        device_id: DeviceId,
        key: &VerifyingKey,
        now_ms: u64,
    ) -> Result<(), BotError> {
        let public_key = key_to_text(key);
        self.journal.append(&Record::ControllerKeySwitched {
            device_id,
            public_key: public_key.clone(),
            at: now_ms,
        })?;
        self.state
            .registry
            .set_controller_key(device_id, &public_key)
            .map_err(BotError::Usage)?;
        self.state.save(&self.paths)
    }

    /// The outcome of moving `device` to the new controller key before its dial (ADR 0019).
    /// A note for the owner the first time a device fails at this bot run.
    pub fn controller_switched(
        &mut self,
        device: DeviceId,
        outcome: Result<(), dial::DialError>,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        let Some(new) = self.new_controller else {
            return Ok(None);
        };
        match outcome {
            Ok(()) => {
                self.switch_failed.remove(&device);
                self.controller_switched_to(device, &new, now_ms)?;
                Ok(None)
            }
            Err(e) if self.switch_failed.insert(device) => {
                let name = self.name(device);
                Ok(Some(t!(
                    self.lang(),
                    "{name} did not take the new controller key ({e}). The command used the old \
                     key. I try again at the next command.",
                    "{name} yeni idarəçi açarını qəbul etmədi ({e}). Əmr köhnə açarla göndərildi. \
                     Növbəti əmrdə yenidən cəhd edəcəyəm.",
                    "{name} не принял новый ключ контроллера ({e}). Команда ушла со старым \
                     ключом. Я попробую снова при следующей команде.",
                )))
            }
            Err(_) => Ok(None),
        }
    }

    /// Devices that still pin the old controller key while a change is open: pending and active.
    pub fn on_old_controller_key(&self) -> Vec<DeviceId> {
        let Some(new) = self.new_controller else {
            return Vec::new();
        };
        let new = key_to_text(&new);
        self.state
            .registry
            .devices()
            .filter(|d| d.controller_key.as_ref() != Some(&new))
            .map(|d| d.device_id)
            .collect()
    }

    /// True while a controller key change is open and no device pins the old key.
    pub fn controller_change_complete(&self) -> bool {
        self.new_controller.is_some() && self.on_old_controller_key().is_empty()
    }

    /// `rotate-controller-key`: journal the new key (ADR 0019). The secret file holds it already.
    pub fn start_controller_change(
        &mut self,
        new: &VerifyingKey,
        now_ms: u64,
    ) -> Result<(), BotError> {
        if self.new_controller.is_some() {
            return Err(BotError::Usage(
                "a controller key change is already open; run `rotate-controller-key --finish` to end it"
                    .into(),
            ));
        }
        self.journal.append(&Record::ControllerRotationStarted {
            new_public_key: key_to_text(new),
            at: now_ms,
        })?;
        self.new_controller = Some(*new);
        Ok(())
    }

    /// End the change: the new key becomes the controller key. Devices that still pin the old
    /// key are listed in the journal and returned: the bot can no longer reach them.
    /// The caller then drops the old key from the secret file.
    pub fn finish_controller_change(&mut self, now_ms: u64) -> Result<Vec<DeviceId>, BotError> {
        let Some(new) = self.new_controller else {
            return Err(BotError::Usage("no controller key change is open".into()));
        };
        let stranded = self.on_old_controller_key();
        let old_public_key = key_to_text(&self.controller_key);
        self.journal.append(&Record::ControllerRotationFinished {
            old_public_key: old_public_key.clone(),
            new_public_key: key_to_text(&new),
            stranded: stranded.clone(),
            at: now_ms,
        })?;
        for id in &stranded {
            self.state
                .registry
                .set_controller_key(*id, &old_public_key)
                .map_err(BotError::Usage)?;
        }
        self.state.save(&self.paths)?;
        self.controller_key = new;
        self.new_controller = None;
        Ok(stranded)
    }
}
