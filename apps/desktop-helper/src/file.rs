//! A file from the owner (`file_put`), saved in this user's Downloads folder, or in the folder of
//! the fixed set that the agent names.
//!
//! The agent opens a file stream (`ToHelper::Receive`), sends `Consent` and `File`; with `Ask` the
//! helper asks the person first. It writes a hidden `.devicemesh-*.part` file, answers `Ready`,
//! takes the data bodies and, on `FileEnd { ok: true }`, gives the file its name without
//! replacing any other file (`name (1).ext`, …) and answers `Saved`. Anything else deletes the
//! hidden file.
//!
//! The same stream also lists a folder (`List` → `Listing`, or `Page` for one page of a folder)
//! and sends one of its files back (`Get` → `Sending` and data bodies), for `file_list`,
//! `file_list_in`, `file_get` and `file_get_in`. The folder is one of a fixed set
//! ([`devicemesh_protocol::Folder`]): Downloads, Desktop, Documents, Pictures; [`Places`] finds
//! each for this user. With `Ask` the person is asked first; with `Allow` a note tells them that
//! the owner took a copy.

use crate::consent::{ASK_WAIT, Answer, Ui};
use devicemesh_framing::{Bodies, Limit, write_body};
use devicemesh_protocol::{
    Consent, FILE_CHUNK, FileEntry, FileName, Folder, FolderPage, FromHelper, MAX_GET_BYTES,
    MAX_LISTING, ToHelper, decode_file_data, encode_file_data,
};
use std::io::Write;
use std::path::{Path, PathBuf};
use tokio::io::{AsyncRead, AsyncWrite};

/// The prefix of the hidden file that a transfer writes.
const PART_PREFIX: &str = ".devicemesh-";
const PART_SUFFIX: &str = ".part";
/// Names tried with a number: `name (1).ext` to `name (99).ext`.
const MAX_NUMBER: u32 = 99;

/// A listing reads at most this many entries of a folder, so a huge folder cannot hold up the
/// helper or fill its memory.
pub const MAX_SCAN: usize = 50_000;

/// The user's Downloads folder ([`folder`]).
pub fn downloads() -> Option<PathBuf> {
    folder(Folder::Downloads)
}

/// One of the user's folders: on Windows the known folder of the user this process runs as (the
/// file helper runs as the user), also when the user moved it; on Linux the `XDG_*_DIR` line of
/// `user-dirs.dirs`, else `$HOME/Downloads` and so on; on macOS `$HOME/Downloads` and so on.
/// `None` without `HOME`.
pub fn folder(which: Folder) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        use devicemesh_winsession::{KnownFolder, known_folder};
        let known = match which {
            Folder::Downloads => KnownFolder::Downloads,
            Folder::Desktop => KnownFolder::Desktop,
            Folder::Documents => KnownFolder::Documents,
            Folder::Pictures => KnownFolder::Pictures,
        };
        known_folder(known).ok()
    }
    #[cfg(not(windows))]
    unix_folder(which)
}

/// The `user-dirs.dirs` key and the folder name under `$HOME` of each folder.
#[cfg_attr(windows, allow(dead_code))]
fn unix_names(which: Folder) -> (&'static str, &'static str) {
    match which {
        Folder::Downloads => ("XDG_DOWNLOAD_DIR", "Downloads"),
        Folder::Desktop => ("XDG_DESKTOP_DIR", "Desktop"),
        Folder::Documents => ("XDG_DOCUMENTS_DIR", "Documents"),
        Folder::Pictures => ("XDG_PICTURES_DIR", "Pictures"),
    }
}

#[cfg(not(windows))]
fn unix_folder(which: Folder) -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let (key, name) = unix_names(which);
    if cfg!(target_os = "linux") {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".config"));
        if let Ok(text) = std::fs::read_to_string(config.join("user-dirs.dirs"))
            && let Some(dir) = xdg_user_dir(&text, key, &home)
        {
            return Some(dir);
        }
    }
    Some(home.join(name))
}

/// The `XDG_DOWNLOAD_DIR` line of a `user-dirs.dirs` file ([`xdg_user_dir`]).
pub fn xdg_download_dir(text: &str, home: &Path) -> Option<PathBuf> {
    xdg_user_dir(text, "XDG_DOWNLOAD_DIR", home)
}

/// The `key` line of a `user-dirs.dirs` file: `"$HOME/…"` or an absolute path, without `..`.
/// The home folder itself means the folder is turned off: `None`.
pub fn xdg_user_dir(text: &str, key: &str, home: &Path) -> Option<PathBuf> {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| l.strip_prefix(key).is_some_and(|r| r.starts_with('=')))?;
    let value = line.strip_prefix(key)?.strip_prefix('=')?.trim();
    let value = value.strip_prefix('"')?.strip_suffix('"')?;
    let path = if let Some(rest) = value.strip_prefix("$HOME") {
        let rest = rest.trim_start_matches('/');
        if rest.is_empty() {
            return None;
        }
        home.join(rest)
    } else if value.starts_with('/') {
        PathBuf::from(value)
    } else {
        return None;
    };
    if path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
        || path == home
    {
        return None;
    }
    Some(path)
}

/// The user's folders for one file stream. Only these four: the agent names one by
/// [`Folder`], never by a path.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Places {
    dirs: [Option<PathBuf>; 4],
}

impl Places {
    /// The folders of the user this process runs as.
    pub fn user() -> Self {
        Self {
            dirs: Folder::ALL.map(folder),
        }
    }

    /// Only a Downloads folder (`None`: not even that).
    pub fn downloads_only(dir: Option<PathBuf>) -> Self {
        Self::default().with(Folder::Downloads, dir)
    }

    /// The same with `which` at `dir`.
    pub fn with(mut self, which: Folder, dir: Option<PathBuf>) -> Self {
        self.dirs[Self::index(which)] = dir;
        self
    }

    pub fn get(&self, which: Folder) -> Option<&Path> {
        self.dirs[Self::index(which)].as_deref()
    }

    fn index(which: Folder) -> usize {
        Folder::ALL
            .iter()
            .position(|f| *f == which)
            .unwrap_or_default()
    }
}

/// Why a folder of this user cannot be used.
fn no_folder(which: Folder) -> String {
    if which.is_downloads() {
        "this user has no home folder".into()
    } else {
        format!("this user has no {} folder", which.title())
    }
}

/// `name`, or `stem (n).ext` for `n` > 0. The extension is the text after the last dot.
pub fn numbered(name: &str, n: u32) -> String {
    if n == 0 {
        return name.to_owned();
    }
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem} ({n}).{ext}"),
        _ => format!("{name} ({n})"),
    }
}

/// Delete hidden transfer files older than an hour: a helper that stopped mid-way left them.
pub fn clean(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age.as_secs() > 3600);
        if name.starts_with(PART_PREFIX) && name.ends_with(PART_SUFFIX) && old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// The hidden file of one transfer; dropped without [`Part::keep`], it is deleted.
struct Part {
    path: PathBuf,
    file: Option<std::fs::File>,
}

impl Part {
    fn create(dir: &Path) -> std::io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let id: [u8; 8] = devicemesh_protocol::random_bytes()
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        let hex: String = id.iter().map(|b| format!("{b:02x}")).collect();
        let path = dir.join(format!("{PART_PREFIX}{hex}{PART_SUFFIX}"));
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        Ok(Self {
            path,
            file: Some(file),
        })
    }

    fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        match self.file.as_mut() {
            Some(f) => f.write_all(bytes),
            None => Err(std::io::Error::other("closed")),
        }
    }

    /// Give the file `name` in `dir`, or a numbered name, never replacing a file. Ok: the name.
    fn keep(mut self, dir: &Path, name: &str) -> std::io::Result<String> {
        if let Some(f) = self.file.take() {
            f.sync_all()?;
        }
        for n in 0..=MAX_NUMBER {
            let candidate = numbered(name, n);
            let target = dir.join(&candidate);
            match std::fs::hard_link(&self.path, &target) {
                Ok(()) => return Ok(candidate),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                // A file system without hard links (FAT): copy into a new file.
                Err(_) => match std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&target)
                {
                    Ok(mut out) => {
                        let copied = std::fs::File::open(&self.path)
                            .and_then(|mut src| std::io::copy(&mut src, &mut out))
                            .and_then(|_| out.sync_all());
                        if let Err(e) = copied {
                            let _ = std::fs::remove_file(&target);
                            return Err(e);
                        }
                        return Ok(candidate);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(e),
                },
            }
        }
        Err(std::io::Error::other(format!(
            "{name} and {MAX_NUMBER} numbered names are taken"
        )))
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        self.file = None;
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The question for the person at the screen.
pub fn question(name: &FileName, size: u64, folder: Folder) -> String {
    let shown = size_text(size);
    let place = folder.title();
    format!("The owner wants to send you a file: {name} ({shown}). It goes to your {place} folder.")
}

fn size_text(size: u64) -> String {
    if size >= 1024 * 1024 {
        format!("{:.1} MiB", size as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KiB", size.div_ceil(1024))
    }
}

/// The note after a file arrived without a question.
pub fn notice(saved: &str, folder: Folder) -> String {
    let place = folder.title();
    format!("The owner sent you a file: {saved}. It is in your {place} folder.")
}

/// Serve one file stream, after `FromHelper::Stream`. Errors are what the agent was told.
pub async fn receive<S: AsyncRead + AsyncWrite + Unpin>(
    io: S,
    places: Places,
    ui: &Ui,
) -> Result<String, String> {
    let (r, mut w) = tokio::io::split(io);
    let mut bodies = Bodies::new(r, Limit::PIPE);
    let outcome = serve(&mut bodies, &mut w, places, ui).await;
    if let Err(reason) = &outcome {
        let msg = FromHelper::NotSaved {
            reason: reason.clone(),
        };
        if let Ok(body) = msg.encode() {
            let _ = write_body(&mut w, &body, Limit::PIPE).await;
        }
    }
    outcome
}

async fn next<R: AsyncRead + Unpin>(bodies: &mut Bodies<R>) -> Result<Vec<u8>, String> {
    bodies
        .next()
        .await
        .map_err(|e| format!("file stream: {e}"))?
        .ok_or_else(|| "the agent closed the file stream".to_owned())
}

async fn serve<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    bodies: &mut Bodies<R>,
    w: &mut W,
    places: Places,
    ui: &Ui,
) -> Result<String, String> {
    let consent = match ToHelper::decode(&next(bodies).await?) {
        Ok(ToHelper::Consent(c)) => c,
        other => return Err(format!("expected the consent setting, got {other:?}")),
    };
    let (name, size, folder) = match ToHelper::decode(&next(bodies).await?) {
        Ok(ToHelper::File { name, size, folder }) => (name, size, folder),
        Ok(ToHelper::List { at }) => return list(w, &places, ui, consent, at).await,
        Ok(ToHelper::Get { name, folder }) => {
            return get(w, &places, ui, consent, folder, name).await;
        }
        other => return Err(format!("expected a file, got {other:?}")),
    };
    if consent == Consent::Ask {
        ask(ui, question(&name, size, folder)).await?;
    }
    // Only a folder of the fixed set: [`Places`] holds no other path, and none for a folder
    // that this helper may not use.
    let dir = places
        .get(folder)
        .ok_or_else(|| no_folder(folder))?
        .to_path_buf();
    // A fresh account may have no such folder yet: make it, but never its parents.
    if !dir.exists() {
        std::fs::create_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let mut part = Part::create(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let ready = FromHelper::Ready.encode().map_err(|e| e.to_string())?;
    write_body(w, &ready, Limit::PIPE)
        .await
        .map_err(|e| format!("file stream: {e}"))?;
    let mut got: u64 = 0;
    loop {
        let body = next(bodies).await?;
        if let Ok(bytes) = decode_file_data(&body) {
            got += bytes.len() as u64;
            if got > size {
                return Err("more bytes than the file's size".into());
            }
            part.write(bytes)
                .map_err(|e| format!("{}: {e}", dir.display()))?;
            continue;
        }
        return match ToHelper::decode(&body) {
            Ok(ToHelper::FileEnd { ok: true }) if got == size => {
                let saved = part
                    .keep(&dir, name.as_str())
                    .map_err(|e| format!("{}: {e}", dir.display()))?;
                // Without a question first, the person at the screen still learns of the file.
                // The file is kept now, so the note comes before the answer to the agent.
                if consent == Consent::Allow {
                    ui.dialog.notify(notice(&saved, folder));
                }
                let msg = FromHelper::Saved {
                    name: saved.clone(),
                };
                let body = msg.encode().map_err(|e| e.to_string())?;
                write_body(w, &body, Limit::PIPE)
                    .await
                    .map_err(|e| format!("file stream: {e}"))?;
                Ok(saved)
            }
            Ok(ToHelper::FileEnd { ok: true }) => Err(format!("got {got} of {size} bytes")),
            Ok(ToHelper::FileEnd { ok: false }) => Err("the agent dropped the file".into()),
            other => Err(format!("unexpected {other:?} on the file stream")),
        };
    }
}

/// Ask the person at the screen; Ok only for Allow.
async fn ask(ui: &Ui, text: String) -> Result<(), String> {
    match tokio::time::timeout(ASK_WAIT, ui.dialog.ask_text(text)).await {
        Ok(Ok(Answer::Allow)) => Ok(()),
        Ok(Ok(Answer::Deny)) | Err(_) => Err("the person at the device said no".into()),
        Ok(Err(e)) => Err(format!("the question could not be shown: {e}")),
    }
}

async fn reply<W: AsyncWrite + Unpin>(w: &mut W, msg: &FromHelper) -> Result<(), String> {
    let body = msg.encode().map_err(|e| e.to_string())?;
    write_body(w, &body, Limit::PIPE)
        .await
        .map_err(|e| format!("file stream: {e}"))
}

/// The newest plain files of `dir` whose names a `Get` can carry: no links, folders or hidden
/// transfer files. At most [`MAX_LISTING`].
pub fn listing(dir: &Path) -> std::io::Result<Vec<FileEntry>> {
    Ok(listing_page(dir, 0)?.0)
}

/// Page `page` (from 0) of the plain files of `dir`, newest first, [`MAX_LISTING`] a page, and
/// how many such files the folder has. Only the first [`MAX_SCAN`] entries are read.
pub fn listing_page(dir: &Path, page: u16) -> std::io::Result<(Vec<FileEntry>, u32)> {
    let mut files = Vec::new();
    for e in std::fs::read_dir(dir)?.take(MAX_SCAN).flatten() {
        let Ok(meta) = std::fs::symlink_metadata(e.path()) else {
            continue;
        };
        let name = e.file_name().to_string_lossy().into_owned();
        if !meta.is_file() || name.starts_with(PART_PREFIX) || FileName::new(&name).is_err() {
            continue;
        }
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        files.push(FileEntry {
            name,
            size: meta.len(),
            modified,
        });
    }
    files.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.name.cmp(&b.name))
    });
    let total = u32::try_from(files.len()).unwrap_or(u32::MAX);
    let start = usize::from(page) * MAX_LISTING;
    let files = files.into_iter().skip(start).take(MAX_LISTING).collect();
    Ok((files, total))
}

async fn list<W: AsyncWrite + Unpin>(
    w: &mut W,
    places: &Places,
    ui: &Ui,
    consent: Consent,
    at: Option<FolderPage>,
) -> Result<String, String> {
    let which = at.map(|a| a.folder).unwrap_or_default();
    if consent == Consent::Ask {
        ask(
            ui,
            format!(
                "The owner wants to see the names of the files in your {} folder.",
                which.title()
            ),
        )
        .await?;
    }
    let dir = places.get(which).ok_or_else(|| no_folder(which))?;
    let page = at.map(|a| a.page).unwrap_or_default();
    let (files, total) = if dir.exists() {
        listing_page(dir, page).map_err(|e| format!("{}: {e}", dir.display()))?
    } else {
        (Vec::new(), 0)
    };
    let n = files.len();
    let msg = match at {
        // The older form: only the newest files, as an older agent expects.
        None => FromHelper::Listing(files),
        Some(_) => FromHelper::Page { total, files },
    };
    reply(w, &msg).await?;
    Ok(format!("listed {n} files"))
}

/// Open `name` in `dir` for reading: a plain file, never through a link.
fn open_plain(dir: &Path, which: Folder, name: FileName) -> Result<(std::fs::File, u64), String> {
    let path = dir.join(name.as_str());
    let shown = name.as_str();
    let folder = which.title();
    let meta =
        std::fs::symlink_metadata(&path).map_err(|_| format!("{shown} is not in {folder}"))?;
    if !meta.is_file() {
        return Err(format!("{shown} is not a plain file"));
    }
    // The helper runs as the user: a link would reach only what the user may read anyway.
    let file = std::fs::File::open(&path).map_err(|e| format!("{shown}: {e}"))?;
    // The file opened is the one checked: still plain, and its size now.
    let meta = file.metadata().map_err(|e| format!("{shown}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{shown} is not a plain file"));
    }
    Ok((file, meta.len()))
}

async fn get<W: AsyncWrite + Unpin>(
    w: &mut W,
    places: &Places,
    ui: &Ui,
    consent: Consent,
    which: Folder,
    name: FileName,
) -> Result<String, String> {
    let dir = places.get(which).ok_or_else(|| no_folder(which))?;
    let (mut file, size) = open_plain(dir, which, name)?;
    let folder = which.title();
    let shown = name.as_str();
    if size > MAX_GET_BYTES {
        return Err(format!(
            "{shown} is {} MB; DeviceMesh sends files up to 500 MB",
            size.div_ceil(1024 * 1024)
        ));
    }
    if consent == Consent::Ask {
        ask(
            ui,
            format!(
                "The owner wants a copy of {shown} ({}) from your {folder} folder.",
                size_text(size)
            ),
        )
        .await?;
    }
    reply(w, &FromHelper::Sending { size }).await?;
    let mut sent: u64 = 0;
    let mut buf = vec![0u8; FILE_CHUNK];
    while sent < size {
        let want = usize::try_from((size - sent).min(FILE_CHUNK as u64)).unwrap_or(FILE_CHUNK);
        let n = std::io::Read::read(&mut file, &mut buf[..want])
            .map_err(|e| format!("{shown}: {e}"))?;
        if n == 0 {
            return Err(format!("{shown} became shorter while it was sent"));
        }
        let body = encode_file_data(&buf[..n]).map_err(|e| e.to_string())?;
        write_body(w, &body, Limit::PIPE)
            .await
            .map_err(|e| format!("file stream: {e}"))?;
        sent += n as u64;
    }
    if consent == Consent::Allow {
        ui.dialog.notify(format!(
            "The owner took a copy of {shown} from your {folder} folder."
        ));
    }
    Ok(format!("sent {shown}"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::consent::testing::{Script, ui};
    use devicemesh_protocol::encode_file_data;

    fn dir() -> PathBuf {
        let id: [u8; 8] = devicemesh_protocol::random_bytes().unwrap();
        let hex: String = id.iter().map(|b| format!("{b:02x}")).collect();
        let d = std::env::temp_dir().join(format!("dm-file-{hex}"));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn names(d: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(d)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    /// Plays the agent: sends `consent`, `File`, the data (after `Ready`) and `end`.
    async fn agent(
        side: tokio::io::DuplexStream,
        consent: Consent,
        name: &str,
        size: u64,
        data: Vec<u8>,
        end: Option<bool>,
    ) -> Vec<FromHelper> {
        agent_to(side, consent, (name, Folder::Downloads), size, data, end).await
    }

    /// [`agent`] for a file that goes to `folder`.
    async fn agent_to(
        side: tokio::io::DuplexStream,
        consent: Consent,
        (name, folder): (&str, Folder),
        size: u64,
        data: Vec<u8>,
        end: Option<bool>,
    ) -> Vec<FromHelper> {
        let (r, mut w) = tokio::io::split(side);
        let mut bodies = Bodies::new(r, Limit::PIPE);
        let send = |b: Vec<u8>| b;
        write_body(
            &mut w,
            &send(ToHelper::Consent(consent).encode()),
            Limit::PIPE,
        )
        .await
        .unwrap();
        let file = ToHelper::File {
            name: FileName::new(name).unwrap(),
            size,
            folder,
        };
        write_body(&mut w, &file.encode(), Limit::PIPE)
            .await
            .unwrap();
        let mut got = Vec::new();
        let first = FromHelper::decode(&bodies.next().await.unwrap().unwrap()).unwrap();
        let ready = first == FromHelper::Ready;
        got.push(first);
        if !ready {
            return got;
        }
        for chunk in data.chunks(1000) {
            write_body(&mut w, &encode_file_data(chunk).unwrap(), Limit::PIPE)
                .await
                .unwrap();
        }
        match end {
            Some(ok) => write_body(&mut w, &ToHelper::FileEnd { ok }.encode(), Limit::PIPE)
                .await
                .unwrap(),
            None => return got,
        }
        while let Ok(Some(body)) = bodies.next().await {
            got.push(FromHelper::decode(&body).unwrap());
        }
        got
    }

    async fn run(
        consent: Consent,
        script: Script,
        d: &Path,
        name: &str,
        size: u64,
        data: Vec<u8>,
        end: Option<bool>,
    ) -> (
        Result<String, String>,
        Vec<FromHelper>,
        Vec<String>,
        Vec<String>,
    ) {
        let (ui, dialog, _) = ui(script);
        let (ours, theirs) = tokio::io::duplex(1 << 20);
        let name = name.to_owned();
        let a = tokio::spawn(async move { agent(theirs, consent, &name, size, data, end).await });
        let r = receive(ours, Places::downloads_only(Some(d.to_path_buf())), &ui).await;
        let got = a.await.unwrap();
        (r, got, dialog.texts(), dialog.notes())
    }

    #[tokio::test]
    async fn saves_the_file_and_numbers_a_taken_name() {
        let d = dir();
        let data: Vec<u8> = (0..5000u32).map(|i| i as u8).collect();
        let (r, got, texts, notes) = run(
            Consent::Allow,
            Script::Answer(Answer::Allow),
            &d,
            "a.txt",
            5000,
            data.clone(),
            Some(true),
        )
        .await;
        assert_eq!(r, Ok("a.txt".into()));
        assert_eq!(
            got.last(),
            Some(&FromHelper::Saved {
                name: "a.txt".into()
            })
        );
        assert!(texts.is_empty(), "allow asks nothing");
        assert_eq!(
            notes,
            vec![notice("a.txt", Folder::Downloads)],
            "allow says that the file came"
        );
        assert_eq!(std::fs::read(d.join("a.txt")).unwrap(), data);
        let (r, ..) = run(
            Consent::Allow,
            Script::Answer(Answer::Allow),
            &d,
            "a.txt",
            3,
            b"new".to_vec(),
            Some(true),
        )
        .await;
        assert_eq!(r, Ok("a (1).txt".into()));
        assert_eq!(
            std::fs::read(d.join("a.txt")).unwrap(),
            data,
            "never replaced"
        );
        assert_eq!(names(&d), vec!["a (1).txt", "a.txt"], "no hidden file left");
    }

    #[tokio::test]
    async fn a_file_goes_to_the_folder_the_agent_names_and_nowhere_else() {
        let (downloads, docs) = (dir(), dir());
        let places = Places::downloads_only(Some(downloads.clone()))
            .with(Folder::Documents, Some(docs.clone()));
        let (ui1, dialog, _) = ui(Script::Answer(Answer::Allow));
        let (ours, theirs) = tokio::io::duplex(1 << 20);
        let file = ("r.pdf", Folder::Documents);
        let a = tokio::spawn(async move {
            agent_to(theirs, Consent::Ask, file, 3, b"abc".to_vec(), Some(true)).await
        });
        let r = receive(ours, places.clone(), &ui1).await;
        a.await.unwrap();
        assert_eq!(r, Ok("r.pdf".into()));
        assert_eq!(std::fs::read(docs.join("r.pdf")).unwrap(), b"abc");
        assert!(names(&downloads).is_empty());
        assert_eq!(
            dialog.texts(),
            vec![
                "The owner wants to send you a file: r.pdf (1 KiB). It goes to your Documents folder."
                    .to_owned()
            ]
        );
        assert_eq!(
            notice("r.pdf", Folder::Documents),
            "The owner sent you a file: r.pdf. It is in your Documents folder."
        );
        // A folder that this user does not have: nothing is written.
        let (ui2, _, _) = ui(Script::Answer(Answer::Allow));
        let (ours, theirs) = tokio::io::duplex(1 << 20);
        let file = ("r.pdf", Folder::Pictures);
        let a = tokio::spawn(async move {
            agent_to(theirs, Consent::Allow, file, 3, b"abc".to_vec(), Some(true)).await
        });
        let r = receive(ours, places, &ui2).await;
        let got = a.await.unwrap();
        assert!(r.unwrap_err().contains("no Pictures folder"));
        assert!(matches!(got[0], FromHelper::NotSaved { .. }));
        assert_eq!(names(&docs), vec!["r.pdf"]);
    }

    #[tokio::test]
    async fn ask_shows_the_question_and_no_means_no_file() {
        let d = dir();
        let (r, got, texts, notes) = run(
            Consent::Ask,
            Script::Answer(Answer::Deny),
            &d,
            "b.pdf",
            3,
            b"abc".to_vec(),
            Some(true),
        )
        .await;
        assert!(r.unwrap_err().contains("said no"));
        assert!(notes.is_empty());
        assert!(matches!(got[0], FromHelper::NotSaved { .. }));
        assert_eq!(
            texts,
            vec![
                "The owner wants to send you a file: b.pdf (1 KiB). It goes to your Downloads folder."
                    .to_owned()
            ]
        );
        assert!(names(&d).is_empty());
        let (r, _, texts, notes2) = run(
            Consent::Ask,
            Script::Answer(Answer::Allow),
            &d,
            "b.pdf",
            3,
            b"abc".to_vec(),
            Some(true),
        )
        .await;
        assert_eq!(r, Ok("b.pdf".into()));
        assert_eq!(texts.len(), 1);
        assert!(notes2.is_empty(), "asked already: no second window");
    }

    #[tokio::test]
    async fn a_dropped_or_short_file_leaves_nothing() {
        let d = dir();
        let allow = Script::Answer(Answer::Allow);
        let (r, ..) = run(
            Consent::Allow,
            allow,
            &d,
            "c.bin",
            3,
            b"abc".to_vec(),
            Some(false),
        )
        .await;
        assert!(r.is_err());
        let (r, ..) = run(
            Consent::Allow,
            allow,
            &d,
            "c.bin",
            5,
            b"abc".to_vec(),
            Some(true),
        )
        .await;
        assert!(r.unwrap_err().contains("3 of 5"));
        let (r, ..) = run(
            Consent::Allow,
            allow,
            &d,
            "c.bin",
            2,
            b"abc".to_vec(),
            Some(true),
        )
        .await;
        assert!(r.unwrap_err().contains("more bytes"));
        // The agent goes away before FileEnd.
        let (r, ..) = run(Consent::Allow, allow, &d, "c.bin", 3, b"abc".to_vec(), None).await;
        assert!(r.unwrap_err().contains("closed"));
        assert!(names(&d).is_empty(), "{:?}", names(&d));
    }

    #[tokio::test]
    async fn a_folder_that_cannot_be_written_says_why_before_ready() {
        let d = dir();
        let blocker = d.join("not-a-folder");
        std::fs::write(&blocker, b"x").unwrap();
        let (r, got, _, _) = run(
            Consent::Allow,
            Script::Answer(Answer::Allow),
            &blocker,
            "d.txt",
            1,
            b"x".to_vec(),
            Some(true),
        )
        .await;
        assert!(r.is_err());
        assert!(matches!(got[0], FromHelper::NotSaved { .. }));
    }

    #[test]
    fn numbered_names() {
        assert_eq!(numbered("a.txt", 0), "a.txt");
        assert_eq!(numbered("a.txt", 2), "a (2).txt");
        assert_eq!(numbered("a.tar.gz", 1), "a.tar (1).gz");
        assert_eq!(numbered("README", 1), "README (1)");
    }

    #[test]
    fn user_dirs_are_read_with_care() {
        let home = Path::new("/home/ann");
        let get = |t: &str| xdg_download_dir(t, home);
        assert_eq!(
            get("XDG_DOWNLOAD_DIR=\"$HOME/Загрузки\"\n"),
            Some(home.join("Загрузки"))
        );
        assert_eq!(
            get("# x\nXDG_DOWNLOAD_DIR=\"/data/dl\""),
            Some(PathBuf::from("/data/dl"))
        );
        for bad in [
            "XDG_DOWNLOAD_DIR=\"$HOME/\"",
            "XDG_DOWNLOAD_DIR=\"$HOME\"",
            "XDG_DOWNLOAD_DIR=\"$HOME/../x\"",
            "XDG_DOWNLOAD_DIR=\"rel/x\"",
            "XDG_DOWNLOAD_DIR=$HOME/x",
            "XDG_DESKTOP_DIR=\"$HOME/Desktop\"",
            "XDG_DOWNLOAD_DIR=\"/home/ann\"",
        ] {
            assert_eq!(get(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_other_user_dirs_are_read_the_same_way() {
        let home = Path::new("/home/ann");
        let text = "XDG_DESKTOP_DIR=\"$HOME/Рабочий стол\"\nXDG_DOCUMENTS_DIR=\"/data/docs\"\n\
            XDG_PICTURES_DIR=\"$HOME\"\nXDG_DOWNLOAD_DIR=\"$HOME/dl\"\n";
        let get = |f| xdg_user_dir(text, unix_names(f).0, home);
        assert_eq!(get(Folder::Desktop), Some(home.join("Рабочий стол")));
        assert_eq!(get(Folder::Documents), Some(PathBuf::from("/data/docs")));
        // The home folder itself: turned off, so the folder falls back to $HOME/Pictures.
        assert_eq!(get(Folder::Pictures), None);
        assert_eq!(get(Folder::Downloads), Some(home.join("dl")));
        // A key is matched whole: XDG_DESKTOP_DIR is not XDG_DESKTOP_DIRS.
        assert_eq!(
            xdg_user_dir("XDG_DESKTOP_DIRS=\"/x\"", "XDG_DESKTOP_DIR", home),
            None
        );
        assert_eq!(unix_names(Folder::Documents).1, "Documents");
        assert_eq!(unix_names(Folder::Pictures).1, "Pictures");
        assert_eq!(unix_names(Folder::Desktop).1, "Desktop");
    }

    #[test]
    fn places_hold_only_the_four_folders() {
        let p = Places::downloads_only(Some(PathBuf::from("/d")))
            .with(Folder::Pictures, Some(PathBuf::from("/p")));
        assert_eq!(p.get(Folder::Downloads), Some(Path::new("/d")));
        assert_eq!(p.get(Folder::Pictures), Some(Path::new("/p")));
        assert_eq!(p.get(Folder::Desktop), None);
        assert_eq!(p.get(Folder::Documents), None);
        #[cfg(unix)]
        if std::env::var_os("HOME").is_some() {
            let user = Places::user();
            for f in Folder::ALL {
                assert!(user.get(f).is_some_and(Path::is_absolute), "{f:?}");
            }
        }
    }

    /// Files `name0` (oldest) to `name{n-1}` (newest), one second apart.
    fn aged_files(d: &Path, n: u32) {
        let start =
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        for i in 0..n {
            let p = d.join(format!("f{i:03}.txt"));
            std::fs::write(&p, b"x").unwrap();
            let f = std::fs::File::options().write(true).open(&p).unwrap();
            f.set_modified(start + std::time::Duration::from_secs(u64::from(i)))
                .unwrap();
        }
    }

    #[tokio::test]
    async fn pages_of_a_folder_hold_forty_files_newest_first() {
        let d = dir();
        aged_files(&d, 85);
        let (files, total) = listing_page(&d, 0).unwrap();
        assert_eq!((files.len(), total), (MAX_LISTING, 85));
        assert_eq!(files[0].name, "f084.txt");
        let (files, _) = listing_page(&d, 1).unwrap();
        assert_eq!(files[0].name, "f044.txt");
        let (files, _) = listing_page(&d, 2).unwrap();
        assert_eq!(files.len(), 5);
        assert_eq!(files[4].name, "f000.txt");
        assert!(listing_page(&d, 3).unwrap().0.is_empty());
        assert_eq!(listing(&d).unwrap().len(), MAX_LISTING);

        let places = Places::default().with(Folder::Documents, Some(d.clone()));
        let at = FolderPage::new(Folder::Documents, 2).unwrap();
        let msg = ToHelper::List { at: Some(at) };
        let (r, msgs, _, texts, _) =
            ask_places(Consent::Ask, Script::Answer(Answer::Allow), places, msg).await;
        assert_eq!(r, Ok("listed 5 files".into()));
        let FromHelper::Page { total, files } = &msgs[0] else {
            panic!("{msgs:?}");
        };
        assert_eq!((*total, files.len()), (85, 5));
        assert_eq!(
            texts,
            vec![
                "The owner wants to see the names of the files in your Documents folder."
                    .to_owned()
            ]
        );
    }

    #[tokio::test]
    async fn each_folder_is_its_own_and_a_missing_one_says_so() {
        let (downloads, pictures) = (dir(), dir());
        std::fs::write(downloads.join("d.txt"), b"down").unwrap();
        std::fs::write(pictures.join("p.jpg"), b"pic").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(downloads.join("d.txt"), pictures.join("link.jpg")).unwrap();
        let places = Places::downloads_only(Some(downloads.clone()))
            .with(Folder::Pictures, Some(pictures.clone()));
        let allow = || Script::Answer(Answer::Allow);
        let get = |folder, name: &str| ToHelper::Get {
            name: FileName::new(name).unwrap(),
            folder,
        };

        let (r, _, got, _, notes) = ask_places(
            Consent::Allow,
            allow(),
            places.clone(),
            get(Folder::Pictures, "p.jpg"),
        )
        .await;
        assert_eq!(r, Ok("sent p.jpg".into()));
        assert_eq!(got, b"pic");
        assert_eq!(
            notes,
            vec!["The owner took a copy of p.jpg from your Pictures folder.".to_owned()]
        );
        // A name of another folder is not found here: the folder is never left.
        let (r, _, got, _, _) = ask_places(
            Consent::Allow,
            allow(),
            places.clone(),
            get(Folder::Pictures, "d.txt"),
        )
        .await;
        assert_eq!(r, Err("d.txt is not in Pictures".into()));
        assert!(got.is_empty());
        let (r, _, got, _, _) = ask_places(
            Consent::Allow,
            allow(),
            places.clone(),
            get(Folder::Downloads, "p.jpg"),
        )
        .await;
        assert_eq!(r, Err("p.jpg is not in Downloads".into()));
        assert!(got.is_empty());
        #[cfg(unix)]
        {
            let (r, ..) = ask_places(
                Consent::Allow,
                allow(),
                places.clone(),
                get(Folder::Pictures, "link.jpg"),
            )
            .await;
            assert!(r.unwrap_err().contains("not a plain file"));
        }
        // No Desktop folder found for this user.
        let (r, msgs, ..) = ask_places(
            Consent::Allow,
            allow(),
            places.clone(),
            get(Folder::Desktop, "p.jpg"),
        )
        .await;
        assert_eq!(r, Err("this user has no Desktop folder".into()));
        assert!(matches!(msgs[0], FromHelper::NotSaved { .. }));
        let at = FolderPage::new(Folder::Desktop, 0).unwrap();
        let (r, ..) = ask_places(
            Consent::Allow,
            allow(),
            places.clone(),
            ToHelper::List { at: Some(at) },
        )
        .await;
        assert_eq!(r, Err("this user has no Desktop folder".into()));
        // Pictures lists its own files, without the link.
        let at = FolderPage::new(Folder::Pictures, 0).unwrap();
        let (r, msgs, ..) = ask_places(
            Consent::Allow,
            allow(),
            places,
            ToHelper::List { at: Some(at) },
        )
        .await;
        assert_eq!(r, Ok("listed 1 files".into()));
        let FromHelper::Page { total, files } = &msgs[0] else {
            panic!("{msgs:?}");
        };
        assert_eq!(*total, 1);
        assert_eq!((files[0].name.as_str(), files[0].size), ("p.jpg", 3));
    }

    #[test]
    fn clean_deletes_only_old_hidden_parts() {
        let d = dir();
        std::fs::write(d.join(".devicemesh-0011.part"), b"x").unwrap();
        std::fs::write(d.join("keep.part"), b"x").unwrap();
        clean(&d);
        // Both are new: nothing goes.
        assert_eq!(names(&d).len(), 2);
    }

    /// The agent's side of a list or get: send `Consent` and `msg`, read every body until the
    /// helper closes the stream. Data bodies are joined into the returned bytes.
    async fn ask_helper(
        consent: Consent,
        script: Script,
        d: &Path,
        msg: ToHelper,
    ) -> (
        Result<String, String>,
        Vec<FromHelper>,
        Vec<u8>,
        Vec<String>,
        Vec<String>,
    ) {
        let places = Places::downloads_only(Some(d.to_path_buf()));
        ask_places(consent, script, places, msg).await
    }

    async fn ask_places(
        consent: Consent,
        script: Script,
        places: Places,
        msg: ToHelper,
    ) -> (
        Result<String, String>,
        Vec<FromHelper>,
        Vec<u8>,
        Vec<String>,
        Vec<String>,
    ) {
        let (ui, dialog, _) = ui(script);
        let (ours, theirs) = tokio::io::duplex(1 << 20);
        let agent = tokio::spawn(async move {
            let (r, mut w) = tokio::io::split(theirs);
            for m in [ToHelper::Consent(consent), msg] {
                write_body(&mut w, &m.encode(), Limit::PIPE).await.unwrap();
            }
            let mut bodies = Bodies::new(r, Limit::PIPE);
            let (mut msgs, mut data) = (Vec::new(), Vec::new());
            while let Ok(Some(body)) = bodies.next().await {
                match decode_file_data(&body) {
                    Ok(bytes) => data.extend_from_slice(bytes),
                    Err(_) => msgs.push(FromHelper::decode(&body).unwrap()),
                }
            }
            (msgs, data)
        });
        let r = receive(ours, places, &ui).await;
        let (msgs, data) = agent.await.unwrap();
        (r, msgs, data, dialog.texts(), dialog.notes())
    }

    #[tokio::test]
    async fn the_listing_has_plain_files_only_and_a_get_sends_one() {
        let d = dir();
        std::fs::write(d.join("old.txt"), b"old").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let data: Vec<u8> = (0..150_000u32).map(|i| (i % 7) as u8).collect();
        std::fs::write(d.join("new.bin"), &data).unwrap();
        std::fs::write(d.join(".devicemesh-00.part"), b"x").unwrap();
        std::fs::create_dir(d.join("folder")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(d.join("old.txt"), d.join("link.txt")).unwrap();

        let (r, msgs, _, texts, _) = ask_helper(
            Consent::Allow,
            Script::Answer(Answer::Allow),
            &d,
            ToHelper::List { at: None },
        )
        .await;
        assert_eq!(r, Ok("listed 2 files".into()));
        assert!(texts.is_empty());
        let FromHelper::Listing(files) = &msgs[0] else {
            panic!("{msgs:?}");
        };
        let names: Vec<_> = files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["new.bin", "old.txt"],
            "newest first, no link or part file"
        );
        assert_eq!(files[0].size, 150_000);

        let get = ToHelper::Get {
            name: FileName::new("new.bin").unwrap(),
            folder: Folder::Downloads,
        };
        let (r, msgs, got, _, notes) =
            ask_helper(Consent::Allow, Script::Answer(Answer::Allow), &d, get).await;
        assert_eq!(r, Ok("sent new.bin".into()));
        assert_eq!(msgs, vec![FromHelper::Sending { size: 150_000 }]);
        assert_eq!(got, data);
        assert_eq!(notes.len(), 1, "allow mode says that the owner took a copy");

        #[cfg(unix)]
        {
            let link = ToHelper::Get {
                name: FileName::new("link.txt").unwrap(),
                folder: Folder::Downloads,
            };
            let (r, msgs, got, _, _) =
                ask_helper(Consent::Allow, Script::Answer(Answer::Allow), &d, link).await;
            assert!(r.unwrap_err().contains("not a plain file"));
            assert!(matches!(msgs[0], FromHelper::NotSaved { .. }));
            assert!(got.is_empty());
        }
    }

    #[tokio::test]
    async fn ask_mode_asks_before_a_listing_or_a_copy_and_no_means_nothing() {
        let d = dir();
        std::fs::write(d.join("a.txt"), b"secret").unwrap();
        let (r, msgs, _, texts, _) = ask_helper(
            Consent::Ask,
            Script::Answer(Answer::Deny),
            &d,
            ToHelper::List { at: None },
        )
        .await;
        assert!(r.unwrap_err().contains("said no"));
        assert!(matches!(msgs[0], FromHelper::NotSaved { .. }));
        assert_eq!(texts.len(), 1);
        let get = ToHelper::Get {
            name: FileName::new("a.txt").unwrap(),
            folder: Folder::Downloads,
        };
        let (r, _, got, texts, notes) =
            ask_helper(Consent::Ask, Script::Answer(Answer::Deny), &d, get).await;
        assert!(r.is_err());
        assert!(got.is_empty(), "no byte before a yes");
        assert!(texts[0].contains("a.txt"), "{texts:?}");
        assert!(notes.is_empty());
        let (r, _, got, _, _) =
            ask_helper(Consent::Ask, Script::Answer(Answer::Allow), &d, get).await;
        assert_eq!(r, Ok("sent a.txt".into()));
        assert_eq!(got, b"secret");
    }
}
