//! Replies and notes that Telegram did not take yet (TELEGRAM_INTEGRATION.md, outage behavior).
//! In memory only: a bot restart drops them.

use crate::Keys;
use crate::telegram::{Telegram, TelegramError};
use devicemesh_protocol::CommandId;
use serde_json::Value;
use std::collections::VecDeque;

/// More waiting messages drop the oldest one, so a long outage cannot fill memory.
pub const MAX_WAITING: usize = 100;

#[derive(Default)]
pub struct Outbox(VecDeque<(i64, String, Keys, Option<CommandId>)>);

/// An operation message that Telegram took: `(command, chat, message ID)`, for a later edit.
pub type Sent = (CommandId, i64, i64);

/// One message. If Telegram refuses the buttons (the page URL length limit is not verified,
/// ADR 0011), the text goes without them, so a reply is never blocked by its buttons.
pub async fn deliver(
    tg: &Telegram,
    chat: i64,
    text: &str,
    markup: Option<Value>,
) -> Result<i64, TelegramError> {
    match tg.send_message(chat, text, markup.as_ref()).await {
        Err(e) if markup.is_some() && !e.later() => {
            devicemesh_store::log_line!("{e}; sending without buttons");
            tg.send_message(chat, text, None).await
        }
        r => r,
    }
}

impl Outbox {
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn push(&mut self, chat: i64, text: String, keys: Keys) {
        self.add(chat, text, keys, None);
    }

    /// The operation message of a restart or shutdown that waits for its final result.
    /// [`Outbox::flush`] returns its message ID, so the result can edit it.
    pub fn push_op(&mut self, chat: i64, text: String, keys: Keys, command: CommandId) {
        self.add(chat, text, keys, Some(command));
    }

    fn add(&mut self, chat: i64, text: String, keys: Keys, command: Option<CommandId>) {
        if self.0.len() == MAX_WAITING {
            self.0.pop_front();
            devicemesh_store::log_line!("Outbox full: the oldest unsent message is dropped.");
        }
        self.0.push_back((chat, text, keys, command));
    }

    /// Send in order. Stop at the first message that Telegram can take later; drop one that it refuses.
    /// A message whose answer was lost can arrive twice. Returns the operation messages it sent.
    pub async fn flush(
        &mut self,
        tg: &Telegram,
        markup: impl Fn(&Keys) -> Option<Value>,
    ) -> Vec<Sent> {
        let mut sent = Vec::new();
        while let Some((chat, text, keys, command)) = self.0.front() {
            match deliver(tg, *chat, text, markup(keys)).await {
                Ok(id) => sent.extend(command.map(|c| (c, *chat, id))),
                Err(e) if e.later() => {
                    devicemesh_store::log_line!("{e}; {} message(s) wait", self.0.len());
                    return sent;
                }
                Err(e) => devicemesh_store::log_line!("{e}; message dropped"),
            }
            self.0.pop_front();
        }
        sent
    }
}
