//! The owner's own names and group labels for devices (`/rename`, `/group`), and the update of
//! a whole group (`/update group LABEL X.Y.Z`). Bot-side only: the agent keeps its alias, and
//! the old alias still finds the device.

use crate::registry::{AuthState, DeviceRecord};
use crate::text::{
    MAX_GROUP, MAX_NAME, agent_alias, alias, plain_label, ru_plural, shown, update_arg,
};
use crate::{Bot, BotError, CONFIRM_TTL_MS, Keys};
use devicemesh_protocol::{DeviceId, Op};

/// An open `/update group` question: the label as asked, the version, the devices it named and
/// its expiry. In memory: a bot restart asks again.
pub(crate) struct GroupAsk {
    label: String,
    version: devicemesh_release::Version,
    devices: Vec<DeviceId>,
    expires: u64,
}

impl Bot {
    /// The devices in list order: by group label (A to Z), then the devices without one.
    pub(crate) fn in_list_order(&self) -> Vec<&DeviceRecord> {
        let mut all: Vec<&DeviceRecord> = self.state.registry.devices().collect();
        all.sort_by_key(|d| {
            (
                d.group.is_none(),
                d.group.as_ref().map(|g| g.to_lowercase()),
            )
        });
        all
    }

    /// True if any device has a group label.
    pub(crate) fn has_groups(&self) -> bool {
        self.state.registry.devices().any(|d| d.group.is_some())
    }

    /// `DEVICE REST`, where DEVICE may hold spaces: the longest run of leading words that names
    /// an approved device. Err: the reply that says why not.
    fn device_and_rest(&self, cmd: &str, arg: &str) -> Result<(DeviceId, String), String> {
        let words: Vec<&str> = arg.split_whitespace().collect();
        for k in (1..=words.len()).rev() {
            let part = words[..k].join(" ");
            let named = self.find(&part, |a| a == AuthState::Authorized).is_some()
                || self
                    .state
                    .registry
                    .resolve(&part)
                    .into_iter()
                    .any(|id| self.auth(id) == Some(AuthState::Authorized));
            if named {
                return self
                    .resolve(cmd, &part)
                    .map(|id| (id, words[k..].join(" ")));
            }
        }
        self.resolve(cmd, words.first().copied().unwrap_or_default())
            .map(|id| (id, String::new()))
    }

    /// `/rename DEVICE NEW NAME`, or `/rename DEVICE` to go back to the agent's alias.
    pub(crate) fn rename_command(&mut self, arg: &str) -> Result<String, BotError> {
        if arg.trim().is_empty() {
            return Ok(rename_usage(self.lang()).into());
        }
        match self.device_and_rest("/rename", arg) {
            Ok((id, name)) => self.rename(id, &name),
            Err(why) => Ok(why),
        }
    }

    /// Give `id` the owner's own name, or clear it when `name` is empty. Saved in the state file.
    pub(crate) fn rename(&mut self, id: DeviceId, name: &str) -> Result<String, BotError> {
        let l = self.lang();
        let Some(d) = self.state.registry.get(id) else {
            return Ok(no_device(l).into());
        };
        if d.auth != AuthState::Authorized {
            return Ok(only_approved(l).into());
        }
        let (old, reported) = (alias(d), agent_alias(d));
        if name.trim().is_empty() {
            self.state
                .registry
                .set_name(id, None)
                .map_err(BotError::Usage)?;
            self.state.save(&self.paths)?;
            self.sync_settings()?;
            return Ok(t!(
                l,
                "{old} shows the name the device reported again: {reported}.",
                "{old} yenidən cihazın bildirdiyi adla göstərilir: {reported}.",
                "{old} снова показывается под именем, которое сообщило устройство: {reported}.",
            ));
        }
        let Some(new) = plain_label(name, MAX_NAME) else {
            return Ok(t!(
                l,
                "The name was not changed. A name has 1 to {MAX_NAME} characters: letters, \
                 digits, spaces and - _ . ( ) /.",
                "Ad dəyişdirilmədi. Ad 1-{MAX_NAME} simvoldan ibarət olmalıdır: hərflər, \
                 rəqəmlər, boşluq və - _ . ( ) /.",
                "Имя не изменено. В имени от 1 до {MAX_NAME} символов: буквы, цифры, пробелы \
                 и - _ . ( ) /.",
            ));
        };
        let lower = new.to_lowercase();
        let taken = self.state.registry.devices().any(|o| {
            o.device_id != id
                && (alias(o).to_lowercase() == lower || agent_alias(o).to_lowercase() == lower)
        });
        if taken {
            return Ok(t!(
                l,
                "The name was not changed: another device already has the name {new}. Pick \
                 another name.",
                "Ad dəyişdirilmədi: {new} adı artıq başqa cihazdadır. Başqa ad seçin.",
                "Имя не изменено: имя {new} уже есть у другого устройства. Выберите другое.",
            ));
        }
        self.state
            .registry
            .set_name(id, Some(new.clone()))
            .map_err(BotError::Usage)?;
        self.state.save(&self.paths)?;
        self.sync_settings()?;
        Ok(t!(
            l,
            "{old} is now called {new}. The bot shows this name; the device keeps its own. \
             Commands also take the old name {reported}.",
            "{old} cihazının adı indi {new} oldu. Bot bu adı göstərir, cihazın öz adı isə \
             dəyişmir. Əmrlərdə köhnə {reported} adı da işləyir.",
            "{old} теперь называется {new}. Бот показывает это имя, а у устройства остаётся \
             своё. Команды понимают и старое имя {reported}.",
        ))
    }

    /// `/group` lists the groups; `/group DEVICE LABEL` sets one, `/group DEVICE` clears it.
    pub(crate) fn group_command(&mut self, arg: &str) -> Result<String, BotError> {
        if arg.trim().is_empty() {
            return Ok(self.group_list());
        }
        match self.device_and_rest("/group", arg) {
            Ok((id, label)) => self.set_group(id, &label),
            Err(why) => Ok(why),
        }
    }

    fn group_list(&self) -> String {
        let l = self.lang();
        let mut groups: Vec<(String, usize)> = Vec::new();
        for d in self.in_list_order() {
            let Some(g) = &d.group else { continue };
            match groups.last_mut() {
                Some((last, n)) if last.to_lowercase() == g.to_lowercase() => *n += 1,
                _ => groups.push((g.clone(), 1)),
            }
        }
        let list = if groups.is_empty() {
            ts!(l, "none", "heç biri", "нет").to_owned()
        } else {
            groups
                .iter()
                .map(|(g, n)| format!("{} ({n})", shown(g)))
                .collect::<Vec<_>>()
                .join(", ")
        };
        t!(
            l,
            "Groups: {list}.\nSend /group NAME LABEL to put a device in a group, for example \
             /group laptop Home. A label has up to {MAX_GROUP} characters. Send /group NAME alone \
             to take the device out of its group. /update group LABEL X.Y.Z updates every \
             device in a group.",
            "Qruplar: {list}.\nCihazı qrupa salmaq üçün /group AD QRUP göndərin, məsələn: \
             /group laptop Ev. Qrupun adı ən çox {MAX_GROUP} simvol ola bilər. Cihazı qrupdan \
             çıxarmaq üçün yalnız /group AD göndərin. /update group QRUP X.Y.Z qrupdakı bütün \
             cihazları yeniləyir.",
            "Группы: {list}.\nОтправьте /group ИМЯ ГРУППА, чтобы добавить устройство в группу, \
             например /group laptop Дом. В названии группы до {MAX_GROUP} символов. Отправьте \
             только /group ИМЯ, чтобы убрать устройство из группы. /update group ГРУППА X.Y.Z \
             обновляет все устройства группы.",
        )
    }

    /// Put `id` in the group `label`, or take it out when `label` is empty. A label that a group
    /// has already, in another letter case, takes that group's spelling. Saved in the state file.
    pub(crate) fn set_group(&mut self, id: DeviceId, label: &str) -> Result<String, BotError> {
        let l = self.lang();
        let Some(d) = self.state.registry.get(id) else {
            return Ok(no_device(l).into());
        };
        if d.auth != AuthState::Authorized {
            return Ok(only_approved(l).into());
        }
        let name = alias(d);
        if label.trim().is_empty() {
            self.state
                .registry
                .set_group(id, None)
                .map_err(BotError::Usage)?;
            self.state.save(&self.paths)?;
            self.sync_settings()?;
            return Ok(t!(
                l,
                "{name} is in no group now.",
                "{name} artıq heç bir qrupda deyil.",
                "{name} теперь не входит ни в одну группу.",
            ));
        }
        let Some(label) = plain_label(label, MAX_GROUP) else {
            return Ok(t!(
                l,
                "The group was not changed. A group label has 1 to {MAX_GROUP} characters: \
                 letters, digits, spaces and - _ . ( ) /.",
                "Qrup dəyişdirilmədi. Qrupun adı 1-{MAX_GROUP} simvoldan ibarət olmalıdır: \
                 hərflər, rəqəmlər, boşluq və - _ . ( ) /.",
                "Группа не изменена. В названии группы от 1 до {MAX_GROUP} символов: буквы, \
                 цифры, пробелы и - _ . ( ) /.",
            ));
        };
        let label = self
            .state
            .registry
            .in_group(&label)
            .first()
            .and_then(|o| self.state.registry.get(*o))
            .and_then(|o| o.group.clone())
            .unwrap_or(label);
        self.state
            .registry
            .set_group(id, Some(label.clone()))
            .map_err(BotError::Usage)?;
        self.state.save(&self.paths)?;
        self.sync_settings()?;
        Ok(t!(
            l,
            "{name} is in the group {label} now. Lists show it under {label}. \
             /update group {label} X.Y.Z updates every device in the group.",
            "{name} indi {label} qrupundadır. Siyahılarda o, {label} başlığı altında görünür. \
             /update group {label} X.Y.Z qrupdakı bütün cihazları yeniləyir.",
            "{name} теперь в группе {label}. В списках оно показано под {label}. \
             /update group {label} X.Y.Z обновляет все устройства группы.",
        ))
    }

    /// `/update group LABEL X.Y.Z`: one question names every approved device of the group that
    /// does not run that version yet; its confirm, in [`CONFIRM_TTL_MS`], sends the update to
    /// each device it named. Each result comes from [`Bot::finish_dial`].
    pub(crate) fn group_update(
        &mut self,
        update_id: i64,
        chat_id: i64,
        arg: &str,
        now_ms: u64,
    ) -> Result<String, BotError> {
        let l = self.lang();
        let asked = self.group_ask.take();
        let Some((Op::Update(version), rest)) = update_arg(arg) else {
            return Ok(group_update_usage(l).into());
        };
        let (label, confirm) = match rest.strip_suffix(" confirm") {
            Some(label) => (label.trim().to_owned(), true),
            None => (rest.trim().to_owned(), false),
        };
        if confirm
            && let Some(ask) = asked.filter(|a| {
                a.label.to_lowercase() == label.to_lowercase()
                    && a.version == version
                    && now_ms <= a.expires
            })
        {
            let ids: Vec<DeviceId> = ask
                .devices
                .into_iter()
                .filter(|id| self.auth(*id) == Some(AuthState::Authorized))
                .collect();
            for id in &ids {
                self.queue_dial(update_id, chat_id, Op::Update(version), *id, now_ms, false)?;
            }
            let (n, names, label) = (ids.len(), self.names(&ids), ask.label);
            let dev = ru_plural(n, "устройство", "устройства", "устройств");
            return Ok(t!(
                l,
                "Updating {n} devices in {label} to {version}: {names}. Each result comes in its \
                 own message.",
                "{label} qrupundakı {n} cihaz {version} versiyasına yenilənir: {names}. Hər \
                 cihazın nəticəsi ayrıca mesajla gələcək.",
                "Обновляю {n} {dev} группы {label} до {version}: {names}. Результат каждого \
                 придёт отдельным сообщением.",
            ));
        }
        let members: Vec<DeviceId> = self
            .state
            .registry
            .in_group(&label)
            .into_iter()
            .filter(|id| self.auth(*id) == Some(AuthState::Authorized))
            .collect();
        let Some(spelled) = members
            .first()
            .and_then(|id| self.state.registry.get(*id))
            .and_then(|d| d.group.clone())
        else {
            let label = shown(&label);
            return Ok(t!(
                l,
                "No approved device is in the group {label}. /group lists the groups.",
                "{label} qrupunda təsdiqlənmiş cihaz yoxdur. Qrupları /group əmri göstərir.",
                "В группе {label} нет одобренных устройств. Группы показывает /group.",
            ));
        };
        let runs = |id: &DeviceId| {
            self.state
                .registry
                .get(*id)
                .and_then(|d| d.agent_version.as_ref())
                .map(|f| shown(&f.value))
        };
        let target = version.to_string();
        let (done, todo): (Vec<DeviceId>, Vec<DeviceId>) = members
            .into_iter()
            .partition(|id| runs(id).as_deref() == Some(target.as_str()));
        if todo.is_empty() {
            return Ok(t!(
                l,
                "Every device in {spelled} already runs {version}. Nothing was sent.",
                "{spelled} qrupundakı bütün cihazlarda artıq {version} işləyir. Heç nə \
                 göndərilmədi.",
                "Все устройства группы {spelled} уже работают на {version}. Ничего не отправлено.",
            ));
        }
        let unknown = ts!(
            l,
            "unknown version",
            "naməlum versiya",
            "неизвестная версия"
        );
        let mut list = String::new();
        for id in &todo {
            let (name, running) = (self.name(*id), runs(id).unwrap_or_else(|| unknown.into()));
            list.push_str(&format!("\n- {name} ({running})"));
        }
        let skipped = if done.is_empty() {
            String::new()
        } else {
            let names = self.names(&done);
            t!(
                l,
                "\nAlready on {version}, so left out: {names}.",
                "\nArtıq {version} işlədiyi üçün daxil edilmədi: {names}.",
                "\nУже на {version}, поэтому пропущены: {names}.",
            )
        };
        let confirm = format!("/update group {spelled} {version} confirm");
        self.keys = Keys::Commands(vec![confirm.clone()]);
        self.group_ask = Some(GroupAsk {
            label: spelled.clone(),
            version,
            devices: todo.clone(),
            expires: now_ms + CONFIRM_TTL_MS,
        });
        let n = todo.len();
        let dev = ru_plural(n, "устройство", "устройства", "устройств");
        Ok(t!(
            l,
            "Update {n} devices in {spelled} to {version}?{list}{skipped}\n\nEach must be online. \
             Each downloads the signed release, checks it and installs it; its agent restarts. \
             Open apps keep running.\nTo confirm in the next 2 minutes, tap or send:\n{confirm}",
            "{spelled} qrupundakı {n} cihaz {version} versiyasına yenilənsin?{list}{skipped}\n\n\
             Hər cihaz şəbəkədə olmalıdır. Hər biri imzalı buraxılışı yükləyəcək, yoxlayacaq və \
             quraşdıracaq; agenti yenidən başlayacaq. Açıq proqramlar işləməyə davam edəcək.\n\
             Təsdiqləmək üçün 2 dəqiqə ərzində bu əmrə toxunun və ya onu göndərin:\n{confirm}",
            "Обновить {n} {dev} группы {spelled} до {version}?{list}{skipped}\n\nКаждое \
             должно быть в сети. Каждое скачает подписанный выпуск, проверит и установит его; \
             агент перезапустится. Открытые программы продолжат работать.\nЧтобы подтвердить в \
             течение 2 минут, нажмите или отправьте:\n{confirm}",
        ))
    }

    /// The names of these devices, joined with commas.
    pub(crate) fn names(&self, ids: &[DeviceId]) -> String {
        ids.iter()
            .map(|id| self.name(*id))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Drop the open group question if it names `id` (the device left the registry).
    pub(crate) fn forget_in_group_ask(&mut self, id: DeviceId) {
        if let Some(ask) = &mut self.group_ask {
            ask.devices.retain(|d| *d != id);
        }
    }
}

fn rename_usage(l: crate::i18n::Lang) -> &'static str {
    ts!(
        l,
        "Send /rename NAME NEW NAME to give a device your own name, for example /rename \
         DESKTOP-4FJ2 Office PC. A name has up to 32 characters. The bot shows it everywhere; \
         the device keeps its own name. Send /rename NAME alone to go back to the name the \
         device reported.",
        "Cihaza öz adınızı vermək üçün /rename AD YENİ AD göndərin, məsələn: /rename \
         DESKTOP-4FJ2 Ofis PC. Ad ən çox 32 simvol ola bilər. Bot bu adı hər yerdə göstərir, \
         cihazın öz adı isə dəyişmir. Cihazın bildirdiyi ada qayıtmaq üçün yalnız /rename AD \
         göndərin.",
        "Отправьте /rename ИМЯ НОВОЕ ИМЯ, чтобы дать устройству своё имя, например /rename \
         DESKTOP-4FJ2 Офис ПК. В имени до 32 символов. Бот показывает его везде, а у \
         устройства остаётся своё имя. Отправьте только /rename ИМЯ, чтобы вернуть имя, которое \
         сообщило устройство.",
    )
}

fn group_update_usage(l: crate::i18n::Lang) -> &'static str {
    ts!(
        l,
        "Send /update group LABEL X.Y.Z, for example /update group Home 1.9.0. \
         The version is a release in devicemesh-releases.",
        "/update group QRUP X.Y.Z göndərin, məsələn: /update group Ev 1.9.0. Versiya \
         devicemesh-releases-dəki buraxılışlardan biri olmalıdır.",
        "Отправьте /update group ГРУППА X.Y.Z, например /update group Дом 1.9.0. \
         Версия — это выпуск в devicemesh-releases.",
    )
}

fn no_device(l: crate::i18n::Lang) -> &'static str {
    ts!(
        l,
        "This device is not in the list.",
        "Bu cihaz siyahıda yoxdur.",
        "Этого устройства нет в списке."
    )
}

fn only_approved(l: crate::i18n::Lang) -> &'static str {
    ts!(
        l,
        "Only an approved device gets a name or a group.",
        "Ad və ya qrup yalnız təsdiqlənmiş cihaza verilir.",
        "Имя или группу можно дать только одобренному устройству.",
    )
}
