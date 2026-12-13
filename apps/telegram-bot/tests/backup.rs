//! Backup and restore of a bot installation (ADR 0022).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_bot::backup::{self, Cost};
use devicemesh_bot::*;
use std::sync::atomic::{AtomicU32, Ordering};

const NOW: u64 = 1_800_000_000_000;
const PASS: &str = "correct horse battery staple";
/// The real cost takes 64 MiB and about a second; tests use a small one.
const FAST: Cost = Cost {
    m_kib: 64,
    t: 1,
    p: 1,
};

fn dir() -> Paths {
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "dm-backup-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    Paths::new(dir)
}

fn installed() -> Paths {
    let paths = dir();
    init(
        &paths,
        InitInput {
            bot_username: "devicemesh_test_bot",
            mail_address: "owner@example.com",
            bot_token: "123:token".into(),
            mail_password: "app-password".into(),
            now_ms: NOW,
        },
    )
    .unwrap();
    paths
}

#[test]
fn a_restored_installation_has_the_same_controller_key_and_config() {
    let old = installed();
    let file = backup::create(&old, PASS, FAST).unwrap();
    let new = dir();
    let n = backup::restore(&new, &file, PASS).unwrap();
    assert!(n >= 2);
    let (a, ca) = load(&old).unwrap();
    let (b, cb) = load(&new).unwrap();
    assert_eq!(
        a.controller_key().unwrap().to_bytes(),
        b.controller_key().unwrap().to_bytes()
    );
    assert_eq!(a.bot_token, b.bot_token);
    assert_eq!(ca.mail_address, cb.mail_address);
    Bot::open(&new).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(new.secret())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "the restored secret is private");
    }
}

#[test]
fn restore_refuses_a_folder_with_an_installation() {
    let old = installed();
    let file = backup::create(&old, PASS, FAST).unwrap();
    let err = backup::restore(&installed(), &file, PASS).unwrap_err();
    assert!(err.to_string().contains("already holds"));
}

#[test]
fn a_wrong_passphrase_writes_nothing() {
    let file = backup::create(&installed(), PASS, FAST).unwrap();
    let new = dir();
    assert!(backup::restore(&new, &file, "another long passphrase").is_err());
    assert!(!new.secret().exists());
}

#[test]
fn an_empty_folder_has_nothing_to_back_up() {
    assert!(backup::create(&dir(), PASS, FAST).is_err());
}
