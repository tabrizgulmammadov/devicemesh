//! For `.github/workflows/agent-service.yml` only: write a paired identity into
//! `DEVICEMESH_CI_DATA`, so CI can run the agent service in its sandbox
//! (audit O6). Ignored in normal test runs; the key and the code are thrown away after the job.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_agent::{PairInput, Paths, now_ms, pair};
use devicemesh_protocol::{OwnerId, PairingCode, PairingId, generate_signing_key, random_bytes};

#[test]
#[ignore = "run by the agent-service workflow, which sets DEVICEMESH_CI_DATA"]
fn write_a_paired_identity_for_the_service_test() {
    let dir = std::env::var_os("DEVICEMESH_CI_DATA").expect("DEVICEMESH_CI_DATA");
    let now = now_ms();
    let code = PairingCode {
        pairing_id: PairingId::new(),
        secret: random_bytes().unwrap(),
        owner_id: OwnerId::new(),
        controller_key: generate_signing_key().unwrap().verifying_key(),
        expires_at: now + 600_000,
        relay_url: None,
    }
    .encode();
    pair(
        &Paths::new(std::path::PathBuf::from(dir)),
        PairInput {
            code: &code,
            alias: "CI",
            now_ms: now,
        },
    )
    .unwrap();
}
