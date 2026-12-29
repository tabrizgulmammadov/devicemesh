//! Live SMTP test against the real owner mailbox. Not run by default.
//! The owner runs it in their own terminal:
//!   $env:DEVICEMESH_MAIL_PASSWORD = "<app password>"
//!   cargo test -p devicemesh-agent --test live_mail -- --ignored --nocapture
//! Optional: DEVICEMESH_MAIL_ADDRESS (default devicemesh.app@gmail.com),
//! DEVICEMESH_SMTP (default smtp.gmail.com:465).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_agent::*;
use devicemesh_protocol::*;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
#[ignore = "sends one real email; needs DEVICEMESH_MAIL_PASSWORD"]
fn pair_request_reaches_the_real_smtp_server() {
    let password = std::env::var("DEVICEMESH_MAIL_PASSWORD")
        .expect("set DEVICEMESH_MAIL_PASSWORD in this terminal");
    let address = std::env::var("DEVICEMESH_MAIL_ADDRESS")
        .unwrap_or_else(|_| "devicemesh.app@gmail.com".into());
    let smtp = std::env::var("DEVICEMESH_SMTP").unwrap_or_else(|_| "smtp.gmail.com:465".into());
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;

    let dir = std::env::temp_dir().join(format!("dm-live-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let paths = Paths::new(&dir);
    let code = PairingCode {
        pairing_id: PairingId::new(),
        secret: random_bytes().unwrap(),
        owner_id: OwnerId::new(),
        controller_key: generate_signing_key().unwrap().verifying_key(),
        expires_at: now + 600_000,
        relay_url: None,
    };
    let out = pair(
        &paths,
        PairInput {
            code: &code.encode(),
            alias: "LIVE-TEST",
            mail_address: &address,
            smtp_server: &smtp,
            mail_password: password,
            now_ms: now,
        },
    )
    .unwrap();

    let (secret, config) = load(&paths).unwrap();
    let transport = mail::smtp_transport(&smtp, &address, &secret.mail_password).unwrap();
    assert_eq!(
        mail::flush(
            &paths,
            &config,
            &transport,
            devicemesh_agent::now_ms(),
            devicemesh_agent::mail::MailScope::All
        )
        .unwrap()
        .sent,
        1
    );
    assert!(pending(&paths).unwrap().is_empty());
    println!(
        "Sent. Look in {address} for subject [DeviceMesh][{}][PAIR_REQUEST] LIVE-TEST",
        out.device_id
    );
    let _ = std::fs::remove_dir_all(&dir);
}
