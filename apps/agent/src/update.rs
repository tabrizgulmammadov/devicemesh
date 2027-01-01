//! Signed self-update (ADR 0024). Two sides in one file:
//!
//! - The agent ([`offer`]) downloads a release file and its signature from the public release
//!   repository, checks them, leaves them in `DATA/update` and starts the helper.
//! - The helper ([`run`]): `devicemesh-agent --config DATA update-helper WORK`.
//!
//! The OS starts it as root or SYSTEM when the agent asks, never as the agent account. It trusts
//! nothing in the agent's update folder `DATA/update`: it reads the requested version there, copies
//! the release file and its signature into `WORK/files`, a folder only it can write, checks them
//! again with the release key built into this program, and runs the OS installer. The installer
//! restarts the agent service, as a manual update does. The outcome goes to `WORK/result`.
//!
//! Rollback: the helper keeps a copy of the agent program in `WORK` before it installs. The new
//! agent writes its version to `DATA/update/confirmed` when it gets its first command signed by
//! the controller, run or refused. Without that within [`CONFIRM_WAIT`], the helper puts the copy
//! back and restarts the agent.

use devicemesh_release::{Kind, Version, accept, asset_name, signature_names};
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Release public key from `docs/minisign.pub` at build time (build.rs). `None`: no update.
pub const RELEASE_KEY: Option<&str> = option_env!("DEVICEMESH_RELEASE_KEY");

/// The Windows service name of the helper; the agent may only start it.
pub const WINDOWS_SERVICE: &str = "DeviceMeshUpdate";

/// The public release repository (docs/RELEASE_REPOSITORY.md). The host is not trusted: only the
/// signature with [`RELEASE_KEY`] decides. One release per version, tag `vX.Y.Z`.
pub const RELEASES: &str =
    "https://github.com/tabrizgulmammadov/devicemesh-releases/releases/download";

/// The file in the update folder that names the wanted version, one line `X.Y.Z`.
pub const REQUEST: &str = "request";
/// The outcome in the helper folder, readable by the agent.
pub const RESULT: &str = "result";
/// The version of the agent that got a command signed by the controller, in the update folder.
pub const CONFIRMED: &str = "confirmed";
/// The new agent has this long to get a command signed by the controller, or the helper rolls
/// back. The bot checks the version about every 3 minutes after an update, so this gives it a
/// few tries.
pub const CONFIRM_WAIT: Duration = Duration::from_secs(10 * 60);
/// The copy of the agent program from before the install, in the helper folder.
const OLD: &str = "agent.old";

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
    let file = open_no_link(path).map_err(|e| fail(&e))?;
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

/// Windows: the file was opened without following a link ([`open_no_link`]), so the opened
/// object itself must not be one (audit O8); the agent's service account cannot make links anyway
/// (no SeCreateSymbolicLinkPrivilege).
#[cfg(windows)]
fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    a.len() == b.len() && b.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
}

#[cfg(not(any(unix, windows)))]
fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    a.len() == b.len()
}

/// Open for reading. On Windows without following a link (`FILE_FLAG_OPEN_REPARSE_POINT`), so a
/// link swapped in after the first check is opened as itself and refused by [`same_file`]; on Unix
/// [`same_file`] compares device and inode, which a swap changes.
fn open_no_link(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options.open(path)
}

/// The OS installer for a checked release file. Fixed programs; only the file path varies.
/// `None` for a bot program (ADR 0029): the helper installs agent packages only.
pub fn installer(kind: Kind, file: &Path) -> Option<(PathBuf, Vec<OsString>)> {
    let file = file.as_os_str().to_owned();
    Some(match kind {
        Kind::Deb => ("/usr/bin/dpkg".into(), vec!["-i".into(), file]),
        Kind::Rpm => ("/usr/bin/rpm".into(), vec!["-U".into(), file]),
        Kind::MacPkg => (
            "/usr/sbin/installer".into(),
            vec!["-pkg".into(), file, "-target".into(), "/".into()],
        ),
        // NSIS silent mode: no pages, no pairing; the setup stops and starts the service.
        Kind::WindowsSetup => (file.into(), vec!["/S".into()]),
        Kind::BotLinux | Kind::BotMacos | Kind::BotWindows => return None,
    })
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

/// Windows: a real folder (not a link or junction) that only SYSTEM and Administrators own and
/// may change, read from its owner and access list (audit O8), not only trusted to the installer.
#[cfg(windows)]
fn check_work_dir(work: &Path) -> Result<(), String> {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    let m = std::fs::symlink_metadata(work).map_err(|e| format!("{}: {e}", work.display()))?;
    if !m.is_dir() || m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(format!("{} is not a folder", work.display()));
    }
    devicemesh_winsession::check_admin_folder(work)
}

#[cfg(not(any(unix, windows)))]
fn check_work_dir(work: &Path) -> Result<(), String> {
    Err(format!("{}: no helper on this OS", work.display()))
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

/// Agent side: note that this agent version got a command signed by the controller, so the
/// helper keeps it.
pub fn confirm(data_dir: &Path) {
    let dir = inbox(data_dir);
    let tmp = dir.join("confirmed.tmp");
    let done = std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::write(&tmp, format!("{}\n", crate::AGENT_VERSION)))
        .and_then(|()| std::fs::rename(&tmp, dir.join(CONFIRMED)));
    if let Err(e) = done {
        devicemesh_store::log_line!("update confirmation not written: {e}");
    }
}

/// True once `confirmed` in the update folder names `version`, checked every `every` up to `wait`.
pub fn wait_confirmed(inbox: &Path, version: Version, wait: Duration, every: Duration) -> bool {
    let end = Instant::now() + wait;
    loop {
        let named = read_limited(&inbox.join(CONFIRMED), 64)
            .ok()
            .and_then(|b| Version::parse(String::from_utf8_lossy(&b).trim()));
        if named == Some(version) {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(every);
    }
}

/// The macOS program in the folder that only root may change (security audit O2), or the path from
/// before it, for an install that has not moved yet. Never a link: the swap replaces the file itself.
fn mac_program(name: &str) -> PathBuf {
    let new = Path::new(MAC_BIN_DIR).join(name);
    if new.is_file() {
        new
    } else {
        Path::new("/usr/local/bin").join(name)
    }
}

/// See [`mac_program`].
const MAC_BIN_DIR: &str = "/Library/Application Support/DeviceMesh/bin";

/// The installed agent program: fixed paths from the packages. On Windows the helper runs from
/// its own copy next to it (scripts/install/windows/install-agent.ps1).
fn agent_program() -> Result<PathBuf, String> {
    if cfg!(windows) {
        let exe = std::env::current_exe().map_err(|e| format!("helper path: {e}"))?;
        let dir = exe.parent().ok_or("helper path has no folder")?;
        return Ok(dir.join("devicemesh-agent.exe"));
    }
    if cfg!(target_os = "macos") {
        return Ok(mac_program("devicemesh-agent"));
    }
    Ok("/usr/bin/devicemesh-agent".into())
}

/// Copy the agent program into the helper folder before the install.
pub fn keep_old(program: &Path, work: &Path) -> Result<PathBuf, String> {
    let old = work.join(OLD);
    std::fs::copy(program, &old).map_err(|e| format!("{}: {e}", program.display()))?;
    Ok(old)
}

/// Put the kept copy back in place of the program. The copy goes next to it first, so the swap
/// is one rename. Windows cannot replace a running program, so it tries again for a minute while
/// the agent service stops.
pub fn put_back(old: &Path, program: &Path) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("{}: {e}", program.display());
    let mut next = program.as_os_str().to_owned();
    next.push(".rollback");
    let next = PathBuf::from(next);
    std::fs::copy(old, &next).map_err(fail)?;
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        match std::fs::rename(&next, program) {
            Ok(()) => return Ok(()),
            Err(e) if cfg!(windows) && Instant::now() < end => {
                devicemesh_store::log_line!("{}: {e}; trying again", program.display());
                std::thread::sleep(Duration::from_secs(2));
            }
            Err(e) => {
                let _ = std::fs::remove_file(&next);
                return Err(fail(e));
            }
        }
    }
}

/// A fixed program and its arguments.
type Cmd = (String, Vec<&'static str>);

/// Fixed OS commands that restart the agent service around [`put_back`]: before, after.
fn agent_service_commands() -> (Vec<Cmd>, Vec<Cmd>) {
    if cfg!(windows) {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let sc = format!(r"{root}\System32\sc.exe");
        return (
            vec![(sc.clone(), vec!["stop", "DeviceMeshAgent"])],
            vec![(sc, vec!["start", "DeviceMeshAgent"])],
        );
    }
    if cfg!(target_os = "macos") {
        return (
            Vec::new(),
            vec![(
                "/bin/launchctl".into(),
                vec!["kickstart", "-k", "system/devicemesh.agent"],
            )],
        );
    }
    let systemctl = "/usr/bin/systemctl".to_owned();
    (
        Vec::new(),
        vec![
            // A service that failed too often refuses a restart until this.
            (
                systemctl.clone(),
                vec!["reset-failed", "devicemesh-agent.service"],
            ),
            (systemctl, vec!["restart", "devicemesh-agent.service"]),
        ],
    )
}

/// Put the old agent program back and restart the agent service.
fn roll_back(old: &Path, program: &Path) -> Result<(), String> {
    let (before, after) = agent_service_commands();
    for (cmd, args) in &before {
        // A stopped service is fine here.
        let _ = std::process::Command::new(cmd).args(args).output();
    }
    put_back(old, program)?;
    for (cmd, args) in &after {
        let out = std::process::Command::new(cmd)
            .args(args)
            .output()
            .map_err(|e| format!("{cmd}: {e}"))?;
        if !out.status.success() && args.first() != Some(&"reset-failed") {
            return Err(format!(
                "{cmd}: {}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
    }
    Ok(())
}

/// The whole helper run. Returns the installed version.
pub fn run(data_dir: &Path, work: &Path) -> Result<Version, String> {
    let key = RELEASE_KEY.ok_or("this build has no release key (docs/minisign.pub)")?;
    let running = Version::parse(crate::AGENT_VERSION).ok_or("running version is not X.Y.Z")?;
    check_work_dir(work)?;
    let kind = this_kind()?;
    let inbox = inbox(data_dir);
    let (version, file) = prepare(&inbox, work, kind, std::env::consts::ARCH, key, running)?;
    // The request stays: this process runs as root or SYSTEM and never writes or deletes in the
    // agent's folder, where the agent account could point a link or a junction at a system file
    // (security audit S5). The agent starts the helper only right after it staged a new request.
    let (program, args) = installer(kind, &file).ok_or("not an agent package")?;
    let agent = agent_program()?;
    let old = keep_old(&agent, work)?;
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
    if wait_confirmed(&inbox, version, CONFIRM_WAIT, Duration::from_secs(5)) {
        let _ = std::fs::remove_file(&old);
        return Ok(version);
    }
    devicemesh_store::log_line!(
        "{version} got no command from the controller in time: rolling back."
    );
    let back = roll_back(&old, &agent);
    Err(match back {
        Ok(()) => format!(
            "{version} did not reach the bot within {} minutes: {running} is back",
            CONFIRM_WAIT.as_secs() / 60
        ),
        Err(e) => format!("{version} did not reach the bot, and the rollback failed: {e}"),
    })
}

/// Agent side of an update: download, check, leave the files for the helper and start it.
/// Returns the text of the command result. The installer then restarts this agent.
pub async fn offer(data_dir: &Path, version: Version) -> Result<String, String> {
    let key = RELEASE_KEY.ok_or("this build has no release key (docs/minisign.pub)")?;
    let running = Version::parse(crate::AGENT_VERSION).ok_or("running version is not X.Y.Z")?;
    // The bot can send the same update again after the installer restarted this agent with it:
    // that is done, not a failure.
    if version == running {
        return Ok(format!("already runs {version}"));
    }
    // `accept` checks this too; asking first saves a download.
    if version < running {
        return Err(format!("version {version} is not newer than {running}"));
    }
    let kind = tokio::task::spawn_blocking(this_kind)
        .await
        .map_err(|e| e.to_string())??;
    let arch = std::env::consts::ARCH;
    let name = asset_name(version, kind, arch).ok_or("no release file is built for this device")?;

    let client = client()?;
    let base = format!("{RELEASES}/v{version}");
    let bytes = fetch(&client, &format!("{base}/{name}"), MAX_FILE)
        .await?
        .ok_or_else(|| format!("release v{version} has no {name}"))?;
    // The release workflow writes one of the two, depending on the key type.
    let mut checked = None;
    for signature_name in signature_names(&name) {
        let Some(signature) =
            fetch(&client, &format!("{base}/{signature_name}"), MAX_SIGNATURE).await?
        else {
            continue;
        };
        let signature = String::from_utf8(signature).map_err(|_| "signature is not text")?;
        accept(key, &bytes, &signature, version, kind, arch, running).map_err(|e| e.to_string())?;
        checked = Some((signature_name, signature));
        break;
    }
    let (signature_name, signature) =
        checked.ok_or_else(|| format!("release v{version} has no signature for {name}"))?;

    stage(
        &inbox(data_dir),
        version,
        &name,
        &bytes,
        &signature_name,
        signature.as_bytes(),
    )?;
    tokio::task::spawn_blocking(start_helper)
        .await
        .map_err(|e| e.to_string())??;
    Ok(format!(
        "installing {version}; the agent restarts when the installer is done"
    ))
}

/// HTTPS only, also after a redirect (GitHub sends release files from another host).
fn client() -> Result<reqwest::Client, String> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    reqwest::Client::builder()
        .https_only(true)
        .connect_timeout(std::time::Duration::from_secs(30))
        .timeout(std::time::Duration::from_secs(15 * 60))
        .user_agent(concat!("devicemesh-agent/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| e.to_string())
}

/// The body of `url`, at most `max` bytes. `None`: the server answered 404.
pub async fn fetch(
    client: &reqwest::Client,
    url: &str,
    max: u64,
) -> Result<Option<Vec<u8>>, String> {
    let fail = |e: &dyn std::fmt::Display| format!("{url}: {e}");
    let mut response = client.get(url).send().await.map_err(|e| fail(&e))?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !response.status().is_success() {
        return Err(fail(&response.status()));
    }
    if response.content_length().is_some_and(|n| n > max) {
        return Err(fail(&"too large"));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| fail(&e))? {
        if (bytes.len() + chunk.len()) as u64 > max {
            return Err(fail(&"too large"));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(Some(bytes))
}

/// Leave a checked release in the update folder. The request goes last, so it never names a file
/// that is still being written. Older files go first.
pub fn stage(
    inbox: &Path,
    version: Version,
    name: &str,
    file: &[u8],
    signature_name: &str,
    signature: &[u8],
) -> Result<(), String> {
    let fail = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    match std::fs::remove_dir_all(inbox) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(fail(inbox, e)),
    }
    std::fs::create_dir_all(inbox).map_err(|e| fail(inbox, e))?;
    for (file_name, bytes) in [(name, file), (signature_name, signature)] {
        let path = inbox.join(file_name);
        std::fs::write(&path, bytes).map_err(|e| fail(&path, e))?;
    }
    let path = inbox.join(REQUEST);
    std::fs::write(&path, format!("{version}\n")).map_err(|e| fail(&path, e))
}

/// Ask the OS to start the helper. Fixed programs and arguments; the install scripts allow the
/// agent account exactly this (ADR 0024, "Start right").
fn start_helper() -> Result<(), String> {
    let (program, args) = helper_command()?;
    let out = std::process::Command::new(&program)
        .args(args)
        .output()
        .map_err(|e| format!("{program}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{program}: {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// polkit allows the agent user to start this one unit. `--no-block`: the installer stops this agent.
#[cfg(target_os = "linux")]
fn helper_command() -> Result<(String, &'static [&'static str]), String> {
    Ok((
        "/usr/bin/systemctl".into(),
        &["start", "--no-block", "devicemesh-update.service"],
    ))
}

/// One sudoers line allows exactly this command. `-n`: fail instead of asking a password.
#[cfg(target_os = "macos")]
fn helper_command() -> Result<(String, &'static [&'static str]), String> {
    Ok((
        "/usr/bin/sudo".into(),
        &[
            "-n",
            "/bin/launchctl",
            "kickstart",
            "system/devicemesh.update",
        ],
    ))
}

/// The service's security descriptor lets the agent's service SID start it.
#[cfg(windows)]
fn helper_command() -> Result<(String, &'static [&'static str]), String> {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    Ok((
        format!(r"{root}\System32\sc.exe"),
        &["start", WINDOWS_SERVICE],
    ))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn helper_command() -> Result<(String, &'static [&'static str]), String> {
    Err("no update helper on this OS".into())
}
