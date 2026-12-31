//! Minimal Telegram Bot API client (ADR 0009). Only the methods the bot uses.
//! Unknown fields in responses are ignored, so new Bot API versions do not break it.

use crate::Keys;
use crate::i18n::Lang;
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

impl Update {
    /// Who sent it: the presser of a menu button, or the sender of a message in their own
    /// private chat with the bot (ADR 0009). None for anything else.
    pub fn sender(&self) -> Option<i64> {
        if let Some(q) = &self.callback_query {
            return Some(q.from.id);
        }
        let m = self.message.as_ref()?;
        let from = m.from.as_ref()?;
        (m.chat.kind == "private" && m.chat.id == from.id).then_some(from.id)
    }

    /// The sender's Telegram app language, as English, Azerbaijani or Russian.
    pub fn lang(&self) -> Lang {
        let from = match (&self.callback_query, &self.message) {
            (Some(q), _) => Some(&q.from),
            (None, Some(m)) => m.from.as_ref(),
            _ => None,
        };
        from.and_then(|u| u.language_code.as_deref())
            .map_or(Lang::En, Lang::from_code)
    }

    /// The sender's Telegram name for a device to show: first name and @username, in plain
    /// characters only.
    pub fn sender_name(&self) -> String {
        let from = match (&self.callback_query, &self.message) {
            (Some(q), _) => Some(&q.from),
            (None, Some(m)) => m.from.as_ref(),
            _ => None,
        };
        let Some(u) = from else {
            return String::new();
        };
        let first = u.first_name.as_deref().map(crate::text::shown);
        let user = u
            .username
            .as_deref()
            .map(|n| format!("@{}", crate::text::shown(n)));
        match (first, user) {
            (Some(f), Some(u)) => format!("{f} {u}"),
            (Some(n), None) | (None, Some(n)) => n,
            (None, None) => u.id.to_string(),
        }
    }

    /// The text of a message, if it has one.
    pub fn text(&self) -> Option<&str> {
        self.message.as_ref()?.text.as_deref()
    }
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
    /// A file sent as a document. Untrusted: its name is cleaned before a device sees it.
    #[serde(default)]
    pub document: Option<Document>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Document {
    pub file_id: String,
    #[serde(default)]
    pub file_name: Option<String>,
    #[serde(default)]
    pub file_size: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub struct WebAppData {
    pub data: String,
}

#[derive(Debug, Deserialize)]
pub struct User {
    pub id: i64,
    /// The language of the person's Telegram app, such as "az" or "ru-RU". May be absent.
    #[serde(default)]
    pub language_code: Option<String>,
    #[serde(default)]
    pub first_name: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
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
    /// `<api>/file/bot<token>/`, where files are downloaded. Secret too.
    file_base: String,
}

/// The address holds the bot token: zeroed when the client goes away (audit N2).
impl Drop for Telegram {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.base);
        zeroize::Zeroize::zeroize(&mut self.file_base);
    }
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
            file_base: format!("{api}/file/bot{token}/"),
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
        // without_url: the URL holds the bot token. The causes say why (DNS, TLS, timeout, reset).
        let fail =
            |e: reqwest::Error| TelegramError::new(crate::selfupdate::with_cause(&e.without_url()));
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

    /// Download a file that someone sent (Bot API `getFile`) of exactly `size` bytes, at most
    /// `max`. Returns the bytes; the caller hashes and stores them.
    pub async fn download(
        &self,
        file_id: &str,
        size: u64,
        max: u64,
    ) -> Result<Vec<u8>, TelegramError> {
        #[derive(Deserialize)]
        struct File {
            file_path: Option<String>,
        }
        let f: File = self
            .call("getFile", &serde_json::json!({ "file_id": file_id }))
            .await?;
        let path = f
            .file_path
            .ok_or_else(|| TelegramError::new("getFile: no file path (the file may be too big)"))?;
        // A path from Telegram, still checked: no way out of the file folder.
        if path.contains("..") || path.starts_with('/') || path.contains('?') || path.contains('#')
        {
            return Err(TelegramError::new("getFile: odd file path"));
        }
        let fail =
            |e: reqwest::Error| TelegramError::new(crate::selfupdate::with_cause(&e.without_url()));
        let mut resp = self
            .http
            .get(format!("{}{path}", self.file_base))
            .send()
            .await
            .map_err(fail)?;
        if !resp.status().is_success() {
            return Err(TelegramError::new(format!(
                "file download: HTTP {}",
                resp.status().as_u16()
            )));
        }
        let mut bytes = Vec::with_capacity(usize::try_from(size.min(max)).unwrap_or(0));
        while let Some(chunk) = resp.chunk().await.map_err(fail)? {
            if (bytes.len() + chunk.len()) as u64 > max.min(size) {
                return Err(TelegramError::new(
                    "file download: more bytes than its size",
                ));
            }
            bytes.extend_from_slice(&chunk);
        }
        if bytes.len() as u64 != size {
            return Err(TelegramError::new(format!(
                "file download: {} of {size} bytes",
                bytes.len()
            )));
        }
        Ok(bytes)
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

    /// Send a file to the chat (Bot API `sendDocument`), with `caption` under it. Telegram takes up
    /// to 50 MB from a bot. The body is built by hand: one file part.
    pub async fn send_document(
        &self,
        chat_id: i64,
        name: &str,
        bytes: Vec<u8>,
        caption: &str,
    ) -> Result<Message, TelegramError> {
        let boundary = boundary_for(&bytes);
        let body = multipart(&boundary, chat_id, name, &bytes, caption);
        let req = self
            .post("sendDocument")
            .header(
                "content-type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            // About 50 MB on a slow uplink.
            .timeout(Duration::from_secs(600))
            .body(body);
        self.send("sendDocument", req).await
    }

    /// Send a JPEG picture to the chat (Bot API `sendPhoto`), with `caption` under it. Telegram
    /// takes a photo of up to 10 MB whose width and height add up to at most 10000.
    pub async fn send_photo(
        &self,
        chat_id: i64,
        name: &str,
        jpeg: Vec<u8>,
        caption: &str,
    ) -> Result<Message, TelegramError> {
        let boundary = boundary_for(&jpeg);
        let body = multipart_part(
            &boundary,
            chat_id,
            ("photo", "image/jpeg"),
            name,
            &jpeg,
            caption,
        );
        let req = self
            .post("sendPhoto")
            .header(
                "content-type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .timeout(Duration::from_secs(120))
            .body(body);
        self.send("sendPhoto", req).await
    }

    /// Put `markup` (inline buttons) on a message the bot sent, such as a document.
    pub async fn edit_reply_markup(
        &self,
        chat_id: i64,
        message_id: i64,
        markup: &serde_json::Value,
    ) -> Result<(), TelegramError> {
        let req = serde_json::json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "reply_markup": markup,
        });
        let _: serde_json::Value = self.call("editMessageReplyMarkup", &req).await?;
        Ok(())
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
        let code = code_entities(text);
        if !code.is_empty() {
            req["entities"] = code.into();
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

    /// The menu button of the owner's chat (ADR 0021, ADR 0030).
    pub async fn set_chat_menu_button(
        &self,
        chat_id: i64,
        button: MenuButton<'_>,
    ) -> Result<(), TelegramError> {
        let button = match button {
            MenuButton::App(url) => serde_json::json!({
                "type": "web_app",
                "text": "DeviceMesh",
                "web_app": { "url": url },
            }),
            MenuButton::Commands => serde_json::json!({ "type": "commands" }),
            MenuButton::Default => serde_json::json!({ "type": "default" }),
        };
        let req = serde_json::json!({ "chat_id": chat_id, "menu_button": button });
        let _: bool = self.call("setChatMenuButton", &req).await?;
        Ok(())
    }

    /// The command list in the owner's chat only ([`crate::commands`]), in the chat's language.
    pub async fn set_commands(&self, owner_chat: i64, lang: Lang) -> Result<(), TelegramError> {
        let commands: Vec<_> = crate::commands(lang)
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
        Ok(())
    }

    /// No command list in the owner's chat: the chat shows only the Mini App (ADR 0030).
    /// Typed commands still work.
    pub async fn delete_commands(&self, owner_chat: i64) -> Result<(), TelegramError> {
        let scope = serde_json::json!({ "type": "chat", "chat_id": owner_chat });
        let _: bool = self
            .call("deleteMyCommands", &serde_json::json!({ "scope": scope }))
            .await?;
        Ok(())
    }

    /// Whether the bot has a Main Mini App (`getMe` field `has_main_web_app`, Bot API 8.0).
    pub async fn has_main_app(&self) -> Result<bool, TelegramError> {
        #[derive(Deserialize)]
        struct Me {
            #[serde(default)]
            has_main_web_app: bool,
        }
        let me: Me = self.call("getMe", &serde_json::json!({})).await?;
        Ok(me.has_main_web_app)
    }

    /// The bot's name as [`PROFILE_NAME`](crate::PROFILE_NAME), set only when Telegram shows
    /// another one: `setMyName` has a tight rate limit. `true`: the name was changed.
    pub async fn ensure_name(&self) -> Result<bool, TelegramError> {
        #[derive(Deserialize)]
        struct Name {
            name: String,
        }
        let now: Name = self.call("getMyName", &serde_json::json!({})).await?;
        if now.name == crate::PROFILE_NAME {
            return Ok(false);
        }
        let _: bool = self
            .call(
                "setMyName",
                &serde_json::json!({ "name": crate::PROFILE_NAME }),
            )
            .await?;
        Ok(true)
    }

    /// The short and long descriptions in each language, set only when Telegram shows others,
    /// so a new release brings its texts without `devicemesh-bot profile`. English is the
    /// default for every other language. `true`: a text was changed.
    pub async fn ensure_descriptions(&self) -> Result<bool, TelegramError> {
        #[derive(Deserialize)]
        struct Short {
            short_description: String,
        }
        #[derive(Deserialize)]
        struct Long {
            description: String,
        }
        let mut changed = false;
        for lang in Lang::ALL {
            let code = language_code(lang);
            let now: Short = self
                .call(
                    "getMyShortDescription",
                    &serde_json::json!({ "language_code": code }),
                )
                .await?;
            if now.short_description != crate::profile_short(lang) {
                self.set_short(lang).await?;
                changed = true;
            }
            let now: Long = self
                .call(
                    "getMyDescription",
                    &serde_json::json!({ "language_code": code }),
                )
                .await?;
            if now.description != crate::profile_description(lang) {
                self.set_description(lang).await?;
                changed = true;
            }
        }
        Ok(changed)
    }

    async fn set_short(&self, lang: Lang) -> Result<(), TelegramError> {
        let req = serde_json::json!({
            "short_description": crate::profile_short(lang),
            "language_code": language_code(lang),
        });
        let _: bool = self.call("setMyShortDescription", &req).await?;
        Ok(())
    }

    async fn set_description(&self, lang: Lang) -> Result<(), TelegramError> {
        let req = serde_json::json!({
            "description": crate::profile_description(lang),
            "language_code": language_code(lang),
        });
        let _: bool = self.call("setMyDescription", &req).await?;
        Ok(())
    }

    /// Name, descriptions in each language, the command menu in the owner's chat only (none
    /// with a Mini App page, ADR 0030), and the photo. Each call adds a new photo to the bot's
    /// photo history.
    pub async fn set_profile(
        &self,
        owner_chat: i64,
        commands: Option<Lang>,
        photo_jpg: &[u8],
    ) -> Result<(), TelegramError> {
        let _: bool = self
            .call(
                "setMyName",
                &serde_json::json!({ "name": crate::PROFILE_NAME }),
            )
            .await?;
        for lang in Lang::ALL {
            self.set_short(lang).await?;
            self.set_description(lang).await?;
        }
        match commands {
            Some(lang) => self.set_commands(owner_chat, lang).await?,
            None => self.delete_commands(owner_chat).await?,
        }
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
/// A `code` entity for each Windows pair command: without it Telegram shows
/// `devicemesh-pair.ps` as a web link (`.ps` is a country domain) and cuts the command there.
/// Offsets and lengths count UTF-16 code units (Bot API, `MessageEntity`).
pub fn code_entities(text: &str) -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    let mut offset = 0;
    for line in text.split('\n') {
        let length = line.encode_utf16().count();
        if devicemesh_protocol::SignedViewerLink::parse(line).is_ok() && line.trim() == line {
            out.push(serde_json::json!({ "type": "pre", "offset": offset, "length": length }));
        } else {
            for (start, end) in ps_commands(line) {
                let at = offset + line[..start].encode_utf16().count();
                let len = line[start..end].encode_utf16().count();
                out.push(serde_json::json!({ "type": "code", "offset": at, "length": len }));
            }
        }
        offset += length + 1;
    }
    out
}

/// Byte ranges of `powershell -ExecutionPolicy Bypass -File "...ps1"` with the `-Name` options
/// that follow it, and the address after `-Bot`.
fn ps_commands(line: &str) -> Vec<(usize, usize)> {
    const HEAD: &str = "powershell -ExecutionPolicy Bypass -File \"";
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = line[from..].find(HEAD) {
        let start = from + i;
        let Some(q) = line[start + HEAD.len()..].find('"') else {
            break;
        };
        let mut end = start + HEAD.len() + q + 1;
        loop {
            let rest = &line[end..];
            let Some(opt) = rest.strip_prefix(" -") else {
                break;
            };
            let word = opt
                .split(|c: char| !c.is_ascii_alphabetic())
                .next()
                .unwrap_or_default();
            if word.is_empty() {
                break;
            }
            end += 2 + word.len();
            if word == "Bot" {
                let tail = &line[end..];
                if let Some(arg) = tail.strip_prefix(' ') {
                    let n = arg.find(' ').unwrap_or(arg.len());
                    let n = arg[..n].trim_end_matches([')', '.', ',']).len();
                    end += 1 + n;
                }
            }
        }
        out.push((start, end));
        from = end;
    }
    out
}

/// What the chat menu button opens (Bot API `MenuButton`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuButton<'a> {
    /// The live Mini App (ADR 0021). Only a live page can act from this launch.
    App(&'a str),
    /// The command list.
    Commands,
    /// Telegram's default. With no command list in the chat it shows no list (ADR 0030).
    Default,
}

/// Which menu button and command list the owner's chat gets (ADR 0030).
/// `page`: a Mini App page is set. `live`: the live page address, when live mode is on.
pub fn chat_menu<'a>(page: bool, live: Option<&'a str>) -> (MenuButton<'a>, bool) {
    match (live, page) {
        (Some(url), _) => (MenuButton::App(url), false),
        (None, true) => (MenuButton::Default, false),
        (None, false) => (MenuButton::Commands, true),
    }
}

/// The buttons for one reply in live mode (ADR 0021). The chat menu button opens the page with
/// its live link. A keyboard button would open the same page without initData, so it could only
/// use sendData, with Telegram's "Data from ..." note in the chat. Replies carry no such button
/// and take one that an earlier reply left off the screen.
pub fn live_markup(keys: &Keys, lang: Lang) -> serde_json::Value {
    markup(keys, None, lang).unwrap_or_else(|| serde_json::json!({ "remove_keyboard": true }))
}

/// One inline button that opens the bot's own page, for someone who has no setup yet.
pub fn setup_markup(page: &str, lang: Lang) -> serde_json::Value {
    let text = crate::ts!(lang, "Set up", "Quraşdır", "Настроить");
    serde_json::json!({ "inline_keyboard": [[{ "text": text, "web_app": { "url": page } }]] })
}

/// The buttons for one reply. `app_url`: the Mini App button (ADR 0011), on a reply keyboard.
/// A message has one `reply_markup`, so the inline Copy button replaces the keyboard
/// for that message; the keyboard from the earlier message stays on screen.
pub fn markup(keys: &Keys, app_url: Option<&str>, _lang: Lang) -> Option<serde_json::Value> {
    let open = app_url
        .map(|url| serde_json::json!([{ "text": "Open DeviceMesh", "web_app": { "url": url } }]));
    let rows: Vec<serde_json::Value> = match keys {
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

/// English texts are the default for every language without its own: an empty code.
fn language_code(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "",
        l => l.code(),
    }
}

/// A `multipart/form-data` body: `chat_id`, `caption` and one `document` part.
/// A form boundary from the file's own hash: the file cannot hold a line made of its own hash.
fn boundary_for(bytes: &[u8]) -> String {
    use sha2::Digest;
    let h = sha2::Sha256::digest(bytes);
    h.iter()
        .take(16)
        .fold(String::from("devicemesh"), |mut s, x| {
            use std::fmt::Write;
            let _ = write!(s, "{x:02x}");
            s
        })
}

fn multipart(boundary: &str, chat_id: i64, name: &str, bytes: &[u8], caption: &str) -> Vec<u8> {
    multipart_part(
        boundary,
        chat_id,
        ("document", "application/octet-stream"),
        name,
        bytes,
        caption,
    )
}

/// [`multipart`] with the file part's field name and content type: `("photo", "image/jpeg")`.
fn multipart_part(
    boundary: &str,
    chat_id: i64,
    (field_name, content_type): (&str, &str),
    name: &str,
    bytes: &[u8],
    caption: &str,
) -> Vec<u8> {
    // A header value: no quote, backslash or line break from the file name.
    let name: String = name
        .chars()
        .map(|c| {
            if matches!(c, '"' | '\\' | '\r' | '\n') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let mut b = Vec::with_capacity(bytes.len() + 512);
    for (field, value) in [
        ("chat_id", chat_id.to_string()),
        ("caption", caption.to_owned()),
    ] {
        b.extend_from_slice(
            format!(
                "--{boundary}\r\ncontent-disposition: form-data; name=\"{field}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    b.extend_from_slice(
        format!(
            "--{boundary}\r\ncontent-disposition: form-data; name=\"{field_name}\"; filename=\"{name}\"\r\ncontent-type: {content_type}\r\n\r\n"
        )
        .as_bytes(),
    );
    b.extend_from_slice(bytes);
    b.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    b
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod multipart_tests {
    #[test]
    fn the_body_has_three_parts_and_a_safe_file_name() {
        let b = super::multipart("XX", 42, "a\"b\r\n.txt", b"hi", "cap");
        let s = String::from_utf8(b).unwrap();
        assert_eq!(
            s,
            "--XX\r\ncontent-disposition: form-data; name=\"chat_id\"\r\n\r\n42\r\n\
             --XX\r\ncontent-disposition: form-data; name=\"caption\"\r\n\r\ncap\r\n\
             --XX\r\ncontent-disposition: form-data; name=\"document\"; filename=\"a_b__.txt\"\r\n\
             content-type: application/octet-stream\r\n\r\nhi\r\n--XX--\r\n"
        );
    }

    #[test]
    fn a_photo_part_is_named_photo_and_is_a_jpeg() {
        let b = super::multipart_part("XX", 42, ("photo", "image/jpeg"), "s.jpg", b"j", "c");
        let s = String::from_utf8(b).unwrap();
        assert!(s.contains(
            "name=\"photo\"; filename=\"s.jpg\"\r\ncontent-type: image/jpeg\r\n\r\nj\r\n--XX--"
        ));
    }
}
