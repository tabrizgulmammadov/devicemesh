//! ADR 0032: a local relay asks the bot's loopback check about each endpoint, as `iroh-relay`
//! does with `access.http`. An approved device gets the relay; another device does not.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_agent::net::bind as agent_bind;
use devicemesh_agent::node::{Agent, serve};
use devicemesh_agent::{PairInput, Paths, load, now_ms, pair};
use devicemesh_bot::dial::{self, Target};
use devicemesh_bot::relay_access::{self, Allowed};
use devicemesh_protocol::*;
use iroh::RelayUrl;
use iroh_relay::server::{Access, AccessControl, ClientRequest, RelayConfig, Server, ServerConfig};
use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// What `iroh-relay` does with `access.http` (its `src/main.rs`): a POST with the hex endpoint
/// ID in `X-Iroh-Endpoint-Id`; only `200` with the text `true` admits.
#[derive(Debug)]
struct HttpCheck(SocketAddr);

impl AccessControl for HttpCheck {
    async fn on_connect(&self, request: &ClientRequest) -> Access {
        let ask = async {
            let mut s = tokio::net::TcpStream::connect(self.0).await.ok()?;
            let req = format!(
                "POST {} HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Iroh-Endpoint-Id: {}\r\n\
                 Content-Length: 0\r\nConnection: close\r\n\r\n",
                relay_access::PATH,
                request.endpoint_id()
            );
            s.write_all(req.as_bytes()).await.ok()?;
            let mut text = String::new();
            s.read_to_string(&mut text).await.ok()?;
            Some(text.starts_with("HTTP/1.1 200") && text.ends_with("\r\n\r\ntrue"))
        };
        if ask.await == Some(true) {
            Access::Allow
        } else {
            Access::Deny { reason: None }
        }
    }
}

async fn relay_server(check: SocketAddr) -> (Server, RelayUrl) {
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let mut relay = RelayConfig::from_http_listener(listener).unwrap();
    relay.access = Arc::new(HttpCheck(check));
    let mut config = ServerConfig::default();
    config.relay = Some(relay);
    (Server::spawn(config).await.unwrap(), url)
}

fn paired(controller: &SigningKey, owner_id: OwnerId, name: &str) -> Paths {
    let code = PairingCode {
        pairing_id: PairingId::new(),
        secret: random_bytes().unwrap(),
        owner_id,
        controller_key: controller.verifying_key(),
        expires_at: now_ms() + 600_000,
        relay_url: None,
    };
    let dir = std::env::temp_dir().join(format!("dm-relay-access-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let paths = Paths::new(dir);
    pair(
        &paths,
        PairInput {
            code: &code.encode(),
            alias: name,
            mail_address: "owner@example.com",
            smtp_server: "smtp.example.com:465",
            mail_password: "unused".into(),
            now_ms: now_ms(),
        },
    )
    .unwrap();
    paths
}

/// Start the agent on the relay. `true`: the relay took it within 5 s.
async fn start(paths: &Paths, url: &RelayUrl) -> (Target, bool) {
    let (secret, config) = load(paths).unwrap();
    let agent = Agent::open(paths, &secret, &config).unwrap();
    let key = secret.signing_key().unwrap();
    let endpoint = agent_bind(&key, 0, Some(url)).await.unwrap();
    let online = tokio::time::timeout(Duration::from_secs(5), endpoint.online())
        .await
        .is_ok();
    tokio::spawn(serve(Arc::new(agent), endpoint));
    let target = Target {
        device_id: secret.device_id,
        key: key.verifying_key(),
        addrs: Vec::new(),
        relay: Some(url.clone()),
    };
    (target, online)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_relay_serves_the_approved_device_and_refuses_another() {
    let controller = generate_signing_key().unwrap();
    let owner_id = OwnerId::new();
    let approved = paired(&controller, owner_id, "APPROVED");
    let other = paired(&controller, owner_id, "OTHER");
    let approved_key = load(&approved).unwrap().0.signing_key().unwrap();

    let allowed = Allowed::default();
    allowed.set(HashSet::from([
        controller.verifying_key().to_bytes(),
        approved_key.verifying_key().to_bytes(),
    ]));
    let listener = relay_access::bind("127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    let check = listener.local_addr().unwrap();
    tokio::spawn(relay_access::serve(listener, allowed));
    let (_server, url) = relay_server(check).await;

    let ep = dial::bind(&controller, Some(&url)).await.unwrap();
    let run = |target: Target| {
        let (ep, controller) = (ep.clone(), controller.clone());
        async move {
            dial::run(
                &ep,
                &controller,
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

    // Approved: no IP address, so only the relay carries the command.
    let (target, online) = start(&approved, &url).await;
    assert!(online, "the relay refused an approved device");
    let a = run(target).await.unwrap();
    assert!(matches!(a.result.state, OpState::Completed { .. }));

    // Not in the set: the relay never takes it, and the bot cannot reach it.
    let (target, online) = start(&other, &url).await;
    assert!(!online, "the relay took a device that is not approved");
    assert!(matches!(
        run(target).await,
        Err(dial::DialError::Unreachable(_))
    ));
}
