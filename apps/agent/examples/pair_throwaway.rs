//! A paired agent folder for measurements (docs/TESTING.md, Resource use): a new identity paired
//! to a new, thrown-away controller key, with SMTP at `127.0.0.1:1` (refused, so the send retry
//! runs) and no controller that ever connects. `scripts/measure-resources.sh` uses it.
//!
//! `cargo run -p devicemesh-agent --example pair_throwaway -- DIR`

use devicemesh_agent::{PairInput, Paths, now_ms, pair};
use devicemesh_protocol::{OwnerId, PairingCode, PairingId, generate_signing_key, random_bytes};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::args().nth(1).ok_or("usage: pair_throwaway DIR")?;
    let code = PairingCode {
        pairing_id: PairingId::new(),
        secret: random_bytes()?,
        owner_id: OwnerId::new(),
        controller_key: generate_signing_key()?.verifying_key(),
        expires_at: now_ms() + 600_000,
        relay_url: None,
    };
    let out = pair(
        &Paths::new(dir),
        PairInput {
            code: &code.encode(),
            alias: "MEASURE",
            mail_address: "owner@example.com",
            smtp_server: "127.0.0.1:1",
            mail_password: "unused".into(),
            now_ms: now_ms(),
        },
    )?;
    println!("paired {}", out.device_id);
    Ok(())
}
