use devicemesh_bot::dial;
use devicemesh_bot::mail::{self, MailOutcome};
use devicemesh_bot::registry::Outcome;
use devicemesh_bot::telegram::{self, Telegram};
use devicemesh_bot::{
    Bot, BotError, Config, InitInput, Keys, Paths, Secret, default_dir, init, load, rebind_owner,
    set_mail_password,
};
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

/// How often the bot reads the mailbox.
// shortcut: a poll per interval, not IMAP IDLE; events are not urgent (the registry shows their age).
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

/// Send a reply and return its message ID. If it fails with the buttons, send it again without:
/// the URL length limit is not verified (ADR 0011), and it must not block a reply.
async fn send(
    tg: &Telegram,
    chat: i64,
    text: &str,
    markup: Option<serde_json::Value>,
) -> Option<i64> {
    let e = match tg.send_message(chat, text, markup.as_ref()).await {
        Ok(id) => return Some(id),
        Err(e) => e,
    };
    eprintln!("{e}");
    // Without buttons there is nothing else to try.
    markup.as_ref()?;
    tg.send_message(chat, text, None)
        .await
        .inspect_err(|e| eprintln!("{e}"))
        .ok()
}

/// Delete the messages that show a pairing code that no longer works (TELEGRAM_INTEGRATION.md).
async fn delete_closed_codes(tg: &Telegram, bot: &mut Bot) {
    for (chat, message_id) in bot.take_closed_codes(now_ms()) {
        if let Err(e) = tg.delete_message(chat, message_id).await {
            eprintln!("Pairing code message not deleted: {e}");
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

/// One mailbox read. A network error waits for the next tick; a state write error stops the bot.
async fn poll_mail(
    paths: &Paths,
    config: &Config,
    secret: &Secret,
    bot: &mut Bot,
    tg: &Telegram,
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
            eprintln!("{e}; retry in {} s", MAIL_POLL.as_secs());
            return Ok(());
        }
    };
    let Some(pos) = batch.position() else {
        return Ok(());
    };
    let mut applied = 0;
    let mut notes = Vec::new();
    let mut labels = mail::Labels::new();
    for (uid, raw) in &batch.messages {
        match mail::apply(&mut bot.state.registry, raw) {
            MailOutcome::Event(Outcome::Applied {
                device, results, ..
            }) => {
                applied += 1;
                labels.entry(device).or_default().push(*uid);
                for note in bot.late_results(device, &results, now_ms())? {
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
                eprintln!("Mail UID {uid}: quarantined: {r}");
            }
            MailOutcome::Pair(env) => match bot.accept_pair(&env, now_ms())? {
                Ok(ask) => notes.push((ask, bot.take_keys())),
                Err(r) => eprintln!("Mail UID {uid}: pairing request rejected: {r}"),
            },
            MailOutcome::Event(Outcome::Duplicate | Outcome::Held) => {}
        }
    }
    bot.state.mail = Some(pos);
    bot.state.save(paths)?;
    eprintln!(
        "Mail: {} read, {applied} applied, position {}.",
        batch.messages.len(),
        pos.last_uid
    );
    if let Err(e) = mail::add_labels(
        &config.imap_server,
        &config.mail_address,
        &secret.mail_password,
        batch.uid_validity,
        &labels,
    )
    .await
    {
        eprintln!("Labels not added: {e}");
    }
    for (note, keys) in notes {
        eprintln!("{note}");
        // shortcut: a note that fails to send is only in the log; the bot outbox comes with operations.
        if let Some(chat) = bot.owner_user {
            send(tg, chat, &note, buttons(config, bot, &keys)).await;
        }
    }
    Ok(())
}

/// Long-poll Telegram until the process stops. Network errors retry with backoff;
/// a journal error stops the bot, because it can no longer prove what it did.
async fn serve(paths: &Paths) -> Result<(), Box<dyn std::error::Error>> {
    let (secret, config) = load(paths)?;
    let mut bot = Bot::open(paths)?;
    let tg = Telegram::new(&secret.bot_token)?;
    let mut backoff = 1u64;
    while let Err(e) = tg.delete_webhook().await {
        eprintln!("{e}; retry in {backoff} s");
        tokio::time::sleep(Duration::from_secs(backoff)).await;
        backoff = (backoff * 2).min(60);
    }
    if bot.owner_user.is_none() {
        eprintln!("No owner bound yet. Open the start link from `init` or `rebind-owner`.");
    }
    if bot.owner_id != config.owner_id {
        return Err(format!(
            "{} and the journal name different owners",
            paths.config().display()
        )
        .into());
    }
    if bot.rebuilt {
        eprintln!(
            "{} and its backup are damaged. Device decisions come from the journal; reading the whole mailbox again.",
            paths.state().display()
        );
    }
    for note in bot.interrupted(now_ms())? {
        eprintln!("{note}");
        if let Some(chat) = bot.owner_user {
            send(&tg, chat, &note, buttons(&config, &bot, &Keys::App)).await;
        }
    }
    let controller = secret.controller_key()?;
    let endpoint = dial::bind(&controller).await?;
    let (done_tx, mut done_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut mail_tick = tokio::time::interval(MAIL_POLL);
    eprintln!("Polling Telegram and the mailbox.");
    loop {
        // A long poll cut off by the mail tick is safe: Telegram keeps updates until the next offset confirms them.
        let polled = tokio::select! {
            r = tg.get_updates(bot.offset()) => r,
            _ = mail_tick.tick() => {
                poll_mail(paths, &config, &secret, &mut bot, &tg).await?;
                delete_closed_codes(&tg, &mut bot).await;
                continue;
            }
            Some((d, result)) = done_rx.recv() => {
                let text = bot.finish_dial(&d, result, now_ms())?;
                send(&tg, d.chat_id, &text, buttons(&config, &bot, &Keys::App)).await;
                continue;
            }
        };
        let updates = match polled {
            Ok(u) => {
                backoff = 1;
                u
            }
            Err(e) => {
                eprintln!("{e}; retry in {backoff} s");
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
                eprintln!(
                    "Owner bound: Telegram user ID {id}. If the bot did not answer you, run `rebind-owner`."
                );
            }
            let keys = bot.take_keys();
            if let Some((chat, text)) = reply {
                // shortcut: a failed reply is dropped; the bot outbox (TELEGRAM_INTEGRATION.md) comes with operations.
                let shows_code = matches!(keys, Keys::Copy(_));
                let sent = send(&tg, chat, &text, buttons(&config, &bot, &keys)).await;
                if let Some(id) = sent.filter(|_| shows_code) {
                    bot.code_sent(chat, id);
                }
            }
        }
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
            eprintln!("Ignored updates: {}", bot.ignored);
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
                    let log = dir.join("service.log");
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
                        use std::io::Write;
                        // shortcut: only the fatal error is logged in service mode; a log file with rotation comes later.
                        let _ = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(log)
                            .and_then(|mut f| writeln!(f, "{} {e}", now_ms()));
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
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
