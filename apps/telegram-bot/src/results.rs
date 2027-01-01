//! The outcome of each dial, results that come later, and the messages they edit (ADR 0006).

use crate::text::{describe, describe_no_answer, describe_path, op_label};
use crate::{
    Bot, BotError, Dial, Edit, LastResult, PendingUpdate, Record, UPDATE_CHECK_MS, UPDATE_WAIT_MS,
    WebEvent, dial, menu,
};
use devicemesh_protocol::{CommandId, DeviceId, Op, OpResult, OpState};

impl Bot {
    /// Notes for the commands whose dial the last bot stop cut off. Each gets a `CommandDone`,
    /// so the next start does not report it again. A restart or shutdown stays open:
    /// a later result from `Hello` or an email still closes it.
    pub fn interrupted(&mut self, now_ms: u64) -> Result<Vec<String>, BotError> {
        let mut notes = Vec::new();
        for (command_id, device, op) in std::mem::take(&mut self.unfinished) {
            // A delete the stop cut: finish it, so no device stays half deleted.
            if op == Op::Unpair {
                let text = self.unpaired(command_id, device, None, now_ms)?;
                if !text.is_empty() {
                    notes.push(text);
                }
                continue;
            }
            self.journal.append(&Record::CommandDone {
                command_id,
                result: Err("the bot stopped during the dial".into()),
                at: now_ms,
            })?;
            // The owner deleted the device since: there is nothing to report.
            if !self.knows(device) {
                continue;
            }
            let l = self.lang();
            let (name, op_text) = (self.name(device), op_label(op, l));
            notes.push(if op.is_power() {
                t!(
                    l,
                    "{name} {op_text}: the bot stopped while it sent the command. \
                     I report the result if the device sends one.",
                    "{name} {op_text}: bot əmri göndərərkən dayandı. Cihaz nəticəni göndərsə, sizə \
                     xəbər verəcəyəm.",
                    "{name} {op_text}: бот остановился во время отправки команды. \
                     Я сообщу результат, если устройство его пришлёт.",
                )
            } else {
                t!(
                    l,
                    "{name} {op_text}: no answer. The bot stopped while it sent the command. \
                     Send it again if you need the result.",
                    "{name} {op_text}: cavab yoxdur. Bot əmri göndərərkən dayandı. \
                     Nəticə lazımdırsa, yenidən göndərin.",
                    "{name} {op_text}: нет ответа. Бот остановился во время отправки команды. \
                     Отправьте её ещё раз, если нужен результат.",
                )
            });
        }
        Ok(notes)
    }

    /// Commands that [`Bot::handle`] journaled and the caller must now send.
    pub fn take_dials(&mut self) -> Vec<Dial> {
        std::mem::take(&mut self.dials)
    }

    /// True while a restart or shutdown waits for its final result. Its reply is then the
    /// operation message: send it with [`crate::outbox::Outbox::push_op`] and pass its ID to [`Bot::op_message`].
    pub fn awaits_result(&self, command_id: CommandId) -> bool {
        self.open_power.contains_key(&command_id)
    }

    /// Journal the message that shows an open restart or shutdown, so its final result
    /// edits it, also after a bot restart. A closed command gets nothing.
    pub fn op_message(
        &mut self,
        command_id: CommandId,
        chat_id: i64,
        message_id: i64,
    ) -> Result<(), BotError> {
        if !self.awaits_result(command_id) {
            return Ok(());
        }
        self.journal.append(&Record::OpMessage {
            command_id,
            chat_id,
            message_id,
        })?;
        self.op_messages.insert(command_id, (chat_id, message_id));
        Ok(())
    }

    /// Operation messages to edit. Telegram sends no notification for an edit, so the
    /// result also goes out as a new note.
    pub fn take_edits(&mut self) -> Vec<Edit> {
        std::mem::take(&mut self.edits)
    }

    /// Journal the outcome of one dial and return the reply text. Results the device kept in
    /// `Hello` are journaled too and added to the reply.
    pub fn finish_dial(
        &mut self,
        dial: &Dial,
        answer: Result<dial::Answer, dial::DialError>,
        now_ms: u64,
    ) -> Result<String, BotError> {
        // A delete: the device goes in every outcome; only the text says whether it forgot.
        if dial.op == Op::Unpair {
            let device = dial.target.device_id;
            let answer = answer.map(|a| a.result).map_err(|e| e.to_string());
            let text = self.unpaired(dial.command_id, device, Some(answer), now_ms)?;
            // From the menu: the page, now the device list, shows the text.
            if let Some((chat_id, message_id)) = dial.menu {
                let (text, keys) = self.menu_device(device, Some(text), now_ms);
                self.redraws.push(menu::MenuView {
                    chat_id,
                    message_id,
                    text,
                    keys,
                });
                return Ok(String::new());
            }
            return Ok(text);
        }
        let text = self.dial_done(dial, answer, now_ms)?;
        // The owner deleted the device while the dial ran: the bot keeps nothing for it.
        if !self.knows(dial.target.device_id) {
            self.forget(dial.target.device_id);
        }
        Ok(text)
    }

    fn dial_done(
        &mut self,
        dial: &Dial,
        answer: Result<dial::Answer, dial::DialError>,
        now_ms: u64,
    ) -> Result<String, BotError> {
        let device = dial.target.device_id;
        let watch_note = self.watch_answer(device, answer.is_ok(), dial.watch_check, now_ms);
        let health_note = match &answer {
            Ok(a) if dial.watch_check && dial.op == Op::Status => match &a.result.state {
                OpState::Completed { output: Some(out) } => self.health_answer(device, out)?,
                _ => None,
            },
            _ => None,
        };
        let name = self.name(device);
        let l = self.lang();
        let mut path = None;
        // The command left the bot and no result came: the installer may have stopped the agent.
        let no_result = matches!(answer, Err(dial::DialError::NoResult(_)));
        let (result, mut lines, (outcome, text)) = match answer {
            Err(dial::DialError::NoResult(e)) if dial.probe => (
                Err(e.clone()),
                Vec::new(),
                (
                    "uncertain",
                    t!(
                        l,
                        "{name}: connected, then no answer came ({e}). Send /connect again.",
                        "{name}: bağlantı quruldu, amma sonra cavab gəlmədi ({e}). /connect əmrini \
                            yenidən göndərin.",
                        "{name}: подключено, но ответ не пришёл ({e}). Отправьте /connect ещё раз.",
                    ),
                ),
            ),
            Err(e) => {
                let said = describe_no_answer(&name, dial.op, &e, l);
                (Err(e.to_string()), Vec::new(), said)
            }
            Ok(a) => {
                if self.relay.is_some() && !dial.probe {
                    path = match a.path {
                        dial::Path::Direct(_) => {
                            Some(ts!(l, "Path: direct.", "Yol: birbaşa.", "Путь: напрямую."))
                        }
                        dial::Path::Relay => Some(ts!(
                            l,
                            "Path: relay.",
                            "Yol: relay vasitəsilə.",
                            "Путь: через relay."
                        )),
                        dial::Path::Unknown => None,
                    };
                }
                let probe = dial
                    .probe
                    .then(|| ("ok", describe_path(&name, a.path, a.rtt_ms, l)));
                let lines = self.accept_hello(device, &a, now_ms)?;
                self.push_relay(dial, &a, now_ms)?;
                let said =
                    probe.unwrap_or_else(|| describe(&name, &a.result, self.display(device), l));
                (Ok(a.result), lines, said)
            }
        };
        // A listing: its text and a button per file.
        let text = match (&result, dial.op) {
            // The ready actions: a button each, and the list for the page. A line that waited
            // for this listing goes on now ([`Bot::action_listed`]).
            (Ok(r), Op::ActionList) => match &r.state {
                OpState::Completed { output: Some(json) } => {
                    let (menu, keys) = self.action_menu(device, json, now_ms);
                    let update_id = self.last_update_id.unwrap_or(0);
                    match self.action_listed(update_id, dial.chat_id, device, now_ms)? {
                        Some((text, keys)) => {
                            self.result_keys.push((dial.command_id, keys));
                            text
                        }
                        None => {
                            self.result_keys.push((dial.command_id, keys));
                            menu
                        }
                    }
                }
                _ => {
                    self.action_list_failed(device);
                    text
                }
            },
            (Err(_), Op::ActionList) => {
                self.action_list_failed(device);
                text
            }
            // A run: its history, and the whole output when the result shows only its end.
            (_, Op::RunAction(_)) => {
                self.record_action_run(dial.command_id, device, &result, now_ms)?;
                match result.as_ref().ok().and_then(|r| self.output_offer(r)) {
                    Some((offer, keys)) => {
                        self.result_keys.push((dial.command_id, keys));
                        format!("{text}\n\n{offer}")
                    }
                    None => text,
                }
            }
            _ => self.listing_text(dial, &result, now_ms).unwrap_or(text),
        };
        // Device to device: the receiver's grant lets the sender go; the sender's result names both.
        let text = match dial.op {
            Op::FileGrant(_) => {
                let granted = match &result {
                    Ok(r) => match &r.state {
                        OpState::Completed { .. } => Ok(()),
                        OpState::Failed { reason } => Err(reason.clone()),
                        other => Err(format!("{other:?}")),
                    },
                    Err(e) => Err(e.clone()),
                };
                self.peer_granted(dial.command_id, granted, now_ms)?
                    .unwrap_or(text)
            }
            Op::Wake { .. } => self.wake_answer(dial, &result, now_ms)?.unwrap_or(text),
            Op::FileSendTo(to) => match &result {
                Ok(r) => match &r.state {
                    OpState::Completed { output: Some(out) } => {
                        let saved = out.rsplit_once(": saved ").map_or("", |(_, s)| s);
                        let (file, b) = (to.name, self.name(to.to));
                        let into = self
                            .peer_folders
                            .get(&dial.command_id)
                            .copied()
                            .unwrap_or_default();
                        let place = crate::folders::folder_name(l, into);
                        t!(
                            l,
                            "{name} sent {file} straight to {b}; it is in the {place} folder there as {saved}.",
                            "{name} {file} faylını birbaşa {b} cihazına göndərdi; fayl orada \
                                {place} qovluğunda {saved} adı ilə saxlandı.",
                            "{name} отправил {file} напрямую на {b}; там он в папке «{place}» как {saved}.",
                        )
                    }
                    OpState::Failed { reason } => {
                        let (file, b) = (to.name, self.name(to.to));
                        t!(
                            l,
                            "{file} did not go from {name} to {b}: {reason}",
                            "{file} {name} cihazından {b} cihazına göndərilmədi: {reason}",
                            "{file} не дошёл с {name} на {b}: {reason}",
                        )
                    }
                    _ => text,
                },
                Err(_) => text,
            },
            _ => text,
        };
        // A push that did not arrive goes again at the next contact.
        if matches!(dial.op, Op::SetRelay(_)) && result.is_err() {
            self.relay_pushed.remove(&device);
        }
        if let Ok(r) = &result
            && r.state.is_final()
        {
            self.open_power.remove(&dial.command_id);
            self.op_messages.remove(&dial.command_id);
            self.peer_folders.remove(&dial.command_id);
        }
        let text = self.reply_for_op(dial, &result, text, now_ms)?;
        let started = match &result {
            Ok(r) => matches!(r.state, OpState::Completed { .. }),
            Err(_) => no_result,
        };
        self.journal.append(&Record::CommandDone {
            command_id: dial.command_id,
            result: result.map(Box::new),
            at: now_ms,
        })?;
        lines.extend(watch_note);
        lines.extend(health_note);
        if dial.version_check || dial.watch_check {
            if let Some(u) = self.updates.get_mut(&device).filter(|_| dial.version_check) {
                u.checking = false;
                u.next_check = now_ms + UPDATE_CHECK_MS;
            }
            self.wake_checked(device, now_ms);
            // Quiet: only notes from the device's Hello or an offline alert reach the chat.
            return Ok(lines.join("\n\n"));
        }
        if let (Op::Update(version), true) = (dial.op, started) {
            lines.push(self.watch_update(dial, &name, version, now_ms));
        }
        self.last.insert(
            device,
            LastResult {
                op: dial.op,
                outcome,
                at: now_ms,
            },
        );
        if let Some((chat_id, message_id)) = dial.menu {
            let (text, keys) = self.menu_device(device, Some(text), now_ms);
            self.redraws.push(menu::MenuView {
                chat_id,
                message_id,
                text,
                keys,
            });
            return Ok(lines.join("\n\n"));
        }
        // An empty reply (a screen opened from the Mini App) stays empty: the path alone would
        // be a chat message of its own.
        if !text.is_empty() {
            lines.insert(0, text);
            if let Some(path) = path {
                lines.insert(1, path.to_owned());
            }
        }
        Ok(lines.join("\n\n"))
    }

    /// What the device's `Hello` in an answer says: its version and display for the registry, a
    /// finished update, and results it kept, which the next dial acknowledges. Returns the notes.
    fn accept_hello(
        &mut self,
        device: DeviceId,
        a: &dial::Answer,
        now_ms: u64,
    ) -> Result<Vec<String>, BotError> {
        self.state
            .registry
            .accept_hello(device, a.seq, &a.agent_version);
        self.state.registry.seen(device, now_ms);
        let display = a.display.as_ref().is_some_and(|info| {
            self.state
                .registry
                .accept_display(device, a.seq, info.clone(), now_ms)
        });
        // The network cards, for Wake-on-LAN while the device sleeps later.
        let nics = self
            .state
            .registry
            .accept_nics(device, a.seq, a.nics.clone());
        if display || nics {
            // A cache like the rest of the registry, saved so "seen" survives a restart.
            self.state.save(&self.paths)?;
        }
        let mut lines = Vec::new();
        lines.extend(self.wake_arrived(device));
        lines.extend(self.update_arrived(device, &a.agent_version));
        for r in &a.unacked {
            let ack = self.to_ack.entry(device).or_default();
            if !ack.contains(&r.command_id) {
                ack.push(r.command_id);
            }
            lines.extend(self.late_result(device, r, now_ms)?);
        }
        Ok(lines)
    }

    /// The reply for operations whose result does more than a text: a failed Mini App screen
    /// grant goes to the page (empty reply), a desktop answer carries the viewer link, and a key
    /// rotation changes the device key. Other results keep `text`.
    fn reply_for_op(
        &mut self,
        dial: &Dial,
        result: &Result<OpResult, String>,
        text: String,
        now_ms: u64,
    ) -> Result<String, BotError> {
        let device = dial.target.device_id;
        Ok(match result {
            Err(_) if self.is_web_grant(dial.op) => {
                self.web_events.push(WebEvent::Failed(device, text));
                String::new()
            }
            Ok(r) if matches!(r.op, Op::DesktopGrant(_) | Op::DesktopStop) => {
                self.desktop_answer(dial, r).unwrap_or(text)
            }
            Ok(r) if r.op == Op::RotateKey => match &r.state {
                OpState::KeyRotated { rotation } => self
                    .key_rotated(device, rotation, r.seq, now_ms)?
                    .unwrap_or(text),
                _ => {
                    self.rotations.remove(&dial.command_id);
                    text
                }
            },
            _ => text,
        })
    }

    /// An update started: check the device's version until it runs `version` (ADR 0024).
    /// Returns the note for the owner.
    fn watch_update(
        &mut self,
        dial: &Dial,
        name: &str,
        version: devicemesh_release::Version,
        now_ms: u64,
    ) -> String {
        self.updates.insert(
            dial.target.device_id,
            PendingUpdate {
                version,
                chat_id: dial.chat_id,
                next_check: now_ms + UPDATE_CHECK_MS,
                give_up: now_ms + UPDATE_WAIT_MS,
                checking: false,
            },
        );
        t!(
            self.lang(),
            "I check the version of {name} every few minutes and tell you when it runs {version}.",
            "{name} cihazının versiyasını bir neçə dəqiqədən bir yoxlayacağam və orada {version} \
                işləyəndə xəbər verəcəyəm.",
            "Я проверяю версию {name} каждые несколько минут и сообщу, когда там будет {version}.",
        )
    }

    /// Menu messages that a finished dial redraws, for the caller to edit.
    pub fn take_redraws(&mut self) -> Vec<menu::MenuView> {
        std::mem::take(&mut self.redraws)
    }

    /// Final results of earlier restarts and shutdowns, from an email event (ADR 0006).
    /// Each text is a note for the owner. A result the journal already has gives nothing.
    pub fn late_results(
        &mut self,
        device: DeviceId,
        results: &[OpResult],
        now_ms: u64,
    ) -> Result<Vec<String>, BotError> {
        let mut notes = Vec::new();
        for r in results {
            notes.extend(self.late_result(device, r, now_ms)?);
        }
        Ok(notes)
    }

    fn late_result(
        &mut self,
        device: DeviceId,
        r: &OpResult,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        if self.open_power.get(&r.command_id) != Some(&(device, r.op))
            || r.device_id != device
            || !r.state.is_final()
        {
            return Ok(None);
        }
        self.journal.append(&Record::CommandDone {
            command_id: r.command_id,
            result: Ok(Box::new(r.clone())),
            at: now_ms,
        })?;
        self.open_power.remove(&r.command_id);
        let (outcome, text) = describe(&self.name(device), r, self.display(device), self.lang());
        if let Some((chat_id, message_id)) = self.op_messages.remove(&r.command_id) {
            self.edits.push(Edit {
                chat_id,
                message_id,
                text: text.clone(),
            });
        }
        self.last.insert(
            device,
            LastResult {
                op: r.op,
                outcome,
                at: now_ms,
            },
        );
        Ok(Some(text))
    }
}
