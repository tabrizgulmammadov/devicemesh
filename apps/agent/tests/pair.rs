#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_agent::*;
use devicemesh_protocol::*;
use lettre::transport::stub::StubTransport;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

const NOW: u64 = 1_800_000_000_000;

fn temp_dir() -> PathBuf {
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "dm-agent-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// The controller key in these tests, so a test can open the sealed mail.
fn code_key() -> SigningKey {
    SigningKey::from_bytes(&[5u8; 32])
}

fn code() -> PairingCode {
    PairingCode {
        pairing_id: PairingId::new(),
        secret: random_bytes().unwrap(),
        owner_id: OwnerId::new(),
        controller_key: code_key().verifying_key(),
        expires_at: NOW + 600_000,
        relay_url: None,
    }
}

fn input(code: &str) -> PairInput<'_> {
    PairInput {
        code,
        alias: "OFFICE-PC",
        mail_address: "devicemesh.app@gmail.com",
        smtp_server: "smtp.example.test:465",
        mail_password: "app-password".into(),
        now_ms: NOW,
    }
}

#[test]
fn pair_queues_a_request_that_the_bot_side_accepts() {
    let paths = Paths::new(temp_dir());
    let code = code();
    let text = code.encode();
    let out = pair(&paths, input(&text)).unwrap();

    let (secret, config) = load(&paths).unwrap();
    assert_eq!(secret.device_id, out.device_id);
    assert_eq!(config.owner_id, code.owner_id);
    assert_eq!(config.controller_key, key_to_text(&code.controller_key));

    let config_text = std::fs::read_to_string(paths.config()).unwrap();
    assert!(
        !config_text.contains("app-password"),
        "secret leaked into config.toml"
    );

    let items = pending(&paths).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].event_type, "PAIR_REQUEST");
    let req = code.verify_request(&items[0].envelope, NOW + 1).unwrap();
    assert_eq!(req.device_id, out.device_id);
    assert_eq!(req.alias, "OFFICE-PC");
    assert_eq!(req.os, std::env::consts::OS);
    assert!(!req.os_version.is_empty(), "OS version missing");
    assert_eq!(
        fingerprint(&key_from_text(&req.device_public_key).unwrap()),
        out.fingerprint
    );
    assert_eq!(
        out.controller_fingerprint,
        fingerprint(&code.controller_key)
    );
}

#[test]
fn second_pair_on_the_same_identity_is_refused() {
    let paths = Paths::new(temp_dir());
    let text = code().encode();
    let first = pair(&paths, input(&text)).unwrap();
    assert!(pair(&paths, input(&code().encode())).is_err());
    assert_eq!(load(&paths).unwrap().0.device_id, first.device_id);
}

#[test]
fn expired_code_creates_nothing() {
    let paths = Paths::new(temp_dir());
    let mut c = code();
    c.expires_at = NOW - 1;
    assert!(pair(&paths, input(&c.encode())).is_err());
    assert!(!paths.secret().exists());
}

#[test]
fn damaged_secret_is_never_replaced_silently() {
    let paths = Paths::new(temp_dir());
    pair(&paths, input(&code().encode())).unwrap();
    std::fs::write(paths.secret(), b"garbage").unwrap();
    std::fs::write(paths.dir.join("secret.bak"), b"garbage").unwrap();
    assert!(load(&paths).is_err());
    assert!(pair(&paths, input(&code().encode())).is_err());
}

#[test]
fn deleted_secret_stops_the_agent_with_a_clear_message() {
    let paths = Paths::new(temp_dir());
    pair(&paths, input(&code().encode())).unwrap();
    std::fs::remove_file(paths.secret()).unwrap();
    let _ = std::fs::remove_file(paths.dir.join("secret.bak"));
    let Err(e) = load(&paths) else {
        panic!("an agent without its secret must not load");
    };
    let e = e.to_string();
    assert!(
        e.contains("no device identity; run `devicemesh-agent pair` first"),
        "{e}"
    );
    assert!(!paths.secret().exists());
}

/// RFC 5322 unfolding, so that a long subject compares as one line.
fn unfold(raw: &str) -> String {
    raw.replace("\r\n ", " ").replace("\r\n\t", "\t")
}

#[test]
fn send_delivers_the_pair_request_once_in_the_documented_format() {
    let paths = Paths::new(temp_dir());
    let code = code();
    let out = pair(&paths, input(&code.encode())).unwrap();
    let (_, config) = load(&paths).unwrap();
    let queued = pending(&paths).unwrap();
    let stub = StubTransport::new_ok();

    assert_eq!(
        mail::flush(
            &paths,
            &config,
            &stub,
            NOW,
            devicemesh_agent::mail::MailScope::All
        )
        .unwrap()
        .sent,
        1
    );
    assert_eq!(
        mail::flush(
            &paths,
            &config,
            &stub,
            NOW,
            devicemesh_agent::mail::MailScope::All
        )
        .unwrap()
        .sent,
        0
    );
    assert!(pending(&paths).unwrap().is_empty());

    let messages = stub.messages();
    assert_eq!(messages.len(), 1);
    let raw = unfold(&messages[0].1);
    for line in [
        format!(
            "Subject: [DeviceMesh][{}][PAIR_REQUEST] OFFICE-PC",
            out.device_id
        ),
        format!("X-DeviceMesh-User-ID: {}", code.owner_id),
        format!("X-DeviceMesh-Device-ID: {}", out.device_id),
        format!("X-DeviceMesh-Event-ID: {}", queued[0].id),
        "X-DeviceMesh-Event-Type: PAIR_REQUEST".into(),
        "X-DeviceMesh-Schema-Version: 1".into(),
        "From: devicemesh.app@gmail.com".into(),
        "To: devicemesh.app@gmail.com".into(),
    ] {
        assert!(
            raw.contains(&line),
            "missing {line:?} in
{raw}"
        );
    }
    assert!(
        !raw.contains("app-password"),
        "secret leaked into the email"
    );
    let controller = code_key();
    assert!(
        raw.contains(SEALED_BEGIN),
        "the body is sealed to the controller key"
    );
    let envelope = Envelope::from_mail(&raw, &[&controller]).unwrap();
    assert_eq!(envelope, queued[0].envelope);
    code.verify_request(&envelope, NOW + 1).unwrap();
}

#[test]
fn failed_send_keeps_the_item_for_the_next_try() {
    let paths = Paths::new(temp_dir());
    pair(&paths, input(&code().encode())).unwrap();
    let (_, config) = load(&paths).unwrap();

    assert!(
        mail::flush(
            &paths,
            &config,
            &StubTransport::new_error(),
            NOW,
            devicemesh_agent::mail::MailScope::All
        )
        .is_err()
    );
    assert_eq!(pending(&paths).unwrap().len(), 1);
    assert_eq!(
        mail::flush(
            &paths,
            &config,
            &StubTransport::new_ok(),
            NOW,
            devicemesh_agent::mail::MailScope::All
        )
        .unwrap()
        .sent,
        1
    );
    assert!(pending(&paths).unwrap().is_empty());
}

#[test]
fn smtp_server_must_be_host_and_port() {
    for bad in ["smtp.gmail.com", "smtp.gmail.com:smtp", ":465x"] {
        assert!(mail::smtp_transport(bad, "u", "p").is_err(), "{bad}");
    }
    assert!(mail::smtp_transport("smtp.gmail.com:465", "u", "p").is_ok());
    assert!(mail::smtp_transport("smtp.gmail.com:587", "u", "p").is_ok());
}

#[test]
fn remote_desktop_consent_is_ask_unless_config_toml_says_allow() {
    let paths = Paths::new(temp_dir());
    let text = code().encode();
    pair(&paths, input(&text)).unwrap();
    // Pairing writes "allow" (ADR 0031); a file without the line, from an older pairing, asks.
    let paired = std::fs::read_to_string(paths.config()).unwrap();
    assert!(
        paired.contains("remote_desktop_consent = \"allow\""),
        "{paired}"
    );
    let original: String = paired
        .lines()
        .filter(|l| !l.starts_with("remote_desktop_consent"))
        .map(|l| format!("{l}\n"))
        .collect();
    std::fs::write(paths.config(), &original).unwrap();
    assert_eq!(load(&paths).unwrap().1.remote_desktop_consent, Consent::Ask);

    for (line, want) in [
        ("remote_desktop_consent = \"allow\"\n", Some(Consent::Allow)),
        ("remote_desktop_consent = \"ask\"\n", Some(Consent::Ask)),
        // Any other word is an error at start, never a silent "allow".
        ("remote_desktop_consent = \"yes\"\n", None),
        ("remote_desktop_consent = true\n", None),
    ] {
        std::fs::write(paths.config(), format!("{line}{original}")).unwrap();
        match want {
            Some(want) => assert_eq!(load(&paths).unwrap().1.remote_desktop_consent, want),
            None => assert!(load(&paths).is_err(), "{line}"),
        }
    }
}

#[test]
fn pairing_keeps_the_remote_desktop_lines_written_before_it() {
    // devicemesh-remote-desktop and the setup's "Allow remote desktop" may run before pairing.
    let paths = Paths::new(temp_dir());
    std::fs::create_dir_all(&paths.dir).unwrap();
    std::fs::write(
        paths.config(),
        "# set at install\nremote_desktop = true\nremote_desktop_consent = \"allow\"\n",
    )
    .unwrap();
    let text = code().encode();
    pair(&paths, input(&text)).unwrap();
    let config = load(&paths).unwrap().1;
    assert!(config.remote_desktop);
    assert_eq!(config.remote_desktop_consent, Consent::Allow);

    // A file that is not TOML stops pairing before the identity is made.
    let paths = Paths::new(temp_dir());
    std::fs::create_dir_all(&paths.dir).unwrap();
    std::fs::write(paths.config(), "remote_desktop = maybe\n").unwrap();
    assert!(pair(&paths, input(&text)).is_err());
    assert!(!paths.secret().exists());

    // Without a file, pairing turns remote desktop on without a dialog (ADR 0031).
    let paths = Paths::new(temp_dir());
    pair(&paths, input(&text)).unwrap();
    let config = load(&paths).unwrap().1;
    assert!(config.remote_desktop);
    assert_eq!(config.remote_desktop_consent, Consent::Allow);

    // "devicemesh-remote-desktop off" before pairing keeps it off.
    let paths = Paths::new(temp_dir());
    std::fs::create_dir_all(&paths.dir).unwrap();
    std::fs::write(paths.config(), "remote_desktop = false\n").unwrap();
    pair(&paths, input(&text)).unwrap();
    let config = load(&paths).unwrap().1;
    assert!(!config.remote_desktop);
    assert_eq!(config.remote_desktop_consent, Consent::Ask);
}

/// ADR 0032: a dm2- code writes its relay to `config.toml`; `write_relay` changes it once.
#[test]
fn a_dm2_code_writes_the_relay_and_write_relay_changes_it() {
    let paths = Paths::new(temp_dir());
    let mut code = code();
    code.relay_url = Some(RelayText::new("https://relay.example.com/").unwrap());
    pair(&paths, input(&code.encode())).unwrap();
    let (_, config) = load(&paths).unwrap();
    assert_eq!(
        config.relay_url.as_ref().map(|u| u.as_str()),
        Some("https://relay.example.com/")
    );
    let other: iroh::RelayUrl = "https://other.example.com/".parse().unwrap();
    assert!(write_relay(&paths, Some(&other)).unwrap());
    assert!(!write_relay(&paths, Some(&other)).unwrap());
    assert_eq!(load(&paths).unwrap().1.relay_url, Some(other));
    assert!(write_relay(&paths, None).unwrap());
    let (_, config) = load(&paths).unwrap();
    assert_eq!(config.relay_url, None);
    assert_eq!(config.alias, "OFFICE-PC", "the other lines stay");
}

/// A relay line written before pairing wins over the code's.
#[test]
fn a_relay_line_written_before_pairing_wins() {
    let paths = Paths::new(temp_dir());
    std::fs::create_dir_all(&paths.dir).unwrap();
    std::fs::write(
        paths.config(),
        "relay_url = \"https://mine.example.com/\"\n",
    )
    .unwrap();
    let mut code = code();
    code.relay_url = Some(RelayText::new("https://relay.example.com/").unwrap());
    pair(&paths, input(&code.encode())).unwrap();
    let relay = load(&paths).unwrap().1.relay_url;
    assert_eq!(
        relay.as_ref().map(|u| u.as_str()),
        Some("https://mine.example.com/")
    );
}

/// `set-mail-password` replaces only the mail password; the identity stays the same.
#[test]
fn write_mail_password_keeps_the_identity() {
    let paths = Paths::new(temp_dir());
    pair(&paths, input(&code().encode())).unwrap();
    let (before, _) = load(&paths).unwrap();
    assert!(write_mail_password(&paths, "new app password").unwrap());
    assert!(!write_mail_password(&paths, "new app password").unwrap());
    let (after, _) = load(&paths).unwrap();
    assert_eq!(after.mail_password, "new app password");
    assert_eq!(after.device_id, before.device_id);
    assert_eq!(
        after.signing_key().unwrap().to_bytes(),
        before.signing_key().unwrap().to_bytes()
    );
    assert!(write_mail_password(&paths, "").is_err());
    assert!(
        !paths.dir.join("secret.bak").exists(),
        "no copy of the old password stays"
    );
}

#[test]
fn a_gmail_address_needs_no_smtp_server_and_others_do() {
    for gmail in ["a@gmail.com", " A@GMail.com ", "a@googlemail.com"] {
        assert_eq!(
            mail::default_smtp(gmail),
            Some("smtp.gmail.com:465"),
            "{gmail}"
        );
    }
    for other in ["a@fastmail.com", "a@gmail.com.evil.test", "gmail.com", ""] {
        assert_eq!(mail::default_smtp(other), None, "{other}");
    }
}

/// `unpair` from the bot: every pairing file goes, the folder, the update folder and the log stay,
/// and a plain pairing (no `--reset`) works on the same folder.
#[test]
fn forget_deletes_the_pairing_and_the_computer_pairs_again() {
    let paths = Paths::new(temp_dir());
    pair(&paths, input(&code().encode())).unwrap();
    assert!(join::already_paired(&paths).unwrap());
    // What a running agent leaves: state, the command journal, backups and a rotated journal.
    for name in [
        "state.json",
        "state.json.bak",
        "ops.jsonl",
        "ops.jsonl.1",
        "config.toml.bak",
        "join-key",
    ] {
        std::fs::write(paths.dir.join(name), b"{}").unwrap();
    }
    std::fs::create_dir_all(paths.dir.join("update")).unwrap();
    std::fs::write(paths.dir.join("update").join("confirmed"), b"").unwrap();
    std::fs::write(paths.dir.join("service.log"), b"log\n").unwrap();

    let deleted = forget(&paths).unwrap();
    assert_eq!(deleted[0], paths.secret(), "the identity goes first");
    for f in paths.pairing_files() {
        assert!(!f.exists(), "{} is left", f.display());
    }
    assert!(!join::already_paired(&paths).unwrap());
    assert!(load_if_paired(&paths).unwrap().is_none());
    assert!(paths.dir.is_dir());
    assert!(paths.dir.join("update").join("confirmed").exists());
    assert!(paths.dir.join("service.log").exists());
    // A second call finds nothing to delete.
    assert!(forget(&paths).unwrap().is_empty());

    // Pairing again, maybe with another bot, needs no reset and keeps nothing of the old owner.
    let other = code();
    let out = pair(&paths, input(&other.encode())).unwrap();
    let (secret, config) = load(&paths).unwrap();
    assert_eq!(secret.device_id, out.device_id);
    assert_eq!(config.owner_id, other.owner_id);
    let queued: Vec<String> = pending(&paths)
        .unwrap()
        .into_iter()
        .map(|i| i.event_type)
        .collect();
    assert_eq!(queued, ["PAIR_REQUEST"], "no old outbox item stays");
}

/// An agent that starts without an identity waits (the service manager would start a failing one
/// again and again); a damaged one is still an error.
#[test]
fn startup_without_an_identity_waits_and_a_damaged_one_fails() {
    let paths = Paths::new(temp_dir());
    assert!(load_if_paired(&paths).unwrap().is_none());
    std::fs::create_dir_all(&paths.dir).unwrap();
    std::fs::write(paths.config(), "remote_desktop = true\n").unwrap();
    assert!(load_if_paired(&paths).unwrap().is_none());
    std::fs::remove_file(paths.config()).unwrap();

    let out = pair(&paths, input(&code().encode())).unwrap();
    let (secret, _) = load_if_paired(&paths).unwrap().unwrap();
    assert_eq!(secret.device_id, out.device_id);

    std::fs::write(paths.secret(), b"garbage").unwrap();
    assert!(load_if_paired(&paths).is_err());
    assert!(NOT_PAIRED.contains("devicemesh-pair"));
}

/// A join from a bot that no longer uses mail gives no mail password: with the bot's relay that
/// is enough, since events go straight to the bot. Without a relay the device has no way to
/// report, so the password stays required.
#[test]
fn an_identity_without_a_mail_password_needs_the_relay() {
    let identity = |relay: Option<&str>| Identity {
        owner_id: OwnerId::new(),
        controller_key: code_key().verifying_key(),
        alias: "PC",
        mail_address: "",
        smtp_server: "",
        mail_password: String::new(),
        relay_url: relay.map(|r| r.parse().unwrap()),
    };
    let key = generate_signing_key().unwrap();
    let paths = Paths::new(temp_dir());
    assert!(write_identity(&paths, &key, DeviceId::new(), identity(None)).is_err());
    let config = write_identity(
        &paths,
        &key,
        DeviceId::new(),
        identity(Some("https://relay.example.com/")),
    )
    .unwrap();
    assert!(config.mail_address.is_empty());
    let (secret, _) = load(&paths).unwrap();
    assert!(secret.mail_password.is_empty());
}
