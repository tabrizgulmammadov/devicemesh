use devicemesh_agent::mail::{flush, smtp_transport};
use devicemesh_agent::node::{Agent, bind, serve};
use devicemesh_agent::{PairInput, Paths, default_dir, load, now_ms, pair, pending};
use devicemesh_protocol::fingerprint;
use std::process::ExitCode;
use std::sync::Arc;

const USAGE: &str = "\
usage:
  devicemesh-agent [--config DIR] pair CODE --alias NAME --mail ADDRESS --smtp HOST:PORT
  devicemesh-agent [--config DIR] id
  devicemesh-agent [--config DIR] send
  devicemesh-agent [--config DIR] run
  devicemesh-agent [--config DIR] service   (Windows: started by the service manager only)

The mail app password is read from the environment variable DEVICEMESH_MAIL_PASSWORD.";

/// The agent: listen for the controller and report the endpoint addresses by email, until `stop` ends.
async fn run_agent(
    paths: Paths,
    stop: impl std::future::Future<Output = ()>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (secret, config) = load(&paths)?;
    let agent = Arc::new(Agent::open(&paths, &secret, &config)?);
    let endpoint = bind(&secret.signing_key()?, config.listen_port).await?;
    println!("Listening on {:?}", endpoint.bound_sockets());
    // shortcut: addresses are read once at start; network change detection comes with IP_CHANGED stability (docs/NETWORKING.md).
    for event in agent.queue_start(&endpoint, now_ms())? {
        println!("{event} queued.");
    }
    let send = tokio::task::spawn_blocking(move || -> Result<usize, String> {
        let transport = smtp_transport(
            &config.smtp_server,
            &config.mail_address,
            &secret.mail_password,
        )
        .map_err(|e| e.to_string())?;
        flush(&paths, &config, &transport).map_err(|e| e.to_string())
    });
    tokio::spawn(async move {
        // An unsent event stays in the outbox for the next start or `send`.
        match send.await {
            Ok(Ok(n)) => println!("Mail sent: {n}."),
            Ok(Err(e)) => eprintln!("Mail not sent: {e}"),
            Err(e) => eprintln!("Mail task: {e}"),
        }
    });
    tokio::select! {
        () = serve(agent, endpoint) => {}
        () = stop => {}
    }
    Ok(())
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
                    let log = dir.join("service.log");
                    let result = runtime().map_err(Into::into).and_then(|rt| {
                        let r = rt.block_on(run_agent(Paths::new(dir), stop.notified()));
                        // A mail send still in progress must not hold the stop past the SCM wait.
                        rt.shutdown_timeout(std::time::Duration::from_secs(5));
                        r
                    });
                    if let Err(e) = result {
                        use std::io::Write;
                        // shortcut: only the fatal start error is logged in service mode; a log file with rotation comes later.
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
        Some("pair") => {
            let alias = take_flag(&mut args, "--alias");
            let mail = take_flag(&mut args, "--mail");
            let smtp = take_flag(&mut args, "--smtp");
            let (Some(code), Some(alias), Some(mail), Some(smtp)) =
                (args.get(1), alias, mail, smtp)
            else {
                return Err(USAGE.into());
            };
            let password = std::env::var("DEVICEMESH_MAIL_PASSWORD")
                .map_err(|_| "set DEVICEMESH_MAIL_PASSWORD to the mailbox app password")?;
            let out = pair(
                &paths,
                PairInput {
                    code,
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
            Ok(())
        }
        Some("send") => {
            let (secret, config) = load(&paths)?;
            let transport = smtp_transport(
                &config.smtp_server,
                &config.mail_address,
                &secret.mail_password,
            )?;
            let sent = flush(&paths, &config, &transport)?;
            println!("Sent: {sent}. Waiting: {}", pending(&paths)?.len());
            Ok(())
        }
        Some("run") => runtime()?.block_on(run_agent(paths, std::future::pending())),
        #[cfg(windows)]
        Some("service") => run_service(&paths),
        Some("id") => {
            let (secret, config) = load(&paths)?;
            println!("Device ID:   {}", secret.device_id);
            println!("Alias:       {}", config.alias);
            println!(
                "Fingerprint: {}",
                fingerprint(&secret.signing_key()?.verifying_key())
            );
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
