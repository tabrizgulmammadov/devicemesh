//! Builds the release public key into the program when `docs/minisign.pub` exists (ADR 0024).
//! Without it the bot cannot update itself: the update helper refuses to run.

fn main() {
    let key = std::path::Path::new("../../docs/minisign.pub");
    // A directory: a key file added later is noticed too.
    println!("cargo:rerun-if-changed=../../docs");
    if let Ok(text) = std::fs::read_to_string(key) {
        let line = text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with("untrusted comment:"));
        if let Some(line) = line {
            println!("cargo:rustc-env=DEVICEMESH_RELEASE_KEY={line}");
        }
    }
}
