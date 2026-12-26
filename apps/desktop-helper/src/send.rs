//! `devicemesh-desktop --send PATH...`: the "Send with DeviceMesh" window of the right-click
//! menu. It asks the local agent for the owner's other devices, the person picks one, and the
//! files go straight to it (the agent copies them on the peer path; see the agent's `send`).
//!
//! The window runs on the main thread (macOS needs that) and the agent connection on a worker
//! thread; they share a [`View`] and the worker gets the person's [`Pick`].

use devicemesh_framing::{Limit, read_body, write_body};
use devicemesh_protocol::{
    DeviceId, FILE_CHUNK, FileName, FromSender, MAX_FILE_BYTES, MAX_SEND_FILES, PeerDevice,
    ToSender, encode_file_data,
};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

/// The leader waits this long for other processes of the same click (Windows starts one per file).
pub const GATHER: Duration = Duration::from_millis(700);
/// The agent's first answer must come this soon.
const ANSWER_WAIT: Duration = Duration::from_secs(10);
/// The device list must come this soon (the agent asks the bot).
const PEERS_WAIT: Duration = Duration::from_secs(30);

/// Shown when the agent cannot be reached.
pub const NO_AGENT: &str = "DeviceMesh on this device cannot send files: remote desktop is off \
or the agent is not running (or it is older than 1.1.19). Turn remote desktop on with \
\"sudo devicemesh-remote-desktop on\" (Windows: devicemesh-remote-desktop.ps1 on, as administrator).";

/// One file to send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub path: PathBuf,
    pub name: FileName,
    pub size: u64,
}

/// What the window shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum View {
    Connecting,
    Picking {
        items: Vec<Item>,
        skipped: Vec<String>,
        devices: Vec<PeerDevice>,
    },
    Sending {
        index: usize,
        count: usize,
        name: String,
        sent: u64,
        size: u64,
    },
    Done(Vec<String>),
    Error(String),
    /// Another window of this click took the files: close without a word.
    Quit,
}

/// The person's choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    Send(DeviceId),
    Cancel,
}

pub type Shared = Arc<Mutex<View>>;

fn set(view: &Shared, v: View) {
    if let Ok(mut s) = view.lock() {
        *s = v;
    }
}

/// Absolute paths, so a joining process's relative names still mean the same files.
pub fn absolute(paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .map(|p| {
            std::path::absolute(p)
                .map(|a| a.to_string_lossy().into_owned())
                .unwrap_or_else(|_| p.clone())
        })
        .collect()
}

/// The files to send from `paths`, and a line for each one that is left out.
pub fn check_paths(paths: &[String]) -> (Vec<Item>, Vec<String>) {
    let mut items: Vec<Item> = Vec::new();
    let mut skipped = Vec::new();
    for p in paths {
        let shown = Path::new(p)
            .file_name()
            .map_or_else(|| p.clone(), |n| n.to_string_lossy().into_owned());
        if items.len() >= MAX_SEND_FILES {
            skipped.push(format!("{shown}: more than {MAX_SEND_FILES} files"));
            continue;
        }
        let path = PathBuf::from(p);
        if items.iter().any(|i| i.path == path) {
            continue;
        }
        let meta = match std::fs::metadata(&path) {
            Ok(m) => m,
            Err(e) => {
                skipped.push(format!("{shown}: {e}"));
                continue;
            }
        };
        if meta.is_dir() {
            skipped.push(format!("{shown}: folders are not sent"));
            continue;
        }
        if !meta.is_file() {
            skipped.push(format!("{shown}: not a file"));
            continue;
        }
        if meta.len() == 0 {
            skipped.push(format!("{shown}: the file is empty"));
            continue;
        }
        if meta.len() > MAX_FILE_BYTES {
            skipped.push(format!("{shown}: larger than 500 MB"));
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            skipped.push(format!("{shown}: the name is not UTF-8"));
            continue;
        };
        let name = FileName::sanitize(name);
        items.push(Item {
            path,
            name,
            size: meta.len(),
        });
    }
    (items, skipped)
}

/// `bytes` as KB or MB.
pub fn size_text(bytes: u64) -> String {
    if bytes < 1024 * 1024 {
        format!("{} KB", bytes.div_ceil(1024).max(1))
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

type Io = Box<dyn crate::control::Io>;

/// Connect to the agent's send entry for this session, and the `Hello`.
async fn connect() -> Result<(Io, FromSender), String> {
    let user = std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).unwrap_or_default();
    #[cfg(windows)]
    {
        let session = devicemesh_winsession::current_session().map_err(|_| NO_AGENT.to_owned())?;
        let name = format!(r"\\.\pipe\devicemesh-send-{session}");
        let pipe = crate::control::open_pipe(&name)
            .await
            .map_err(|_| NO_AGENT.to_owned())?;
        // Only a service (session 0) may serve this name: never another user's process.
        if devicemesh_winsession::pipe_server_session(&pipe).ok() != Some(0) {
            return Err("the send pipe is not DeviceMesh's".into());
        }
        Ok((
            Box::new(pipe),
            FromSender::Hello {
                os_session: session.to_string(),
                user,
            },
        ))
    }
    #[cfg(not(windows))]
    {
        let os_session = match crate::control::hello(None) {
            Ok(devicemesh_protocol::FromHelper::Hello { os_session, .. }) => os_session,
            _ => String::new(),
        };
        let io = crate::control::Endpoint::default_for_os()
            .connect()
            .await
            .map_err(|_| NO_AGENT.to_owned())?;
        Ok((io, FromSender::Hello { os_session, user }))
    }
}

async fn put(w: &mut tokio::io::WriteHalf<Io>, m: &FromSender) -> Result<(), String> {
    write_body(w, &m.encode(), Limit::PIPE)
        .await
        .map_err(|e| format!("the agent: {e}"))
}

/// The agent's messages, read on their own task so `MorePaths` can come at any time.
fn reader(mut r: tokio::io::ReadHalf<Io>) -> mpsc::UnboundedReceiver<Result<ToSender, String>> {
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let m = match read_body(&mut r, Limit::PIPE).await {
                Ok(Some(body)) => {
                    ToSender::decode(&body).map_err(|e| format!("the agent sent {e}"))
                }
                Ok(None) => Err("the agent closed the connection".into()),
                Err(e) => Err(format!("the agent: {e}")),
            };
            let end = m.is_err();
            if tx.send(m).is_err() || end {
                return;
            }
        }
    });
    rx
}

/// The work of one `--send`. Ends with the view at `Done`, `Error` or `Quit`.
pub async fn run(paths: Vec<String>, view: Shared, mut picks: mpsc::UnboundedReceiver<Pick>) {
    if let Err(e) = work(paths, &view, &mut picks).await {
        set(&view, View::Error(e));
    }
}

async fn work(
    paths: Vec<String>,
    view: &Shared,
    picks: &mut mpsc::UnboundedReceiver<Pick>,
) -> Result<(), String> {
    let paths = absolute(&paths);
    let (io, hello) = connect().await?;
    let (r, mut w) = tokio::io::split(io);
    put(&mut w, &hello).await?;
    let mut from = reader(r);
    let first = tokio::time::timeout(ANSWER_WAIT, from.recv())
        .await
        .map_err(|_| NO_AGENT.to_owned())?;
    match first {
        Some(Ok(ToSender::Welcome)) => {}
        Some(Ok(ToSender::Join)) => {
            put(&mut w, &FromSender::Paths { paths }).await?;
            return match tokio::time::timeout(ANSWER_WAIT, from.recv()).await {
                Ok(Some(Ok(ToSender::Joined))) => {
                    set(view, View::Quit);
                    Ok(())
                }
                Ok(Some(Ok(ToSender::Refused { reason }))) => Err(reason),
                _ => Err("the agent did not take the files".into()),
            };
        }
        Some(Ok(ToSender::Refused { reason })) => return Err(reason),
        // An agent older than 1.1.19 closes on the unknown first message.
        _ => return Err("Update DeviceMesh on this device to 1.1.19 or newer.".into()),
    }
    let mut all = paths;
    put(&mut w, &FromSender::AskPeers).await?;
    let gather = tokio::time::sleep(GATHER);
    tokio::pin!(gather);
    let mut gathered = false;
    let mut devices = None;
    let deadline = tokio::time::sleep(PEERS_WAIT);
    tokio::pin!(deadline);
    while !(gathered && devices.is_some()) {
        tokio::select! {
            () = &mut gather, if !gathered => gathered = true,
            () = &mut deadline => return Err("The agent did not get the device list in time.".into()),
            m = from.recv() => match m {
                Some(Ok(ToSender::MorePaths { paths })) => all.extend(paths),
                Some(Ok(ToSender::Peers { devices: d })) => devices = Some(d),
                Some(Ok(ToSender::PeersFailed { reason })) => return Err(reason),
                Some(Ok(other)) => return Err(format!("the agent sent {other:?}")),
                Some(Err(e)) => return Err(e),
                None => return Err("the agent closed the connection".into()),
            },
        }
    }
    let devices = devices.unwrap_or_default();
    let (mut items, mut skipped) = check_paths(&all);
    if items.is_empty() {
        return Err(if skipped.is_empty() {
            "No file to send.".into()
        } else {
            skipped.join("\n")
        });
    }
    set(
        view,
        View::Picking {
            items: items.clone(),
            skipped: skipped.clone(),
            devices: devices.clone(),
        },
    );
    let to = loop {
        tokio::select! {
            p = picks.recv() => match p {
                Some(Pick::Send(id)) => break id,
                Some(Pick::Cancel) | None => {
                    set(view, View::Quit);
                    return Ok(());
                }
            },
            m = from.recv() => match m {
                Some(Ok(ToSender::MorePaths { paths })) => {
                    all.extend(paths);
                    (items, skipped) = check_paths(&all);
                    set(view, View::Picking {
                        items: items.clone(),
                        skipped: skipped.clone(),
                        devices: devices.clone(),
                    });
                }
                Some(Ok(other)) => return Err(format!("the agent sent {other:?}")),
                Some(Err(e)) => return Err(e),
                None => return Err("the agent closed the connection".into()),
            },
        }
    };
    let target = devices
        .iter()
        .find(|d| d.id == to)
        .map_or_else(|| "the device".to_owned(), |d| d.name.clone());
    let mut lines = skipped;
    let count = items.len();
    for (index, item) in items.iter().enumerate() {
        let line = match send_one(item, index, count, to, &mut w, &mut from, view, picks).await {
            Ok(text) => format!("{}: saved as {text} on {target}", item.name),
            Err(Stop::Next(why)) => format!("{}: {why}", item.name),
            Err(Stop::End(why)) => {
                lines.push(format!("{}: {why}", item.name));
                set(view, View::Done(lines));
                return Ok(());
            }
        };
        lines.push(line);
    }
    set(view, View::Done(lines));
    Ok(())
}

/// How a file failed: `Next` goes on with the next file, `End` ends the send (the connection is
/// out of step, or the person closed the window).
enum Stop {
    Next(String),
    End(String),
}

#[allow(clippy::too_many_arguments)]
async fn send_one(
    item: &Item,
    index: usize,
    count: usize,
    to: DeviceId,
    w: &mut tokio::io::WriteHalf<Io>,
    from: &mut mpsc::UnboundedReceiver<Result<ToSender, String>>,
    view: &Shared,
    picks: &mut mpsc::UnboundedReceiver<Pick>,
) -> Result<String, Stop> {
    let sending = |sent| View::Sending {
        index,
        count,
        name: item.name.to_string(),
        sent,
        size: item.size,
    };
    set(view, sending(0));
    let mut file = tokio::fs::File::open(&item.path)
        .await
        .map_err(|e| Stop::Next(e.to_string()))?;
    put(
        w,
        &FromSender::File {
            to,
            name: item.name,
            size: item.size,
        },
    )
    .await
    .map_err(Stop::End)?;
    match from.recv().await {
        Some(Ok(ToSender::Go)) => {}
        Some(Ok(ToSender::Result { text, .. })) => return Err(Stop::Next(text)),
        Some(Ok(other)) => return Err(Stop::End(format!("the agent sent {other:?}"))),
        Some(Err(e)) => return Err(Stop::End(e)),
        None => return Err(Stop::End("the agent closed the connection".into())),
    }
    let mut buf = vec![0u8; FILE_CHUNK];
    let mut sent = 0u64;
    while sent < item.size {
        if let Ok(Pick::Cancel) = picks.try_recv() {
            return Err(Stop::End("stopped".into()));
        }
        let want = usize::try_from(item.size - sent).map_or(FILE_CHUNK, |n| n.min(FILE_CHUNK));
        let n = file
            .read(&mut buf[..want])
            .await
            .map_err(|e| Stop::End(e.to_string()))?;
        if n == 0 {
            return Err(Stop::End("the file got shorter while it was sent".into()));
        }
        let body = encode_file_data(&buf[..n]).map_err(|e| Stop::End(e.to_string()))?;
        write_body(w, &body, Limit::PIPE)
            .await
            .map_err(|e| Stop::End(format!("the agent: {e}")))?;
        sent += n as u64;
        set(view, sending(sent));
    }
    w.flush().await.map_err(|e| Stop::End(e.to_string()))?;
    match from.recv().await {
        Some(Ok(ToSender::Result { ok: true, text })) => Ok(text),
        Some(Ok(ToSender::Result { ok: false, text })) => Err(Stop::Next(text)),
        Some(Ok(other)) => Err(Stop::End(format!("the agent sent {other:?}"))),
        Some(Err(e)) => Err(Stop::End(e)),
        None => Err(Stop::End("the agent closed the connection".into())),
    }
}

/// Linux: give GNOME Files a "Send with DeviceMesh" script, once, when it has a scripts place
/// and no such script. Errors are only logged.
pub fn nautilus_script() {
    if !cfg!(target_os = "linux") {
        return;
    }
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return;
    };
    if let Err(e) = write_nautilus_script(&home) {
        crate::log(&format!("GNOME Files script: {e}"));
    }
}

/// The script in `home`, if GNOME Files is there and the script is not.
pub fn write_nautilus_script(home: &Path) -> std::io::Result<bool> {
    let base = home.join(".local/share/nautilus");
    if !base.is_dir() {
        return Ok(false);
    }
    let dir = base.join("scripts");
    let file = dir.join("Send with DeviceMesh");
    if std::fs::symlink_metadata(&file).is_ok() {
        return Ok(false);
    }
    std::fs::create_dir_all(&dir)?;
    std::fs::write(&file, "#!/bin/sh\nexec /usr/bin/devicemesh-send \"$@\"\n")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(true)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dm-send-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn only_regular_files_go_and_each_other_path_says_why() {
        let d = dir("check");
        std::fs::write(d.join("a.txt"), b"hello").unwrap();
        std::fs::write(d.join("empty.txt"), b"").unwrap();
        std::fs::create_dir_all(d.join("folder")).unwrap();
        let p = |n: &str| d.join(n).to_string_lossy().into_owned();
        let (items, skipped) = check_paths(&[
            p("a.txt"),
            p("a.txt"),
            p("empty.txt"),
            p("folder"),
            p("missing.txt"),
        ]);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name.as_str(), "a.txt");
        assert_eq!(items[0].size, 5);
        assert_eq!(skipped.len(), 3, "{skipped:?}");
        assert!(skipped[0].contains("empty"));
        assert!(skipped[1].contains("folders"));
        let many: Vec<String> = (0..MAX_SEND_FILES + 2)
            .map(|i| {
                let f = d.join(format!("f{i}.txt"));
                std::fs::write(&f, b"x").unwrap();
                f.to_string_lossy().into_owned()
            })
            .collect();
        let (items, skipped) = check_paths(&many);
        assert_eq!(items.len(), MAX_SEND_FILES);
        assert_eq!(skipped.len(), 2);
    }

    #[test]
    fn relative_paths_become_absolute_and_sizes_read_well() {
        let a = absolute(&["x.txt".into()]);
        assert!(Path::new(&a[0]).is_absolute());
        assert_eq!(size_text(10), "1 KB");
        assert_eq!(size_text(3 * 1024 * 1024), "3.0 MB");
    }

    #[test]
    fn the_gnome_files_script_is_written_once_and_only_with_gnome_files() {
        let home = dir("home");
        assert!(!write_nautilus_script(&home).unwrap(), "no nautilus folder");
        std::fs::create_dir_all(home.join(".local/share/nautilus")).unwrap();
        assert!(write_nautilus_script(&home).unwrap());
        let script = home.join(".local/share/nautilus/scripts/Send with DeviceMesh");
        assert!(
            std::fs::read_to_string(&script)
                .unwrap()
                .contains("devicemesh-send")
        );
        std::fs::write(&script, "mine").unwrap();
        assert!(
            !write_nautilus_script(&home).unwrap(),
            "kept as the user left it"
        );
        assert_eq!(std::fs::read_to_string(&script).unwrap(), "mine");
    }
}
