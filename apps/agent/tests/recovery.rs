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

/// Reason and journals of every queued `RECOVERED`, in queue order.
fn recovered(paths: &Paths, device: &VerifyingKey) -> Vec<(String, Vec<String>)> {
    pending(paths)
        .unwrap()
        .iter()
        .filter_map(
            |i| match i.envelope.open::<Event>(Kind::Event, device).unwrap().data {
                EventData::Recovered {
                    reason, journals, ..
                } => Some((reason, journals)),
                _ => None,
            },
        )
        .collect()
}

/// Give line `n` (from 1) of a journal a wrong CRC. Returns the file before the change.
fn damage_line(path: &std::path::Path, n: usize) -> Vec<u8> {
    let text = std::fs::read_to_string(path).unwrap();
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    assert!(lines.len() > n, "a line after the damaged one: {text}");
    lines[n - 1].replace_range(..8, "00000000");
    std::fs::write(path, lines.join("\n") + "\n").unwrap();
    std::fs::read(path).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_damaged_middle_line_in_the_outbox_is_set_aside_the_rest_goes_out_and_the_owner_hears_once()
 {
    let (paths, _) = paired("dm-rec-outbox-damaged");
    let (secret, config) = load(&paths).unwrap();
    let device = secret.signing_key().unwrap().verifying_key();
    let endpoint = bind(&secret.signing_key().unwrap(), 0, None).await.unwrap();
    // Two starts without a stop: `BOOT`, then `RECOVERED`.
    for _ in 0..2 {
        let agent = Agent::open(&paths, &secret, &config).unwrap();
        agent.queue_start(&endpoint, now_ms()).unwrap();
    }
    let before = waiting_types(&paths);
    assert_eq!(before[..2], ["BOOT", "RECOVERED"]);
    let damaged = damage_line(&paths.outbox(), 1);

    let agent = Agent::open(&paths, &secret, &config).unwrap();
    let queued = agent.queue_start(&endpoint, now_ms()).unwrap();
    let aside = devicemesh_store::set_aside_files(&paths.outbox()).unwrap();
    assert_eq!(aside.len(), 1);
    assert_eq!(
        std::fs::read(&aside[0]).unwrap(),
        damaged,
        "moved unchanged"
    );
    // The first event is lost; every other queued event stays, in order.
    let waiting = waiting_types(&paths);
    assert_eq!(waiting[..before.len() - 1], before[1..], "{queued:?}");
    assert_eq!(
        recovered(&paths, &device),
        [
            (RECOVERED_AGENT_CRASH.into(), Vec::new()),
            (RECOVERED_AGENT_CRASH.into(), Vec::new()),
            (
                RECOVERED_JOURNAL_DAMAGED.into(),
                vec![JOURNAL_OUTBOX.into()]
            )
        ]
    );
    let (taken, send) = bot(true);
    assert_eq!(pass(&paths, send).await.unwrap().noted, waiting.len());
    assert_eq!(events(&taken, &device).len(), waiting.len());

    // Once: the next start names no journal again.
    drop(agent);
    let agent = Agent::open(&paths, &secret, &config).unwrap();
    agent.queue_start(&endpoint, now_ms()).unwrap();
    assert_eq!(
        recovered(&paths, &device),
        [(RECOVERED_AGENT_CRASH.into(), Vec::new())]
    );

    // Damage while the agent runs: the next address check reads the outbox and tells the owner.
    let (_, send) = bot(true);
    pass(&paths, send).await.unwrap();
    damage_line(&paths.outbox(), 1);
    assert!(agent.queue_addr_change(&endpoint, now_ms()).unwrap());
    assert_eq!(
        devicemesh_store::set_aside_files(&paths.outbox())
            .unwrap()
            .len(),
        2
    );
    let notes: Vec<_> = recovered(&paths, &device)
        .into_iter()
        .filter(|(r, _)| r == RECOVERED_JOURNAL_DAMAGED)
        .collect();
    assert_eq!(
        notes,
        [(
            RECOVERED_JOURNAL_DAMAGED.into(),
            vec![JOURNAL_OUTBOX.into()]
        )]
    );
    // A later check finds nothing new: an address change may queue `IP_CHANGED`, never a second note.
    agent.queue_addr_change(&endpoint, now_ms()).unwrap();
    let count = recovered(&paths, &device)
        .iter()
        .filter(|(r, _)| r == RECOVERED_JOURNAL_DAMAGED)
        .count();
    assert_eq!(count, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_damaged_middle_line_in_the_command_journal_does_not_stop_the_start() {
    let (paths, _) = paired("dm-rec-ops-damaged");
    let (secret, config) = load(&paths).unwrap();
    let device = secret.signing_key().unwrap().verifying_key();
    let endpoint = bind(&secret.signing_key().unwrap(), 0, None).await.unwrap();
    // A command journal of three good records (what a rotation writes first) and one damaged.
    let snapshot =
        |n: u8| serde_json::json!({"rec": "acked", "command_ids": [CommandId::new()], "n": n});
    {
        let (mut j, _) =
            devicemesh_store::Journal::open::<serde_json::Value>(&paths.ops()).unwrap();
        for n in 0..3 {
            j.append(&snapshot(n)).unwrap();
        }
    }
    let damaged = damage_line(&paths.ops(), 2);

    let agent = Agent::open(&paths, &secret, &config).unwrap();
    let aside = devicemesh_store::set_aside_files(&paths.ops()).unwrap();
    assert_eq!(aside.len(), 1);
    assert_eq!(
        std::fs::read(&aside[0]).unwrap(),
        damaged,
        "moved unchanged"
    );
    // Lines 1 and 3 stay, byte for byte.
    let text = String::from_utf8(damaged).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        std::fs::read_to_string(paths.ops()).unwrap(),
        format!("{}\n{}\n", lines[0], lines[2])
    );
    agent.queue_start(&endpoint, now_ms()).unwrap();
    assert_eq!(
        recovered(&paths, &device),
        [(RECOVERED_JOURNAL_DAMAGED.into(), vec![JOURNAL_OPS.into()])]
    );
}
