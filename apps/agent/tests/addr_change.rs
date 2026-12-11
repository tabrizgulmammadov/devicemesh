//! `IP_CHANGED` after start (docs/NETWORKING.md): queued only when the address set differs from the last sent set.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_agent::node::{Agent, State, addresses, bind};
use devicemesh_agent::{PairInput, Paths, load, now_ms, pair, pending};
use devicemesh_protocol::*;
use devicemesh_store::{Loaded, load_json, save_json};
use std::time::Duration;

fn ip_changed(paths: &Paths) -> usize {
    pending(paths)
        .unwrap()
        .iter()
        .filter(|i| i.event_type == "IP_CHANGED")
        .count()
}

#[tokio::test(flavor = "multi_thread")]
async fn ip_changed_is_queued_once_per_new_address_set() {
    let dir = std::env::temp_dir().join(format!("dm-addr-{}", std::process::id()));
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
    let (secret, config) = load(&paths).unwrap();
    let endpoint = bind(&secret.signing_key().unwrap(), 0).await.unwrap();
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
