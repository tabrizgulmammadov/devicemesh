#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Update helper checks (ADR 0024) with the signed fixture of the `devicemesh-release` crate.

use devicemesh_agent::update::{REQUEST, installer, prepare};
use devicemesh_release::{Kind, Version};
use std::path::{Path, PathBuf};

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
        let (p, a) = installer(kind, file);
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
}
