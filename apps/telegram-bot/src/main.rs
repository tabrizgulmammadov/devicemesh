use devicemesh_bot::backup;
use devicemesh_bot::dial;
use devicemesh_bot::i18n::Lang;
use devicemesh_bot::join::{self, Claimed, JoinCall, JoinStore, Joins};
use devicemesh_bot::live;
use devicemesh_bot::mail::{self, MailOutcome};
use devicemesh_bot::outbox::{self, Outbox};
use devicemesh_bot::registry::Outcome;
use devicemesh_bot::relay_access;
use devicemesh_bot::screen::WebScreen;
use devicemesh_bot::selfupdate;
use devicemesh_bot::signup::{self, PageCall};
use devicemesh_bot::telegram::{self, Telegram};
use devicemesh_bot::{
    Bot, BotError, Config, InitInput, Keys, Live, Paths, Secret, TenantInput, WebEvent,
    default_dir, finish_controller_key, finish_controller_key_in_run, init, load, rebind_owner,
    rotate_controller_key, set_mail_password, tenant_init, tenant_remove,
};
use devicemesh_protocol::{SigningKey, VerifyingKey};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const USAGE: &str = "\
usage:
  devicemesh-bot [--config DIR] init --bot USERNAME --mail ADDRESS
  devicemesh-bot [--config DIR] rebind-owner
  devicemesh-bot [--config DIR] set-mail-password
  devicemesh-bot [--config DIR] rotate-controller-key [--finish]
  devicemesh-bot [--config DIR] run
  devicemesh-bot [--config DIR] service   (Windows: started by the service manager only)
  devicemesh-bot [--config DIR] profile
  devicemesh-bot [--config DIR] backup --out FILE
  devicemesh-bot [--config DIR] restore --from FILE
  devicemesh-bot [--config DIR] update-helper WORK   (started by the OS as root or SYSTEM only)

init reads the bot token from DEVICEMESH_BOT_TOKEN and the mail app password
from DEVICEMESH_MAIL_PASSWORD. set-mail-password reads DEVICEMESH_MAIL_PASSWORD.
profile sets the bot name, descriptions, command menu and photo. Run it after
the owner is bound and after an upgrade. rotate-controller-key starts a
controller key change, or shows the devices that still have the old key;
--finish deletes the old key (ADR 0019). backup writes an encrypted copy of
the installation, controller key included; restore puts it into an empty
folder on this or another computer. Both read the passphrase from
DEVICEMESH_BACKUP_PASSPHRASE (ADR 0022).";

/// How often the bot reads the mailbox. With IMAP IDLE a new message starts a read at once too.
const MAIL_POLL: Duration = Duration::from_secs(120);

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// The buttons for a reply. Each reply carries a fresh Mini App button, so its snapshot
/// is never older than the last reply.
fn buttons(config: &Config, bot: &Bot, keys: &Keys) -> Option<serde_json::Value> {
    if bot.live_page.is_some() {
        return Some(telegram::live_markup(keys, bot.lang()));
    }
    let url = config
        .miniapp_url
        .as_deref()
        .map(|base| bot.app_url(base, now_ms()));
    telegram::markup(keys, url.as_deref(), bot.lang())
}

/// The owner's chat menu button and command list (ADR 0030): with a Mini App page the chat
/// shows only the page: from the menu button in live mode, the page that the bot serves itself
/// (ADR 0035), from the keyboard button otherwise. Without a page, the command list.
async fn set_menu(tg: &Telegram, config: &Config, bot: &Bot, owner: i64) {
    let (button, commands) =
        telegram::chat_menu(config.miniapp_url.is_some(), bot.live_page.as_deref());
    if let Err(e) = tg.set_chat_menu_button(owner, button).await {
        devicemesh_store::log_line!("{e}; the chat menu button is not set");
    }
    // An older bot or a BotFather edit may have left another name ("DeviceMesh Dev").
    match tg.ensure_name().await {
        Ok(true) => devicemesh_store::log_line!("bot name set to {}", devicemesh_bot::PROFILE_NAME),
        Ok(false) => {}
        Err(e) => devicemesh_store::log_line!("{e}; the bot name is not changed"),
    }
    let r = if commands {
        tg.set_commands(owner, bot.lang()).await
    } else {
        tg.delete_commands(owner).await
    };
    if let Err(e) = r {
        devicemesh_store::log_line!("{e}; the chat command list is not changed");
    }
}

/// Queue a reply. A pairing code is sent at once and not kept for later: it expires,
/// and the owner can ask again.
async fn queue_reply(
    tg: &Telegram,
    config: &Config,
    bot: &mut Bot,
    outbox: &mut Outbox,
    (chat, text): (i64, String),
    keys: Keys,
) {
    if matches!(keys, Keys::Copy(_)) {
        match outbox::deliver(tg, chat, &text, buttons(config, bot, &keys)).await {
            Ok(id) => bot.code_sent(chat, id),
            Err(e) => devicemesh_store::log_line!("{e}; pairing code not sent"),
        }
    } else {
        outbox.push(chat, text, keys);
    }
}

type Done = tokio::sync::mpsc::UnboundedSender<(
    usize,
    devicemesh_bot::Dial,
    Option<Result<(), dial::DialError>>,
    Result<dial::Answer, dial::DialError>,
    Option<Option<Vec<u8>>>,
)>;

/// A dial can take dial::TIMEOUT, so each runs beside the main loop.
fn start_dials(t: &mut Tenant, i: usize, done: &Done) {
    for d in t.bot.take_dials() {
        let (c, tx) = (t.controllers.clone(), done.clone());
        let owner_id = t.bot.owner_id;
        let sink = t.bot.take_sink(d.command_id);
        tokio::spawn(async move {
            let (switched, r, fetched) = dial_one(c, owner_id, &d, sink).await;
            let _ = tx.send((i, d, switched, r, fetched));
        });
    }
}

/// One setup that this process serves: the owner's own, first, or another Telegram
/// account's, each with its own files, mailbox, devices and controller key.
struct Tenant {
    paths: Paths,
    config: Config,
    secret: Secret,
    bot: Bot,
    controllers: Controllers,
    outbox: Outbox,
    labels: mail::PendingLabels,
    /// A mailbox read is under way.
    reading: bool,
    /// Labels are being added.
    labeling: bool,
    /// The IMAP IDLE watch of its mailbox.
    watch: tokio::task::JoinHandle<()>,
    /// Its Mini App screen, in live mode (ADR 0031).
    screen: Option<Arc<WebScreen>>,
    /// Deleted with `/leave`: no longer served.
    gone: bool,
    /// Devices' send requests waiting for their grant dial.
    ask_waiting: AskWaiting,
}

/// What the host gives every setup it opens.
struct Host<'a> {
    config: &'a Config,
    live_page: Option<&'a str>,
    mail: &'a MailTx,
    /// Requests from devices (`ASK_ALPN`): who may ask, and the main loop's queue.
    asks: (&'a devicemesh_bot::ask::Allowed, &'a AskTx),
}

type AskTx = tokio::sync::mpsc::Sender<devicemesh_bot::ask::AskCall>;

/// A device's send request waiting for its grant dial, and since when.
type AskWaiting = std::collections::HashMap<
    devicemesh_protocol::CommandId,
    (
        tokio::sync::oneshot::Sender<devicemesh_protocol::AskReply>,
        std::time::Instant,
    ),
>;

/// Open one setup and start its mailbox watch. `guest`: another account's setup.
async fn open_tenant(
    paths: Paths,
    i: usize,
    guest: bool,
    host: &Host<'_>,
) -> Result<Tenant, Box<dyn std::error::Error>> {
    let (secret, config) = load(&paths)?;
    let mut bot = Bot::open(&paths)?;
    if bot.owner_id != config.owner_id {
        return Err(format!(
            "{} and the journal name different owners",
            paths.config().display()
        )
        .into());
    }
    bot.guest = guest;
    // Other setups use the host's relay and page.
    bot.relay = host.config.relay_url.clone();
    bot.mailbox = Some(config.mail_address.clone());
    bot.app = host.config.miniapp_url.is_some();
    bot.live_page = host.live_page.map(str::to_owned);
    // QR pairing goes through the live API (`api_url`).
    bot.join_url = host
        .live_page
        .and(host.config.api_url.as_deref())
        .map(str::to_owned);
    let controllers = bind_controllers(&bot, &secret, host.config.relay_url.as_ref()).await?;
    // Each controller endpoint also takes the devices' requests; a loop ends with its endpoint.
    for (key, endpoint) in controllers.iter() {
        tokio::spawn(devicemesh_bot::ask::serve(
            endpoint.clone(),
            key.verifying_key(),
            host.asks.0.clone(),
            host.asks.1.clone(),
        ));
    }
    // Viewer links are signed with the current controller key (threat T31). While a change is
    // open the bot holds both keys, so it can sign with the new one once the change ends.
    bot.set_link_keys(controllers.iter().map(|(k, _)| k.clone()).collect());
    // The screen in the Mini App (ADR 0031): the bot is the viewer, with a key in memory only.
    let screen = match host.live_page {
        Some(_) => {
            let s = WebScreen::new(tokio::runtime::Handle::current())?;
            bot.web_viewer = Some(s.viewer_key());
            Some(s)
        }
        None => None,
    };
    // `/mailoff` left no password: no mailbox watch and no reads (start_read).
    bot.mail_off = secret.mail_password.is_empty();
    let watch = if bot.mail_off {
        devicemesh_store::log_line!("Mail is off: the bot does not read the mailbox.");
        tokio::spawn(async {})
    } else {
        tokio::spawn(watch_mail(
            config.imap_server.clone(),
            config.mail_address.clone(),
            secret.mail_password.clone(),
            host.mail.clone(),
            i,
        ))
    };
    Ok(Tenant {
        paths,
        config,
        secret,
        bot,
        controllers,
        outbox: Outbox::default(),
        labels: mail::PendingLabels::default(),
        reading: false,
        labeling: false,
        watch,
        screen,
        gone: false,
        ask_waiting: AskWaiting::new(),
    })
}

/// A device's request: answer it now, or keep its answer for the grant dial (`agent_ask`).
/// A state write error of an event stops the bot, as for mail.
fn device_ask(
    tenants: &mut [Tenant],
    call: devicemesh_bot::ask::AskCall,
    done_tx: &Done,
) -> Result<(), BotError> {
    let found = tenants.iter().position(|t| {
        let (current, new) = t.bot.controller_keys();
        !t.gone && (current == call.controller || new == Some(call.controller))
    });
    let Some(i) = found else {
        let _ = call.reply.send(devicemesh_protocol::AskReply::No {
            reason: "this account is gone".into(),
        });
        return Ok(());
    };
    let t = &mut tenants[i];
    if let devicemesh_protocol::Ask::Event { envelope } = &call.ask {
        return device_event(t, call.device_key, envelope, call.reply);
    }
    match t.bot.agent_ask(call.device_key, call.ask, now_ms()) {
        Ok(a) => {
            if let (Some(chat), Some(user)) = (a.chat, t.bot.owner_user) {
                t.outbox.push(user, chat, Keys::App);
            }
            match (a.reply, a.wait) {
                (Some(reply), _) => {
                    let _ = call.reply.send(reply);
                }
                (None, Some(id)) => {
                    t.ask_waiting
                        .insert(id, (call.reply, std::time::Instant::now()));
                }
                (None, None) => {}
            }
        }
        Err(e) => {
            devicemesh_store::log_line!("device request: {e}");
            let _ = call.reply.send(devicemesh_protocol::AskReply::No {
                reason: "the bot could not do it".into(),
            });
        }
    }
    start_dials(&mut tenants[i], i, done_tx);
    Ok(())
}

/// An event straight from a device: on disk before the device hears `Noted`, so it never drops an
/// event that the bot does not hold.
fn device_event(
    t: &mut Tenant,
    device_key: [u8; 32],
    env: &devicemesh_protocol::Envelope,
    reply: tokio::sync::oneshot::Sender<devicemesh_protocol::AskReply>,
) -> Result<(), BotError> {
    let done = t
        .bot
        .device_event(device_key, env, now_ms())
        .and_then(|(r, notes)| {
            if r == devicemesh_protocol::AskReply::Noted {
                t.bot.state.save(&t.paths)?;
            }
            Ok((r, notes))
        });
    let (r, notes) = match done {
        Ok(d) => d,
        Err(e) => {
            let _ = reply.send(devicemesh_protocol::AskReply::No {
                reason: "the bot could not do it".into(),
            });
            return Err(e);
        }
    };
    let _ = reply.send(r);
    for (note, keys) in notes {
        devicemesh_store::log_line!("{note}");
        if let Some(chat) = t.bot.owner_user {
            t.outbox.push(chat, note, keys);
        }
    }
    Ok(())
}

/// Answers for devices whose grant dial ended.
fn answer_asks(t: &mut Tenant) {
    for (id, reply, chat) in t.bot.take_agent_replies() {
        if let (Some(chat), Some(user)) = (chat, t.bot.owner_user) {
            t.outbox.push(user, chat, Keys::App);
        }
        if let Some((tx, _)) = t.ask_waiting.remove(&id) {
            let _ = tx.send(reply);
        }
    }
    t.ask_waiting
        .retain(|_, (_, at)| at.elapsed() < std::time::Duration::from_secs(70));
}

/// Mailbox work that ran beside the main loop.
enum MailIn {
    /// IMAP IDLE saw new mail in this setup's mailbox.
    New(usize),
    Read(usize, Result<mail::Batch, mail::MailError>),
    /// Labels added, or the ones to try again.
    Labeled(usize, u32, Option<mail::Labels>),
}

type MailTx = tokio::sync::mpsc::UnboundedSender<MailIn>;

/// Read one setup's mailbox beside the main loop, unless a read is under way.
fn start_read(t: &mut Tenant, i: usize, tx: &MailTx) {
    if t.reading || t.gone || t.secret.mail_password.is_empty() {
        return;
    }
    t.reading = true;
    let (server, user, password) = (
        t.config.imap_server.clone(),
        t.config.mail_address.clone(),
        zeroize::Zeroizing::new(t.secret.mail_password.clone()),
    );
    let (pos, tx) = (t.bot.state.mail, tx.clone());
    tokio::spawn(async move {
        let r = mail::fetch_new(&server, &user, &password, pos).await;
        let _ = tx.send(MailIn::Read(i, r));
    });
}

/// Add the labels that wait, beside the main loop. A failure brings them back for the next read.
fn start_labels(t: &mut Tenant, i: usize, tx: &MailTx) {
    if t.labeling || t.labels.labels.is_empty() || t.secret.mail_password.is_empty() {
        return;
    }
    t.labeling = true;
    let labels = std::mem::take(&mut t.labels.labels);
    let uid_validity = t.labels.uid_validity;
    let (server, user, password) = (
        t.config.imap_server.clone(),
        t.config.mail_address.clone(),
        zeroize::Zeroizing::new(t.secret.mail_password.clone()),
    );
    let tx = tx.clone();
    tokio::spawn(async move {
        let back = match mail::add_labels(&server, &user, &password, uid_validity, &labels).await {
            Ok(()) => None,
            Err(e) => {
                devicemesh_store::log_line!("Labels not added: {e}; retry at the next read");
                Some(labels)
            }
        };
        let _ = tx.send(MailIn::Labeled(i, uid_validity, back));
    });
}

/// Answer one live page request (ADR 0021) and queue its chat reply.
async fn answer_live(
    tg: &Telegram,
    config: &Config,
    bot_token: &str,
    t: &mut Tenant,
    mut call: live::Call,
    downloads: &live::Downloads,
) -> Result<(), BotError> {
    let bot = &mut t.bot;
    // The phone came for a download that the page asked for: get the file into its response.
    if let Some(dl) = call.download.take() {
        bot.start_download(&dl.ticket, dl.sink, now_ms())?;
        let _ = call.answer.send((200, "{\"ok\":true}".into()));
        return Ok(());
    }
    let outcome = match call.file.take() {
        Some(file) => bot.live_file(call.user, file, now_ms())?,
        None => bot.live(bot_token, &call.init_data, &call.action, now_ms())?,
    };
    let (status, body) = match outcome {
        Live::Denied(status, why) => {
            devicemesh_store::log_line!("Mini App request refused: {why}");
            (status, serde_json::json!({ "ok": false, "error": why }))
        }
        Live::Done {
            text,
            screen,
            chat,
            snapshot,
        } => {
            let keys = bot.take_keys();
            if let Some(reply) = chat {
                queue_reply(tg, config, bot, &mut t.outbox, reply, keys).await;
            }
            // The grant went out: the page streams the screen with this token (ADR 0031).
            let token = match (screen, t.screen.as_ref()) {
                (Some(id), Some(web)) => Some(web.begin(id, bot.on_mac(id), bot.lang())?),
                _ => None,
            };
            // The page's "Download": the one-time address for Telegram's downloadFile.
            let dl = match (bot.take_download_ticket(), config.api_url.as_deref()) {
                (Some(ticket), Some(api)) => {
                    let url = format!("{api}{}{}", live::DOWNLOAD_PATH, ticket.token);
                    let name = ticket.name.to_string();
                    downloads.add(call.user, ticket, now_ms());
                    Some(serde_json::json!({ "url": url, "name": name }))
                }
                _ => None,
            };
            (
                200,
                serde_json::json!({ "ok": true, "text": text, "s": snapshot, "tk": token, "dl": dl }),
            )
        }
    };
    let _ = call.answer.send((status, body.to_string()));
    lang_menu(tg, config, &mut t.bot).await;
    Ok(())
}

/// Send what waits, journal the operation messages it sent, and edit those whose
/// restart or shutdown got its final result. A failed edit keeps the old text: the note has the result.
async fn send_all(
    tg: &Telegram,
    config: &Config,
    bot: &mut Bot,
    outbox: &mut Outbox,
) -> Result<(), BotError> {
    for (command, chat, id) in outbox.flush(tg, |k| buttons(config, bot, k)).await {
        bot.op_message(command, chat, id)?;
    }
    for e in bot.take_edits() {
        if let Err(err) = tg
            .edit_message_text(e.chat_id, e.message_id, &e.text, None)
            .await
        {
            devicemesh_store::log_line!("{err}; the operation message keeps its old text");
        }
    }
    for t in bot.take_taps() {
        if let Err(e) = tg
            .answer_callback(&t.callback_id, t.notice.as_deref())
            .await
        {
            devicemesh_store::log_line!("{e}; a menu button press was not answered");
        }
        if let Some(v) = t.view {
            let keys = buttons(config, bot, &v.keys);
            if let Err(e) = tg
                .edit_message_text(v.chat_id, v.message_id, &v.text, keys.as_ref())
                .await
                && !e.unchanged()
            {
                devicemesh_store::log_line!("{e}; the menu keeps its old view");
            }
        }
    }
    // A device page that its Refresh redraws with the answer. After the taps, so the
    // "Asking" view of the press never comes after it.
    for v in bot.take_redraws() {
        let keys = buttons(config, bot, &v.keys);
        if let Err(e) = tg
            .edit_message_text(v.chat_id, v.message_id, &v.text, keys.as_ref())
            .await
            && !e.unchanged()
        {
            devicemesh_store::log_line!("{e}; the device page keeps its old view");
        }
    }
    Ok(())
}

/// Delete the messages that show a pairing code that no longer works (TELEGRAM_INTEGRATION.md).
async fn delete_closed_codes(tg: &Telegram, bot: &mut Bot) {
    for (chat, message_id) in bot.take_closed_codes(now_ms()) {
        if let Err(e) = tg.delete_message(chat, message_id).await {
            devicemesh_store::log_line!("Pairing code message not deleted: {e}");
        }
    }
}

fn take_flag(args: &mut Vec<String>, flag: &str) -> Option<String> {
    let i = args.iter().position(|a| a == flag)?;
    if i + 1 >= args.len() {
        return None;
    }
    let value = args.remove(i + 1);
    args.remove(i);
    Some(value)
}

/// An empty value counts as missing: PowerShell removes a variable set to "", for example
/// after a hidden prompt that got no input.
fn env(name: &str) -> Result<String, String> {
    match std::env::var(name) {
        Ok(v) if !v.is_empty() => Ok(v),
        _ => Err(format!(
            "{name} is not set or is empty; set it and run the command again"
        )),
    }
}

/// Hold an IMAP IDLE session and wake the main loop on new mail. A server without IDLE ends it;
/// the timed reads go on. A lost session comes back after a wait that doubles up to 5 minutes.
async fn watch_mail(server: String, user: String, password: String, tx: MailTx, i: usize) {
    let password = zeroize::Zeroizing::new(password);
    let mut backoff = 1u64;
    loop {
        let started = tokio::time::Instant::now();
        let r = async {
            let session = mail::connect(&server, &user, &password).await?;
            mail::watch(session, mail::IDLE_RENEW, || {
                let _ = tx.send(MailIn::New(i));
            })
            .await
        }
        .await;
        match r {
            Ok(()) => {
                devicemesh_store::log_line!(
                    "The mailbox has no IMAP IDLE; reading it every {} s.",
                    MAIL_POLL.as_secs()
                );
                return;
            }
            Err(e) => {
                if started.elapsed() > Duration::from_secs(60) {
                    backoff = 1;
                }
                devicemesh_store::log_line!("IMAP IDLE: {e}; again in {backoff} s");
                back_off(&mut backoff, 300).await;
            }
        }
    }
}

/// Apply one mailbox read. A network error waits for the next read; a state write error stops the bot.
fn apply_mail(
    t: &mut Tenant,
    i: usize,
    tx: &MailTx,
    read: Result<mail::Batch, mail::MailError>,
) -> Result<(), BotError> {
    t.reading = false;
    let batch = match read {
        Ok(b) => b,
        Err(e) => {
            devicemesh_store::log_line!("{e}; retry in {} s", MAIL_POLL.as_secs());
            return Ok(());
        }
    };
    let bot = &mut t.bot;
    bot.mail_checked_at = Some(now_ms());
    let Some(pos) = batch.position() else {
        t.labels.add(batch.uid_validity, mail::Labels::new());
        start_labels(t, i, tx);
        return Ok(());
    };
    let mut applied = 0;
    let mut notes = Vec::new();
    let mut unmatched = false;
    let mut new_labels = mail::Labels::new();
    let keys = t.secret.controller_keys()?;
    let keys: Vec<_> = keys.iter().collect();
    for (uid, raw) in &batch.messages {
        match mail::apply(&mut bot.state.registry, raw, &keys) {
            MailOutcome::Event(Outcome::Applied {
                device, results, ..
            }) => {
                applied += 1;
                new_labels.entry(device).or_default().push(*uid);
                for note in bot.late_results(device, &results, now_ms())? {
                    notes.push((note, Keys::App));
                }
            }
            MailOutcome::Event(Outcome::KeyRotated {
                device,
                rotation,
                seq,
            }) => {
                applied += 1;
                new_labels.entry(device).or_default().push(*uid);
                if let Some(note) = bot.key_rotated(device, &rotation, seq, now_ms())? {
                    notes.push((note, Keys::App));
                }
            }
            MailOutcome::Event(Outcome::Security { device, reason }) => {
                notes.push((
                    devicemesh_bot::events::security_note(bot.lang(), device, &reason),
                    Keys::App,
                ));
            }
            MailOutcome::Event(Outcome::Quarantined(r)) | MailOutcome::Rejected(r) => {
                devicemesh_store::log_line!("Mail UID {uid}: quarantined: {r}");
            }
            MailOutcome::Pair(env) => match bot.accept_pair(&env, now_ms())? {
                Ok(ask) => notes.push((ask, bot.take_keys())),
                Err(r) => {
                    devicemesh_store::log_line!("Mail UID {uid}: pairing request rejected: {r}");
                    // Once per read, so a device that sends again does not fill the chat.
                    if !unmatched {
                        unmatched = true;
                        notes.push((
                            devicemesh_bot::unmatched_pair(bot.lang()).to_owned(),
                            Keys::App,
                        ));
                    }
                }
            },
            MailOutcome::Event(Outcome::Duplicate | Outcome::Held) => {}
        }
    }
    bot.state.mail = Some(pos);
    bot.state.save(&t.paths)?;
    devicemesh_store::log_line!(
        "Mail: {} read, {applied} applied, position {}.",
        batch.messages.len(),
        pos.last_uid
    );
    for (note, keys) in notes {
        devicemesh_store::log_line!("{note}");
        if let Some(chat) = bot.owner_user {
            t.outbox.push(chat, note, keys);
        }
    }
    t.labels.add(batch.uid_validity, new_labels);
    start_labels(t, i, tx);
    Ok(())
}

/// One endpoint per controller key: two while a controller key change is open (ADR 0019).
type Controllers = Arc<Vec<(SigningKey, iroh::Endpoint)>>;

async fn bind_controllers(
    bot: &Bot,
    secret: &Secret,
    relay: Option<&iroh::RelayUrl>,
) -> Result<Controllers, Box<dyn std::error::Error>> {
    let (current, new) = bot.controller_keys();
    let mut out = Vec::new();
    for public in std::iter::once(current).chain(new) {
        let key = secret.signing_key_for(&public)?.ok_or(
            "the secret file does not hold a controller key of the journal; restore it from a backup",
        )?;
        let endpoint = dial::bind(&key, relay).await?;
        out.push((key, endpoint));
    }
    Ok(Arc::new(out))
}

fn controller<'a>(
    c: &'a Controllers,
    public: &VerifyingKey,
) -> Option<&'a (SigningKey, iroh::Endpoint)> {
    c.iter().find(|(k, _)| k.verifying_key() == *public)
}

/// Move the device to the new controller key first if needed, then run the command (ADR 0019).
async fn dial_one(
    c: Controllers,
    owner_id: devicemesh_protocol::OwnerId,
    d: &devicemesh_bot::Dial,
    sink: Option<(devicemesh_bot::bigfile::Sink, u64)>,
) -> (
    Option<Result<(), dial::DialError>>,
    Result<dial::Answer, dial::DialError>,
    Option<Option<Vec<u8>>>,
) {
    let mut key = d.controller;
    let mut switched = None;
    if let Some(to) = d.switch_to
        && let (Some((old, ep)), Some((new, _))) = (controller(&c, &key), controller(&c, &to))
    {
        let r = dial::switch_controller(ep, old, &d.target, new, now_ms).await;
        if r.is_ok() {
            key = to;
        }
        switched = Some(r);
    }
    let Some((sk, ep)) = controller(&c, &key) else {
        return (
            switched,
            Err(dial::DialError::Unreachable(
                "this device has a controller key that the bot deleted; pair it again".into(),
            )),
            None,
        );
    };
    // A download to the phone: the bytes go to its open response as they come.
    if let (devicemesh_protocol::Op::FileGet(_), Some((sink, size))) = (d.op, sink) {
        let r = dial::run_stream(
            ep,
            sk,
            owner_id,
            &d.target,
            d.op,
            d.command_id,
            &d.ack,
            now_ms,
            sink,
            size,
        )
        .await;
        return (switched, r, None);
    }
    if matches!(d.op, devicemesh_protocol::Op::FileGet(_)) {
        let (r, got) = dial::run_fetch(
            ep,
            sk,
            owner_id,
            &d.target,
            d.op,
            d.command_id,
            &d.ack,
            now_ms,
        )
        .await;
        return (switched, r, Some(got));
    }
    let r = match &d.file {
        Some(file) => {
            dial::run_file(
                ep,
                sk,
                owner_id,
                &d.target,
                d.op,
                d.command_id,
                &d.ack,
                now_ms,
                file.path(),
            )
            .await
        }
        None => {
            dial::run(
                ep,
                sk,
                owner_id,
                &d.target,
                d.op,
                d.command_id,
                &d.ack,
                now_ms,
            )
            .await
        }
    };
    (switched, r, None)
}

/// Read the newest release now and every few hours, for the update button (ADR 0024).
async fn watch_release(latest: Arc<std::sync::Mutex<Option<devicemesh_release::Version>>>) {
    loop {
        match devicemesh_bot::release::latest().await {
            Ok(v) => {
                if let Ok(mut l) = latest.lock() {
                    *l = v;
                }
            }
            Err(e) => devicemesh_store::log_line!("Newest release not read: {e}"),
        }
        tokio::time::sleep(devicemesh_bot::release::EVERY).await;
    }
}

/// The bot's own update (ADR 0024, bot self-update): what this run did and saw. In memory.
#[derive(Default)]
struct SelfUpdate {
    /// The version this run tried, so an automatic try happens once per version and run.
    tried: Option<devicemesh_release::Version>,
    /// The version the helper last rolled back or failed on: no automatic try of it again.
    failed: Option<devicemesh_release::Version>,
    /// A download or a helper run is under way since then.
    busy_since: Option<tokio::time::Instant>,
    /// When the helper's result was read last.
    checked: Option<tokio::time::Instant>,
    /// This run wrote `confirmed` after its first poll.
    confirmed: bool,
    /// Why automatic updates cannot run here, logged once.
    unavailable_logged: bool,
}

/// How often the bot reads the helper's result file.
const SELF_UPDATE_CHECK: Duration = Duration::from_secs(10);
/// A download or helper run with no outcome after this is taken as over.
const SELF_UPDATE_BUSY: Duration = Duration::from_secs(25 * 60);

type UpdateDone =
    tokio::sync::mpsc::UnboundedSender<(devicemesh_release::Version, Result<(), String>)>;

/// Tell the owner a new helper result, then start an update that the owner asked for, or an
/// automatic one when it is on and a newer release is out. "Updating the bot to X" goes out
/// before the download, because the helper restarts the bot soon after it starts.
#[allow(clippy::too_many_arguments)]
async fn self_update_step(
    tg: &Telegram,
    paths: &Paths,
    config: &Config,
    bot: &mut Bot,
    outbox: &mut Outbox,
    upd: &mut SelfUpdate,
    work: Option<&std::path::Path>,
    done: &UpdateDone,
) -> Result<(), BotError> {
    let now = tokio::time::Instant::now();
    if let Some(work) = work
        && upd
            .checked
            .is_none_or(|t| now.duration_since(t) >= SELF_UPDATE_CHECK)
    {
        upd.checked = Some(now);
        if let Some(outcome) = selfupdate::take_new_result(&paths.dir, work) {
            let note = selfupdate::note(&outcome, bot.lang());
            devicemesh_store::log_line!("{note}");
            if let Some(chat) = bot.owner_user {
                outbox.push(chat, note, Keys::App);
            }
            upd.busy_since = None;
        }
        upd.failed = selfupdate::failed_version(work);
    }
    if upd
        .busy_since
        .is_some_and(|t| now.duration_since(t) > SELF_UPDATE_BUSY)
    {
        upd.busy_since = None;
    }
    let running = devicemesh_release::Version::parse(selfupdate::BOT_VERSION);
    let (target, asked) = match bot.take_self_update() {
        Some(v) => (Some(v), true),
        None if upd.busy_since.is_some() => (None, false),
        None => {
            let auto = running.and_then(|r| {
                selfupdate::auto_target(
                    config.auto_update,
                    bot.latest_release,
                    r,
                    upd.tried,
                    upd.failed,
                )
            });
            let auto = match (auto, selfupdate::available(&paths.dir)) {
                (Some(v), Ok(())) => Some(v),
                (Some(v), Err(e)) => {
                    if !upd.unavailable_logged {
                        devicemesh_store::log_line!(
                            "Release {v} is out; no automatic bot update: {e}"
                        );
                        upd.unavailable_logged = true;
                    }
                    None
                }
                (None, _) => None,
            };
            (auto, false)
        }
    };
    let Some(v) = target else {
        return Ok(());
    };
    if upd.busy_since.is_some() {
        if asked && let Some(chat) = bot.owner_user {
            let note = devicemesh_bot::ts!(
                bot.lang(),
                "A bot update is already running.",
                "Botun yenilənməsi artıq gedir.",
                "Обновление бота уже идёт.",
            );
            outbox.push(chat, note.into(), Keys::App);
        }
        return Ok(());
    }
    upd.tried = Some(v);
    upd.busy_since = Some(now);
    let note = devicemesh_bot::t!(
        bot.lang(),
        "Updating the bot to {v}.",
        "Bot {v} versiyasına yenilənir.",
        "Бот обновляется до {v}.",
    );
    devicemesh_store::log_line!("{note}");
    if let Some(chat) = bot.owner_user {
        outbox.push(chat, note, Keys::App);
    }
    send_all(tg, config, bot, outbox).await?;
    let (dir, done) = (paths.dir.clone(), done.clone());
    tokio::spawn(async move {
        let r = selfupdate::offer(&dir, v).await;
        let _ = done.send((v, r));
    });
    Ok(())
}

/// One dial ended: journal it, queue its reply and pass a Mini App screen grant on. When the last
/// device has the new controller key, the change ends and the old key's endpoint closes (ADR 0019).
/// A `file_get` whose bytes match the agent's "sent <size> <sha>": the name and the bytes.
/// Err: the reason the file does not go to the chat.
fn fetched_file(
    d: &devicemesh_bot::Dial,
    result: &Result<dial::Answer, dial::DialError>,
    fetched: Option<Option<Vec<u8>>>,
) -> Option<Result<(String, Vec<u8>), String>> {
    // A download to the phone went to its response, not to the chat.
    let fetched = fetched?;
    use devicemesh_protocol::{Op, OpState};
    use sha2::Digest;
    let Op::FileGet(name) = d.op else {
        return None;
    };
    let Ok(a) = result else { return None };
    let OpState::Completed { output: Some(out) } = &a.result.state else {
        return None;
    };
    let mut words = out.split(' ');
    let (Some("sent"), Some(size), Some(sha), None) =
        (words.next(), words.next(), words.next(), words.next())
    else {
        return None;
    };
    Some(match fetched {
        None => Err("the file did not come from the device".into()),
        Some(bytes) => {
            let got = hex(&sha2::Sha256::digest(&bytes));
            if size.parse::<usize>().ok() != Some(bytes.len()) || got != sha {
                Err("the file came damaged".into())
            } else {
                Ok((name.to_string(), bytes))
            }
        }
    })
}

fn hex(b: &[u8]) -> String {
    b.iter()
        .fold(String::with_capacity(b.len() * 2), |mut s, x| {
            use std::fmt::Write;
            let _ = write!(s, "{x:02x}");
            s
        })
}

/// A device's file that the bot sent to the chat: (tenant, chat, message, source device, the
/// document), for the buttons that send it on.
type SentFiles = tokio::sync::mpsc::UnboundedSender<(
    usize,
    i64,
    i64,
    devicemesh_protocol::DeviceId,
    devicemesh_bot::telegram::Document,
)>;

#[allow(clippy::too_many_arguments)]
fn dial_finished(
    t: &mut Tenant,
    i: usize,
    d: &devicemesh_bot::Dial,
    switched: Option<Result<(), dial::DialError>>,
    result: Result<dial::Answer, dial::DialError>,
    sent: Option<Result<(String, Vec<u8>), String>>,
    tg: &Arc<Telegram>,
    sent_files: &SentFiles,
) -> Result<(), BotError> {
    let (paths, bot, outbox, web, controllers) = (
        &t.paths,
        &mut t.bot,
        &mut t.outbox,
        t.screen.as_ref(),
        &mut t.controllers,
    );
    let note = match switched {
        Some(s) => bot.controller_switched(d.target.device_id, s, now_ms())?,
        None => None,
    };
    let text = bot.finish_dial(d, result, now_ms())?;
    for event in bot.take_web_events() {
        match (event, web) {
            (WebEvent::Granted(link, video), Some(w)) => w.granted(&link, video),
            (WebEvent::Failed(id, why), Some(w)) => w.failed(id, why),
            _ => {}
        }
    }
    let keys = bot.take_result_keys(d.command_id).unwrap_or(Keys::App);
    let l = bot.lang();
    // Empty: a version check that found nothing new (ADR 0024).
    if text.is_empty() {
    } else if let Some(Ok((name, bytes))) = sent {
        // The file itself, with the result as its caption, on a task of its own: an upload of up
        // to 50 MB must not hold the loop.
        let (tg, chat, from, back) = (
            tg.clone(),
            d.chat_id,
            d.target.device_id,
            sent_files.clone(),
        );
        tokio::spawn(async move {
            match tg.send_document(chat, &name, bytes, &text).await {
                // The main loop adds a button for each other device that takes files.
                Ok(m) => {
                    if let Some(doc) = m.document {
                        let _ = back.send((i, chat, m.message_id, from, doc));
                    }
                }
                Err(e) => {
                    devicemesh_store::log_line!("file not sent to the chat: {e}");
                    let why = devicemesh_bot::t!(
                        l,
                        "{name} came from the device, but Telegram did not take it: {e}",
                        "{name} cihazdan gəldi, amma Telegram onu qəbul etmədi: {e}",
                        "{name} пришёл с устройства, но Telegram его не принял: {e}",
                    );
                    if let Err(e) = tg.send_message(chat, &why, None).await {
                        devicemesh_store::log_line!("{e}");
                    }
                }
            }
        });
    } else if let Some(Err(why)) = sent {
        let devicemesh_protocol::Op::FileGet(name) = d.op else {
            unreachable!()
        };
        let text = devicemesh_bot::t!(
            l,
            "{name} did not come: {why}",
            "{name} gəlmədi: {why}",
            "{name} не пришёл: {why}",
        );
        outbox.push(d.chat_id, text, keys);
    } else if bot.awaits_result(d.command_id) {
        outbox.push_op(d.chat_id, text, keys, d.command_id);
    } else {
        outbox.push(d.chat_id, text, keys);
    }
    if let Some(note) = note {
        outbox.push(d.chat_id, note, Keys::App);
    }
    if bot.controller_change_complete() {
        finish_controller_key_in_run(paths, bot, now_ms())?;
        drop_old_controller(bot, controllers);
        devicemesh_store::log_line!("Controller key change finished: the old key is deleted.");
        let note = devicemesh_bot::ts!(
            bot.lang(),
            "Every device has the new controller key. I deleted the old key.",
            "Bütün cihazlarda yeni idarəçi açarı var. Köhnə açarı sildim.",
            "У всех устройств новый ключ контроллера. Старый ключ я удалил.",
        );
        outbox.push(d.chat_id, note.into(), Keys::App);
    }
    Ok(())
}

/// Keep only the endpoint of the current controller key, and sign viewer links with it.
fn drop_old_controller(bot: &mut Bot, controllers: &mut Controllers) {
    let (current, _) = bot.controller_keys();
    let (kept, old): (Vec<_>, Vec<_>) = controllers
        .iter()
        .cloned()
        .partition(|(k, _)| k.verifying_key() == current);
    *controllers = Arc::new(kept);
    bot.set_link_keys(controllers.iter().map(|(k, _)| k.clone()).collect());
    tokio::spawn(async move {
        for (_, ep) in old {
            ep.close().await;
        }
    });
}

/// Decide on one Telegram update and queue its reply. A `/start` link that bound a new owner is
/// logged, and the old owner is told.
async fn handle_update(
    tg: &Telegram,
    config: &Config,
    t: &mut Tenant,
    users: &live::Users,
    update: &telegram::Update,
) -> Result<(), BotError> {
    let bot = &mut t.bot;
    let owner = bot.owner_user;
    let reply = bot.handle(update, now_ms())?;
    if let Some(id) = bot.owner_user.filter(|id| Some(*id) != owner) {
        if let Some(old) = owner {
            users.remove(old);
        }
        if let Some(screen) = &t.screen {
            users.insert(id, screen.clone());
        }
        // The local record of who opened the link: the only check against a leaked link.
        devicemesh_store::log_line!(
            "Owner bound: Telegram user ID {id}. If the bot did not answer you, run `rebind-owner`."
        );
        set_menu(tg, config, bot, id).await;
        // Tell the old owner, so a leaked link cannot take the bot without a sign (audit L6).
        // A private chat ID is the user ID (ADR 0009).
        if let Some(old) = owner {
            let note = devicemesh_bot::ts!(
                bot.lang(),
                "This Telegram account no longer controls this DeviceMesh bot: \
                 another account opened a /start link. If you did not make that link, \
                 run `rebind-owner` on the controller host.",
                "Bu Telegram hesabı artıq bu DeviceMesh botunu idarə etmir: başqa hesab \
                 /start linkini açdı. Həmin linki siz yaratmamısınızsa, idarəçi serverdə \
                 `rebind-owner` işlədin.",
                "Этот аккаунт Telegram больше не управляет этим ботом DeviceMesh: другой \
                 аккаунт открыл ссылку /start. Если вы её не создавали, выполните \
                 `rebind-owner` на сервере контроллера.",
            );
            t.outbox.push(old, note.into(), Keys::Inline(Vec::new()));
        }
    }
    let keys = t.bot.take_keys();
    if let Some(reply) = reply {
        queue_reply(tg, config, &mut t.bot, &mut t.outbox, reply, keys).await;
    }
    lang_menu(tg, config, &mut t.bot).await;
    Ok(())
}

/// The owner picked another language: the chat's command list follows it.
async fn lang_menu(tg: &Telegram, config: &Config, bot: &mut Bot) {
    if std::mem::take(&mut bot.lang_changed)
        && let Some(owner) = bot.owner_user
    {
        set_menu(tg, config, bot, owner).await;
    }
}

/// Who answers a Telegram update.
#[derive(Debug, PartialEq, Eq)]
enum Route {
    /// This setup: the owner's (0) or another account's.
    Tenant(usize),
    /// An account without a setup here.
    Stranger(i64),
    /// A QR pairing link (`/start j…`) from this account, with the join token.
    Join(i64, String),
}

fn route(tenants: &[Tenant], update: &telegram::Update) -> Route {
    let owners: Vec<_> = tenants
        .iter()
        .map(|t| t.bot.owner_user.filter(|_| !t.gone))
        .collect();
    route_by(&owners, update)
}

/// `owners`: the Telegram account of each setup, None for one that is gone (and for an owner
/// not bound yet, first).
fn route_by(owners: &[Option<i64>], update: &telegram::Update) -> Route {
    let Some(user) = update.sender() else {
        return Route::Tenant(0);
    };
    // A join link: exactly `/start j` and a 22-character token, in a private chat. An owner
    // `/start` token has 43 characters.
    if let Some(token) = update
        .text()
        .and_then(|t| t.strip_prefix("/start "))
        .and_then(devicemesh_protocol::join_token_of_start)
        .filter(|_| update.callback_query.is_none())
    {
        return Route::Join(user, token.to_owned());
    }
    if let Some(i) = owners.iter().position(|o| *o == Some(user)) {
        return Route::Tenant(i);
    }
    // A `/start` link binds the owner (ADR 0004).
    if owners.first().is_none_or(Option::is_none)
        || update
            .text()
            .is_some_and(|t| t.starts_with("/start ") && t.len() > 7)
    {
        return Route::Tenant(0);
    }
    Route::Stranger(user)
}

/// Setups of other accounts that are served now.
fn guests(tenants: &[Tenant]) -> usize {
    tenants.iter().skip(1).filter(|t| !t.gone).count()
}

/// Accounts without a setup: when each was last told how to set one up. In memory.
#[derive(Default)]
struct Strangers {
    told: std::collections::HashMap<i64, u64>,
    /// Setups whose mailbox check is under way.
    checking: std::collections::HashSet<i64>,
    /// A join link that each account opened before it had a setup: the token. The code card
    /// goes out once its setup is made.
    joins: std::collections::HashMap<i64, String>,
}

/// One answer to the same account at most this often.
const STRANGER_EVERY_MS: u64 = 10 * 60 * 1000;

/// Tell an account without a setup how to set one up, with a button that opens the page. Once
/// in a while only, so the bot cannot be used to flood a chat; `join`: the account opened a
/// join link, so it is told every time, after a note on the device. False: no setup is offered
/// (the bot is full, or not live).
async fn welcome(
    tg: &Telegram,
    config: &Config,
    tenants: &[Tenant],
    s: &mut Strangers,
    user: i64,
    l: Lang,
    join: bool,
) -> bool {
    let Some(page) = tenants[0].bot.live_page.as_deref() else {
        return false;
    };
    let now = now_ms();
    if s.told.len() > 1000 {
        s.told
            .retain(|_, at| now.saturating_sub(*at) < STRANGER_EVERY_MS);
    }
    if !join
        && s.told
            .get(&user)
            .is_some_and(|at| now.saturating_sub(*at) < STRANGER_EVERY_MS)
    {
        return true;
    }
    s.told.insert(user, now);
    let (text, markup) = if guests(tenants) < config.max_users as usize {
        let text = if join {
            format!("{}\n\n{}", join::set_up_first(l), signup::welcome(l))
        } else {
            signup::welcome(l).to_owned()
        };
        (text, Some(telegram::setup_markup(page, l)))
    } else {
        (signup::full(l).to_owned(), None)
    };
    let offered = markup.is_some();
    if markup.is_some()
        && let Err(e) = tg
            .set_chat_menu_button(user, telegram::MenuButton::App(page))
            .await
    {
        devicemesh_store::log_line!("{e}; the chat menu button is not set");
    }
    if let Err(e) = outbox::deliver(tg, user, &text, markup).await {
        devicemesh_store::log_line!("{e}; the setup note is not sent");
    }
    offered
}

/// Send one text at once, without buttons. For join texts: a code card must not wait in the
/// outbox, and the others answer a tap on a link.
async fn tell(tg: &Telegram, chat: i64, text: &str) {
    if let Err(e) = outbox::deliver(tg, chat, text, None).await {
        devicemesh_store::log_line!("{e}; a pairing note is not sent");
    }
}

/// The Telegram account that opened a join link.
struct Opener {
    user: i64,
    /// As the device shows it: plain characters only.
    name: String,
    /// Its Telegram app's language, for an account without a setup.
    lang: Lang,
}

/// A join link (`/start j…`) was opened: claim the join for that account and show the code card
/// in its chat, or set the account up first.
async fn join_start(
    tg: &Telegram,
    config: &Config,
    tenants: &[Tenant],
    joins: &Joins,
    s: &mut Strangers,
    o: Opener,
    token: &str,
) {
    if tenants[0].bot.owner_user.is_none() {
        return tell(tg, o.user, join::not_set_up(o.lang)).await;
    }
    let tenant = tenants
        .iter()
        .position(|t| !t.gone && t.bot.owner_user == Some(o.user));
    let l = tenant.map_or(o.lang, |i| tenants[i].bot.lang());
    let claimed = join::lock(joins).claim(token, o.user, tenant, &o.name, now_ms());
    match (claimed, tenant) {
        (Ok(Claimed::Card { code, alias, os }), Some(i)) => {
            show_card(tg, &tenants[i], joins, token, (&code, &alias, &os)).await;
        }
        (Ok(Claimed::Setup), _) => {
            if s.joins.len() > 1000 {
                let store = join::lock(joins);
                s.joins.retain(|_, t| store.has(t));
            }
            s.joins.insert(o.user, token.to_owned());
            if !welcome(tg, config, tenants, s, o.user, o.lang, true).await {
                s.joins.remove(&o.user);
                join::lock(joins).refuse(token, signup::full(Lang::En), now_ms());
            }
        }
        (Ok(Claimed::Taken), _) => tell(tg, o.user, join::taken(l)).await,
        (Ok(Claimed::Gone | Claimed::Card { .. }), _) => tell(tg, o.user, join::gone(l)).await,
        (Err(e), _) => devicemesh_store::log_line!("Join link not claimed: {e}"),
    }
}

/// The mailbox of setup `t`, for a joining device's settings.
fn mailbox(t: &Tenant) -> join::Mailbox<'_> {
    join::Mailbox {
        address: &t.config.mail_address,
        imap_server: &t.config.imap_server,
        password: &t.secret.mail_password,
    }
}

/// The code card of a join claimed by setup `t`, in its chat. A setup that cannot give the
/// device its settings ([`Bot::join_mail`]) refuses the join, and the chat says why.
async fn show_card(
    tg: &Telegram,
    t: &Tenant,
    joins: &Joins,
    token: &str,
    (code, alias, os): (&str, &str, &str),
) {
    let Some(chat) = t.bot.owner_user else {
        return;
    };
    let l = t.bot.lang();
    let version = join::lock(joins).view(token).map(|v| v.hello.agent_version);
    if let Err(why) = t
        .bot
        .join_mail(version.as_deref().unwrap_or(""), &mailbox(t))
    {
        join::lock(joins).refuse(token, why, now_ms());
        return tell(tg, chat, join::not_joinable(why, l)).await;
    }
    devicemesh_store::log_line!(
        "Join link opened by Telegram user ID {chat}; the code card goes out."
    );
    tell(tg, chat, &join::card(alias, os, code, l)).await;
}

/// The right code of a join came from the device: pair it in the setup that claimed it, and
/// answer the device. A device that lost its answer gets its settings again.
fn join_code(tenants: &mut [Tenant], joins: &Joins, call: JoinCall) -> Result<(), BotError> {
    let JoinCall::Code { token, reply } = call;
    let now = now_ms();
    let Some(view) = join::lock(joins).view(&token) else {
        return Ok(());
    };
    let state = join_state(tenants, &view, now)?;
    join::lock(joins).finish(&token, state.clone(), now);
    let _ = reply.send(state);
    Ok(())
}

fn join_state(
    tenants: &mut [Tenant],
    view: &join::JoinView,
    now: u64,
) -> Result<devicemesh_protocol::JoinState, BotError> {
    use devicemesh_protocol::JoinState;
    let refused = |why: &str| JoinState::Refused { reason: why.into() };
    let (i, user) = match view.claim {
        Some(join::Claim::Tenant { tenant, user, .. }) => (tenant, Some(user)),
        Some(join::Claim::Rejoin { tenant }) => (tenant, None),
        _ => return Ok(refused("nobody opened the link")),
    };
    let Some(t) = tenants
        .get_mut(i)
        .filter(|t| !t.gone && user.is_none_or(|u| t.bot.owner_user == Some(u)))
    else {
        return Ok(refused(join::SETUP_REMOVED));
    };
    let mailbox = join::Mailbox {
        address: &t.config.mail_address,
        imap_server: &t.config.imap_server,
        password: &t.secret.mail_password,
    };
    if user.is_none() {
        return Ok(match t.bot.rejoin_config(&view.hello, &mailbox) {
            Ok(config) => JoinState::Done {
                config,
                owner_name: t.config.mail_address.clone(),
            },
            Err(why) => refused(&why),
        });
    }
    match t.bot.join_device(&view.hello, &mailbox, now)? {
        Ok(joined) => {
            devicemesh_store::log_line!(
                "Device {} paired with a QR code in the setup of Telegram user ID {}.",
                joined.device_id,
                t.bot.owner_user.unwrap_or_default()
            );
            if let Some(chat) = t.bot.owner_user {
                t.outbox.push(chat, joined.note, Keys::App);
            }
            Ok(JoinState::Done {
                config: joined.config,
                owner_name: view.by.clone().unwrap_or_default(),
            })
        }
        Err(why) => {
            devicemesh_store::log_line!("A QR pairing was refused: {why}");
            Ok(refused(&why))
        }
    }
}

/// `/leave` and `/leave yes` from another account's setup. True: the update was one of them.
async fn leave(
    tg: &Telegram,
    paths: &Paths,
    tenants: &mut [Tenant],
    (users, joins): (&live::Users, &Joins),
    i: usize,
    update: &telegram::Update,
) -> Result<bool, BotError> {
    let text = update.text().map(str::trim);
    if i == 0 || !matches!(text, Some("/leave") | Some(signup::LEAVE_YES)) {
        return Ok(false);
    }
    tenants[0].bot.pass(update.update_id)?;
    let t = &mut tenants[i];
    t.bot.pass(update.update_id)?;
    let Some(user) = t.bot.owner_user else {
        return Ok(true);
    };
    if text == Some("/leave") {
        t.outbox.push(
            user,
            signup::leave_ask(t.bot.lang()).into(),
            Keys::Commands(vec![signup::LEAVE_YES.into()]),
        );
        return Ok(true);
    }
    t.gone = true;
    t.watch.abort();
    // A device whose link this account opened can no longer pair here.
    join::lock(joins).refuse_tenant(i, now_ms());
    users.remove(user);
    let endpoints: Vec<_> = t.controllers.iter().map(|(_, ep)| ep.clone()).collect();
    tokio::spawn(async move {
        for ep in endpoints {
            ep.close().await;
        }
    });
    let l = t.bot.lang();
    tenant_remove(paths, user)?;
    devicemesh_store::log_line!("Telegram user ID {user} deleted their setup.");
    let markup = serde_json::json!({ "remove_keyboard": true });
    if let Err(e) = outbox::deliver(tg, user, signup::left(l), Some(markup)).await {
        devicemesh_store::log_line!("{e}; the note on the deleted setup is not sent");
    }
    if let Err(e) = tg.delete_commands(user).await {
        devicemesh_store::log_line!("{e}; the chat command list is not changed");
    }
    Ok(true)
}

/// A setup form whose mailbox check ended.
struct Checked {
    user: i64,
    form: signup::Form,
    /// The page's language: the new setup's chat starts in it.
    lang: Lang,
    answer: tokio::sync::oneshot::Sender<(u16, String)>,
    result: Result<(), mail::MailError>,
}

fn page_answer(
    answer: tokio::sync::oneshot::Sender<(u16, String)>,
    status: u16,
    body: serde_json::Value,
) {
    let _ = answer.send((status, body.to_string()));
}

fn page_error(answer: tokio::sync::oneshot::Sender<(u16, String)>, status: u16, why: &str) {
    page_answer(
        answer,
        status,
        serde_json::json!({ "ok": false, "error": why }),
    );
}

/// Why this account cannot set up now, if it cannot.
fn setup_refused(
    config: &Config,
    tenants: &[Tenant],
    user: i64,
    mail: &str,
    l: Lang,
) -> Option<&'static str> {
    if tenants
        .iter()
        .any(|t| !t.gone && t.bot.owner_user == Some(user))
    {
        return Some(devicemesh_bot::ts!(
            l,
            "this Telegram account already has a setup on this bot",
            "bu Telegram hesabının bu botda artıq quraşdırması var",
            "у этого аккаунта Telegram уже есть настройка в этом боте",
        ));
    }
    if guests(tenants) >= config.max_users as usize {
        return Some(signup::full(l));
    }
    if tenants
        .iter()
        .any(|t| !t.gone && t.config.mail_address.eq_ignore_ascii_case(mail))
    {
        return Some(devicemesh_bot::ts!(
            l,
            "this mailbox already has a setup on this bot",
            "bu poçt qutusunun bu botda artıq quraşdırması var",
            "у этого почтового ящика уже есть настройка в этом боте",
        ));
    }
    None
}

/// A `join` request from the Mini App that a device's QR opened (`start_param` `j{token}`),
/// from any account: the page shows the code, then that the device is paired. The answer is
/// `{"ok":true,"join":{...}}`, with the list for a setup, or the setup form for an account
/// without one (the code shows once it is set up).
fn join_page(
    config: &Config,
    tenants: &[Tenant],
    (s, joins): (&mut Strangers, &Joins),
    call: live::Call,
) {
    let l = call.lang;
    let launch = live::launch(&call.init_data);
    let Some(token) = launch
        .start_param
        .as_deref()
        .and_then(devicemesh_protocol::join_token_of_start)
    else {
        let why = devicemesh_bot::ts!(
            l,
            "this page was not opened from a pairing QR code",
            "bu səhifə qoşulma QR kodundan açılmayıb",
            "эта страница открыта не из QR-кода подключения",
        );
        return page_error(call.answer, 400, why);
    };
    let now = now_ms();
    let tenant = tenants
        .iter()
        .position(|t| !t.gone && t.bot.owner_user == Some(call.user));
    let mut store = join::lock(joins);
    if tenants[0].bot.owner_user.is_none() {
        store.refuse(token, join::not_set_up(Lang::En), now);
    }
    let version = store.view(token).map(|v| v.hello.agent_version);
    let mailbox = tenant.map(|i| {
        let t = &tenants[i];
        let why = t
            .bot
            .join_mail(version.as_deref().unwrap_or(""), &mailbox(t))
            .err();
        (i, why)
    });
    let name = if launch.name.is_empty() {
        call.user.to_string()
    } else {
        launch.name
    };
    let step = match join::page_step(&mut store, token, call.user, mailbox, &name, now) {
        Ok(step) => step,
        Err(e) => {
            devicemesh_store::log_line!("A QR pairing page was not answered: {e}");
            return page_error(call.answer, 500, &e.to_string());
        }
    };
    let mut body = serde_json::json!({ "ok": true, "join": step.json() });
    match (&step, tenant) {
        (join::PageStep::Setup, _) if guests(tenants) >= config.max_users as usize => {
            let full = signup::full(Lang::En);
            store.refuse(token, full, now);
            body["join"] = serde_json::json!({ "st": "refused", "why": full });
        }
        (join::PageStep::Setup, _) => {
            if s.joins.len() > 1000 {
                s.joins.retain(|_, t| store.has(t));
            }
            // After the setup the card goes to the chat too, as for a `/start` link.
            s.joins.insert(call.user, token.to_owned());
            body["setup"] = serde_json::json!({ "open": true });
        }
        (_, Some(i)) => body["s"] = tenants[i].bot.app_snapshot(now),
        _ => {}
    }
    drop(store);
    page_answer(call.answer, 200, body);
}

/// A page request from an account without a setup: it may look, and send the setup form,
/// whose mailbox the bot checks beside the main loop.
fn stranger_call(
    config: &Config,
    tenants: &[Tenant],
    (s, joins): (&mut Strangers, &Joins),
    checked: &tokio::sync::mpsc::UnboundedSender<Checked>,
    call: live::Call,
) {
    let room = guests(tenants) < config.max_users as usize;
    let l = call.lang;
    match signup::parse(&call.action, l) {
        PageCall::Look => page_answer(
            call.answer,
            200,
            serde_json::json!({ "ok": true, "setup": { "open": room } }),
        ),
        PageCall::Other => page_error(call.answer, 403, signup::set_up_first(l)),
        PageCall::Bad(why) => page_error(call.answer, 400, why),
        PageCall::Setup(form) => {
            if let Some(why) = setup_refused(config, tenants, call.user, &form.mail, l) {
                refuse_stranger_join(config, tenants, (s, joins), call.user, &form.mail);
                return page_error(call.answer, 409, why);
            }
            if !s.checking.insert(call.user) {
                let why = devicemesh_bot::ts!(
                    l,
                    "the mailbox check is under way",
                    "poçt qutusu yoxlanılır",
                    "почтовый ящик проверяется",
                );
                return page_error(call.answer, 409, why);
            }
            let (user, answer, tx) = (call.user, call.answer, checked.clone());
            tokio::spawn(async move {
                let result = mail::check_login(&form.imap, &form.mail, &form.password).await;
                let _ = tx.send(Checked {
                    user,
                    form,
                    lang: l,
                    answer,
                    result,
                });
            });
        }
    }
}

/// The setup of an account that opened a join link was refused: so is the join, in English
/// for the device.
fn refuse_stranger_join(
    config: &Config,
    tenants: &[Tenant],
    (s, joins): (&mut Strangers, &Joins),
    user: i64,
    mail: &str,
) {
    if let Some(token) = s.joins.remove(&user) {
        let why = setup_refused(config, tenants, user, mail, Lang::En).unwrap_or("setup refused");
        join::lock(joins).refuse(&token, why, now_ms());
    }
}

/// The mailbox check of a setup form ended: make the setup, or tell the page why not.
#[allow(clippy::too_many_arguments)]
async fn finish_setup(
    tg: &Telegram,
    paths: &Paths,
    host: &Host<'_>,
    tenants: &mut Vec<Tenant>,
    (users, joins): (&live::Users, &Joins),
    s: &mut Strangers,
    c: Checked,
) {
    s.checking.remove(&c.user);
    if let Err(e) = c.result {
        devicemesh_store::log_line!("Setup of Telegram user ID {}: mailbox refused: {e}", c.user);
        let why = devicemesh_bot::t!(
            c.lang,
            "The mailbox did not accept this address and app password: {e}",
            "Poçt qutusu bu ünvanı və tətbiq şifrəsini qəbul etmədi: {e}",
            "Почтовый ящик не принял этот адрес и пароль приложения: {e}",
        );
        return page_error(c.answer, 400, &why);
    }
    if let Some(why) = setup_refused(host.config, tenants, c.user, &c.form.mail, c.lang) {
        refuse_stranger_join(host.config, tenants, (s, joins), c.user, &c.form.mail);
        return page_error(c.answer, 409, why);
    }
    let made = tenant_init(
        paths,
        TenantInput {
            user: c.user,
            bot_username: &host.config.bot_username,
            mail_address: &c.form.mail,
            imap_server: &c.form.imap,
            mail_password: String::clone(&c.form.password),
            now_ms: now_ms(),
        },
    );
    let opened = match made {
        Ok(p) => open_tenant(p, tenants.len(), true, host).await,
        Err(e) => Err(e.into()),
    };
    let mut t = match opened {
        Ok(t) => t,
        Err(e) => {
            devicemesh_store::log_line!("Setup of Telegram user ID {} failed: {e}", c.user);
            let _ = tenant_remove(paths, c.user);
            let why = devicemesh_bot::ts!(
                c.lang,
                "the setup could not be saved; try again",
                "quraşdırma saxlanmadı; yenidən cəhd edin",
                "настройку не удалось сохранить; попробуйте ещё раз",
            );
            return page_error(c.answer, 500, why);
        }
    };
    devicemesh_store::log_line!("Telegram user ID {} set up their own DeviceMesh.", c.user);
    if let Some(screen) = &t.screen {
        users.insert(c.user, screen.clone());
    }
    if let Err(e) = t.bot.set_lang(c.lang, true) {
        devicemesh_store::log_line!("{e}; the language of the new setup is not kept");
    }
    set_menu(tg, host.config, &t.bot, c.user).await;
    t.outbox
        .push(c.user, signup::ready(&c.form.mail, c.lang), Keys::App);
    let snapshot = t.bot.app_snapshot(now_ms());
    tenants.push(t);
    page_answer(
        c.answer,
        200,
        serde_json::json!({ "ok": true, "text": signup::ready_short(c.lang), "s": snapshot }),
    );
    // This account opened a join link before it had a setup: its code card follows "ready".
    if let Some(token) = s.joins.remove(&c.user) {
        let i = tenants.len() - 1;
        let t = &mut tenants[i];
        if let Err(e) = send_all(tg, host.config, &mut t.bot, &mut t.outbox).await {
            devicemesh_store::log_line!("{e}; the setup note waits");
        }
        let claimed = join::lock(joins).claim(&token, c.user, Some(i), "", now_ms());
        match claimed {
            Ok(Claimed::Card { code, alias, os }) => {
                show_card(tg, &tenants[i], joins, &token, (&code, &alias, &os)).await;
            }
            Ok(_) => tell(tg, c.user, join::gone(c.lang)).await,
            Err(e) => devicemesh_store::log_line!("Join link not claimed: {e}"),
        }
    }
}

/// Sleep `secs` seconds, then double it, up to `max`, for the next try.
async fn back_off(secs: &mut u64, max: u64) {
    tokio::time::sleep(Duration::from_secs(*secs)).await;
    *secs = (*secs * 2).min(max);
}

/// The live Mini App page address (ADR 0021, ADR 0035), when the config sets `api_listen` and `api_url`.
fn live_page(config: &Config, secret: &Secret) -> Option<String> {
    let (Some(_), Some(api_url)) = (config.api_listen, config.api_url.as_deref()) else {
        return None;
    };
    Some(live::page_url(api_url, &live::page_key(&secret.bot_token)))
}

/// Documents from the chat: downloaded from Telegram on their own task, then handed to the
/// main loop like a file from the Mini App (`live::Call` with a file).
struct ChatFiles {
    tg: Arc<Telegram>,
    dir: std::path::PathBuf,
    slots: Arc<devicemesh_bot::upload::Slots>,
    calls: tokio::sync::mpsc::Sender<live::Call>,
}

impl ChatFiles {
    fn start(&self, bot: &mut Bot) {
        for d in bot.take_downloads() {
            let (tg, dir, slots, calls) = (
                self.tg.clone(),
                self.dir.clone(),
                self.slots.clone(),
                self.calls.clone(),
            );
            let l = bot.lang();
            tokio::spawn(async move {
                let user = d.user;
                let name = d.name.clone();
                if let Err(why) = chat_download(&tg, &dir, &slots, &calls, d, l).await {
                    devicemesh_store::log_line!("chat file not sent: {why}");
                    let text = devicemesh_bot::t!(
                        l,
                        "{name} was not sent: {why}",
                        "{name} göndərilmədi: {why}",
                        "{name} не отправлен: {why}",
                    );
                    if let Err(e) = tg.send_message(user, &text, None).await {
                        devicemesh_store::log_line!("{e}");
                    }
                }
            });
        }
    }
}

/// Download one picked document, hash it and queue it for the main loop.
async fn chat_download(
    tg: &Telegram,
    dir: &std::path::Path,
    slots: &Arc<devicemesh_bot::upload::Slots>,
    calls: &tokio::sync::mpsc::Sender<live::Call>,
    d: devicemesh_bot::chatfile::ChatDownload,
    l: Lang,
) -> Result<(), String> {
    use sha2::Digest;
    let slot = slots.take(d.user).map_err(str::to_owned)?;
    let bytes = tg
        .download(&d.file_id, d.size, devicemesh_bot::chatfile::CHAT_FILE_MAX)
        .await
        .map_err(|e| e.to_string())?;
    let (upload, file) = devicemesh_bot::upload::Upload::create(dir, slot)
        .map_err(|e| format!("the bot could not store the file: {e}"))?;
    let sha: [u8; 32] = sha2::Sha256::digest(&bytes).into();
    tokio::task::spawn_blocking(move || {
        let mut f = file;
        std::io::Write::write_all(&mut f, &bytes)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("the bot could not store the file: {e}"))?;
    let name = devicemesh_protocol::FileName::sanitize(&d.name);
    let offer =
        devicemesh_protocol::FileOffer::new(name, d.size, sha).map_err(|e| e.to_string())?;
    let (answer, _) = tokio::sync::oneshot::channel();
    let call = live::Call {
        user: d.user,
        init_data: String::new(),
        action: String::new(),
        lang: l,
        answer,
        file: Some(live::FileCall {
            device: d.device,
            offer,
            upload,
        }),
        download: None,
    };
    calls
        .send(call)
        .await
        .map_err(|_| "the bot is stopping".to_owned())
}

/// Start the live Mini App endpoint, when the config sets `api_listen` and `api_url`.
async fn start_live(
    config: &Config,
    secret: &Secret,
    users: &Arc<live::Users>,
    api_tx: &tokio::sync::mpsc::Sender<live::Call>,
    join: live::JoinApi,
    uploads: std::path::PathBuf,
    downloads: live::Downloads,
) -> Result<(), Box<dyn std::error::Error>> {
    let (Some(addr), Some(api_url)) = (config.api_listen, config.api_url.as_deref()) else {
        return Ok(());
    };
    let listener = live::bind(addr)
        .await
        .map_err(|e| format!("Mini App endpoint on {addr}: {e}"))?;
    // The bot serves the page itself, so the endpoint's own origin is the only one allowed to
    // call it (ADR 0035). The page at miniapp_url stays the chat list's signpost.
    let origin = live::origin_of(api_url).ok_or("api_url has no origin")?;
    tokio::spawn(live::serve(
        listener,
        origin,
        secret.bot_token.clone(),
        users.clone(),
        api_tx.clone(),
        join,
        uploads,
        downloads,
    ));
    devicemesh_store::log_line!(
        "Live Mini App endpoint on http://{addr}; Tailscale Funnel publishes it."
    );
    Ok(())
}

/// Long-poll Telegram until the process stops. Network errors retry with backoff;
/// a journal error stops the bot, because it can no longer prove what it did.
async fn serve(paths: &Paths) -> Result<(), Box<dyn std::error::Error>> {
    let (secret, config) = load(paths)?;
    let tg = Telegram::new(&secret.bot_token)?;
    let mut backoff = 1u64;
    while let Err(e) = tg.delete_webhook().await {
        devicemesh_store::log_line!("{e}; retry in {backoff} s");
        back_off(&mut backoff, 60).await;
    }
    match tg.ensure_descriptions().await {
        Ok(true) => devicemesh_store::log_line!("bot descriptions updated"),
        Ok(false) => {}
        Err(e) => devicemesh_store::log_line!("{e}; the bot descriptions are not changed"),
    }
    let page = live_page(&config, &secret);
    let (mail_tx, mut mail_rx) = tokio::sync::mpsc::unbounded_channel();
    let asks_allowed = devicemesh_bot::ask::Allowed::default();
    let (ask_tx, mut ask_rx) = tokio::sync::mpsc::channel(devicemesh_bot::ask::QUEUE);
    let host = Host {
        config: &config,
        live_page: page.as_deref(),
        mail: &mail_tx,
        asks: (&asks_allowed, &ask_tx),
    };
    // The owner's own setup is the first; other accounts' follow (setup::tenant_init).
    let mut tenants = vec![open_tenant(Paths::new(paths.dir.clone()), 0, false, &host).await?];
    {
        let bot = &tenants[0].bot;
        if bot.owner_user.is_none() {
            devicemesh_store::log_line!(
                "No owner bound yet. Open the start link from `init` or `rebind-owner`."
            );
        }
        if bot.rebuilt {
            devicemesh_store::log_line!(
                "{} and its backup are damaged. Device decisions come from the journal; reading the whole mailbox again.",
                paths.state().display()
            );
        }
    }
    for user in devicemesh_bot::tenants(paths)? {
        // One account's damaged setup must not stop the others.
        match open_tenant(paths.tenant(user), tenants.len(), true, &host).await {
            Ok(t) if t.bot.owner_user == Some(user) => tenants.push(t),
            Ok(_) => devicemesh_store::log_line!(
                "The setup of Telegram user ID {user} names another account; skipped."
            ),
            Err(e) => devicemesh_store::log_line!(
                "The setup of Telegram user ID {user} does not open: {e}"
            ),
        }
    }
    if tenants.len() > 1 {
        devicemesh_store::log_line!("Serving {} other accounts' setups.", tenants.len() - 1);
    }
    for t in &mut tenants {
        for note in t.bot.interrupted(now_ms())? {
            devicemesh_store::log_line!("{note}");
            if let Some(chat) = t.bot.owner_user {
                t.outbox.push(chat, note, Keys::App);
            }
        }
    }
    let users = Arc::new(live::Users::default());
    for t in &tenants {
        if let (Some(user), Some(screen)) = (t.bot.owner_user, &t.screen) {
            users.insert(user, screen.clone());
        }
    }
    for t in &mut tenants {
        send_all(&tg, &config, &mut t.bot, &mut t.outbox).await?;
    }
    let (done_tx, mut done_rx) = tokio::sync::mpsc::unbounded_channel();
    let done_tx: Done = done_tx;
    let (sent_tx, mut sent_rx) = tokio::sync::mpsc::unbounded_channel();
    let sent_tx: SentFiles = sent_tx;
    let (api_tx, mut api_rx) = tokio::sync::mpsc::channel::<live::Call>(16);
    // QR pairing: the live API keeps the joins; the main loop claims and pairs them.
    let joins = JoinStore::shared(&config.bot_username);
    // A QR opens the bot's Main Mini App only when the bot serves its own page: BotFather's
    // Main Mini App must be that page (README). Read at start; a change needs a restart.
    if live_page(&config, &secret).is_some() {
        match tg.has_main_app().await {
            Ok(app) => {
                devicemesh_store::log_line!("Main Mini App: {}", if app { "on" } else { "off" });
                join::lock(&joins).set_app(app);
            }
            Err(e) => devicemesh_store::log_line!("{e}; QR codes open the chat"),
        }
    }
    let chat_files = ChatFiles {
        tg: Arc::new(Telegram::new(&secret.bot_token)?),
        dir: paths.dir.join("uploads"),
        slots: Arc::default(),
        calls: api_tx.clone(),
    };
    let (join_tx, mut join_rx) = tokio::sync::mpsc::channel::<JoinCall>(16);
    let join_api = live::JoinApi {
        joins: joins.clone(),
        calls: join_tx,
    };
    let downloads = live::Downloads::default();
    start_live(
        &config,
        &secret,
        &users,
        &api_tx,
        join_api,
        paths.dir.join("uploads"),
        downloads.clone(),
    )
    .await?;
    let relay_keys = |tenants: &[Tenant]| {
        let mut keys = std::collections::HashSet::new();
        for t in tenants.iter().filter(|t| !t.gone) {
            keys.extend(t.bot.relay_keys());
        }
        keys
    };
    let relay_allowed = relay_access::Allowed::default();
    if let Some(addr) = config.relay_access_listen {
        let listener = relay_access::bind(addr)
            .await
            .map_err(|e| format!("relay access endpoint on {addr}: {e}"))?;
        relay_allowed.set(relay_keys(&tenants));
        tokio::spawn(relay_access::serve(listener, relay_allowed.clone()));
        devicemesh_store::log_line!("Relay access check on http://{addr}{}.", relay_access::PATH);
    }
    for t in &tenants {
        if let Some(owner) = t.bot.owner_user {
            set_menu(&tg, &config, &t.bot, owner).await;
        }
    }
    let mut mail_tick = tokio::time::interval(MAIL_POLL);
    let (checked_tx, mut checked_rx) = tokio::sync::mpsc::unbounded_channel::<Checked>();
    let mut strangers = Strangers::default();
    let latest = Arc::new(std::sync::Mutex::new(None));
    tokio::spawn(watch_release(latest.clone()));
    let work = selfupdate::work_dir().filter(|w| w.is_dir());
    let mut upd = SelfUpdate::default();
    let (upd_tx, mut upd_rx) = tokio::sync::mpsc::unbounded_channel();
    let upd_tx: UpdateDone = upd_tx;
    devicemesh_store::log_line!("Polling Telegram and the mailbox.");
    loop {
        if let Ok(l) = latest.lock() {
            for t in &mut tenants {
                t.bot.latest_release = *l;
            }
        }
        // A device paired or deleted in the last turn changes what the relay serves.
        if config.relay_access_listen.is_some() {
            relay_allowed.set(relay_keys(&tenants));
        }
        // The Mini App screen of a device deleted in the last turn ends.
        for t in &tenants {
            if let Some(screen) = &t.screen
                && screen.device().is_some_and(|d| !t.bot.knows(d))
            {
                screen.end();
            }
        }
        // And which device keys a join hello may come from.
        if page.is_some() {
            let known = tenants
                .iter()
                .enumerate()
                .filter(|(_, t)| !t.gone)
                .flat_map(|(i, t)| t.bot.join_keys(i))
                .collect();
            join::lock(&joins).set_known(known);
        }
        {
            let host = &mut tenants[0];
            self_update_step(
                &tg,
                paths,
                &config,
                &mut host.bot,
                &mut host.outbox,
                &mut upd,
                work.as_deref(),
                &upd_tx,
            )
            .await?;
        }
        // The devices that may ask the bot: every account's authorized devices, now.
        if let Ok(mut allowed) = asks_allowed.write() {
            *allowed = tenants
                .iter()
                .filter(|t| !t.gone)
                .flat_map(|t| t.bot.device_keys())
                .collect();
        }
        // A long poll cut off by other work is safe: Telegram keeps updates until the next offset confirms them.
        let offset = tenants[0].bot.offset();
        let polled = tokio::select! {
            Some(call) = ask_rx.recv() => {
                device_ask(&mut tenants, call, &done_tx)?;
                flush(&tg, &config, &mut tenants).await?;
                continue;
            }
            r = tg.get_updates(offset) => r,
            _ = mail_tick.tick() => {
                for (i, t) in tenants.iter_mut().enumerate().filter(|(_, t)| !t.gone) {
                    for (chat, note) in t.bot.update_checks(now_ms())? {
                        t.outbox.push(chat, note, Keys::App);
                    }
                    start_dials(t, i, &done_tx);
                    start_read(t, i, &mail_tx);
                }
                flush(&tg, &config, &mut tenants).await?;
                continue;
            }
            Some(m) = mail_rx.recv() => {
                match m {
                    MailIn::New(i) => if let Some(t) = tenants.get_mut(i) {
                        start_read(t, i, &mail_tx);
                    },
                    MailIn::Read(i, r) => if let Some(t) = tenants.get_mut(i).filter(|t| !t.gone) {
                        apply_mail(t, i, &mail_tx, r)?;
                    },
                    MailIn::Labeled(i, uid_validity, back) => if let Some(t) = tenants.get_mut(i) {
                        t.labeling = false;
                        if let Some(labels) = back {
                            t.labels.add(uid_validity, labels);
                        }
                    },
                }
                flush(&tg, &config, &mut tenants).await?;
                continue;
            }
            Some((v, r)) = upd_rx.recv() => {
                let host = &mut tenants[0];
                match r {
                    Ok(()) => devicemesh_store::log_line!("The update helper installs {v} and restarts the bot."),
                    Err(e) => {
                        upd.busy_since = None;
                        let note = format!("Bot update to {v} failed: {e}");
                        devicemesh_store::log_line!("{note}");
                        if let Some(chat) = host.bot.owner_user {
                            host.outbox.push(chat, note, Keys::App);
                        }
                    }
                }
                flush(&tg, &config, &mut tenants).await?;
                continue;
            }
            Some(call) = api_rx.recv() => {
                if signup::op(&call.action).as_deref() == Some("join") {
                    join_page(&config, &tenants, (&mut strangers, &joins), call);
                    continue;
                }
                match tenants.iter().position(|t| !t.gone && t.bot.owner_user == Some(call.user)) {
                    Some(i) => {
                        answer_live(&tg, &config, &secret.bot_token, &mut tenants[i], call, &downloads).await?;
                        start_dials(&mut tenants[i], i, &done_tx);
                    }
                    None => stranger_call(&config, &tenants, (&mut strangers, &joins), &checked_tx, call),
                }
                flush(&tg, &config, &mut tenants).await?;
                continue;
            }
            Some(call) = join_rx.recv() => {
                join_code(&mut tenants, &joins, call)?;
                flush(&tg, &config, &mut tenants).await?;
                continue;
            }
            Some(c) = checked_rx.recv() => {
                finish_setup(&tg, paths, &host, &mut tenants, (&users, &joins), &mut strangers, c).await;
                flush(&tg, &config, &mut tenants).await?;
                continue;
            }
            Some((i, chat, message, from, doc)) = sent_rx.recv() => {
                if let Some(t) = tenants.get_mut(i).filter(|t| !t.gone)
                    && let Some(keys) = t.bot.offer_sent_file(message, from, &doc, now_ms())
                    && let Some(markup) = telegram::markup(&keys, None, t.bot.lang())
                {
                    let tg = chat_files.tg.clone();
                    tokio::spawn(async move {
                        if let Err(e) = tg.edit_reply_markup(chat, message, &markup).await {
                            devicemesh_store::log_line!("buttons under the file: {e}");
                        }
                    });
                }
                continue;
            }
            Some((i, d, switched, result, fetched)) = done_rx.recv() => {
                if let Some(t) = tenants.get_mut(i).filter(|t| !t.gone) {
                    let sent = fetched_file(&d, &result, fetched);
                    dial_finished(t, i, &d, switched, result, sent, &chat_files.tg, &sent_tx)?;
                    answer_asks(t);
                    // A file grant for a device's own send must go out now, not at the next tick.
                    start_dials(t, i, &done_tx);
                }
                flush(&tg, &config, &mut tenants).await?;
                continue;
            }
        };
        let updates = match polled {
            Ok(u) => {
                backoff = 1;
                // The first good poll of this run: the helper keeps this program (ADR 0024).
                if !upd.confirmed && work.is_some() {
                    selfupdate::confirm(&paths.dir);
                    upd.confirmed = true;
                }
                u
            }
            Err(e) => {
                devicemesh_store::log_line!("{e}; retry in {backoff} s");
                back_off(&mut backoff, 60).await;
                continue;
            }
        };
        let ignored = tenants[0].bot.ignored;
        for update in &updates {
            match route(&tenants, update) {
                Route::Tenant(0) => {
                    let host = &mut tenants[0];
                    let owner = host.bot.owner_user;
                    handle_update(&tg, &config, host, &users, update).await?;
                    chat_files.start(&mut host.bot);
                    // A `/start` with a link that did not bind: someone without a setup.
                    if let Some(user) = update
                        .sender()
                        .filter(|u| owner.is_some() && Some(*u) != tenants[0].bot.owner_user)
                    {
                        welcome(
                            &tg,
                            &config,
                            &tenants,
                            &mut strangers,
                            user,
                            update.lang(),
                            false,
                        )
                        .await;
                    }
                }
                Route::Tenant(i) => {
                    if !leave(&tg, paths, &mut tenants, (&users, &joins), i, update).await? {
                        handle_update(&tg, &config, &mut tenants[i], &users, update).await?;
                        chat_files.start(&mut tenants[i].bot);
                        tenants[0].bot.pass(update.update_id)?;
                    }
                    start_dials(&mut tenants[i], i, &done_tx);
                }
                Route::Stranger(user) => {
                    tenants[0].bot.pass(update.update_id)?;
                    welcome(
                        &tg,
                        &config,
                        &tenants,
                        &mut strangers,
                        user,
                        update.lang(),
                        false,
                    )
                    .await;
                }
                Route::Join(user, token) => {
                    tenants[0].bot.pass(update.update_id)?;
                    let opener = Opener {
                        user,
                        name: update.sender_name(),
                        lang: update.lang(),
                    };
                    join_start(
                        &tg,
                        &config,
                        &tenants,
                        &joins,
                        &mut strangers,
                        opener,
                        &token,
                    )
                    .await;
                }
            }
        }
        flush(&tg, &config, &mut tenants).await?;
        start_dials(&mut tenants[0], 0, &done_tx);
        if tenants[0].bot.ignored > ignored {
            devicemesh_store::log_line!("Ignored updates: {}", tenants[0].bot.ignored);
        }
    }
}

/// The owner confirmed `/mailoff`: stop the mailbox watch, delete the app password from the
/// secret file and from memory, and tell the owner. A failed write keeps mail on.
fn mail_off(t: &mut Tenant) {
    let note = match devicemesh_bot::clear_mail_password(&t.paths) {
        Ok(()) => {
            t.watch.abort();
            zeroize::Zeroize::zeroize(&mut t.secret.mail_password);
            t.labels = mail::PendingLabels::default();
            t.bot.mail_off = true;
            t.bot.mail_checked_at = None;
            devicemesh_store::log_line!("Mail is off: the mailbox app password was deleted.");
            t.bot.mail_off_done()
        }
        Err(e) => {
            devicemesh_store::log_line!("Mail not turned off: {e}");
            format!("Mail is still on: {e}")
        }
    };
    if let Some(chat) = t.bot.owner_user {
        t.outbox.push(chat, note, Keys::App);
    }
}

/// Send what waits in every setup, and delete the pairing code messages that closed.
async fn flush(tg: &Telegram, config: &Config, tenants: &mut [Tenant]) -> Result<(), BotError> {
    for t in tenants.iter_mut().filter(|t| !t.gone) {
        if t.bot.take_mail_off() {
            mail_off(t);
        }
        send_all(tg, config, &mut t.bot, &mut t.outbox).await?;
        delete_closed_codes(tg, &mut t.bot).await;
    }
    Ok(())
}

async fn run(mut args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let paths = Paths::new(take_flag(&mut args, "--config").map_or_else(default_dir, Into::into));
    match args.first().map(String::as_str) {
        Some("init") => init_cmd(&paths, args),
        Some("rebind-owner") => {
            let link = rebind_owner(&paths, now_ms())?;
            println!("Restart `devicemesh-bot run` if it is running, then open this link");
            println!("in Telegram within 10 minutes. It works once:");
            println!("{link}");
            Ok(())
        }
        Some("set-mail-password") => {
            set_mail_password(&paths, env("DEVICEMESH_MAIL_PASSWORD")?)?;
            println!("Mail app password replaced. Restart `devicemesh-bot run` if it is running.");
            Ok(())
        }
        Some("rotate-controller-key") if args.iter().any(|a| a == "--finish") => {
            finish_controller_key_cmd(&paths)
        }
        Some("rotate-controller-key") => rotate_controller_key_cmd(&paths),
        Some("backup") => backup_cmd(&paths, args),
        Some("restore") => restore_cmd(&paths, args),
        Some("run") => {
            // macOS: the LaunchDaemon names the log file, so the bot caps it (ADR 0016).
            if let Err(e) = devicemesh_store::log::to_file_from_env() {
                devicemesh_store::log_line!("log file not opened: {e}");
            }
            serve(&paths).await
        }
        #[cfg(not(windows))]
        Some("update-helper") => {
            let work = std::path::Path::new(args.get(1).ok_or(USAGE)?);
            let outcome = selfupdate::run(&paths.dir, work);
            selfupdate::report(work, &outcome, now_ms());
            match outcome {
                Ok(v) => {
                    println!("Installed {v}.");
                    Ok(())
                }
                Err(selfupdate::Failed(_, e)) => Err(e.into()),
            }
        }
        #[cfg(windows)]
        Some("update-helper") => run_update_service(&paths, args.get(1).ok_or(USAGE)?.into()),
        // Blocks this thread until the SCM stops the service; the bot runs on a worker thread.
        #[cfg(windows)]
        Some("service") => run_service(&paths),
        Some("profile") => profile_cmd(&paths).await,
        _ => Err(USAGE.into()),
    }
}

/// `init --bot USERNAME --mail ADDRESS`: a new bot folder and the owner's start link.
fn init_cmd(paths: &Paths, mut args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let (Some(bot), Some(mail)) = (
        take_flag(&mut args, "--bot"),
        take_flag(&mut args, "--mail"),
    ) else {
        return Err(USAGE.into());
    };
    let out = init(
        paths,
        InitInput {
            bot_username: &bot,
            mail_address: &mail,
            bot_token: env("DEVICEMESH_BOT_TOKEN")?,
            mail_password: env("DEVICEMESH_MAIL_PASSWORD")?,
            now_ms: now_ms(),
        },
    )?;
    println!("Owner ID:               {}", out.owner_id);
    println!("Controller fingerprint: {}", out.fingerprint);
    println!("Start `devicemesh-bot run`, then open this link in Telegram");
    println!("within 10 minutes. It works once:");
    println!("{}", out.start_link);
    Ok(())
}

/// `rotate-controller-key --finish`: drop the old controller key (ADR 0019).
fn finish_controller_key_cmd(paths: &Paths) -> Result<(), Box<dyn std::error::Error>> {
    let stranded = finish_controller_key(paths, now_ms())?;
    println!("The new controller key is now the only one; the old key is deleted.");
    if !stranded.is_empty() {
        println!("These devices still had the old key. Pair them again:");
        for name in stranded {
            println!("  {name}");
        }
    }
    println!("Restart `devicemesh-bot run` if it is running.");
    Ok(())
}

/// `rotate-controller-key`: start a controller key change, or show the open one (ADR 0019).
fn rotate_controller_key_cmd(paths: &Paths) -> Result<(), Box<dyn std::error::Error>> {
    let out = rotate_controller_key(paths, now_ms())?;
    if out.started {
        println!("New controller key. Fingerprint: {}", out.fingerprint);
        println!("Restart `devicemesh-bot run` if it is running. New pairing codes carry");
        println!("the new key; each device gets it at its next command.");
    } else {
        println!(
            "A controller key change is open. New key fingerprint: {}",
            out.fingerprint
        );
    }
    if out.waiting.is_empty() {
        println!("No device has the old key.");
    } else {
        println!("Devices that still have the old key:");
        for name in &out.waiting {
            println!("  {name}");
        }
        println!("Send each one a command, for example /status NAME. Run this command with");
        println!("--finish to delete the old key now; the devices above must then pair again.");
    }
    Ok(())
}

/// `backup --out FILE`: the bot folder, encrypted with a passphrase (ADR 0022).
fn backup_cmd(paths: &Paths, mut args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let out = take_flag(&mut args, "--out").ok_or(USAGE)?;
    let out = std::path::Path::new(&out);
    if out.exists() {
        return Err(format!("{} exists; choose a new file", out.display()).into());
    }
    let pass = env("DEVICEMESH_BACKUP_PASSPHRASE")?;
    let bytes = backup::create(paths, &pass, backup::Cost::DEFAULT)?;
    devicemesh_store::write_atomic(out, &bytes)?;
    println!("Backup written to {}.", out.display());
    println!("It holds the controller key. Keep it and its passphrase apart, off this computer.");
    Ok(())
}

/// `restore --from FILE`: a backup into an empty bot folder (ADR 0022).
fn restore_cmd(paths: &Paths, mut args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let from = take_flag(&mut args, "--from").ok_or(USAGE)?;
    let bytes = std::fs::read(&from)?;
    let pass = env("DEVICEMESH_BACKUP_PASSPHRASE")?;
    let n = backup::restore(paths, &bytes, &pass)?;
    println!("Restored {n} files into {}.", paths.dir.display());
    println!("Stop the bot on the old computer for good before you start this one:");
    println!("two bots must never read the same bot token.");
    Ok(())
}

/// `profile`: the bot's name, descriptions, owner command menu and photo in Telegram.
async fn profile_cmd(paths: &Paths) -> Result<(), Box<dyn std::error::Error>> {
    let (secret, config) = load(paths)?;
    let bot = Bot::open(paths)?;
    let owner = bot
        .owner_user
        .ok_or("No owner bound yet. Open the start link from `init` first.")?;
    Telegram::new(&secret.bot_token)?
        .set_profile(
            owner,
            config.miniapp_url.is_none().then(|| bot.lang()),
            include_bytes!("../../../assets/brand/bot-avatar.jpg"),
        )
        .await?;
    println!(
        "Bot profile set: name, descriptions, owner command menu (none with a Mini App), photo."
    );
    Ok(())
}

#[cfg(windows)]
fn runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

/// Windows service entry (ADR 0016). The SCM sends start and stop; the bot runs on its own thread.
#[cfg(windows)]
fn run_service(paths: &Paths) -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::Arc;
    use windows_services::{Command, Service};
    let stop = Arc::new(tokio::sync::Notify::new());
    let mut worker = None;
    Service::new()
        .can_stop()
        .run(|_, command| match command {
            Command::Start => {
                let (stop, dir) = (stop.clone(), paths.dir.clone());
                worker = Some(std::thread::spawn(move || {
                    // stderr is lost in service mode: log lines go to a capped file (ADR 0016).
                    let log = dir.join("service.log");
                    if let Err(e) =
                        devicemesh_store::log::to_file(log, devicemesh_store::log::MAX_LOG_BYTES)
                    {
                        devicemesh_store::log_line!("service log not opened: {e}");
                    }
                    let paths = Paths::new(dir);
                    let result = runtime().map_err(Into::into).and_then(|rt| {
                        let r = rt.block_on(async {
                            tokio::select! {
                                r = serve(&paths) => r,
                                () = stop.notified() => Ok(()),
                            }
                        });
                        // A dial or mail read in progress must not hold the stop past the SCM wait.
                        rt.shutdown_timeout(Duration::from_secs(5));
                        r
                    });
                    if let Err(e) = result {
                        devicemesh_store::log_line!("{e}");
                        // The SCM records an unexpected exit and applies the failure actions.
                        std::process::exit(1);
                    }
                }));
            }
            Command::Stop => {
                stop.notify_one();
                if let Some(worker) = worker.take() {
                    let _ = worker.join();
                }
            }
            _ => {}
        })
        .map_err(
            |_| "`service` runs only under the Windows service manager; use `run` in a console",
        )?;
    Ok(())
}

/// Windows update helper (ADR 0024, bot self-update): the demand-start service
/// `DeviceMeshBotUpdate` as SYSTEM. One update per start; when it is done, the helper asks the SCM
/// to stop it, so the SCM sees a clean stop.
#[cfg(windows)]
fn run_update_service(
    paths: &Paths,
    work: std::path::PathBuf,
) -> Result<(), Box<dyn std::error::Error>> {
    use windows_services::{Command, Service};
    let mut worker = None;
    Service::new()
        .can_stop()
        .run(|_, command| match command {
            Command::Start => {
                let (dir, work) = (paths.dir.clone(), work.clone());
                worker = Some(std::thread::spawn(move || {
                    if let Err(e) = devicemesh_store::log::to_file(
                        work.join("helper.log"),
                        devicemesh_store::log::MAX_LOG_BYTES,
                    ) {
                        devicemesh_store::log_line!("helper log not opened: {e}");
                    }
                    let outcome = selfupdate::run(&dir, &work);
                    match &outcome {
                        Ok(v) => devicemesh_store::log_line!("Installed {v}."),
                        Err(selfupdate::Failed(_, e)) => {
                            devicemesh_store::log_line!("Bot update failed: {e}")
                        }
                    }
                    selfupdate::report(&work, &outcome, now_ms());
                    // Not waited for: the stop runs this callback, which joins this thread.
                    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
                    let sc = format!(r"{root}\System32\sc.exe");
                    if let Err(e) = std::process::Command::new(&sc)
                        .args(["stop", selfupdate::WINDOWS_SERVICE])
                        .spawn()
                    {
                        devicemesh_store::log_line!("{sc}: {e}");
                    }
                }));
            }
            Command::Stop => {
                if let Some(worker) = worker.take() {
                    let _ = worker.join();
                }
            }
            _ => {}
        })
        .map_err(|_| "`update-helper` runs only under the Windows service manager")?;
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            devicemesh_store::log_line!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn text(from: i64, chat: i64, kind: &str, text: &str) -> telegram::Update {
        serde_json::from_value(serde_json::json!({
            "update_id": 5,
            "message": {
                "message_id": 1,
                "from": { "id": from, "first_name": "Temir", "username": "temir_k" },
                "chat": { "id": chat, "type": kind },
                "text": text
            }
        }))
        .unwrap()
    }

    #[test]
    fn a_join_link_is_routed_first_and_an_owner_token_is_not() {
        let token = devicemesh_protocol::new_join_token().unwrap();
        let link = format!("/start j{token}");
        let owners = [Some(111), Some(222)];
        // Any private sender, with a setup or not.
        for user in [111, 222, 333] {
            assert_eq!(
                route_by(&owners, &text(user, user, "private", &link)),
                Route::Join(user, token.clone())
            );
        }
        // Before the owner is bound too: the main loop answers that the bot is not set up.
        assert_eq!(
            route_by(&[None], &text(333, 333, "private", &link)),
            Route::Join(333, token.clone())
        );
        // An owner `/start` token has 43 characters, even when it starts with j.
        let owner = format!("/start j{}", "A".repeat(42));
        assert_eq!(
            route_by(&owners, &text(333, 333, "private", &owner)),
            Route::Tenant(0)
        );
        assert_eq!(
            route_by(&owners, &text(222, 222, "private", &owner)),
            Route::Tenant(1)
        );
        // Not exactly the link: a longer text, or a group chat.
        assert_eq!(
            route_by(&owners, &text(333, 333, "private", &format!("{link} x"))),
            Route::Tenant(0)
        );
        assert_eq!(
            route_by(&owners, &text(333, -100, "group", &link)),
            Route::Tenant(0)
        );
        assert_eq!(
            route_by(&owners, &text(333, 333, "private", "hello")),
            Route::Stranger(333)
        );
    }

    #[test]
    fn the_device_sees_the_telegram_name_in_plain_characters() {
        let u = text(1, 1, "private", "x");
        assert_eq!(u.sender_name(), "Temir @temir_k");
        let odd: telegram::Update = serde_json::from_value(serde_json::json!({
            "update_id": 5,
            "message": {
                "message_id": 1,
                "from": { "id": 7, "first_name": "A\nB\u{202e}" },
                "chat": { "id": 7, "type": "private" },
                "text": "x"
            }
        }))
        .unwrap();
        assert_eq!(odd.sender_name(), "A?B?");
    }
}
