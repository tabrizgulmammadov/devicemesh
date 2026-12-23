//! The bot updates itself (ADR 0024, "Bot self-update"). Two sides in one file, as in the agent:
//!
//! - The bot ([`offer`]) downloads its own program for this OS and CPU and its signature from the
//!   public release repository, checks them with the release key built into this program, leaves
//!   them in `DATA/update` and asks the OS to start the helper.
//! - The helper ([`run`]): `devicemesh-bot --config DATA update-helper WORK`, the same program file in
//!   a second role. The OS starts it as root or SYSTEM, never as the bot account, because the bot
//!   cannot write its own program file. It trusts nothing in `DATA/update`: it reads the requested
//!   version there, builds the file name itself, copies the file and its signature into `WORK/files`,
//!   which only it can write, checks them again and puts the checked copy in place of the program.
//!
//! Rollback: the helper keeps a copy of the program in `WORK` and restarts the bot service. The new
//! bot writes its version to `DATA/update/confirmed` after its first successful Telegram poll.
//! Without that within [`CONFIRM_WAIT`], the helper puts the copy back and restarts the bot again.
//! The outcome goes to `WORK/result`; the running bot reads it and tells the owner.

use devicemesh_release::{Version, accept_named, signature_names};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Release public key from `docs/minisign.pub` at build time (build.rs). `None`: no self-update.
pub const RELEASE_KEY: Option<&str> = option_env!("DEVICEMESH_RELEASE_KEY");

/// The version of this program.
pub const BOT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The public release repository (docs/RELEASE_REPOSITORY.md). The host is not trusted: only the
/// signature with [`RELEASE_KEY`] decides. One release per version, tag `vX.Y.Z`.
pub const RELEASES: &str =
    "https://github.com/tabrizgulmammadov/devicemesh-releases/releases/download";

/// The Windows service of the helper; the bot service may only start it.
pub const WINDOWS_SERVICE: &str = "DeviceMeshBotUpdate";
/// The Windows service of the bot itself (scripts/install/windows/install-bot.ps1).
#[cfg(windows)]
const WINDOWS_BOT_SERVICE: &str = "DeviceMeshBot";

/// The file in the update folder that names the wanted version, one line `X.Y.Z`.
pub const REQUEST: &str = "request";
/// The outcome in the helper folder, readable by the bot.
pub const RESULT: &str = "result";
/// The version of the bot that polled Telegram after its start, in the update folder.
pub const CONFIRMED: &str = "confirmed";
/// The result line the bot told the owner last, in the data folder, so a restart does not repeat it.
const REPORTED: &str = "self-update-reported";
/// The new bot has this long to poll Telegram once, or the helper rolls back. A healthy bot polls
/// within seconds of its start; the rest covers a slow network.
pub const CONFIRM_WAIT: Duration = Duration::from_secs(5 * 60);
/// The copy of the program from before the swap, in the helper folder.
const OLD: &str = "bot.old";

/// Largest program file. The bot is a few tens of MB; this only stops a runaway read.
const MAX_FILE: u64 = 256 * 1024 * 1024;
/// minisign 2 signatures are about 11 KB.
const MAX_SIGNATURE: u64 = 64 * 1024;

/// File name of the plain bot program in a release, for `os` and `arch`
/// (`std::env::consts::OS` and `ARCH`). `None`: no such file is built.
/// One definition with the release workflow, in `devicemesh_release` (ADR 0029).
pub fn asset_name(version: Version, os: &str, arch: &str) -> Option<String> {
    devicemesh_release::asset_name(version, devicemesh_release::Kind::bot(os)?, arch)
}

/// Check a downloaded program file: the release key signed it, the signature names the file for
/// this OS and CPU at `offered`, and `offered` is newer than `running`. Returns the file name.
pub fn check(
    key: &str,
    file: &[u8],
    signature: &str,
    offered: Version,
    os: &str,
    arch: &str,
    running: Version,
) -> Result<String, String> {
    let name =
        asset_name(offered, os, arch).ok_or("no bot program is built for this OS and CPU")?;
    accept_named(key, file, signature, &name, offered, running).map_err(|e| e.to_string())?;
    Ok(name)
}

/// Whether to start an automatic update: switched on, a newer release, and not one that this run
/// already tried or the helper already rolled back.
pub fn auto_target(
    enabled: bool,
    latest: Option<Version>,
    running: Version,
    tried: Option<Version>,
    failed: Option<Version>,
) -> Option<Version> {
    let v = latest.filter(|v| *v > running)?;
    (enabled && tried != Some(v) && failed != Some(v)).then_some(v)
}

/// The folder where the bot leaves an update for the helper.
pub fn inbox(data_dir: &Path) -> PathBuf {
    data_dir.join("update")
}

/// The data folder of the installed service (scripts/install/<os>/install-bot.*).
pub fn service_data_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        return Some(program_data().join("DeviceMesh").join("bot"));
    }
    if cfg!(target_os = "macos") {
        return Some("/Library/Application Support/DeviceMesh/bot".into());
    }
    cfg!(target_os = "linux").then(|| "/var/lib/devicemesh-bot".into())
}

/// The helper folder that install-bot makes: root's or SYSTEM's, readable by the bot.
pub fn work_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        return Some(program_data().join("DeviceMesh").join("bot-update"));
    }
    if cfg!(target_os = "macos") {
        return Some("/Library/Application Support/DeviceMesh/bot-update".into());
    }
    cfg!(target_os = "linux").then(|| "/var/lib/devicemesh-bot-update".into())
}

fn program_data() -> PathBuf {
    std::env::var_os("ProgramData").map_or_else(|| r"C:\ProgramData".into(), PathBuf::from)
}

/// Why this bot cannot update itself, or `Ok`. A bot in a console, a build without the release key
/// and an install from before the helper existed cannot.
pub fn available(data_dir: &Path) -> Result<(), String> {
    RELEASE_KEY.ok_or("this build has no release key (docs/minisign.pub)")?;
    let service = service_data_dir().ok_or("no bot service on this OS")?;
    let same = match (data_dir.canonicalize(), service.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    if !same {
        return Err(format!(
            "only the installed service updates itself; this bot runs from {}",
            data_dir.display()
        ));
    }
    if !work_dir().is_some_and(|w| w.is_dir()) {
        return Err("the update helper is not installed: run install-bot once more".into());
    }
    Ok(())
}

/// Bot side: download, check, leave the files for the helper and start it. The helper then
/// restarts this bot.
pub async fn offer(data_dir: &Path, version: Version) -> Result<(), String> {
    available(data_dir)?;
    let key = RELEASE_KEY.ok_or("this build has no release key (docs/minisign.pub)")?;
    let running = Version::parse(BOT_VERSION).ok_or("running version is not X.Y.Z")?;
    // `check` refuses this too; asking first saves a download.
    if version <= running {
        return Err(format!("version {version} is not newer than {running}"));
    }
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    let name =
        asset_name(version, os, arch).ok_or("no bot program is built for this OS and CPU")?;
    let client = client()?;
    let base = format!("{RELEASES}/v{version}");
    let (bytes, signature_name, signature) = download(&client, &base, &name, |file, sig| {
        check(key, file, sig, version, os, arch, running).map(|_| ())
    })
    .await?;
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
        .map_err(|e| e.to_string())?
}

/// Download `name` and its signature from `base` and run `check` on them. The release workflow
/// writes one of two signature names, depending on the key type; a missing one is tried next.
/// Nothing is written here: a file that fails the check is dropped.
pub async fn download(
    client: &reqwest::Client,
    base: &str,
    name: &str,
    check: impl Fn(&[u8], &str) -> Result<(), String>,
) -> Result<(Vec<u8>, String, String), String> {
    let bytes = fetch(client, &format!("{base}/{name}"), MAX_FILE)
        .await?
        .ok_or_else(|| format!("the release has no {name}"))?;
    for signature_name in signature_names(name) {
        let Some(signature) =
            fetch(client, &format!("{base}/{signature_name}"), MAX_SIGNATURE).await?
        else {
            continue;
        };
        let signature = String::from_utf8(signature).map_err(|_| "signature is not text")?;
        check(&bytes, &signature)?;
        return Ok((bytes, signature_name, signature));
    }
    Err(format!("the release has no signature for {name}"))
}

/// HTTPS only, also after a redirect (GitHub sends release files from another host).
pub fn client() -> Result<reqwest::Client, String> {
    crate::install_crypto();
    reqwest::Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(15 * 60))
        .user_agent(concat!("devicemesh-bot/", env!("CARGO_PKG_VERSION")))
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
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|e| fail(&with_cause(&e)))?;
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
    while let Some(chunk) = response.chunk().await.map_err(|e| fail(&with_cause(&e)))? {
        if (bytes.len() + chunk.len()) as u64 > max {
            return Err(fail(&"too large"));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(Some(bytes))
}

/// The error and each cause under it. reqwest says only "error sending request" at the top; the
/// cause (DNS, TLS, timeout, refused) is what the owner needs to fix it.
pub(crate) fn with_cause(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut cause = e.source();
    while let Some(c) = cause {
        let part = c.to_string();
        // A cause never names the Telegram URL today; this keeps a bot token out of the log if
        // a library starts doing so.
        if !text.contains(&part) && !part.contains("api.telegram.org") {
            text.push_str(": ");
            text.push_str(&part);
        }
        cause = c.source();
    }
    text
}

/// Leave a checked release in the update folder. The request goes last, so it never names a file
/// that is still being written. Older files go first, `confirmed` with them.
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

/// Ask the OS to start the helper. Fixed programs and arguments; install-bot allows the bot
/// account exactly this.
fn start_helper() -> Result<(), String> {
    let (program, args) = helper_command()?;
    run_checked(&program, args)
}

/// polkit allows the bot user to start this one unit. `--no-block`: the helper restarts this bot.
#[cfg(target_os = "linux")]
fn helper_command() -> Result<(String, &'static [&'static str]), String> {
    Ok((
        "/usr/bin/systemctl".into(),
        &["start", "--no-block", "devicemesh-bot-update.service"],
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
            "system/devicemesh.bot.update",
        ],
    ))
}

/// The helper service's security descriptor lets the bot's service SID start it.
#[cfg(windows)]
fn helper_command() -> Result<(String, &'static [&'static str]), String> {
    Ok((sc_exe(), &["start", WINDOWS_SERVICE]))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn helper_command() -> Result<(String, &'static [&'static str]), String> {
    Err("no update helper on this OS".into())
}

#[cfg(windows)]
fn sc_exe() -> String {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    format!(r"{root}\System32\sc.exe")
}

fn run_checked(program: &str, args: &[&str]) -> Result<(), String> {
    let out = std::process::Command::new(program)
        .args(args)
        .output()
        .map_err(|e| format!("{program}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{program} {}: {}: {}",
            args.join(" "),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// Bot side: note that this bot version polled Telegram, so the helper keeps it. The staged
/// program and signature go: a helper that waits for this has copied them already.
pub fn confirm(data_dir: &Path) {
    let dir = inbox(data_dir);
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with("devicemesh-bot-")
            {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    let tmp = dir.join("confirmed.tmp");
    let done = std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::write(&tmp, format!("{BOT_VERSION}\n")))
        .and_then(|()| std::fs::rename(&tmp, dir.join(CONFIRMED)));
    if let Err(e) = done {
        devicemesh_store::log_line!("self-update confirmation not written: {e}");
    }
}

/// The outcome of one helper run, as it reads in `WORK/result`.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Installed(Version),
    /// The version, when the helper read the request, and why.
    Failed(Option<Version>, String),
}

/// A failed helper run: the version it worked on, when it got that far, and why.
#[derive(Debug, PartialEq, Eq)]
pub struct Failed(pub Option<Version>, pub String);

/// One result line: `installed X.Y.Z MS` or `failed X.Y.Z|- MS REASON`.
pub fn result_line(outcome: &Result<Version, Failed>, now_ms: u64) -> String {
    match outcome {
        Ok(v) => format!("installed {v} {now_ms}\n"),
        Err(Failed(v, e)) => {
            let v = v.map_or_else(|| "-".into(), |v| v.to_string());
            // One line: a reason from a command's stderr may hold line breaks.
            let e = e.replace(['\r', '\n'], " ");
            format!("failed {v} {now_ms} {e}\n")
        }
    }
}

pub fn parse_result(line: &str) -> Option<Outcome> {
    let mut parts = line.trim().splitn(4, ' ');
    match (parts.next()?, parts.next()?, parts.next()?, parts.next()) {
        ("installed", v, ms, None) => {
            ms.parse::<u64>().ok()?;
            Some(Outcome::Installed(Version::parse(v)?))
        }
        ("failed", v, ms, reason) => {
            ms.parse::<u64>().ok()?;
            let v = if v == "-" {
                None
            } else {
                Some(Version::parse(v)?)
            };
            Some(Outcome::Failed(v, reason.unwrap_or("").to_owned()))
        }
        _ => None,
    }
}

/// The owner's note for an outcome.
pub fn note(outcome: &Outcome, l: crate::i18n::Lang) -> String {
    match outcome {
        Outcome::Installed(v) => t!(
            l,
            "Bot updated to {v}.",
            "Bot {v} versiyasına yeniləndi.",
            "Бот обновлён до {v}.",
        ),
        Outcome::Failed(Some(v), why) => t!(
            l,
            "Bot update to {v} failed: {why}",
            "Botun {v} versiyasına yenilənməsi alınmadı: {why}",
            "Обновление бота до {v} не удалось: {why}",
        ),
        Outcome::Failed(None, why) => t!(
            l,
            "Bot update failed: {why}",
            "Botun yenilənməsi alınmadı: {why}",
            "Обновление бота не удалось: {why}",
        ),
    }
}

/// The helper's last result line, if any.
pub fn read_result(work: &Path) -> Option<String> {
    let bytes = read_limited(&work.join(RESULT), 4096).ok()?;
    Some(String::from_utf8_lossy(&bytes).trim().to_owned())
}

/// A result the owner has not heard yet: its outcome, once. Marks it as told.
pub fn take_new_result(data_dir: &Path, work: &Path) -> Option<Outcome> {
    let line = read_result(work)?;
    let told = std::fs::read_to_string(data_dir.join(REPORTED)).unwrap_or_default();
    if line.is_empty() || told.trim() == line {
        return None;
    }
    if let Err(e) = devicemesh_store::write_atomic(&data_dir.join(REPORTED), line.as_bytes()) {
        devicemesh_store::log_line!("self-update result not marked as told: {e}");
        return None;
    }
    parse_result(&line)
}

/// The version of a failed result, so the bot does not try it again by itself.
pub fn failed_version(work: &Path) -> Option<Version> {
    match parse_result(&read_result(work)?)? {
        Outcome::Failed(v, _) => v,
        Outcome::Installed(_) => None,
    }
}

// ---- Helper side: runs as root or SYSTEM. ----

/// Write the outcome where the bot can read it. The helper folder is root's, so a plain write
/// cannot be sent elsewhere by a link.
pub fn report(work: &Path, outcome: &Result<Version, Failed>, now_ms: u64) {
    let tmp = work.join("result.tmp");
    let done = std::fs::write(&tmp, result_line(outcome, now_ms))
        .and_then(|()| std::fs::rename(&tmp, work.join(RESULT)));
    if let Err(e) = done {
        devicemesh_store::log_line!("self-update result not written: {e}");
    }
}

/// Read the request, copy the program file and its signature into `work/files` and check them.
/// Returns the version and the copied file. Nothing is installed here.
pub fn prepare(
    inbox: &Path,
    work: &Path,
    os: &str,
    arch: &str,
    key: &str,
    running: Version,
) -> Result<(Version, PathBuf), Failed> {
    let none = |e: String| Failed(None, e);
    let request = read_limited(&inbox.join(REQUEST), 64).map_err(none)?;
    let text = String::from_utf8_lossy(&request);
    let version = Version::parse(text.trim())
        .ok_or_else(|| Failed(None, format!("bad version {:?}", text.trim())))?;
    let failed = |e: String| Failed(Some(version), e);
    let name = asset_name(version, os, arch)
        .ok_or_else(|| failed("no bot program is built for this OS and CPU".into()))?;

    let files = work.join("files");
    match std::fs::remove_dir_all(&files) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(failed(format!("{}: {e}", files.display()))),
    }
    std::fs::create_dir(&files).map_err(|e| failed(format!("{}: {e}", files.display())))?;

    let bytes = read_limited(&inbox.join(&name), MAX_FILE).map_err(failed)?;
    let signature = signature_names(&name)
        .iter()
        .find_map(|s| read_limited(&inbox.join(s), MAX_SIGNATURE).ok())
        .ok_or_else(|| failed(format!("no signature for {name}")))?;
    let signature =
        String::from_utf8(signature).map_err(|_| failed("signature is not text".into()))?;
    check(key, &bytes, &signature, version, os, arch, running).map_err(failed)?;

    // The swap reads this copy, which the bot cannot change.
    let copy = files.join(&name);
    std::fs::write(&copy, &bytes).map_err(|e| failed(format!("{}: {e}", copy.display())))?;
    Ok((version, copy))
}

/// A regular file of at most `max` bytes. A link, folder or pipe in the bot's folder is refused.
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
/// object itself must not be one (audit O8); the bot's service account cannot make links anyway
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

/// The helper folder must belong to root and be writable by no one else, or the bot could swap
/// the checked copy before it goes in place. On Windows install-bot sets its access list.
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

/// The installed bot program: fixed paths from install-bot. On Windows the helper runs from its
/// own copy next to it, because a running program cannot be replaced there.
fn program() -> Result<PathBuf, String> {
    if cfg!(windows) {
        let exe = std::env::current_exe().map_err(|e| format!("helper path: {e}"))?;
        let dir = exe.parent().ok_or("helper path has no folder")?;
        return Ok(dir.join("devicemesh-bot.exe"));
    }
    if cfg!(target_os = "macos") {
        // The folder that only root may change (security audit O2), or the path from before it,
        // for an install that has not run install-bot.sh since.
        let new = Path::new(MAC_BIN_DIR).join("devicemesh-bot");
        if new.is_file() {
            return Ok(new);
        }
    }
    Ok("/usr/local/bin/devicemesh-bot".into())
}

/// macOS: where install-bot.sh puts the program (security audit O2).
const MAC_BIN_DIR: &str = "/Library/Application Support/DeviceMesh/bin";

/// Copy the program into the helper folder before the swap.
pub fn keep_old(program: &Path, work: &Path) -> Result<PathBuf, String> {
    let old = work.join(OLD);
    std::fs::copy(program, &old).map_err(|e| format!("{}: {e}", program.display()))?;
    Ok(old)
}

/// Put `from` in place of `program`. The copy goes next to it first, so the swap is one rename;
/// a running program keeps its old file on Linux and macOS. Windows cannot replace a running
/// program, so it tries again for a minute while the bot service stops.
pub fn place(from: &Path, program: &Path) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("{}: {e}", program.display());
    let mut next = program.as_os_str().to_owned();
    next.push(".next");
    let next = PathBuf::from(next);
    std::fs::copy(from, &next).map_err(fail)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&next, std::fs::Permissions::from_mode(0o755)).map_err(fail)?;
    }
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

/// True once `confirmed` in the update folder names `version`, checked every `every` up to `wait`.
/// False means roll back.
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

/// A fixed program and its arguments.
type Cmd = (String, Vec<&'static str>);

/// Fixed OS commands around a swap of the bot program: stop before, start after.
fn bot_service_commands() -> (Vec<Cmd>, Vec<Cmd>) {
    #[cfg(windows)]
    {
        (
            vec![(sc_exe(), vec!["stop", WINDOWS_BOT_SERVICE])],
            vec![(sc_exe(), vec!["start", WINDOWS_BOT_SERVICE])],
        )
    }
    #[cfg(target_os = "macos")]
    {
        (
            Vec::new(),
            vec![(
                "/bin/launchctl".into(),
                vec!["kickstart", "-k", "system/devicemesh.bot"],
            )],
        )
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let systemctl = "/usr/bin/systemctl".to_owned();
        (
            Vec::new(),
            vec![
                // A service that failed too often refuses a restart until this.
                (
                    systemctl.clone(),
                    vec!["reset-failed", "devicemesh-bot.service"],
                ),
                (systemctl, vec!["restart", "devicemesh-bot.service"]),
            ],
        )
    }
}

/// Stop the bot service if the OS needs that, put `from` in place and start the service.
fn swap(from: &Path, program: &Path) -> Result<(), String> {
    let (before, after) = bot_service_commands();
    for (cmd, args) in &before {
        // A stopped service is fine here.
        let _ = run_checked(cmd, args);
    }
    let placed = place(from, program);
    let mut started = Ok(());
    for (cmd, args) in &after {
        let r = start_with_retry(cmd, args);
        if args.first() != Some(&"reset-failed") && started.is_ok() {
            started = r;
        }
    }
    placed.and(started)
}

/// The SCM refuses a start while the service still stops; try again for half a minute.
fn start_with_retry(cmd: &str, args: &[&str]) -> Result<(), String> {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        match run_checked(cmd, args) {
            Err(e) if cfg!(windows) && Instant::now() < end => {
                devicemesh_store::log_line!("{e}; trying again");
                std::thread::sleep(Duration::from_secs(2));
            }
            r => return r,
        }
    }
}

/// On Windows the helper runs from its own copy. After a kept update, that copy becomes the new
/// program too, so a later helper checks with the newest code and refuses a downgrade below the
/// running version. A running copy can be renamed, not overwritten.
#[cfg(windows)]
fn refresh_own_copy(program: &Path) {
    let Ok(own) = std::env::current_exe() else {
        return;
    };
    let mut aside = own.as_os_str().to_owned();
    aside.push(".old");
    let aside = PathBuf::from(aside);
    let _ = std::fs::remove_file(&aside);
    if let Err(e) = std::fs::rename(&own, &aside) {
        devicemesh_store::log_line!("helper copy not refreshed: {e}");
        return;
    }
    if let Err(e) = std::fs::copy(program, &own) {
        devicemesh_store::log_line!("helper copy not refreshed: {e}");
        let _ = std::fs::rename(&aside, &own);
    }
}

#[cfg(not(windows))]
fn refresh_own_copy(_program: &Path) {}

/// The whole helper run. Returns the installed version.
pub fn run(data_dir: &Path, work: &Path) -> Result<Version, Failed> {
    let none = |e: &str| Failed(None, e.to_owned());
    let key =
        RELEASE_KEY.ok_or_else(|| none("this build has no release key (docs/minisign.pub)"))?;
    let running =
        Version::parse(BOT_VERSION).ok_or_else(|| none("running version is not X.Y.Z"))?;
    check_work_dir(work).map_err(|e| Failed(None, e))?;
    if cfg!(windows)
        && let Ok(own) = std::env::current_exe()
    {
        let mut aside = own.into_os_string();
        aside.push(".old");
        let _ = std::fs::remove_file(aside);
    }
    let inbox = inbox(data_dir);
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    let (version, file) = prepare(&inbox, work, os, arch, key, running)?;
    let failed = |e: String| Failed(Some(version), e);
    // The request stays: this process runs as root or SYSTEM and never writes or deletes in the
    // bot's folder, where the bot account could point a link or a junction at a system file
    // (security audit S5). The bot starts the helper only right after it staged a new request.
    let program = program().map_err(failed)?;
    let old = keep_old(&program, work).map_err(failed)?;
    if let Err(e) = swap(&file, &program) {
        devicemesh_store::log_line!("{version} not started: {e}; rolling back.");
        return Err(failed(roll_back(&old, &program, version, running, &e)));
    }
    if wait_confirmed(&inbox, version, CONFIRM_WAIT, Duration::from_secs(5)) {
        let _ = std::fs::remove_file(&old);
        refresh_own_copy(&program);
        return Ok(version);
    }
    devicemesh_store::log_line!("{version} did not poll Telegram in time: rolling back.");
    let why = format!(
        "{version} did not answer within {} minutes",
        CONFIRM_WAIT.as_secs() / 60
    );
    Err(failed(roll_back(&old, &program, version, running, &why)))
}

/// Put the kept program back and start it. Returns the reason for the owner.
fn roll_back(old: &Path, program: &Path, version: Version, running: Version, why: &str) -> String {
    match swap(old, program) {
        Ok(()) => format!("{why}; {running} is back"),
        Err(e) => {
            format!("{why}, and the rollback to {running} failed: {e}. {version} may be in place")
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_error_shows_its_causes() {
        let inner = std::io::Error::new(std::io::ErrorKind::TimedOut, "connection timed out");
        let outer = std::io::Error::other(Wrap(inner));
        assert_eq!(with_cause(&outer), "wrapped: connection timed out");
    }

    #[derive(Debug)]
    struct Wrap(std::io::Error);
    impl std::fmt::Display for Wrap {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("wrapped")
        }
    }
    impl std::error::Error for Wrap {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            Some(&self.0)
        }
    }

    use super::*;

    #[test]
    fn result_lines_read_back() {
        let v = Version::parse("0.3.0");
        let ok = result_line(
            &Ok(Version {
                major: 0,
                minor: 3,
                patch: 0,
            }),
            7,
        );
        assert_eq!(ok, "installed 0.3.0 7\n");
        assert_eq!(parse_result(&ok), v.map(Outcome::Installed));
        let bad = result_line(&Err(Failed(v, "a\nb".into())), 8);
        assert_eq!(bad, "failed 0.3.0 8 a b\n");
        assert_eq!(parse_result(&bad), Some(Outcome::Failed(v, "a b".into())));
        let early = result_line(&Err(Failed(None, "no request".into())), 9);
        assert_eq!(
            parse_result(&early),
            Some(Outcome::Failed(None, "no request".into()))
        );
        for junk in [
            "",
            "installed",
            "installed 0.3 1",
            "installed 0.3.0 x",
            "done 0.3.0 1",
        ] {
            assert_eq!(parse_result(junk), None, "{junk:?}");
        }
    }
}
