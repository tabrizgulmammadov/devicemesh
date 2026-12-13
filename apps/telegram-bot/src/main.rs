use devicemesh_bot::dial;
use devicemesh_bot::mail::{self, MailOutcome};
use devicemesh_bot::outbox::{self, Outbox};
use devicemesh_bot::registry::Outcome;
use devicemesh_bot::telegram::{self, Telegram};
use devicemesh_bot::{
    Bot, BotError, Config, InitInput, Keys, Paths, Secret, default_dir, init, load, rebind_owner,
    set_mail_password,
};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;

const USAGE: &str = "\
usage:
  devicemesh-bot [--config DIR] init --bot USERNAME --mail ADDRESS
  devicemesh-bot [--config DIR] rebind-owner
  devicemesh-bot [--config DIR] set-mail-password
  devicemesh-bot [--config DIR] run
  devicemesh-bot [--config DIR] service   (Windows: started by the service manager only)
  devicemesh-bot [--config DIR] profile

init reads the bot token from DEVICEMESH_BOT_TOKEN and the mail app password
from DEVICEMESH_MAIL_PASSWORD. set-mail-password reads DEVICEMESH_MAIL_PASSWORD.
profile sets the bot name, descriptions, command menu and photo. Run it after
the owner is bound and after an upgrade.";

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
    let url = config
        .miniapp_url
        .as_deref()
        .map(|base| bot.app_url(base, now_ms()));
    telegram::markup(keys, url.as_deref())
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
        if let Err(err) = tg.edit_message_text(e.chat_id, e.message_id, &e.text).await {
            devicemesh_store::log_line!("{err}; the operation message keeps its old text");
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

fn env(name: &str) -> Result<String, String> {
    std::env::var(name).map_err(|_| format!("set {name}"))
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
                tokio::time::sleep(Duration::from_secs(backoff)).await;
                backoff = (backoff * 2).min(300);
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
    for (uid, raw) in &batch.messages {
        match mail::apply(&mut bot.state.registry, raw) {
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

/// Long-poll Telegram until the process stops. Network errors retry with backoff;
/// a journal error stops the bot, because it can no longer prove what it did.
async fn serve(paths: &Paths) -> Result<(), Box<dyn std::error::Error>> {
    let (secret, config) = load(paths)?;
    let mut bot = Bot::open(paths)?;
    let tg = Telegram::new(&secret.bot_token)?;
    let mut backoff = 1u64;
    while let Err(e) = tg.delete_webhook().await {
        devicemesh_store::log_line!("{e}; retry in {backoff} s");
        tokio::time::sleep(Duration::from_secs(backoff)).await;
        backoff = (backoff * 2).min(60);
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
    let controller = secret.controller_key()?;
    bot.relay = config.relay_url.clone();
    let endpoint = dial::bind(&controller, config.relay_url.as_ref()).await?;
    let (done_tx, mut done_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut mail_tick = tokio::time::interval(MAIL_POLL);
    let new_mail = Arc::new(Notify::new());
    tokio::spawn(watch_mail(
        config.imap_server.clone(),
        config.mail_address.clone(),
        secret.mail_password.clone(),
        new_mail.clone(),
    ));
    devicemesh_store::log_line!("Polling Telegram and the mailbox.");
    loop {
        // A long poll cut off by the mail tick is safe: Telegram keeps updates until the next offset confirms them.
        let polled = tokio::select! {
            r = tg.get_updates(bot.offset()) => r,
            () = next_mail_read(&mut mail_tick, &new_mail) => {
                poll_mail(paths, &config, &secret, &mut bot, &mut outbox, &mut labels).await?;
                send_all(&tg, &config, &mut bot, &mut outbox).await?;
                delete_closed_codes(&tg, &mut bot).await;
                continue;
            }
            Some((d, result)) = done_rx.recv() => {
                let text = bot.finish_dial(&d, result, now_ms())?;
                if bot.awaits_result(d.command_id) {
                    outbox.push_op(d.chat_id, text, Keys::App, d.command_id);
                } else {
                    outbox.push(d.chat_id, text, Keys::App);
                }
                send_all(&tg, &config, &mut bot, &mut outbox).await?;
                continue;
            }
        };
        let updates = match polled {
            Ok(u) => {
                backoff = 1;
                u
            }
            Err(e) => {
                devicemesh_store::log_line!("{e}; retry in {backoff} s");
                tokio::time::sleep(Duration::from_secs(backoff)).await;
                backoff = (backoff * 2).min(60);
                continue;
            }
        };
        let ignored = bot.ignored;
        for update in &updates {
            let owner = bot.owner_user;
            let reply = bot.handle(update, now_ms())?;
            if let Some(id) = bot.owner_user.filter(|id| Some(*id) != owner) {
                // The local record of who opened the link: the only check against a leaked link.
                devicemesh_store::log_line!(
                    "Owner bound: Telegram user ID {id}. If the bot did not answer you, run `rebind-owner`."
                );
            }
            let keys = bot.take_keys();
            match reply {
                // A code is not kept for later: it expires, and the owner can send /pair again.
                Some((chat, text)) if matches!(keys, Keys::Copy(_)) => {
                    match outbox::deliver(&tg, chat, &text, buttons(&config, &bot, &keys)).await {
                        Ok(id) => bot.code_sent(chat, id),
                        Err(e) => devicemesh_store::log_line!("{e}; pairing code not sent"),
                    }
                }
                Some((chat, text)) => outbox.push(chat, text, keys),
                None => {}
            }
        }
        send_all(&tg, &config, &mut bot, &mut outbox).await?;
        delete_closed_codes(&tg, &mut bot).await;
        // A dial can take dial::TIMEOUT, so it runs beside the Telegram poll.
        for d in bot.take_dials() {
            let (endpoint, controller, tx) =
                (endpoint.clone(), controller.clone(), done_tx.clone());
            let owner_id = bot.owner_id;
            tokio::spawn(async move {
                let r = dial::run(
                    &endpoint,
                    &controller,
                    owner_id,
                    &d.target,
                    d.op,
                    d.command_id,
                    &d.ack,
                    now_ms,
                )
                .await;
                let _ = tx.send((d, r));
            });
        }
        if bot.ignored > ignored {
            devicemesh_store::log_line!("Ignored updates: {}", bot.ignored);
        }
    }
}

async fn run(mut args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let paths = Paths::new(take_flag(&mut args, "--config").map_or_else(default_dir, Into::into));
    match args.first().map(String::as_str) {
        Some("init") => {
            let (Some(bot), Some(mail)) = (
                take_flag(&mut args, "--bot"),
                take_flag(&mut args, "--mail"),
            ) else {
                return Err(USAGE.into());
            };
            let out = init(
                &paths,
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
        Some("run") => serve(&paths).await,
        // Blocks this thread until the SCM stops the service; the bot runs on a worker thread.
        #[cfg(windows)]
        Some("service") => run_service(&paths),
        Some("profile") => {
            let (secret, _) = load(&paths)?;
            let owner = Bot::open(&paths)?
                .owner_user
                .ok_or("No owner bound yet. Open the start link from `init` first.")?;
            Telegram::new(&secret.bot_token)?
                .set_profile(
                    owner,
                    include_bytes!("../../../assets/brand/bot-avatar.jpg"),
                )
                .await?;
            println!("Bot profile set: name, descriptions, owner command menu, photo.");
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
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
