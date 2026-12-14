//! Update helper (ADR 0024): `devicemesh-agent --config DATA update-helper WORK`.
//!
//! The OS starts it as root or SYSTEM when the agent asks, never as the agent account. It trusts
//! nothing in the agent's update folder `DATA/update`: it reads the requested version there, copies
//! the release file and its signature into `WORK/files`, a folder only it can write, checks them
//! again with the release key built into this program, and runs the OS installer. The installer
//! restarts the agent service, as a manual update does. The outcome goes to `WORK/result`.

use devicemesh_release::{Kind, Version, accept, asset_name, signature_names};
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Release public key from `docs/minisign.pub` at build time (build.rs). `None`: no update.
pub const RELEASE_KEY: Option<&str> = option_env!("DEVICEMESH_RELEASE_KEY");

/// The Windows service name of the helper; the agent may only start it.
pub const WINDOWS_SERVICE: &str = "DeviceMeshUpdate";

/// The file in the update folder that names the wanted version, one line `X.Y.Z`.
pub const REQUEST: &str = "request";
/// The outcome in the helper folder, readable by the agent.
pub const RESULT: &str = "result";

/// Largest release file the helper copies. A package is a few MB; this only stops a runaway read.
const MAX_FILE: u64 = 512 * 1024 * 1024;
/// minisign 2 signatures are about 11 KB.
const MAX_SIGNATURE: u64 = 64 * 1024;

/// The folder where the agent leaves an update for the helper.
pub fn inbox(data_dir: &Path) -> PathBuf {
    data_dir.join("update")
}

/// Read the request, copy the release file and its signature into `work/files` and check them.
/// Returns the version and the copied file. Nothing is installed here.
pub fn prepare(
    inbox: &Path,
    work: &Path,
    kind: Kind,
    arch: &str,
    key: &str,
    running: Version,
) -> Result<(Version, PathBuf), String> {
    let request = read_limited(&inbox.join(REQUEST), 64)?;
    let text = String::from_utf8_lossy(&request);
    let version =
        Version::parse(text.trim()).ok_or_else(|| format!("bad version {:?}", text.trim()))?;
    let name = asset_name(version, kind, arch).ok_or("no release file is built for this device")?;

    let files = work.join("files");
    match std::fs::remove_dir_all(&files) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", files.display())),
    }
    std::fs::create_dir(&files).map_err(|e| format!("{}: {e}", files.display()))?;

    let bytes = read_limited(&inbox.join(&name), MAX_FILE)?;
    let signature = signature_names(&name)
        .iter()
        .find_map(|s| read_limited(&inbox.join(s), MAX_SIGNATURE).ok())
        .ok_or_else(|| format!("no signature for {name}"))?;
    let signature = String::from_utf8(signature).map_err(|_| "signature is not text")?;
    accept(key, &bytes, &signature, version, kind, arch, running).map_err(|e| e.to_string())?;

    // The installer reads this copy, which the agent cannot change.
    let copy = files.join(&name);
    std::fs::write(&copy, &bytes).map_err(|e| format!("{}: {e}", copy.display()))?;
    Ok((version, copy))
}

/// A regular file of at most `max` bytes. A link, folder or pipe in the agent's folder is refused.
fn read_limited(path: &Path, max: u64) -> Result<Vec<u8>, String> {
    let fail = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let before = std::fs::symlink_metadata(path).map_err(|e| fail(&e))?;
    if !before.file_type().is_file() {
        return Err(fail(&"not a regular file"));
    }
    let file = std::fs::File::open(path).map_err(|e| fail(&e))?;
    let after = file.metadata().map_err(|e| fail(&e))?;
    if !after.is_file() || !same_file(&before, &after) {
        return Err(fail(&"changed while opened"));
    }
    let mut bytes = Vec::new();
    file.take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| fail(&e))?;
    if bytes.len() as u64 > max {
        return Err(fail(&"too large"));
    }
    Ok(bytes)
}

#[cfg(unix)]
fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

/// The agent's service account cannot make links on Windows (no SeCreateSymbolicLinkPrivilege).
#[cfg(not(unix))]
fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    a.len() == b.len()
}

/// The OS installer for a checked release file. Fixed programs; only the file path varies.
pub fn installer(kind: Kind, file: &Path) -> (PathBuf, Vec<OsString>) {
    let file = file.as_os_str().to_owned();
    match kind {
        Kind::Deb => ("/usr/bin/dpkg".into(), vec!["-i".into(), file]),
        Kind::Rpm => ("/usr/bin/rpm".into(), vec!["-U".into(), file]),
        Kind::MacPkg => (
            "/usr/sbin/installer".into(),
            vec!["-pkg".into(), file, "-target".into(), "/".into()],
        ),
        // NSIS silent mode: no pages, no pairing; the setup stops and starts the service.
        Kind::WindowsSetup => (file.into(), vec!["/S".into()]),
    }
}

/// The helper folder must belong to root and be writable by no one else, or the agent could swap
/// the checked copy before the installer reads it. On Windows the installer sets its access list.
#[cfg(unix)]
fn check_work_dir(work: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::symlink_metadata(work).map_err(|e| format!("{}: {e}", work.display()))?;
    if !m.is_dir() || m.uid() != 0 || m.mode() & 0o022 != 0 {
        return Err(format!(
            "{} must be a folder of root, writable by root only",
            work.display()
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_work_dir(work: &Path) -> Result<(), String> {
    let m = std::fs::symlink_metadata(work).map_err(|e| format!("{}: {e}", work.display()))?;
    if m.is_dir() {
        Ok(())
    } else {
        Err(format!("{} is not a folder", work.display()))
    }
}

/// The package kind that installed this agent.
fn this_kind() -> Result<Kind, String> {
    if cfg!(windows) {
        return Ok(Kind::WindowsSetup);
    }
    if cfg!(target_os = "macos") {
        return Ok(Kind::MacPkg);
    }
    let installed = |program: &str, args: &[&str]| {
        std::process::Command::new(program)
            .args(args)
            .output()
            .is_ok_and(|o| o.status.success())
    };
    if installed("/usr/bin/dpkg-query", &["-W", "devicemesh-agent"]) {
        return Ok(Kind::Deb);
    }
    if installed("/usr/bin/rpm", &["-q", "devicemesh-agent"]) {
        return Ok(Kind::Rpm);
    }
    Err("devicemesh-agent was not installed from a release package".into())
}

/// Write the outcome where the agent can read it. The helper folder is root's, so a plain
/// write cannot be sent elsewhere by a link.
pub fn report(work: &Path, outcome: &Result<Version, String>, now_ms: u64) {
    let line = match outcome {
        Ok(v) => format!("installed {v} {now_ms}\n"),
        Err(e) => format!("failed {now_ms} {e}\n"),
    };
    let tmp = work.join("result.tmp");
    let done = std::fs::write(&tmp, line).and_then(|()| std::fs::rename(&tmp, work.join(RESULT)));
    if let Err(e) = done {
        devicemesh_store::log_line!("update result not written: {e}");
    }
}

/// The whole helper run. Returns the installed version.
pub fn run(data_dir: &Path, work: &Path) -> Result<Version, String> {
    let key = RELEASE_KEY.ok_or("this build has no release key (docs/minisign.pub)")?;
    let running = Version::parse(crate::AGENT_VERSION).ok_or("running version is not X.Y.Z")?;
    check_work_dir(work)?;
    let kind = this_kind()?;
    let inbox = inbox(data_dir);
    let (version, file) = prepare(&inbox, work, kind, std::env::consts::ARCH, key, running)?;
    // One request, one try: a failed install is not repeated at the next start.
    let _ = std::fs::remove_file(inbox.join(REQUEST));
    let (program, args) = installer(kind, &file);
    let out = std::process::Command::new(&program)
        .args(&args)
        .env("DEBIAN_FRONTEND", "noninteractive")
        .output()
        .map_err(|e| format!("{}: {e}", program.display()))?;
    if !out.status.success() {
        return Err(format!(
            "{}: {}: {}",
            program.display(),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(version)
}
