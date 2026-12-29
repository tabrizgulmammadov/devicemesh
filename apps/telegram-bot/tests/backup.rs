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
            bot_token: "123:token".into(),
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

fn guest(host: &Paths, user: i64) -> Paths {
    tenant_init(
        host,
        TenantInput {
            user,
            bot_username: "devicemesh_test_bot",
            now_ms: NOW,
        },
    )
    .unwrap()
}

#[test]
fn another_account_gets_its_own_setup_bound_to_it() {
    let host = installed();
    let paths = guest(&host, 42);
    assert_eq!(tenants(&host).unwrap(), vec![42]);
    let bot = Bot::open(&paths).unwrap();
    assert_eq!(bot.owner_user, Some(42));
    let (secret, config) = load(&paths).unwrap();
    let (host_secret, host_config) = load(&host).unwrap();
    // No mail since 1.5.0: the fields 1.4.0 needs are written empty.
    assert!(config.mail_address.is_empty());
    assert!(secret.mail_password.is_empty());
    assert!(
        secret.bot_token.is_empty(),
        "the bot token stays in the owner's setup only"
    );
    assert_ne!(config.owner_id, host_config.owner_id);
    assert_ne!(
        secret.controller_key().unwrap().to_bytes(),
        host_secret.controller_key().unwrap().to_bytes(),
        "its devices trust only its own key"
    );
    assert_eq!(config.max_users, 0);
    // Only the owner's setup offers to update the bot.
    let mut bot = bot;
    bot.latest_release = devicemesh_release::Version::parse("999.0.0");
    assert!(bot.bot_update_offer().is_some());
    bot.guest = true;
    assert!(bot.bot_update_offer().is_none());
    // A second setup for the same account is refused.
    assert!(
        tenant_init(
            &host,
            TenantInput {
                user: 42,
                bot_username: "devicemesh_test_bot",
                now_ms: NOW,
            },
        )
        .is_err()
    );
    tenant_remove(&host, 42).unwrap();
    assert!(tenants(&host).unwrap().is_empty());
    assert!(!paths.dir.exists());
}

#[test]
fn a_backup_carries_the_setups_of_other_accounts() {
    let host = installed();
    guest(&host, 42);
    let file = backup::create(&host, PASS, FAST).unwrap();
    let new = dir();
    backup::restore(&new, &file, PASS).unwrap();
    assert_eq!(tenants(&new).unwrap(), vec![42]);
    let (a, _) = load(&host.tenant(42)).unwrap();
    let (b, _) = load(&new.tenant(42)).unwrap();
    assert_eq!(
        a.controller_key().unwrap().to_bytes(),
        b.controller_key().unwrap().to_bytes()
    );
    assert_eq!(Bot::open(&new.tenant(42)).unwrap().owner_user, Some(42));
}
