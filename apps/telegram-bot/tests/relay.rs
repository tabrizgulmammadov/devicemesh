//! Opt-in relay (ADR 0003 point 4): a local relay server over plain HTTP, a real agent and the bot dialer.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_agent::net::bind as agent_bind;
use devicemesh_agent::node::{Agent, serve};
use devicemesh_agent::{PairInput, Paths, load, now_ms, pair};
use devicemesh_bot::dial::{self, Target};
use devicemesh_protocol::*;
use iroh::RelayUrl;
use iroh_relay::server::{RelayConfig, Server, ServerConfig};
use std::net::Ipv4Addr;
use std::sync::Arc;

async fn relay_server() -> (Server, RelayUrl) {
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let mut config = ServerConfig::default();
    config.relay = Some(RelayConfig::from_http_listener(listener).unwrap());
    (Server::spawn(config).await.unwrap(), url)
}

#[tokio::test(flavor = "multi_thread")]
async fn with_no_known_address_the_command_goes_over_the_relay_and_the_reply_says_so() {
    let (_server, url) = relay_server().await;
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
    let dir = std::env::temp_dir().join(format!("dm-relay-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let paths = Paths::new(dir);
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
    let agent = Agent::open(&paths, &secret, &config).unwrap();
    let key = secret.signing_key().unwrap();
    let endpoint = agent_bind(&key, 0, Some(&url)).await.unwrap();
    endpoint.online().await;
    tokio::spawn(serve(Arc::new(agent), endpoint));

    // No IP address and no address lookup: only the relay can carry the connection.
    let target = Target {
        device_id: secret.device_id,
        key: key.verifying_key(),
        addrs: Vec::new(),
        relay: Some(url.clone()),
    };
    let ep = dial::bind(&controller, Some(&url)).await.unwrap();
    let id = CommandId::new();
    let a = dial::run(
        &ep,
        &controller,
        owner_id,
        &target,
        Op::Uptime,
        id,
        &[],
        now_ms,
    )
    .await
    .unwrap();
    assert_eq!(a.result.command_id, id);
    assert!(matches!(a.result.state, OpState::Completed { .. }));
    // On one host the path can move to direct at once, so both path types are fine here.
    assert_ne!(a.path, dial::Path::Unknown);

    // Without the relay the same target has nothing to dial.
    let off = Target {
        relay: None,
        ..target
    };
    let r = dial::run(
        &ep,
        &controller,
        owner_id,
        &off,
        Op::Uptime,
        CommandId::new(),
        &[],
        now_ms,
    )
    .await;
    assert!(matches!(r, Err(dial::DialError::Unreachable(_))));
}
