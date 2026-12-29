//! Recovery of the agent's files after a crash and a bot outage (ADR 0008), with the real agent
//! code on real files. Only the bot is a stub: the `send` function of `direct::pass`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_agent::direct::pass;
use devicemesh_agent::net::bind;
use devicemesh_agent::node::Agent;
use devicemesh_agent::{PairInput, Paths, load, now_ms, pair, pending};
use devicemesh_protocol::*;
use std::io::Write;
use std::sync::{Arc, Mutex};

/// A paired agent directory with its controller key.
fn paired(tag: &str) -> (Paths, SigningKey) {
    let dir = std::env::temp_dir().join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let paths = Paths::new(dir);
    let controller = generate_signing_key().unwrap();
    let code = PairingCode {
        pairing_id: PairingId::new(),
        secret: random_bytes().unwrap(),
        owner_id: OwnerId::new(),
        controller_key: controller.verifying_key(),
        expires_at: now_ms() + 600_000,
        relay_url: None,
    };
    pair(
        &paths,
        PairInput {
            code: &code.encode(),
            alias: "TEST-PC",
            now_ms: now_ms(),
        },
    )
    .unwrap();
    (paths, controller)
}

/// What the stub bot took, in order.
type Taken = Arc<Mutex<Vec<Envelope>>>;

/// A bot that is down (`up` false: every send fails) or takes every event (`Noted`).
fn bot(
    up: bool,
) -> (
    Taken,
    impl FnMut(Envelope) -> std::future::Ready<Result<AskReply, String>>,
) {
    let taken: Taken = Arc::default();
    let t = taken.clone();
    let send = move |e: Envelope| {
        std::future::ready(if up {
            t.lock().unwrap().push(e);
            Ok(AskReply::Noted)
        } else {
            Err("Cannot reach the bot".into())
        })
    };
    (taken, send)
}

fn events(taken: &Taken, device: &VerifyingKey) -> Vec<Event> {
    taken
        .lock()
        .unwrap()
        .iter()
        .map(|e| e.open(Kind::Event, device).unwrap())
        .collect()
}

fn waiting_types(paths: &Paths) -> Vec<String> {
    pending(paths)
        .unwrap()
        .into_iter()
        .map(|i| i.event_type)
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn outbox_survives_a_bot_outage_and_an_agent_crash_and_goes_out_once_in_order() {
    let (paths, _) = paired("dm-rec-outbox");
    let (secret, config) = load(&paths).unwrap();
    let device = secret.signing_key().unwrap().verifying_key();
    let endpoint = bind(&secret.signing_key().unwrap(), 0, None).await.unwrap();
    let t0 = now_ms();

    // First start; the bot cannot be reached.
    let agent = Agent::open(&paths, &secret, &config).unwrap();
    agent.queue_start(&endpoint, t0).unwrap();
    for _ in 0..3 {
        let (_, send) = bot(false);
        let p = pass(&paths, send).await.unwrap();
        assert_eq!(p.noted, 0);
        assert!(p.stopped.is_some());
    }
    // The process is killed: no `stopped`. A new process on the same files, the bot still down.
    drop(agent);
    let agent = Agent::open(&paths, &secret, &config).unwrap();
    let queued = agent.queue_start(&endpoint, t0 + 3_600_000).unwrap();
    assert!(queued.contains(&"RECOVERED"), "{queued:?}");
    let (_, send) = bot(false);
    pass(&paths, send).await.unwrap();
    let waiting = waiting_types(&paths);
    assert_eq!(waiting[..2], ["BOOT", "RECOVERED"]);
    let ids: Vec<EventId> = pending(&paths).unwrap().iter().map(|i| i.id).collect();

    // The bot is back: every event goes out once, in queue order.
    let (taken, send) = bot(true);
    let p = pass(&paths, send).await.unwrap();
    assert_eq!((p.noted, p.stopped), (waiting.len(), None));
    let got = events(&taken, &device);
    assert_eq!(got.iter().map(|e| e.event_id).collect::<Vec<_>>(), ids);
    let (again, send) = bot(true);
    assert_eq!(pass(&paths, send).await.unwrap().noted, 0);
    assert!(again.lock().unwrap().is_empty(), "nothing twice");

    let event = got
        .into_iter()
        .find(|e| matches!(e.data, EventData::Recovered { .. }))
        .unwrap();
    assert_eq!(event.device_id, secret.device_id);
    let EventData::Recovered { reason, .. } = event.data else {
        panic!("not RECOVERED");
    };
    assert_eq!(reason, RECOVERED_AGENT_CRASH);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_after_the_bot_took_an_event_sends_it_again_with_the_same_event_id() {
    let (paths, _) = paired("dm-rec-resend");
    let (secret, config) = load(&paths).unwrap();
    let device = secret.signing_key().unwrap().verifying_key();
    let endpoint = bind(&secret.signing_key().unwrap(), 0, None).await.unwrap();
    Agent::open(&paths, &secret, &config)
        .unwrap()
        .queue_start(&endpoint, now_ms())
        .unwrap();
    let (taken, send) = bot(true);
    pass(&paths, send).await.unwrap();
    let first = events(&taken, &device);
    assert!(!first.is_empty());

    // The crash came after the bot took the last event and before its `sent` record.
    let outbox = std::fs::read_to_string(paths.outbox()).unwrap();
    let cut = outbox.trim_end().rfind('\n').unwrap() + 1;
    assert!(outbox[cut..].contains("\"sent\""), "{}", &outbox[cut..]);
    std::fs::write(paths.outbox(), &outbox[..cut]).unwrap();

    let (again, send) = bot(true);
    assert_eq!(pass(&paths, send).await.unwrap().noted, 1);
    // The same event ID, so the bot applies it once.
    let resent = events(&again, &device);
    assert_eq!(resent[0].event_id, first[first.len() - 1].event_id);
    assert!(pending(&paths).unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn torn_last_lines_and_a_left_temporary_file_do_not_stop_the_next_start() {
    let (paths, _) = paired("dm-rec-torn");
    let (secret, config) = load(&paths).unwrap();
    let endpoint = bind(&secret.signing_key().unwrap(), 0, None).await.unwrap();
    let agent = Agent::open(&paths, &secret, &config).unwrap();
    agent.queue_start(&endpoint, now_ms()).unwrap();
    let before = waiting_types(&paths);
    drop(agent);

    // A power loss cut a write in each file: half a journal line, half a new state file.
    for journal in [paths.outbox(), paths.ops()] {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&journal)
            .unwrap()
            .write_all(b"0badf00d {\"rec\":\"queu")
            .unwrap();
    }
    let tmp = paths.dir.join("state.json.tmp");
    std::fs::write(&tmp, b"{\"last_seq\":").unwrap();

    let agent = Agent::open(&paths, &secret, &config).unwrap();
    let queued = agent.queue_start(&endpoint, now_ms()).unwrap();
    assert!(queued.contains(&"RECOVERED"), "{queued:?}");
    let mut expected = before;
    expected.push("RECOVERED".into());
    assert_eq!(waiting_types(&paths)[..expected.len()], expected[..]);
    assert!(!tmp.exists(), "the next state write replaced it");
    let all = waiting_types(&paths).len();
    let (_, send) = bot(true);
    assert_eq!(pass(&paths, send).await.unwrap().noted, all);
    assert!(pending(&paths).unwrap().is_empty());
}
