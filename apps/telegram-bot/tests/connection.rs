//! Bot dialer against a real agent node over localhost, relay off (Phase 1 step 7).
//! The agent crate is a test-only dependency here; the two binaries stay separate.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_agent::node::{Agent, bind as agent_bind, serve};
use devicemesh_agent::{PairInput, Paths, load, now_ms, pair};
use devicemesh_bot::dial::{self, Target};
use devicemesh_protocol::*;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

fn temp_dir() -> std::path::PathBuf {
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "dm-conn-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

struct Setup {
    controller: SigningKey,
    owner_id: OwnerId,
    target: Target,
    paths: Paths,
}

/// A paired agent listening on a free localhost port. Its OS call always fails.
async fn start_agent() -> Setup {
    start_agent_with(|_| Err("test: no OS call".into()), 60_000).await
}

async fn start_agent_with(power: fn(Op) -> Result<(), String>, window_ms: u64) -> Setup {
    let controller = generate_signing_key().unwrap();
    let owner_id = OwnerId::new();
    let code = PairingCode {
        pairing_id: PairingId::new(),
        secret: random_bytes().unwrap(),
        owner_id,
        controller_key: controller.verifying_key(),
        expires_at: now_ms() + 600_000,
    };
    let paths = Paths::new(temp_dir());
    pair(
        &paths,
        PairInput {
            code: &code.encode(),
            alias: "TEST-PC",
            mail_address: "owner@example.com",
            smtp_server: "smtp.example.com:465",
            mail_password: "unused".into(),
            now_ms: now_ms(),
        },
    )
    .unwrap();
    let target = run_agent(&paths, power, window_ms).await;
    Setup {
        controller,
        owner_id,
        target,
        paths,
    }
}

/// Open an agent on `paths` and serve it on a free localhost port. A test never gets the real OS call.
async fn run_agent(paths: &Paths, power: fn(Op) -> Result<(), String>, window_ms: u64) -> Target {
    let (secret, config) = load(paths).unwrap();
    let mut agent = Agent::open(paths, &secret, &config).unwrap();
    agent.power = power;
    agent.power_window_ms = window_ms;
    let endpoint = agent_bind(&secret.signing_key().unwrap(), 0, None)
        .await
        .unwrap();
    agent.queue_start(&endpoint, now_ms()).unwrap();
    let port = endpoint
        .bound_sockets()
        .into_iter()
        .find(SocketAddr::is_ipv4)
        .unwrap()
        .port();
    tokio::spawn(serve(Arc::new(agent), endpoint));
    Target {
        device_id: secret.device_id,
        key: secret.signing_key().unwrap().verifying_key(),
        addrs: vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port))],
        relay: None,
    }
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
    assert_eq!(
        events[..3],
        ["PAIR_REQUEST", "BOOT", "RECOVERED"],
        "{events:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn command_runs_once_and_is_journaled_before_it_runs() {
    let s = start_agent().await;
    let ep = dial::bind(&s.controller, None).await.unwrap();
    let id = CommandId::new();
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
    let s = start_agent().await;
    let ep = dial::bind(&s.controller, None).await.unwrap();
    let id = iroh::PublicKey::from_bytes(s.target.key.as_bytes()).unwrap();
    let addr = iroh::EndpointAddr::new(id).with_ip_addr(s.target.addrs[0]);
    let mut held = Vec::new();
    // All from one address, so the per-source limit is the one that refuses.
    for _ in 0..devicemesh_agent::node::MAX_PER_SOURCE {
        held.push(ep.connect(addr.clone(), ALPN).await.unwrap());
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

    // A closed connection frees its slot.
    held.pop().unwrap().close(0u32.into(), b"done");
    let mut ok = false;
    for _ in 0..50 {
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
            ok = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(ok);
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
        paths: Paths::new(temp_dir()),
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
    assert_eq!(a.path, dial::Path::Direct(s.target.addrs[0]));
    assert!(a.rtt_ms < 5_000);
}
