//! `state.json`, the bot's rebuildable cache: the registry and the viewers.

use crate::{BotError, Paths, desktop, registry};
use devicemesh_protocol::OwnerId;
use devicemesh_store::{Loaded, load_json, save_json};
use serde::{Deserialize, Serialize};

pub const STATE_SCHEMA_VERSION: u32 = 1;

/// `state.json`: a cache that can be rebuilt from the journal (ADR 0008).
#[derive(Serialize, Deserialize)]
pub struct State {
    pub schema_version: u32,
    /// The mailbox read position of a bot before 1.5.0. Unused, kept as it is, so 1.4.0 finds
    /// it after a rollback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail: Option<serde_json::Value>,
    pub registry: registry::Registry,
    /// The viewer apps the owner added (ADR 0026). Absent in files of older bots.
    #[serde(default)]
    pub viewers: Vec<desktop::Viewer>,
    /// The chat and page language. None until the owner writes or picks one: then the
    /// language of their Telegram app.
    #[serde(default)]
    pub lang: Option<crate::i18n::Lang>,
    /// The devices with an offline alert (`/watch`). Absent in files of older bots.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub watched: std::collections::BTreeSet<devicemesh_protocol::DeviceId>,
    /// The health alert settings and the alerts sent, per device (`/alert`). Absent in files of
    /// older bots.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub health:
        std::collections::BTreeMap<devicemesh_protocol::DeviceId, crate::health::HealthAlert>,
    /// The owner's time zone for schedules, in minutes from UTC (`/timezone`). Absent: UTC.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub tz_minutes: i16,
    /// Commands the bot sends at a set time (`/schedule`). Absent in files of older bots.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub schedules: Vec<crate::schedule::Schedule>,
}

/// Where [`State::load`] found the state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// `state.json`: it holds every setting that the journal holds, and maybe newer ones.
    File,
    /// `state.json.bak`: the journal may be newer.
    Backup,
    /// No state file yet, or it was removed.
    Missing,
    /// Both files damaged.
    Damaged,
}

fn is_zero(v: &i16) -> bool {
    *v == 0
}

impl State {
    /// Load the state. Both files damaged: start empty; the second value is then
    /// [`Source::Damaged`]. [`Bot::open`] then replays the device decisions from the journal into
    /// it, and the settings too unless it came from `state.json` itself.
    pub fn load(paths: &Paths, owner_id: OwnerId) -> Result<(Self, Source), BotError> {
        let fresh = || Self {
            schema_version: STATE_SCHEMA_VERSION,
            mail: None,
            registry: registry::Registry::new(owner_id),
            viewers: Vec::new(),
            lang: None,
            watched: std::collections::BTreeSet::new(),
            health: std::collections::BTreeMap::new(),
            tz_minutes: 0,
            schedules: Vec::new(),
        };
        match load_json::<Self>(&paths.state())? {
            Loaded::Primary(s) | Loaded::Backup(s) if s.schema_version > STATE_SCHEMA_VERSION => {
                Err(BotError::Usage(format!(
                    "{} has schema version {}; this bot knows {STATE_SCHEMA_VERSION}. Use a newer bot.",
                    paths.state().display(),
                    s.schema_version
                )))
            }
            Loaded::Primary(s) if s.registry.owner_id == Some(owner_id) => Ok((s, Source::File)),
            Loaded::Backup(s) if s.registry.owner_id == Some(owner_id) => Ok((s, Source::Backup)),
            Loaded::Primary(_) | Loaded::Backup(_) => Err(BotError::Usage(format!(
                "{} belongs to another owner ID",
                paths.state().display()
            ))),
            Loaded::Missing => Ok((fresh(), Source::Missing)),
            Loaded::Corrupt => Ok((fresh(), Source::Damaged)),
        }
    }

    pub fn save(&self, paths: &Paths) -> Result<(), BotError> {
        Ok(save_json(&paths.state(), self)?)
    }
}
