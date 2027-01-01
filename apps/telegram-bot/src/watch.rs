//! Offline alerts: for the devices the owner picked, the bot asks for the uptime (the status,
//! with health alerts on: [`crate::health`]) every
//! [`WATCH_EVERY_MS`] and tells the owner once when a device stops answering, and once when it
//! answers again. Off for every device until the owner turns it on, since a laptop that sleeps
//! at night would otherwise send two notes a day.

use crate::{Bot, BotError};
use devicemesh_protocol::{DeviceId, Op};

/// How often a watched device is asked.
pub const WATCH_EVERY_MS: u64 = 10 * 60 * 1000;
/// Unanswered checks in a row before the owner is told: about 20 minutes.
pub const WATCH_MISSES: u8 = 2;

/// The in-memory state of one watched device. A bot restart starts each one anew.
#[derive(Debug, Default)]
pub(crate) struct Watch {
    next: u64,
    checking: bool,
    misses: u8,
    /// The owner was told it stopped answering.
    down: bool,
}

impl Bot {
    /// Turn the alert on or off for `id`. Saved in the state file.
    pub fn set_watch(&mut self, id: DeviceId, on: bool) -> Result<(), BotError> {
        if on {
            self.state.watched.insert(id);
        } else {
            self.state.watched.remove(&id);
            self.watch.remove(&id);
            self.health_reset(id);
        }
        self.state.save(&self.paths)?;
        self.sync_settings()
    }

    pub fn watched(&self, id: DeviceId) -> bool {
        self.state.watched.contains(&id)
    }

    /// Queue an uptime check for each watched device that is due. The answers come back
    /// through [`Bot::finish_dial`], which calls [`Bot::watch_answer`].
    pub fn watch_checks(&mut self, now_ms: u64) -> Result<(), BotError> {
        let Some(chat) = self.owner_user else {
            return Ok(());
        };
        let due: Vec<DeviceId> = self
            .state
            .watched
            .iter()
            .copied()
            .filter(|id| {
                self.state
                    .registry
                    .get(*id)
                    .is_some_and(|d| d.auth == crate::registry::AuthState::Authorized)
            })
            .filter(|id| {
                self.watch
                    .get(id)
                    .is_none_or(|w| !w.checking && w.next <= now_ms)
            })
            .collect();
        for id in due {
            // The status carries the memory and disk lines for the health alerts (`/alert`).
            let op = if self.health_on(id) {
                Op::Status
            } else {
                Op::Uptime
            };
            self.queue_quiet_dial(chat, op, id, now_ms)?;
            if let Some(d) = self.dials.last_mut() {
                d.version_check = false;
                d.watch_check = true;
            }
            let w = self.watch.entry(id).or_default();
            w.checking = true;
        }
        Ok(())
    }

    /// Any answer, or no answer to a watch check: the note to the owner, if one is due.
    pub(crate) fn watch_answer(
        &mut self,
        id: DeviceId,
        answered: bool,
        watch_check: bool,
        now_ms: u64,
    ) -> Option<String> {
        if !self.state.watched.contains(&id) {
            return None;
        }
        let name = self.name(id);
        let l = self.lang();
        let w = self.watch.entry(id).or_default();
        if watch_check {
            w.checking = false;
            w.next = now_ms + WATCH_EVERY_MS;
        }
        if answered {
            w.misses = 0;
            if w.down {
                w.down = false;
                return Some(crate::t!(
                    l,
                    "{name} answers again.",
                    "{name} yenidən cavab verir.",
                    "{name} снова отвечает.",
                ));
            }
            return None;
        }
        if !watch_check {
            return None;
        }
        w.misses = w.misses.saturating_add(1);
        if w.misses < WATCH_MISSES || w.down {
            return None;
        }
        w.down = true;
        let seen = self.state.registry.get(id).map_or(0, |d| d.last_seen_at);
        let ago = crate::text::ago(now_ms, seen, l);
        let off = crate::ts!(
            l,
            "Send /watch NAME off to stop these notes.",
            "Bu bildirişləri dayandırmaq üçün /watch AD off göndərin.",
            "Чтобы отключить эти сообщения, отправьте /watch ИМЯ off.",
        );
        Some(crate::t!(
            l,
            "{name} does not answer. Last seen: {ago}. I tell you when it answers again. {off}",
            "{name} cavab vermir. Son görülmə: {ago}. Yenidən cavab verəndə sizə xəbər verəcəyəm. {off}",
            "{name} не отвечает. В последний раз: {ago}. Я сообщу, когда устройство снова ответит. {off}",
        ))
    }

    /// `/watch`, `/watch NAME on` or `/watch NAME off`.
    pub(crate) fn watch_command(&mut self, arg: &str) -> Result<String, BotError> {
        let l = self.lang();
        let (name, word) = arg.rsplit_once(char::is_whitespace).unwrap_or((arg, ""));
        let on = match word {
            "on" => true,
            "off" => false,
            _ => {
                let names: Vec<String> = self
                    .state
                    .watched
                    .iter()
                    .filter(|id| self.state.registry.get(**id).is_some())
                    .map(|id| self.name(*id))
                    .collect();
                let list = if names.is_empty() {
                    crate::ts!(l, "none", "heç biri", "нет").to_owned()
                } else {
                    names.join(", ")
                };
                return Ok(crate::t!(
                    l,
                    "Offline alerts: {list}.\nSend /watch NAME on to be told when a device stops \
                     answering, and /watch NAME off to stop. A device is asked every 10 minutes; \
                     the note comes after two checks in a row without an answer (about 20 minutes).",
                    "Cavab verməmə xəbərdarlığı: {list}.\nCihaz cavab verməyəndə xəbər almaq üçün \
                     /watch AD on, dayandırmaq üçün /watch AD off göndərin. Cihaz hər 10 dəqiqədən \
                     bir yoxlanılır; ardıcıl iki yoxlamaya cavab gəlməsə (təxminən 20 dəqiqə), \
                     bildiriş göndərilir.",
                    "Оповещения об отключении: {list}.\nОтправьте /watch ИМЯ on, чтобы узнавать, \
                     когда устройство перестаёт отвечать, и /watch ИМЯ off, чтобы отключить. \
                     Устройство проверяется каждые 10 минут; сообщение придёт после двух проверок \
                     подряд без ответа (около 20 минут).",
                ));
            }
        };
        let id = match self.resolve("/watch", name.trim()) {
            Ok(id) => id,
            Err(why) => return Ok(why),
        };
        self.set_watch(id, on)?;
        let name = self.name(id);
        Ok(if on {
            crate::t!(
                l,
                "I tell you when {name} stops answering. It is asked every 10 minutes; the note \
                 comes after two checks in a row without an answer (about 20 minutes).",
                "{name} cavab verməyəndə sizə xəbər verəcəyəm. Cihaz hər 10 dəqiqədən bir \
                 yoxlanılır; ardıcıl iki yoxlamaya cavab gəlməsə (təxminən 20 dəqiqə), bildiriş \
                 göndərilir.",
                "Я сообщу, когда {name} перестанет отвечать. Устройство проверяется каждые 10 минут; \
                 сообщение придёт после двух проверок подряд без ответа (около 20 минут).",
            )
        } else {
            crate::t!(
                l,
                "No more offline alerts for {name}.",
                "{name} üçün cavab verməmə xəbərdarlığı dayandırıldı.",
                "Оповещения об отключении {name} выключены.",
            )
        })
    }
}
