#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Update helper checks (ADR 0024) with the signed fixture of the `devicemesh-release` crate.

use devicemesh_agent::update::{
    CONFIRMED, REQUEST, confirm, fetch, inbox, installer, keep_old, offer, prepare, put_back,
    stage, wait_confirmed,
};
use devicemesh_release::{Kind, Version};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const FIXTURES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../crates/release/tests/fixtures"
);
const NAME: &str = "devicemesh-agent_0.2.0_amd64.deb";

fn v(text: &str) -> Version {
    Version::parse(text).unwrap()
}

/// An update folder with the signed fixture and a request, and an empty helper folder.
fn setup(tag: &str, request: &str) -> (PathBuf, PathBuf, String) {
    let root = std::env::temp_dir().join(format!("dm-update-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (inbox, work) = (root.join("update"), root.join("work"));
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    let fixtures = Path::new(FIXTURES);
    for f in [NAME.to_owned(), format!("{NAME}.minisig2")] {
        std::fs::copy(fixtures.join(&f), inbox.join(&f)).unwrap();
    }
    std::fs::write(inbox.join(REQUEST), request).unwrap();
    let key = std::fs::read_to_string(fixtures.join("slh-dsa.pub")).unwrap();
    (inbox, work, key)
}

#[test]
fn a_signed_newer_file_is_copied_and_checked() {
    let (inbox, work, key) = setup("ok", "0.2.0\n");
    let (version, copy) = prepare(&inbox, &work, Kind::Deb, "x86_64", &key, v("0.1.0")).unwrap();
    assert_eq!(version, v("0.2.0"));
    assert_eq!(copy, work.join("files").join(NAME));
    assert_eq!(
        std::fs::read(&copy).unwrap(),
        std::fs::read(inbox.join(NAME)).unwrap()
    );
}

#[test]
fn the_helper_trusts_nothing_in_the_update_folder() {
    // Another CPU: the file the device would need is not there.
    let (inbox, work, key) = setup("arch", "0.2.0");
    let r = prepare(&inbox, &work, Kind::Deb, "aarch64", &key, v("0.1.0"));
    assert!(r.unwrap_err().contains("_arm64.deb"));

    // Same version as the running one.
    let r = prepare(&inbox, &work, Kind::Deb, "x86_64", &key, v("0.2.0"));
    assert!(r.unwrap_err().contains("not newer"));

    // A changed file.
    let mut bytes = std::fs::read(inbox.join(NAME)).unwrap();
    bytes[0] ^= 1;
    std::fs::write(inbox.join(NAME), bytes).unwrap();
    let r = prepare(&inbox, &work, Kind::Deb, "x86_64", &key, v("0.1.0"));
    assert!(r.unwrap_err().contains("signature"));
    assert!(!work.join("files").join(NAME).exists());

    // A request that is not a version.
    let (inbox, work, key) = setup("bad", "../../etc/passwd");
    let r = prepare(&inbox, &work, Kind::Deb, "x86_64", &key, v("0.1.0"));
    assert!(r.unwrap_err().contains("bad version"));

    // No signature.
    let (inbox, work, key) = setup("nosig", "0.2.0");
    std::fs::remove_file(inbox.join(format!("{NAME}.minisig2"))).unwrap();
    let r = prepare(&inbox, &work, Kind::Deb, "x86_64", &key, v("0.1.0"));
    assert!(r.unwrap_err().contains("no signature"));
}

#[cfg(unix)]
#[test]
fn a_link_in_the_update_folder_is_refused() {
    let (inbox, work, key) = setup("link", "0.2.0");
    let real = inbox.join("real.deb");
    std::fs::rename(inbox.join(NAME), &real).unwrap();
    std::os::unix::fs::symlink(&real, inbox.join(NAME)).unwrap();
    let r = prepare(&inbox, &work, Kind::Deb, "x86_64", &key, v("0.1.0"));
    assert!(r.unwrap_err().contains("not a regular file"));
}

#[test]
fn installers_are_fixed_programs() {
    let file = Path::new("/w/files/x");
    let cmd = |kind| {
        let (p, a) = installer(kind, file).unwrap();
        let a: Vec<String> = a.iter().map(|s| s.to_string_lossy().into()).collect();
        (p.to_string_lossy().into_owned(), a)
    };
    assert_eq!(
        cmd(Kind::Deb),
        (
            "/usr/bin/dpkg".into(),
            vec!["-i".into(), "/w/files/x".into()]
        )
    );
    assert_eq!(
        cmd(Kind::Rpm),
        (
            "/usr/bin/rpm".into(),
            vec!["-U".into(), "/w/files/x".into()]
        )
    );
    assert_eq!(cmd(Kind::MacPkg).0, "/usr/sbin/installer");
    assert_eq!(
        cmd(Kind::WindowsSetup),
        ("/w/files/x".into(), vec!["/S".into()])
    );
    // The helper never runs a bot program (ADR 0029).
    for kind in [Kind::BotLinux, Kind::BotMacos, Kind::BotWindows] {
        assert_eq!(installer(kind, file), None);
    }
}

#[test]
fn the_helper_accepts_what_the_agent_staged() {
    let root = std::env::temp_dir().join(format!("dm-update-stage-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (inbox, work) = (root.join("update"), root.join("work"));
    std::fs::create_dir_all(&work).unwrap();
    // A file of an earlier offer goes away.
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(inbox.join("old.deb"), b"old").unwrap();
    let fixtures = Path::new(FIXTURES);
    let file = std::fs::read(fixtures.join(NAME)).unwrap();
    let signature_name = format!("{NAME}.minisig2");
    let signature = std::fs::read(fixtures.join(&signature_name)).unwrap();
    stage(&inbox, v("0.2.0"), NAME, &file, &signature_name, &signature).unwrap();
    assert!(!inbox.join("old.deb").exists());
    assert_eq!(
        std::fs::read_to_string(inbox.join(REQUEST)).unwrap(),
        "0.2.0\n"
    );
    let key = std::fs::read_to_string(fixtures.join("slh-dsa.pub")).unwrap();
    let (version, _) = prepare(&inbox, &work, Kind::Deb, "x86_64", &key, v("0.1.0")).unwrap();
    assert_eq!(version, v("0.2.0"));
}

/// A one-shot HTTP server on 127.0.0.1 that answers each connection with `answer(path)`.
fn serve(answer: fn(&str) -> Vec<u8>) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = [0u8; 2048];
            let n = stream.read(&mut request).unwrap();
            let text = String::from_utf8_lossy(&request[..n]).into_owned();
            let path = text.split_whitespace().nth(1).unwrap_or("").to_owned();
            let _ = stream.write_all(&answer(&path));
        }
    });
    format!("http://{address}")
}

fn http(status: &str, body: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    out.extend_from_slice(body);
    out
}

#[tokio::test]
async fn a_download_is_size_limited_and_a_missing_file_is_none() {
    let base = serve(|path| match path {
        "/ok" => http("200 OK", b"release"),
        "/big" => http("200 OK", &[0u8; 100]),
        "/fail" => http("500 Internal Server Error", b""),
        _ => http("404 Not Found", b""),
    });
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let client = reqwest::Client::new();
    let get = |path: &str| format!("{base}{path}");
    assert_eq!(
        fetch(&client, &get("/ok"), 64).await.unwrap(),
        Some(b"release".to_vec())
    );
    assert_eq!(fetch(&client, &get("/none"), 64).await.unwrap(), None);
    assert!(
        fetch(&client, &get("/big"), 64)
            .await
            .unwrap_err()
            .contains("too large")
    );
    assert!(
        fetch(&client, &get("/fail"), 64)
            .await
            .unwrap_err()
            .contains("500")
    );
}

#[tokio::test]
async fn a_build_without_a_release_key_offers_no_update() {
    let dir = std::env::temp_dir().join(format!("dm-update-nokey-{}", std::process::id()));
    if devicemesh_agent::update::RELEASE_KEY.is_none() {
        let r = offer(&dir, v("99.0.0")).await;
        assert!(r.unwrap_err().contains("no release key"));
        assert!(!dir.join("update").exists());
    }
}

#[tokio::test]
async fn an_update_to_the_running_version_is_done_and_an_older_one_is_refused() {
    // The bot can send the update again after the agent restarted with it; the new agent says
    // it already runs that version instead of "update failed". Nothing is downloaded or staged.
    let dir = std::env::temp_dir().join(format!("dm-update-same-{}", std::process::id()));
    let running = v(devicemesh_agent::AGENT_VERSION);
    assert_eq!(
        offer(&dir, running).await,
        Ok(format!("already runs {running}"))
    );
    assert!(!dir.join("update").exists());
    let r = offer(&dir, v("0.0.1")).await.unwrap_err();
    assert!(
        r.contains("not newer") || r.contains("no release key"),
        "{r}"
    );
    assert!(!dir.join("update").exists());
}

#[test]
fn only_a_confirmation_of_the_new_version_keeps_it() {
    let (dir, _, _) = setup("confirm", "0.2.0\n");
    let data = dir.parent().unwrap().to_owned();
    let running = v(devicemesh_agent::AGENT_VERSION);
    let (now, short) = (Duration::ZERO, Duration::from_millis(1));
    assert!(!wait_confirmed(&inbox(&data), running, now, short));

    confirm(&data);
    assert!(wait_confirmed(&inbox(&data), running, now, short));
    let newer = v("9999.0.0");
    let start = Instant::now();
    assert!(!wait_confirmed(
        &inbox(&data),
        newer,
        Duration::from_millis(50),
        short
    ));
    assert!(start.elapsed() >= Duration::from_millis(50));

    // A new download clears an old confirmation.
    stage(&inbox(&data), newer, NAME, b"x", "s", b"y").unwrap();
    assert!(!inbox(&data).join(CONFIRMED).exists());
}

#[test]
fn the_kept_copy_goes_back_in_one_rename() {
    let (_, work, _) = setup("rollback", "0.2.0\n");
    let program = work.parent().unwrap().join("devicemesh-agent");
    std::fs::write(&program, "old program").unwrap();
    let old = keep_old(&program, &work).unwrap();
    std::fs::write(&program, "new program").unwrap();

    put_back(&old, &program).unwrap();
    assert_eq!(std::fs::read_to_string(&program).unwrap(), "old program");
    let mut next = program.as_os_str().to_owned();
    next.push(".rollback");
    assert!(!PathBuf::from(next).exists());
    assert!(keep_old(&work.join("missing"), &work).is_err());
}
