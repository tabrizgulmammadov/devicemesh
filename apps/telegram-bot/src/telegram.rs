//! Minimal Telegram Bot API client (ADR 0009). Only the methods the bot uses.
//! Unknown fields in responses are ignored, so new Bot API versions do not break it.

use crate::Keys;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Long-poll wait that `getUpdates` asks Telegram for, in seconds.
pub const POLL_TIMEOUT_S: u64 = 50;

#[derive(Debug, Deserialize)]
pub struct Update {
    pub update_id: i64,
    pub message: Option<Message>,
    /// A press on a menu button (ADR 0025).
    pub callback_query: Option<CallbackQuery>,
}

#[derive(Debug, Deserialize)]
pub struct CallbackQuery {
    pub id: String,
    pub from: User,
    /// The message with the button. Telegram sends a stub for an old one; it still has the chat.
    pub message: Option<Message>,
    /// Untrusted: parsed by `menu::Tap::parse` only.
    pub data: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Message {
    pub message_id: i64,
    pub from: Option<User>,
    pub chat: Chat,
    pub text: Option<String>,
    /// Sent by the Mini App with `sendData` (ADR 0011). Untrusted input.
    pub web_app_data: Option<WebAppData>,
}

#[derive(Debug, Deserialize)]
pub struct WebAppData {
    pub data: String,
}

#[derive(Debug, Deserialize)]
pub struct User {
    pub id: i64,
}

#[derive(Debug, Deserialize)]
pub struct Chat {
    pub id: i64,
    #[serde(rename = "type")]
    pub kind: String,
}

#[derive(Deserialize)]
struct Response<T> {
    ok: bool,
    result: Option<T>,
    description: Option<String>,
    error_code: Option<i64>,
}

/// Error text never contains the bot token: reqwest errors drop the URL.
#[derive(Debug)]
pub struct TelegramError {
    text: String,
    /// Telegram's `error_code`; `None` if no answer came.
    code: Option<i64>,
}

impl TelegramError {
    /// An edit with the same text and buttons: nothing to do.
    pub fn unchanged(&self) -> bool {
        self.text.contains("message is not modified")
    }
}

impl TelegramError {
    fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            code: None,
        }
    }

    /// No answer, a flood limit (429) or a server error: the same request can work later.
    pub fn later(&self) -> bool {
        self.code.is_none_or(|c| c == 429 || c >= 500)
    }
}

impl std::fmt::Display for TelegramError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "telegram: {}", self.text)
    }
}

impl std::error::Error for TelegramError {}

pub struct Telegram {
    http: reqwest::Client,
    /// `<api>/bot<token>/`. Secret: never print it.
    base: String,
}

impl Telegram {
    pub fn new(token: &str) -> Result<Self, TelegramError> {
        Self::with_api("https://api.telegram.org", token)
    }

    /// `api` is the server root. Tests use a local address.
    pub fn with_api(api: &str, token: &str) -> Result<Self, TelegramError> {
        crate::install_crypto();
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(POLL_TIMEOUT_S + 20))
            .build()
            .map_err(|e| TelegramError::new(e.without_url().to_string()))?;
        Ok(Self {
            http,
            base: format!("{api}/bot{token}/"),
        })
    }

    async fn call<T: DeserializeOwned>(
        &self,
        method: &str,
        body: &impl Serialize,
    ) -> Result<T, TelegramError> {
        self.send(method, self.post(method).json(body)).await
    }

    fn post(&self, method: &str) -> reqwest::RequestBuilder {
        self.http.post(format!("{}{method}", self.base))
    }

    async fn send<T: DeserializeOwned>(
        &self,
        method: &str,
        req: reqwest::RequestBuilder,
    ) -> Result<T, TelegramError> {
        let fail = |e: reqwest::Error| TelegramError::new(e.without_url().to_string());
        let resp: Response<T> = req.send().await.map_err(fail)?.json().await.map_err(fail)?;
        match (resp.ok, resp.result) {
            (true, Some(r)) => Ok(r),
            _ => Err(TelegramError {
                text: format!(
                    "{method}: {}",
                    resp.description.unwrap_or_else(|| "no result".into())
                ),
                code: resp.error_code,
            }),
        }
    }

    /// `offset` confirms every update below it (ADR 0009: only after the journal write).
    pub async fn get_updates(&self, offset: Option<i64>) -> Result<Vec<Update>, TelegramError> {
        #[derive(Serialize)]
        struct Req {
            offset: Option<i64>,
            timeout: u64,
            allowed_updates: [&'static str; 2],
        }
        self.call(
            "getUpdates",
            &Req {
                offset,
                timeout: POLL_TIMEOUT_S,
                allowed_updates: ["message", "callback_query"],
            },
        )
        .await
    }

    /// `markup` is the `reply_markup` from [`markup`].
    pub async fn send_message(
        &self,
        chat_id: i64,
        text: &str,
        markup: Option<&serde_json::Value>,
    ) -> Result<i64, TelegramError> {
        let mut req = serde_json::json!({ "chat_id": chat_id, "text": text });
        if let Some(m) = markup {
            req["reply_markup"] = m.clone();
        }
        let code = code_entities(text);
        if !code.is_empty() {
            req["entities"] = code.into();
        }
        let sent: Message = self.call("sendMessage", &req).await?;
        Ok(sent.message_id)
    }

    /// Replace the text of a message the bot sent. Telegram does not notify the user about an edit.
    /// `markup`: new inline buttons; None removes them.
    pub async fn edit_message_text(
        &self,
        chat_id: i64,
        message_id: i64,
        text: &str,
        markup: Option<&serde_json::Value>,
    ) -> Result<(), TelegramError> {
        let mut req =
            serde_json::json!({ "chat_id": chat_id, "message_id": message_id, "text": text });
        if let Some(m) = markup {
            req["reply_markup"] = m.clone();
        }
        let _: serde_json::Value = self.call("editMessageText", &req).await?;
        Ok(())
    }

    /// Stop the wait on a pressed button. `text` shows for a moment on top of the chat.
    pub async fn answer_callback(&self, id: &str, text: Option<&str>) -> Result<(), TelegramError> {
        let mut req = serde_json::json!({ "callback_query_id": id });
        if let Some(t) = text {
            req["text"] = t.into();
        }
        let _: bool = self.call("answerCallbackQuery", &req).await?;
        Ok(())
    }

    /// A bot can delete its own message in a private chat for 48 hours (Bot API `deleteMessage`).
    pub async fn delete_message(&self, chat_id: i64, message_id: i64) -> Result<(), TelegramError> {
        let req = serde_json::json!({ "chat_id": chat_id, "message_id": message_id });
        let _: bool = self.call("deleteMessage", &req).await?;
        Ok(())
    }

    /// The menu button of the owner's chat opens the live Mini App (ADR 0021). With
    /// `url` None it goes back to the command list.
    pub async fn set_chat_menu_button(
        &self,
        chat_id: i64,
        url: Option<&str>,
    ) -> Result<(), TelegramError> {
        let button = match url {
            Some(url) => serde_json::json!({
                "type": "web_app",
                "text": "DeviceMesh",
                "web_app": { "url": url },
            }),
            None => serde_json::json!({ "type": "commands" }),
        };
        let req = serde_json::json!({ "chat_id": chat_id, "menu_button": button });
        let _: bool = self.call("setChatMenuButton", &req).await?;
        Ok(())
    }

    /// Name, descriptions, the command menu in the owner's chat only, and the photo.
    /// Each call adds a new photo to the bot's photo history.
    pub async fn set_profile(
        &self,
        owner_chat: i64,
        photo_jpg: &[u8],
    ) -> Result<(), TelegramError> {
        use crate::{COMMANDS, PROFILE_DESCRIPTION, PROFILE_NAME, PROFILE_SHORT};
        let _: bool = self
            .call("setMyName", &serde_json::json!({ "name": PROFILE_NAME }))
            .await?;
        let _: bool = self
            .call(
                "setMyShortDescription",
                &serde_json::json!({ "short_description": PROFILE_SHORT }),
            )
            .await?;
        let _: bool = self
            .call(
                "setMyDescription",
                &serde_json::json!({ "description": PROFILE_DESCRIPTION }),
            )
            .await?;
        let commands: Vec<_> = COMMANDS
            .iter()
            .map(|(c, d)| serde_json::json!({ "command": c, "description": d }))
            .collect();
        let scope = serde_json::json!({ "type": "chat", "chat_id": owner_chat });
        let _: bool = self
            .call(
                "setMyCommands",
                &serde_json::json!({ "commands": commands, "scope": scope }),
            )
            .await?;
        self.set_photo(photo_jpg).await
    }

    /// `setMyProfilePhoto` takes only an uploaded file. The multipart body is written
    /// by hand: reqwest's multipart feature would add dependencies for one request.
    async fn set_photo(&self, jpg: &[u8]) -> Result<(), TelegramError> {
        const B: &str = "devicemesh-form-boundary-2f8c41d97a";
        if jpg.windows(B.len()).any(|w| w == B.as_bytes()) {
            return Err(TelegramError::new("photo contains the form boundary"));
        }
        let head = format!(
            "--{B}\r\nContent-Disposition: form-data; name=\"photo\"\r\n\r\n\
             {{\"type\":\"static\",\"photo\":\"attach://avatar\"}}\r\n\
             --{B}\r\nContent-Disposition: form-data; name=\"avatar\"; filename=\"avatar.jpg\"\r\n\
             Content-Type: image/jpeg\r\n\r\n"
        );
        let tail = format!("\r\n--{B}--\r\n");
        let body = [head.as_bytes(), jpg, tail.as_bytes()].concat();
        let req = self
            .post("setMyProfilePhoto")
            .header("content-type", format!("multipart/form-data; boundary={B}"))
            .body(body);
        let _: bool = self.send("setMyProfilePhoto", req).await?;
        Ok(())
    }

    /// `getUpdates` does not work while a webhook is set.
    pub async fn delete_webhook(&self) -> Result<(), TelegramError> {
        let _: bool = self
            .call(
                "deleteWebhook",
                &serde_json::json!({ "drop_pending_updates": false }),
            )
            .await?;
        Ok(())
    }
}

/// A `pre` entity for each line that is a whole viewer link (ADR 0026). Telegram does not make
/// a `devicemesh-view://` link clickable; a code block shows it whole and copies it with a tap.
/// Offsets and lengths count UTF-16 code units (Bot API, `MessageEntity`).
pub fn code_entities(text: &str) -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    let mut offset = 0;
    for line in text.split('\n') {
        let length = line.encode_utf16().count();
        if devicemesh_protocol::SignedViewerLink::parse(line).is_ok() && line.trim() == line {
            out.push(serde_json::json!({ "type": "pre", "offset": offset, "length": length }));
        }
        offset += length + 1;
    }
    out
}

/// The buttons for one reply. `app_url`: the Mini App button (ADR 0011), on a reply keyboard.
/// A message has one `reply_markup`, so the inline Copy button replaces the keyboard
/// for that message; the keyboard from the earlier message stays on screen.
pub fn markup(keys: &Keys, app_url: Option<&str>) -> Option<serde_json::Value> {
    let open = app_url
        .map(|url| serde_json::json!([{ "text": "Open DeviceMesh", "web_app": { "url": url } }]));
    let rows: Vec<serde_json::Value> = match keys {
        Keys::Copy(code) => {
            return Some(serde_json::json!({
                "inline_keyboard": [[{ "text": "Copy code", "copy_text": { "text": code } }]]
            }));
        }
        Keys::Inline(rows) => {
            let rows: Vec<Vec<_>> = rows
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|(text, data)| serde_json::json!({ "text": text, "callback_data": data }))
                        .collect()
                })
                .collect();
            return Some(serde_json::json!({ "inline_keyboard": rows }));
        }
        Keys::App => open.into_iter().collect(),
        Keys::Commands(cmds) => cmds
            .iter()
            .map(|c| serde_json::json!([{ "text": c }]))
            .chain(open)
            .collect(),
    };
    (!rows.is_empty()).then(
        || serde_json::json!({ "keyboard": rows, "resize_keyboard": true, "is_persistent": true }),
    )
}
