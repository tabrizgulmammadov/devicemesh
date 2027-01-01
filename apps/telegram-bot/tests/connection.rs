//! Bot dialer against a real agent node over localhost, relay off (Phase 1 step 7).
//! The agent crate is a test-only dependency here; the two binaries stay separate.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::temp_dir;
use devicemesh_agent::net::bind as agent_bind;
use devicemesh_agent::node::{Agent, serve, serve_keys};
use devicemesh_agent::{PairInput, Paths, load, now_ms, pair, pending, update};
use devicemesh_bot::dial::{self, Target};
use devicemesh_protocol::*;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

struct Setup {
    controller: SigningKey,
    owner_id: OwnerId,
    target: Target,
    paths: Paths,
    /// The agent endpoint, so a test can close it or read its addresses. None for a fake agent.
    agent: Option<iroh::Endpoint>,
}

/// A paired agent listening on a free localhost port. Its OS call always fails.
async fn start_agent() -> Setup {
    start_agent_with(|_| Err("test: no OS call".into()), 60_000).await
}

async fn start_agent_with(power: fn(Op) -> Result<(), String>, window_ms: u64) -> Setup {
    let (controller, owner_id, paths) = paired();
    let (target, agent) = run_agent_ep(&paths, power, window_ms).await;
    Setup {
        controller,
        owner_id,
        target,
        paths,
        agent: Some(agent),
    }
}

/// A device identity paired to a new controller key, in a new directory.
fn paired() -> (SigningKey, OwnerId, Paths) {
    paired_in(temp_dir("conn"))
}

/// [`paired`] in `dir`.
fn paired_in(dir: std::path::PathBuf) -> (SigningKey, OwnerId, Paths) {
    let controller = generate_signing_key().unwrap();
    let owner_id = OwnerId::new();
    let code = PairingCode {
        pairing_id: PairingId::new(),
        secret: random_bytes().unwrap(),
        owner_id,
        controller_key: controller.verifying_key(),
        expires_at: now_ms() + 600_000,
        relay_url: None,
    };
    let paths = Paths::new(dir);
    // These tests expect remote desktop off; pairing with no file turns it on (ADR 0031).
    std::fs::create_dir_all(&paths.dir).unwrap();
    std::fs::write(paths.config(), "remote_desktop = false\n").unwrap();
    pair(
        &paths,
        PairInput {
            code: &code.encode(),
            alias: "TEST-PC",
            now_ms: now_ms(),
        },
    )
    .unwrap();
    (controller, owner_id, paths)
}

/// Open an agent on `paths` and serve it on a free localhost port. A test never gets the real OS call.
async fn run_agent(paths: &Paths, power: fn(Op) -> Result<(), String>, window_ms: u64) -> Target {
    run_agent_ep(paths, power, window_ms).await.0
}

/// [`run_agent`], with the agent endpoint, so a test can close it or read its addresses.
async fn run_agent_ep(
    paths: &Paths,
    power: fn(Op) -> Result<(), String>,
    window_ms: u64,
) -> (Target, iroh::Endpoint) {
    let key = load(paths).unwrap().0.signing_key().unwrap();
    let endpoint = agent_bind(&key, 0, None).await.unwrap();
    serve_on(paths, power, window_ms, endpoint)
}

/// A paired agent that listens on 127.0.0.1 only. The agent that [`start_agent`] starts listens on
/// all interfaces and tells the bot endpoint its other addresses (QUIC NAT traversal). iroh sends a
/// later connection to the same agent on the path it picked, which can be the host's LAN address:
/// on one host that connection then comes from the LAN address, not from 127.0.0.1.
async fn start_loopback_agent() -> Setup {
    let (controller, owner_id, paths) = paired();
    let key = load(&paths).unwrap().0.signing_key().unwrap();
    let endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .relay_mode(iroh::RelayMode::Disabled)
        .secret_key(iroh::SecretKey::from_bytes(&key.to_bytes()))
        .alpns(vec![ALPN.to_vec()])
        .clear_ip_transports()
        .bind_addr((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .bind()
        .await
        .unwrap();
    let (target, agent) = serve_on(&paths, |_| Err("test: no OS call".into()), 60_000, endpoint);
    Setup {
        controller,
        owner_id,
        target,
        paths,
        agent: Some(agent),
    }
}

/// Serve the agent of `paths` on `endpoint`.
fn serve_on(
    paths: &Paths,
    power: fn(Op) -> Result<(), String>,
    window_ms: u64,
    endpoint: iroh::Endpoint,
) -> (Target, iroh::Endpoint) {
    let (secret, config) = load(paths).unwrap();
    let mut agent = Agent::open(paths, &secret, &config).unwrap();
    agent.power = power;
    agent.power_window_ms = window_ms;
    agent.queue_start(&endpoint, now_ms()).unwrap();
    let port = endpoint
        .bound_sockets()
        .into_iter()
        .find(SocketAddr::is_ipv4)
        .unwrap()
        .port();
    tokio::spawn(serve(Arc::new(agent), endpoint.clone()));
    let target = Target {
        device_id: secret.device_id,
        key: secret.signing_key().unwrap().verifying_key(),
        addrs: vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port))],
        relay: None,
    };
    (target, endpoint)
}

async fn ask(
    s: &Setup,
    target: &Target,
    ep: &iroh::Endpoint,
    op: Op,
    id: CommandId,
    ack: &[CommandId],
) -> dial::Answer {
    dial::run(ep, &s.controller, s.owner_id, target, op, id, ack, now_ms)
        .await
        .unwrap()
}

/// Ask with read-only commands until `Hello` carries the final result of `id`.
async fn wait_unacked(s: &Setup, target: &Target, ep: &iroh::Endpoint, id: CommandId) -> OpResult {
    for _ in 0..50 {
        let a = ask(s, target, ep, Op::Uptime, CommandId::new(), &[]).await;
        if let Some(r) = a.unacked.into_iter().find(|r| r.command_id == id) {
            return r;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("no final result for {id} in Hello");
}

static OS_CALLS: AtomicU32 = AtomicU32::new(0);

#[tokio::test(flavor = "multi_thread")]
async fn restart_answers_executing_and_the_final_result_waits_until_acked() {
    let s = start_agent_with(
        |op| {
            assert_eq!(op, Op::Restart);
            OS_CALLS.fetch_add(1, Ordering::SeqCst);
            Ok(())
        },
        300,
    )
    .await;
    let ep = dial::bind(&s.controller, None).await.unwrap();
    let id = CommandId::new();
    let first = ask(&s, &s.target, &ep, Op::Restart, id, &[]).await;
    assert_eq!(first.result.state, OpState::Executing);
    // A copy of the command returns the stored state and never calls the OS again.
    ask(&s, &s.target, &ep, Op::Restart, id, &[]).await;

    // The OS accepted but the agent still runs after the window: `not_executed`.
    let r = wait_unacked(&s, &s.target, &ep, id).await;
    assert!(
        matches!(&r.state, OpState::Failed { reason } if reason.starts_with("not_executed")),
        "{r:?}"
    );
    // This connection's Hello was sent before the ack; the next one is empty.
    ask(&s, &s.target, &ep, Op::Uptime, CommandId::new(), &[id]).await;
    let after = ask(&s, &s.target, &ep, Op::Uptime, CommandId::new(), &[]).await;
    assert!(after.unacked.is_empty(), "{:?}", after.unacked);
    // `Hello` takes its `seq` from the agent counter, so a later connection has a higher one.
    assert!(after.seq > first.seq, "{} > {}", after.seq, first.seq);
    assert_eq!(after.agent_version, devicemesh_agent::AGENT_VERSION);
    // Every Hello of this agent carries its display report; remote desktop is off here.
    let display = after
        .display
        .expect("the agent reports its display in Hello");
    assert!(!display.remote_desktop);
    assert!(display.sessions.is_empty());
    assert_eq!(OS_CALLS.load(Ordering::SeqCst), 1);

    let journal = std::fs::read_to_string(s.paths.ops()).unwrap();
    let recs: Vec<&str> = journal
        .lines()
        .filter(|l| l.contains(&id.to_string()))
        .collect();
    let order = ["\"accepted\"", "\"executing\"", "\"done\"", "\"acked\""];
    assert_eq!(recs.len(), order.len(), "{journal}");
    for (rec, want) in recs.iter().zip(order) {
        assert!(rec.contains(want), "{rec} should be {want}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_os_refusal_is_the_final_result() {
    let s = start_agent_with(|_| Err("polkit: not authorized".into()), 60_000).await;
    let ep = dial::bind(&s.controller, None).await.unwrap();
    let id = CommandId::new();
    let first = ask(&s, &s.target, &ep, Op::Shutdown, id, &[]).await;
    assert_eq!(first.result.state, OpState::Executing);
    let r = wait_unacked(&s, &s.target, &ep, id).await;
    assert_eq!(
        r.state,
        OpState::Failed {
            reason: "polkit: not authorized".into()
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_restart_during_a_restart_is_interrupted_not_completed() {
    let s = start_agent_with(|_| Ok(()), 600_000).await;
    let ep = dial::bind(&s.controller, None).await.unwrap();
    let id = CommandId::new();
    let first = ask(&s, &s.target, &ep, Op::Restart, id, &[]).await;
    assert_eq!(first.result.state, OpState::Executing);

    // A new agent process on the same files, in the same boot.
    let target = run_agent(&s.paths, |_| Err("test: no OS call".into()), 60_000).await;
    // A new controller endpoint: the old agent process still runs under the same key in this test.
    let ep = dial::bind(&s.controller, None).await.unwrap();
    let r = wait_unacked(&s, &target, &ep, id).await;
    assert_eq!(r.state, OpState::Interrupted);
    let events: Vec<String> = devicemesh_agent::pending(&s.paths)
        .unwrap()
        .into_iter()
        .map(|i| i.event_type)
        .collect();
    // The first process did not stop cleanly, so the result goes out in `RECOVERED`.
    assert_eq!(events[..2], ["BOOT", "RECOVERED"], "{events:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn command_runs_once_and_is_journaled_before_it_runs() {
    let s = start_agent().await;
    let ep = dial::bind(&s.controller, None).await.unwrap();
    let id = CommandId::new();
    let confirmed = update::inbox(&s.paths.dir).join(update::CONFIRMED);
    assert!(!confirmed.exists());
    let first = dial::run(
        &ep,
        &s.controller,
        s.owner_id,
        &s.target,
        Op::Uptime,
        id,
        &[],
        now_ms,
    )
    .await
    .unwrap()
    .result;
    assert!(
        matches!(first.state, OpState::Completed { output: Some(_) }),
        "{first:?}"
    );
    assert_eq!(first.device_id, s.target.device_id);
    // A controller command reached this agent: an update helper keeps it (ADR 0024).
    let named = std::fs::read_to_string(&confirmed).unwrap();
    assert_eq!(named.trim(), devicemesh_agent::AGENT_VERSION);

    // The same command ID on a new connection returns the stored result, it does not run again.
    let again = dial::run(
        &ep,
        &s.controller,
        s.owner_id,
        &s.target,
        Op::Uptime,
        id,
        &[],
        now_ms,
    )
    .await
    .unwrap()
    .result;
    assert_eq!(again.state, first.state);
    assert!(again.seq > first.seq);

    let journal = std::fs::read_to_string(s.paths.ops()).unwrap();
    let recs: Vec<&str> = journal
        .lines()
        .filter(|l| l.contains(&id.to_string()))
        .collect();
    assert_eq!(recs.len(), 2, "one accepted and one done record: {journal}");
    assert!(recs[0].contains("\"accepted\"") && recs[1].contains("\"done\""));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_cut_by_an_agent_crash_is_uncertain_and_never_runs_again() {
    let s = start_agent().await;
    let ep = dial::bind(&s.controller, None).await.unwrap();
    let id = CommandId::new();
    ask(&s, &s.target, &ep, Op::Uptime, id, &[]).await;

    // The process died after the `accepted` record and before `done` (ADR 0006): drop that line.
    let ops = std::fs::read_to_string(s.paths.ops()).unwrap();
    let id_text = id.to_string();
    let kept: String = ops
        .split_inclusive('\n')
        .filter(|l| !(l.contains(&id_text) && l.contains("\"done\"")))
        .collect();
    assert_eq!(
        ops.len() - kept.len(),
        ops.lines().last().unwrap().len() + 1
    );
    std::fs::write(s.paths.ops(), &kept).unwrap();

    // A new agent process on the same files. The same command ID again: no second run.
    let target = run_agent(&s.paths, |_| Err("test: no OS call".into()), 60_000).await;
    let ep = dial::bind(&s.controller, None).await.unwrap();
    for _ in 0..2 {
        let again = ask(&s, &target, &ep, Op::Uptime, id, &[]).await;
        assert_eq!(again.result.state, OpState::Uncertain);
        assert_eq!(again.result.command_id, id);
    }
    let ops = std::fs::read_to_string(s.paths.ops()).unwrap();
    let records: Vec<&str> = ops.lines().filter(|l| l.contains(&id_text)).collect();
    assert_eq!(records.len(), 1, "only the first `accepted`: {ops}");
    assert!(records[0].contains("\"accepted\""));
}

/// Connect, read the `Hello`, send the envelope that `make` builds from its session nonce, and
/// read the result.
async fn raw_command(
    ep: &iroh::Endpoint,
    target: &Target,
    make: impl FnOnce(&str) -> Envelope,
) -> OpResult {
    let id = iroh::PublicKey::from_bytes(target.key.as_bytes()).unwrap();
    let addr = iroh::EndpointAddr::new(id).with_ip_addr(target.addrs[0]);
    let conn = ep.connect(addr, ALPN).await.unwrap();
    let mut uni = conn.accept_uni().await.unwrap();
    let bytes = uni.read_to_end(MAX_ENVELOPE_BYTES).await.unwrap();
    let hello: Hello = Envelope::from_bytes(&bytes)
        .unwrap()
        .open(Kind::Hello, &target.key)
        .unwrap();
    let env = make(&hello.session_nonce);
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    send.write_all(&env.to_bytes()).await.unwrap();
    send.finish().unwrap();
    let bytes = recv.read_to_end(MAX_ENVELOPE_BYTES).await.unwrap();
    conn.close(0u32.into(), b"done");
    Envelope::from_bytes(&bytes)
        .unwrap()
        .open(Kind::Result, &target.key)
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_damaged_command_journal_is_set_aside_and_old_commands_still_never_run_again() {
    let s = start_agent().await;
    let ep = dial::bind(&s.controller, None).await.unwrap();
    // An earlier command, then one sent by hand so its signed bytes can be sent again later.
    let earlier = CommandId::new();
    ask(&s, &s.target, &ep, Op::Uptime, earlier, &[]).await;
    let id = CommandId::new();
    let mut copied = None;
    let first = raw_command(&ep, &s.target, |nonce| {
        let issued_at = now_ms();
        let cmd = Command {
            command_id: id,
            owner_id: s.owner_id,
            target: s.target.device_id,
            op: Op::Uptime,
            issued_at,
            expires_at: issued_at + MAX_COMMAND_TTL_MS,
            session_nonce: nonce.into(),
            values: Vec::new(),
        };
        let env = Envelope::seal(Kind::Command, &cmd, &s.controller).unwrap();
        copied = Some(env.clone());
        env
    })
    .await;
    assert!(
        matches!(first.state, OpState::Completed { .. }),
        "{first:?}"
    );
    let copied = copied.unwrap();

    // A line before the command's records is damaged (a disk error, not a cut write).
    let ops = std::fs::read_to_string(s.paths.ops()).unwrap();
    let id_text = id.to_string();
    let bad = ops.lines().position(|l| l.contains(&id_text)).unwrap();
    assert!(bad > 0, "a line before the command: {ops}");
    let mut lines: Vec<String> = ops.lines().map(str::to_owned).collect();
    lines[bad - 1].replace_range(..8, "00000000");
    let damaged = lines.join("\n") + "\n";
    std::fs::write(s.paths.ops(), &damaged).unwrap();

    // A new agent process on the same files starts: the file goes aside, the good lines stay.
    let target = run_agent(&s.paths, |_| Err("test: no OS call".into()), 60_000).await;
    let aside = devicemesh_store::set_aside_files(&s.paths.ops()).unwrap();
    assert_eq!(aside.len(), 1);
    assert_eq!(std::fs::read_to_string(&aside[0]).unwrap(), damaged);
    let kept = std::fs::read_to_string(s.paths.ops()).unwrap();
    assert!(!kept.contains(&lines[bad - 1]));
    let device = s.target.key;
    let notes: Vec<Vec<String>> = pending(&s.paths)
        .unwrap()
        .iter()
        .filter_map(
            |i| match i.envelope.open::<Event>(Kind::Event, &device).unwrap().data {
                EventData::Recovered {
                    reason, journals, ..
                } if reason == RECOVERED_JOURNAL_DAMAGED => Some(journals),
                _ => None,
            },
        )
        .collect();
    assert_eq!(notes, [vec![JOURNAL_OPS.to_owned()]]);

    // The copied command on a new connection: its session nonce is gone, so it is refused.
    let ep = dial::bind(&s.controller, None).await.unwrap();
    let replayed = raw_command(&ep, &target, |_| copied.clone()).await;
    assert_eq!(
        replayed.state,
        OpState::Rejected {
            reason: Reject::BadNonce
        }
    );
    // The same command ID newly signed for this connection: its kept records answer, no second run.
    let again = ask(&s, &target, &ep, Op::Uptime, id, &[]).await.result;
    assert_eq!(again.state, first.state);
    let ops = std::fs::read_to_string(s.paths.ops()).unwrap();
    let accepted = ops
        .lines()
        .filter(|l| l.contains(&id_text) && l.contains("\"accepted\""))
        .count();
    assert_eq!(accepted, 1, "never accepted again: {ops}");
}

/// A 1 MiB tmpfs at a new directory, unmounted on drop (Linux, root).
#[cfg(target_os = "linux")]
struct Tmpfs(std::path::PathBuf);

#[cfg(target_os = "linux")]
impl Tmpfs {
    fn new() -> Self {
        let dir = temp_dir("conn");
        std::fs::create_dir_all(&dir).unwrap();
        let ok = std::process::Command::new("mount")
            .args(["-t", "tmpfs", "-o", "size=1m", "tmpfs"])
            .arg(&dir)
            .status()
            .unwrap()
            .success();
        assert!(ok, "mount needs root");
        Self(dir)
    }

    /// Fill every free block. Removing the returned file frees them again.
    fn fill(&self) -> std::path::PathBuf {
        use std::io::Write;
        let p = self.0.join("filler");
        let mut f = std::fs::File::create(&p).unwrap();
        while f.write_all(&[0u8; 4096]).is_ok() {}
        p
    }
}

#[cfg(target_os = "linux")]
impl Drop for Tmpfs {
    fn drop(&mut self) {
        // Lazy: the agent tasks of the test may still hold files open.
        let _ = std::process::Command::new("umount")
            .arg("-l")
            .arg(&self.0)
            .status();
    }
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs root: mounts a tmpfs"]
async fn a_full_disk_gives_no_result_and_the_agent_answers_again_when_space_returns() {
    let disk = Tmpfs::new();
    let (controller, owner_id, paths) = paired_in(disk.0.clone());
    let (target, _agent) = run_agent_ep(&paths, |_| Err("test: no OS call".into()), 60_000).await;
    let s = Setup {
        controller,
        owner_id,
        target: clone_target(&target),
        paths,
        agent: None,
    };
    let ep = dial::bind(&s.controller, None).await.unwrap();
    let ok = |a: &dial::Answer| matches!(a.result.state, OpState::Completed { output: Some(_) });
    assert!(ok(&ask(
        &s,
        &target,
        &ep,
        Op::Uptime,
        CommandId::new(),
        &[]
    )
    .await));

    let filler = disk.fill();
    let id = CommandId::new();
    let full = dial::run(
        &ep,
        &s.controller,
        s.owner_id,
        &target,
        Op::Uptime,
        id,
        &[],
        now_ms,
    )
    .await;
    assert!(
        full.is_err(),
        "no result without a journal or state write: {full:?}"
    );

    // Space returns: the same process answers, and a new process opens every file.
    std::fs::remove_file(filler).unwrap();
    assert!(ok(&ask(
        &s,
        &target,
        &ep,
        Op::Uptime,
        CommandId::new(),
        &[]
    )
    .await));
    let target = run_agent(&s.paths, |_| Err("test: no OS call".into()), 60_000).await;
    let ep = dial::bind(&s.controller, None).await.unwrap();
    assert!(ok(&ask(
        &s,
        &target,
        &ep,
        Op::Uptime,
        CommandId::new(),
        &[]
    )
    .await));
    let again = ask(&s, &target, &ep, Op::Uptime, id, &[]).await;
    assert!(
        matches!(
            again.result.state,
            OpState::Uncertain | OpState::Completed { .. }
        ),
        "a command cut by the full disk is uncertain, or it never reached the journal: {again:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn status_and_net_diag_answer() {
    let s = start_agent().await;
    let ep = dial::bind(&s.controller, None).await.unwrap();
    for op in [Op::Status, Op::NetDiag] {
        let r = dial::run(
            &ep,
            &s.controller,
            s.owner_id,
            &s.target,
            op,
            CommandId::new(),
            &[],
            now_ms,
        )
        .await
        .unwrap()
        .result;
        assert!(
            matches!(r.state, OpState::Completed { .. }),
            "{op:?}: {r:?}"
        );
        if op == Op::Status {
            let OpState::Completed { output: Some(out) } = &r.state else {
                panic!("{r:?}");
            };
            // Remote desktop is off in this agent, so no helper reports sessions.
            assert!(out.contains("\nDisplay: "), "{out}");
            assert!(out.ends_with("\nRemote desktop: off"), "{out}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn another_key_cannot_get_a_result() {
    let s = start_agent().await;
    let stranger = generate_signing_key().unwrap();
    let ep = dial::bind(&stranger, None).await.unwrap();
    let r = dial::run(
        &ep,
        &stranger,
        s.owner_id,
        &s.target,
        Op::Uptime,
        CommandId::new(),
        &[],
        now_ms,
    )
    .await;
    assert!(r.is_err(), "{r:?}");
    let confirmed = update::inbox(&s.paths.dir).join(update::CONFIRMED);
    assert!(!confirmed.exists(), "a stranger must not confirm an update");
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_clock_five_minutes_off_rejects_the_command() {
    let s = start_agent().await;
    let ep = dial::bind(&s.controller, None).await.unwrap();
    // The agent clock 5 minutes ahead finds the command expired; 5 minutes behind, from the future.
    for (bot_clock, reason) in [
        (now_ms() - 300_000, Reject::Expired),
        (now_ms() + 300_000, Reject::ClockSkew),
    ] {
        let r = dial::run(
            &ep,
            &s.controller,
            s.owner_id,
            &s.target,
            Op::Uptime,
            CommandId::new(),
            &[],
            || bot_clock,
        )
        .await
        .unwrap()
        .result;
        assert_eq!(r.state, OpState::Rejected { reason });
    }
    // A command signed by the controller reached this agent, even though the clock refused it:
    // the update helper keeps this version. A rollback would restart an older agent on a journal
    // that holds this version's refused commands, which an older agent may not be able to read.
    let confirmed = s.paths.dir.join("update").join("confirmed");
    assert_eq!(
        std::fs::read_to_string(&confirmed).unwrap().trim(),
        devicemesh_agent::AGENT_VERSION
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_device_key_is_unreachable() {
    let s = start_agent().await;
    let ep = dial::bind(&s.controller, None).await.unwrap();
    let wrong = Target {
        key: generate_signing_key().unwrap().verifying_key(),
        ..s.target
    };
    let r = dial::run(
        &ep,
        &s.controller,
        s.owner_id,
        &wrong,
        Op::Uptime,
        CommandId::new(),
        &[],
        now_ms,
    )
    .await;
    assert!(r.is_err(), "{r:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn connections_past_the_limit_are_refused() {
    // The agent has one address, so all connections come from 127.0.0.1 and the per-source limit
    // is the one that refuses.
    let s = start_loopback_agent().await;
    let ep = dial::bind(&s.controller, None).await.unwrap();
    let id = iroh::PublicKey::from_bytes(s.target.key.as_bytes()).unwrap();
    let addr = iroh::EndpointAddr::new(id).with_ip_addr(s.target.addrs[0]);
    let mut held = Vec::new();
    for _ in 0..devicemesh_agent::slots::MAX_PER_SOURCE {
        let conn = ep.connect(addr.clone(), ALPN).await.unwrap();
        // The agent sends its hello when its side of the handshake is done. A connection closed
        // before that, with a lost handshake packet, holds its slot until the 30 s idle timeout.
        let mut hello = conn.accept_uni().await.unwrap();
        hello.read_to_end(MAX_ENVELOPE_BYTES).await.unwrap();
        held.push(conn);
    }
    let r = dial::run(
        &ep,
        &s.controller,
        s.owner_id,
        &s.target,
        Op::Uptime,
        CommandId::new(),
        &[],
        now_ms,
    )
    .await;
    assert!(
        matches!(&r, Err(dial::DialError::Unreachable(e)) if e.starts_with("connect")),
        "{r:?}"
    );

    // A closed connection frees its slot. The close is one UDP datagram. When it is lost, the
    // agent learns of the close only from the answer to its next keep-alive, which iroh sends
    // every 5 s; if that is lost too, from the one after it.
    held.pop().unwrap().close(0u32.into(), b"done");
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let r = dial::run(
            &ep,
            &s.controller,
            s.owner_id,
            &s.target,
            Op::Uptime,
            CommandId::new(),
            &[],
            now_ms,
        )
        .await;
        if r.is_ok() {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "{r:?}");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

#[test]
fn addresses_are_tried_vpn_first_and_need_a_port() {
    let a = Addresses {
        public_ipv4: Some("203.0.113.7".parse().unwrap()),
        public_ipv6: None,
        local: vec![
            "192.168.1.5".parse().unwrap(),
            "100.64.0.2".parse().unwrap(),
        ],
        vpn: vec!["100.64.0.2".parse().unwrap()],
        port: Some(47100),
        discovered_at: 0,
    };
    let got: Vec<String> = dial::socket_addrs(&a)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        got,
        ["100.64.0.2:47100", "192.168.1.5:47100", "203.0.113.7:47100"]
    );
    assert!(dial::socket_addrs(&Addresses { port: None, ..a }).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_ops_journal_rotates_and_keeps_what_the_agent_needs() {
    let s = start_agent_with(|_| Err("polkit: not authorized".into()), 60_000).await;
    let ep = dial::bind(&s.controller, None).await.unwrap();
    let recent = CommandId::new();
    let first = ask(&s, &s.target, &ep, Op::Uptime, recent, &[])
        .await
        .result;
    let power = CommandId::new();
    ask(&s, &s.target, &ep, Op::Shutdown, power, &[]).await;
    wait_unacked(&s, &s.target, &ep, power).await;

    // Fill the journal past 1 MiB with results 8 days old.
    let old = CommandId::new();
    let (mut j, _) = devicemesh_store::Journal::open::<serde_json::Value>(&s.paths.ops()).unwrap();
    let result = OpResult {
        command_id: old,
        device_id: s.target.device_id,
        op: Op::Uptime,
        seq: 1,
        state: OpState::Completed {
            output: Some("x".repeat(1000)),
        },
        at: now_ms() - 8 * 24 * 60 * 60 * 1000,
        run_id: None,
        output_cut: None,
    };
    while !j.is_full().unwrap() {
        j.append(&serde_json::json!({ "rec": "done", "result": result }))
            .unwrap();
    }
    // The next command rotates.
    ask(&s, &s.target, &ep, Op::Uptime, CommandId::new(), &[]).await;
    let ops = std::fs::read_to_string(s.paths.ops()).unwrap();
    assert!(ops.len() < 10_000, "{}", ops.len());
    assert!(!ops.contains(&old.to_string()));
    let rotated = s.paths.ops().with_extension("jsonl.1");
    assert!(
        std::fs::read_to_string(rotated)
            .unwrap()
            .contains(&old.to_string())
    );

    // A new agent process reads only the new file and still knows both commands.
    let target = run_agent(&s.paths, |_| Err("test: no OS call".into()), 60_000).await;
    let ep = dial::bind(&s.controller, None).await.unwrap();
    let again = ask(&s, &target, &ep, Op::Uptime, recent, &[]).await;
    assert_eq!(again.result.state, first.state);
    assert!(
        again.unacked.iter().any(|r| r.command_id == power),
        "{:?}",
        again.unacked
    );
}

/// A device that sends `Hello`, reads the command, then stops without a result, as a killed agent.
async fn agent_that_stops_after_the_command() -> (Setup, tokio::task::JoinHandle<()>) {
    let device = generate_signing_key().unwrap();
    let device_id = DeviceId::new();
    let endpoint = agent_bind(&device, 0, None).await.unwrap();
    let port = endpoint
        .bound_sockets()
        .into_iter()
        .find(SocketAddr::is_ipv4)
        .unwrap()
        .port();
    let hello = Hello {
        device_id,
        seq: 1,
        boot_id: "b".into(),
        agent_version: "0.1.0".into(),
        session_nonce: "nonce".into(),
        unacked: Vec::new(),
        // An agent before the display report.
        display: None,
        relay_url: None,
        nics: Vec::new(),
    };
    let hello = Envelope::seal(Kind::Hello, &hello, &device).unwrap();
    let task = tokio::spawn(async move {
        let conn = endpoint.accept().await.unwrap().await.unwrap();
        let mut uni = conn.open_uni().await.unwrap();
        uni.write_all(&hello.to_bytes()).await.unwrap();
        uni.finish().unwrap();
        let (_send, mut recv) = conn.accept_bi().await.unwrap();
        recv.read_to_end(MAX_ENVELOPE_BYTES).await.unwrap();
        conn.close(1u32.into(), b"killed");
        endpoint.close().await;
    });
    let setup = Setup {
        controller: generate_signing_key().unwrap(),
        owner_id: OwnerId::new(),
        target: Target {
            device_id,
            key: device.verifying_key(),
            addrs: vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port))],
            relay: None,
        },
        paths: Paths::new(temp_dir("conn")),
        agent: None,
    };
    (setup, task)
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_stopped_after_the_command_gives_no_result_not_unreachable() {
    let (s, agent) = agent_that_stops_after_the_command().await;
    let ep = dial::bind(&s.controller, None).await.unwrap();
    let r = dial::run(
        &ep,
        &s.controller,
        s.owner_id,
        &s.target,
        Op::Status,
        CommandId::new(),
        &[],
        now_ms,
    )
    .await;
    assert!(matches!(r, Err(dial::DialError::NoResult(_))), "{r:?}");
    agent.await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn udp_blocked_gives_unreachable_without_a_busy_loop_and_the_bot_still_dials() {
    // A UDP socket that drops every datagram: the dialer sees what a firewall that blocks UDP gives.
    let hole = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let hole_addr = hole.local_addr().unwrap();
    hole.set_read_timeout(Some(std::time::Duration::from_millis(200)))
        .unwrap();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let counter = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            let (mut n, mut buf) = (0u32, [0u8; 2048]);
            while !stop.load(Ordering::Relaxed) {
                if hole.recv_from(&mut buf).is_ok() {
                    n += 1;
                }
            }
            n
        })
    };
    let s = start_agent().await;
    let ep = dial::bind(&s.controller, None).await.unwrap();
    let blocked = Target {
        device_id: s.target.device_id,
        key: s.target.key,
        addrs: vec![hole_addr],
        relay: None,
    };
    let started = std::time::Instant::now();
    let r = dial::run(
        &ep,
        &s.controller,
        s.owner_id,
        &blocked,
        Op::Uptime,
        CommandId::new(),
        &[],
        now_ms,
    )
    .await;
    let took = started.elapsed();
    stop.store(true, Ordering::Relaxed);
    let packets = counter.join().unwrap();
    eprintln!("blocked dial: {r:?} after {took:?}, {packets} datagrams");
    assert!(matches!(r, Err(dial::DialError::Unreachable(_))), "{r:?}");
    assert!(
        took <= dial::TIMEOUT + std::time::Duration::from_secs(2),
        "{took:?}"
    );
    assert!(packets < 100, "{packets} datagrams in {took:?}");
    // The same endpoint still reaches a device that answers.
    let ok = dial::run(
        &ep,
        &s.controller,
        s.owner_id,
        &s.target,
        Op::Uptime,
        CommandId::new(),
        &[],
        now_ms,
    )
    .await;
    assert!(ok.is_ok(), "{ok:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_answer_names_the_direct_address_that_carried_the_command() {
    let s = start_agent().await;
    let ep = dial::bind(&s.controller, None).await.unwrap();
    let a = ask(&s, &s.target, &ep, Op::Uptime, CommandId::new(), &[]).await;
    // iroh may carry the command over any local interface of the agent socket: a CI runner
    // with a Docker bridge answers on 172.17.0.1 too. The socket is the same, so is the port.
    let dial::Path::Direct(addr) = a.path else {
        panic!("not direct: {:?}", a.path)
    };
    assert_eq!(addr.port(), s.target.addrs[0].port());
    assert!(a.rtt_ms < 5_000);
}

/// Recovery after the device address changed (docs/NETWORKING.md): the bot keeps its endpoint.
/// A dial to the old address is `unreachable`; once the new address is known, the same
/// endpoint reaches the device at once.
#[tokio::test(flavor = "multi_thread")]
async fn after_the_device_moves_the_same_bot_endpoint_reaches_the_new_address() {
    let s = start_agent().await;
    let ep = dial::bind(&s.controller, None).await.unwrap();
    ask(&s, &s.target, &ep, Op::Uptime, CommandId::new(), &[]).await;

    // The agent stops and comes back on another port, as after a network change that moved
    // its address. The bot still has the old address until the next IP_CHANGED event.
    s.agent.as_ref().unwrap().close().await;
    let (moved, _agent) = run_agent_ep(&s.paths, |_| Err("test: no OS call".into()), 60_000).await;
    assert_ne!(moved.addrs, s.target.addrs);
    let stale = dial::run(
        &ep,
        &s.controller,
        s.owner_id,
        &s.target,
        Op::Uptime,
        CommandId::new(),
        &[],
        now_ms,
    )
    .await;
    assert!(
        matches!(stale, Err(dial::DialError::Unreachable(_))),
        "{stale:?}"
    );

    let started = std::time::Instant::now();
    let a = ask(&s, &moved, &ep, Op::Uptime, CommandId::new(), &[]).await;
    // The agent listens on every interface. iroh may pick another local address of the host
    // (on the macOS runner its LAN address), so the port shows that it is the moved agent.
    let dial::Path::Direct(addr) = a.path else {
        panic!("not a direct path: {:?}", a.path);
    };
    assert_eq!(addr.port(), moved.addrs[0].port());
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

/// The agent follows a host address change without a restart, and the same bot endpoint
/// reaches it on the new address only. Changes a host address, so it needs root and `ip`:
/// `sudo -E cargo test -p devicemesh-bot --test connection -- --ignored address_change`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs root and the ip tool: adds and removes host addresses"]
async fn address_change_on_the_host_the_agent_and_the_bot_follow_it() {
    let ip = |args: &[&str]| {
        let out = std::process::Command::new("ip")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "ip {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    // The interface of the default route: iroh leaves loopback interfaces out of its addresses.
    let route = ip(&["-o", "route", "show", "default"]);
    let words: Vec<&str> = route.split_whitespace().collect();
    let dev = words[words.iter().position(|w| *w == "dev").unwrap() + 1].to_owned();
    let dev = dev.as_str();
    let (old, new) = ("10.99.0.2", "10.99.0.3");
    ip(&["addr", "add", &format!("{old}/32"), "dev", dev]);
    let s = start_agent().await;
    let agent = s.agent.clone().unwrap();
    let port = s.target.addrs[0].port();
    let at = |a: &str| Target {
        addrs: vec![SocketAddr::new(a.parse().unwrap(), port)],
        relay: None,
        ..s.target
    };
    let has = |a: &str| {
        let want = SocketAddr::new(a.parse().unwrap(), port);
        agent.addr().ip_addrs().any(|x| *x == want)
    };
    let ep = dial::bind(&s.controller, None).await.unwrap();
    let a = ask(&s, &at(old), &ep, Op::Uptime, CommandId::new(), &[]).await;
    assert_eq!(a.path, dial::Path::Direct(at(old).addrs[0]));

    // The network changes: the old address goes, a new one comes.
    ip(&["addr", "del", &format!("{old}/32"), "dev", dev]);
    ip(&["addr", "add", &format!("{new}/32"), "dev", dev]);
    let mut seen = false;
    for _ in 0..100 {
        if has(new) && !has(old) {
            seen = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let dial_at = |ep: &iroh::Endpoint, a: &str| {
        let (ep, target) = (ep.clone(), at(a));
        let (controller, owner_id) = (s.controller.clone(), s.owner_id);
        async move {
            let r = dial::run(
                &ep,
                &controller,
                owner_id,
                &target,
                Op::Uptime,
                CommandId::new(),
                &[],
                now_ms,
            )
            .await;
            r.map(|a| a.path)
        }
    };
    // The bot that talked to the device before: iroh learned the device's other addresses
    // during that connection, so even the stale address in the registry still reaches it.
    let stale_known = dial_at(&ep, old).await;
    let new_known = dial_at(&ep, new).await;
    // A new bot endpoint, as after a bot restart: only the given address can work.
    let fresh = dial::bind(&s.controller, None).await.unwrap();
    let started = std::time::Instant::now();
    let new_fresh = dial_at(&fresh, new).await;
    let took = started.elapsed();
    let fresh = dial::bind(&s.controller, None).await.unwrap();
    let stale_fresh = dial_at(&fresh, old).await;
    ip(&["addr", "del", &format!("{new}/32"), "dev", dev]);
    assert!(
        seen,
        "the agent endpoint did not report the address change in 10 s"
    );
    let old_addr = dial::Path::Direct(at(old).addrs[0]);
    assert!(
        matches!(&stale_known, Ok(p) if *p != old_addr),
        "{stale_known:?}"
    );
    assert!(
        matches!(&new_known, Ok(p) if *p != old_addr),
        "{new_known:?}"
    );
    assert_eq!(new_fresh, Ok(dial::Path::Direct(at(new).addrs[0])));
    assert!(took < std::time::Duration::from_secs(5), "{took:?}");
    assert!(
        matches!(stale_fresh, Err(dial::DialError::Unreachable(_))),
        "{stale_fresh:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn rotate_key_answers_with_a_proof_mails_it_and_the_agent_moves_to_the_new_key() {
    let (controller, owner_id, paths) = paired();
    let (secret, config) = load(&paths).unwrap();
    let agent = Arc::new(Agent::open(&paths, &secret, &config).unwrap());
    let old = agent.key().unwrap().verifying_key();
    let endpoint = agent_bind(&agent.key().unwrap(), 0, None).await.unwrap();
    let port = endpoint
        .bound_sockets()
        .into_iter()
        .find(SocketAddr::is_ipv4)
        .unwrap()
        .port();
    tokio::spawn(serve_keys(
        agent.clone(),
        endpoint,
        |_| {},
        Default::default(),
    ));
    let mut target = Target {
        device_id: secret.device_id,
        key: old,
        addrs: vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port))],
        relay: None,
    };
    let ep = dial::bind(&controller, None).await.unwrap();
    let id = CommandId::new();
    let answer = dial::run(
        &ep,
        &controller,
        owner_id,
        &target,
        Op::RotateKey,
        id,
        &[],
        now_ms,
    )
    .await
    .unwrap();
    // The dial checked that the old key signed the result.
    let OpState::KeyRotated { rotation } = answer.result.state else {
        panic!("{:?}", answer.result)
    };
    let new = rotation.verify(secret.device_id, &old).unwrap();
    assert_eq!(rotation.command_id, id);

    // The new key is on disk, without the rotation mark, and the old key signs the mailed copy.
    assert_eq!(
        load(&paths)
            .unwrap()
            .0
            .signing_key()
            .unwrap()
            .verifying_key(),
        new
    );
    assert!(
        !std::fs::read_to_string(paths.secret())
            .unwrap()
            .contains("rotating")
    );
    // No file in the agent folder keeps the old private key, a `.bak` copy included (audit M1).
    let old_private = secret_key_to_text(&secret.signing_key().unwrap());
    for f in std::fs::read_dir(&paths.dir).unwrap() {
        let p = f.unwrap().path();
        if p.is_file() {
            let text = String::from_utf8_lossy(&std::fs::read(&p).unwrap()).into_owned();
            assert!(
                !text.contains(&old_private),
                "{} holds the old key",
                p.display()
            );
        }
    }
    let mailed: Vec<Event> = pending(&paths)
        .unwrap()
        .iter()
        .filter(|i| i.event_type == "KEY_ROTATED")
        .map(|i| {
            i.envelope
                .open_from_device(Kind::Event, secret.device_id, &old)
                .unwrap()
        })
        .collect();
    assert_eq!(mailed.len(), 1);
    assert_eq!(mailed[0].data, EventData::KeyRotated { rotation });
    assert!(mailed[0].seq < answer.result.seq);

    // The endpoint is bound again with the new key on the same port; the old key is gone.
    target.key = new;
    let mut done = None;
    for _ in 0..10 {
        let r = dial::run(
            &ep,
            &controller,
            owner_id,
            &target,
            Op::Uptime,
            CommandId::new(),
            &[],
            now_ms,
        )
        .await;
        if let Ok(a) = r {
            done = Some(a);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    let done = done.expect("the agent answers with the new key");
    assert!(
        matches!(done.result.state, OpState::Completed { .. }),
        "{:?}",
        done.result
    );
    target.key = old;
    assert!(
        dial::run(
            &ep,
            &controller,
            owner_id,
            &target,
            Op::Uptime,
            CommandId::new(),
            &[],
            now_ms
        )
        .await
        .is_err()
    );
    // A restart of the agent keeps the new key and mails nothing again.
    drop(agent);
    let (secret, config) = load(&paths).unwrap();
    let again = Agent::open(&paths, &secret, &config).unwrap();
    assert_eq!(again.key().unwrap().verifying_key(), new);
    let count = pending(&paths)
        .unwrap()
        .iter()
        .filter(|i| i.event_type == "KEY_ROTATED")
        .count();
    assert_eq!(count, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn controller_key_change_is_stored_by_the_agent_and_only_the_new_key_connects_after_it() {
    let (old, owner_id, paths) = paired();
    let (secret, config) = load(&paths).unwrap();
    let agent = Arc::new(Agent::open(&paths, &secret, &config).unwrap());
    let endpoint = agent_bind(&agent.key().unwrap(), 0, None).await.unwrap();
    let port = endpoint
        .bound_sockets()
        .into_iter()
        .find(SocketAddr::is_ipv4)
        .unwrap()
        .port();
    tokio::spawn(serve(agent.clone(), endpoint));
    let target = Target {
        device_id: secret.device_id,
        key: agent.key().unwrap().verifying_key(),
        addrs: vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port))],
        relay: None,
    };
    let new = generate_signing_key().unwrap();
    let (old_ep, new_ep) = (
        dial::bind(&old, None).await.unwrap(),
        dial::bind(&new, None).await.unwrap(),
    );
    // Before the change only the old key connects.
    let uptime = |ep: iroh::Endpoint, key: SigningKey| {
        let target = clone_target(&target);
        async move {
            dial::run(
                &ep,
                &key,
                owner_id,
                &target,
                Op::Uptime,
                CommandId::new(),
                &[],
                now_ms,
            )
            .await
        }
    };
    assert!(uptime(new_ep.clone(), new.clone()).await.is_err());
    // A key the device does not pin cannot send a change.
    let stranger = generate_signing_key().unwrap();
    assert!(
        dial::switch_controller(&new_ep, &new, &target, &stranger, now_ms)
            .await
            .is_err()
    );
    dial::switch_controller(&old_ep, &old, &target, &new, now_ms)
        .await
        .unwrap();
    assert_eq!(agent.controller().unwrap(), new.verifying_key());
    let text = std::fs::read_to_string(paths.config()).unwrap();
    assert!(text.contains(&key_to_text(&new.verifying_key())));
    assert!(!text.contains(&key_to_text(&old.verifying_key())));
    assert_eq!(
        load(&paths).unwrap().1.controller_key,
        key_to_text(&new.verifying_key())
    );

    let done = uptime(new_ep.clone(), new.clone()).await.unwrap();
    assert!(matches!(done.result.state, OpState::Completed { .. }));
    assert!(uptime(old_ep.clone(), old.clone()).await.is_err());
    // A repeat with the old key is refused: the device no longer accepts it.
    assert!(
        dial::switch_controller(&old_ep, &old, &target, &new, now_ms)
            .await
            .is_err()
    );
    // A new agent process reads the new key from config.toml.
    let (secret, config) = load(&paths).unwrap();
    let again = Agent::open(&paths, &secret, &config).unwrap();
    assert_eq!(again.controller().unwrap(), new.verifying_key());
}

fn clone_target(t: &Target) -> Target {
    Target {
        device_id: t.device_id,
        key: t.key,
        addrs: t.addrs.clone(),
        relay: t.relay.clone(),
    }
}

/// ADR 0032: `set_relay` writes the relay, the agent binds again on the same port, and the next
/// `Hello` names the relay. The same relay again changes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn set_relay_writes_the_relay_and_the_next_hello_names_it() {
    let (controller, owner_id, paths) = paired();
    let (secret, config) = load(&paths).unwrap();
    let agent = Arc::new(Agent::open(&paths, &secret, &config).unwrap());
    let endpoint = agent_bind(&agent.key().unwrap(), 0, None).await.unwrap();
    let port = endpoint
        .bound_sockets()
        .into_iter()
        .find(SocketAddr::is_ipv4)
        .unwrap()
        .port();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(serve_keys(
        agent.clone(),
        endpoint,
        move |e: &iroh::Endpoint| {
            let _ = tx.send(e.bound_sockets());
        },
        Default::default(),
    ));
    let target = Target {
        device_id: secret.device_id,
        key: agent.key().unwrap().verifying_key(),
        addrs: vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port))],
        relay: None,
    };
    let ep = dial::bind(&controller, None).await.unwrap();
    let relay = RelayText::new("https://relay.example.com/").unwrap();
    let dial_op = |op| {
        dial::run(
            &ep,
            &controller,
            owner_id,
            &target,
            op,
            CommandId::new(),
            &[],
            now_ms,
        )
    };
    let answer = dial_op(Op::SetRelay(Some(relay))).await.unwrap();
    assert_eq!(
        answer.result.state,
        OpState::Completed {
            output: Some("relay https://relay.example.com/".into())
        }
    );
    assert_eq!(answer.relay_url, None, "the Hello came before the change");
    assert_eq!(
        load(&paths).unwrap().1.relay_url.map(|u| u.to_string()),
        Some("https://relay.example.com/".into())
    );
    let sockets = tokio::time::timeout(std::time::Duration::from_secs(10), rx.recv())
        .await
        .expect("the agent did not bind again")
        .unwrap();
    assert!(sockets.iter().any(|s| s.port() == port), "{sockets:?}");
    let answer = dial_op(Op::Uptime).await.unwrap();
    assert_eq!(answer.relay_url, Some(relay));
    // The same relay again: done, and no new bind.
    dial_op(Op::SetRelay(Some(relay))).await.unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(500), rx.recv())
            .await
            .is_err()
    );
}

/// The bot's delete (`unpair`): the agent answers, journals it, closes its endpoint and ends
/// [`serve_keys`]; then its pairing files go and `devicemesh-pair` pairs it again with no reset.
#[tokio::test(flavor = "multi_thread")]
async fn unpair_answers_then_the_agent_stops_serving_and_its_pairing_can_be_deleted() {
    let (controller, owner_id, paths) = paired();
    let (secret, config) = load(&paths).unwrap();
    let agent = Arc::new(Agent::open(&paths, &secret, &config).unwrap());
    let endpoint = agent_bind(&agent.key().unwrap(), 0, None).await.unwrap();
    let port = endpoint
        .bound_sockets()
        .into_iter()
        .find(SocketAddr::is_ipv4)
        .unwrap()
        .port();
    let served = tokio::spawn(serve_keys(
        agent.clone(),
        endpoint,
        |_: &iroh::Endpoint| {},
        Default::default(),
    ));
    let target = Target {
        device_id: secret.device_id,
        key: agent.key().unwrap().verifying_key(),
        addrs: vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port))],
        relay: None,
    };
    let ep = dial::bind(&controller, None).await.unwrap();
    let id = CommandId::new();
    let answer = dial::run(
        &ep,
        &controller,
        owner_id,
        &target,
        Op::Unpair,
        id,
        &[],
        now_ms,
    )
    .await
    .unwrap();
    assert_eq!(
        (answer.result.op, answer.result.state),
        (
            Op::Unpair,
            OpState::Completed {
                output: Some("unpaired".into())
            }
        )
    );
    tokio::time::timeout(std::time::Duration::from_secs(10), served)
        .await
        .expect("the agent still serves after unpair")
        .unwrap()
        .unwrap();
    assert!(agent.unpaired());
    let journal = std::fs::read_to_string(paths.ops()).unwrap();
    assert!(journal.contains(&id.to_string()), "{journal}");
    // What the agent process does next (main.rs): delete the pairing files.
    drop(agent);
    devicemesh_agent::forget(&paths).unwrap();
    assert!(!devicemesh_agent::join::already_paired(&paths).unwrap());
    assert!(devicemesh_agent::load_if_paired(&paths).unwrap().is_none());
}

/// `file_put` to an agent with remote desktop off: the agent never reads the bytes and says why;
/// the bot reports that reason, not an unknown result.
#[tokio::test]
async fn a_file_to_a_device_without_remote_desktop_gets_its_reason() {
    use sha2::Digest;
    let s = start_agent().await;
    let ep = dial::bind(&s.controller, None).await.unwrap();
    let file = temp_dir("conn-file").join("a.bin");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    // Larger than QUIC's flow control window, so the copy must stop when the agent does not read.
    let data = vec![7u8; 4 * 1024 * 1024];
    std::fs::write(&file, &data).unwrap();
    let sha: [u8; 32] = sha2::Sha256::digest(&data).into();
    let offer = FileOffer::new(FileName::new("a.bin").unwrap(), data.len() as u64, sha).unwrap();
    let answer = dial::run_file(
        &ep,
        &s.controller,
        s.owner_id,
        &s.target,
        Op::FilePut(offer),
        CommandId::new(),
        &[],
        now_ms,
        &file,
    )
    .await
    .unwrap();
    match answer.result.state {
        OpState::Failed { reason } => assert!(reason.contains("remote desktop is off"), "{reason}"),
        other => panic!("{other:?}"),
    }
}

/// A helper that saves every file in memory and answers like the real one.
struct MemHelper {
    got: Arc<std::sync::Mutex<Vec<u8>>>,
}

impl devicemesh_agent::desktop::Helpers for MemHelper {
    fn targets(&self) -> Vec<Target2> {
        vec![Target2 {
            session: 1,
            kind: SessionKind::Console,
            user: "ann".into(),
            monitors: Vec::new(),
        }]
    }
    fn open(&self, _session: u32) -> devicemesh_agent::desktop::HelperFuture {
        Box::pin(async { None })
    }
    fn files(&self, _session: u32) -> bool {
        true
    }
    fn receive(&self, _session: u32) -> devicemesh_agent::desktop::HelperFuture {
        use devicemesh_framing::{Bodies, Limit, write_body};
        let (ours, theirs) = tokio::io::duplex(1 << 20);
        let got = self.got.clone();
        tokio::spawn(async move {
            let (r, mut w) = tokio::io::split(theirs);
            let mut bodies = Bodies::new(r, Limit::PIPE);
            while let Ok(Some(body)) = bodies.next().await {
                if let Ok(bytes) = decode_file_data(&body) {
                    got.lock().unwrap().extend(bytes);
                    continue;
                }
                let reply = match ToHelper::decode(&body).unwrap() {
                    ToHelper::File { .. } => FromHelper::Ready,
                    ToHelper::FileEnd { ok: true } => FromHelper::Saved {
                        name: "a (1).bin".into(),
                    },
                    // `file_get`: the bytes this helper got so far, in pieces.
                    ToHelper::Get { .. } => {
                        let data = got.lock().unwrap().clone();
                        let sending = FromHelper::Sending {
                            size: data.len() as u64,
                        };
                        write_body(&mut w, &sending.encode().unwrap(), Limit::PIPE)
                            .await
                            .unwrap();
                        for part in data.chunks(60_000) {
                            write_body(&mut w, &encode_file_data(part).unwrap(), Limit::PIPE)
                                .await
                                .unwrap();
                        }
                        continue;
                    }
                    _ => continue,
                };
                write_body(&mut w, &reply.encode().unwrap(), Limit::PIPE)
                    .await
                    .unwrap();
            }
        });
        Box::pin(
            async move { Some(Box::new(ours) as Box<dyn devicemesh_agent::desktop::HelperIo>) },
        )
    }
}

use devicemesh_protocol::Target as Target2;

/// `file_put` end to end over QUIC: the bytes from the bot's file reach the helper unchanged.
#[tokio::test]
async fn a_file_reaches_the_helper_of_the_signed_in_user() {
    use sha2::Digest;
    let (controller, owner_id, paths) = paired();
    let (secret, config) = load(&paths).unwrap();
    let mut agent = Agent::open(&paths, &secret, &config).unwrap();
    let got = Arc::new(std::sync::Mutex::new(Vec::new()));
    agent.desktop = devicemesh_agent::desktop::Desktop::new(
        true,
        Some(Arc::new(MemHelper { got: got.clone() })),
    )
    .with_consent(Consent::Allow);
    let endpoint = agent_bind(&secret.signing_key().unwrap(), 0, None)
        .await
        .unwrap();
    let port = endpoint
        .bound_sockets()
        .into_iter()
        .find(SocketAddr::is_ipv4)
        .unwrap()
        .port();
    tokio::spawn(serve(Arc::new(agent), endpoint.clone()));
    let target = Target {
        device_id: secret.device_id,
        key: secret.signing_key().unwrap().verifying_key(),
        addrs: vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port))],
        relay: None,
    };
    let ep = dial::bind(&controller, None).await.unwrap();
    let file = temp_dir("conn-file-ok").join("a.bin");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let data: Vec<u8> = (0..3_000_000u32).map(|i| (i % 253) as u8).collect();
    std::fs::write(&file, &data).unwrap();
    let sha: [u8; 32] = sha2::Sha256::digest(&data).into();
    let offer = FileOffer::new(FileName::new("a.bin").unwrap(), data.len() as u64, sha).unwrap();
    let answer = dial::run_file(
        &ep,
        &controller,
        owner_id,
        &target,
        Op::FilePut(offer),
        CommandId::new(),
        &[],
        now_ms,
        &file,
    )
    .await
    .unwrap();
    assert_eq!(
        answer.result.state,
        OpState::Completed {
            output: Some("saved a (1).bin".into())
        }
    );
    assert!(
        *got.lock().unwrap() == data,
        "the helper got the same bytes"
    );

    // `file_get` back: the same bytes come on the agent's stream, and the result names them.
    let (answer, fetched) = dial::run_fetch(
        &ep,
        &controller,
        owner_id,
        &target,
        Op::FileGet(FileName::new("a.bin").unwrap()),
        CommandId::new(),
        &[],
        now_ms,
    )
    .await;
    let sha = sha2::Sha256::digest(&data);
    let hex: String = sha.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        answer.unwrap().result.state,
        OpState::Completed {
            output: Some(format!("sent {} {hex}", data.len()))
        }
    );
    assert!(fetched.unwrap() == data, "the bot got the same bytes");

    // The same file streamed to a download: every byte reaches the sink, the last piece only
    // after the result matches. With a wrong size from the listing, the sink gets an error.
    for (size, whole) in [(data.len() as u64, true), (data.len() as u64 + 1, false)] {
        let (sink, mut rx) = tokio::sync::mpsc::channel::<devicemesh_bot::bigfile::Chunk>(4);
        let reader = tokio::spawn(async move {
            let mut got = Vec::new();
            let mut failed = None;
            while let Some(c) = rx.recv().await {
                match c {
                    Ok(b) => got.extend_from_slice(&b),
                    Err(e) => failed = Some(e),
                }
            }
            (got, failed)
        });
        let answer = dial::run_stream(
            &ep,
            &controller,
            owner_id,
            &target,
            Op::FileGet(FileName::new("a.bin").unwrap()),
            CommandId::new(),
            &[],
            now_ms,
            sink,
            size,
        )
        .await;
        assert!(answer.is_ok(), "{answer:?}");
        let (got, failed) = reader.await.unwrap();
        if whole {
            assert!(got == data, "the download got the same bytes");
            assert_eq!(failed, None);
        } else {
            assert!(got.len() < data.len(), "the last piece is held back");
            assert!(failed.is_some(), "a wrong size ends in an error");
        }
    }
}

/// A paired agent with remote desktop on, `helper` as its desktop helpers, consent `Ask`, served
/// on a free localhost port. Returns the bot's controller key, the owner and the dial target.
async fn file_agent(name: &str, helper: MemHelper) -> (SigningKey, OwnerId, Target) {
    let (controller, owner_id, paths) = paired_in(temp_dir(name));
    let (secret, config) = load(&paths).unwrap();
    let mut agent = Agent::open(&paths, &secret, &config).unwrap();
    agent.desktop = devicemesh_agent::desktop::Desktop::new(true, Some(Arc::new(helper)))
        .with_consent(Consent::Ask);
    let endpoint = agent_bind(&secret.signing_key().unwrap(), 0, None)
        .await
        .unwrap();
    let port = endpoint
        .bound_sockets()
        .into_iter()
        .find(SocketAddr::is_ipv4)
        .unwrap()
        .port();
    tokio::spawn(serve(Arc::new(agent), endpoint.clone()));
    let target = Target {
        device_id: secret.device_id,
        key: secret.signing_key().unwrap().verifying_key(),
        addrs: vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port))],
        relay: None,
    };
    (controller, owner_id, target)
}

/// `file_grant` to B, then `file_send_to` to A: the bytes go from A's helper straight to B's,
/// with no question on either device, and a second send with the same grant is refused.
#[tokio::test]
async fn a_file_goes_from_one_device_straight_to_another() {
    let data: Vec<u8> = (0..2_500_000u32).map(|i| (i % 241) as u8).collect();
    let a_has = Arc::new(std::sync::Mutex::new(data.clone()));
    let b_got = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (ca, oa, a) = file_agent("peer-a", MemHelper { got: a_has }).await;
    let (cb, ob, b) = file_agent("peer-b", MemHelper { got: b_got.clone() }).await;
    let name = FileName::new("a.bin").unwrap();
    let transfer_id = Uuid::new_v4();
    let grant = FileGrant {
        sender: PeerKey(*a.key.as_bytes()),
        transfer_id,
        name,
        expires_at: now_ms() + 60_000,
        folder: devicemesh_protocol::Folder::Downloads,
    };
    let ep_b = dial::bind(&cb, None).await.unwrap();
    let r = dial::run(
        &ep_b,
        &cb,
        ob,
        &b,
        Op::FileGrant(grant),
        CommandId::new(),
        &[],
        now_ms,
    )
    .await
    .unwrap();
    assert_eq!(
        r.result.state,
        OpState::Completed {
            output: Some("file grant".into())
        }
    );
    let send = FileSendTo {
        name,
        folder: devicemesh_protocol::Folder::Downloads,
        to: b.device_id,
        key: PeerKey(*b.key.as_bytes()),
        addrs: PeerAddrs::new(&b.addrs),
        transfer_id,
    };
    let ep_a = dial::bind(&ca, None).await.unwrap();
    let r = dial::run(
        &ep_a,
        &ca,
        oa,
        &a,
        Op::FileSendTo(send),
        CommandId::new(),
        &[],
        now_ms,
    )
    .await
    .unwrap();
    assert_eq!(
        r.result.state,
        OpState::Completed {
            output: Some(format!("sent a.bin to {}: saved a (1).bin", b.device_id))
        }
    );
    assert!(*b_got.lock().unwrap() == data, "B got the same bytes");

    // The grant was used: the same send again is refused by B.
    let r = dial::run(
        &ep_a,
        &ca,
        oa,
        &a,
        Op::FileSendTo(send),
        CommandId::new(),
        &[],
        now_ms,
    )
    .await
    .unwrap();
    match r.result.state {
        OpState::Failed { reason } => assert!(reason.contains("no permission"), "{reason}"),
        other => panic!("{other:?}"),
    }
}

/// "Send with DeviceMesh" end to end: a window on A asks A's agent for the devices, the agent
/// asks the bot over `ASK_ALPN`, the bot grants B and answers Go, and the bytes go from the
/// window straight to B's helper. The outcome comes back to the bot, and a refused file leaves
/// the window able to send the next one.
#[tokio::test]
async fn a_file_from_a_window_on_one_device_reaches_another_through_its_agent() {
    use devicemesh_framing::{Limit, read_body, write_body};
    let data: Vec<u8> = (0..1_300_000u32).map(|i| (i % 239) as u8).collect();
    let b_got = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (cb, ob, b) = file_agent("send-b", MemHelper { got: b_got.clone() }).await;

    // A: an agent with a helper, whose bot is the test's endpoint below.
    let (ca, _oa, paths) = paired_in(temp_dir("send-a"));
    let (secret, config) = load(&paths).unwrap();
    let mut agent = Agent::open(&paths, &secret, &config).unwrap();
    agent.desktop = devicemesh_agent::desktop::Desktop::new(
        true,
        Some(Arc::new(MemHelper {
            got: Arc::default(),
        })),
    );
    let a_key = secret.signing_key().unwrap().verifying_key();
    let ep_a = agent_bind(&secret.signing_key().unwrap(), 0, None)
        .await
        .unwrap();

    // The bot: A's controller key, taking requests from A only.
    let ep_bot = dial::bind(&ca, None).await.unwrap();
    let bot_port = ep_bot
        .bound_sockets()
        .into_iter()
        .find(SocketAddr::is_ipv4)
        .unwrap()
        .port();
    agent.set_bot_addr(
        iroh::EndpointAddr::new(
            iroh::PublicKey::from_bytes(ca.verifying_key().as_bytes()).unwrap(),
        )
        .with_ip_addr(SocketAddr::from((Ipv4Addr::LOCALHOST, bot_port))),
    );
    let agent = Arc::new(agent);
    tokio::spawn(serve(agent.clone(), ep_a.clone()));
    let allowed: devicemesh_bot::ask::Allowed =
        Arc::new(std::sync::RwLock::new([*a_key.as_bytes()].into()));
    let (calls_tx, mut calls) = tokio::sync::mpsc::channel(8);
    tokio::spawn(devicemesh_bot::ask::serve(
        ep_bot.clone(),
        ca.verifying_key(),
        allowed,
        calls_tx,
    ));
    let notes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let no_one = DeviceId::new();
    {
        let (notes, b) = (notes.clone(), clone_target(&b));
        let ep_b = dial::bind(&cb, None).await.unwrap();
        tokio::spawn(async move {
            while let Some(call) = calls.recv().await {
                assert_eq!(call.device_key, *a_key.as_bytes());
                let reply = match call.ask {
                    Ask::Devices => AskReply::Devices {
                        devices: vec![PeerDevice {
                            id: b.device_id,
                            name: "B".into(),
                            os: "linux".into(),
                        }],
                    },
                    Ask::Send { to, .. } if to == no_one => AskReply::No {
                        reason: "that device is gone".into(),
                    },
                    Ask::Send { to, name, .. } => {
                        assert_eq!(to, b.device_id);
                        let transfer_id = Uuid::new_v4();
                        let grant = FileGrant {
                            sender: PeerKey(*a_key.as_bytes()),
                            transfer_id,
                            name,
                            expires_at: now_ms() + 60_000,
                            folder: devicemesh_protocol::Folder::Downloads,
                        };
                        let r = dial::run(
                            &ep_b,
                            &cb,
                            ob,
                            &b,
                            Op::FileGrant(grant),
                            CommandId::new(),
                            &[],
                            now_ms,
                        )
                        .await
                        .unwrap();
                        assert!(matches!(r.result.state, OpState::Completed { .. }));
                        AskReply::Go {
                            to: FileSendTo {
                                name,
                                folder: devicemesh_protocol::Folder::Downloads,
                                to,
                                key: PeerKey(*b.key.as_bytes()),
                                addrs: PeerAddrs::new(&b.addrs),
                                transfer_id,
                            },
                        }
                    }
                    Ask::Sent { ok, text, .. } => {
                        notes.lock().unwrap().push((ok, text));
                        AskReply::Noted
                    }
                    Ask::Event { .. } => AskReply::Noted,
                };
                let _ = call.reply.send(reply);
            }
        });
    }

    // The window: what devicemesh-desktop --send says to the agent.
    let (sink, leaders) = devicemesh_agent::send::channel();
    let (_ep_tx, ep_rx) = tokio::sync::watch::channel(Some(ep_a.clone()));
    tokio::spawn(devicemesh_agent::send::run(agent.clone(), leaders, ep_rx));
    let (ours, theirs) = tokio::io::duplex(1 << 20);
    let (mut r, mut w) = tokio::io::split(ours);
    devicemesh_agent::send::arrive(&sink, "1", Box::new(theirs))
        .await
        .unwrap();
    let mut next = async || {
        let body = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            read_body(&mut r, Limit::PIPE),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        ToSender::decode(&body).unwrap()
    };
    assert_eq!(next().await, ToSender::Welcome);
    write_body(&mut w, &FromSender::AskPeers.encode(), Limit::PIPE)
        .await
        .unwrap();
    let ToSender::Peers { devices } = next().await else {
        panic!("no device list");
    };
    assert_eq!(devices[0].id, b.device_id);

    // A device the bot refuses: the window hears why and goes on.
    let name = FileName::new("a.bin").unwrap();
    let file = |to| FromSender::File {
        to,
        name,
        size: data.len() as u64,
    };
    write_body(&mut w, &file(no_one).encode(), Limit::PIPE)
        .await
        .unwrap();
    assert_eq!(
        next().await,
        ToSender::Result {
            ok: false,
            text: "that device is gone".into()
        }
    );

    // B: Go, then the bytes, then the result.
    write_body(&mut w, &file(b.device_id).encode(), Limit::PIPE)
        .await
        .unwrap();
    assert_eq!(next().await, ToSender::Go);
    for part in data.chunks(FILE_CHUNK) {
        write_body(&mut w, &encode_file_data(part).unwrap(), Limit::PIPE)
            .await
            .unwrap();
    }
    let ToSender::Result { ok, text } = next().await else {
        panic!("no result");
    };
    assert!(ok, "{text}");
    assert!(text.contains("a (1).bin"), "{text}");
    assert!(*b_got.lock().unwrap() == data, "B got the same bytes");
    assert_eq!(notes.lock().unwrap().clone(), vec![(true, text)]);
}

/// Events to the bot: the agent's queued events go over `ASK_ALPN` as `Ask::Event`, signed by the
/// device key on the device's own connection; once the bot takes them, the outbox is empty.
#[tokio::test]
async fn queued_events_reach_the_bot_straight() {
    let (ca, _owner, paths) = paired_in(temp_dir("direct"));
    let (secret, config) = load(&paths).unwrap();
    let agent = Agent::open(&paths, &secret, &config).unwrap();
    let key = secret.signing_key().unwrap().verifying_key();
    let ep_a = agent_bind(&secret.signing_key().unwrap(), 0, None)
        .await
        .unwrap();
    let queued = agent.queue_start(&ep_a, now_ms()).unwrap();
    assert!(!queued.is_empty(), "the start queues BOOT");

    let ep_bot = dial::bind(&ca, None).await.unwrap();
    let bot_port = ep_bot
        .bound_sockets()
        .into_iter()
        .find(SocketAddr::is_ipv4)
        .unwrap()
        .port();
    agent.set_bot_addr(
        iroh::EndpointAddr::new(
            iroh::PublicKey::from_bytes(ca.verifying_key().as_bytes()).unwrap(),
        )
        .with_ip_addr(SocketAddr::from((Ipv4Addr::LOCALHOST, bot_port))),
    );
    let agent = Arc::new(agent);
    let allowed: devicemesh_bot::ask::Allowed =
        Arc::new(std::sync::RwLock::new([*key.as_bytes()].into()));
    let (calls_tx, mut calls) = tokio::sync::mpsc::channel(8);
    tokio::spawn(devicemesh_bot::ask::serve(
        ep_bot.clone(),
        ca.verifying_key(),
        allowed,
        calls_tx,
    ));
    let got = Arc::new(std::sync::Mutex::new(Vec::new()));
    {
        let got = got.clone();
        tokio::spawn(async move {
            while let Some(call) = calls.recv().await {
                assert_eq!(call.device_key, *key.as_bytes());
                let reply = match call.ask {
                    Ask::Event { envelope } => {
                        assert_eq!(envelope.claimed_signer().unwrap(), key);
                        let ev: devicemesh_protocol::Event = envelope
                            .open(devicemesh_protocol::Kind::Event, &key)
                            .unwrap();
                        got.lock().unwrap().push(ev.data);
                        AskReply::Noted
                    }
                    other => panic!("unexpected {other:?}"),
                };
                let _ = call.reply.send(reply);
            }
        });
    }

    let (_tx, rx) = tokio::sync::watch::channel(Some(ep_a.clone()));
    let wake = Arc::new(tokio::sync::Notify::new());
    tokio::spawn(devicemesh_agent::direct::send_loop(agent.clone(), rx, wake));
    for _ in 0..100 {
        if devicemesh_agent::pending(&paths).unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(devicemesh_agent::pending(&paths).unwrap().is_empty());
    assert!(matches!(
        got.lock().unwrap().first(),
        Some(devicemesh_protocol::EventData::Boot { .. })
    ));
}

/// `screenshot` end to end over QUIC: the agent opens its helper in view mode with the device's
/// consent setting, takes the first whole picture and sends it; the bot checks it and makes a
/// JPEG photo.
#[tokio::test]
async fn a_screenshot_comes_from_the_helper_as_a_photo() {
    use devicemesh_framing::{Bodies, Limit, write_body};
    let (controller, owner_id, paths) = paired_in(temp_dir("conn-shot"));
    let (secret, config) = load(&paths).unwrap();
    let mut agent = Agent::open(&paths, &secret, &config).unwrap();
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = asked.clone();
    let helper = devicemesh_agent::desktop::testing::OneHelper::new(move || {
        let (ours, theirs) = tokio::io::duplex(1 << 20);
        let seen = seen.clone();
        tokio::spawn(async move {
            let (r, mut w) = tokio::io::split(theirs);
            let mut bodies = Bodies::new(r, Limit::PIPE);
            for _ in 0..2 {
                let body = bodies.next().await.unwrap().unwrap();
                seen.lock().unwrap().push(ToHelper::decode(&body).unwrap());
            }
            let (width, height) = (1280u16, 720u16);
            let screen = ToViewer::Screen { width, height }.encode().unwrap();
            write_body(&mut w, &screen, Limit::PIPE).await.unwrap();
            let mut tiles = Vec::new();
            for y in (0..height).step_by(64) {
                for x in (0..width).step_by(64) {
                    let raw = [40u8, 80, 160, 0].repeat(64 * 64);
                    tiles.push(Tile {
                        x,
                        y,
                        w: 64,
                        h: 64,
                        zstd: zstd::bulk::compress(&raw, 1).unwrap(),
                    });
                }
            }
            for part in tiles.chunks(50) {
                let f = ToViewer::Frame {
                    number: 1,
                    tiles: part.to_vec(),
                };
                write_body(&mut w, &f.encode().unwrap(), Limit::PIPE)
                    .await
                    .unwrap();
            }
            // The agent closes the stream once it has the picture.
            while let Ok(Some(_)) = bodies.next().await {}
        });
        Box::pin(
            async move { Some(Box::new(ours) as Box<dyn devicemesh_agent::desktop::HelperIo>) },
        )
    });
    agent.desktop = devicemesh_agent::desktop::Desktop::new(true, Some(Arc::new(helper)))
        .with_consent(Consent::Allow);
    let endpoint = agent_bind(&secret.signing_key().unwrap(), 0, None)
        .await
        .unwrap();
    let port = endpoint
        .bound_sockets()
        .into_iter()
        .find(SocketAddr::is_ipv4)
        .unwrap()
        .port();
    tokio::spawn(serve(Arc::new(agent), endpoint.clone()));
    let target = Target {
        device_id: secret.device_id,
        key: secret.signing_key().unwrap().verifying_key(),
        addrs: vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port))],
        relay: None,
    };
    let ep = dial::bind(&controller, None).await.unwrap();
    let (answer, fetched) = dial::run_fetch(
        &ep,
        &controller,
        owner_id,
        &target,
        Op::Screenshot,
        CommandId::new(),
        &[],
        now_ms,
    )
    .await;
    let answer = answer.unwrap();
    let OpState::Completed { output: Some(out) } = &answer.result.state else {
        panic!("{:?}", answer.result.state);
    };
    assert!(out.starts_with("shot 1280 720 "), "{out}");
    let bytes = devicemesh_bot::shot::received(&answer.result, fetched)
        .unwrap()
        .unwrap();
    let photo = devicemesh_bot::shot::photo(&bytes).unwrap();
    assert_eq!((photo.width, photo.height), (1280, 720));
    assert_eq!(&photo.jpeg[..2], &[0xFF, 0xD8]);
    // The helper got the device's consent setting first, then Start in view mode.
    let asked = asked.lock().unwrap().clone();
    assert_eq!(asked[0], ToHelper::Consent(Consent::Allow));
    assert!(matches!(
        asked[1],
        ToHelper::Start {
            mode: DesktopMode::View,
            monitor: 0,
            ..
        }
    ));
}

/// The child side of the ready action below: the action runs this test program with fixed
/// arguments that pick this one ignored test.
#[test]
#[ignore = "run as a ready action by a_ready_action_runs_from_the_devices_config_and_is_journaled"]
fn action_child() {
    println!("READY-ACTION-RAN");
}

/// A ready action whose output is longer than what a result shows.
#[test]
#[ignore = "run as a ready action by a_ready_action_runs_from_the_devices_config_and_is_journaled"]
fn action_child_loud() {
    println!("LOUD-FIRST-LINE");
    for i in 0..300 {
        println!("line {i:04} {}", "z".repeat(40));
    }
    println!("LOUD-LAST-LINE");
}

/// The child side of the ready action with values below: it prints the arguments it got.
#[test]
#[ignore = "run as a ready action by a_ready_action_gets_its_values_from_a_real_agent"]
fn action_child_args() {
    for a in std::env::args().skip_while(|a| a != "--nocapture").skip(1) {
        println!("ARG:{a}");
    }
}

/// Values go signed with the command; the real agent checks them against its own file and puts
/// them into the arguments; it refuses a bad value without a run, and values on another
/// operation as malformed.
#[tokio::test(flavor = "multi_thread")]
async fn a_ready_action_gets_its_values_from_a_real_agent() {
    let s = start_agent().await;
    let exe = std::env::current_exe().unwrap();
    let mut config = std::fs::read_to_string(s.paths.config()).unwrap();
    config += &format!(
        "\n[actions.say]\nprogram = '{}'\nargs = [\"--exact\", \"action_child_args\", \"--ignored\", \
         \"--nocapture\", \"unit={{unit}}\", \"text={{words}}\", \"n={{n}}\"]\n\
         [actions.say.params.unit]\nkind = \"choice\"\nvalues = [\"nginx.service\", \"php-fpm.service\"]\n\
         [actions.say.params.words]\nkind = \"text\"\npattern = '[a-z ;$|]+'\n\
         [actions.say.params.n]\nkind = \"int\"\nmin = 1\nmax = 9\ndefault = 4\n",
        exe.display()
    );
    std::fs::write(s.paths.config(), config).unwrap();
    let ep = dial::bind(&s.controller, None).await.unwrap();
    let say = ActionName::new("say").unwrap();
    let run = |op, values: Vec<ActionValue>| {
        let ep = &ep;
        let s = &s;
        async move {
            dial::run_values(
                ep,
                &s.controller,
                s.owner_id,
                &s.target,
                op,
                CommandId::new(),
                &[],
                now_ms,
                &values,
            )
            .await
            .unwrap()
            .result
        }
    };
    let listed = run(Op::ActionList, Vec::new()).await;
    let OpState::Completed { output: Some(json) } = &listed.state else {
        panic!("{listed:?}");
    };
    let listing: ActionListing = serde_json::from_str(json).unwrap();
    assert_eq!(listing.actions[0].params.len(), 3, "{json}");
    assert!(!json.contains("a-z"), "the pattern stays on the device");

    let ran = run(
        Op::RunAction(say),
        vec![
            ActionValue::new("unit", "php-fpm.service"),
            ActionValue::new("words", "a b; rm $x | y"),
        ],
    )
    .await;
    let OpState::Completed { output: Some(out) } = &ran.state else {
        panic!("{ran:?}");
    };
    assert!(
        out.contains("ARG:unit=php-fpm.service\nARG:text=a b; rm $x | y\nARG:n=4"),
        "{out}"
    );

    let refused = run(
        Op::RunAction(say),
        vec![
            ActionValue::new("unit", "sshd.service"),
            ActionValue::new("words", "a"),
        ],
    )
    .await;
    assert_eq!(
        refused.state,
        OpState::Failed {
            reason: "value for unit: not one of the choices".into()
        }
    );
    assert_eq!(refused.run_id, None, "no run");
    let other = run(Op::Uptime, vec![ActionValue::new("unit", "x")]).await;
    assert_eq!(
        other.state,
        OpState::Rejected {
            reason: Reject::Malformed
        }
    );
}

/// The bot sends a name only; the agent lists and runs what its own config.toml names, journals
/// the run like any command, refuses a name that the file lacks, and keeps the table when it
/// writes the relay line.
#[tokio::test(flavor = "multi_thread")]
async fn a_ready_action_runs_from_the_devices_config_and_is_journaled() {
    let s = start_agent().await;
    let exe = std::env::current_exe().unwrap();
    let mut config = std::fs::read_to_string(s.paths.config()).unwrap();
    config += &format!(
        "\n[actions.say-hi]\nprogram = '{}'\nargs = [\"--exact\", \"action_child\", \"--ignored\", \
         \"--nocapture\"]\ntimeout_secs = 120\n\n[actions.Bad]\nprogram = \"x\"\n\n\
         [actions.loud]\nprogram = '{}'\nargs = [\"--exact\", \"action_child_loud\", \"--ignored\", \
         \"--nocapture\"]\n",
        exe.display(),
        exe.display()
    );
    std::fs::write(s.paths.config(), config).unwrap();
    let ep = dial::bind(&s.controller, None).await.unwrap();
    let run = |op, id| {
        dial::run(
            &ep,
            &s.controller,
            s.owner_id,
            &s.target,
            op,
            id,
            &[],
            now_ms,
        )
    };

    let listed = run(Op::ActionList, CommandId::new()).await.unwrap().result;
    let OpState::Completed { output: Some(json) } = &listed.state else {
        panic!("{listed:?}");
    };
    let listing: ActionListing = serde_json::from_str(json).unwrap();
    let hi = ActionName::new("say-hi").unwrap();
    let loud = ActionName::new("loud").unwrap();
    assert_eq!(listing.names, [loud, hi]);
    assert_eq!(listing.bad.len(), 1, "{listing:?}");
    // A 1.10 entry is listed as it was: no params, asks first.
    assert_eq!(listing.actions[1], ActionInfo::plain(hi));

    let id = CommandId::new();
    let ran = run(Op::RunAction(hi), id).await.unwrap().result;
    let OpState::Completed { output: Some(out) } = &ran.state else {
        panic!("{ran:?}");
    };
    assert!(
        out.starts_with("exit 0\n") && out.contains("READY-ACTION-RAN"),
        "{out}"
    );
    let journal = std::fs::read_to_string(s.paths.ops()).unwrap();
    let recs: Vec<&str> = journal
        .lines()
        .filter(|l| l.contains(&id.to_string()))
        .collect();
    assert_eq!(recs.len(), 2, "one accepted and one done record: {journal}");
    assert!(recs[0].contains("\"accepted\"") && recs[1].contains("\"done\""));
    assert!(recs[0].contains(r#""run_action":"say-hi""#), "{}", recs[0]);
    assert_eq!(ran.output_cut, Some(false));
    assert!(ran.run_id.is_some());

    // A longer output: the result shows its end and says so; the whole text comes on a stream.
    let ran = run(Op::RunAction(loud), CommandId::new())
        .await
        .unwrap()
        .result;
    let OpState::Completed { output: Some(out) } = &ran.state else {
        panic!("{ran:?}");
    };
    assert!(out.contains("LOUD-LAST-LINE") && !out.contains("LOUD-FIRST-LINE"));
    assert_eq!(ran.output_cut, Some(true));
    let run_id = ran.run_id.unwrap();
    let fetch = |op| {
        dial::run_fetch(
            &ep,
            &s.controller,
            s.owner_id,
            &s.target,
            op,
            CommandId::new(),
            &[],
            now_ms,
        )
    };
    let (answer, got) = fetch(Op::ActionOutput(loud, run_id)).await;
    let got = got.unwrap();
    let text = String::from_utf8(got.clone()).unwrap();
    assert!(text.contains("LOUD-FIRST-LINE\n") && text.contains("LOUD-LAST-LINE"));
    use sha2::Digest;
    let hex: String = sha2::Sha256::digest(&got)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(
        answer.unwrap().result.state,
        OpState::Completed {
            output: Some(format!("sent {} {hex}", got.len()))
        }
    );
    // Another run ID: gone, and no stream.
    let (answer, got) = fetch(Op::ActionOutput(loud, run_id + 1)).await;
    assert_eq!(
        answer.unwrap().result.state,
        OpState::Failed {
            reason: "this output is gone; run the action again".into()
        }
    );
    assert!(got.is_none());

    let nope = ActionName::new("rm-everything").unwrap();
    let refused = run(Op::RunAction(nope), CommandId::new())
        .await
        .unwrap()
        .result;
    assert_eq!(
        refused.state,
        OpState::Failed {
            reason: "no action of this name in the device's config.toml".into()
        }
    );

    // A relay change rewrites config.toml through the agent's own type: the actions stay.
    let relay: iroh::RelayUrl = "https://relay.example.org".parse().unwrap();
    assert!(devicemesh_agent::write_relay(&s.paths, Some(&relay)).unwrap());
    let text = std::fs::read_to_string(s.paths.config()).unwrap();
    assert!(
        text.contains("[actions.say-hi]") && text.contains("relay.example.org"),
        "{text}"
    );
}

/// The agent's `Hello` lists its network cards, and a signed `wake` for an address that is not
/// the broadcast address of one of its own subnets is refused: nothing goes out.
#[tokio::test(flavor = "multi_thread")]
async fn hello_lists_the_cards_and_a_foreign_wake_address_is_refused() {
    let s = start_agent().await;
    let ep = dial::bind(&s.controller, None).await.unwrap();
    let mac = Mac::parse("00:11:22:33:44:55").unwrap();
    // TEST-NET-3: never a network of a test host.
    let op = Op::Wake {
        mac,
        broadcast: "203.0.113.255".parse().unwrap(),
    };
    let a = dial::run(
        &ep,
        &s.controller,
        s.owner_id,
        &s.target,
        op,
        CommandId::new(),
        &[],
        now_ms,
    )
    .await
    .unwrap();
    assert_eq!(a.nics, devicemesh_agent::wake::nics());
    match &a.result.state {
        OpState::Failed { reason } => {
            assert!(reason.contains("not the broadcast address"), "{reason}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(a.result.op, op);
}
