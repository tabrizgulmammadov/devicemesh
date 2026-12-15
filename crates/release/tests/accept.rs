#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Fixtures made with minisign 2.0.1 (`-G -W` for SLH-DSA, `-G -E -W` for Ed25519)
//! over `fixtures/devicemesh-agent_0.2.0_amd64.deb`. The secret keys were thrown away.

use devicemesh_release::{Error, Kind, Version, accept, asset_name, signature_names};

const FILE: &[u8] = include_bytes!("fixtures/devicemesh-agent_0.2.0_amd64.deb");
const NAME: &str = "devicemesh-agent_0.2.0_amd64.deb";
const X86: &str = "x86_64";
const PQ_KEY: &str = include_str!("fixtures/slh-dsa.pub");
const PQ_SIG: &str = include_str!("fixtures/devicemesh-agent_0.2.0_amd64.deb.minisig2");
const ED_KEY: &str = include_str!("fixtures/ed25519.pub");
const ED_SIG: &str = include_str!("fixtures/devicemesh-agent_0.2.0_amd64.deb.minisig");

fn v(text: &str) -> Version {
    Version::parse(text).unwrap()
}

#[test]
fn both_key_kinds_are_accepted() {
    let ok = accept(PQ_KEY, FILE, PQ_SIG, v("0.2.0"), Kind::Deb, X86, v("0.1.0"));
    assert_eq!(ok.as_deref(), Ok(NAME));
    let ok = accept(ED_KEY, FILE, ED_SIG, v("0.2.0"), Kind::Deb, X86, v("0.1.0"));
    assert_eq!(ok.as_deref(), Ok(NAME));
}

#[test]
fn a_changed_file_or_another_key_fails() {
    let mut changed = FILE.to_vec();
    changed[0] ^= 1;
    let r = accept(
        PQ_KEY,
        &changed,
        PQ_SIG,
        v("0.2.0"),
        Kind::Deb,
        X86,
        v("0.1.0"),
    );
    assert_eq!(r, Err(Error::Signature));
    let r = accept(ED_KEY, FILE, PQ_SIG, v("0.2.0"), Kind::Deb, X86, v("0.1.0"));
    assert_eq!(r, Err(Error::Signature));
    let r = accept(
        "not a key",
        FILE,
        PQ_SIG,
        v("0.2.0"),
        Kind::Deb,
        X86,
        v("0.1.0"),
    );
    assert_eq!(r, Err(Error::Key));
    let r = accept(
        PQ_KEY,
        FILE,
        "not a signature",
        v("0.2.0"),
        Kind::Deb,
        X86,
        v("0.1.0"),
    );
    assert_eq!(r, Err(Error::Signature));
}

#[test]
fn the_signed_name_must_be_the_one_asked_for() {
    // Another CPU.
    let r = accept(
        PQ_KEY,
        FILE,
        PQ_SIG,
        v("0.2.0"),
        Kind::Deb,
        "aarch64",
        v("0.1.0"),
    );
    assert_eq!(
        r,
        Err(Error::Name {
            signed: NAME.into(),
            wanted: "devicemesh-agent_0.2.0_arm64.deb".into()
        })
    );
    // A signed 0.2.0 file offered as 0.3.0 (docs/SECURITY_AUDIT.md, L9).
    let r = accept(PQ_KEY, FILE, PQ_SIG, v("0.3.0"), Kind::Deb, X86, v("0.1.0"));
    assert_eq!(
        r,
        Err(Error::Name {
            signed: NAME.into(),
            wanted: "devicemesh-agent_0.3.0_amd64.deb".into()
        })
    );
    // No such package.
    let r = accept(
        PQ_KEY,
        FILE,
        PQ_SIG,
        v("0.2.0"),
        Kind::WindowsSetup,
        "aarch64",
        v("0.1.0"),
    );
    assert_eq!(r, Err(Error::NoAsset));
}

#[test]
fn no_downgrade_and_no_reinstall() {
    for running in ["0.2.0", "0.3.0", "1.0.0"] {
        let r = accept(PQ_KEY, FILE, PQ_SIG, v("0.2.0"), Kind::Deb, X86, v(running));
        assert_eq!(
            r,
            Err(Error::NotNewer {
                running: v(running),
                offered: v("0.2.0")
            })
        );
    }
}

#[test]
fn versions_have_one_spelling() {
    assert!(v("0.10.0") > v("0.9.9"));
    assert_eq!(v("1.2.3").to_string(), "1.2.3");
    for bad in [
        "",
        "1",
        "1.2",
        "1.2.3.4",
        "01.2.3",
        "1.2.x",
        "1.2.3-rc1",
        " 1.2.3",
        "1..3",
    ] {
        assert_eq!(Version::parse(bad), None, "{bad:?}");
    }
}

#[test]
fn asset_names_match_the_release_workflow() {
    let ver = v("0.2.0");
    let name = |kind, arch| asset_name(ver, kind, arch);
    assert_eq!(name(Kind::Deb, "x86_64").as_deref(), Some(NAME));
    assert_eq!(
        name(Kind::Deb, "aarch64").as_deref(),
        Some("devicemesh-agent_0.2.0_arm64.deb")
    );
    assert_eq!(
        name(Kind::Rpm, "x86_64").as_deref(),
        Some("devicemesh-agent-0.2.0-1.x86_64.rpm")
    );
    assert_eq!(
        name(Kind::Rpm, "aarch64").as_deref(),
        Some("devicemesh-agent-0.2.0-1.aarch64.rpm")
    );
    assert_eq!(
        name(Kind::MacPkg, "aarch64").as_deref(),
        Some("devicemesh-agent-0.2.0-macos-arm64.pkg")
    );
    assert_eq!(
        name(Kind::MacPkg, "x86_64").as_deref(),
        Some("devicemesh-agent-0.2.0-macos-x86_64.pkg")
    );
    assert_eq!(
        name(Kind::WindowsSetup, "x86_64").as_deref(),
        Some("devicemesh-agent-0.2.0-setup.exe")
    );
    assert_eq!(name(Kind::WindowsSetup, "aarch64"), None);
    assert_eq!(name(Kind::Deb, "riscv64"), None);
    assert_eq!(
        signature_names(NAME),
        [format!("{NAME}.minisig2"), format!("{NAME}.minisig")]
    );
}

#[test]
fn bot_names_match_the_release_workflow() {
    // ADR 0029: release.yml writes exactly these names, and the bot's own update asks for them.
    let ver = v("0.2.0");
    let name = |kind, arch| asset_name(ver, kind, arch);
    assert_eq!(
        name(Kind::BotLinux, "x86_64").as_deref(),
        Some("devicemesh-bot-0.2.0-linux-x86_64")
    );
    assert_eq!(
        name(Kind::BotLinux, "aarch64").as_deref(),
        Some("devicemesh-bot-0.2.0-linux-arm64")
    );
    assert_eq!(
        name(Kind::BotMacos, "aarch64").as_deref(),
        Some("devicemesh-bot-0.2.0-macos-arm64")
    );
    assert_eq!(
        name(Kind::BotMacos, "x86_64").as_deref(),
        Some("devicemesh-bot-0.2.0-macos-x86_64")
    );
    assert_eq!(
        name(Kind::BotWindows, "x86_64").as_deref(),
        Some("devicemesh-bot-0.2.0-windows-x86_64.exe")
    );
    // Not built.
    assert_eq!(name(Kind::BotWindows, "aarch64"), None);
    for kind in [Kind::BotLinux, Kind::BotMacos, Kind::BotWindows] {
        assert_eq!(name(kind, "riscv64"), None);
        assert_eq!(name(kind, "x86"), None);
        assert!(!kind.is_agent_package());
    }
    for kind in [Kind::Deb, Kind::Rpm, Kind::MacPkg, Kind::WindowsSetup] {
        assert!(kind.is_agent_package());
    }
}

#[test]
fn the_bot_kind_follows_the_os() {
    assert_eq!(Kind::bot("linux"), Some(Kind::BotLinux));
    assert_eq!(Kind::bot("macos"), Some(Kind::BotMacos));
    assert_eq!(Kind::bot("windows"), Some(Kind::BotWindows));
    for os in ["", "freebsd", "android", "ios", "Linux", "darwin"] {
        assert_eq!(Kind::bot(os), None, "{os:?}");
    }
    // This build's own OS has a bot release on the three supported systems.
    if cfg!(any(target_os = "linux", target_os = "macos", windows)) {
        assert!(Kind::bot(std::env::consts::OS).is_some());
    }
}

#[test]
fn a_signed_agent_package_is_not_a_bot_program() {
    // The signature is good, but it names the .deb, so it cannot pass as the bot.
    let r = accept(
        PQ_KEY,
        FILE,
        PQ_SIG,
        v("0.2.0"),
        Kind::BotLinux,
        X86,
        v("0.1.0"),
    );
    assert_eq!(
        r,
        Err(Error::Name {
            signed: NAME.into(),
            wanted: "devicemesh-bot-0.2.0-linux-x86_64".into()
        })
    );
    let r = accept(
        PQ_KEY,
        FILE,
        PQ_SIG,
        v("0.2.0"),
        Kind::BotWindows,
        "aarch64",
        v("0.1.0"),
    );
    assert_eq!(r, Err(Error::NoAsset));
}
