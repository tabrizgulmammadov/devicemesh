//! Files beyond Telegram's limits, through the Mini App: a download from a device to the phone
//! (up to 500 MiB, by `WebApp.downloadFile` on a one-time address of the bot), and a copy from one
//! device of the owner straight to another (`file_grant`, then `file_send_to`; the bytes never pass
//! the bot).

use crate::chatfile::ASK_TTL_MS;
use crate::{Bot, BotError};
use devicemesh_protocol::{
    Ask, AskReply, CommandId, DeviceId, FileEntry, FileGrant, FileName, FileSendTo, Folder, Op,
    PeerAddrs, PeerDevice, PeerKey, Uuid,
};

/// Telegram takes documents of at most 50 MB from a bot (`sendDocument`).
pub const TELEGRAM_SEND_MAX: u64 = 50_000_000;

/// A download address works this long after the page asked for it, once.
pub const DOWNLOAD_TTL_MS: u64 = 5 * 60_000;

/// Bytes of the bot's download body in one message.
pub type Chunk = Result<Vec<u8>, String>;

/// Where a download's bytes go: the open HTTP response of `GET /v1/dl/<token>`. An `Err` ends the
/// response with an error, so a broken copy never looks complete.
pub type Sink = tokio::sync::mpsc::Sender<Chunk>;

/// A download that the page asked for, waiting for the phone's request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadTicket {
    /// 32 random bytes, hex: the one-time address.
    pub token: String,
    pub device: DeviceId,
    pub folder: Folder,
    pub name: FileName,
    pub size: u64,
    pub expires_at: u64,
}

/// A device-to-device copy whose grant is on its way to the receiver.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PeerSend {
    pub sender: DeviceId,
    pub receiver: DeviceId,
    /// The sender's folder that holds the file.
    pub folder: Folder,
    /// The receiver's folder that the file goes to.
    pub into: Folder,
    pub name: FileName,
    pub transfer_id: Uuid,
    pub chat_id: i64,
    pub expires_at: u64,
    /// Started by the sender itself (`Ask::Send`): the answer goes back to its request, not as a
    /// `file_send_to` dial.
    pub reply: bool,
}

/// A copy that a device started and the bot answered with `Go`, until its `Sent`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GoSent {
    pub from: DeviceId,
    pub to: DeviceId,
    pub name: FileName,
    pub at: u64,
}

/// What the main loop does with a device's request.
#[derive(Debug, PartialEq)]
pub struct AgentAsk {
    /// Answer now.
    pub reply: Option<AskReply>,
    /// Answer when this grant dial is done ([`Bot::take_agent_replies`]).
    pub wait: Option<CommandId>,
    /// A line for the owner's chat.
    pub chat: Option<String>,
}

/// Requests of one device per minute, at most: the list, and grants (a send is at most
/// [`devicemesh_protocol::MAX_SEND_FILES`] files).
pub const MAX_LIST_ASKS: usize = 10;
pub const MAX_SEND_ASKS: usize = 40;
/// A `Go` waits for its `Sent` this long.
pub const GO_SENT_TTL_MS: u64 = 60 * 60_000;
/// `Go`s kept for their `Sent`, at most.
pub const MAX_GO_SENT: usize = 64;

impl Bot {
    /// Can this device send files over 50 MiB and to other devices? The same as
    /// [`Bot::file_get_gate`].
    pub(crate) fn big_file_gate(&self, id: DeviceId) -> Result<(), String> {
        let l = self.lang();
        if !crate::updates::version_at_least(&self.agent_version(id), crate::MIN_AGENT) {
            let first = crate::MIN_AGENT;
            let device = self.name(id);
            return Err(t!(
                l,
                "{device} needs DeviceMesh {first} or newer for this. Update it first.",
                "Bunun üçün {device} cihazında DeviceMesh {first} və ya daha yeni versiya \
                    olmalıdır. Əvvəlcə onu yeniləyin.",
                "Для этого {device} нужен DeviceMesh {first} или новее. Сначала обновите его.",
            ));
        }
        self.file_get_gate(id)
    }

    fn agent_version(&self, id: DeviceId) -> String {
        self.state
            .registry
            .get(id)
            .and_then(|d| d.agent_version.as_ref())
            .map(|f| f.value.clone())
            .unwrap_or_default()
    }

    /// The fresh listing entry `n` of this device, or the note why there is none.
    pub(crate) fn listed(
        &self,
        id: DeviceId,
        n: u8,
        now_ms: u64,
    ) -> Result<(Folder, FileEntry), String> {
        self.file_lists
            .get(&id)
            .filter(|l| now_ms.saturating_sub(l.at_ms) < ASK_TTL_MS)
            .and_then(|l| Some((l.folder, l.files.get(usize::from(n))?.clone())))
            .filter(|(_, f)| FileName::new(&f.name).is_ok())
            .ok_or_else(|| {
                ts!(
                    self.lang(),
                    "This list is old: open Files on device again.",
                    "Bu siyahı köhnədir: \"Cihazdakı fayllar\" bölməsini yenidən açın.",
                    "Этот список устарел: откройте «Файлы на устройстве» ещё раз.",
                )
                .into()
            })
    }

    /// The listing of this device for the page, when it is fresh (live mode only).
    pub(crate) fn page_listing(&self, id: DeviceId, now_ms: u64) -> Option<serde_json::Value> {
        let l = self.file_lists.get(&id)?;
        if now_ms.saturating_sub(l.at_ms) >= ASK_TTL_MS {
            return None;
        }
        Some(
            l.files
                .iter()
                .map(|f| serde_json::json!({ "n": f.name, "s": f.size, "m": f.modified }))
                .collect(),
        )
    }

    /// The folder and page of the fresh listing for the page: `{"f":"documents","p":0,"n":3}`,
    /// `n` the number of pages (live mode only).
    pub(crate) fn page_listing_place(
        &self,
        id: DeviceId,
        now_ms: u64,
    ) -> Option<serde_json::Value> {
        let l = self.file_lists.get(&id)?;
        if now_ms.saturating_sub(l.at_ms) >= ASK_TTL_MS {
            return None;
        }
        Some(serde_json::json!({ "f": l.folder.code(), "p": l.page, "n": l.pages() }))
    }

    /// The page's "Download": mint a one-time address for entry `n`. Err: the note for the page.
    pub(crate) fn file_download(&mut self, id: DeviceId, n: u8, now_ms: u64) -> Result<(), String> {
        let (folder, entry) = self.listed(id, n, now_ms)?;
        if entry.size > devicemesh_protocol::MAX_GET_BYTES {
            return Err(ts!(
                self.lang(),
                "This file is over 500 MB.",
                "Bu fayl 500 MB-dan böyükdür.",
                "Этот файл больше 500 МБ.",
            )
            .into());
        }
        if entry.size > 50 * 1024 * 1024 {
            self.big_file_gate(id)?;
        } else {
            self.file_get_gate(id)?;
        }
        let token: String = devicemesh_protocol::random_bytes::<32>()
            .map_err(|e| e.to_string())?
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let name = FileName::new(&entry.name).map_err(|e| e.to_string())?;
        self.dl_minted = Some(DownloadTicket {
            token,
            device: id,
            folder,
            name,
            size: entry.size,
            expires_at: now_ms + DOWNLOAD_TTL_MS,
        });
        Ok(())
    }

    /// The address that the page's last "Download" made; the main loop keeps it for the request.
    pub fn take_download_ticket(&mut self) -> Option<DownloadTicket> {
        self.dl_minted.take()
    }

    /// The phone asked for a minted address: get the file from the device into `sink`.
    pub fn start_download(
        &mut self,
        ticket: &DownloadTicket,
        sink: Sink,
        now_ms: u64,
    ) -> Result<(), BotError> {
        let chat_id = self.owner_user.unwrap_or_default();
        let update_id = self.last_update_id.unwrap_or(0);
        let command_id = self.queue_dial(
            update_id,
            chat_id,
            crate::folders::get_op(ticket.folder, ticket.name),
            ticket.device,
            now_ms,
            false,
        )?;
        self.sinks.insert(command_id, (sink, ticket.size));
        Ok(())
    }

    /// Where the dial `id` sends its bytes, and how many it must send.
    pub fn take_sink(&mut self, id: CommandId) -> Option<(Sink, u64)> {
        self.sinks.remove(&id)
    }

    /// The page's "To device": entry `n` of `from` goes to folder `into` of `to`. First the grant
    /// to `to`; when it is there, [`Bot::peer_granted`] tells `from` to send. Ok: the note for the
    /// page.
    pub(crate) fn peer_send(
        &mut self,
        update_id: i64,
        chat_id: i64,
        (from, n): (DeviceId, u8),
        (to, into): (DeviceId, Folder),
        now_ms: u64,
    ) -> Result<String, BotError> {
        let l = self.lang();
        if from == to {
            return Ok(ts!(
                l,
                "Pick another device.",
                "Başqa cihaz seçin.",
                "Выберите другое устройство.",
            )
            .into());
        }
        let (folder, entry) = match self.listed(from, n, now_ms) {
            Ok(e) => e,
            Err(why) => return Ok(why),
        };
        if let Err(why) = self
            .big_file_gate(from)
            .and_then(|()| self.big_file_gate(to))
            .and_then(|()| self.put_folder_gate(to, into))
        {
            return Ok(why);
        }
        if entry.size > devicemesh_protocol::MAX_FILE_BYTES {
            return Ok(ts!(
                l,
                "This file is over 500 MB.",
                "Bu fayl 500 MB-dan böyükdür.",
                "Этот файл больше 500 МБ.",
            )
            .into());
        }
        let name = FileName::new(&entry.name).map_err(|e| BotError::Usage(e.to_string()))?;
        if self
            .queue_file_grant(
                update_id,
                chat_id,
                (from, folder),
                (to, into),
                name,
                now_ms,
                false,
            )?
            .is_none()
        {
            return Ok(String::new());
        }
        let (a, b) = (self.name(from), self.name(to));
        let place = crate::folders::folder_name(l, into);
        Ok(t!(
            l,
            "{name}: {a} sends it straight to the {place} folder of {b}.",
            "{name}: {a} onu birbaşa {b} cihazının {place} qovluğuna göndərir.",
            "{name}: {a} отправляет его напрямую в папку «{place}» на {b}.",
        ))
    }

    /// Queue the grant for `name` from `from` to folder `into` of `to` and remember the copy.
    /// None: `from` has no key in the registry.
    #[allow(clippy::too_many_arguments)]
    fn queue_file_grant(
        &mut self,
        update_id: i64,
        chat_id: i64,
        (from, folder): (DeviceId, Folder),
        (to, into): (DeviceId, Folder),
        name: FileName,
        now_ms: u64,
        reply: bool,
    ) -> Result<Option<CommandId>, BotError> {
        let Some(sender) = self.device_key(from) else {
            return Ok(None);
        };
        let transfer_id = Uuid::new_v4();
        let expires_at = now_ms + devicemesh_protocol::FILE_GRANT_TTL_MS - 60_000;
        let grant = FileGrant {
            sender: PeerKey(sender),
            transfer_id,
            name,
            expires_at,
            folder: into,
        };
        let command_id =
            self.queue_dial(update_id, chat_id, Op::FileGrant(grant), to, now_ms, false)?;
        self.peer_sends.insert(
            command_id,
            PeerSend {
                sender: from,
                receiver: to,
                folder,
                into,
                name,
                transfer_id,
                chat_id,
                expires_at,
                reply,
            },
        );
        Ok(Some(command_id))
    }

    /// The receiver answered a grant. Ok and still in time: tell the sender to send. Returns the
    /// chat text: empty when the copy goes on (its own result speaks then).
    pub(crate) fn peer_granted(
        &mut self,
        command_id: CommandId,
        granted: Result<(), String>,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        let Some(p) = self.peer_sends.remove(&command_id) else {
            return Ok(None);
        };
        let l = self.lang();
        let (b, name) = (self.name(p.receiver), p.name);
        // Err(None): no text for the chat (the registry lost the receiver's key).
        let send: Result<FileSendTo, Option<String>> = match granted {
            Err(why) => Err(Some(t!(
                l,
                "{b} cannot take {name} now: {why}",
                "{b} indi {name} faylını qəbul edə bilmir: {why}",
                "{b} сейчас не может принять {name}: {why}",
            ))),
            Ok(()) if now_ms >= p.expires_at => Err(Some(t!(
                l,
                "{name} was not sent: {b} answered too late. Try again.",
                "{name} göndərilmədi: {b} çox gec cavab verdi. Bir daha cəhd edin.",
                "{name} не отправлен: {b} ответил слишком поздно. Попробуйте ещё раз.",
            ))),
            Ok(()) => match self.device_key(p.receiver) {
                None => Err(None),
                Some(key) => {
                    let addrs = self
                        .state
                        .registry
                        .get(p.receiver)
                        .and_then(|d| d.addresses.as_ref())
                        .map_or_else(Vec::new, |f| {
                            peer_order(&crate::dial::socket_addrs(&f.value))
                        });
                    Ok(FileSendTo {
                        name,
                        folder: p.folder,
                        to: p.receiver,
                        key: PeerKey(key),
                        addrs: PeerAddrs::new(&addrs),
                        transfer_id: p.transfer_id,
                    })
                }
            },
        };
        // Started on the device: the answer goes back to its request.
        if p.reply {
            match send {
                Ok(to) => {
                    let a = self.name(p.sender);
                    self.go_sent
                        .retain(|_, g| now_ms.saturating_sub(g.at) < GO_SENT_TTL_MS);
                    if self.go_sent.len() >= MAX_GO_SENT
                        && let Some(old) = self
                            .go_sent
                            .iter()
                            .min_by_key(|(_, g)| g.at)
                            .map(|(id, _)| *id)
                    {
                        self.go_sent.remove(&old);
                    }
                    self.go_sent.insert(
                        p.transfer_id,
                        GoSent {
                            from: p.sender,
                            to: p.receiver,
                            name,
                            at: now_ms,
                        },
                    );
                    let chat = t!(
                        l,
                        "{a} is sending {name} to {b}.",
                        "{a} {name} faylını {b} cihazına göndərir.",
                        "{a} отправляет {name} на {b}.",
                    );
                    self.agent_replies
                        .push((command_id, AskReply::Go { to }, Some(chat)));
                }
                Err(reason) => {
                    let reason = reason.unwrap_or_else(|| format!("{b} has no key"));
                    self.agent_replies
                        .push((command_id, AskReply::No { reason }, None));
                }
            }
            return Ok(Some(String::new()));
        }
        let send = match send {
            Ok(send) => send,
            Err(text) => return Ok(Some(text.unwrap_or_default())),
        };
        let update_id = self.last_update_id.unwrap_or(0);
        let command_id = self.queue_dial(
            update_id,
            p.chat_id,
            Op::FileSendTo(send),
            p.sender,
            now_ms,
            false,
        )?;
        if !p.into.is_downloads() {
            // A few at a time; a lost entry only makes the text say Downloads.
            if self.peer_folders.len() >= 64 {
                self.peer_folders.clear();
            }
            self.peer_folders.insert(command_id, p.into);
        }
        Ok(Some(String::new()))
    }

    /// Answers for devices' send requests whose grant dial ended, with a chat line each may add.
    pub fn take_agent_replies(&mut self) -> Vec<(CommandId, AskReply, Option<String>)> {
        std::mem::take(&mut self.agent_replies)
    }

    /// The keys of the authorized devices: the only keys that may ask this bot anything.
    pub fn device_keys(&self) -> std::collections::HashSet<[u8; 32]> {
        self.state
            .registry
            .devices()
            .filter(|d| d.auth == crate::registry::AuthState::Authorized)
            .filter_map(|d| devicemesh_protocol::key_from_text(&d.public_key).ok())
            .map(|k| k.to_bytes())
            .collect()
    }

    /// A request from the device with key `device_key` (`ASK_ALPN`).
    pub fn agent_ask(
        &mut self,
        device_key: [u8; 32],
        ask: Ask,
        now_ms: u64,
    ) -> Result<AgentAsk, BotError> {
        let no = |reason: String| AgentAsk {
            reply: Some(AskReply::No { reason }),
            wait: None,
            chat: None,
        };
        let l = self.lang();
        let Some(from) = self
            .state
            .registry
            .devices()
            .find(|d| {
                d.auth == crate::registry::AuthState::Authorized
                    && devicemesh_protocol::key_from_text(&d.public_key)
                        .is_ok_and(|k| k.to_bytes() == device_key)
            })
            .map(|d| d.device_id)
        else {
            return Ok(no("this device is not paired with this bot".into()));
        };
        let (limit, kind) = match ask {
            Ask::Devices => (MAX_LIST_ASKS, 0u8),
            Ask::Send { .. } => (MAX_SEND_ASKS, 1),
            Ask::Sent { .. } => (usize::MAX, 2),
            // The main loop takes events (`Bot::device_event`) before this.
            Ask::Event { .. } => return Ok(no("not here".into())),
        };
        if limit != usize::MAX {
            let times = self.ask_times.entry((from, kind)).or_default();
            times.retain(|t| now_ms.saturating_sub(*t) < 60_000);
            if times.len() >= limit {
                return Ok(no("too many requests; wait a minute".into()));
            }
            times.push(now_ms);
        }
        match ask {
            Ask::Event { .. } => Ok(no("not here".into())),
            Ask::Devices => {
                let mut devices: Vec<PeerDevice> = self
                    .state
                    .registry
                    .devices()
                    .filter(|d| d.device_id != from && self.big_file_gate(d.device_id).is_ok())
                    .map(|d| PeerDevice {
                        id: d.device_id,
                        name: devicemesh_protocol::cut_text(
                            &self.name(d.device_id),
                            devicemesh_protocol::MAX_PEER_NAME,
                        ),
                        os: devicemesh_protocol::cut_text(
                            &d.os.as_ref().map(|f| f.value.clone()).unwrap_or_default(),
                            devicemesh_protocol::MAX_PEER_NAME,
                        ),
                    })
                    .collect();
                devices.sort_by_key(|d| d.name.to_lowercase());
                Ok(AgentAsk {
                    reply: Some(AskReply::Devices { devices }),
                    wait: None,
                    chat: None,
                })
            }
            Ask::Send { to, name, size } => {
                if to == from {
                    return Ok(no("pick another device".into()));
                }
                if size == 0 || size > devicemesh_protocol::MAX_FILE_BYTES {
                    return Ok(no("a file can be 1 byte to 500 MB".into()));
                }
                if let Err(why) = self.big_file_gate(to) {
                    return Ok(no(why));
                }
                let chat_id = self.owner_user.unwrap_or_default();
                let update_id = self.last_update_id.unwrap_or(0);
                // A file that a person at the device picked: not from a listed folder.
                let from = (from, Folder::Downloads);
                let to = (to, Folder::Downloads);
                match self.queue_file_grant(update_id, chat_id, from, to, name, now_ms, true)? {
                    Some(id) => Ok(AgentAsk {
                        reply: None,
                        wait: Some(id),
                        chat: None,
                    }),
                    None => Ok(no("this device has no key".into())),
                }
            }
            Ask::Sent {
                transfer_id,
                ok,
                text,
            } => {
                let Some(g) = self
                    .go_sent
                    .get(&transfer_id)
                    .copied()
                    .filter(|g| g.from == from)
                else {
                    return Ok(no("unknown transfer".into()));
                };
                self.go_sent.remove(&transfer_id);
                let (a, b, name) = (self.name(g.from), self.name(g.to), g.name);
                let text = devicemesh_protocol::cut_text(&text, devicemesh_protocol::MAX_REASON);
                let chat = if ok {
                    t!(
                        l,
                        "{name}: {a} sent it to {b} ({text}).",
                        "{name}: {a} onu {b} cihazına göndərdi ({text}).",
                        "{name}: {a} отправил его на {b} ({text}).",
                    )
                } else {
                    t!(
                        l,
                        "{name} did not reach {b}: {text}",
                        "{name} {b} cihazına çatmadı: {text}",
                        "{name} не дошёл до {b}: {text}",
                    )
                };
                Ok(AgentAsk {
                    reply: Some(AskReply::Noted),
                    wait: None,
                    chat: Some(chat),
                })
            }
        }
    }

    fn device_key(&self, id: DeviceId) -> Option<[u8; 32]> {
        let rec = self.state.registry.get(id)?;
        devicemesh_protocol::key_from_text(&rec.public_key)
            .ok()
            .map(|k| k.to_bytes())
    }
}

/// The receiver's addresses for a device-to-device copy: public ones first, so a long list of VPN
/// and local addresses does not push them past [`devicemesh_protocol::MAX_PEER_ADDRS`].
fn peer_order(addrs: &[std::net::SocketAddr]) -> Vec<std::net::SocketAddr> {
    let public = |a: &std::net::SocketAddr| match a.ip() {
        std::net::IpAddr::V4(v4) => {
            !(v4.is_private() || v4.is_loopback() || v4.is_link_local() || v4.octets()[0] == 100)
        }
        std::net::IpAddr::V6(v6) => v6.segments()[0] & 0xe000 == 0x2000,
    };
    let mut out: Vec<_> = addrs.iter().copied().filter(public).collect();
    out.extend(addrs.iter().copied().filter(|a| !public(a)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_addresses_come_first() {
        let list: Vec<std::net::SocketAddr> = [
            "100.64.1.2:1",
            "192.168.0.5:1",
            "10.0.0.1:1",
            "85.132.65.34:47100",
            "[2001:db8::1]:47100",
        ]
        .iter()
        .map(|s| s.parse().unwrap_or_else(|_| unreachable!()))
        .collect();
        let out = peer_order(&list);
        assert_eq!(out[0].to_string(), "85.132.65.34:47100");
        assert_eq!(out[1].to_string(), "[2001:db8::1]:47100");
        assert_eq!(out.len(), list.len());
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod flow_tests {
    use super::*;
    use crate::chatfile::tests::{NOW, add_device, bot_with};

    fn listed(bot: &mut Bot, id: DeviceId) {
        let entry = |name: &str, size| FileEntry {
            name: name.into(),
            size,
            modified: NOW,
        };
        listed_in(
            bot,
            id,
            Folder::Downloads,
            vec![entry("a.txt", 10), entry("film.mp4", 300 * 1024 * 1024)],
        );
    }

    fn listed_in(bot: &mut Bot, id: DeviceId, folder: Folder, files: Vec<FileEntry>) {
        bot.file_lists.insert(
            id,
            crate::folders::FileListing {
                folder,
                page: 0,
                total: Some(2),
                files,
                at_ms: NOW,
            },
        );
    }

    #[test]
    fn a_download_needs_a_fresh_listing_and_the_floor_agent() {
        let (mut bot, id) = bot_with("macos", true);
        assert!(bot.file_download(id, 0, NOW).unwrap_err().contains("old"));
        listed(&mut bot, id);
        bot.file_download(id, 0, NOW + 1).unwrap();
        let t = bot.take_download_ticket().unwrap();
        assert_eq!((t.name.as_str(), t.size, t.device), ("a.txt", 10, id));
        assert_eq!(t.token.len(), 64);
        assert_eq!(t.expires_at, NOW + 1 + DOWNLOAD_TTL_MS);
        assert!(bot.take_download_ticket().is_none(), "taken once");
        // Big: an agent older than the floor cannot send it.
        bot.state
            .registry
            .accept_hello(id, u64::MAX - 3000 + 2001, "1.3.9");
        assert!(
            bot.file_download(id, 1, NOW + 1)
                .unwrap_err()
                .contains(crate::MIN_AGENT)
        );
        bot.state
            .registry
            .accept_hello(id, u64::MAX - 3000 + 2002, crate::MIN_AGENT);
        bot.file_download(id, 1, NOW + 1).unwrap();
        let big = bot.take_download_ticket().unwrap();
        assert_ne!(big.token, t.token);
        // The phone came: one file_get dial with the sink.
        let (sink, _rx) = tokio::sync::mpsc::channel(1);
        bot.start_download(&big, sink, NOW + 2).unwrap();
        let dials = bot.take_dials();
        assert_eq!(dials.len(), 1);
        assert_eq!(dials[0].op, Op::FileGet(big.name));
        assert_eq!(
            bot.take_sink(dials[0].command_id).map(|(_, s)| s),
            Some(big.size)
        );
        // A listing past its time is old again.
        assert!(bot.listed(id, 0, NOW + ASK_TTL_MS).is_err());
    }

    #[test]
    fn to_another_device_the_grant_goes_first_then_the_send() {
        let (mut bot, a) = bot_with("macos", true);
        let b = add_device(&mut bot, "linux", true, 20);
        listed(&mut bot, a);
        // Both need the floor agent.
        bot.state
            .registry
            .accept_hello(a, u64::MAX - 3000 + 2001, "1.3.9");
        let note = bot
            .peer_send(1, 111, (a, 1), (b, Folder::Downloads), NOW)
            .unwrap();
        assert!(note.contains(crate::MIN_AGENT), "{note}");
        bot.state
            .registry
            .accept_hello(a, u64::MAX - 3000 + 2003, crate::MIN_AGENT);
        bot.state
            .registry
            .accept_hello(b, u64::MAX - 3000 + 2004, crate::MIN_AGENT);
        assert!(bot.take_dials().is_empty());
        assert!(
            bot.peer_send(1, 111, (a, 1), (a, Folder::Downloads), NOW)
                .unwrap()
                .contains("another")
        );
        let note = bot
            .peer_send(1, 111, (a, 1), (b, Folder::Downloads), NOW)
            .unwrap();
        assert!(
            note.contains("film.mp4") && note.contains("straight"),
            "{note}"
        );
        let dials = bot.take_dials();
        assert_eq!(dials.len(), 1);
        assert_eq!(dials[0].target.device_id, b);
        let Op::FileGrant(grant) = dials[0].op else {
            panic!("{:?}", dials[0].op);
        };
        assert_eq!(grant.name.as_str(), "film.mp4");
        assert_eq!(Some(grant.sender.0), bot.device_key(a));
        // B said no: the chat hears why, and A is not asked.
        let text = bot
            .peer_granted(dials[0].command_id, Err("no helper".into()), NOW + 1)
            .unwrap()
            .unwrap();
        assert!(text.contains("no helper"), "{text}");
        assert!(bot.take_dials().is_empty());
        // Again, and B says yes: A gets the send with B's key and the same transfer.
        bot.peer_send(2, 111, (a, 1), (b, Folder::Downloads), NOW)
            .unwrap();
        let grant_dial = bot.take_dials().remove(0);
        let Op::FileGrant(grant) = grant_dial.op else {
            panic!();
        };
        let text = bot
            .peer_granted(grant_dial.command_id, Ok(()), NOW + 1)
            .unwrap()
            .unwrap();
        assert_eq!(text, "");
        let dials = bot.take_dials();
        assert_eq!(dials.len(), 1);
        assert_eq!(dials[0].target.device_id, a);
        let Op::FileSendTo(send) = dials[0].op else {
            panic!("{:?}", dials[0].op);
        };
        assert_eq!(send.to, b);
        assert_eq!(send.transfer_id, grant.transfer_id);
        assert_eq!(Some(send.key.0), bot.device_key(b));
        // An unknown command is not a peer send.
        assert_eq!(
            bot.peer_granted(CommandId::new(), Ok(()), NOW).unwrap(),
            None
        );
    }

    #[test]
    fn to_another_folder_of_the_other_device_only_from_1_10() {
        let (mut bot, a) = bot_with("macos", true);
        let b = add_device(&mut bot, "linux", true, 20);
        listed(&mut bot, a);
        bot.state
            .registry
            .accept_hello(a, u64::MAX - 3000 + 2003, crate::MIN_AGENT);
        bot.state
            .registry
            .accept_hello(b, u64::MAX - 3000 + 2004, crate::FEATURES_1_9_AGENT);
        // B is older than 1.10.0: no grant, and the owner is told to update it.
        let note = bot
            .peer_send(1, 111, (a, 1), (b, Folder::Documents), NOW)
            .unwrap();
        assert!(
            note.contains("1.10.0") && note.contains("only in Downloads"),
            "{note}"
        );
        assert!(bot.take_dials().is_empty());
        // From 1.10.0 the grant names the folder, and the result text says where it went.
        bot.state
            .registry
            .accept_hello(b, u64::MAX - 3000 + 2005, crate::FEATURES_1_10_AGENT);
        let note = bot
            .peer_send(1, 111, (a, 1), (b, Folder::Documents), NOW)
            .unwrap();
        assert!(note.contains("Documents folder of"), "{note}");
        let grant_dial = bot.take_dials().remove(0);
        let Op::FileGrant(grant) = grant_dial.op else {
            panic!("{:?}", grant_dial.op);
        };
        assert_eq!(grant.folder, Folder::Documents);
        bot.peer_granted(grant_dial.command_id, Ok(()), NOW + 1)
            .unwrap();
        let send = bot.take_dials().remove(0);
        assert!(matches!(send.op, Op::FileSendTo(_)));
        assert_eq!(
            bot.peer_folders.get(&send.command_id),
            Some(&Folder::Documents)
        );
        // Downloads: the grant has the older form.
        bot.peer_send(2, 111, (a, 1), (b, Folder::Downloads), NOW)
            .unwrap();
        let Op::FileGrant(grant) = bot.take_dials().remove(0).op else {
            panic!();
        };
        assert_eq!(grant.folder, Folder::Downloads);
    }

    #[test]
    fn a_device_asks_for_the_list_a_grant_per_file_and_tells_the_outcome() {
        let (mut bot, a) = bot_with("macos", true);
        let b = add_device(&mut bot, "linux", true, 20);
        bot.state.registry.accept_hello(b, u64::MAX - 998, "1.3.9");
        let key_a = bot.device_key(a).unwrap();
        let name = FileName::new("photo.jpg").unwrap();
        // A key the bot does not know gets nothing.
        let r = bot.agent_ask([7; 32], Ask::Devices, NOW).unwrap();
        assert!(matches!(r.reply, Some(AskReply::No { .. })), "{r:?}");
        // B is too old to take a file: not in the list, and a send to it is refused.
        let r = bot.agent_ask(key_a, Ask::Devices, NOW).unwrap();
        assert_eq!(r.reply, Some(AskReply::Devices { devices: vec![] }));
        let send = Ask::Send {
            to: b,
            name,
            size: 10,
        };
        let r = bot.agent_ask(key_a, send.clone(), NOW).unwrap();
        assert!(matches!(r.reply, Some(AskReply::No { .. })), "{r:?}");
        bot.state
            .registry
            .accept_hello(b, u64::MAX - 3000 + 2005, crate::MIN_AGENT);
        let r = bot.agent_ask(key_a, Ask::Devices, NOW).unwrap();
        let Some(AskReply::Devices { devices }) = r.reply else {
            panic!("{r:?}");
        };
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].id, b);
        // Not to itself, and 1 byte to 500 MB.
        for bad in [
            Ask::Send {
                to: a,
                name,
                size: 10,
            },
            Ask::Send {
                to: b,
                name,
                size: 0,
            },
            Ask::Send {
                to: b,
                name,
                size: devicemesh_protocol::MAX_FILE_BYTES + 1,
            },
        ] {
            let r = bot.agent_ask(key_a, bad, NOW).unwrap();
            assert!(matches!(r.reply, Some(AskReply::No { .. })), "{r:?}");
        }
        assert!(bot.take_dials().is_empty());
        // A good send waits on B's grant, which goes out first.
        let r = bot.agent_ask(key_a, send.clone(), NOW).unwrap();
        let wait = r.wait.unwrap();
        assert!(r.reply.is_none());
        let dials = bot.take_dials();
        assert_eq!(dials.len(), 1);
        assert_eq!(dials[0].command_id, wait);
        assert_eq!(dials[0].target.device_id, b);
        let Op::FileGrant(grant) = dials[0].op else {
            panic!("{:?}", dials[0].op);
        };
        // B said yes: the answer is Go with B's key, and no dial to A (A asked itself).
        assert_eq!(
            bot.peer_granted(wait, Ok(()), NOW + 1).unwrap(),
            Some(String::new())
        );
        assert!(bot.take_dials().is_empty());
        let replies = bot.take_agent_replies();
        assert_eq!(replies.len(), 1);
        let (id, AskReply::Go { to }, Some(chat)) = &replies[0] else {
            panic!("{replies:?}");
        };
        assert_eq!(*id, wait);
        assert_eq!(to.to, b);
        assert_eq!(to.transfer_id, grant.transfer_id);
        assert_eq!(Some(to.key.0), bot.device_key(b));
        assert!(chat.contains("photo.jpg"), "{chat}");
        assert!(bot.take_agent_replies().is_empty());
        // The outcome goes in the chat once; only A may tell it.
        let sent = |ok| Ask::Sent {
            transfer_id: grant.transfer_id,
            ok,
            text: "photo.jpg".into(),
        };
        let key_b = bot.device_key(b).unwrap();
        let r = bot.agent_ask(key_b, sent(true), NOW + 2).unwrap();
        assert!(matches!(r.reply, Some(AskReply::No { .. })), "{r:?}");
        let r = bot.agent_ask(key_a, sent(true), NOW + 2).unwrap();
        assert_eq!(r.reply, Some(AskReply::Noted));
        assert!(r.chat.unwrap().contains("photo.jpg"));
        let r = bot.agent_ask(key_a, sent(true), NOW + 3).unwrap();
        assert!(matches!(r.reply, Some(AskReply::No { .. })), "{r:?}");
        // B said no to another file: the answer is No with the reason.
        let r = bot.agent_ask(key_a, send, NOW + 4).unwrap();
        bot.take_dials();
        bot.peer_granted(r.wait.unwrap(), Err("no helper".into()), NOW + 5)
            .unwrap();
        let replies = bot.take_agent_replies();
        assert!(
            matches!(&replies[0].1, AskReply::No { reason } if reason.contains("no helper")),
            "{replies:?}"
        );
    }

    #[test]
    fn a_device_may_ask_only_so_often() {
        let (mut bot, a) = bot_with("macos", true);
        let key_a = bot.device_key(a).unwrap();
        for i in 0..MAX_LIST_ASKS as u64 {
            let r = bot.agent_ask(key_a, Ask::Devices, NOW + i).unwrap();
            assert!(matches!(r.reply, Some(AskReply::Devices { .. })), "{r:?}");
        }
        let r = bot.agent_ask(key_a, Ask::Devices, NOW + 100).unwrap();
        assert!(matches!(r.reply, Some(AskReply::No { .. })), "{r:?}");
        // A minute later it may ask again.
        let r = bot.agent_ask(key_a, Ask::Devices, NOW + 60_001).unwrap();
        assert!(matches!(r.reply, Some(AskReply::Devices { .. })), "{r:?}");
        assert!(bot.device_keys().contains(&key_a));
    }

    #[test]
    fn the_page_actions_carry_their_entry_and_receiver() {
        use crate::app::AppAction;
        let (a, b) = (DeviceId::new(), DeviceId::new());
        let p = |j: String| AppAction::parse(&j);
        assert_eq!(
            p(format!(r#"{{"v":2,"op":"download","dev":"{a}","n":3}}"#)),
            Some(AppAction::Download(a, 3))
        );
        assert_eq!(
            p(format!(r#"{{"v":2,"op":"fileget","dev":"{a}","n":0}}"#)),
            Some(AppAction::FileGet(a, 0))
        );
        assert_eq!(
            p(format!(
                r#"{{"v":2,"op":"peersend","dev":"{a}","to":"{b}","n":1}}"#
            )),
            Some(AppAction::PeerSend(a, b, 1, Folder::Downloads))
        );
        assert_eq!(
            p(format!(
                r#"{{"v":2,"op":"peersend","dev":"{a}","to":"{b}","n":1,"into":"pictures"}}"#
            )),
            Some(AppAction::PeerSend(a, b, 1, Folder::Pictures))
        );
        for bad in [
            format!(r#"{{"v":2,"op":"peersend","dev":"{a}","to":"{b}","n":1,"into":"Pictures"}}"#),
            format!(r#"{{"v":2,"op":"peersend","dev":"{a}","to":"{b}","n":1,"into":"../x"}}"#),
            format!(r#"{{"v":2,"op":"download","dev":"{a}","n":1,"into":"desktop"}}"#),
        ] {
            assert_eq!(p(bad.clone()), None, "{bad}");
        }
        for bad in [
            format!(r#"{{"v":2,"op":"download","dev":"{a}"}}"#),
            format!(r#"{{"v":2,"op":"download","dev":"{a}","n":1,"to":"{b}"}}"#),
            format!(r#"{{"v":2,"op":"peersend","dev":"{a}","n":1}}"#),
            r#"{"v":2,"op":"devices","n":1}"#.to_string(),
            format!(r#"{{"v":2,"op":"download","dev":"{a}","n":300}}"#),
        ] {
            assert_eq!(p(bad.clone()), None, "{bad}");
        }
    }

    #[test]
    fn the_snapshot_shows_big_files_and_the_listing_only_in_live_mode() {
        let (mut bot, id) = bot_with("macos", true);
        bot.state
            .registry
            .accept_hello(id, u64::MAX - 900, crate::MIN_AGENT);
        listed(&mut bot, id);
        let dev = |bot: &Bot| bot.app_snapshot(NOW + 1)["d"][0].clone();
        assert!(dev(&bot).get("fb").is_none() && dev(&bot).get("fl").is_none());
        bot.live_page = Some("https://example.org/app".into());
        let d = dev(&bot);
        assert_eq!(d["fb"], 1);
        assert_eq!(d["fl"][1]["n"], "film.mp4");
        assert_eq!(d["fl"][1]["s"], 300 * 1024 * 1024);
        // An old listing is gone from the page.
        assert!(
            bot.app_snapshot(NOW + ASK_TTL_MS)["d"][0]
                .get("fl")
                .is_none()
        );
    }

    #[test]
    fn a_file_of_another_folder_downloads_and_goes_on_from_that_folder() {
        let (mut bot, a) = bot_with("macos", true);
        let b = add_device(&mut bot, "linux", true, 20);
        for id in [a, b] {
            bot.state
                .registry
                .accept_hello(id, u64::MAX - 100, crate::FEATURES_1_9_AGENT);
        }
        let entry = FileEntry {
            name: "IMG_1.jpeg".into(),
            size: 60 * 1024 * 1024,
            modified: NOW,
        };
        listed_in(&mut bot, a, Folder::Pictures, vec![entry]);
        bot.file_download(a, 0, NOW).unwrap();
        let t = bot.take_download_ticket().unwrap();
        assert_eq!(t.folder, Folder::Pictures);
        let (sink, _rx) = tokio::sync::mpsc::channel(1);
        bot.start_download(&t, sink, NOW).unwrap();
        let name = FileName::new("IMG_1.jpeg").unwrap();
        assert_eq!(
            bot.take_dials()[0].op,
            Op::FileGetIn(devicemesh_protocol::FolderFile {
                folder: Folder::Pictures,
                name
            })
        );
        bot.peer_send(1, 111, (a, 0), (b, Folder::Downloads), NOW)
            .unwrap();
        let grant = bot.take_dials().remove(0);
        bot.peer_granted(grant.command_id, Ok(()), NOW + 1).unwrap();
        let Op::FileSendTo(send) = bot.take_dials()[0].op else {
            panic!();
        };
        assert_eq!((send.folder, send.name), (Folder::Pictures, name));
    }
}
