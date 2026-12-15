#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The bot updates itself (ADR 0024, bot self-update). Fixtures: a throwaway Ed25519 minisign key
//! (its secret key was thrown away) and signatures over `fixtures/selfupdate/devicemesh-bot-0.2.0-linux-x86_64`,
//! one naming that file in the trusted comment and one naming the arm64 file.

use devicemesh_bot::selfupdate::{self, Failed, Outcome};
use devicemesh_release::Version;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

const KEY: &str = include_str!("fixtures/selfupdate/ed25519.pub");
const FILE: &[u8] = include_bytes!("fixtures/selfupdate/devicemesh-bot-0.2.0-linux-x86_64");
const NAME: &str = "devicemesh-bot-0.2.0-linux-x86_64";
const SIG: &str = include_str!("fixtures/selfupdate/devicemesh-bot-0.2.0-linux-x86_64.minisig");
const WRONG_NAME_SIG: &str = include_str!("fixtures/selfupdate/wrong-name.minisig");

fn v(text: &str) -> Version {
    Version::parse(text).unwrap()
}

fn temp_dir() -> PathBuf {
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "dm-selfupdate-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn asset_names_per_os_and_cpu() {
    let ver = v("0.2.0");
    let name = |os, arch| selfupdate::asset_name(ver, os, arch);
    assert_eq!(name("linux", "x86_64").as_deref(), Some(NAME));
    assert_eq!(
        name("linux", "aarch64").as_deref(),
        Some("devicemesh-bot-0.2.0-linux-arm64")
    );
    assert_eq!(
        name("macos", "aarch64").as_deref(),
        Some("devicemesh-bot-0.2.0-macos-arm64")
    );
    assert_eq!(
        name("macos", "x86_64").as_deref(),
        Some("devicemesh-bot-0.2.0-macos-x86_64")
    );
    assert_eq!(
        name("windows", "x86_64").as_deref(),
        Some("devicemesh-bot-0.2.0-windows-x86_64.exe")
    );
    // Not built: no file to ask for.
    assert_eq!(name("windows", "aarch64"), None);
    assert_eq!(name("linux", "riscv64"), None);
    assert_eq!(name("freebsd", "x86_64"), None);
    // This build's own target has a file.
    assert!(selfupdate::asset_name(ver, std::env::consts::OS, std::env::consts::ARCH).is_some());
}

#[test]
fn a_signed_file_for_this_name_and_a_newer_version_is_accepted() {
    let ok = selfupdate::check(KEY, FILE, SIG, v("0.2.0"), "linux", "x86_64", v("0.1.9"));
    assert_eq!(ok.as_deref(), Ok(NAME));
}

#[test]
fn a_bad_or_missing_signature_is_refused() {
    let check = |file: &[u8], sig: &str, key: &str| {
        selfupdate::check(key, file, sig, v("0.2.0"), "linux", "x86_64", v("0.1.0"))
    };
    let mut changed = FILE.to_vec();
    changed[0] ^= 1;
    assert_eq!(
        check(&changed, SIG, KEY),
        Err("release signature does not match".into())
    );
    for sig in ["", "not a signature"] {
        assert_eq!(
            check(FILE, sig, KEY),
            Err("release signature does not match".into())
        );
    }
    // The real release key did not sign this test file.
    if let Some(release_key) = selfupdate::RELEASE_KEY {
        assert!(check(FILE, SIG, release_key).is_err());
    }
    assert_eq!(
        check(FILE, SIG, "not a key"),
        Err("release key cannot be read".into())
    );
}

#[test]
fn a_signature_for_another_file_name_is_refused() {
    // The key signed the same bytes as the arm64 file.
    let r = selfupdate::check(
        KEY,
        FILE,
        WRONG_NAME_SIG,
        v("0.2.0"),
        "linux",
        "x86_64",
        v("0.1.0"),
    );
    assert_eq!(
        r,
        Err(format!(
            "signature is for devicemesh-bot-0.2.0-linux-arm64, not {NAME}"
        ))
    );
    // A signed 0.2.0 file offered as 0.3.0, or for another OS.
    let r = selfupdate::check(KEY, FILE, SIG, v("0.3.0"), "linux", "x86_64", v("0.1.0"));
    assert!(
        r.unwrap_err()
            .contains("not devicemesh-bot-0.3.0-linux-x86_64")
    );
    let r = selfupdate::check(KEY, FILE, SIG, v("0.2.0"), "macos", "x86_64", v("0.1.0"));
    assert!(
        r.unwrap_err()
            .contains("not devicemesh-bot-0.2.0-macos-x86_64")
    );
    let r = selfupdate::check(KEY, FILE, SIG, v("0.2.0"), "windows", "aarch64", v("0.1.0"));
    assert_eq!(r, Err("no bot program is built for this OS and CPU".into()));
}

#[test]
fn no_downgrade_and_no_reinstall() {
    for running in ["0.2.0", "0.2.1", "1.0.0"] {
        let r = selfupdate::check(KEY, FILE, SIG, v("0.2.0"), "linux", "x86_64", v(running));
        assert_eq!(r, Err(format!("version 0.2.0 is not newer than {running}")));
    }
}

#[test]
fn automatic_update_only_for_a_newer_release_once_and_not_after_a_rollback() {
    let running = v("0.2.0");
    let auto = |enabled, latest: Option<&str>, tried: Option<&str>, failed: Option<&str>| {
        selfupdate::auto_target(enabled, latest.map(v), running, tried.map(v), failed.map(v))
    };
    assert_eq!(auto(true, Some("0.3.0"), None, None), Some(v("0.3.0")));
    assert_eq!(auto(true, Some("0.10.0"), None, None), Some(v("0.10.0")));
    // Switched off, nothing known, the same, or older.
    assert_eq!(auto(false, Some("0.3.0"), None, None), None);
    assert_eq!(auto(true, None, None, None), None);
    assert_eq!(auto(true, Some("0.2.0"), None, None), None);
    assert_eq!(auto(true, Some("0.1.9"), None, None), None);
    // Tried in this run, or rolled back by the helper: not again by itself.
    assert_eq!(auto(true, Some("0.3.0"), Some("0.3.0"), None), None);
    assert_eq!(auto(true, Some("0.3.0"), None, Some("0.3.0")), None);
    // A newer release after a failed one is tried.
    assert_eq!(
        auto(true, Some("0.3.1"), Some("0.3.0"), Some("0.3.0")),
        Some(v("0.3.1"))
    );
}

/// One HTTP/1.1 server on localhost: path -> (status, body). Other paths answer 404.
async fn server(files: Vec<(&'static str, u16, Vec<u8>)>) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            let files = files.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.split_whitespace().nth(1).unwrap_or("").to_owned();
                let (status, body) = files
                    .iter()
                    .find(|(p, ..)| *p == path)
                    .map_or((404, Vec::new()), |(_, s, b)| (*s, b.clone()));
                let head = format!(
                    "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(&body).await;
            });
        }
    });
    format!("http://{addr}")
}

fn plain_client() -> reqwest::Client {
    devicemesh_bot::install_crypto();
    reqwest::Client::builder().build().unwrap()
}

fn check_fixture(file: &[u8], sig: &str) -> Result<(), String> {
    selfupdate::check(KEY, file, sig, v("0.2.0"), "linux", "x86_64", v("0.1.0")).map(|_| ())
}

#[tokio::test]
async fn download_takes_the_second_signature_name_and_checks_it() {
    let base = server(vec![
        (
            "/v0.2.0/devicemesh-bot-0.2.0-linux-x86_64",
            200,
            FILE.to_vec(),
        ),
        (
            "/v0.2.0/devicemesh-bot-0.2.0-linux-x86_64.minisig",
            200,
            SIG.as_bytes().to_vec(),
        ),
    ])
    .await;
    let (bytes, sig_name, _) = selfupdate::download(
        &plain_client(),
        &format!("{base}/v0.2.0"),
        NAME,
        check_fixture,
    )
    .await
    .unwrap();
    assert_eq!(bytes, FILE);
    assert_eq!(sig_name, format!("{NAME}.minisig"));
}

#[tokio::test]
async fn a_failed_download_or_check_gives_nothing() {
    let client = plain_client();
    let file = || ("/r/devicemesh-bot-0.2.0-linux-x86_64", 200, FILE.to_vec());

    // No program file in the release.
    let base = server(Vec::new()).await;
    let r = selfupdate::download(&client, &format!("{base}/r"), NAME, check_fixture).await;
    assert_eq!(r.unwrap_err(), format!("the release has no {NAME}"));

    // The program but neither signature.
    let base = server(vec![file()]).await;
    let r = selfupdate::download(&client, &format!("{base}/r"), NAME, check_fixture).await;
    assert_eq!(
        r.unwrap_err(),
        format!("the release has no signature for {NAME}")
    );

    // A server error is not a missing file.
    let base = server(vec![(
        "/r/devicemesh-bot-0.2.0-linux-x86_64",
        500,
        Vec::new(),
    )])
    .await;
    let r = selfupdate::download(&client, &format!("{base}/r"), NAME, check_fixture).await;
    assert!(r.unwrap_err().contains("500"));

    // A signature for another name stops at the check; the second name is not tried.
    let base = server(vec![
        file(),
        (
            "/r/devicemesh-bot-0.2.0-linux-x86_64.minisig2",
            200,
            WRONG_NAME_SIG.as_bytes().to_vec(),
        ),
        (
            "/r/devicemesh-bot-0.2.0-linux-x86_64.minisig",
            200,
            SIG.as_bytes().to_vec(),
        ),
    ])
    .await;
    let r = selfupdate::download(&client, &format!("{base}/r"), NAME, check_fixture).await;
    assert!(r.unwrap_err().starts_with("signature is for"));

    // Nothing listens.
    let r = selfupdate::download(&client, "http://127.0.0.1:1/r", NAME, check_fixture).await;
    assert!(r.is_err());
}

/// A staged update in `inbox`, as the bot leaves it.
fn staged(inbox: &Path, version: &str, sig: &str) {
    selfupdate::stage(
        inbox,
        v(version),
        NAME,
        FILE,
        &format!("{NAME}.minisig"),
        sig.as_bytes(),
    )
    .unwrap();
}

#[test]
fn the_helper_checks_the_staged_file_again_and_copies_it_to_its_own_folder() {
    let (data, work) = (temp_dir(), temp_dir());
    let inbox = selfupdate::inbox(&data);
    staged(&inbox, "0.2.0", SIG);
    let (version, copy) =
        selfupdate::prepare(&inbox, &work, "linux", "x86_64", KEY, v("0.1.0")).unwrap();
    assert_eq!(version, v("0.2.0"));
    assert_eq!(copy, work.join("files").join(NAME));
    assert_eq!(std::fs::read(&copy).unwrap(), FILE);

    // The same files, but the helper is not older: no downgrade.
    let r = selfupdate::prepare(&inbox, &work, "linux", "x86_64", KEY, v("0.2.0"));
    assert_eq!(
        r.unwrap_err(),
        Failed(
            Some(v("0.2.0")),
            "version 0.2.0 is not newer than 0.2.0".into()
        )
    );
    // Another CPU builds another name: that file is not there.
    let r = selfupdate::prepare(&inbox, &work, "linux", "aarch64", KEY, v("0.1.0"));
    assert_eq!(r.unwrap_err().0, Some(v("0.2.0")));
}

#[test]
fn the_helper_refuses_a_bad_request_a_wrong_signature_or_a_missing_one() {
    let (data, work) = (temp_dir(), temp_dir());
    let inbox = selfupdate::inbox(&data);
    // No request at all.
    let r = selfupdate::prepare(&inbox, &work, "linux", "x86_64", KEY, v("0.1.0"));
    assert_eq!(r.unwrap_err().0, None);

    staged(&inbox, "0.2.0", WRONG_NAME_SIG);
    let r = selfupdate::prepare(&inbox, &work, "linux", "x86_64", KEY, v("0.1.0"));
    assert!(r.unwrap_err().1.starts_with("signature is for"));
    assert!(!work.join("files").join(NAME).exists());

    std::fs::remove_file(inbox.join(format!("{NAME}.minisig"))).unwrap();
    let r = selfupdate::prepare(&inbox, &work, "linux", "x86_64", KEY, v("0.1.0"));
    assert_eq!(
        r.unwrap_err(),
        Failed(Some(v("0.2.0")), format!("no signature for {NAME}"))
    );

    std::fs::write(inbox.join("request"), "0.2\n").unwrap();
    let r = selfupdate::prepare(&inbox, &work, "linux", "x86_64", KEY, v("0.1.0"));
    assert_eq!(r.unwrap_err(), Failed(None, "bad version \"0.2\"".into()));
}

#[cfg(unix)]
#[test]
fn the_helper_does_not_follow_a_link_in_the_bot_folder() {
    let (data, work) = (temp_dir(), temp_dir());
    let inbox = selfupdate::inbox(&data);
    staged(&inbox, "0.2.0", SIG);
    let elsewhere = temp_dir().join("program");
    std::fs::write(&elsewhere, FILE).unwrap();
    std::fs::remove_file(inbox.join(NAME)).unwrap();
    std::os::unix::fs::symlink(&elsewhere, inbox.join(NAME)).unwrap();
    let r = selfupdate::prepare(&inbox, &work, "linux", "x86_64", KEY, v("0.1.0"));
    assert!(r.unwrap_err().1.contains("not a regular file"));
}

#[test]
fn rollback_happens_unless_the_new_version_confirms_in_time() {
    let data = temp_dir();
    let inbox = selfupdate::inbox(&data);
    let short = Duration::from_millis(50);
    let step = Duration::from_millis(10);
    // Nothing confirmed: roll back.
    assert!(!selfupdate::wait_confirmed(&inbox, v("0.2.0"), short, step));
    // The old bot (or anything else) confirming its own version does not keep the new one.
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(inbox.join("confirmed"), "0.1.0\n").unwrap();
    assert!(!selfupdate::wait_confirmed(&inbox, v("0.2.0"), short, step));
    // A link is not read.
    #[cfg(unix)]
    {
        let target = temp_dir().join("c");
        std::fs::write(&target, "0.2.0\n").unwrap();
        std::fs::remove_file(inbox.join("confirmed")).unwrap();
        std::os::unix::fs::symlink(&target, inbox.join("confirmed")).unwrap();
        assert!(!selfupdate::wait_confirmed(&inbox, v("0.2.0"), short, step));
        std::fs::remove_file(inbox.join("confirmed")).unwrap();
    }
    // Staging removes an older confirmation, so it cannot keep a new program by mistake.
    std::fs::write(inbox.join("confirmed"), "0.2.0\n").unwrap();
    staged(&inbox, "0.2.0", SIG);
    assert!(!selfupdate::wait_confirmed(&inbox, v("0.2.0"), short, step));
}

#[test]
fn the_new_bot_confirms_its_version_and_drops_the_staged_program() {
    let data = temp_dir();
    let inbox = selfupdate::inbox(&data);
    staged(&inbox, "0.2.0", SIG);
    selfupdate::confirm(&data);
    let confirmed = std::fs::read_to_string(inbox.join("confirmed")).unwrap();
    assert_eq!(confirmed.trim(), selfupdate::BOT_VERSION);
    assert!(!inbox.join(NAME).exists());
    assert!(!inbox.join(format!("{NAME}.minisig")).exists());
    let running = Version::parse(selfupdate::BOT_VERSION).unwrap();
    assert!(selfupdate::wait_confirmed(
        &inbox,
        running,
        Duration::ZERO,
        Duration::ZERO
    ));
}

#[test]
fn the_kept_program_goes_back_in_place() {
    let (dir, work) = (temp_dir(), temp_dir());
    let program = dir.join("devicemesh-bot");
    std::fs::write(&program, b"old program").unwrap();
    let old = selfupdate::keep_old(&program, &work).unwrap();
    let new = dir.join("checked");
    std::fs::write(&new, b"new program").unwrap();
    selfupdate::place(&new, &program).unwrap();
    assert_eq!(std::fs::read(&program).unwrap(), b"new program");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&program).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
    }
    selfupdate::place(&old, &program).unwrap();
    assert_eq!(std::fs::read(&program).unwrap(), b"old program");
    // No temporary file stays next to the program.
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    // A missing source changes nothing.
    assert!(selfupdate::place(&dir.join("missing"), &program).is_err());
    assert_eq!(std::fs::read(&program).unwrap(), b"old program");
}

#[test]
fn each_helper_result_is_told_once() {
    let (data, work) = (temp_dir(), temp_dir());
    assert_eq!(selfupdate::take_new_result(&data, &work), None);
    selfupdate::report(&work, &Ok(v("0.2.0")), 1);
    let outcome = selfupdate::take_new_result(&data, &work).unwrap();
    assert_eq!(outcome, Outcome::Installed(v("0.2.0")));
    assert_eq!(selfupdate::note(&outcome), "Bot updated to 0.2.0.");
    assert_eq!(selfupdate::take_new_result(&data, &work), None);
    assert_eq!(selfupdate::failed_version(&work), None);

    let why = "0.3.0 did not answer within 5 minutes; 0.2.0 is back";
    selfupdate::report(&work, &Err(Failed(Some(v("0.3.0")), why.into())), 2);
    let outcome = selfupdate::take_new_result(&data, &work).unwrap();
    assert_eq!(
        selfupdate::note(&outcome),
        format!("Bot update to 0.3.0 failed: {why}")
    );
    assert_eq!(selfupdate::failed_version(&work), Some(v("0.3.0")));
    // A restarted bot does not tell it again.
    assert_eq!(selfupdate::take_new_result(&data, &work), None);
}

#[test]
fn a_console_bot_does_not_update_itself() {
    let data = temp_dir();
    let why = selfupdate::available(&data).unwrap_err();
    assert!(
        why.contains("only the installed service") || why.contains("no release key"),
        "{why}"
    );
}
