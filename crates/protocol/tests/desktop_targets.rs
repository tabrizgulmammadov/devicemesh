#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_protocol::{
    Consent, DesktopMode, EndReason, FromHelper, MAX_MONITORS, MAX_NAME, MAX_TARGETS, Monitor,
    Quality, SessionKind, TAG_WANT_VIDEO, Target, ToAgent, ToHelper, ToViewer, Uuid,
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
        ToHelper::Consent(Consent::Ask),
        ToHelper::Consent(Consent::Allow),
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

#[test]
fn consent_bodies_and_unknown_values_are_refused() {
    assert_eq!(ToHelper::Consent(Consent::Ask).encode(), vec![0x43, 0]);
    assert_eq!(ToHelper::Consent(Consent::Allow).encode(), vec![0x43, 1]);
    // An unknown setting is refused, not read as "allow".
    assert!(ToHelper::decode(&[0x43, 2]).is_err());
    assert!(ToHelper::decode(&[0x43]).is_err());
    // The default is to ask, and the config words are "ask" and "allow".
    assert_eq!(Consent::default(), Consent::Ask);
    assert!(Consent::Ask.is_ask() && !Consent::Allow.is_ask());
    assert_eq!(serde_json::to_string(&Consent::Allow).unwrap(), "\"allow\"");
    assert_eq!(
        serde_json::from_str::<Consent>("\"ask\"").unwrap(),
        Consent::Ask
    );
    assert!(serde_json::from_str::<Consent>("\"yes\"").is_err());
}

#[test]
fn new_end_reasons_round_trip_and_an_unknown_one_is_refused() {
    for (reason, byte) in [
        (EndReason::DeniedAtDevice, 5),
        (EndReason::NotAnswered, 6),
        (EndReason::SignInNotAllowed, 7),
        (EndReason::NoPortal, 8),
    ] {
        let body = ToViewer::End(reason).encode().unwrap();
        assert_eq!(body, vec![0x03, byte]);
        assert_eq!(ToViewer::decode(&body).unwrap(), ToViewer::End(reason));
    }
    assert!(ToViewer::decode(&[0x03, 9]).is_err());
}

#[test]
fn video_messages_round_trip_and_refuse_empty_frames() {
    // ADR 0034: the viewer asks for video, the agent sends frames, the helper says it can.
    let want = ToAgent::Video {
        width: 1280,
        quality: Quality::Balanced,
    };
    assert_eq!(ToAgent::decode(&want.encode()).unwrap(), want);
    // Balanced keeps the 1.5.0 form, so an older agent reads it.
    assert_eq!(want.encode(), [TAG_WANT_VIDEO, 0x05, 0x00]);
    assert!(!want.is_input(), "asking for video works in view mode too");
    assert_eq!(want.encode()[0], TAG_WANT_VIDEO);

    let frame = ToViewer::Video {
        width: 1280,
        height: 832,
        key: true,
        data: vec![0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x1f],
    };
    let body = frame.encode().unwrap();
    assert_eq!(ToViewer::decode(&body).unwrap(), frame);
    // The frame is the rest of the body: nothing after it to refuse.
    assert_eq!(&body[..6], &[0x05, 0x05, 0x00, 0x03, 0x40, 0x01]);
    for bad in [
        ToViewer::Video {
            width: 0,
            height: 1,
            key: false,
            data: vec![1],
        },
        ToViewer::Video {
            width: 1,
            height: 1,
            key: false,
            data: Vec::new(),
        },
    ] {
        assert!(bad.encode().is_err(), "{bad:?}");
    }
    assert!(
        ToViewer::decode(&[0x05, 0, 1, 0, 1, 2, 9]).is_err(),
        "key is a bool"
    );
    assert!(ToViewer::decode(&[0x05, 0, 1, 0, 1, 0]).is_err(), "no data");

    let blocked = ToViewer::InputBlocked.encode().unwrap();
    assert_eq!(ToViewer::decode(&blocked).unwrap(), ToViewer::InputBlocked);
    let screen = ToViewer::ScreenBlocked.encode().unwrap();
    assert_eq!(screen, [0x07]);
    assert_eq!(ToViewer::decode(&screen).unwrap(), ToViewer::ScreenBlocked);
    assert!(ToViewer::decode(&[0x06, 0]).is_err());

    let features = FromHelper::Features { video: true };
    assert_eq!(
        FromHelper::decode(&features.encode().unwrap()).unwrap(),
        features
    );
    assert!(FromHelper::decode(&[0x33, 2]).is_err());
}

#[test]
fn a_video_quality_other_than_balanced_adds_one_byte() {
    for (quality, byte) in [(Quality::Fast, 0u8), (Quality::Sharp, 2)] {
        let want = ToAgent::Video {
            width: 1600,
            quality,
        };
        let body = want.encode();
        assert_eq!(body, [TAG_WANT_VIDEO, 0x06, 0x40, byte]);
        assert_eq!(ToAgent::decode(&body).unwrap(), want);
    }
    assert!(ToAgent::decode(&[TAG_WANT_VIDEO, 0x06, 0x40, 3]).is_err());
    assert!(ToAgent::decode(&[TAG_WANT_VIDEO, 0x06, 0x40, 2, 0]).is_err());
}
