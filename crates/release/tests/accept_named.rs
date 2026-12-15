#![allow(clippy::unwrap_used, clippy::expect_used)]

//! `accept_named`: the same checks as `accept` for a file name the caller builds (the bot's own
//! program). Fixtures as in accept.rs.

use devicemesh_release::{Error, Version, accept_named};

const FILE: &[u8] = include_bytes!("fixtures/devicemesh-agent_0.2.0_amd64.deb");
const NAME: &str = "devicemesh-agent_0.2.0_amd64.deb";
const PQ_KEY: &str = include_str!("fixtures/slh-dsa.pub");
const PQ_SIG: &str = include_str!("fixtures/devicemesh-agent_0.2.0_amd64.deb.minisig2");
const ED_KEY: &str = include_str!("fixtures/ed25519.pub");
const ED_SIG: &str = include_str!("fixtures/devicemesh-agent_0.2.0_amd64.deb.minisig");

fn v(text: &str) -> Version {
    Version::parse(text).unwrap()
}

#[test]
fn the_signed_name_and_a_newer_version_pass() {
    assert_eq!(
        accept_named(PQ_KEY, FILE, PQ_SIG, NAME, v("0.2.0"), v("0.1.0")),
        Ok(())
    );
    assert_eq!(
        accept_named(ED_KEY, FILE, ED_SIG, NAME, v("0.2.0"), v("0.1.0")),
        Ok(())
    );
}

#[test]
fn another_name_key_file_or_an_older_version_fails() {
    let r = accept_named(PQ_KEY, FILE, PQ_SIG, "other", v("0.2.0"), v("0.1.0"));
    assert_eq!(
        r,
        Err(Error::Name {
            signed: NAME.into(),
            wanted: "other".into()
        })
    );
    let r = accept_named(ED_KEY, FILE, PQ_SIG, NAME, v("0.2.0"), v("0.1.0"));
    assert_eq!(r, Err(Error::Signature));
    let r = accept_named(PQ_KEY, &FILE[1..], PQ_SIG, NAME, v("0.2.0"), v("0.1.0"));
    assert_eq!(r, Err(Error::Signature));
    let r = accept_named("x", FILE, PQ_SIG, NAME, v("0.2.0"), v("0.1.0"));
    assert_eq!(r, Err(Error::Key));
    let r = accept_named(PQ_KEY, FILE, PQ_SIG, NAME, v("0.2.0"), v("0.2.0"));
    assert_eq!(
        r,
        Err(Error::NotNewer {
            running: v("0.2.0"),
            offered: v("0.2.0")
        })
    );
}
