//! `IP_CHANGED` after start (docs/NETWORKING.md): queued only when the address set differs from the last sent set.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_agent::net::{addresses, bind};
use devicemesh_agent::node::{Agent, PUBLIC_IPV4_EVERY, PUBLIC_IPV4_RETRY, State};
use devicemesh_agent::{PairInput, Paths, load, now_ms, pair, pending};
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
