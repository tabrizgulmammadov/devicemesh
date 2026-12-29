use devicemesh_agent::mail::{app_password, default_smtp, flush, send_loop, smtp_transport};
use devicemesh_agent::net::{ADDR_QUIET, bind, settle};
use devicemesh_agent::node::{Agent, serve_keys};
use devicemesh_agent::{
    NOT_PAIRED, PairInput, Paths, default_dir, forget, join, load, load_if_paired, now_ms, pair,
};
use devicemesh_protocol::fingerprint;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use tokio::sync::Notify;

const USAGE: &str = "\
usage:
  devicemesh-agent [--config DIR] join [--bot URL] [--alias NAME]
  devicemesh-agent [--config DIR] pair [CODE] --alias NAME --mail ADDRESS [--smtp HOST:PORT]
  devicemesh-agent [--config DIR] id
  devicemesh-agent [--config DIR] set-relay URL|off   (then restart the agent service)
  devicemesh-agent [--config DIR] set-mail-password   (then restart the agent service)
  devicemesh-agent [--config DIR] send
  devicemesh-agent [--config DIR] run
  devicemesh-agent [--config DIR] service   (Windows: started by the service manager only)
  devicemesh-agent [--config DIR] update-helper WORK   (started by the OS as root or SYSTEM only)

join pairs with a QR code: scan it with the phone camera, then type the code that Telegram shows.
Without --bot, join uses DEVICEMESH_BOT_URL or the public bot; without --alias, the host name.
Exit codes of join: 0 paired, 1 failed or refused, 2 usage.
pair and set-mail-password read the mail app password from the environment variable
DEVICEMESH_MAIL_PASSWORD.
Without CODE, pair reads the code from DEVICEMESH_PAIR_CODE, which keeps it out of the process list.
Without --smtp, a Gmail address uses smtp.gmail.com:465; other providers need --smtp.
With a relay, events go straight to the bot; once the bot has taken one, the mailbox password is
removed from this device. To use mail again: set-relay off, set-mail-password, then restart.";

/// Why [`run_agent`] returned.
#[derive(PartialEq, Eq)]
enum Ended {
    /// `stop` ended: a service stop or Ctrl+C.
    Stopped,
    /// No identity at start: the caller waits for a stop.
    NotPaired,
    /// The controller sent `unpair` and the answer went out. The caller drops the runtime, so
    /// nothing of the old pairing runs on, deletes the pairing files, then waits for a stop.
    Unpaired,
}

/// The agent: listen for the controller and report the endpoint addresses by email, until `stop` ends.
async fn run_agent(
    paths: Paths,
    stop: impl std::future::Future<Output = ()>,
) -> Result<Ended, Box<dyn std::error::Error>> {
    let Some((secret, config)) = load_if_paired(&paths)? else {
        return Ok(Ended::NotPaired);
    };
    let agent = Arc::new(Agent::open(&paths, &secret, &config)?);
    let endpoint = bind(&agent.key()?, config.listen_port, config.relay_url.as_ref()).await?;
    devicemesh_store::log_line!("Listening on {:?}", endpoint.bound_sockets());
    if let Err(e) = agent.refresh_public_ipv4(now_ms()).await {
        devicemesh_store::log_line!("{e}");
    }
    for event in agent.queue_start(&endpoint, now_ms())? {
        devicemesh_store::log_line!("{event} queued.");
    }
    let wake = Arc::new(Wakes::default());
    watch_addresses(&agent, &endpoint, &wake);
    // After a key rotation the endpoint is new: watch it, and send `KEY_ROTATED` now (ADR 0019).
    let (a, w) = (agent.clone(), wake.clone());
    let bound = move |e: &iroh::Endpoint| {
        watch_addresses(&a, e, &w);
        w.notify();
    };
    let mail_off = Arc::new(AtomicBool::new(false));
    // An unsent event stays in the outbox for the next try, start or `send`. With a relay, events
    // go straight to the bot (direct.rs) and mail carries only what that path did not.
    let mail = if secret.mail_password.is_empty() {
        devicemesh_store::log_line!("No mailbox password: events go straight to the bot only.");
        None
    } else {
        match smtp_transport(
            &config.smtp_server,
            &config.mail_address,
            &secret.mail_password,
        ) {
            Ok(transport) => {
                let a = agent.clone();
                Some(tokio::spawn(send_loop(
                    Arc::new(paths),
                    Arc::new(config),
                    transport,
                    wake.mail.clone(),
                    move || a.relay().ok().flatten().is_some(),
                    mail_off.clone(),
                )))
            }
            Err(e) => {
                devicemesh_store::log_line!("Mail not sent: {e}");
                None
            }
        }
    };
    let direct = devicemesh_agent::direct::Wake {
        wake: wake.direct.clone(),
        mail_off,
    };
    tokio::select! {
        served = serve_keys(agent.clone(), endpoint, bound, direct) => served?,
        () = stop => {}
    }
    if agent.unpaired() {
        // The owner deleted this device in the bot; the endpoint is closed. The mail loop stops
        // now, so it queues nothing more. The key and the mail password are zeroed in memory when
        // their values drop at the end of this function.
        if let Some(mail) = mail {
            mail.abort();
        }
        return Ok(Ended::Unpaired);
    }
    agent.stopped()?;
    Ok(Ended::Stopped)
}

/// Run the agent on its own runtime until `stop` ends. Without a pairing, say so once and wait for
/// `idle` (a stop), so the service manager does not start it again and again. The runtime of a
/// pairing that ended goes first, with every task it started.
fn run_until_stopped<S, I>(
    paths: Paths,
    stop: S,
    idle: impl FnOnce() -> I,
) -> Result<(), Box<dyn std::error::Error>>
where
    S: std::future::Future<Output = ()>,
    I: std::future::Future<Output = ()>,
{
    let dir = paths.dir.clone();
    let rt = runtime()?;
    let ended = rt.block_on(run_agent(paths, stop));
    // A mail send still in progress must not hold the stop past the service manager's wait.
    // Every task of the old pairing ends here, and with them the files it held open.
    rt.shutdown_timeout(std::time::Duration::from_secs(5));
    let ended = ended?;
    if ended == Ended::Unpaired {
        let deleted = forget(&Paths::new(dir))?;
        devicemesh_store::log_line!(
            "The owner deleted this device in the bot: {} pairing files deleted.",
            deleted.len()
        );
    }
    if ended != Ended::Stopped {
        devicemesh_store::log_line!("{NOT_PAIRED}");
        // The pair scripts restart the service after a pairing, so it starts paired then.
        runtime()?.block_on(idle());
    }
    Ok(())
}

/// iroh follows the OS network changes; IP_CHANGED goes out once the new set is stable.
/// The timer catches a new public IPv4 behind NAT, where no local address changes,
/// and the end of a network outage. After a sleep it gives one ask. Ends with the endpoint.
/// One wake for each send loop: `notify_one` wakes one waiter, and both loops wait.
#[derive(Default)]
struct Wakes {
    mail: Arc<Notify>,
    direct: Arc<Notify>,
}

impl Wakes {
    fn notify(&self) {
        self.mail.notify_one();
        self.direct.notify_one();
    }
}

fn watch_addresses(agent: &Arc<Agent>, endpoint: &iroh::Endpoint, wake: &Arc<Wakes>) {
    let (a, e, w) = (agent.clone(), endpoint.clone(), wake.clone());
    // It stops when its endpoint closes at a key rotation, so it does not hold the port.
    tokio::spawn(endpoint.closed().run_until(async move {
        let mut watcher = e.watch_addr();
        loop {
            tokio::select! {
                settled = settle(&mut watcher, ADDR_QUIET) => if !settled { break },
                _ = tokio::time::sleep(a.next_public_ipv4_ask()) => {}
            }
            if let Err(err) = a.refresh_public_ipv4(now_ms()).await {
                devicemesh_store::log_line!("{err}");
            }
            match a.queue_addr_change(&e, now_ms()) {
                Ok(true) => {
                    devicemesh_store::log_line!("Address event queued.");
                    w.notify();
                }
                Ok(false) => {}
                Err(err) => devicemesh_store::log_line!("Address event not queued: {err}"),
            }
        }
    }));
}

/// Ctrl+C, or SIGTERM from systemd or launchd at a service stop. A signal with no handler never comes.
async fn stop_signal() {
    let ctrl_c = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    if let Ok(mut term) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        tokio::select! {
            _ = term.recv() => {}
            () = ctrl_c => {}
        }
        return;
    }
    ctrl_c.await;
}

fn runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
}

/// Windows service entry (ADR 0016). The SCM sends start and stop; the agent runs on its own thread.
#[cfg(windows)]
fn run_service(paths: &Paths) -> Result<(), Box<dyn std::error::Error>> {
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
                    let idle = stop.clone();
                    let result =
                        run_until_stopped(Paths::new(dir), stop.notified(), move || async move {
                            idle.notified().await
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

/// Windows update helper (ADR 0024): the demand-start service `DeviceMeshUpdate` as SYSTEM. One
/// install per start; when it is done, the helper asks the SCM to stop it, so the SCM sees a clean stop.
#[cfg(windows)]
fn run_update_service(
    paths: &Paths,
    work: std::path::PathBuf,
) -> Result<(), Box<dyn std::error::Error>> {
    use devicemesh_agent::update;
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
                    let outcome = update::run(&dir, &work);
                    match &outcome {
                        Ok(v) => devicemesh_store::log_line!("Installed {v}."),
                        Err(e) => devicemesh_store::log_line!("Update failed: {e}"),
                    }
                    update::report(&work, &outcome, now_ms());
                    // Not waited for: the stop runs this callback, which joins this thread.
                    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
                    let sc = format!(r"{root}\System32\sc.exe");
                    if let Err(e) = std::process::Command::new(&sc)
                        .args(["stop", update::WINDOWS_SERVICE])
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

fn take_flag(args: &mut Vec<String>, flag: &str) -> Option<String> {
    let i = args.iter().position(|a| a == flag)?;
    if i + 1 >= args.len() {
        return None;
    }
    let value = args.remove(i + 1);
    args.remove(i);
    Some(value)
}

fn run(mut args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let paths = Paths::new(take_flag(&mut args, "--config").map_or_else(default_dir, Into::into));
    match args.first().map(String::as_str) {
        Some("join") => join_cmd(&paths, args),
        Some("pair") => pair_cmd(&paths, args),
        Some("send") => send_cmd(&paths),
        Some("run") => {
            // macOS: the LaunchDaemon names the log file, so the agent caps it (ADR 0016).
            if let Err(e) = devicemesh_store::log::to_file_from_env() {
                devicemesh_store::log_line!("log file not opened: {e}");
            }
            run_until_stopped(paths, stop_signal(), stop_signal)
        }
        #[cfg(windows)]
        Some("service") => run_service(&paths),
        #[cfg(not(windows))]
        Some("update-helper") => {
            let work = std::path::Path::new(args.get(1).ok_or(USAGE)?);
            let outcome = devicemesh_agent::update::run(&paths.dir, work);
            devicemesh_agent::update::report(work, &outcome, now_ms());
            outcome
                .map(|v| println!("Installed {v}."))
                .map_err(Into::into)
        }
        #[cfg(windows)]
        Some("update-helper") => run_update_service(&paths, args.get(1).ok_or(USAGE)?.into()),
        Some("set-relay") => set_relay_cmd(&paths, &args),
        Some("set-mail-password") => set_mail_password_cmd(&paths),
        Some("id") => id_cmd(&paths),
        _ => Err(USAGE.into()),
    }
}

/// `join [--bot URL] [--alias NAME]`: pair with a QR code (exit 0 paired, 1 failed, 2 usage).
fn join_cmd(paths: &Paths, mut args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    use std::io::IsTerminal;
    let bot = take_flag(&mut args, "--bot");
    let alias = take_flag(&mut args, "--alias");
    if args.len() != 1 {
        return Err(join::usage(USAGE).into());
    }
    if join::already_paired(paths)? {
        println!("This device is already paired.");
        return Ok(());
    }
    if !std::io::stdin().is_terminal() {
        return Err(join::usage("Run devicemesh-pair in a terminal").into());
    }
    let bot = join::choose_bot(bot, std::env::var("DEVICEMESH_BOT_URL").ok())?;
    let alias = alias.unwrap_or_else(join::host_alias);
    // Windows: block characters need the UTF-8 code page; without it, `##` and spaces.
    #[cfg(windows)]
    let unicode = devicemesh_winsession::set_console_utf8();
    #[cfg(not(windows))]
    let unicode = true;
    let mut api = join::HttpApi::new(&bot)?;
    let mut terminal = join::Terminal::new();
    let joined = join::run(
        paths,
        &join::Options { alias, unicode },
        &mut api,
        &mut terminal,
    )?;
    for line in remote_desktop_lines(&joined.config) {
        println!("{line}");
    }
    // The pair scripts go by the exit code; this line is the last one on success.
    println!("Paired.");
    Ok(())
}

/// `pair CODE --alias NAME --mail ADDRESS --smtp HOST:PORT`: check the mail sign-in, then pair.
fn pair_cmd(paths: &Paths, mut args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let alias = take_flag(&mut args, "--alias");
    let mail = take_flag(&mut args, "--mail").map(|m| m.trim().to_owned());
    let smtp =
        take_flag(&mut args, "--smtp").or_else(|| default_smtp(mail.as_deref()?).map(Into::into));
    // The code from the environment keeps it out of the process list (audit L7).
    let code = args
        .get(1)
        .cloned()
        .or_else(|| std::env::var("DEVICEMESH_PAIR_CODE").ok());
    let (Some(code), Some(alias), Some(mail), Some(smtp)) = (code, alias, mail, smtp) else {
        return Err(USAGE.into());
    };
    let password = std::env::var("DEVICEMESH_MAIL_PASSWORD")
        .map(|p| app_password(&p))
        .map_err(|_| "set DEVICEMESH_MAIL_PASSWORD to the mailbox app password")?;
    // Sign in once now: a wrong address or app password would otherwise only show
    // as retries in service.log, and the bot would never see the device.
    smtp_transport(&smtp, &mail, &password)?
        .test_connection()
        .map_err(|e| {
            format!(
                "mail sign-in for {mail} failed: {e}. Check the SMTP server, the bot's \
                 mailbox address and that account's app password; nothing was saved"
            )
        })?;
    let out = pair(
        paths,
        PairInput {
            code: code.trim(),
            alias: &alias,
            mail_address: &mail,
            smtp_server: &smtp,
            mail_password: password,
            now_ms: now_ms(),
        },
    )?;
    println!("Device ID:   {}", out.device_id);
    println!("Fingerprint: {}", out.fingerprint);
    println!("Compare this fingerprint with the one the bot shows before you approve.");
    println!("Controller:  {}", out.controller_fingerprint);
    println!(
        "This must match the controller fingerprint that the bot host printed. If not, delete this device in the bot."
    );
    let (_, config) = load(paths)?;
    for line in remote_desktop_lines(&config) {
        println!("{line}");
    }
    Ok(())
}

/// `send`: send the waiting mail now, within the daily budget.
fn send_cmd(paths: &Paths) -> Result<(), Box<dyn std::error::Error>> {
    let (secret, config) = load(paths)?;
    let transport = smtp_transport(
        &config.smtp_server,
        &config.mail_address,
        &secret.mail_password,
    )?;
    let scope = devicemesh_agent::mail::MailScope::for_relay(config.relay_url.is_some());
    let f = flush(paths, &config, &transport, now_ms(), scope)?;
    println!("Sent: {}. Waiting: {}", f.sent, f.waiting);
    if f.waiting > 0 {
        println!(
            "The send budget ({} per day) is used up.",
            config.send_budget_per_day
        );
    }
    Ok(())
}

/// `set-relay URL|off`: the iroh relay of this device (ADR 0032), written to its config.
fn set_relay_cmd(paths: &Paths, args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let arg = args.get(1).ok_or(USAGE)?;
    let url = match arg.as_str() {
        "off" => None,
        text => {
            let checked =
                devicemesh_protocol::RelayText::new(text).map_err(|e| format!("{text}: {e}"))?;
            Some(checked.as_str().parse::<iroh::RelayUrl>()?)
        }
    };
    load(paths)?;
    if devicemesh_agent::write_relay(paths, url.as_ref())? {
        println!("Relay set. Restart the agent service to use it.");
    } else {
        println!("The config already holds this relay.");
    }
    Ok(())
}

/// `set-mail-password`: check the new app password with a sign-in, then store it.
fn set_mail_password_cmd(paths: &Paths) -> Result<(), Box<dyn std::error::Error>> {
    let password = std::env::var("DEVICEMESH_MAIL_PASSWORD")
        .map(|p| app_password(&p))
        .map_err(|_| "set DEVICEMESH_MAIL_PASSWORD to the new mailbox app password")?;
    let (_, config) = load(paths)?;
    smtp_transport(&config.smtp_server, &config.mail_address, &password)?
        .test_connection()
        .map_err(|e| {
            format!(
                "mail sign-in for {} failed: {e}. Check the app password; nothing was saved",
                config.mail_address
            )
        })?;
    if devicemesh_agent::write_mail_password(paths, &password)? {
        println!("Mail password saved. Restart the agent service to use it.");
    } else {
        println!("The device already holds this mail password.");
    }
    Ok(())
}

/// `id`: this device's ID, alias and key fingerprint.
fn id_cmd(paths: &Paths) -> Result<(), Box<dyn std::error::Error>> {
    let (secret, config) = load(paths)?;
    println!("Device ID:   {}", secret.device_id);
    println!("Alias:       {}", config.alias);
    println!(
        "Fingerprint: {}",
        fingerprint(&secret.signing_key()?.verifying_key())
    );
    Ok(())
}

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            devicemesh_store::log_line!("{e}");
            match e.downcast_ref::<join::Failed>() {
                Some(failed) => ExitCode::from(failed.code),
                None => ExitCode::FAILURE,
            }
        }
    }
}

/// What pairing tells the person at the device about remote desktop (ADR 0031).
fn remote_desktop_lines(config: &devicemesh_agent::Config) -> Vec<&'static str> {
    if !config.remote_desktop {
        return vec!["Remote desktop: off. Turn it on with devicemesh-remote-desktop on."];
    }
    let mut lines = vec![
        if config.remote_desktop_consent == devicemesh_protocol::Consent::Allow {
            "Remote desktop: on. The owner can view and control this screen from the Telegram bot; a notice shows on the screen during a session."
        } else {
            "Remote desktop: on. The person at the screen is asked before each session."
        },
        "Turn it off with devicemesh-remote-desktop off.",
    ];
    if cfg!(target_os = "macos") {
        lines.push(
            "macOS: once, in System Settings > Privacy & Security, turn on devicemesh-desktop under Screen Recording and under Accessibility (add /Library/Application Support/DeviceMesh/bin/devicemesh-desktop with + if it is not listed). Without them the screen stays black and input does nothing.",
        );
    }
    lines
}
