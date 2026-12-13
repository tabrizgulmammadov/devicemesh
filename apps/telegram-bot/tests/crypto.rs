#![allow(clippy::unwrap_used, clippy::expect_used)]
//! ADR 0020: the bot's TLS uses aws-lc-rs, which offers post-quantum key exchange first.

#[test]
fn the_installed_provider_is_aws_lc_rs_with_post_quantum_key_exchange_first() {
    devicemesh_bot::install_crypto();
    let provider = rustls::crypto::CryptoProvider::get_default().expect("a provider is installed");
    let first = provider
        .kx_groups
        .first()
        .expect("at least one key exchange group");
    assert_eq!(first.name(), rustls::NamedGroup::X25519MLKEM768);
}
