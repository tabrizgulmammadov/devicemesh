#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_protocol::{
    DesktopMode, FromHelper, MAX_MONITORS, MAX_NAME, MAX_TARGETS, Monitor, SessionKind, Target,
    ToAgent, ToHelper, ToViewer, Uuid,
};

fn monitor(id: u32) -> Monitor {
    Monitor {
        id,
        name: format!("Display {id} ü"),
        x: -1920,
        y: 0,
        width: 1920,
        height: 1080,
        primary: id == 0,
    }
}

fn targets() -> Vec<Target> {
    vec![
        Target {
            session: 1,
            kind: SessionKind::Console,
            user: "tabriz".into(),
            monitors: vec![monitor(0), monitor(1)],
        },
        Target {
            session: 7,
            kind: SessionKind::Remote,
            user: "guest".into(),
            monitors: vec![monitor(0)],
        },
        Target {
            session: 0,
            kind: SessionKind::SignIn,
            user: String::new(),
            monitors: vec![],
        },
    ]
}

#[test]
fn targets_and_select_round_trip() {
    let t = ToViewer::Targets(targets());
    assert_eq!(ToViewer::decode(&t.encode().unwrap()).unwrap(), t);
    let s = ToAgent::Select {
        session: 7,
        monitor: 3,
    };
    assert_eq!(ToAgent::decode(&s.encode()).unwrap(), s);
}

#[test]
fn select_is_not_input() {
    assert!(
        !ToAgent::Select {
            session: 1,
            monitor: 0
        }
        .is_input()
    );
    assert!(ToAgent::MouseMove { x: 1, y: 1 }.is_input());
}

#[test]
fn targets_over_the_limits_are_refused_both_ways() {
    let many = vec![targets()[0].clone(); MAX_TARGETS + 1];
    assert!(ToViewer::Targets(many).encode().is_err());
    let mut t = targets()[0].clone();
    t.monitors = vec![monitor(0); MAX_MONITORS + 1];
    assert!(ToViewer::Targets(vec![t]).encode().is_err());
    let mut t = targets()[0].clone();
    t.user = "x".repeat(MAX_NAME + 1);
    assert!(ToViewer::Targets(vec![t]).encode().is_err());

    // A hand-made body with 33 targets is refused before reading them.
    assert!(ToViewer::decode(&[0x04, (MAX_TARGETS + 1) as u8]).is_err());
    // Bad UTF-8 in a name.
    let body = [0x04, 1, 0, 0, 0, 1, 0, 0, 1, 0xff, 0];
    assert!(ToViewer::decode(&body).is_err());
    // A bad session kind.
    let body = [0x04, 1, 0, 0, 0, 1, 9, 0, 0, 0];
    assert!(ToViewer::decode(&body).is_err());
}

#[test]
fn every_truncated_targets_body_is_refused() {
    let body = ToViewer::Targets(targets()).encode().unwrap();
    for n in 0..body.len() {
        assert!(ToViewer::decode(&body[..n]).is_err(), "length {n}");
    }
    let mut long = body.clone();
    long.push(0);
    assert!(ToViewer::decode(&long).is_err());
}

#[test]
fn pipe_messages_round_trip_and_refuse_bad_bodies() {
    let from = [
        FromHelper::Hello {
            os_session: "3".into(),
            kind: SessionKind::Console,
            user: "tabriz".into(),
        },
        FromHelper::Monitors(vec![monitor(0), monitor(1)]),
        FromHelper::Stream { nonce: u64::MAX },
    ];
    for m in from {
        let body = m.encode().unwrap();
        assert_eq!(FromHelper::decode(&body).unwrap(), m);
        for n in 0..body.len() {
            assert!(FromHelper::decode(&body[..n]).is_err());
        }
    }
    let to = [
        ToHelper::Open { nonce: 42 },
        ToHelper::Start {
            session_id: Uuid::from_u128(9),
            mode: DesktopMode::Control,
            monitor: 1,
        },
        ToHelper::Start {
            session_id: Uuid::from_u128(9),
            mode: DesktopMode::View,
            monitor: 0,
        },
        ToHelper::Monitor { id: 2 },
    ];
    for m in to {
        let body = m.encode();
        assert_eq!(ToHelper::decode(&body).unwrap(), m);
        let mut long = body.clone();
        long.push(0);
        assert!(ToHelper::decode(&long).is_err());
    }
    // Pipe tags are not desktop tags and the other way round.
    assert!(ToViewer::decode(&FromHelper::Stream { nonce: 1 }.encode().unwrap()).is_err());
    assert!(FromHelper::decode(&ToViewer::Targets(vec![]).encode().unwrap()).is_err());
    assert!(ToHelper::decode(&ToAgent::MouseMove { x: 1, y: 2 }.encode()).is_err());
}
