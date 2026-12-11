//! Replies and notes that Telegram did not take yet (TELEGRAM_INTEGRATION.md, outage behavior).
//! In memory only: a bot restart drops them.

use crate::Keys;
use crate::telegram::{Telegram, TelegramError};
use serde_json::Value;
use std::collections::VecDeque;

/// More waiting messages drop the oldest one, so a long outage cannot fill memory.
pub const MAX_WAITING: usize = 100;

#[derive(Default)]
pub struct Outbox(VecDeque<(i64, String, Keys)>);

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
            eprintln!("{e}; sending without buttons");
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
        if self.0.len() == MAX_WAITING {
            self.0.pop_front();
            eprintln!("Outbox full: the oldest unsent message is dropped.");
        }
        self.0.push_back((chat, text, keys));
    }

    /// Send in order. Stop at the first message that Telegram can take later; drop one that it refuses.
    /// A message whose answer was lost can arrive twice.
    pub async fn flush(&mut self, tg: &Telegram, markup: impl Fn(&Keys) -> Option<Value>) {
        while let Some((chat, text, keys)) = self.0.front() {
            match deliver(tg, *chat, text, markup(keys)).await {
                Ok(_) => {}
                Err(e) if e.later() => {
                    eprintln!("{e}; {} message(s) wait", self.0.len());
                    return;
                }
                Err(e) => eprintln!("{e}; message dropped"),
            }
            self.0.pop_front();
        }
    }
}
