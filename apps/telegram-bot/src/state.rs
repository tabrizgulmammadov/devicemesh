//! `state.json`, the bot's rebuildable cache: the registry, the mail position and the viewers.

use crate::{BotError, Paths, desktop, mail, registry};
use devicemesh_protocol::OwnerId;
use devicemesh_store::{Loaded, load_json, save_json};
use serde::{Deserialize, Serialize};

pub const STATE_SCHEMA_VERSION: u32 = 1;

/// `state.json`: a cache that can be rebuilt from the mailbox (ADR 0008).
/// The registry and the read position are saved together, so a crash never
/// moves the position past an event that the registry does not hold.
#[derive(Serialize, Deserialize)]
pub struct State {
    pub schema_version: u32,
    pub mail: Option<mail::MailPos>,
    pub registry: registry::Registry,
    /// The viewer apps the owner added (ADR 0026). Absent in files of older bots.
    #[serde(default)]
    pub viewers: Vec<desktop::Viewer>,
    /// The chat and page language. None until the owner writes or picks one: then the
    /// language of their Telegram app.
    #[serde(default)]
    pub lang: Option<crate::i18n::Lang>,
}

impl State {
    /// Load the state. Both files damaged: start empty and read the whole mailbox
    /// again; the second value is then true. [`Bot::open`] then replays the
    /// device decisions from the journal into it.
    pub fn load(paths: &Paths, owner_id: OwnerId) -> Result<(Self, bool), BotError> {
        let fresh = || Self {
            schema_version: STATE_SCHEMA_VERSION,
            mail: None,
            registry: registry::Registry::new(owner_id),
            viewers: Vec::new(),
            lang: None,
        };
        match load_json::<Self>(&paths.state())? {
            Loaded::Primary(s) | Loaded::Backup(s) if s.schema_version > STATE_SCHEMA_VERSION => {
                Err(BotError::Usage(format!(
                    "{} has schema version {}; this bot knows {STATE_SCHEMA_VERSION}. Use a newer bot.",
                    paths.state().display(),
                    s.schema_version
                )))
            }
            Loaded::Primary(s) | Loaded::Backup(s) if s.registry.owner_id == Some(owner_id) => {
                Ok((s, false))
            }
            Loaded::Primary(_) | Loaded::Backup(_) => Err(BotError::Usage(format!(
                "{} belongs to another owner ID",
                paths.state().display()
            ))),
            Loaded::Missing => Ok((fresh(), false)),
            Loaded::Corrupt => Ok((fresh(), true)),
        }
    }

    pub fn save(&self, paths: &Paths) -> Result<(), BotError> {
        Ok(save_json(&paths.state(), self)?)
    }
}
