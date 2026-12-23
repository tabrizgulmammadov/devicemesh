#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_bot::mail::*;
use devicemesh_bot::registry::{Outcome, Registry};
use devicemesh_bot::{Paths, STATE_SCHEMA_VERSION, State};
use devicemesh_protocol::*;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

const NOW: u64 = 1_800_000_000_000;

fn temp_paths() -> Paths {
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "dm-botmail-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Paths::new(dir)
}

/// A registry with one authorized device.
fn registry() -> (Registry, DeviceId, SigningKey) {
    let mut reg = Registry::new(OwnerId::new());
    let key = generate_signing_key().unwrap();
    let id = DeviceId::new();
    reg.add_pending(&PairRequest {
        pairing_id: PairingId::new(),
        owner_id: reg.owner_id.unwrap(),
        device_id: id,
        device_public_key: key_to_text(&key.verifying_key()),
        alias: "OFFICE-PC".into(),
        os: "windows".into(),
        os_version: String::new(),
        agent_version: "0.1.0".into(),
        addresses: Addresses::default(),
        created_at: NOW,
        mac: String::new(),
    })
    .unwrap();
    reg.approve(id, NOW).unwrap();
    (reg, id, key)
}

fn event(reg: &Registry, id: DeviceId, key: &SigningKey) -> Envelope {
    let ev = Event {
        owner_id: reg.owner_id.unwrap(),
        device_id: id,
        event_id: EventId::new(),
        seq: NOW + 1,
        boot_id: "b".into(),
        created_at: NOW + 1,
        agent_version: "0.1.0".into(),
        data: EventData::IpChanged {
            addresses: Addresses::default(),
        },
    };
    Envelope::seal(Kind::Event, &ev, key).unwrap()
}

/// The bot's controller key in these tests.
fn controller() -> SigningKey {
    SigningKey::from_bytes(&[9u8; 32])
}

/// A raw message in the agent's format (docs/EMAIL_INTEGRATION.md), sealed to the controller key.
fn mail(header_device: DeviceId, env: &Envelope) -> Vec<u8> {
    format!(
        "From: owner@example.com\r\nSubject: [DeviceMesh][{header_device}][IP_CHANGED] OFFICE-PC\r\n\
         X-DeviceMesh-Device-ID: {header_device}\r\nContent-Type: text/plain\r\n\r\n{}",
        env.to_sealed_armor(&controller().verifying_key()).unwrap()
    )
    .into_bytes()
}

#[test]
fn signed_event_from_an_authorized_device_is_applied_once() {
    let (mut reg, id, key) = registry();
    let raw = mail(id, &event(&reg, id, &key));
    assert_eq!(
        apply(&mut reg, &raw, &[&controller()]),
        MailOutcome::Event(Outcome::Applied {
            device: id,
            changed: true,
            results: Vec::new()
        })
    );
    // The same mail read again after a crash or a UIDVALIDITY change.
    assert_eq!(
        apply(&mut reg, &raw, &[&controller()]),
        MailOutcome::Event(Outcome::Duplicate)
    );
}

#[test]
fn header_that_names_another_device_is_a_security_note() {
    let (mut reg, id, key) = registry();
    let raw = mail(DeviceId::new(), &event(&reg, id, &key));
    assert!(matches!(
        apply(&mut reg, &raw, &[&controller()]),
        MailOutcome::Event(Outcome::Security { device, .. }) if device == id
    ));
}

#[test]
fn unknown_signer_is_quarantined() {
    let (mut reg, _, _) = registry();
    let stranger = generate_signing_key().unwrap();
    let id = DeviceId::new();
    let raw = mail(id, &event(&reg, id, &stranger));
    assert!(matches!(
        apply(&mut reg, &raw, &[&controller()]),
        MailOutcome::Event(Outcome::Quarantined(_))
    ));
}

#[test]
fn mail_without_a_valid_envelope_is_rejected() {
    let (mut reg, id, key) = registry();
    for raw in [
        b"Subject: [DeviceMesh] hello\r\n\r\nno envelope here".to_vec(),
        format!("Subject: x\r\n\r\n{ARMOR_BEGIN}\r\n!!!\r\n{ARMOR_END}\r\n").into_bytes(),
        // Cut off by the partial fetch limit: no end marker.
        mail(id, &event(&reg, id, &key))[..200].to_vec(),
        vec![0xff, 0xfe, 0x00],
        // Sealed to a controller key this bot does not hold.
        format!(
            "Subject: x\r\n\r\n{}",
            event(&reg, id, &key)
                .to_sealed_armor(&generate_signing_key().unwrap().verifying_key())
                .unwrap()
        )
        .into_bytes(),
    ] {
        assert!(matches!(
            apply(&mut reg, &raw, &[&controller()]),
            MailOutcome::Rejected(_)
        ));
    }
}

/// Audit N4: a plain body, even one that the device signed, is refused; every released agent
/// seals its mail to the controller key (ADR 0023).
#[test]
fn plain_mail_is_refused_even_when_signed() {
    let (mut reg, id, key) = registry();
    let raw = format!(
        "X-DeviceMesh-Device-ID: {id}\r\n\r\n{}",
        event(&reg, id, &key).to_armor()
    )
    .into_bytes();
    assert!(matches!(
        apply(&mut reg, &raw, &[&controller()]),
        MailOutcome::Rejected(_)
    ));
}

#[test]
fn pairing_request_is_passed_on_unverified() {
    let (mut reg, _, _) = registry();
    let key = generate_signing_key().unwrap();
    let id = DeviceId::new();
    let env = Envelope::seal(
        Kind::Pair,
        &PairRequest {
            pairing_id: PairingId::new(),
            owner_id: reg.owner_id.unwrap(),
            device_id: id,
            device_public_key: key_to_text(&key.verifying_key()),
            alias: "NEW".into(),
            os: "linux".into(),
            os_version: String::new(),
            agent_version: "0.1.0".into(),
            addresses: Addresses::default(),
            created_at: NOW,
            mac: String::new(),
        },
        &key,
    )
    .unwrap();
    assert_eq!(
        apply(&mut reg, &mail(id, &env), &[&controller()]),
        MailOutcome::Pair(Box::new(env))
    );
    assert!(reg.get(id).is_none());
}

#[test]
fn next_uids_skips_read_mail_and_resets_on_new_uidvalidity() {
    let pos = Some(MailPos {
        uid_validity: 7,
        last_uid: 10,
    });
    // `UID 11:*` returns 10 when nothing is newer.
    assert!(next_uids(pos, 7, [10]).is_empty());
    assert_eq!(next_uids(pos, 7, [13, 9, 11]), vec![11, 13]);
    assert_eq!(next_uids(pos, 8, [3, 1]), vec![1, 3]);
    assert_eq!(next_uids(None, 7, 1..=1000).len(), MAX_BATCH);
}

#[test]
fn batch_position_is_the_last_uid() {
    let batch = Batch {
        uid_validity: 7,
        messages: vec![(4, vec![]), (9, vec![])],
    };
    assert_eq!(
        batch.position(),
        Some(MailPos {
            uid_validity: 7,
            last_uid: 9
        })
    );
    assert_eq!(
        Batch {
            uid_validity: 7,
            messages: vec![]
        }
        .position(),
        None
    );
}

#[test]
fn state_keeps_registry_and_position_together() {
    let paths = temp_paths();
    let (reg, id, key) = registry();
    let owner = reg.owner_id.unwrap();
    let mut state = State {
        schema_version: STATE_SCHEMA_VERSION,
        mail: Some(MailPos {
            uid_validity: 1,
            last_uid: 5,
        }),
        registry: reg,
        viewers: Vec::new(),
        lang: None,
    };
    let raw = mail(id, &event(&state.registry, id, &key));
    apply(&mut state.registry, &raw, &[&controller()]);
    state.save(&paths).unwrap();

    let (mut loaded, rebuilt) = State::load(&paths, owner).unwrap();
    assert!(!rebuilt);
    assert_eq!(loaded.mail, state.mail);
    // The event ID survived the restart, so the same mail is a duplicate.
    assert_eq!(
        apply(&mut loaded.registry, &raw, &[&controller()]),
        MailOutcome::Event(Outcome::Duplicate)
    );
}

#[test]
fn damaged_state_is_rebuilt_from_the_mailbox() {
    let paths = temp_paths();
    let owner = OwnerId::new();
    std::fs::write(paths.state(), "{").unwrap();
    std::fs::write(paths.dir.join("state.json.bak"), "x").unwrap();
    let (state, rebuilt) = State::load(&paths, owner).unwrap();
    assert!(rebuilt);
    assert_eq!(state.mail, None);
    assert_eq!(state.registry.owner_id, Some(owner));
}

#[test]
fn state_of_a_newer_bot_or_another_owner_stops_the_bot() {
    let paths = temp_paths();
    let owner = OwnerId::new();
    let mut state = State {
        schema_version: STATE_SCHEMA_VERSION + 1,
        mail: None,
        registry: Registry::new(owner),
        viewers: Vec::new(),
        lang: None,
    };
    state.save(&paths).unwrap();
    assert!(State::load(&paths, owner).is_err());

    state.schema_version = STATE_SCHEMA_VERSION;
    state.save(&paths).unwrap();
    assert!(State::load(&paths, OwnerId::new()).is_err());
}

#[test]
fn forged_signature_with_a_known_signer_is_quarantined() {
    let (mut reg, id, key) = registry();
    let before = serde_json::to_value(reg.get(id)).unwrap();
    let attacker = generate_signing_key().unwrap();
    let mut env = event(&reg, id, &attacker);
    env.signer = key_to_text(&key.verifying_key());
    assert_eq!(env.claimed_signer().unwrap(), key.verifying_key());
    assert!(matches!(
        apply(&mut reg, &mail(id, &env), &[&controller()]),
        MailOutcome::Event(Outcome::Quarantined(_))
    ));
    assert_eq!(serde_json::to_value(reg.get(id)).unwrap(), before);
}

#[test]
fn failed_labels_wait_for_the_next_poll_while_the_uids_stay_valid() {
    let (a, b) = (DeviceId::new(), DeviceId::new());
    let mut pending = PendingLabels::default();
    pending.add(7, Labels::from([(a, vec![12, 10])]));
    pending.add(7, Labels::from([(a, vec![11, 12]), (b, vec![13])]));
    assert_eq!(
        pending.labels,
        Labels::from([(a, vec![10, 11, 12]), (b, vec![13])])
    );
    // A new UIDVALIDITY: the old UIDs name other mail now.
    pending.add(8, Labels::from([(b, vec![1])]));
    assert_eq!(pending.uid_validity, 8);
    assert_eq!(pending.labels, Labels::from([(b, vec![1])]));
}

/// A fake IMAP server on plain TCP. `answer` gets each command without its tag and returns the
/// untagged lines and whether the command is `OK`. Returns the session and the commands it saw.
async fn fake_imap(
    answer: fn(&str) -> (Vec<String>, bool),
) -> (
    async_imap::Session<tokio::net::TcpStream>,
    tokio::task::JoinHandle<Vec<String>>,
) {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (s, _) = listener.accept().await.unwrap();
        let (r, mut w) = s.into_split();
        let mut lines = BufReader::new(r).lines();
        w.write_all(b"* OK fake ready\r\n").await.unwrap();
        let mut seen = Vec::new();
        while let Ok(Some(line)) = lines.next_line().await {
            let (tag, cmd) = line.split_once(' ').unwrap();
            let (untagged, ok) = if cmd.starts_with("LOGIN") {
                (Vec::new(), true)
            } else {
                seen.push(cmd.to_owned());
                answer(cmd)
            };
            let mut out = String::new();
            for u in untagged {
                out.push_str(&format!("* {u}\r\n"));
            }
            out.push_str(&format!("{tag} {} done\r\n", if ok { "OK" } else { "NO" }));
            w.write_all(out.as_bytes()).await.unwrap();
            if cmd == "LOGOUT" {
                break;
            }
        }
        seen
    });
    let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    let mut client = async_imap::Client::new(tcp);
    client.read_response().await.unwrap().unwrap();
    let session = client
        .login("user", "pw")
        .await
        .map_err(|(e, _)| e)
        .unwrap();
    (session, server)
}

/// A server with the folder list of `list` and `UIDVALIDITY 7`.
fn server(cmd: &str, list: &[&str], create_ok: bool) -> (Vec<String>, bool) {
    match cmd.split_whitespace().next().unwrap() {
        "CAPABILITY" => (vec!["CAPABILITY IMAP4rev1".into()], true),
        "LIST" => (list.iter().map(|l| format!("LIST {l}")).collect(), true),
        "SELECT" => (
            vec!["3 EXISTS".into(), "OK [UIDVALIDITY 7] ok".into()],
            true,
        ),
        "CREATE" => (Vec::new(), create_ok),
        _ => (Vec::new(), true),
    }
}

fn one_device() -> (DeviceId, Labels) {
    let id: DeviceId = serde_json::from_str("\"00000000-0000-0000-0000-000000000001\"").unwrap();
    (id, Labels::from([(id, vec![4, 9])]))
}

#[tokio::test(flavor = "current_thread")]
async fn imap_with_folder_creation_gets_a_folder_per_device_and_a_copy_of_the_mail() {
    let (mut session, seen) =
        fake_imap(|cmd| server(cmd, &[r#"(\HasNoChildren) "." INBOX"#], true)).await;
    let (id, labels) = one_device();
    add_views(&mut session, 7, &labels).await.unwrap();
    session.logout().await.unwrap();
    let name = format!("DeviceMesh.Devices.{id}");
    assert_eq!(folder(id, "."), name);
    assert_eq!(
        seen.await.unwrap(),
        [
            "CAPABILITY".to_owned(),
            r#"LIST "" *"#.into(),
            r#"SELECT "INBOX""#.into(),
            format!(r#"CREATE "{name}""#),
            format!(r#"UID COPY 4,9 "{name}""#),
            "LOGOUT".into(),
        ]
    );
}

#[tokio::test(flavor = "current_thread")]
async fn an_existing_folder_still_gets_the_copy() {
    let (mut session, seen) = fake_imap(|cmd| {
        server(
            cmd,
            &[
                r#"(\HasNoChildren) "/" INBOX"#,
                r#"(\HasNoChildren) "/" DeviceMesh/Devices/00000000-0000-0000-0000-000000000001"#,
            ],
            false,
        )
    })
    .await;
    let (_, labels) = one_device();
    add_views(&mut session, 7, &labels).await.unwrap();
    session.logout().await.unwrap();
    let seen = seen.await.unwrap();
    assert!(
        seen.iter().any(|c| c.starts_with("UID COPY 4,9 ")),
        "{seen:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_server_without_folder_creation_gets_no_view_and_no_error() {
    // CREATE refused and no such folder: no copy, and the labels do not wait for a retry.
    let (mut session, seen) =
        fake_imap(|cmd| server(cmd, &[r#"(\HasNoChildren) "/" INBOX"#], false)).await;
    let (_, labels) = one_device();
    add_views(&mut session, 7, &labels).await.unwrap();
    session.logout().await.unwrap();
    let seen = seen.await.unwrap();
    assert!(seen.iter().any(|c| c.starts_with("CREATE ")), "{seen:?}");
    assert!(!seen.iter().any(|c| c.contains("COPY")), "{seen:?}");

    // A flat namespace (no delimiter): not even a CREATE.
    let (mut session, seen) =
        fake_imap(|cmd| server(cmd, &[r#"(\HasNoChildren) NIL INBOX"#], true)).await;
    add_views(&mut session, 7, &labels).await.unwrap();
    session.logout().await.unwrap();
    let seen = seen.await.unwrap();
    assert!(!seen.iter().any(|c| c.starts_with("CREATE")), "{seen:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn gmail_gets_a_label_and_no_copy() {
    let (mut session, seen) = fake_imap(|cmd| {
        if cmd == "CAPABILITY" {
            return (vec!["CAPABILITY IMAP4rev1 X-GM-EXT-1".into()], true);
        }
        server(
            cmd,
            &[
                r#"(\HasNoChildren) "/" INBOX"#,
                r#"(\All \HasNoChildren) "/" "[Gmail]/All Mail""#,
            ],
            true,
        )
    })
    .await;
    let (id, labels) = one_device();
    add_views(&mut session, 7, &labels).await.unwrap();
    session.logout().await.unwrap();
    let seen = seen.await.unwrap();
    assert!(
        seen.contains(&r#"SELECT "[Gmail]/All Mail""#.to_owned()),
        "{seen:?}"
    );
    assert!(
        seen.contains(&format!(
            r#"UID STORE 4,9 +X-GM-LABELS ("DeviceMesh/Devices/{id}")"#
        )),
        "{seen:?}"
    );
    assert!(!seen.iter().any(|c| c.contains("COPY")), "{seen:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn a_changed_uidvalidity_copies_nothing() {
    let (mut session, seen) =
        fake_imap(|cmd| server(cmd, &[r#"(\HasNoChildren) "." INBOX"#], true)).await;
    let (_, labels) = one_device();
    assert!(add_views(&mut session, 8, &labels).await.is_err());
    session.logout().await.unwrap();
    let seen = seen.await.unwrap();
    assert!(
        !seen
            .iter()
            .any(|c| c.contains("COPY") || c.starts_with("CREATE")),
        "{seen:?}"
    );
}

/// An IMAP server for `watch`: IDLE in its capabilities if `idle`. The first IDLE gets a flag change
/// and then a new message; the second gets nothing; the third closes the connection.
async fn idle_server(
    idle: bool,
) -> (
    async_imap::Session<tokio::net::TcpStream>,
    tokio::task::JoinHandle<Vec<String>>,
) {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (s, _) = listener.accept().await.unwrap();
        let (r, mut w) = s.into_split();
        let mut lines = BufReader::new(r).lines();
        w.write_all(b"* OK fake ready\r\n").await.unwrap();
        let (mut seen, mut idles, mut idle_tag) = (Vec::new(), 0, String::new());
        while let Ok(Some(line)) = lines.next_line().await {
            if line == "DONE" {
                seen.push(line);
                w.write_all(format!("{idle_tag} OK idle done\r\n").as_bytes())
                    .await
                    .unwrap();
                continue;
            }
            let (tag, cmd) = line.split_once(' ').unwrap();
            if !cmd.starts_with("LOGIN") {
                seen.push(cmd.to_owned());
            }
            let untagged = match cmd.split_whitespace().next().unwrap() {
                "CAPABILITY" if idle => "* CAPABILITY IMAP4rev1 IDLE\r\n",
                "CAPABILITY" => "* CAPABILITY IMAP4rev1\r\n",
                "LIST" => "* LIST (\\HasNoChildren) \".\" INBOX\r\n",
                "EXAMINE" => "* 3 EXISTS\r\n* OK [UIDVALIDITY 7] ok\r\n",
                "IDLE" => {
                    idles += 1;
                    idle_tag = tag.to_owned();
                    match idles {
                        1 => {
                            w.write_all(b"+ idling\r\n* 2 FETCH (FLAGS (\\Seen))\r\n")
                                .await
                                .unwrap();
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            w.write_all(b"* 4 EXISTS\r\n").await.unwrap();
                        }
                        2 => w.write_all(b"+ idling\r\n").await.unwrap(),
                        _ => break,
                    }
                    continue;
                }
                _ => "",
            };
            w.write_all(format!("{untagged}{tag} OK done\r\n").as_bytes())
                .await
                .unwrap();
            if cmd == "LOGOUT" {
                break;
            }
        }
        seen
    });
    let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    let mut client = async_imap::Client::new(tcp);
    client.read_response().await.unwrap().unwrap();
    let session = client
        .login("user", "pw")
        .await
        .map_err(|(e, _)| e)
        .unwrap();
    (session, server)
}

#[tokio::test(flavor = "current_thread")]
async fn idle_reports_only_new_mail_renews_and_ends_with_an_error_when_the_server_goes() {
    let (session, seen) = idle_server(true).await;
    let calls = std::sync::atomic::AtomicU32::new(0);
    let r = watch(session, Duration::from_millis(300), || {
        calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    })
    .await;
    assert!(r.is_err(), "{r:?}");
    // The flag change is not new mail; the EXISTS is.
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(
        seen.await.unwrap(),
        [
            "CAPABILITY",
            "LIST \"\" *",
            "EXAMINE \"INBOX\"",
            "IDLE",
            "DONE",
            "IDLE",
            "DONE",
            "IDLE"
        ]
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_server_without_idle_ends_the_watch_without_an_error() {
    let (session, seen) = idle_server(false).await;
    watch(session, Duration::from_secs(60), || {
        panic!("no IDLE, no call")
    })
    .await
    .unwrap();
    assert_eq!(seen.await.unwrap(), ["CAPABILITY", "LOGOUT"]);
}
