use devicemesh_bot::backup;
use devicemesh_bot::dial;
use devicemesh_bot::live;
use devicemesh_bot::mail::{self, MailOutcome};
use devicemesh_bot::outbox::{self, Outbox};
use devicemesh_bot::registry::Outcome;
use devicemesh_bot::relay_access;
use devicemesh_bot::screen::WebScreen;
use devicemesh_bot::selfupdate;
use devicemesh_bot::telegram::{self, Telegram};
use devicemesh_bot::{
    Bot, BotError, Config, InitInput, Keys, Live, Paths, Secret, WebEvent, default_dir,
    finish_controller_key, finish_controller_key_in_run, init, load, rebind_owner,
    rotate_controller_key, set_mail_password,
};
use devicemesh_protocol::{SigningKey, VerifyingKey};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;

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
        return Some(telegram::live_markup(keys));
    }
    let url = config
        .miniapp_url
        .as_deref()
        .map(|base| bot.app_url(base, now_ms()));
    telegram::markup(keys, url.as_deref())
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
        tg.set_commands(owner).await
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
    devicemesh_bot::Dial,
    Option<Result<(), dial::DialError>>,
    Result<dial::Answer, dial::DialError>,
)>;

/// A dial can take dial::TIMEOUT, so each runs beside the main loop.
fn start_dials(bot: &mut Bot, controllers: &Controllers, done: &Done) {
    for d in bot.take_dials() {
        let (c, tx) = (controllers.clone(), done.clone());
        let owner_id = bot.owner_id;
        tokio::spawn(async move {
            let (switched, r) = dial_one(c, owner_id, &d).await;
            let _ = tx.send((d, switched, r));
        });
    }
}

/// Answer one live page request (ADR 0021) and queue its chat reply.
async fn answer_live(
    tg: &Telegram,
    config: &Config,
    secret: &Secret,
    bot: &mut Bot,
    outbox: &mut Outbox,
    web: Option<&Arc<WebScreen>>,
    call: live::Call,
) -> Result<(), BotError> {
    let (status, body) =
        match bot.live(&secret.bot_token, &call.init_data, &call.action, now_ms())? {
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
                    queue_reply(tg, config, bot, outbox, reply, keys).await;
                }
                // The grant went out: the page streams the screen with this token (ADR 0031).
                let token = match (screen, web) {
                    (Some(id), Some(web)) => Some(web.begin(id, bot.on_mac(id))?),
                    _ => None,
                };
                (
                    200,
                    serde_json::json!({ "ok": true, "text": text, "s": snapshot, "tk": token }),
                )
            }
        };
    let _ = call.answer.send((status, body.to_string()));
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
async fn watch_mail(server: String, user: String, password: String, new_mail: Arc<Notify>) {
    let mut backoff = 1u64;
    loop {
        let started = tokio::time::Instant::now();
        let r = async {
            let session = mail::connect(&server, &user, &password).await?;
            mail::watch(session, mail::IDLE_RENEW, || new_mail.notify_one()).await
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

/// The next mailbox read: the timer, or new mail from IDLE, which restarts the timer.
async fn next_mail_read(tick: &mut tokio::time::Interval, new_mail: &Notify) {
    tokio::select! {
        _ = tick.tick() => {}
        () = new_mail.notified() => tick.reset(),
    }
}

/// One mailbox read. A network error waits for the next tick; a state write error stops the bot.
async fn poll_mail(
    paths: &Paths,
    config: &Config,
    secret: &Secret,
    bot: &mut Bot,
    outbox: &mut Outbox,
    labels: &mut mail::PendingLabels,
) -> Result<(), BotError> {
    let batch = match mail::fetch_new(
        &config.imap_server,
        &config.mail_address,
        &secret.mail_password,
        bot.state.mail,
    )
    .await
    {
        Ok(b) => b,
        Err(e) => {
            devicemesh_store::log_line!("{e}; retry in {} s", MAIL_POLL.as_secs());
            return Ok(());
        }
    };
    bot.mail_checked_at = Some(now_ms());
    let Some(pos) = batch.position() else {
        add_labels(
            config,
            secret,
            labels,
            batch.uid_validity,
            mail::Labels::new(),
        )
        .await;
        return Ok(());
    };
    let mut applied = 0;
    let mut notes = Vec::new();
    let mut new_labels = mail::Labels::new();
    let keys = secret.controller_keys()?;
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
                    format!("Security note: device {device}: {reason}"),
                    Keys::App,
                ));
            }
            MailOutcome::Event(Outcome::Quarantined(r)) | MailOutcome::Rejected(r) => {
                devicemesh_store::log_line!("Mail UID {uid}: quarantined: {r}");
            }
            MailOutcome::Pair(env) => match bot.accept_pair(&env, now_ms())? {
                Ok(ask) => notes.push((ask, bot.take_keys())),
                Err(r) => {
                    devicemesh_store::log_line!("Mail UID {uid}: pairing request rejected: {r}")
                }
            },
            MailOutcome::Event(Outcome::Duplicate | Outcome::Held) => {}
        }
    }
    bot.state.mail = Some(pos);
    bot.state.save(paths)?;
    devicemesh_store::log_line!(
        "Mail: {} read, {applied} applied, position {}.",
        batch.messages.len(),
        pos.last_uid
    );
    add_labels(config, secret, labels, batch.uid_validity, new_labels).await;
    for (note, keys) in notes {
        devicemesh_store::log_line!("{note}");
        if let Some(chat) = bot.owner_user {
            outbox.push(chat, note, keys);
        }
    }
    Ok(())
}

/// Add the new labels and the ones that failed before. A failure keeps them for the next poll.
async fn add_labels(
    config: &Config,
    secret: &Secret,
    pending: &mut mail::PendingLabels,
    uid_validity: u32,
    new: mail::Labels,
) {
    pending.add(uid_validity, new);
    if pending.labels.is_empty() {
        return;
    }
    match mail::add_labels(
        &config.imap_server,
        &config.mail_address,
        &secret.mail_password,
        pending.uid_validity,
        &pending.labels,
    )
    .await
    {
        Ok(()) => pending.labels.clear(),
        Err(e) => devicemesh_store::log_line!("Labels not added: {e}; retry at the next poll"),
    }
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
) -> (
    Option<Result<(), dial::DialError>>,
    Result<dial::Answer, dial::DialError>,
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
        );
    };
    let r = dial::run(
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
    (switched, r)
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
            let note = selfupdate::note(&outcome);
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
            outbox.push(chat, "A bot update is already running.".into(), Keys::App);
        }
        return Ok(());
    }
    upd.tried = Some(v);
    upd.busy_since = Some(now);
    let note = format!("Updating the bot to {v}.");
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
#[allow(clippy::too_many_arguments)]
fn dial_finished(
    paths: &Paths,
    bot: &mut Bot,
    outbox: &mut Outbox,
    web: Option<&Arc<WebScreen>>,
    controllers: &mut Controllers,
    d: &devicemesh_bot::Dial,
    switched: Option<Result<(), dial::DialError>>,
    result: Result<dial::Answer, dial::DialError>,
) -> Result<(), BotError> {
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
    // Empty: a version check that found nothing new (ADR 0024).
    if text.is_empty() {
    } else if bot.awaits_result(d.command_id) {
        outbox.push_op(d.chat_id, text, Keys::App, d.command_id);
    } else {
        outbox.push(d.chat_id, text, Keys::App);
    }
    if let Some(note) = note {
        outbox.push(d.chat_id, note, Keys::App);
    }
    if bot.controller_change_complete() {
        finish_controller_key_in_run(paths, bot, now_ms())?;
        drop_old_controller(bot, controllers);
        devicemesh_store::log_line!("Controller key change finished: the old key is deleted.");
        outbox.push(
            d.chat_id,
            "Every device has the new controller key. I deleted the old key.".into(),
            Keys::App,
        );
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
    bot: &mut Bot,
    outbox: &mut Outbox,
    live_owner: &live::Owner,
    update: &telegram::Update,
) -> Result<(), BotError> {
    let owner = bot.owner_user;
    let reply = bot.handle(update, now_ms())?;
    if let Some(id) = bot.owner_user.filter(|id| Some(*id) != owner) {
        live_owner.set(Some(id));
        // The local record of who opened the link: the only check against a leaked link.
        devicemesh_store::log_line!(
            "Owner bound: Telegram user ID {id}. If the bot did not answer you, run `rebind-owner`."
        );
        set_menu(tg, config, bot, id).await;
        // Tell the old owner, so a leaked link cannot take the bot without a sign (audit L6).
        // A private chat ID is the user ID (ADR 0009).
        if let Some(old) = owner {
            outbox.push(
                old,
                "This Telegram account no longer controls this DeviceMesh bot: \
                 another account opened a /start link. If you did not make that link, \
                 run `rebind-owner` on the controller host."
                    .into(),
                Keys::Inline(Vec::new()),
            );
        }
    }
    let keys = bot.take_keys();
    if let Some(reply) = reply {
        queue_reply(tg, config, bot, outbox, reply, keys).await;
    }
    Ok(())
}

/// Sleep `secs` seconds, then double it, up to `max`, for the next try.
async fn back_off(secs: &mut u64, max: u64) {
    tokio::time::sleep(Duration::from_secs(*secs)).await;
    *secs = (*secs * 2).min(max);
}

/// The live Mini App endpoint (ADR 0021), when the config sets `api_listen` and `miniapp_url`.
/// Returns the Mini App screen, whose viewer key is the bot's (ADR 0031).
async fn start_live(
    config: &Config,
    secret: &Secret,
    bot: &mut Bot,
    live_owner: &Arc<live::Owner>,
    api_tx: &tokio::sync::mpsc::Sender<live::Call>,
) -> Result<Option<Arc<WebScreen>>, Box<dyn std::error::Error>> {
    let (Some(addr), Some(api_url)) = (config.api_listen, config.api_url.as_deref()) else {
        return Ok(None);
    };
    let listener = live::bind(addr)
        .await
        .map_err(|e| format!("Mini App endpoint on {addr}: {e}"))?;
    // The bot serves the page itself, so the endpoint's own origin is the only one allowed to
    // call it (ADR 0035). The page at miniapp_url stays the chat list's signpost.
    let origin = live::origin_of(api_url).ok_or("api_url has no origin")?;
    bot.live_page = Some(live::page_url(api_url, &live::page_key(&secret.bot_token)));
    // The screen in the Mini App (ADR 0031): the bot is the viewer, with a key in memory only.
    let screen = WebScreen::new(tokio::runtime::Handle::current())?;
    bot.web_viewer = Some(screen.viewer_key());
    tokio::spawn(live::serve(
        listener,
        origin,
        secret.bot_token.clone(),
        live_owner.clone(),
        api_tx.clone(),
        screen.clone(),
    ));
    devicemesh_store::log_line!(
        "Live Mini App endpoint on http://{addr}; Tailscale Funnel publishes it."
    );
    Ok(Some(screen))
}

/// Long-poll Telegram until the process stops. Network errors retry with backoff;
/// a journal error stops the bot, because it can no longer prove what it did.
async fn serve(paths: &Paths) -> Result<(), Box<dyn std::error::Error>> {
    let (secret, config) = load(paths)?;
    let mut bot = Bot::open(paths)?;
    let tg = Telegram::new(&secret.bot_token)?;
    let mut backoff = 1u64;
    while let Err(e) = tg.delete_webhook().await {
        devicemesh_store::log_line!("{e}; retry in {backoff} s");
        back_off(&mut backoff, 60).await;
    }
    if bot.owner_user.is_none() {
        devicemesh_store::log_line!(
            "No owner bound yet. Open the start link from `init` or `rebind-owner`."
        );
    }
    if bot.owner_id != config.owner_id {
        return Err(format!(
            "{} and the journal name different owners",
            paths.config().display()
        )
        .into());
    }
    if bot.rebuilt {
        devicemesh_store::log_line!(
            "{} and its backup are damaged. Device decisions come from the journal; reading the whole mailbox again.",
            paths.state().display()
        );
    }
    let mut outbox = Outbox::default();
    let mut labels = mail::PendingLabels::default();
    for note in bot.interrupted(now_ms())? {
        devicemesh_store::log_line!("{note}");
        if let Some(chat) = bot.owner_user {
            outbox.push(chat, note, Keys::App);
        }
    }
    send_all(&tg, &config, &mut bot, &mut outbox).await?;
    bot.relay = config.relay_url.clone();
    bot.mailbox = Some(config.mail_address.clone());
    bot.app = config.miniapp_url.is_some();
    let mut controllers = bind_controllers(&bot, &secret, config.relay_url.as_ref()).await?;
    // Viewer links are signed with the current controller key (threat T31). While a change is
    // open the bot holds both keys, so it can sign with the new one once the change ends.
    bot.set_link_keys(controllers.iter().map(|(k, _)| k.clone()).collect());
    let (done_tx, mut done_rx) = tokio::sync::mpsc::unbounded_channel();
    let done_tx: Done = done_tx;
    let (api_tx, mut api_rx) = tokio::sync::mpsc::channel::<live::Call>(16);
    let live_owner = Arc::new(live::Owner::new(bot.owner_user));
    let web = start_live(&config, &secret, &mut bot, &live_owner, &api_tx).await?;
    let relay_allowed = relay_access::Allowed::default();
    if let Some(addr) = config.relay_access_listen {
        let listener = relay_access::bind(addr)
            .await
            .map_err(|e| format!("relay access endpoint on {addr}: {e}"))?;
        relay_allowed.set(bot.relay_keys());
        tokio::spawn(relay_access::serve(listener, relay_allowed.clone()));
        devicemesh_store::log_line!("Relay access check on http://{addr}{}.", relay_access::PATH);
    }
    if let Some(owner) = bot.owner_user {
        set_menu(&tg, &config, &bot, owner).await;
    }
    let mut mail_tick = tokio::time::interval(MAIL_POLL);
    let new_mail = Arc::new(Notify::new());
    tokio::spawn(watch_mail(
        config.imap_server.clone(),
        config.mail_address.clone(),
        secret.mail_password.clone(),
        new_mail.clone(),
    ));
    let latest = Arc::new(std::sync::Mutex::new(None));
    tokio::spawn(watch_release(latest.clone()));
    let work = selfupdate::work_dir().filter(|w| w.is_dir());
    let mut upd = SelfUpdate::default();
    let (upd_tx, mut upd_rx) = tokio::sync::mpsc::unbounded_channel();
    let upd_tx: UpdateDone = upd_tx;
    devicemesh_store::log_line!("Polling Telegram and the mailbox.");
    loop {
        if let Ok(l) = latest.lock() {
            bot.latest_release = *l;
        }
        // A device paired or revoked in the last turn changes what the relay serves.
        if config.relay_access_listen.is_some() {
            relay_allowed.set(bot.relay_keys());
        }
        self_update_step(
            &tg,
            paths,
            &config,
            &mut bot,
            &mut outbox,
            &mut upd,
            work.as_deref(),
            &upd_tx,
        )
        .await?;
        // A long poll cut off by the mail tick is safe: Telegram keeps updates until the next offset confirms them.
        let polled = tokio::select! {
            r = tg.get_updates(bot.offset()) => r,
            () = next_mail_read(&mut mail_tick, &new_mail) => {
                for (chat, note) in bot.update_checks(now_ms())? {
                    outbox.push(chat, note, Keys::App);
                }
                start_dials(&mut bot, &controllers, &done_tx);
                poll_mail(paths, &config, &secret, &mut bot, &mut outbox, &mut labels).await?;
                send_all(&tg, &config, &mut bot, &mut outbox).await?;
                delete_closed_codes(&tg, &mut bot).await;
                continue;
            }
            Some((v, r)) = upd_rx.recv() => {
                match r {
                    Ok(()) => devicemesh_store::log_line!("The update helper installs {v} and restarts the bot."),
                    Err(e) => {
                        upd.busy_since = None;
                        let note = format!("Bot update to {v} failed: {e}");
                        devicemesh_store::log_line!("{note}");
                        if let Some(chat) = bot.owner_user {
                            outbox.push(chat, note, Keys::App);
                        }
                    }
                }
                send_all(&tg, &config, &mut bot, &mut outbox).await?;
                continue;
            }
            Some(call) = api_rx.recv() => {
                answer_live(&tg, &config, &secret, &mut bot, &mut outbox, web.as_ref(), call).await?;
                send_all(&tg, &config, &mut bot, &mut outbox).await?;
                delete_closed_codes(&tg, &mut bot).await;
                start_dials(&mut bot, &controllers, &done_tx);
                continue;
            }
            Some((d, switched, result)) = done_rx.recv() => {
                dial_finished(paths, &mut bot, &mut outbox, web.as_ref(), &mut controllers, &d, switched, result)?;
                send_all(&tg, &config, &mut bot, &mut outbox).await?;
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
        let ignored = bot.ignored;
        for update in &updates {
            handle_update(&tg, &config, &mut bot, &mut outbox, &live_owner, update).await?;
        }
        send_all(&tg, &config, &mut bot, &mut outbox).await?;
        delete_closed_codes(&tg, &mut bot).await;
        start_dials(&mut bot, &controllers, &done_tx);
        if bot.ignored > ignored {
            devicemesh_store::log_line!("Ignored updates: {}", bot.ignored);
        }
    }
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
    let owner = Bot::open(paths)?
        .owner_user
        .ok_or("No owner bound yet. Open the start link from `init` first.")?;
    Telegram::new(&secret.bot_token)?
        .set_profile(
            owner,
            config.miniapp_url.is_none(),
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
