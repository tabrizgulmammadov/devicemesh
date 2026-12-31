//! The viewer core end to end over iroh on localhost (ADR 0026, step 5): a real agent with a fake
//! desktop helper, a grant sent by the bot dialer, and the viewer dialing with its own key.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_agent::desktop::{Desktop, HelperFuture, HelperIo, Helpers};
use devicemesh_agent::net::bind as agent_bind;
use devicemesh_agent::node::{Agent, serve};
use devicemesh_agent::{PairInput, Paths, load, now_ms, pair};
use devicemesh_bot::dial::{self, Target as DialTarget};
use devicemesh_framing::{Limit, read_body, write_body};
use devicemesh_protocol::Target;
use devicemesh_protocol::*;
use devicemesh_view::session::{Ended, Session, Status, parse_link};
use devicemesh_view::trust::{check_link, confirm};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

const WAIT: Duration = Duration::from_secs(20);

struct Device {
    controller: SigningKey,
    owner_id: OwnerId,
    target: DialTarget,
    /// Bodies the fake helper got from the agent after the start body.
    helper_got: mpsc::UnboundedReceiver<Vec<u8>>,
    /// Each stream the agent opened: the session and the start body.
    helper_starts: mpsc::UnboundedReceiver<(u32, ToHelper)>,
}

/// Fake helpers: each session sends its script on a new stream, then passes on what it gets.
struct Scripted {
    sessions: Vec<(Target, Arc<Vec<ToViewer>>)>,
    got: mpsc::UnboundedSender<Vec<u8>>,
    starts: mpsc::UnboundedSender<(u32, ToHelper)>,
}

impl Helpers for Scripted {
    fn targets(&self) -> Vec<Target> {
        self.sessions.iter().map(|(t, _)| t.clone()).collect()
    }

    fn open(&self, session: u32) -> HelperFuture {
        let Some((_, script)) = self.sessions.iter().find(|(t, _)| t.session == session) else {
            return Box::pin(async { None });
        };
        let script = script.clone();
        let got = self.got.clone();
        let starts = self.starts.clone();
        Box::pin(async move {
            let (ours, mut theirs) = tokio::io::duplex(1 << 20);
            tokio::spawn(async move {
                let consent = read_body(&mut theirs, Limit::PIPE).await.unwrap().unwrap();
                assert!(matches!(
                    ToHelper::decode(&consent),
                    Ok(ToHelper::Consent(_))
                ));
                let start = read_body(&mut theirs, Limit::PIPE).await.unwrap().unwrap();
                let _ = starts.send((session, ToHelper::decode(&start).unwrap()));
                for msg in script.iter() {
                    write_body(&mut theirs, &msg.encode().unwrap(), Limit::PIPE)
                        .await
                        .unwrap();
                }
                while let Ok(Some(body)) = read_body(&mut theirs, Limit::PIPE).await {
                    let _ = got.send(body);
                }
            });
            Some(Box::new(ours) as Box<dyn HelperIo>)
        })
    }
}

fn monitor(id: u32, width: u16, height: u16, primary: bool) -> Monitor {
    Monitor {
        id,
        name: format!("M{id}"),
        x: 0,
        y: 0,
        width,
        height,
        primary,
    }
}

/// The console session of the one-session tests.
fn console() -> Target {
    Target {
        session: 1,
        kind: SessionKind::Console,
        user: "ann".into(),
        monitors: vec![monitor(0, 100, 70, true)],
    }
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

/// A paired agent with remote desktop on and one console session. Its fake helper sends
/// `script`, then passes on what it gets from the agent.
async fn start(script: Vec<ToViewer>) -> Device {
    start_sessions(vec![(console(), script)]).await
}

/// [`start`] with several sessions, each with its own script.
async fn start_sessions(sessions: Vec<(Target, Vec<ToViewer>)>) -> Device {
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
    let dir =
        std::env::temp_dir().join(format!("dm-view-{}-{}", std::process::id(), Uuid::new_v4()));
    let paths = Paths::new(dir);
    pair(
        &paths,
        PairInput {
            code: &code.encode(),
            alias: "TEST-PC",
            now_ms: now_ms(),
        },
    )
    .unwrap();
    let (secret, config) = load(&paths).unwrap();
    let mut agent = Agent::open(&paths, &secret, &config).unwrap();
    let (got, helper_got) = mpsc::unbounded_channel();
    let (starts, helper_starts) = mpsc::unbounded_channel();
    let helpers = Scripted {
        sessions: sessions
            .into_iter()
            .map(|(t, script)| (t, Arc::new(script)))
            .collect(),
        got,
        starts,
    };
    agent.desktop = Desktop::new(true, Some(Arc::new(helpers)));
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
        target: DialTarget {
            device_id: secret.device_id,
            key: secret.signing_key().unwrap().verifying_key(),
            addrs: vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port))],
            relay: None,
        },
        helper_got,
        helper_starts,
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
        name: "TEST-PC".into(),
        expires_at: grant.expires_at,
    }
    .sign(&d.controller)
    .to_url()
}

/// Open a link as the window does: check it, press Connect (which pins the bot key on this
/// first use), then dial.
fn open(viewer: &SigningKey, link: &str) -> Session {
    let dir = std::env::temp_dir().join(format!(
        "dm-view-session-{}-{}",
        std::process::id(),
        Uuid::new_v4()
    ));
    let checked = check_link(&dir, link, now_ms()).unwrap();
    assert!(checked.first_use);
    assert_eq!(checked.link.link.name, "TEST-PC");
    confirm(&dir, &checked, now_ms()).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    Session::start(
        &tokio::runtime::Handle::current(),
        viewer,
        &checked.link.link,
        || {},
    )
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
async fn a_text_request_to_a_helper_that_does_not_know_it_gets_the_agents_answer() {
    let d = start(screen_and_frame()).await;
    let viewer = generate_signing_key().unwrap();
    let link = grant(&d, &viewer, DesktopMode::Control).await;
    let s = open(&viewer, &link);
    assert!(s.wait_until(WAIT, |v| v.frame == Some(1)).await);
    assert!(s.view(|v| v.text.is_none()));
    assert!(s.send(ToAgent::Type {
        text: "Mətni yapışdır".into()
    }));
    assert!(s.wait_until(WAIT, |v| v.text.is_some()).await);
    assert_eq!(s.view(|v| v.text.clone()), Some((1, TextReply::OldHelper)));
    assert!(s.send(ToAgent::ReadClipboard));
    assert!(
        s.wait_until(WAIT, |v| v.text.as_ref().is_some_and(|t| t.0 == 2))
            .await
    );
    s.disconnect();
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
        assert!(s.send(msg.clone()));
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
async fn the_viewer_sees_the_targets_and_a_select_switches_to_another_session() {
    // The console shows the tile pattern; the remote session shows one red 64 × 64 tile.
    let red = [0u8, 0, 255, 0].repeat(64 * 64);
    let remote = Target {
        session: 2,
        kind: SessionKind::Remote,
        user: "bob".into(),
        monitors: vec![monitor(5, 1920, 1080, true), monitor(6, 64, 64, false)],
    };
    let remote_script = vec![
        ToViewer::Screen {
            width: 64,
            height: 64,
        },
        ToViewer::Frame {
            number: 7,
            tiles: vec![Tile {
                x: 0,
                y: 0,
                w: 64,
                h: 64,
                zstd: zstd::bulk::compress(&red, 1).unwrap(),
            }],
        },
    ];
    let mut d = start_sessions(vec![
        (remote.clone(), remote_script),
        (console(), screen_and_frame()),
    ])
    .await;
    let viewer = generate_signing_key().unwrap();
    // View mode: a select is not input, so it works here too.
    let link = grant(&d, &viewer, DesktopMode::View).await;
    let s = open(&viewer, &link);
    assert!(s.wait_until(WAIT, |v| v.frame == Some(1)).await);
    s.view(|v| {
        assert_eq!(v.targets, vec![remote.clone(), console()]);
        assert_eq!(v.selected, Some((1, 0)));
        assert_eq!(v.screen.as_ref().unwrap().pixel(10, 20), Some(rgba(10, 20)));
    });
    let (session, start) = d.helper_starts.recv().await.unwrap();
    assert_eq!(session, 1);
    assert!(matches!(
        start,
        ToHelper::Start {
            monitor: 0,
            mode: DesktopMode::View,
            ..
        }
    ));

    // Not a target: refused in the viewer, nothing is sent.
    assert!(!s.select(2, 9));
    assert!(s.select(2, 6));
    assert!(
        s.wait_until(WAIT, |v| v.frame == Some(7)).await,
        "{:?}",
        s.status()
    );
    s.view(|v| {
        assert_eq!(v.selected, Some((2, 6)));
        let screen = v.screen.as_ref().unwrap();
        assert_eq!((screen.width(), screen.height()), (64, 64));
        assert_eq!(screen.pixel(10, 20), Some([255, 0, 0, 255]));
        assert_eq!(screen.pixel(63, 63), Some([255, 0, 0, 255]));
    });
    let (session, start) = tokio::time::timeout(WAIT, d.helper_starts.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(session, 2);
    assert!(matches!(start, ToHelper::Start { monitor: 6, .. }));
    // The select is not counted as input, and no input reached a helper.
    assert_eq!(s.inputs_sent(), 0);
    assert!(d.helper_got.try_recv().is_err());
    assert_eq!(s.status(), Status::Connected);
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
    let mut wrong = parse_link(&link).unwrap().link;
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
