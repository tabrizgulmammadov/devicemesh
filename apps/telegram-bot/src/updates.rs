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
            return Some("The person who runs this bot keeps it up to date.".into());
        }
        if let Some(v) = self.bot_update_offer() {
            self.self_update = Some(v);
            return None;
        }
        let running = selfupdate::BOT_VERSION;
        Some(match self.latest_release {
            Some(v) => format!(
                "The bot runs {running}. The newest release is {v}, so there is nothing to update."
            ),
            None => format!(
                "The bot runs {running}. No newer release is known yet: the bot reads \
                 devicemesh-releases at start and every 6 hours."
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
        Some(format!("{} now runs {running}.", self.name(device)))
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
            if u.give_up <= now_ms || self.state.registry.get(id).is_none() {
                let running = self
                    .state
                    .registry
                    .get(id)
                    .and_then(|d| d.agent_version.as_ref())
                    .map_or("an unknown version", |f| f.value.as_str())
                    .to_owned();
                notes.push((
                    u.chat_id,
                    format!(
                        "{name} did not answer with {} in {} minutes. It last reported {running}. \
                         A new agent that does not reach me within 10 minutes is rolled back. \
                         Send /status {name} to check it, or install the package by hand.",
                        u.version,
                        UPDATE_WAIT_MS / 60_000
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
