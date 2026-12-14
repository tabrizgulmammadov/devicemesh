//! The viewer core end to end over iroh on localhost (ADR 0026, step 5): a real agent with a fake
//! desktop helper, a grant sent by the bot dialer, and the viewer dialing with its own key.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_agent::desktop::{ConnectHelper, Desktop, HelperIo, read_body, write_body};
use devicemesh_agent::net::bind as agent_bind;
use devicemesh_agent::node::{Agent, serve};
use devicemesh_agent::{PairInput, Paths, load, now_ms, pair};
use devicemesh_bot::dial::{self, Target};
use devicemesh_protocol::*;
use devicemesh_view::session::{Ended, Session, Status, parse_link};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

const WAIT: Duration = Duration::from_secs(20);

struct Device {
    controller: SigningKey,
    owner_id: OwnerId,
    target: Target,
    /// Bodies the fake helper got from the agent after the start body.
    helper_got: mpsc::UnboundedReceiver<Vec<u8>>,
}

/// BGRA pixel (i, j) of a test tile, before the viewer turns it into RGBA.
fn bgra(i: u16, j: u16) -> [u8; 4] {
    [i as u8, j as u8, 100 + (i + j) as u8 % 100, 0]
}

fn tile(x: u16, y: u16, w: u16, h: u16) -> Tile {
    let mut raw = Vec::new();
    for j in 0..h {
        for i in 0..w {
            raw.extend(bgra(i, j));
        }
    }
    Tile {
        x,
        y,
        w,
        h,
        zstd: zstd::bulk::compress(&raw, 1).unwrap(),
    }
}

/// A paired agent with remote desktop on. Its fake helper sends `script`, then passes on what
/// it gets from the agent.
async fn start(script: Vec<ToViewer>) -> Device {
    let controller = generate_signing_key().unwrap();
    let owner_id = OwnerId::new();
    let code = PairingCode {
        pairing_id: PairingId::new(),
        secret: random_bytes().unwrap(),
        owner_id,
        controller_key: controller.verifying_key(),
        expires_at: now_ms() + 600_000,
    };
    let dir =
        std::env::temp_dir().join(format!("dm-view-{}-{}", std::process::id(), Uuid::new_v4()));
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
    let (got_tx, helper_got) = mpsc::unbounded_channel();
    let script = Arc::new(script);
    let helper: ConnectHelper = Arc::new(move || {
        let script = script.clone();
        let got_tx = got_tx.clone();
        Box::pin(async move {
            let (ours, mut theirs) = tokio::io::duplex(1 << 20);
            tokio::spawn(async move {
                let _start = read_body(&mut theirs).await;
                for msg in script.iter() {
                    write_body(&mut theirs, &msg.encode().unwrap())
                        .await
                        .unwrap();
                }
                while let Ok(Some(body)) = read_body(&mut theirs).await {
                    let _ = got_tx.send(body);
                }
            });
            Some(Box::new(ours) as Box<dyn HelperIo>)
        })
    });
    agent.desktop = Desktop::new(true, Some(helper));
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
    Device {
        controller,
        owner_id,
        target: Target {
            device_id: secret.device_id,
            key: secret.signing_key().unwrap().verifying_key(),
            addrs: vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port))],
            relay: None,
        },
        helper_got,
    }
}

/// Have the controller grant a session to `viewer`, and return the link the bot would send.
async fn grant(d: &Device, viewer: &SigningKey, mode: DesktopMode) -> String {
    let session_id = Uuid::new_v4();
    let grant = DesktopGrant {
        viewer_key: ViewerKey(viewer.verifying_key().to_bytes()),
        mode,
        expires_at: now_ms() + 60_000,
        session_id,
    };
    let ep = dial::bind(&d.controller, None).await.unwrap();
    let answer = dial::run(
        &ep,
        &d.controller,
        d.owner_id,
        &d.target,
        Op::DesktopGrant(grant),
        CommandId::new(),
        &[],
        now_ms,
    )
    .await
    .unwrap();
    assert_eq!(
        answer.result.state,
        OpState::Completed {
            output: Some("granted".into())
        }
    );
    ep.close().await;
    ViewerLink {
        device_id: d.target.device_id,
        device_key: d.target.key,
        session_id,
        mode,
        addrs: d.target.addrs.clone(),
        relay: None,
    }
    .to_url()
}

fn open(viewer: &SigningKey, link: &str) -> Session {
    let link = parse_link(link).unwrap();
    Session::start(&tokio::runtime::Handle::current(), viewer, &link, || {})
}

fn screen_and_frame() -> Vec<ToViewer> {
    vec![
        ToViewer::Screen {
            width: 100,
            height: 70,
        },
        ToViewer::Frame {
            number: 1,
            tiles: vec![tile(0, 0, 64, 64), tile(64, 64, 36, 6)],
        },
    ]
}

/// The RGBA value the viewer should show for BGRA pixel (i, j) of a tile.
fn rgba(i: u16, j: u16) -> [u8; 4] {
    let p = bgra(i, j);
    [p[2], p[1], p[0], 255]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_control_session_draws_the_tiles_and_a_click_reaches_the_helper() {
    let mut d = start(screen_and_frame()).await;
    let viewer = generate_signing_key().unwrap();
    let link = grant(&d, &viewer, DesktopMode::Control).await;
    let s = open(&viewer, &link);
    assert!(s.wait_until(WAIT, |v| v.frame == Some(1)).await);
    s.view(|v| {
        let screen = v.screen.as_ref().unwrap();
        assert_eq!((screen.width(), screen.height()), (100, 70));
        assert_eq!(screen.pixel(0, 0), Some(rgba(0, 0)));
        assert_eq!(screen.pixel(10, 20), Some(rgba(10, 20)));
        assert_eq!(screen.pixel(63, 63), Some(rgba(63, 63)));
        // The edge tile, 36 × 6, at (64, 64).
        assert_eq!(screen.pixel(64, 64), Some(rgba(0, 0)));
        assert_eq!(screen.pixel(99, 69), Some(rgba(35, 5)));
        // Not sent: still black.
        assert_eq!(screen.pixel(64, 0), Some([0, 0, 0, 255]));
        assert_eq!(screen.pixel(0, 69), Some([0, 0, 0, 255]));
    });
    assert_eq!(s.status(), Status::Connected);

    let moved = ToAgent::MouseMove { x: 40, y: 30 };
    let click = ToAgent::Button {
        button: Button::Left,
        down: true,
    };
    let key = ToAgent::Key {
        code: 0x04,
        down: true,
    };
    for msg in [moved, click, key] {
        assert!(s.send(msg));
        let body = tokio::time::timeout(WAIT, d.helper_got.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ToAgent::decode(&body).unwrap(), msg);
    }
    assert_eq!(s.inputs_sent(), 3);
    // `Hello` is not input: the viewer never sends a second one.
    assert!(!s.send(ToAgent::Hello {
        session_id: Uuid::new_v4()
    }));

    s.disconnect();
    assert!(
        s.wait_until(WAIT, |v| v.status == Status::Ended(Ended::Disconnected))
            .await
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_view_session_drops_input_before_the_network() {
    let mut d = start(screen_and_frame()).await;
    let viewer = generate_signing_key().unwrap();
    let link = grant(&d, &viewer, DesktopMode::View).await;
    let s = open(&viewer, &link);
    assert!(s.wait_until(WAIT, |v| v.frame == Some(1)).await);
    assert_eq!(s.mode(), DesktopMode::View);
    assert!(!s.send(ToAgent::Button {
        button: Button::Left,
        down: true
    }));
    assert!(!s.send(ToAgent::Key {
        code: 0x04,
        down: true
    }));
    assert_eq!(s.inputs_sent(), 0);
    let got = tokio::time::timeout(Duration::from_millis(500), d.helper_got.recv()).await;
    assert!(got.is_err(), "the helper got {got:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_end_reason_reaches_the_viewer_and_a_link_works_once() {
    let mut script = screen_and_frame();
    script.push(ToViewer::End(EndReason::StoppedAtDevice));
    let d = start(script).await;
    let viewer = generate_signing_key().unwrap();
    let link = grant(&d, &viewer, DesktopMode::Control).await;
    let s = open(&viewer, &link);
    let stopped = Status::Ended(Ended::Device(EndReason::StoppedAtDevice));
    assert!(s.wait_until(WAIT, |v| v.status == stopped).await);
    assert_eq!(
        Ended::Device(EndReason::StoppedAtDevice).message(),
        "The person at the device stopped the session."
    );
    // The screen drawn before the end stays.
    assert!(s.view(|v| v.screen.is_some()));
    // After the end, input goes nowhere.
    assert!(!s.send(ToAgent::MouseMove { x: 1, y: 1 }));

    let again = open(&viewer, &link);
    let denied = Status::Ended(Ended::Device(EndReason::Denied));
    assert!(again.wait_until(WAIT, |v| v.status == denied).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_links_are_refused() {
    for bad in [
        "",
        "https://example.com/connect?d=1",
        "devicemesh-view://connect?d=not-a-uuid",
        // A good link with the mode cut off.
        "devicemesh-view://connect?d=00000000-0000-0000-0000-000000000001&k=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA&s=00000000-0000-0000-0000-000000000002&a=127.0.0.1:1",
    ] {
        let err = parse_link(bad).unwrap_err();
        assert!(err.contains("not a DeviceMesh viewer link"), "{bad}: {err}");
    }

    // A link that names another device key: iroh refuses the device that answers.
    let d = start(screen_and_frame()).await;
    let viewer = generate_signing_key().unwrap();
    let link = grant(&d, &viewer, DesktopMode::View).await;
    let mut wrong = parse_link(&link).unwrap();
    wrong.device_key = generate_signing_key().unwrap().verifying_key();
    let s = Session::start(&tokio::runtime::Handle::current(), &viewer, &wrong, || {});
    assert!(
        s.wait_until(WAIT, |v| matches!(
            v.status,
            Status::Ended(Ended::Failed(_))
        ))
        .await,
        "{:?}",
        s.status()
    );

    // A viewer key the grant does not name is denied.
    let stranger = generate_signing_key().unwrap();
    let s = open(&stranger, &link);
    let denied = Status::Ended(Ended::Device(EndReason::Denied));
    assert!(s.wait_until(WAIT, |v| v.status == denied).await);
}
