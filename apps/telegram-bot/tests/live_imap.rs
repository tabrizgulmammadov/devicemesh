//! Live IMAP check against the real owner mailbox. Not run by default. Read-only.
//! It answers the open Gmail checks in docs/EMAIL_INTEGRATION.md.
//! The owner runs it in their own terminal:
//!   $env:DEVICEMESH_MAIL_PASSWORD = "<app password>"
//!   cargo test -p devicemesh-bot --test live_imap -- --ignored --nocapture
//! Optional: DEVICEMESH_MAIL_ADDRESS (default devicemesh.app@gmail.com),
//! DEVICEMESH_IMAP (default imap.gmail.com:993).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_bot::mail::*;
use devicemesh_protocol::{Envelope, SEALED_BEGIN};
use futures_util::TryStreamExt;

#[tokio::test(flavor = "current_thread")]
#[ignore = "logs in to the real mailbox; needs DEVICEMESH_MAIL_PASSWORD"]
async fn gmail_open_checks() {
    let password = std::env::var("DEVICEMESH_MAIL_PASSWORD")
        .expect("set DEVICEMESH_MAIL_PASSWORD in this terminal");
    let address = std::env::var("DEVICEMESH_MAIL_ADDRESS")
        .unwrap_or_else(|_| "devicemesh.app@gmail.com".into());
    let server = std::env::var("DEVICEMESH_IMAP").unwrap_or_else(|_| "imap.gmail.com:993".into());

    let mut session = connect(&server, &address, &password).await.unwrap();
    let caps = session.capabilities().await.unwrap();
    for cap in [
        "CONDSTORE",
        "UIDPLUS",
        "MOVE",
        "X-GM-EXT-1",
        "SPECIAL-USE",
        "IDLE",
    ] {
        println!("Capability {cap:<12} {}", caps.has_str(cap));
    }
    let all = all_mail_folder(&mut session).await.unwrap();
    println!("All-mail folder: {all}");

    for folder in ["INBOX", all.as_str(), "[Gmail]/Spam"] {
        let Ok(mailbox) = session.examine(folder).await else {
            println!("{folder}: cannot open");
            continue;
        };
        let uids = session
            .uid_search("SUBJECT \"[DeviceMesh]\"")
            .await
            .unwrap();
        println!(
            "{folder}: UIDVALIDITY {:?}, DeviceMesh messages {}",
            mailbox.uid_validity,
            uids.len()
        );
    }

    session.examine(&all).await.unwrap();
    let newest = session
        .uid_search("SUBJECT \"[DeviceMesh]\"")
        .await
        .unwrap()
        .into_iter()
        .max()
        .expect("no DeviceMesh mail; run the agent live_mail test first");
    let fetches: Vec<_> = session
        .uid_fetch(
            newest.to_string(),
            format!("BODY.PEEK[]<0.{MAX_MAIL_BYTES}>"),
        )
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    let raw = String::from_utf8_lossy(fetches[0].body().unwrap()).into_owned();
    let head = &raw[..raw.find("\r\n\r\n").unwrap_or(raw.len())];
    println!("Newest UID {newest}, {} bytes", raw.len());
    for name in [
        "X-DeviceMesh-User-ID",
        "X-DeviceMesh-Device-ID",
        "X-DeviceMesh-Event-ID",
        "X-DeviceMesh-Event-Type",
        "X-DeviceMesh-Schema-Version",
        "Content-Transfer-Encoding",
    ] {
        let kept = head.lines().any(|l| {
            l.to_ascii_lowercase()
                .starts_with(&name.to_ascii_lowercase())
        });
        println!(
            "Header {name:<28} {}",
            if kept { "kept" } else { "missing" }
        );
    }
    if raw.contains(SEALED_BEGIN) {
        println!("Envelope: sealed to the controller key (ADR 0023), not opened here");
    } else {
        match Envelope::from_armor(&raw) {
            Ok(env) => println!("Envelope: parsed, kind {:?}", env.kind),
            Err(e) => println!("Envelope: NOT parsed: {e}"),
        }
    }
    let _ = session.logout().await;
}

/// Writes: adds the label `DeviceMesh/Devices/<id>` to the newest DeviceMesh mail,
/// with the Device ID from its header. Answers "nested labels with `/` over IMAP".
///   cargo test -p devicemesh-bot --test live_imap labels -- --ignored --nocapture
#[tokio::test(flavor = "current_thread")]
#[ignore = "changes labels in the real mailbox; needs DEVICEMESH_MAIL_PASSWORD"]
async fn gmail_labels() {
    let password = std::env::var("DEVICEMESH_MAIL_PASSWORD")
        .expect("set DEVICEMESH_MAIL_PASSWORD in this terminal");
    let address = std::env::var("DEVICEMESH_MAIL_ADDRESS")
        .unwrap_or_else(|_| "devicemesh.app@gmail.com".into());
    let server = std::env::var("DEVICEMESH_IMAP").unwrap_or_else(|_| "imap.gmail.com:993".into());

    let mut session = connect(&server, &address, &password).await.unwrap();
    let all = all_mail_folder(&mut session).await.unwrap();
    let mailbox = session.examine(&all).await.unwrap();
    let newest = session
        .uid_search("SUBJECT \"[DeviceMesh]\"")
        .await
        .unwrap()
        .into_iter()
        .max()
        .expect("no DeviceMesh mail; run the agent live_mail test first");
    let fetches: Vec<_> = session
        .uid_fetch(newest.to_string(), "BODY.PEEK[HEADER]")
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    let head = String::from_utf8_lossy(fetches[0].header().unwrap()).into_owned();
    let id = head
        .lines()
        .find_map(|l| {
            let (n, v) = l.split_once(':')?;
            n.eq_ignore_ascii_case("X-DeviceMesh-Device-ID")
                .then(|| v.trim())
        })
        .expect("newest DeviceMesh mail has no X-DeviceMesh-Device-ID header");
    let device: devicemesh_protocol::DeviceId = serde_json::from_str(&format!("\"{id}\"")).unwrap();

    let labels = Labels::from([(device, vec![newest])]);
    add_labels(
        &server,
        &address,
        &password,
        mailbox.uid_validity.unwrap(),
        &labels,
    )
    .await
    .unwrap();

    session.examine(&all).await.unwrap();
    let fetches: Vec<_> = session
        .uid_fetch(newest.to_string(), "X-GM-LABELS")
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    let mut found: Vec<String> = Vec::new();
    for f in &fetches {
        found.extend(
            f.gmail_labels()
                .into_iter()
                .flatten()
                .map(|l| l.to_string()),
        );
    }
    println!("UID {newest} labels: {found:?}");
    assert!(
        found.contains(&label(device)),
        "label {} missing",
        label(device)
    );
    let _ = session.logout().await;
}
