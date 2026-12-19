//! Remote desktop over iroh (ADR 0026, step 3): the controller sends a grant, a viewer with its
//! own key dials the agent with the desktop ALPN, and a fake helper answers. Linux, localhost.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_agent::desktop::testing::OneHelper;
use devicemesh_agent::desktop::{Desktop, HelperIo};
use devicemesh_agent::net::bind as agent_bind;
use devicemesh_agent::node::{Agent, serve};
use devicemesh_agent::{PairInput, Paths, load, now_ms, pair};
use devicemesh_bot::dial::{self, Target};
use devicemesh_framing::{Limit, read_body, write_body};
use devicemesh_protocol::*;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;

struct Setup {
    controller: SigningKey,
    owner_id: OwnerId,
    target: Target,
}

/// A paired agent with remote desktop on or off. With it on, the helper sends one `Screen`.
async fn start(enabled: bool) -> Setup {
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
    let dir = std::env::temp_dir().join(format!(
        "dm-desktop-{}-{}",
        std::process::id(),
        Uuid::new_v4()
    ));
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
    let mut agent = Agent::open(&paths, &secret, &config).unwrap();
    let helper = OneHelper::new(|| {
        Box::pin(async {
            let (ours, mut theirs) = tokio::io::duplex(1 << 16);
            tokio::spawn(async move {
                // The consent setting, then Start.
                let _consent = read_body(&mut theirs, Limit::PIPE).await;
                let _start = read_body(&mut theirs, Limit::PIPE).await;
                let screen = ToViewer::Screen {
                    width: 1280,
                    height: 720,
                };
                let _ = write_body(&mut theirs, &screen.encode().unwrap(), Limit::PIPE).await;
                while let Ok(Some(_)) = read_body(&mut theirs, Limit::PIPE).await {}
            });
            Some(Box::new(ours) as Box<dyn HelperIo>)
        })
    });
    agent.desktop = Desktop::new(enabled, Some(Arc::new(helper)));
    let endpoint = agent_bind(&secret.signing_key().unwrap(), 0, None)
        .await
        .unwrap();
    let port = endpoint
        .bound_sockets()
        .into_iter()
        .find(SocketAddr::is_ipv4)
        .unwrap()
        .port();
    tokio::spawn(serve(Arc::new(agent), endpoint));
    Setup {
        controller,
        owner_id,
        target: Target {
            device_id: secret.device_id,
            key: secret.signing_key().unwrap().verifying_key(),
            addrs: vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port))],
            relay: None,
        },
    }
}

async fn send(s: &Setup, op: Op) -> OpState {
    let ep = dial::bind(&s.controller, None).await.unwrap();
    dial::run(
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
    .result
    .state
}

fn grant_for(viewer: &SigningKey, id: Uuid) -> DesktopGrant {
    DesktopGrant {
        viewer_key: ViewerKey(viewer.verifying_key().to_bytes()),
        mode: DesktopMode::View,
        expires_at: now_ms() + 60_000,
        session_id: id,
    }
}

/// Dial as a viewer, send `Hello`, return the first message from the agent after `Targets`.
/// A granted session starts with the helper's one target (ADR 0027).
async fn view(s: &Setup, viewer: &SigningKey, id: Uuid) -> Option<ToViewer> {
    let ep = dial::bind(viewer, None).await.unwrap();
    let addr =
        iroh::EndpointAddr::new(iroh::PublicKey::from_bytes(s.target.key.as_bytes()).unwrap())
            .with_ip_addr(s.target.addrs[0]);
    let conn = ep.connect(addr, DESKTOP_ALPN).await.ok()?;
    let (mut send, mut recv) = conn.open_bi().await.ok()?;
    write_body(
        &mut send,
        &ToAgent::Hello { session_id: id }.encode(),
        Limit::FIRST,
    )
    .await
    .ok()?;
    let mut body = read_body(&mut recv, Limit::DESKTOP).await.ok()??;
    if let ToViewer::Targets(targets) = ToViewer::decode(&body).unwrap() {
        assert_eq!(targets.len(), 1);
        body = read_body(&mut recv, Limit::DESKTOP).await.ok()??;
    }
    // Leave as a real viewer does, so the agent frees the connection slot at once.
    conn.close(0u32.into(), b"done");
    ep.close().await;
    Some(ToViewer::decode(&body).unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_granted_viewer_sees_the_screen_once_and_other_keys_are_denied() {
    let s = start(true).await;
    let viewer = generate_signing_key().unwrap();
    let id = Uuid::new_v4();
    let state = send(&s, Op::DesktopGrant(grant_for(&viewer, id))).await;
    assert_eq!(
        state,
        OpState::Completed {
            output: Some("granted".into())
        }
    );

    let stranger = generate_signing_key().unwrap();
    assert_eq!(
        view(&s, &stranger, id).await,
        Some(ToViewer::End(EndReason::Denied))
    );
    assert_eq!(
        view(&s, &viewer, id).await,
        Some(ToViewer::Screen {
            width: 1280,
            height: 720
        })
    );
    assert_eq!(
        view(&s, &viewer, id).await,
        Some(ToViewer::End(EndReason::Denied))
    );
    assert_eq!(
        send(&s, Op::DesktopStop).await,
        OpState::Completed {
            output: Some("no session".into())
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn with_remote_desktop_off_grants_fail_and_viewers_are_closed() {
    let s = start(false).await;
    let viewer = generate_signing_key().unwrap();
    let id = Uuid::new_v4();
    let state = send(&s, Op::DesktopGrant(grant_for(&viewer, id))).await;
    assert!(
        matches!(&state, OpState::Failed { reason } if reason.contains("off")),
        "{state:?}"
    );
    assert_eq!(view(&s, &viewer, id).await, None);
}
