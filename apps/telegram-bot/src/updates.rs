//! Agent updates and the bot's own update (ADR 0024).

use crate::{Bot, BotError, PendingUpdate, UPDATE_WAIT_MS, selfupdate};
use devicemesh_protocol::{DeviceId, Op};

impl Bot {
    /// The newest release, if it is newer than this bot.
    pub fn bot_update_offer(&self) -> Option<devicemesh_release::Version> {
        if self.guest {
            return None;
        }
        let running = devicemesh_release::Version::parse(selfupdate::BOT_VERSION)?;
        self.latest_release.filter(|v| *v > running)
    }

    /// `/updatebot` and the menu button: ask the caller to update the bot to the newest release.
    /// `None`: asked; the caller says "Updating the bot to X". Otherwise the reply says why not.
    pub(crate) fn ask_self_update(&mut self) -> Option<String> {
        if self.guest {
            return Some(
                ts!(
                    self.lang(),
                    "The person who runs this bot keeps it up to date.",
                    "Bu botu işlədən şəxs onu özü yeniləyir.",
                    "Этого бота обновляет тот, кто его запускает.",
                )
                .into(),
            );
        }
        if let Some(v) = self.bot_update_offer() {
            self.self_update = Some(v);
            return None;
        }
        let running = selfupdate::BOT_VERSION;
        let l = self.lang();
        Some(match self.latest_release {
            Some(v) => t!(
                l,
                "The bot runs {running}. The newest release is {v}, so there is nothing to update.",
                "Botda {running} versiyası işləyir. Ən yeni buraxılış {v} olduğu üçün yeniləməyə \
                    ehtiyac yoxdur.",
                "Бот работает на {running}. Новейший выпуск — {v}, обновлять нечего.",
            ),
            None => t!(
                l,
                "The bot runs {running}. No newer release is known yet: the bot reads \
                 devicemesh-releases at start and every 6 hours.",
                "Botda {running} versiyası işləyir. Hələlik daha yeni buraxılış məlum deyil: bot \
                 devicemesh-releases-i işə düşəndə və hər 6 saatdan bir yoxlayır.",
                "Бот работает на {running}. Более новый выпуск пока не известен: бот читает \
                 devicemesh-releases при запуске и каждые 6 часов.",
            ),
        })
    }

    /// The version the owner asked the bot to update itself to, once.
    pub fn take_self_update(&mut self) -> Option<devicemesh_release::Version> {
        self.self_update.take()
    }

    /// `true` when the device last reported an agent of version `first` or later.
    pub(crate) fn agent_at_least(&self, id: DeviceId, first: &str) -> bool {
        self.state
            .registry
            .get(id)
            .and_then(|d| d.agent_version.as_ref())
            .is_some_and(|f| version_at_least(&f.value, first))
    }

    /// The note for an update that a `Hello` now shows (ADR 0024).
    pub(crate) fn update_arrived(
        &mut self,
        device: DeviceId,
        agent_version: &str,
    ) -> Option<String> {
        let running = devicemesh_release::Version::parse(agent_version)?;
        let version = self.updates.get(&device)?.version;
        if running < version {
            return None;
        }
        self.updates.remove(&device);
        let name = self.name(device);
        Some(t!(
            self.lang(),
            "{name} now runs {running}.",
            "{name} cihazında indi {running} versiyası işləyir.",
            "{name} теперь работает на {running}.",
        ))
    }

    /// Dial each device that took an update and is due for a version check, and give up on
    /// those that did not show the new version in time (ADR 0024). Returns `(chat, note)`.
    pub fn update_checks(&mut self, now_ms: u64) -> Result<Vec<(i64, String)>, BotError> {
        let mut notes = Vec::new();
        let due: Vec<DeviceId> = self
            .updates
            .iter()
            .filter(|(_, u)| !u.checking && u.next_check <= now_ms)
            .map(|(id, _)| *id)
            .collect();
        for id in due {
            let Some(u) = self.updates.remove(&id) else {
                continue;
            };
            let name = self.name(id);
            let l = self.lang();
            if u.give_up <= now_ms || self.state.registry.get(id).is_none() {
                let running = self
                    .state
                    .registry
                    .get(id)
                    .and_then(|d| d.agent_version.as_ref())
                    .map_or_else(
                        || {
                            ts!(
                                l,
                                "an unknown version",
                                "naməlum versiya",
                                "неизвестную версию"
                            )
                            .to_owned()
                        },
                        |f| f.value.clone(),
                    );
                let (version, minutes) = (u.version, UPDATE_WAIT_MS / 60_000);
                notes.push((
                    u.chat_id,
                    t!(
                        l,
                        "{name} did not answer with {version} in {minutes} minutes. It last reported \
                         {running}. A new agent that does not reach me within 10 minutes is rolled \
                         back. Send /status {name} to check it, or install the package by hand.",
                        "{name} {minutes} dəqiqə ərzində {version} versiyası ilə cavab vermədi. \
                         Son dəfə bildirdiyi versiya: {running}. 10 dəqiqə ərzində mənimlə əlaqə \
                         saxlamayan yeni agent köhnə versiyaya qaytarılır. Yoxlamaq üçün /status \
                         {name} göndərin və ya paketi əl ilə quraşdırın.",
                        "{name} не ответило с {version} за {minutes} минут. Последний раз сообщило \
                         {running}. Новый агент, который не связался со мной за 10 минут, \
                         откатывается. Отправьте /status {name} для проверки или установите пакет вручную.",
                    ),
                ));
                continue;
            }
            self.queue_quiet_dial(u.chat_id, Op::Uptime, id, now_ms)?;
            self.updates.insert(
                id,
                PendingUpdate {
                    checking: true,
                    ..u
                },
            );
        }
        Ok(notes)
    }
}

/// `true` when `running` and `first` are both X.Y.Z and `running` is `first` or later.
pub(crate) fn version_at_least(running: &str, first: &str) -> bool {
    devicemesh_release::Version::parse(running)
        .zip(devicemesh_release::Version::parse(first))
        .is_some_and(|(running, first)| running >= first)
}
