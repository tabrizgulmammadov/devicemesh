//! The relay on the bot host: the keys it serves and the relay each device uses (ADR 0032).

use crate::registry::AuthState;
use crate::{Bot, BotError, Dial, RELAY_AGENT_VERSION, dial};
use devicemesh_protocol::{Op, RelayText, key_from_text};
use std::collections::HashSet;

impl Bot {
    /// The relay in the form a pairing code and `set_relay` carry. None: no relay, or one that
    /// is not https, such as a local test relay (ADR 0032).
    pub(crate) fn relay_text(&self) -> Option<RelayText> {
        self.relay
            .as_ref()
            .and_then(|u| RelayText::new(u.as_str()).ok())
    }

    /// A device that reported another relay than the bot's gets the bot's, in a quiet dial, once
    /// per bot start. Only agents that know `set_relay`: an older one closes the connection.
    pub(crate) fn push_relay(
        &mut self,
        dial: &Dial,
        a: &dial::Answer,
        now_ms: u64,
    ) -> Result<(), BotError> {
        let device = dial.target.device_id;
        let Some(want) = self.relay_text() else {
            return Ok(());
        };
        let knows = devicemesh_release::Version::parse(&a.agent_version)
            .zip(devicemesh_release::Version::parse(RELAY_AGENT_VERSION))
            .is_some_and(|(running, first)| running >= first);
        if matches!(dial.op, Op::SetRelay(_))
            || a.relay_url == Some(want)
            || !knows
            || !self.relay_pushed.insert(device)
        {
            return Ok(());
        }
        let update_id = self.last_update_id.unwrap_or(0);
        self.queue_dial(
            update_id,
            dial.chat_id,
            Op::SetRelay(Some(want)),
            device,
            now_ms,
            false,
        )?;
        if let Some(d) = self.dials.last_mut() {
            d.version_check = true;
        }
        Ok(())
    }

    /// The endpoint keys the relay on the bot host serves (ADR 0032): the controller keys, the
    /// viewer keys the owner added, the Mini App screen viewer and the authorized devices.
    pub fn relay_keys(&self) -> HashSet<[u8; 32]> {
        let mut keys = HashSet::from([self.controller_key.to_bytes()]);
        keys.extend(self.new_controller.map(|k| k.to_bytes()));
        let texts = self
            .state
            .viewers
            .iter()
            .map(|v| v.key.as_str())
            .chain(self.web_viewer.as_deref())
            .chain(
                self.state
                    .registry
                    .devices()
                    .filter(|d| d.auth == AuthState::Authorized)
                    .map(|d| d.public_key.as_str()),
            );
        keys.extend(
            texts
                .filter_map(|t| key_from_text(t).ok())
                .map(|k| k.to_bytes()),
        );
        keys
    }
}
