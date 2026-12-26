//! A file from the owner (`file_put`), saved in this user's Downloads folder.
//!
//! The agent opens a file stream (`ToHelper::Receive`), sends `Consent` and `File`; with `Ask` the
//! helper asks the person first. It writes a hidden `.devicemesh-*.part` file, answers `Ready`,
//! takes the data bodies and, on `FileEnd { ok: true }`, gives the file its name without
//! replacing any other file (`name (1).ext`, …) and answers `Saved`. Anything else deletes the
//! hidden file.

use crate::consent::{ASK_WAIT, Answer, Ui};
use devicemesh_framing::{Bodies, Limit, write_body};
use devicemesh_protocol::{Consent, FileName, FromHelper, ToHelper, decode_file_data};
use std::io::Write;
use std::path::{Path, PathBuf};
use tokio::io::{AsyncRead, AsyncWrite};

/// The prefix of the hidden file that a transfer writes.
const PART_PREFIX: &str = ".devicemesh-";
const PART_SUFFIX: &str = ".part";
/// Names tried with a number: `name (1).ext` to `name (99).ext`.
const MAX_NUMBER: u32 = 99;

/// The user's Downloads folder: on Windows the known folder of the user this process runs as
/// (the file helper runs as the user), on Linux `XDG_DOWNLOAD_DIR` from `user-dirs.dirs`, else
/// `$HOME/Downloads`. `None` without `HOME`.
pub fn downloads() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        devicemesh_winsession::downloads_folder().ok()
    }
    #[cfg(not(windows))]
    unix_downloads()
}

#[cfg(not(windows))]
fn unix_downloads() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    if cfg!(target_os = "linux") {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".config"));
        if let Ok(text) = std::fs::read_to_string(config.join("user-dirs.dirs"))
            && let Some(dir) = xdg_download_dir(&text, &home)
        {
            return Some(dir);
        }
    }
    Some(home.join("Downloads"))
}

/// The `XDG_DOWNLOAD_DIR` line of a `user-dirs.dirs` file: `"$HOME/…"` or an absolute path,
/// without `..`. The home folder itself means the folder is turned off: `None`.
pub fn xdg_download_dir(text: &str, home: &Path) -> Option<PathBuf> {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("XDG_DOWNLOAD_DIR="))?;
    let value = line.strip_prefix("XDG_DOWNLOAD_DIR=")?.trim();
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
pub fn question(name: &FileName, size: u64) -> String {
    let shown = if size >= 1024 * 1024 {
        format!("{:.1} MiB", size as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KiB", size.div_ceil(1024))
    };
    format!("The owner wants to send you a file: {name} ({shown}).")
}

/// The note after a file arrived without a question.
pub fn notice(saved: &str) -> String {
    format!("The owner sent you a file: {saved}. It is in your Downloads folder.")
}

/// Serve one file stream, after `FromHelper::Stream`. Errors are what the agent was told.
pub async fn receive<S: AsyncRead + AsyncWrite + Unpin>(
    io: S,
    dir: Option<PathBuf>,
    ui: &Ui,
) -> Result<String, String> {
    let (r, mut w) = tokio::io::split(io);
    let mut bodies = Bodies::new(r, Limit::PIPE);
    let outcome = serve(&mut bodies, &mut w, dir, ui).await;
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
    dir: Option<PathBuf>,
    ui: &Ui,
) -> Result<String, String> {
    let consent = match ToHelper::decode(&next(bodies).await?) {
        Ok(ToHelper::Consent(c)) => c,
        other => return Err(format!("expected the consent setting, got {other:?}")),
    };
    let (name, size) = match ToHelper::decode(&next(bodies).await?) {
        Ok(ToHelper::File { name, size }) => (name, size),
        other => return Err(format!("expected a file, got {other:?}")),
    };
    if consent == Consent::Ask {
        let asked = tokio::time::timeout(ASK_WAIT, ui.dialog.ask_text(question(&name, size))).await;
        match asked {
            Ok(Ok(Answer::Allow)) => {}
            Ok(Ok(Answer::Deny)) | Err(_) => {
                return Err("the person at the device said no".into());
            }
            Ok(Err(e)) => return Err(format!("the question could not be shown: {e}")),
        }
    }
    let dir = dir.ok_or("this user has no home folder")?;
    // A fresh account may have no Downloads folder yet: make it, but never its parents.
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
                let msg = FromHelper::Saved {
                    name: saved.clone(),
                };
                let body = msg.encode().map_err(|e| e.to_string())?;
                write_body(w, &body, Limit::PIPE)
                    .await
                    .map_err(|e| format!("file stream: {e}"))?;
                // Without a question first, the person at the screen still learns of the file.
                if consent == Consent::Allow {
                    ui.dialog.notify(notice(&saved));
                }
                Ok(saved)
            }
            Ok(ToHelper::FileEnd { ok: true }) => Err(format!("got {got} of {size} bytes")),
            Ok(ToHelper::FileEnd { ok: false }) => Err("the agent dropped the file".into()),
            other => Err(format!("unexpected {other:?} on the file stream")),
        };
    }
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
        let r = receive(ours, Some(d.to_path_buf()), &ui).await;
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
            vec![notice("a.txt")],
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
            vec!["The owner wants to send you a file: b.pdf (1 KiB).".to_owned()]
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
    fn clean_deletes_only_old_hidden_parts() {
        let d = dir();
        std::fs::write(d.join(".devicemesh-0011.part"), b"x").unwrap();
        std::fs::write(d.join("keep.part"), b"x").unwrap();
        clean(&d);
        // Both are new: nothing goes.
        assert_eq!(names(&d).len(), 2);
    }
}
