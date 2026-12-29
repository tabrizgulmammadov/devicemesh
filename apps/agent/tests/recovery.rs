//! Recovery of the agent's files after a crash and an SMTP outage (ADR 0008, docs/EMAIL_INTEGRATION.md),
//! with the real agent code on real files. Only SMTP is a stub.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_agent::mail::{backoff, flush};
use devicemesh_agent::net::bind;
use devicemesh_agent::node::Agent;
use devicemesh_agent::{PairInput, Paths, load, now_ms, pair, pending};
use devicemesh_protocol::*;
use lettre::transport::stub::StubTransport;
use std::io::Write;

/// A paired agent directory with its controller key, and an unused SMTP server.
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
            mail_address: "owner@example.com",
            smtp_server: "smtp.example.com:465",
            mail_password: "unused".into(),
            now_ms: now_ms(),
        },
    )
    .unwrap();
    (paths, controller)
}

/// RFC 5322 unfolding, so that a header reads as one line.
fn unfold(raw: &str) -> String {
    raw.replace("\r\n ", " ").replace("\r\n\t", "\t")
}

fn header(raw: &str, name: &str) -> String {
    raw.lines()
        .find_map(|l| l.strip_prefix(name))
        .unwrap()
        .trim()
        .to_owned()
}

/// The event type and event ID of each mail the stub took, in order.
fn sent(stub: &StubTransport) -> Vec<(String, String)> {
    stub.messages()
        .iter()
        .map(|(_, raw)| {
            let raw = unfold(raw);
            (
                header(&raw, "X-DeviceMesh-Event-Type:"),
                header(&raw, "X-DeviceMesh-Event-ID:"),
            )
        })
        .collect()
}

/// The signed event in the first mail of `event_type` that the stub took, as the bot reads it.
fn mailed_event(
    stub: &StubTransport,
    controller: &SigningKey,
    device: &VerifyingKey,
    event_type: &str,
) -> Event {
    let raw = stub
        .messages()
        .into_iter()
        .map(|(_, raw)| unfold(&raw))
        .find(|raw| header(raw, "X-DeviceMesh-Event-Type:") == event_type)
        .unwrap();
    Envelope::from_mail(&raw, &[controller])
        .unwrap()
        .open(Kind::Event, device)
        .unwrap()
}

fn waiting_types(paths: &Paths) -> Vec<String> {
    pending(paths)
        .unwrap()
        .into_iter()
        .map(|i| i.event_type)
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn outbox_survives_an_smtp_outage_and_an_agent_crash_and_goes_out_once_in_order() {
    let (paths, controller) = paired("dm-rec-outbox");
    let (secret, config) = load(&paths).unwrap();
    let device = secret.signing_key().unwrap().verifying_key();
    let endpoint = bind(&secret.signing_key().unwrap(), 0, None).await.unwrap();
    let t0 = now_ms();

    // First start; SMTP refuses every try for an hour.
    let agent = Agent::open(&paths, &secret, &config).unwrap();
    agent.queue_start(&endpoint, t0).unwrap();
    let (mut at, mut failures) = (t0, 0);
    while at < t0 + 3_600_000 {
        assert!(
            flush(
                &paths,
                &config,
                &StubTransport::new_error(),
                at,
                devicemesh_agent::mail::MailScope::All
            )
            .is_err()
        );
        failures += 1;
        at += backoff(failures, 128).as_millis() as u64;
    }
    // The process is killed: no `stopped`. A new process on the same files, SMTP still down.
    drop(agent);
    let agent = Agent::open(&paths, &secret, &config).unwrap();
    let queued = agent.queue_start(&endpoint, at).unwrap();
    assert!(queued.contains(&"RECOVERED"), "{queued:?}");
    assert!(
        flush(
            &paths,
            &config,
            &StubTransport::new_error(),
            at,
            devicemesh_agent::mail::MailScope::All
        )
        .is_err()
    );
    let waiting = waiting_types(&paths);
    assert_eq!(waiting[..3], ["PAIR_REQUEST", "BOOT", "RECOVERED"]);
    let ids: Vec<String> = pending(&paths)
        .unwrap()
        .iter()
        .map(|i| i.id.to_string())
        .collect();

    // SMTP is back: every event goes out once, in queue order.
    let stub = StubTransport::new_ok();
    let f = flush(
        &paths,
        &config,
        &stub,
        at + 30_000,
        devicemesh_agent::mail::MailScope::All,
    )
    .unwrap();
    assert_eq!((f.sent, f.waiting), (waiting.len(), 0));
    let expected: Vec<(String, String)> = waiting.iter().cloned().zip(ids).collect();
    assert_eq!(sent(&stub), expected);
    assert_eq!(
        flush(
            &paths,
            &config,
            &stub,
            at + 60_000,
            devicemesh_agent::mail::MailScope::All
        )
        .unwrap()
        .sent,
        0
    );
    assert_eq!(stub.messages().len(), expected.len(), "nothing twice");

    let event = mailed_event(&stub, &controller, &device, "RECOVERED");
    assert_eq!(event.device_id, secret.device_id);
    let EventData::Recovered { reason, .. } = event.data else {
        panic!("not RECOVERED");
    };
    assert_eq!(reason, RECOVERED_AGENT_CRASH);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_after_smtp_took_a_mail_sends_it_again_with_the_same_event_id() {
    let (paths, _) = paired("dm-rec-resend");
    let (secret, config) = load(&paths).unwrap();
    let endpoint = bind(&secret.signing_key().unwrap(), 0, None).await.unwrap();
    Agent::open(&paths, &secret, &config)
        .unwrap()
        .queue_start(&endpoint, now_ms())
        .unwrap();
    let stub = StubTransport::new_ok();
    flush(
        &paths,
        &config,
        &stub,
        now_ms(),
        devicemesh_agent::mail::MailScope::All,
    )
    .unwrap();
    let first = sent(&stub);
    assert!(first.len() >= 2, "{first:?}");

    // The crash came after the server took the last mail and before its `sent` record.
    let outbox = std::fs::read_to_string(paths.outbox()).unwrap();
    let cut = outbox.trim_end().rfind('\n').unwrap() + 1;
    assert!(outbox[cut..].contains("\"sent\""), "{}", &outbox[cut..]);
    std::fs::write(paths.outbox(), &outbox[..cut]).unwrap();

    let again = StubTransport::new_ok();
    assert_eq!(
        flush(
            &paths,
            &config,
            &again,
            now_ms(),
            devicemesh_agent::mail::MailScope::All
        )
        .unwrap()
        .sent,
        1
    );
    // The same event ID, so the bot applies it once (tests/mail.rs in the bot).
    assert_eq!(sent(&again), first[first.len() - 1..]);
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
    let stub = StubTransport::new_ok();
    assert_eq!(
        flush(
            &paths,
            &config,
            &stub,
            now_ms(),
            devicemesh_agent::mail::MailScope::All
        )
        .unwrap()
        .sent,
        all
    );
    assert!(pending(&paths).unwrap().is_empty());
}
