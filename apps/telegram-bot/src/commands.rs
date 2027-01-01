//! Telegram updates: the owner's text commands, and the journaled dial that each command queues.

use crate::registry::{AuthState, DeviceRecord};
use crate::telegram::Update;
use crate::text::{alias, shown, update_arg, update_usage};
use crate::{Bot, BotError, CONFIRM_TTL_MS, Dial, Keys, Record, dial, hash_token};
use devicemesh_protocol::{CommandId, DeviceId, Op, key_from_text};

impl Bot {
    /// The `getUpdates` offset: confirms every update already in the journal.
    pub fn offset(&self) -> Option<i64> {
        self.last_update_id.map(|id| id + 1)
    }

    /// Decide on one update and journal it. Returns a reply `(chat_id, text)`.
    /// An update that is already in the journal is skipped, so a crash before
    /// the offset reached Telegram never acts twice.
    pub fn handle(
        &mut self,
        update: &Update,
        now_ms: u64,
    ) -> Result<Option<(i64, String)>, BotError> {
        if self.last_update_id.is_some_and(|l| update.update_id <= l) {
            return Ok(None);
        }
        let reply = self.decide(update, now_ms)?;
        self.journal.append(&Record::Update {
            update_id: update.update_id,
        })?;
        self.last_update_id = Some(update.update_id);
        self.rotate_if_full()?;
        Ok(reply)
    }

    /// Journal an update that another setup on this host answered, so the read position moves on.
    pub fn pass(&mut self, update_id: i64) -> Result<(), BotError> {
        if self.last_update_id.is_some_and(|l| update_id <= l) {
            return Ok(());
        }
        self.journal.append(&Record::Update { update_id })?;
        self.last_update_id = Some(update_id);
        self.rotate_if_full()
    }

    fn decide(&mut self, update: &Update, now_ms: u64) -> Result<Option<(i64, String)>, BotError> {
        if let Some(q) = &update.callback_query {
            return self.tap(update.update_id, q, now_ms);
        }
        let Some(msg) = &update.message else {
            return Ok(self.ignore());
        };
        let Some(from) = &msg.from else {
            return Ok(self.ignore());
        };
        // Only the private chat with the sender (ADR 0009).
        if msg.chat.kind != "private" || msg.chat.id != from.id {
            return Ok(self.ignore());
        }
        // Until the owner picks one, the chat speaks the language of their Telegram app.
        if self.owner_user == Some(from.id)
            && let Some(code) = &from.language_code
        {
            self.set_lang(crate::i18n::Lang::from_code(code), false)?;
        }
        if let Some(app) = &msg.web_app_data {
            if self.owner_user != Some(from.id) {
                return Ok(self.ignore());
            }
            // Live mode: only the bot's own page acts, through the endpoint (ADR 0035). A
            // keyboard button left from before opens another copy of the page, which must not.
            if self.live_page.is_some() {
                return Ok(Some((msg.chat.id, crate::live_only(self.lang()).into())));
            }
            return self.app_action(update.update_id, msg.chat.id, &app.data, now_ms);
        }
        if let Some(doc) = &msg.document {
            if self.owner_user != Some(from.id) {
                return Ok(self.ignore());
            }
            return Ok(Some((
                msg.chat.id,
                self.chat_file(msg.message_id, doc, now_ms),
            )));
        }
        let Some(text) = &msg.text else {
            return Ok(self.ignore());
        };
        if let Some(token) = text.strip_prefix("/start ")
            && self.start_token_valid(token.trim(), now_ms)
        {
            self.journal.append(&Record::OwnerBound {
                telegram_user_id: from.id,
                at: now_ms,
            })?;
            self.owner_user = Some(from.id);
            self.start = None;
            if let Some(code) = &from.language_code {
                self.set_lang(crate::i18n::Lang::from_code(code), false)?;
            }
            let l = self.lang();
            let next = if self.app {
                crate::app_only(self.live_page.is_some(), l)
            } else {
                ts!(l, "Send /help.", "/help göndərin.", "Отправьте /help.").into()
            };
            let text = t!(
                l,
                "This Telegram account now controls this DeviceMesh bot. {next}",
                "Bu Telegram hesabı indi bu DeviceMesh botunu idarə edir. {next}",
                "Теперь этот аккаунт Telegram управляет этим ботом DeviceMesh. {next}",
            );
            return Ok(Some((msg.chat.id, text)));
        }
        if self.owner_user != Some(from.id) {
            return Ok(self.ignore());
        }
        let text = text.trim();
        let (cmd, arg) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        // Telegram may add the bot name: /pair@devicemesh_home_bot.
        let cmd = cmd.split_once('@').map_or(cmd, |(c, _)| c);
        let op = match cmd {
            "/status" => Some(Op::Status),
            "/uptime" => Some(Op::Uptime),
            "/netdiag" => Some(Op::NetDiag),
            "/publicip" => Some(Op::PublicIp),
            // A read-only command: the reply shows the path (docs/TELEGRAM_INTEGRATION.md).
            "/connect" => Some(Op::Uptime),
            _ => None,
        };
        if let Some(op) = op {
            let reply = self.command(update.update_id, msg.chat.id, op, cmd, arg.trim(), now_ms)?;
            return Ok(reply.map(|t| (msg.chat.id, t)));
        }
        // `/update group LABEL X.Y.Z`: every approved device in the group, after one question.
        if cmd == "/update"
            && let Some(rest) = arg.trim_start().strip_prefix("group ")
        {
            let reply = self.group_update(update.update_id, msg.chat.id, rest, now_ms)?;
            return Ok(Some((msg.chat.id, reply)));
        }
        let power = match cmd {
            "/restart" => Some((Op::Restart, arg.trim().to_owned())),
            "/shutdown" => Some((Op::Shutdown, arg.trim().to_owned())),
            "/rotatekey" => Some((Op::RotateKey, arg.trim().to_owned())),
            "/update" => match update_arg(arg) {
                Some(pair) => Some(pair),
                None => return Ok(Some((msg.chat.id, update_usage(self.lang()).into()))),
            },
            _ => None,
        };
        if let Some((op, arg)) = power {
            let arg = arg.as_str();
            // "/restart <Device ID> confirm" acts only right after the bot asked about this device (T1, T12).
            let asked = self.confirm.take();
            if let Some(id) = arg.strip_suffix(" confirm").map(str::trim)
                && let Some(id) = self.find(id, |a| a == AuthState::Authorized)
                && asked.is_some_and(|(d, o, _, exp)| d == id && o == op && now_ms <= exp)
            {
                self.queue_dial(update.update_id, msg.chat.id, op, id, now_ms, false)?;
                return Ok(None);
            }
            let arg = arg.strip_suffix(" confirm").unwrap_or(arg);
            return Ok(Some((msg.chat.id, self.ask_power(op, cmd, arg, now_ms))));
        }
        let reply = match cmd {
            "/pair" => self.open_pairing(now_ms)?,
            "/approve" => self.approve_command(arg.trim(), now_ms)?,
            // `/revoke` is the older name of `/delete`.
            "/delete" | "/revoke" => {
                self.delete_command(update.update_id, msg.chat.id, arg.trim(), now_ms)?
            }
            "/devices" => self.device_list(),
            "/lang" => {
                self.keys = self.lang_keys();
                self.lang_text()
            }
            "/updatebot" => match self.ask_self_update() {
                Some(text) => text,
                None => return Ok(None),
            },
            "/viewer" => self.viewer_command(arg.trim(), now_ms)?,
            "/watch" => self.watch_command(arg.trim())?,
            "/alert" => self.alert_command(arg.trim())?,
            "/schedule" => self.schedule_command(arg, now_ms)?,
            "/timezone" => self.timezone_command(arg, now_ms)?,
            "/rename" => self.rename_command(arg)?,
            "/group" => self.group_command(arg)?,
            "/files" => {
                match self.files_command(update.update_id, msg.chat.id, arg.trim(), now_ms)? {
                    Some(text) => text,
                    None => return Ok(None),
                }
            }
            "/action" => match self.action_command(update.update_id, msg.chat.id, arg, now_ms)? {
                Some(text) => text,
                None => return Ok(None),
            },
            "/wake" => self.wake_command(update.update_id, msg.chat.id, arg.trim(), now_ms)?,
            "/screenshot" => {
                match self.screenshot_command(update.update_id, msg.chat.id, arg.trim(), now_ms)? {
                    Some(text) => text,
                    None => return Ok(None),
                }
            }
            "/desktop" => {
                match self.desktop_command(update.update_id, msg.chat.id, arg.trim(), now_ms)? {
                    Some(text) => text,
                    None => return Ok(None),
                }
            }
            // The Start button sends /start. With a page, only its button (ADR 0030).
            "/start" if self.app => crate::app_only(self.live_page.is_some(), self.lang()),
            // `/menu` stays as the typed fallback for when the page is down (ADR 0030).
            "/menu" | "/start" => {
                let (text, keys) = self.menu_home(now_ms);
                self.keys = keys;
                text
            }
            "/help" => crate::help(
                self.live_page.is_some(),
                self.join_url.is_some(),
                self.lang(),
            ),
            _ if self.app => crate::app_only(self.live_page.is_some(), self.lang()),
            _ => crate::help(
                self.live_page.is_some(),
                self.join_url.is_some(),
                self.lang(),
            ),
        };
        Ok(Some((msg.chat.id, reply)))
    }

    /// Resolve the name to one authorized device and queue the command. None: the
    /// reply comes from [`Bot::finish_dial`].
    pub(crate) fn command(
        &mut self,
        update_id: i64,
        chat_id: i64,
        op: Op,
        cmd: &str,
        arg: &str,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        match self.resolve(cmd, arg) {
            Ok(id) => self
                .queue_dial(update_id, chat_id, op, id, now_ms, cmd == "/connect")
                .map(|_| None),
            Err(text) => Ok(Some(text)),
        }
    }

    /// One authorized device for a name or a full Device ID, or the reply that says why not.
    pub(crate) fn resolve(&self, cmd: &str, arg: &str) -> Result<DeviceId, String> {
        if let Some(id) = self.find(arg, |a| a == AuthState::Authorized) {
            return Ok(id);
        }
        let found: Vec<&DeviceRecord> = self
            .state
            .registry
            .resolve(arg)
            .into_iter()
            .filter_map(|id| self.state.registry.get(id))
            .filter(|d| d.auth == AuthState::Authorized)
            .collect();
        let l = self.lang();
        match found.as_slice() {
            [] => Err(t!(
                l,
                "No approved device matches. Send {cmd} NAME; /devices lists the names.",
                "Uyğun təsdiqlənmiş cihaz yoxdur. {cmd} AD göndərin; cihaz adlarını /devices əmri \
                    göstərir.",
                "Подходящих одобренных устройств нет. Отправьте {cmd} ИМЯ; имена — в /devices.",
            )),
            [rec] => Ok(rec.device_id),
            many => {
                let mut text = String::from(ts!(
                    l,
                    "More than one device has this name. Send one of:",
                    "Bu adda birdən çox cihaz var. Bunlardan birini göndərin:",
                    "Это имя у нескольких устройств. Отправьте одно из:",
                ));
                for d in many {
                    text.push_str(&format!("\n{cmd} {}   {}", d.device_id, alias(d)));
                }
                Err(text)
            }
        }
    }

    /// Ask before a restart or shutdown. The confirm button names the full Device ID and
    /// works for [`CONFIRM_TTL_MS`]; a page or an old button only gets this question again.
    fn ask_power(&mut self, op: Op, cmd: &str, arg: &str, now_ms: u64) -> String {
        let id = match self.resolve(cmd, arg) {
            Ok(id) => id,
            Err(text) => return text,
        };
        self.confirm = Some((id, op, Vec::new(), now_ms + CONFIRM_TTL_MS));
        let confirm = match op {
            Op::Update(version) => format!("{cmd} {id} {version} confirm"),
            _ => format!("{cmd} {id} confirm"),
        };
        self.keys = Keys::Commands(vec![confirm.clone()]);
        let question = self.power_question(op, id);
        t!(
            self.lang(),
            "{question}To confirm in the next 2 minutes, tap or send:\n{confirm}",
            "{question}Təsdiqləmək üçün 2 dəqiqə ərzində bu əmrə toxunun və ya onu \
                göndərin:\n{confirm}",
            "{question}Чтобы подтвердить в течение 2 минут, нажмите или отправьте:\n{confirm}",
        )
    }

    /// The question before a restart, shutdown or key rotation, up to the confirm line.
    pub(crate) fn power_question(&self, op: Op, id: DeviceId) -> String {
        let l = self.lang();
        let name = self.name(id);
        if let Op::Update(version) = op {
            let running = self
                .state
                .registry
                .get(id)
                .and_then(|r| r.agent_version.as_ref())
                .map_or_else(
                    || {
                        ts!(
                            l,
                            "an unknown version",
                            "naməlum versiya",
                            "неизвестная версия"
                        )
                        .into()
                    },
                    |f| shown(&f.value),
                );
            return t!(
                l,
                "Update {name} to {version}?\nDevice ID: {id}\n\n\
                 It runs {running} now and must be online. It downloads the signed release, \
                 checks it and installs it; the agent restarts. Open apps keep running.\n",
                "{name} {version} versiyasına yenilənsin?\nDevice ID: {id}\n\nCihazda indi \
                 {running} işləyir; cihaz şəbəkədə olmalıdır. O, imzalı buraxılışı yükləyəcək, \
                 yoxlayacaq və quraşdıracaq; agent yenidən başlayacaq. Açıq proqramlar işləməyə \
                 davam edəcək.\n",
                "Обновить {name} до {version}?\nDevice ID: {id}\n\n\
                 Сейчас там {running}, устройство должно быть в сети. Оно скачает подписанный \
                 выпуск, проверит и установит его; агент перезапустится. Открытые программы \
                 продолжат работать.\n",
            );
        }
        if op == Op::RotateKey {
            return t!(
                l,
                "Give {name} a new device key?\nDevice ID: {id}\n\n\
                 The device must be online now. Its Device ID and history stay; its fingerprint changes.\n",
                "{name} cihazına yeni açar verilsin?\nDevice ID: {id}\n\nCihaz indi şəbəkədə \
                 olmalıdır. Device ID və tarixçə saxlanılacaq, barmaq izi isə dəyişəcək.\n",
                "Выдать {name} новый ключ устройства?\nDevice ID: {id}\n\n\
                 Устройство должно быть в сети. Device ID и история сохранятся; отпечаток изменится.\n",
            );
        }
        if op == Op::Shutdown {
            return t!(
                l,
                "Shut down {name}?\nDevice ID: {id}\n\nOpen apps on it close without saving. \
                 It stays off until someone turns it on.\n",
                "{name} söndürülsün?\nDevice ID: {id}\n\nCihazdakı açıq proqramlar yadda \
                 saxlanmadan bağlanacaq. Kimsə cihazı yandırana qədər o sönük qalacaq.\n",
                "Выключить {name}?\nDevice ID: {id}\n\nОткрытые программы закроются без \
                 сохранения. Оно останется выключенным, пока его не включат.\n",
            );
        }
        t!(
            l,
            "Restart {name}?\nDevice ID: {id}\n\nOpen apps on it close without saving. \
             I report the result after it starts again.\n",
            "{name} yenidən başladılsın?\nDevice ID: {id}\n\nCihazdakı açıq proqramlar yadda \
             saxlanmadan bağlanacaq. Cihaz yenidən açılandan sonra nəticəni bildirəcəyəm.\n",
            "Перезагрузить {name}?\nDevice ID: {id}\n\nОткрытые программы закроются без \
             сохранения. Я сообщу результат после запуска.\n",
        )
    }

    /// Queue a dial that the bot starts itself, not a Telegram update: its record keeps the
    /// current read position, and its answer only updates the registry ([`Dial::version_check`]).
    pub(crate) fn queue_quiet_dial(
        &mut self,
        chat_id: i64,
        op: Op,
        id: DeviceId,
        now_ms: u64,
    ) -> Result<(), BotError> {
        let update_id = self.last_update_id.unwrap_or(0);
        self.queue_dial(update_id, chat_id, op, id, now_ms, false)?;
        if let Some(d) = self.dials.last_mut() {
            d.version_check = true;
        }
        Ok(())
    }

    /// Journal the command before the dial, so a crash never sends it twice (ADR 0006).
    pub(crate) fn queue_dial(
        &mut self,
        update_id: i64,
        chat_id: i64,
        op: Op,
        id: DeviceId,
        now_ms: u64,
        probe: bool,
    ) -> Result<CommandId, BotError> {
        self.queue_dial_with(update_id, chat_id, op, id, now_ms, probe, Vec::new())
    }

    /// [`Bot::queue_dial`] with values for a ready action's parameters (`run_action` only). They
    /// are journaled with the command, as the agent journals them.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn queue_dial_with(
        &mut self,
        update_id: i64,
        chat_id: i64,
        op: Op,
        id: DeviceId,
        now_ms: u64,
        probe: bool,
        values: Vec<devicemesh_protocol::ActionValue>,
    ) -> Result<CommandId, BotError> {
        let Some(rec) = self.state.registry.get(id) else {
            return Err(BotError::Usage(format!("device {id} not in the registry")));
        };
        let target = dial::Target {
            device_id: id,
            key: key_from_text(&rec.public_key)?,
            addrs: rec
                .addresses
                .as_ref()
                .map_or_else(Vec::new, |f| dial::socket_addrs(&f.value)),
            relay: self.relay.clone(),
        };
        let pinned = rec
            .controller_key
            .as_deref()
            .map_or(Ok(self.controller_key), key_from_text)?;
        let switch_to = self.new_controller.filter(|n| *n != pinned);
        let command_id = CommandId::new();
        self.journal.append(&Record::CommandSent {
            update_id,
            command_id,
            device_id: id,
            op,
            at: now_ms,
            values: values.clone(),
        })?;
        if op.is_power() {
            self.open_power.insert(command_id, (id, op));
        }
        if op == Op::RotateKey {
            self.rotations.insert(command_id, id);
        }
        self.dials.push(Dial {
            chat_id,
            command_id,
            op,
            target,
            ack: self.to_ack.remove(&id).unwrap_or_default(),
            probe,
            version_check: false,
            watch_check: false,
            controller: pinned,
            switch_to,
            menu: None,
            file: None,
            values,
        });
        Ok(command_id)
    }

    /// One line per device. With group labels, the devices stand under their label, and those
    /// without one come last.
    fn device_list(&self) -> String {
        let groups = self.has_groups();
        let mut head: Option<Option<String>> = None;
        let lines: Vec<String> = self
            .in_list_order()
            .into_iter()
            .map(|d| {
                let mut line = String::new();
                if groups {
                    let group = d.group.as_ref().map(|g| g.to_lowercase());
                    if head.as_ref() != Some(&group) {
                        let label = d.group.as_deref().map_or_else(
                            || ts!(self.lang(), "No group", "Qrupsuz", "Без группы").to_owned(),
                            shown,
                        );
                        if head.is_some() {
                            line.push('\n');
                        }
                        line.push_str(&format!("{label}:\n"));
                        head = Some(group);
                    }
                    line.push_str("  ");
                }
                let id = d.device_id.to_string();
                let os = d.os.as_ref().map_or("?".into(), |f| shown(&f.value));
                let auth = crate::menu::auth_word(d.auth, self.lang());
                let screen = d
                    .display
                    .as_ref()
                    .and_then(|s| crate::text::screen_marker(&s.info, self.lang()))
                    .map(|m| format!("  {m}"))
                    .unwrap_or_default();
                line.push_str(&format!("{}  {}  {os}  {auth}{screen}", alias(d), &id[..8]));
                line
            })
            .collect();
        if lines.is_empty() {
            ts!(
                self.lang(),
                "No devices. Send /pair to add one.",
                "Cihaz yoxdur. Əlavə etmək üçün /pair göndərin.",
                "Устройств нет. Отправьте /pair, чтобы добавить.",
            )
            .into()
        } else {
            lines.join("\n")
        }
    }

    fn start_token_valid(&self, token: &str, now_ms: u64) -> bool {
        self.start
            .as_ref()
            .is_some_and(|(hash, expires_at)| now_ms <= *expires_at && *hash == hash_token(token))
    }

    pub(crate) fn ignore<T>(&mut self) -> Option<T> {
        self.ignored += 1;
        None
    }
}
