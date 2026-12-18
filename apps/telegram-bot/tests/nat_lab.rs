//! Network lab (docs/TESTING.md, Network): a real agent behind real NAT rules, dialed by the bot.
//!
//! Every test here is ignored: it needs Linux, root, `ip`, `iptables` and `ip6tables`, and the
//! topology that `scripts/lab/nat-lab.sh` builds in network namespaces before it runs each test
//! inside the namespace `lab-wan` (the internet side). The agent runs in a child process in the
//! namespace `lab-dev`, behind the router that the script sets up for that test.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_agent::net::{addresses, bind as agent_bind};
use devicemesh_agent::node::{Agent, serve};
use devicemesh_agent::{PairInput, Paths, load, now_ms, pair};
use devicemesh_bot::dial::{self, Target};
use devicemesh_protocol::*;
use iroh::RelayUrl;
use iroh_relay::server::{RelayConfig, Server, ServerConfig};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Arc;
use std::time::Duration;

/// Fixed agent port, so the router can open it for the IPv6 test.
const AGENT_PORT: u16 = 41641;
/// The router's address on the internet side: what a STUN server would answer the agent.
const ROUTER_WAN: Ipv4Addr = Ipv4Addr::new(203, 0, 113, 2);
/// The address of `lab-wan` on the link to the router: the relay listens here.
const WAN: Ipv4Addr = Ipv4Addr::new(203, 0, 113, 1);

/// The agent side, started by `Lab::start` in `lab-dev`. Does nothing in a normal test run.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "child process of the network lab"]
async fn lab_agent() {
    let Ok(dir) = std::env::var("DM_LAB_AGENT") else {
        return;
    };
    let paths = Paths::new(&dir);
    let relay: Option<RelayUrl> = std::env::var("DM_LAB_RELAY")
        .ok()
        .map(|u| u.parse().unwrap());
    let (secret, config) = load(&paths).unwrap();
    let agent = Agent::open(&paths, &secret, &config).unwrap();
    let key = secret.signing_key().unwrap();
    let endpoint = agent_bind(&key, AGENT_PORT, relay.as_ref()).await.unwrap();
    if relay.is_some() {
        tokio::time::timeout(Duration::from_secs(20), endpoint.online())
            .await
            .expect("the agent did not reach the relay");
    } else {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let (found, _) = addresses(&endpoint, now_ms());
    write_atomic(
        &Path::new(&dir).join("lab-addrs.json"),
        &serde_json::to_vec(&found).unwrap(),
    );
    serve(Arc::new(agent), endpoint).await;
}

/// The owner's relay, started by `Lab::start` in `lab-wan`. Does nothing in a normal test run.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "child process of the network lab"]
async fn lab_relay() {
    let Ok(dir) = std::env::var("DM_LAB_RELAY_DIR") else {
        return;
    };
    let listener = std::net::TcpListener::bind((WAN, 0)).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let mut config = ServerConfig::default();
    config.relay = Some(RelayConfig::from_http_listener(listener).unwrap());
    let _server = Server::spawn(config).await.unwrap();
    write_atomic(&Path::new(&dir).join("lab-relay-url"), url.as_bytes());
    std::future::pending::<()>().await;
}

fn write_atomic(file: &Path, bytes: &[u8]) {
    std::fs::write(file.with_extension("tmp"), bytes).unwrap();
    std::fs::rename(file.with_extension("tmp"), file).unwrap();
}

/// Wait up to 30 s for a file that a child process writes.
async fn wait_for(file: &Path) -> Vec<u8> {
    for _ in 0..300 {
        if let Ok(bytes) = std::fs::read(file) {
            return bytes;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{} did not appear", file.display());
}

/// Start this test binary's child test `name` in namespace `ns`.
fn child(ns: &str, name: &str, env: &[(&str, &str)]) -> Child {
    let mut cmd = Command::new("ip");
    cmd.args(["netns", "exec", ns])
        .arg(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", name, "--nocapture"]);
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.spawn().unwrap()
}

/// A paired agent running in `lab-dev`, and the bot's view of it.
struct Lab {
    children: Vec<Child>,
    controller: SigningKey,
    owner_id: OwnerId,
    target: Target,
}

impl Drop for Lab {
    fn drop(&mut self) {
        for c in &mut self.children {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Lab {
    /// Pair a new agent, start it in `lab-dev`, and build the dial target from its addresses as
    /// the registry would: the agent's own set, plus the router's address as the public IPv4.
    async fn start(name: &str, with_relay: bool) -> Self {
        let dir: PathBuf =
            std::env::temp_dir().join(format!("dm-lab-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir_s = dir.to_str().unwrap();
        let mut children = Vec::new();

        let relay: Option<RelayUrl> = if with_relay {
            children.push(child(
                "lab-wan",
                "lab_relay",
                &[("DM_LAB_RELAY_DIR", dir_s)],
            ));
            let url = wait_for(&dir.join("lab-relay-url")).await;
            Some(String::from_utf8(url).unwrap().parse().unwrap())
        } else {
            None
        };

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
        let agent_dir = dir.join("agent");
        let paths = Paths::new(&agent_dir);
        pair(
            &paths,
            PairInput {
                code: &code.encode(),
                alias: "LAB-PC",
                mail_address: "owner@example.com",
                smtp_server: "smtp.example.com:465",
                mail_password: "unused".into(),
                now_ms: now_ms(),
            },
        )
        .unwrap();
        let (secret, _) = load(&paths).unwrap();

        let relay_s = relay.as_ref().map(ToString::to_string);
        let mut env = vec![("DM_LAB_AGENT", agent_dir.to_str().unwrap())];
        if let Some(url) = &relay_s {
            env.push(("DM_LAB_RELAY", url));
        }
        children.push(child("lab-dev", "lab_agent", &env));

        let bytes = wait_for(&agent_dir.join("lab-addrs.json")).await;
        let mut found: Addresses = serde_json::from_slice(&bytes).unwrap();
        found.public_ipv4 = Some(ROUTER_WAN);
        let addrs = dial::socket_addrs(&found);
        println!("agent addresses: {addrs:?}");

        let target = Target {
            device_id: secret.device_id,
            key: secret.signing_key().unwrap().verifying_key(),
            addrs,
            relay,
        };
        Lab {
            children,
            controller,
            owner_id,
            target,
        }
    }

    /// One `uptime` from a new bot endpoint, in the namespace this test runs in.
    async fn uptime(&self) -> Result<dial::Answer, dial::DialError> {
        let ep = self.endpoint().await;
        self.uptime_on(&ep).await
    }

    async fn endpoint(&self) -> iroh::Endpoint {
        dial::bind(&self.controller, self.target.relay.as_ref())
            .await
            .unwrap()
    }

    async fn uptime_on(&self, ep: &iroh::Endpoint) -> Result<dial::Answer, dial::DialError> {
        let started = std::time::Instant::now();
        let r = dial::run(
            ep,
            &self.controller,
            self.owner_id,
            &self.target,
            Op::Uptime,
            CommandId::new(),
            &[],
            now_ms,
        )
        .await;
        match &r {
            Ok(a) => println!(
                "answer after {:?}: path {:?}, rtt {} ms",
                started.elapsed(),
                a.path,
                a.rtt_ms
            ),
            Err(e) => println!("error after {:?}: {e}", started.elapsed()),
        }
        r
    }

    /// Two `uptime`s from one bot endpoint, 5 s apart: the second shows where iroh settled.
    async fn settled_path(&self) -> dial::Path {
        let ep = self.endpoint().await;
        assert_completed(&self.uptime_on(&ep).await);
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_completed(&self.uptime_on(&ep).await).path
    }
}

fn assert_completed(r: &Result<dial::Answer, dial::DialError>) -> &dial::Answer {
    let a = r.as_ref().expect("the device did not answer");
    assert!(matches!(a.result.state, OpState::Completed { .. }), "{a:?}");
    a
}

fn assert_unreachable(r: &Result<dial::Answer, dial::DialError>) {
    assert!(
        matches!(r, Err(dial::DialError::Unreachable(reason)) if !reason.is_empty()),
        "{r:?}"
    );
}

/// Topology `symmetric`: the router maps each destination to a new random port and drops new
/// inbound traffic, IPv4 and IPv6.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "network lab: run by scripts/lab/nat-lab.sh"]
async fn symmetric_nat_without_relay_is_unreachable_with_a_reason() {
    let lab = Lab::start("sym", false).await;
    assert_unreachable(&lab.uptime().await);
}

/// Topology `symmetric`, with the owner's relay on the internet side.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "network lab: run by scripts/lab/nat-lab.sh"]
async fn symmetric_nat_with_relay_answers_and_names_the_path() {
    let lab = Lab::start("sym-relay", true).await;
    let a = assert_completed(&lab.uptime().await).path;
    assert_ne!(a, dial::Path::Unknown);
}

/// Topology `cgnat`: the device is behind a home router and a carrier NAT in `100.64.0.0/10`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "network lab: run by scripts/lab/nat-lab.sh"]
async fn cgnat_without_relay_is_unreachable_with_a_reason() {
    let lab = Lab::start("cgnat", false).await;
    assert_unreachable(&lab.uptime().await);
}

/// Topology `cgnat`, with the owner's relay on the internet side.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "network lab: run by scripts/lab/nat-lab.sh"]
async fn cgnat_with_relay_answers_and_names_the_path() {
    let lab = Lab::start("cgnat-relay", true).await;
    let a = assert_completed(&lab.uptime().await).path;
    assert_ne!(a, dial::Path::Unknown);
}

/// Topology `ipv6-open`: IPv4 is behind NAT, IPv6 is routed and the router lets UDP in to the
/// agent port only. The bot reaches the device directly over its public IPv6 address.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "network lab: run by scripts/lab/nat-lab.sh"]
async fn public_ipv6_with_an_open_port_is_a_direct_path() {
    let lab = Lab::start("v6", false).await;
    let path = assert_completed(&lab.uptime().await).path;
    let dial::Path::Direct(SocketAddr::V6(addr)) = path else {
        panic!("not direct over IPv6: {path:?}");
    };
    assert_eq!(addr.port(), AGENT_PORT);
}

/// Topology `udp-blocked`: the router forwards no UDP at all, so only the relay (HTTP over TCP)
/// can carry the connection.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "network lab: run by scripts/lab/nat-lab.sh"]
async fn udp_blocked_goes_over_the_relay() {
    let lab = Lab::start("udp-relay", true).await;
    assert_eq!(
        assert_completed(&lab.uptime().await).path,
        dial::Path::Relay
    );
}

/// Topology `both-nat`: the bot is behind its own home router too, as on a home PC. The lab relay
/// is plain HTTP without QUIC address discovery, so neither side learns its public address and
/// the relay carries the connection, also after 5 s. A relay with QUIC address discovery (TLS)
/// could move it to a direct path: not checked here.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "network lab: run by scripts/lab/nat-lab.sh"]
async fn bot_and_device_behind_nat_answer_over_the_relay() {
    let lab = Lab::start("both-nat", true).await;
    assert_eq!(lab.settled_path().await, dial::Path::Relay);
}
