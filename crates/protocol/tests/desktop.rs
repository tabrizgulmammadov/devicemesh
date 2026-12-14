#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_protocol::*;

const NOW: u64 = 1_800_000_000_000;

fn grant(viewer: ViewerKey, mode: DesktopMode) -> DesktopGrant {
    DesktopGrant {
        viewer_key: viewer,
        mode,
        expires_at: NOW + GRANT_TTL_MS,
        session_id: Uuid::from_u128(7),
    }
}

#[test]
fn grant_op_has_a_stable_json_shape() {
    let g = grant(ViewerKey([1; 32]), DesktopMode::Control);
    let json = serde_json::to_value(Op::DesktopGrant(g)).unwrap();
    assert_eq!(
        json,
        serde_json::json!({"desktop_grant": {
            "viewer_key": "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE",
            "mode": "control",
            "expires_at": NOW + GRANT_TTL_MS,
            "session_id": "00000000-0000-0000-0000-000000000007",
        }})
    );
    assert_eq!(
        serde_json::from_value::<Op>(json).unwrap(),
        Op::DesktopGrant(g)
    );
    assert_eq!(
        serde_json::to_value(Op::DesktopStop).unwrap(),
        serde_json::json!("desktop_stop")
    );
}

#[test]
fn grant_with_a_bad_key_or_mode_does_not_parse() {
    for (key, mode) in [
        ("AQEB", "view"),
        ("not base64!", "view"),
        ("AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE", "admin"),
    ] {
        let json = serde_json::json!({"desktop_grant": {
            "viewer_key": key, "mode": mode, "expires_at": NOW, "session_id": Uuid::nil(),
        }});
        assert!(serde_json::from_value::<Op>(json).is_err(), "{key} {mode}");
    }
}

#[test]
fn grant_in_a_signed_command_verifies() {
    let controller = generate_signing_key().unwrap();
    let cmd = Command {
        command_id: CommandId::new(),
        owner_id: OwnerId::new(),
        target: DeviceId::new(),
        op: Op::DesktopGrant(grant(ViewerKey([2; 32]), DesktopMode::View)),
        issued_at: NOW,
        expires_at: NOW + 30_000,
        session_nonce: "n".into(),
    };
    let env = Envelope::seal(Kind::Command, &cmd, &controller).unwrap();
    let back: Command = env
        .open(Kind::Command, &controller.verifying_key())
        .unwrap();
    assert_eq!(back, cmd);
}

#[test]
fn grant_check_accepts_only_its_viewer_session_and_lifetime() {
    let viewer = ViewerKey([3; 32]);
    let g = grant(viewer, DesktopMode::View);
    let id = g.session_id;
    assert_eq!(g.check(NOW, &viewer, id, NOW), Ok(()));
    assert_eq!(g.check(NOW, &viewer, id, g.expires_at), Ok(()));
    assert_eq!(
        g.check(NOW, &viewer, id, g.expires_at + 1),
        Err(GrantRefusal::Expired)
    );
    assert_eq!(
        g.check(NOW, &ViewerKey([4; 32]), id, NOW),
        Err(GrantRefusal::WrongViewer)
    );
    assert_eq!(
        g.check(NOW, &viewer, Uuid::from_u128(8), NOW),
        Err(GrantRefusal::WrongSession)
    );
    assert_eq!(
        g.check(NOW - 1, &viewer, id, NOW),
        Err(GrantRefusal::BadLifetime)
    );
    let backwards = DesktopGrant {
        expires_at: NOW,
        ..g
    };
    assert_eq!(
        backwards.check(NOW, &viewer, id, NOW),
        Err(GrantRefusal::BadLifetime)
    );
}

#[test]
fn only_control_mode_allows_input() {
    assert!(DesktopMode::Control.allows_input());
    assert!(!DesktopMode::View.allows_input());
    assert!(
        !ToAgent::Hello {
            session_id: Uuid::nil()
        }
        .is_input()
    );
    assert!(ToAgent::MouseMove { x: 1, y: 2 }.is_input());
}

#[test]
fn viewer_messages_round_trip() {
    let msgs = [
        ToViewer::Screen {
            width: 1920,
            height: 1080,
        },
        ToViewer::Frame {
            number: 42,
            tiles: vec![
                Tile {
                    x: 0,
                    y: 0,
                    w: 64,
                    h: 64,
                    zstd: vec![9; 100],
                },
                Tile {
                    x: 1856,
                    y: 1024,
                    w: 64,
                    h: 56,
                    zstd: vec![],
                },
            ],
        },
        ToViewer::Frame {
            number: 0,
            tiles: vec![],
        },
        ToViewer::End(EndReason::Denied),
        ToViewer::End(EndReason::Idle),
        ToViewer::End(EndReason::StoppedByOwner),
        ToViewer::End(EndReason::StoppedAtDevice),
        ToViewer::End(EndReason::HelperGone),
    ];
    for m in msgs {
        let body = m.encode().unwrap();
        assert_eq!(ToViewer::decode(&body).unwrap(), m);
    }
}

#[test]
fn agent_messages_round_trip() {
    let msgs = [
        ToAgent::Hello {
            session_id: Uuid::from_u128(u128::MAX - 1),
        },
        ToAgent::MouseMove { x: 65535, y: 0 },
        ToAgent::Button {
            button: Button::Left,
            down: true,
        },
        ToAgent::Button {
            button: Button::Right,
            down: false,
        },
        ToAgent::Button {
            button: Button::Middle,
            down: true,
        },
        ToAgent::Wheel { dx: -120, dy: 120 },
        ToAgent::Key {
            code: 0x04,
            down: true,
        },
    ];
    for m in msgs {
        assert_eq!(ToAgent::decode(&m.encode()).unwrap(), m);
    }
}

#[test]
fn every_truncated_body_is_refused() {
    let frame = ToViewer::Frame {
        number: 1,
        tiles: vec![Tile {
            x: 1,
            y: 2,
            w: 3,
            h: 4,
            zstd: vec![5; 6],
        }],
    }
    .encode()
    .unwrap();
    for n in 0..frame.len() {
        assert!(ToViewer::decode(&frame[..n]).is_err(), "viewer {n}");
    }
    let hello = ToAgent::Hello {
        session_id: Uuid::nil(),
    }
    .encode();
    for n in 0..hello.len() {
        assert!(ToAgent::decode(&hello[..n]).is_err(), "agent {n}");
    }
}

#[test]
fn trailing_bytes_unknown_tags_and_bad_values_are_refused() {
    let mut body = ToAgent::MouseMove { x: 1, y: 1 }.encode();
    body.push(0);
    assert!(ToAgent::decode(&body).is_err());
    for bad in [
        &[0x00][..],
        &[0x01, 0, 1, 0, 1][..], // a viewer tag sent to the agent
        &[0x12, 3, 1][..],       // button 3
        &[0x12, 0, 2][..],       // bool 2
        &[0x14, 0, 4, 9][..],    // bool 9
    ] {
        assert!(ToAgent::decode(bad).is_err(), "{bad:?}");
    }
    for bad in [&[0x10][..], &[0x03, 5][..], &[0x7f][..]] {
        assert!(ToViewer::decode(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn tiles_outside_the_limits_are_refused_both_ways() {
    for (w, h) in [(0, 8), (8, 0), (65, 8), (8, 65)] {
        let m = ToViewer::Frame {
            number: 1,
            tiles: vec![Tile {
                x: 0,
                y: 0,
                w,
                h,
                zstd: vec![],
            }],
        };
        assert!(m.encode().is_err(), "{w}x{h}");
    }
    let big = ToViewer::Frame {
        number: 1,
        tiles: vec![Tile {
            x: 0,
            y: 0,
            w: 64,
            h: 64,
            zstd: vec![0; MAX_TILE_BYTES + 1],
        }],
    };
    assert_eq!(big.encode(), Err(Error::TooLarge));

    // A hand-made body with a 65-pixel tile and one with an oversized tile length.
    let wide = [0x02, 0, 0, 0, 1, 0, 1, 0, 0, 0, 0, 65, 1, 0, 0, 0, 0];
    assert!(ToViewer::decode(&wide).is_err());
    let len = (MAX_TILE_BYTES as u32 + 1).to_be_bytes();
    let mut long = vec![0x02, 0, 0, 0, 1, 0, 1, 0, 0, 0, 0, 64, 64];
    long.extend(len);
    long.extend(vec![0; MAX_TILE_BYTES + 1]);
    assert_eq!(ToViewer::decode(&long), Err(Error::TooLarge));
}

#[test]
fn messages_over_the_size_limit_are_refused() {
    let tile = Tile {
        x: 0,
        y: 0,
        w: 64,
        h: 64,
        zstd: vec![0; MAX_TILE_BYTES],
    };
    let count = MAX_DESKTOP_MESSAGE / MAX_TILE_BYTES + 1;
    let m = ToViewer::Frame {
        number: 1,
        tiles: vec![tile; count],
    };
    assert_eq!(m.encode(), Err(Error::TooLarge));
    assert_eq!(
        ToViewer::decode(&vec![0x01; MAX_DESKTOP_MESSAGE + 1]),
        Err(Error::TooLarge)
    );
    assert_eq!(
        ToAgent::decode(&vec![0x11; MAX_DESKTOP_MESSAGE + 1]),
        Err(Error::TooLarge)
    );
}

#[test]
fn the_desktop_alpn_differs_from_the_command_alpn() {
    assert_ne!(DESKTOP_ALPN, ALPN);
    assert_eq!(DESKTOP_ALPN, b"devicemesh/desktop/1");
}
