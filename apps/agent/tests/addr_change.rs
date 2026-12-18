//! `IP_CHANGED` after start (docs/NETWORKING.md): queued only when the address set differs from the last sent set.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_agent::net::{addresses, bind};
use devicemesh_agent::node::{Agent, PUBLIC_IPV4_EVERY, PUBLIC_IPV4_RETRY, State};
use devicemesh_agent::{Config, PairInput, Paths, Secret, load, now_ms, pair, pending};
use devicemesh_protocol::*;
use devicemesh_store::{Loaded, load_json, save_json};
use std::net::{Ipv4Addr, UdpSocket};
use std::time::Duration;

fn ip_changed(paths: &Paths) -> usize {
    pending(paths)
        .unwrap()
        .iter()
        .filter(|i| i.event_type == "IP_CHANGED")
        .count()
}

/// A paired agent directory, with no controller and an unused SMTP server.
fn paired(tag: &str) -> Paths {
    let dir = std::env::temp_dir().join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let paths = Paths::new(dir);
    let code = PairingCode {
        pairing_id: PairingId::new(),
        secret: random_bytes().unwrap(),
        owner_id: OwnerId::new(),
        controller_key: generate_signing_key().unwrap().verifying_key(),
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
    paths
}

#[tokio::test(flavor = "multi_thread")]
async fn ip_changed_is_queued_once_per_new_address_set() {
    let paths = paired("dm-addr");
    let (secret, config) = load(&paths).unwrap();
    let endpoint = bind(&secret.signing_key().unwrap(), 0, None).await.unwrap();
    for _ in 0..50 {
        if !addresses(&endpoint, 0).1.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        !addresses(&endpoint, 0).1.is_empty(),
        "the endpoint has no address"
    );

    let agent = Agent::open(&paths, &secret, &config).unwrap();
    agent.queue_start(&endpoint, now_ms()).unwrap();
    let at_start = ip_changed(&paths);
    assert!(
        !agent.queue_addr_change(&endpoint, now_ms()).unwrap(),
        "same set"
    );
    assert_eq!(ip_changed(&paths), at_start);

    // The last sent set is another one, as after a move to another network.
    let Loaded::Primary(mut state) = load_json::<State>(&paths.state()).unwrap() else {
        panic!("no state file");
    };
    state.sent_addrs = vec!["192.0.2.1:47100".parse().unwrap()];
    save_json(&paths.state(), &state).unwrap();
    let agent = Agent::open(&paths, &secret, &config).unwrap();
    assert!(
        agent.queue_addr_change(&endpoint, now_ms()).unwrap(),
        "new set"
    );
    assert!(
        !agent.queue_addr_change(&endpoint, now_ms()).unwrap(),
        "sent set"
    );
    assert_eq!(ip_changed(&paths), at_start + 1);
}

/// A STUN server on loopback that answers each binding request with the next address, then stops.
fn stun_server(answers: Vec<Ipv4Addr>) -> String {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = socket.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for ip in answers {
            let mut buf = [0u8; 64];
            let (_, client) = socket.recv_from(&mut buf).unwrap();
            let mut m = vec![0x01, 0x01, 0x00, 0x0c, 0x21, 0x12, 0xa4, 0x42];
            m.extend_from_slice(&buf[8..20]);
            m.extend_from_slice(&[0x00, 0x20, 0x00, 0x08, 0x00, 0x01, 0xa1, 0x47]);
            m.extend(
                ip.octets()
                    .iter()
                    .zip([0x21, 0x12, 0xa4, 0x42])
                    .map(|(a, k)| a ^ k),
            );
            socket.send_to(&m, client).unwrap();
        }
    });
    addr
}

/// `public_ipv4` of the newest queued `BOOT` or `IP_CHANGED` event.
fn sent_public_ipv4(paths: &Paths, key: &VerifyingKey) -> Option<Ipv4Addr> {
    let item = pending(paths).unwrap().pop().unwrap();
    let event: Event = item.envelope.open(Kind::Event, key).unwrap();
    match event.data {
        EventData::Boot { addresses, .. } | EventData::IpChanged { addresses } => {
            addresses.public_ipv4
        }
        other => panic!("not an address event: {}", other.type_name()),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn public_ipv4_from_stun_goes_out_when_it_changes() {
    let paths = paired("dm-pub4");
    let (secret, mut config) = load(&paths).unwrap();
    let key = secret.signing_key().unwrap().verifying_key();
    let first: Ipv4Addr = "203.0.113.7".parse().unwrap();
    let second: Ipv4Addr = "198.51.100.9".parse().unwrap();
    config.stun_servers = vec![stun_server(vec![first, first, Ipv4Addr::LOCALHOST, second])];
    let endpoint = bind(&secret.signing_key().unwrap(), 0, None).await.unwrap();
    for _ in 0..50 {
        if !addresses(&endpoint, 0).1.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let agent = Agent::open(&paths, &secret, &config).unwrap();
    agent.refresh_public_ipv4(now_ms()).await.unwrap();
    agent.queue_start(&endpoint, now_ms()).unwrap();
    assert_eq!(sent_public_ipv4(&paths, &key), Some(first), "start event");
    let queued = pending(&paths).unwrap().len();

    agent.refresh_public_ipv4(now_ms()).await.unwrap();
    assert!(
        !agent.queue_addr_change(&endpoint, now_ms()).unwrap(),
        "same answer"
    );
    assert!(
        agent.refresh_public_ipv4(now_ms()).await.is_err(),
        "a loopback answer is not a public IPv4"
    );
    assert!(
        !agent.queue_addr_change(&endpoint, now_ms()).unwrap(),
        "a bad answer keeps the last one"
    );
    let agent = Agent::open(&paths, &secret, &config).unwrap();
    assert!(
        !agent.queue_addr_change(&endpoint, now_ms()).unwrap(),
        "a restart keeps the last sent answer"
    );
    assert_eq!(pending(&paths).unwrap().len(), queued);

    agent.refresh_public_ipv4(now_ms()).await.unwrap();
    assert!(
        agent.queue_addr_change(&endpoint, now_ms()).unwrap(),
        "new answer"
    );
    assert_eq!(sent_public_ipv4(&paths, &key), Some(second));
}

#[tokio::test(flavor = "multi_thread")]
async fn damaged_state_and_backup_start_empty_with_the_same_id_and_a_security_event() {
    let paths = paired("dm-reset");
    let (secret, config) = load(&paths).unwrap();
    let key = secret.signing_key().unwrap().verifying_key();
    let endpoint = bind(&secret.signing_key().unwrap(), 0, None).await.unwrap();
    let state = paths.state();
    let backup = state.with_file_name("state.json.bak");

    Agent::open(&paths, &secret, &config)
        .unwrap()
        .queue_start(&endpoint, now_ms())
        .unwrap();
    std::fs::write(&state, b"{damaged").unwrap();
    let queued = Agent::open(&paths, &secret, &config)
        .unwrap()
        .queue_start(&endpoint, now_ms())
        .unwrap();
    assert!(
        !queued.contains(&"SECURITY"),
        "the backup is used: {queued:?}"
    );

    std::fs::write(&state, b"{damaged").unwrap();
    std::fs::write(&backup, b"{damaged").unwrap();
    let agent = Agent::open(&paths, &secret, &config).unwrap();
    let queued = agent.queue_start(&endpoint, now_ms()).unwrap();
    assert!(queued.contains(&"SECURITY"), "{queued:?}");
    let item = pending(&paths).unwrap().pop().unwrap();
    let event: Event = item.envelope.open(Kind::Event, &key).unwrap();
    assert_eq!(event.device_id, secret.device_id);
    assert_eq!(
        event.data,
        EventData::Security {
            kind: SECURITY_STATE_RESET.into(),
            count: 1
        }
    );
    // The reset is reported once, not at each start.
    let queued = Agent::open(&paths, &secret, &config)
        .unwrap()
        .queue_start(&endpoint, now_ms())
        .unwrap();
    assert!(!queued.contains(&"SECURITY"), "{queued:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn start_after_a_crash_on_the_same_boot_sends_recovered_and_after_a_clean_stop_nothing() {
    let paths = paired("dm-crash");
    let (secret, config) = load(&paths).unwrap();
    let key = secret.signing_key().unwrap().verifying_key();
    let endpoint = bind(&secret.signing_key().unwrap(), 0, None).await.unwrap();
    let start = || {
        Agent::open(&paths, &secret, &config)
            .unwrap()
            .queue_start(&endpoint, now_ms())
            .unwrap()
    };
    let has = |queued: &[&str], kind: &str| queued.contains(&kind);

    // The first start has no boot marker on disk, so it reports a boot.
    assert!(has(&start(), "BOOT"));
    // No clean stop: the agent was killed.
    let queued = start();
    assert!(
        has(&queued, "RECOVERED") && !has(&queued, "BOOT"),
        "{queued:?}"
    );
    let item = pending(&paths)
        .unwrap()
        .into_iter()
        .rfind(|i| i.event_type == "RECOVERED")
        .unwrap();
    let event: Event = item.envelope.open(Kind::Event, &key).unwrap();
    let EventData::Recovered { reason, .. } = event.data else {
        panic!("not RECOVERED");
    };
    assert_eq!(reason, RECOVERED_AGENT_CRASH);

    let agent = Agent::open(&paths, &secret, &config).unwrap();
    agent.queue_start(&endpoint, now_ms()).unwrap();
    agent.stopped().unwrap();
    let queued = start();
    assert!(!has(&queued, "RECOVERED"), "clean stop: {queued:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn network_outage_of_30_minutes_gives_one_recovered_with_its_length() {
    let paths = paired("dm-outage");
    let (secret, mut config) = load(&paths).unwrap();
    let key = secret.signing_key().unwrap().verifying_key();
    let first: Ipv4Addr = "203.0.113.7".parse().unwrap();
    let second: Ipv4Addr = "198.51.100.9".parse().unwrap();
    let none = Ipv4Addr::LOCALHOST;
    config.stun_servers = vec![stun_server(vec![first, none, first, none, none, second])];
    let endpoint = bind(&secret.signing_key().unwrap(), 0, None).await.unwrap();
    for _ in 0..50 {
        if !addresses(&endpoint, 0).1.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let t0 = now_ms();
    let min = |m: u64| t0 + m * 60_000;

    let agent = Agent::open(&paths, &secret, &config).unwrap();
    agent.refresh_public_ipv4(t0).await.unwrap();
    agent.queue_start(&endpoint, t0).unwrap();
    assert_eq!(agent.next_public_ipv4_ask(), PUBLIC_IPV4_EVERY);
    let queued = pending(&paths).unwrap().len();

    assert!(agent.refresh_public_ipv4(min(1)).await.is_err());
    assert_eq!(agent.next_public_ipv4_ask(), PUBLIC_IPV4_RETRY, "ask soon");
    agent.refresh_public_ipv4(min(10)).await.unwrap();
    assert!(
        !agent.queue_addr_change(&endpoint, min(10)).unwrap(),
        "a 9-minute outage gives no event"
    );
    assert_eq!(agent.next_public_ipv4_ask(), PUBLIC_IPV4_EVERY);

    assert!(agent.refresh_public_ipv4(min(20)).await.is_err());
    assert!(agent.refresh_public_ipv4(min(40)).await.is_err());
    agent.refresh_public_ipv4(min(51)).await.unwrap();
    assert!(agent.queue_addr_change(&endpoint, min(51)).unwrap());
    assert!(
        !agent.queue_addr_change(&endpoint, min(52)).unwrap(),
        "one event"
    );

    let items = pending(&paths).unwrap();
    assert_eq!(items.len(), queued + 1);
    let event: Event = items
        .last()
        .unwrap()
        .envelope
        .open(Kind::Event, &key)
        .unwrap();
    let EventData::Recovered {
        reason,
        outage_ms,
        addresses,
        recovered,
    } = event.data
    else {
        panic!("not RECOVERED: {}", event.data.type_name());
    };
    assert_eq!(reason, RECOVERED_NETWORK_OUTAGE);
    assert_eq!(outage_ms, 31 * 60_000, "from the first failed ask");
    assert_eq!(addresses.public_ipv4, Some(second));
    assert!(recovered.is_empty());
}

/// Reason and outage length of every queued `RECOVERED` event, in queue order.
fn recovered_events(paths: &Paths, key: &VerifyingKey) -> Vec<(String, u64)> {
    pending(paths)
        .unwrap()
        .iter()
        .filter(|i| i.event_type == "RECOVERED")
        .map(
            |i| match i.envelope.open::<Event>(Kind::Event, key).unwrap().data {
                EventData::Recovered {
                    reason, outage_ms, ..
                } => (reason, outage_ms),
                other => panic!("not RECOVERED: {}", other.type_name()),
            },
        )
        .collect()
}

fn saved_state(paths: &Paths) -> State {
    match load_json::<State>(&paths.state()).unwrap() {
        Loaded::Primary(s) => s,
        _ => panic!("no readable state file"),
    }
}

/// An agent endpoint with at least one address, and a STUN server with these answers
/// (`LOCALHOST` is not a public address, so it counts as a failed ask).
async fn outage_setup(
    tag: &str,
    answers: Vec<Ipv4Addr>,
) -> (Paths, Secret, Config, VerifyingKey, iroh::Endpoint) {
    let paths = paired(tag);
    let (secret, mut config) = load(&paths).unwrap();
    let key = secret.signing_key().unwrap().verifying_key();
    config.stun_servers = vec![stun_server(answers)];
    let endpoint = bind(&secret.signing_key().unwrap(), 0, None).await.unwrap();
    for _ in 0..50 {
        if !addresses(&endpoint, 0).1.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    (paths, secret, config, key, endpoint)
}

const IP: Ipv4Addr = Ipv4Addr::new(203, 0, 113, 7);
const NONE: Ipv4Addr = Ipv4Addr::LOCALHOST;

#[tokio::test(flavor = "multi_thread")]
async fn outage_across_an_agent_crash_gives_one_network_outage_with_the_full_length() {
    let (paths, secret, config, key, endpoint) =
        outage_setup("dm-out-crash", vec![IP, NONE, NONE, NONE, IP]).await;
    let t0 = now_ms();
    let min = |m: u64| t0 + m * 60_000;

    let agent = Agent::open(&paths, &secret, &config).unwrap();
    agent.refresh_public_ipv4(t0).await.unwrap();
    assert_eq!(agent.queue_start(&endpoint, t0).unwrap(), vec!["BOOT"]);
    assert!(agent.refresh_public_ipv4(min(5)).await.is_err());
    assert_eq!(saved_state(&paths).offline_since, Some(min(5)), "on disk");
    // Killed without a clean stop during the outage.
    drop(agent);

    // Still offline at the start: the crash goes out, the outage keeps its first failed ask.
    let agent = Agent::open(&paths, &secret, &config).unwrap();
    assert!(agent.refresh_public_ipv4(min(20)).await.is_err());
    assert_eq!(
        agent.queue_start(&endpoint, min(20)).unwrap(),
        vec!["RECOVERED"]
    );
    assert_eq!(agent.next_public_ipv4_ask(), PUBLIC_IPV4_RETRY);
    assert!(agent.refresh_public_ipv4(min(30)).await.is_err());
    assert_eq!(saved_state(&paths).offline_since, Some(min(5)));

    agent.refresh_public_ipv4(min(45)).await.unwrap();
    assert!(agent.queue_addr_change(&endpoint, min(45)).unwrap());
    assert!(
        !agent.queue_addr_change(&endpoint, min(46)).unwrap(),
        "once"
    );
    assert_eq!(agent.next_public_ipv4_ask(), PUBLIC_IPV4_EVERY);
    assert_eq!(
        recovered_events(&paths, &key),
        vec![
            (RECOVERED_AGENT_CRASH.to_owned(), 0),
            (RECOVERED_NETWORK_OUTAGE.to_owned(), 40 * 60_000),
        ]
    );
    assert_eq!(saved_state(&paths).offline_since, None, "reported");

    // A later start does not report the outage again.
    agent.stopped().unwrap();
    drop(agent);
    let agent = Agent::open(&paths, &secret, &config).unwrap();
    assert!(agent.queue_start(&endpoint, min(50)).unwrap().is_empty());
    assert_eq!(recovered_events(&paths, &key).len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn network_back_at_the_first_ask_after_a_restart_gives_one_event_per_fact() {
    let (paths, secret, config, key, endpoint) =
        outage_setup("dm-out-start", vec![IP, NONE, IP, NONE, IP]).await;
    let t0 = now_ms();
    let min = |m: u64| t0 + m * 60_000;

    let agent = Agent::open(&paths, &secret, &config).unwrap();
    agent.refresh_public_ipv4(t0).await.unwrap();
    agent.queue_start(&endpoint, t0).unwrap();
    assert!(agent.refresh_public_ipv4(min(1)).await.is_err());
    // A clean stop during the outage: the outage is kept, no crash is reported.
    agent.stopped().unwrap();
    drop(agent);
    let agent = Agent::open(&paths, &secret, &config).unwrap();
    agent.refresh_public_ipv4(min(35)).await.unwrap();
    assert_eq!(
        agent.queue_start(&endpoint, min(35)).unwrap(),
        vec!["RECOVERED"]
    );
    assert_eq!(
        recovered_events(&paths, &key),
        vec![(RECOVERED_NETWORK_OUTAGE.to_owned(), 34 * 60_000)]
    );

    // Killed during a second outage and back at the first ask: one event for the crash, one for
    // the outage. The crash has no length; only `network_outage` carries it.
    assert!(agent.refresh_public_ipv4(min(40)).await.is_err());
    drop(agent);
    let agent = Agent::open(&paths, &secret, &config).unwrap();
    agent.refresh_public_ipv4(min(80)).await.unwrap();
    assert_eq!(
        agent.queue_start(&endpoint, min(80)).unwrap(),
        vec!["RECOVERED", "RECOVERED"]
    );
    assert_eq!(
        recovered_events(&paths, &key)[1..],
        [
            (RECOVERED_AGENT_CRASH.to_owned(), 0),
            (RECOVERED_NETWORK_OUTAGE.to_owned(), 40 * 60_000),
        ]
    );
    assert!(!agent.queue_addr_change(&endpoint, min(81)).unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_short_outage_across_a_restart_gives_nothing() {
    let (paths, secret, config, key, endpoint) =
        outage_setup("dm-out-short", vec![IP, NONE, IP]).await;
    let t0 = now_ms();
    let min = |m: u64| t0 + m * 60_000;

    let agent = Agent::open(&paths, &secret, &config).unwrap();
    agent.refresh_public_ipv4(t0).await.unwrap();
    agent.queue_start(&endpoint, t0).unwrap();
    assert!(agent.refresh_public_ipv4(min(5)).await.is_err());
    agent.stopped().unwrap();
    drop(agent);
    let queued = pending(&paths).unwrap().len();

    let agent = Agent::open(&paths, &secret, &config).unwrap();
    agent.refresh_public_ipv4(min(34)).await.unwrap();
    assert!(agent.queue_start(&endpoint, min(34)).unwrap().is_empty());
    assert_eq!(
        pending(&paths).unwrap().len(),
        queued,
        "29 minutes: no event"
    );
    assert!(recovered_events(&paths, &key).is_empty());
    assert_eq!(saved_state(&paths).offline_since, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_outage_across_a_reboot_gives_boot_only() {
    let (paths, secret, config, key, endpoint) =
        outage_setup("dm-out-boot", vec![IP, NONE, IP]).await;
    let t0 = now_ms();
    let min = |m: u64| t0 + m * 60_000;

    let agent = Agent::open(&paths, &secret, &config).unwrap();
    agent.refresh_public_ipv4(t0).await.unwrap();
    agent.queue_start(&endpoint, t0).unwrap();
    assert!(agent.refresh_public_ipv4(min(5)).await.is_err());
    drop(agent);
    // The device booted: another boot marker is on disk.
    let mut state = saved_state(&paths);
    state.boot_id = Some("1000000000".into());
    save_json(&paths.state(), &state).unwrap();

    let agent = Agent::open(&paths, &secret, &config).unwrap();
    agent.refresh_public_ipv4(min(90)).await.unwrap();
    assert_eq!(agent.queue_start(&endpoint, min(90)).unwrap(), vec!["BOOT"]);
    assert!(!agent.queue_addr_change(&endpoint, min(91)).unwrap());
    assert!(recovered_events(&paths, &key).is_empty());
    assert_eq!(saved_state(&paths).offline_since, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_outage_start_that_the_clock_makes_impossible_gives_nothing() {
    let (paths, secret, config, key, endpoint) =
        outage_setup("dm-out-clock", vec![IP, NONE, IP, IP]).await;
    let t0 = now_ms();
    let min = |m: u64| t0 + m * 60_000;

    let agent = Agent::open(&paths, &secret, &config).unwrap();
    agent.refresh_public_ipv4(t0).await.unwrap();
    agent.queue_start(&endpoint, t0).unwrap();
    // The first failed ask is two hours ahead of the next answer: the clock went back.
    assert!(agent.refresh_public_ipv4(min(120)).await.is_err());
    agent.stopped().unwrap();
    drop(agent);
    let queued = pending(&paths).unwrap().len();
    let agent = Agent::open(&paths, &secret, &config).unwrap();
    agent.refresh_public_ipv4(min(60)).await.unwrap();
    assert!(agent.queue_start(&endpoint, min(60)).unwrap().is_empty());
    assert_eq!(saved_state(&paths).offline_since, None, "dropped");
    agent.stopped().unwrap();
    drop(agent);

    // A start before this boot (1970): the clock jumped forward since.
    let mut state = saved_state(&paths);
    state.offline_since = Some(1_000);
    save_json(&paths.state(), &state).unwrap();
    let agent = Agent::open(&paths, &secret, &config).unwrap();
    agent.refresh_public_ipv4(min(61)).await.unwrap();
    assert!(agent.queue_start(&endpoint, min(61)).unwrap().is_empty());
    assert_eq!(pending(&paths).unwrap().len(), queued);
    assert!(recovered_events(&paths, &key).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_state_file_of_an_older_agent_loads_and_keeps_its_fields() {
    let (paths, secret, config, key, endpoint) = outage_setup("dm-out-old", vec![NONE, IP]).await;
    let t0 = now_ms();
    let min = |m: u64| t0 + m * 60_000;
    // What an agent before this field wrote, on this boot, cleanly stopped.
    let old = format!(
        r#"{{"last_seq":{t0},"sent_addrs":["192.0.2.1:47100"],"sent_public_ipv4":"203.0.113.7","boot_id":"{}","running":false}}"#,
        devicemesh_agent::power::boot_id()
    );
    std::fs::write(paths.state(), old).unwrap();
    let state = saved_state(&paths);
    assert_eq!((state.last_seq, state.offline_since), (t0, None));
    assert_eq!(state.sent_public_ipv4, Some(IP));

    let agent = Agent::open(&paths, &secret, &config).unwrap();
    assert!(agent.refresh_public_ipv4(t0).await.is_err());
    // Same boot, clean stop: no `BOOT`, no `RECOVERED`; the endpoint addresses differ.
    assert_eq!(
        agent.queue_start(&endpoint, t0).unwrap(),
        vec!["IP_CHANGED"]
    );
    agent.refresh_public_ipv4(min(30)).await.unwrap();
    assert!(agent.queue_addr_change(&endpoint, min(30)).unwrap());
    assert_eq!(
        recovered_events(&paths, &key),
        vec![(RECOVERED_NETWORK_OUTAGE.to_owned(), 30 * 60_000)]
    );
}
