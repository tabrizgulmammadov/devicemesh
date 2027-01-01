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
        values: Vec::new(),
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
        ToViewer::End(EndReason::DeniedAtDevice),
        ToViewer::End(EndReason::NotAnswered),
        ToViewer::End(EndReason::SignInNotAllowed),
        ToViewer::End(EndReason::NoPortal),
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
    for bad in [&[0x10][..], &[0x03, 9][..], &[0x7f][..]] {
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

fn link() -> ViewerLink {
    ViewerLink {
        device_id: DeviceId(Uuid::from_u128(5)),
        device_key: SigningKey::from_bytes(&[9; 32]).verifying_key(),
        session_id: Uuid::from_u128(6),
        mode: DesktopMode::Control,
        addrs: vec![
            "10.0.0.2:47100".parse().unwrap(),
            "[2001:db8::1]:47100".parse().unwrap(),
        ],
        relay: Some("https://relay.example.com/".into()),
        name: "OFFICE-PC".into(),
        expires_at: NOW + GRANT_TTL_MS,
    }
}

fn controller() -> SigningKey {
    SigningKey::from_bytes(&[4; 32])
}

fn signed() -> SignedViewerLink {
    link().sign(&controller())
}

#[test]
fn viewer_link_round_trips_and_has_a_stable_form() {
    let l = signed();
    let url = l.to_url();
    assert!(url.starts_with("devicemesh-view://connect?d=00000000-0000-0000-0000-000000000005&k="));
    assert!(url.contains(&format!(
        "&s=00000000-0000-0000-0000-000000000006&m=control&e={}&n=T0ZGSUNFLVBD\
         &a=10.0.0.2:47100&a=[2001:db8::1]:47100&r=",
        NOW + GRANT_TTL_MS
    )));
    assert!(url.contains(&format!(
        "&c={}&g=",
        key_to_text(&controller().verifying_key())
    )));
    assert_eq!(SignedViewerLink::parse(&url).unwrap(), l);
    // A newer bot may add fields; the signature does not cover them.
    assert_eq!(SignedViewerLink::parse(&format!("{url}&x=1")).unwrap(), l);
    let no_relay = ViewerLink {
        relay: None,
        ..link()
    }
    .sign(&controller());
    assert_eq!(
        SignedViewerLink::parse(&no_relay.to_url()).unwrap(),
        no_relay
    );
    assert!(url.len() < MAX_LINK_LEN);
}

#[test]
fn a_signed_link_verifies_with_its_controller_key() {
    let l = SignedViewerLink::parse(&signed().to_url()).unwrap();
    let pinned = controller().verifying_key();
    assert_eq!(l.controller, pinned);
    // First use, nothing pinned: the signature must still hold for the key in the link.
    assert_eq!(l.check(None, NOW), Ok(()));
    assert_eq!(l.check(Some(&pinned), NOW), Ok(()));
    // Up to the clock skew after the expiry.
    let end = NOW + GRANT_TTL_MS;
    assert_eq!(l.check(Some(&pinned), end + CLOCK_SKEW_MS), Ok(()));
}

#[test]
fn every_signed_field_is_covered() {
    let pinned = controller().verifying_key();
    let changes: &[fn(&mut ViewerLink)] = &[
        |l| l.device_id = DeviceId(Uuid::from_u128(50)),
        |l| l.device_key = SigningKey::from_bytes(&[8; 32]).verifying_key(),
        |l| l.session_id = Uuid::from_u128(60),
        |l| l.mode = DesktopMode::View,
        |l| l.addrs[0] = "203.0.113.7:47100".parse().unwrap(),
        |l| l.addrs.reverse(),
        |l| {
            l.addrs.pop();
        },
        |l| l.relay = Some("https://evil.example.com/".into()),
        |l| l.relay = None,
        |l| l.name = "HOME-PC".into(),
        |l| l.expires_at += 1,
    ];
    for (i, change) in changes.iter().enumerate() {
        let mut l = signed();
        change(&mut l.link);
        // Through the URL too, as a crafted link would come.
        let l = SignedViewerLink::parse(&l.to_url()).unwrap();
        assert_eq!(
            l.check(Some(&pinned), NOW),
            Err(LinkRefusal::BadSignature),
            "change {i}"
        );
        assert_eq!(l.check(None, NOW), Err(LinkRefusal::BadSignature), "{i}");
    }
}

#[test]
fn a_changed_signature_or_controller_key_is_refused() {
    let url = signed().to_url();
    let (head, sig) = url.rsplit_once("&g=").unwrap();
    let first = if sig.starts_with('A') { 'B' } else { 'A' };
    let bent = format!("{head}&g={first}{}", &sig[1..]);
    let l = SignedViewerLink::parse(&bent).unwrap();
    assert_eq!(l.check(None, NOW), Err(LinkRefusal::BadSignature));
    // Another key in `c` with the old signature.
    let other = SigningKey::from_bytes(&[8; 32]).verifying_key();
    let swapped = url.replace(
        &key_to_text(&controller().verifying_key()),
        &key_to_text(&other),
    );
    let l = SignedViewerLink::parse(&swapped).unwrap();
    assert_eq!(l.check(None, NOW), Err(LinkRefusal::BadSignature));
}

#[test]
fn a_link_from_another_controller_is_refused_after_the_pin() {
    // A crafted link: valid in itself, signed by the attacker's own key.
    let attacker = SigningKey::from_bytes(&[7; 32]);
    let l = SignedViewerLink::parse(&link().sign(&attacker).to_url()).unwrap();
    assert_eq!(l.check(None, NOW), Ok(()));
    let pinned = controller().verifying_key();
    assert_eq!(
        l.check(Some(&pinned), NOW),
        Err(LinkRefusal::OtherController)
    );
}

#[test]
fn an_expired_link_is_refused() {
    let l = signed();
    let pinned = controller().verifying_key();
    let end = NOW + GRANT_TTL_MS;
    assert_eq!(
        l.check(Some(&pinned), end + CLOCK_SKEW_MS + 1),
        Err(LinkRefusal::Expired)
    );
    // Longer than a grant can last: a clock far behind, or not a grant's link.
    let early = NOW - CLOCK_SKEW_MS - 1;
    assert_eq!(l.check(Some(&pinned), early), Err(LinkRefusal::BadLifetime));
}

#[test]
fn signing_keeps_the_link_within_its_limits() {
    let long = ViewerLink {
        // 100 two-byte letters: 200 bytes.
        name: "é".repeat(100),
        addrs: (0..MAX_LINK_ADDRS + 3)
            .map(|i| format!("10.0.0.{i}:47100").parse().unwrap())
            .collect(),
        ..link()
    }
    .sign(&controller());
    assert_eq!(long.link.addrs.len(), MAX_LINK_ADDRS);
    assert_eq!(long.link.name, "é".repeat(MAX_LINK_NAME / 2));
    let back = SignedViewerLink::parse(&long.to_url()).unwrap();
    assert_eq!(back.check(None, NOW), Ok(()));
}

#[test]
fn bad_viewer_links_are_refused() {
    let url = signed().to_url();
    let (unsigned, _) = url.split_once("&c=").unwrap();
    let bad = [
        url.replace("devicemesh-view://", "https://"),
        url.replace("m=control", "m=admin"),
        url.replace("&s=", "&s=x&s="),
        url.replace("a=10.0.0.2:47100", "a=10.0.0.2"),
        url.replace("&e=", "&e=x"),
        url.replace("&n=", "&n=%"),
        format!("{url}&d=00000000-0000-0000-0000-000000000005"),
        format!("{url}&c=AAAA"),
        // A link without a signature, as an older bot made them.
        unsigned.to_owned(),
        ViewerLink {
            addrs: vec![],
            relay: None,
            ..link()
        }
        .sign(&controller())
        .to_url(),
        format!("{url}{}", "&a=10.0.0.9:1".repeat(MAX_LINK_ADDRS)),
        format!("{url}&y={}", "z".repeat(MAX_LINK_LEN)),
    ];
    for b in bad {
        assert!(SignedViewerLink::parse(&b).is_err(), "{b}");
    }
}

#[test]
fn the_add_code_is_the_viewer_key_text() {
    let viewer = SigningKey::from_bytes(&[3; 32]).verifying_key();
    let code = key_to_text(&viewer);
    assert_eq!(code.len(), 43);
    assert_eq!(key_from_text(&code).unwrap(), viewer);
}

#[test]
fn text_requests_and_replies_round_trip() {
    for m in [
        ToAgent::Type {
            text: "Salam, dünya! Əli şəhərə gəldi.\nÜzüm, ögey, çay, ığdır\tПривет".into(),
        },
        ToAgent::Type { text: "a".into() },
        ToAgent::ReadClipboard,
    ] {
        assert!(m.is_input() && m.is_text(), "{m:?}");
        assert_eq!(ToAgent::decode(&m.encode()).unwrap(), m);
    }
    assert!(
        !ToAgent::Key {
            code: 4,
            down: true
        }
        .is_text()
    );
    for r in [
        TextReply::Typed,
        TextReply::Clipboard {
            text: "ə ş ğ ü ö ç ı\nЁж".into(),
            cut: false,
        },
        TextReply::Clipboard {
            text: "x".repeat(MAX_TEXT_CHARS),
            cut: true,
        },
        TextReply::Empty,
        TextReply::Unsupported,
        TextReply::OldHelper,
        TextReply::Failed,
    ] {
        let m = ToViewer::Text(r);
        assert_eq!(ToViewer::decode(&m.encode().unwrap()).unwrap(), m);
    }
    // The bytes on the wire: the tag, then the text as it is.
    assert_eq!(ToAgent::ReadClipboard.encode(), vec![0x18]);
    assert_eq!(
        ToAgent::Type { text: "ə".into() }.encode(),
        vec![0x17, 0xC9, 0x99]
    );
}

#[test]
fn a_text_is_cut_and_cleaned_to_what_the_wire_carries() {
    assert_eq!(clean_text("a\r\nb\rc\nd"), ("a\nb\nc\nd".into(), false));
    assert_eq!(
        clean_text("ə\u{0}\u{7}\u{1b}[31mş\u{7f}\u{85}\tğ"),
        ("ə[31mş\tğ".into(), false)
    );
    let long = "ı".repeat(MAX_TEXT_CHARS + 1);
    let (cut, more) = clean_text(&long);
    assert!(more);
    assert_eq!(cut.chars().count(), MAX_TEXT_CHARS);
    // Exactly the limit is not cut; a dropped control character does not count.
    let (all, more) = clean_text(&format!("{}\u{0}", "ç".repeat(MAX_TEXT_CHARS)));
    assert!(!more);
    assert_eq!(all.chars().count(), MAX_TEXT_CHARS);
}

#[test]
fn texts_the_wire_cannot_carry_do_not_decode() {
    let body = |text: &str| {
        let mut b = vec![0x17];
        b.extend(text.as_bytes());
        b
    };
    assert!(ToAgent::decode(&body(&"a".repeat(MAX_TEXT_CHARS))).is_ok());
    for bad in [
        body(""),
        body(&"a".repeat(MAX_TEXT_CHARS + 1)),
        body("a\r\nb"),
        body("a\u{0}b"),
        vec![0x17, 0xFF, 0xFE],
        vec![0x18, 0],
    ] {
        assert!(ToAgent::decode(&bad).is_err(), "{bad:?}");
    }
    let reply = |kind: u8, rest: &[u8]| {
        let mut b = vec![0x08, kind];
        b.extend(rest);
        b
    };
    assert!(ToViewer::decode(&reply(1, &[0])).is_ok());
    for bad in [
        reply(6, &[]),
        reply(0, &[0]),
        reply(1, &[]),
        reply(1, &[2, b'a']),
        reply(1, &[0, 0xFF]),
        reply(1, "b".repeat(MAX_TEXT_CHARS + 1).as_bytes()),
    ] {
        assert!(ToViewer::decode(&bad).is_err(), "{bad:?}");
    }
    let too_long = ToViewer::Text(TextReply::Clipboard {
        text: "c".repeat(MAX_TEXT_CHARS + 1),
        cut: true,
    });
    assert!(too_long.encode().is_err());
}
