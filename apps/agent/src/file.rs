//! `file_put`: the bytes come from the controller on a QUIC stream and go to the desktop helper of
//! the signed-in user, which saves them in Downloads or the folder the offer names. The agent runs as its own account and may not
//! write there (on Linux its unit hides `/home`), so it only checks and relays.
//!
//! On the helper's file stream the agent sends `ToHelper::Consent`, `ToHelper::File`, waits for
//! `FromHelper::Ready` (the helper may first ask the person at the screen), relays the bytes in data
//! bodies while it hashes them, then sends `ToHelper::FileEnd` and waits for `Saved` or `NotSaved`.

use crate::desktop::{HelperIo, Helpers};
use devicemesh_framing::{Limit, read_body, write_body};
use devicemesh_protocol::{
    Consent, FILE_CHUNK, FileEntry, FileName, FileOffer, FilePage, Folder, FolderPage, FromHelper,
    MAX_GET_BYTES, SessionKind, Target, ToHelper, decode_file_data, encode_file_data,
};
use sha2::{Digest, Sha256};
use std::future::Future;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Steps from the helper's stream to its last answer, at most.
pub const FILE_DEADLINE: Duration = Duration::from_secs(30 * 60);
/// The helper answers `File` this soon; it may ask the person first (30 s).
const READY_WAIT: Duration = Duration::from_secs(45);
/// The bytes' stream from the controller starts this soon.
const BYTES_WAIT: Duration = Duration::from_secs(30);
/// The helper answers `FileEnd` this soon.
const END_WAIT: Duration = Duration::from_secs(30);

/// The helper that gets the file: the console session's; else the only signed-in one.
pub fn pick(targets: &[Target], files: impl Fn(u32) -> bool) -> Result<u32, String> {
    let signed_in: Vec<&Target> = targets
        .iter()
        .filter(|t| t.kind != SessionKind::SignIn)
        .collect();
    if signed_in.is_empty() {
        return Err("nobody is signed in on the screen".into());
    }
    let able: Vec<&&Target> = signed_in.iter().filter(|t| files(t.session)).collect();
    if able.is_empty() {
        return Err(
            "the desktop helper on the device is older than the agent; sign out and in, or restart the device"
                .into(),
        );
    }
    if let Some(t) = able.iter().find(|t| t.kind == SessionKind::Console) {
        return Ok(t.session);
    }
    match able.as_slice() {
        [only] => Ok(only.session),
        _ => Err("several people are signed in and none is on the screen".into()),
    }
}

/// The helper's file stream of the signed-in user.
async fn open(helpers: &dyn Helpers) -> Result<Box<dyn HelperIo>, String> {
    let session = pick(&helpers.targets(), |s| helpers.files(s))?;
    helpers
        .receive(session)
        .await
        .ok_or_else(|| "the desktop helper did not open a file stream".to_owned())
}

/// `file_list`: the newest files in the signed-in user's Downloads folder. With `Ask` the
/// person at the screen is asked first.
pub async fn list(helpers: &dyn Helpers, consent: Consent) -> Result<Vec<FileEntry>, String> {
    let mut io = open(helpers).await?;
    send(&mut io, &ToHelper::Consent(consent).encode()).await?;
    send(&mut io, &ToHelper::List { at: None }.encode()).await?;
    match answer(&mut io, READY_WAIT).await? {
        FromHelper::Listing(files) => Ok(files),
        FromHelper::NotSaved { reason } => Err(reason),
        other => Err(format!("the desktop helper answered {other:?}")),
    }
}

/// A helper from before 1.9.0 does not know folders and pages; it answers with this.
const OLD_HELPER: &str = "expected a file, got";

/// What the agent says when the helper is older than the agent.
fn older_helper(reason: String) -> String {
    if reason.starts_with(OLD_HELPER) {
        "the desktop helper on the device is older than the agent and knows only Downloads; sign out and in, or restart the device".into()
    } else {
        reason
    }
}

/// `file_list_in`: one page of one of the signed-in user's folders.
pub async fn list_page(
    helpers: &dyn Helpers,
    consent: Consent,
    at: FolderPage,
) -> Result<FilePage, String> {
    let mut io = open(helpers).await?;
    send(&mut io, &ToHelper::Consent(consent).encode()).await?;
    send(&mut io, &ToHelper::List { at: Some(at) }.encode()).await?;
    match answer(&mut io, READY_WAIT).await? {
        FromHelper::Page { total, files } => Ok(FilePage {
            folder: at.folder,
            page: at.page,
            total,
            files,
        }),
        FromHelper::NotSaved { reason } => Err(older_helper(reason)),
        other => Err(format!("the desktop helper answered {other:?}")),
    }
}

/// `file_get`: copy one file from the signed-in user's Downloads folder (or another folder) into
/// `out`, at most [`MAX_GET_BYTES`]. Ok: its size and SHA-256.
pub async fn get<W: AsyncWrite + Unpin>(
    helpers: &dyn Helpers,
    consent: Consent,
    folder: Folder,
    name: FileName,
    out: &mut W,
) -> Result<(u64, [u8; 32]), String> {
    let (size, sha, _) = get_with(helpers, consent, folder, name, |_| async { Ok(out) }).await?;
    Ok((size, sha))
}

/// [`get`] where `start(size)` makes the writer once the helper said how big the file is (a
/// device-to-device copy dials the other device only then). Ok: size, SHA-256 and the writer.
pub async fn get_with<W, S, F>(
    helpers: &dyn Helpers,
    consent: Consent,
    folder: Folder,
    name: FileName,
    start: S,
) -> Result<(u64, [u8; 32], W), String>
where
    W: AsyncWrite + Unpin,
    S: FnOnce(u64) -> F,
    F: Future<Output = Result<W, String>>,
{
    let mut io = open(helpers).await?;
    tokio::time::timeout(
        FILE_DEADLINE,
        copy_out(&mut io, consent, folder, name, start),
    )
    .await
    .unwrap_or_else(|_| Err("the file took longer than 30 minutes".into()))
}

async fn copy_out<W, S, F>(
    io: &mut Box<dyn HelperIo>,
    consent: Consent,
    folder: Folder,
    name: FileName,
    start: S,
) -> Result<(u64, [u8; 32], W), String>
where
    W: AsyncWrite + Unpin,
    S: FnOnce(u64) -> F,
    F: Future<Output = Result<W, String>>,
{
    send(io, &ToHelper::Consent(consent).encode()).await?;
    send(io, &ToHelper::Get { name, folder }.encode()).await?;
    let size = match answer(io, READY_WAIT).await? {
        FromHelper::Sending { size } if size <= MAX_GET_BYTES => size,
        FromHelper::Sending { .. } => return Err("the file is larger than 500 MB".into()),
        FromHelper::NotSaved { reason } => return Err(older_helper(reason)),
        other => return Err(format!("the desktop helper answered {other:?}")),
    };
    let mut out = start(size).await?;
    let mut hash = Sha256::new();
    let mut total: u64 = 0;
    while total < size {
        let body = tokio::time::timeout(END_WAIT, read_body(io, Limit::PIPE))
            .await
            .map_err(|_| "the desktop helper stopped sending".to_owned())?
            .map_err(|e| format!("desktop helper: {e}"))?
            .ok_or("the desktop helper closed the file stream")?;
        let Ok(bytes) = decode_file_data(&body) else {
            return Err(match FromHelper::decode(&body) {
                Ok(FromHelper::NotSaved { reason }) => reason,
                other => format!("the desktop helper answered {other:?}"),
            });
        };
        total += bytes.len() as u64;
        if total > size {
            return Err("more bytes than the file's size".into());
        }
        hash.update(bytes);
        out.write_all(bytes)
            .await
            .map_err(|e| format!("the other side stopped the file: {e}"))?;
    }
    Ok((size, hash.finalize().into(), out))
}

/// Relay one file to the helper. `bytes` gives the controller's stream; it is asked for only
/// once the helper is ready. Ok: the name the file got in its folder.
pub async fn receive<R, F>(
    helpers: &dyn Helpers,
    consent: Consent,
    offer: FileOffer,
    bytes: F,
) -> Result<String, String>
where
    R: AsyncRead + Unpin,
    F: Future<Output = Result<R, String>>,
{
    let session = pick(&helpers.targets(), |s| helpers.files(s))?;
    let mut io = helpers
        .receive(session)
        .await
        .ok_or("the desktop helper did not open a file stream")?;
    let expect = Expect::Sha(offer.sha256.0);
    let outcome = tokio::time::timeout(
        FILE_DEADLINE,
        relay(
            &mut io,
            consent,
            (offer.name, offer.size, offer.folder),
            expect,
            bytes,
        ),
    )
    .await
    .unwrap_or_else(|_| Err("the file took longer than 30 minutes".into()));
    if outcome.is_err() {
        // The helper deletes what it wrote; a closed stream does the same.
        let _ = send(&mut io, &ToHelper::FileEnd { ok: false }.encode()).await;
    }
    outcome
}

/// Device to device: `src` holds exactly `size` bytes, then their SHA-256 (32 bytes). The helper
/// saves them in `folder` as for `file_put`. Ok: the name the file got there.
pub async fn receive_peer<R: AsyncRead + Unpin>(
    helpers: &dyn Helpers,
    consent: Consent,
    name: FileName,
    size: u64,
    folder: Folder,
    src: R,
) -> Result<String, String> {
    let session = pick(&helpers.targets(), |s| helpers.files(s))?;
    let mut io = helpers
        .receive(session)
        .await
        .ok_or("the desktop helper did not open a file stream")?;
    let bytes = async { Ok(src) };
    let outcome = tokio::time::timeout(
        FILE_DEADLINE,
        relay(
            &mut io,
            consent,
            (name, size, folder),
            Expect::Trailer,
            bytes,
        ),
    )
    .await
    .unwrap_or_else(|_| Err("the file took longer than 30 minutes".into()));
    if outcome.is_err() {
        let _ = send(&mut io, &ToHelper::FileEnd { ok: false }.encode()).await;
    }
    outcome
}

/// Where the expected SHA-256 comes from.
enum Expect {
    /// The command named it; the stream ends after the bytes.
    Sha([u8; 32]),
    /// It follows the `size` bytes on the same stream.
    Trailer,
}

async fn relay<R, F>(
    io: &mut Box<dyn HelperIo>,
    consent: Consent,
    (name, size, folder): (FileName, u64, Folder),
    expect: Expect,
    bytes: F,
) -> Result<String, String>
where
    R: AsyncRead + Unpin,
    F: Future<Output = Result<R, String>>,
{
    send(io, &ToHelper::Consent(consent).encode()).await?;
    let file = ToHelper::File { name, size, folder };
    send(io, &file.encode()).await?;
    match answer(io, READY_WAIT).await? {
        FromHelper::Ready => {}
        FromHelper::NotSaved { reason } => return Err(older_helper(reason)),
        other => return Err(format!("the desktop helper answered {other:?}")),
    }
    let mut src = tokio::time::timeout(BYTES_WAIT, bytes)
        .await
        .map_err(|_| "the file's bytes did not start within 30 s".to_owned())??;
    let mut hash = Sha256::new();
    let mut total: u64 = 0;
    let mut buf = vec![0u8; FILE_CHUNK];
    let exact = matches!(expect, Expect::Trailer);
    loop {
        // With a trailer, read no further than the file's last byte.
        let want = if exact {
            let left = usize::try_from(size - total).unwrap_or(usize::MAX);
            if left == 0 {
                break;
            }
            left.min(buf.len())
        } else {
            buf.len()
        };
        let n = src
            .read(&mut buf[..want])
            .await
            .map_err(|e| format!("the file's bytes stopped: {e}"))?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > size {
            return Err("more bytes than the file's size".into());
        }
        hash.update(&buf[..n]);
        let body = encode_file_data(&buf[..n]).map_err(|e| e.to_string())?;
        if let Err(e) = send(io, &body).await {
            // The helper gave up; it says why before it closes.
            return Err(match answer(io, Duration::from_secs(2)).await {
                Ok(FromHelper::NotSaved { reason }) => reason,
                _ => e,
            });
        }
    }
    if total != size {
        return Err(format!("the file ended after {total} of {size} bytes"));
    }
    let expected = match expect {
        Expect::Sha(sha) => sha,
        Expect::Trailer => {
            let mut sha = [0u8; 32];
            src.read_exact(&mut sha)
                .await
                .map_err(|e| format!("the file's checksum did not come: {e}"))?;
            sha
        }
    };
    let ok = hash.finalize().as_slice() == expected.as_slice();
    send(io, &ToHelper::FileEnd { ok }.encode()).await?;
    if !ok {
        return Err("the file changed on the way (sha256)".into());
    }
    match answer(io, END_WAIT).await? {
        FromHelper::Saved { name } => Ok(name),
        FromHelper::NotSaved { reason } => Err(reason),
        other => Err(format!("the desktop helper answered {other:?}")),
    }
}

async fn send(io: &mut Box<dyn HelperIo>, body: &[u8]) -> Result<(), String> {
    write_body(io, body, Limit::PIPE)
        .await
        .map_err(|e| format!("desktop helper: {e}"))
}

async fn answer(io: &mut Box<dyn HelperIo>, wait: Duration) -> Result<FromHelper, String> {
    let body = tokio::time::timeout(wait, read_body(io, Limit::PIPE))
        .await
        .map_err(|_| "the desktop helper did not answer".to_owned())?
        .map_err(|e| format!("desktop helper: {e}"))?
        .ok_or("the desktop helper closed the file stream")?;
    FromHelper::decode(&body).map_err(|e| format!("desktop helper: {e}"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::desktop::HelperFuture;
    use devicemesh_framing::Bodies;
    use devicemesh_protocol::{FileName, decode_file_data};
    use std::sync::Mutex;

    fn target(session: u32, kind: SessionKind) -> Target {
        Target {
            session,
            kind,
            user: format!("u{session}"),
            monitors: Vec::new(),
        }
    }

    #[test]
    fn pick_takes_the_console_then_the_only_signed_in_session() {
        let all = |_| true;
        let c = target(1, SessionKind::Console);
        let o = target(2, SessionKind::Other);
        let s = target(3, SessionKind::SignIn);
        let r = target(4, SessionKind::Remote);
        assert_eq!(pick(&[s.clone(), o.clone(), c.clone()], all), Ok(1));
        assert_eq!(pick(&[s.clone(), o.clone()], all), Ok(2));
        assert!(
            pick(&[o.clone(), r.clone()], all)
                .unwrap_err()
                .contains("several")
        );
        assert!(
            pick(std::slice::from_ref(&s), all)
                .unwrap_err()
                .contains("nobody")
        );
        assert!(pick(&[], all).unwrap_err().contains("nobody"));
        assert!(
            pick(std::slice::from_ref(&c), |_| false)
                .unwrap_err()
                .contains("older")
        );
        // The console helper is old; the other one can take it.
        assert_eq!(pick(&[c, o], |s| s == 2), Ok(2));
    }

    /// One helper whose file stream is the other end of an in-memory pipe, run by `script`.
    struct FakeHelpers {
        files: bool,
        stream: Mutex<Option<tokio::io::DuplexStream>>,
    }

    impl Helpers for FakeHelpers {
        fn targets(&self) -> Vec<Target> {
            vec![target(1, SessionKind::Console)]
        }
        fn open(&self, _session: u32) -> HelperFuture {
            Box::pin(async { None })
        }
        fn files(&self, _session: u32) -> bool {
            self.files
        }
        fn receive(&self, _session: u32) -> HelperFuture {
            let s = self.stream.lock().unwrap().take();
            Box::pin(async move { s.map(|s| Box::new(s) as Box<dyn HelperIo>) })
        }
    }

    /// What the fake helper does with the file stream.
    #[derive(Clone, Copy)]
    enum Helper {
        Saves,
        RefusesAtStart,
    }

    /// Runs the fake helper; returns the bodies it got (data joined) and whether it was told `ok`.
    async fn helper(
        side: tokio::io::DuplexStream,
        how: Helper,
    ) -> (Vec<ToHelper>, Vec<u8>, Option<bool>) {
        let (read, mut write) = tokio::io::split(side);
        let mut bodies = Bodies::new(read, Limit::PIPE);
        let mut got = Vec::new();
        let mut data = Vec::new();
        let mut end = None;
        while let Ok(Some(body)) = bodies.next().await {
            if let Ok(bytes) = decode_file_data(&body) {
                data.extend(bytes);
                continue;
            }
            let msg = ToHelper::decode(&body).unwrap();
            got.push(msg);
            let reply = match msg {
                ToHelper::File { .. } => Some(match how {
                    Helper::Saves => FromHelper::Ready,
                    Helper::RefusesAtStart => FromHelper::NotSaved {
                        reason: "permission denied".into(),
                    },
                }),
                ToHelper::FileEnd { ok } => {
                    end = Some(ok);
                    ok.then(|| FromHelper::Saved {
                        name: "a (1).txt".into(),
                    })
                }
                _ => None,
            };
            if let Some(reply) = reply {
                write_body(&mut write, &reply.encode().unwrap(), Limit::PIPE)
                    .await
                    .unwrap();
            }
            if end.is_some() {
                break;
            }
        }
        (got, data, end)
    }

    fn offer(bytes: &[u8]) -> FileOffer {
        let sha: [u8; 32] = Sha256::digest(bytes).into();
        FileOffer::new(FileName::new("a.txt").unwrap(), bytes.len() as u64, sha).unwrap()
    }

    async fn run(
        how: Helper,
        offer: FileOffer,
        sent: Vec<u8>,
        files: bool,
    ) -> (Result<String, String>, Vec<ToHelper>, Vec<u8>, Option<bool>) {
        let (ours, theirs) = tokio::io::duplex(1 << 20);
        let helpers = FakeHelpers {
            files,
            stream: Mutex::new(Some(ours)),
        };
        let fake = tokio::spawn(helper(theirs, how));
        let src = async move { Ok::<_, String>(std::io::Cursor::new(sent)) };
        let r = receive(&helpers, Consent::Ask, offer, src).await;
        let (got, data, end) = if files {
            fake.await.unwrap()
        } else {
            fake.abort();
            (Vec::new(), Vec::new(), None)
        };
        (r, got, data, end)
    }

    #[tokio::test]
    async fn a_file_goes_to_the_helper_and_comes_back_saved() {
        let bytes: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();
        let (r, got, data, end) = run(Helper::Saves, offer(&bytes), bytes.clone(), true).await;
        assert_eq!(r, Ok("a (1).txt".into()));
        assert_eq!(got[0], ToHelper::Consent(Consent::Ask));
        assert!(matches!(got[1], ToHelper::File { size: 200_000, .. }));
        assert_eq!(data, bytes);
        assert_eq!(end, Some(true));
    }

    #[tokio::test]
    async fn a_file_for_another_folder_names_it_to_the_helper() {
        let bytes = b"report".to_vec();
        let o = offer(&bytes).in_folder(Folder::Documents);
        let (r, got, data, end) = run(Helper::Saves, o, bytes.clone(), true).await;
        assert_eq!(r, Ok("a (1).txt".into()));
        assert_eq!(
            got[1],
            ToHelper::File {
                name: FileName::new("a.txt").unwrap(),
                size: 6,
                folder: Folder::Documents,
            }
        );
        assert_eq!((data, end), (bytes.clone(), Some(true)));
        // Device to device too.
        let sha: [u8; 32] = Sha256::digest(&bytes).into();
        let mut sent = bytes.clone();
        sent.extend(sha);
        let (r, got, _, _) = run_peer_in(sent, 6, Folder::Pictures).await;
        assert_eq!(r, Ok("a (1).txt".into()));
        assert!(
            matches!(
                got[1],
                ToHelper::File {
                    folder: Folder::Pictures,
                    ..
                }
            ),
            "{got:?}"
        );
    }

    #[tokio::test]
    async fn a_helper_before_folders_says_it_knows_only_downloads() {
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let old = tokio::spawn(folder_helper(theirs, false));
        let bytes = b"x".to_vec();
        let o = offer(&bytes).in_folder(Folder::Desktop);
        let src = async move { Ok::<_, String>(std::io::Cursor::new(bytes)) };
        let r = receive(&fake(ours), Consent::Allow, o, src).await;
        assert!(r.unwrap_err().contains("knows only Downloads"));
        old.await.unwrap();
    }

    #[tokio::test]
    async fn a_changed_file_is_not_kept() {
        let bytes = b"hello world".to_vec();
        let mut other = bytes.clone();
        other[0] = b'H';
        let (r, _, _, end) = run(Helper::Saves, offer(&bytes), other, true).await;
        assert!(r.unwrap_err().contains("sha256"));
        assert_eq!(end, Some(false));
    }

    #[tokio::test]
    async fn a_short_or_long_stream_is_not_kept() {
        let bytes = b"hello world".to_vec();
        let (r, _, _, end) = run(Helper::Saves, offer(&bytes), bytes[..5].to_vec(), true).await;
        assert!(r.unwrap_err().contains("ended after 5 of 11"));
        assert_eq!(end, Some(false));
        let mut long = bytes.clone();
        long.push(b'!');
        let (r, _, _, end) = run(Helper::Saves, offer(&bytes), long, true).await;
        assert!(r.unwrap_err().contains("more bytes"));
        assert_eq!(end, Some(false));
    }

    #[tokio::test]
    async fn the_helpers_reason_comes_back_and_no_byte_is_read() {
        let bytes = b"hello".to_vec();
        let (r, got, data, _) = run(Helper::RefusesAtStart, offer(&bytes), bytes, true).await;
        assert_eq!(r, Err("permission denied".into()));
        assert!(data.is_empty());
        assert_eq!(got.last(), Some(&ToHelper::FileEnd { ok: false }));
    }

    #[tokio::test]
    async fn a_helper_without_files_gets_no_stream() {
        let bytes = b"hello".to_vec();
        let (r, ..) = run(Helper::Saves, offer(&bytes), bytes, false).await;
        assert!(r.unwrap_err().contains("older"));
    }

    async fn run_peer(
        sent: Vec<u8>,
        size: u64,
    ) -> (Result<String, String>, Vec<ToHelper>, Vec<u8>, Option<bool>) {
        run_peer_in(sent, size, Folder::Downloads).await
    }

    async fn run_peer_in(
        sent: Vec<u8>,
        size: u64,
        folder: Folder,
    ) -> (Result<String, String>, Vec<ToHelper>, Vec<u8>, Option<bool>) {
        let (ours, theirs) = tokio::io::duplex(1 << 20);
        let helpers = FakeHelpers {
            files: true,
            stream: Mutex::new(Some(ours)),
        };
        let fake = tokio::spawn(helper(theirs, Helper::Saves));
        let name = FileName::new("a.txt").unwrap();
        let r = receive_peer(
            &helpers,
            Consent::Allow,
            name,
            size,
            folder,
            std::io::Cursor::new(sent),
        )
        .await;
        let (got, data, end) = fake.await.unwrap();
        (r, got, data, end)
    }

    #[tokio::test]
    async fn a_peer_file_reads_its_size_then_the_checksum_trailer() {
        let bytes: Vec<u8> = (0..150_000u32).map(|i| (i % 251) as u8).collect();
        let sha: [u8; 32] = Sha256::digest(&bytes).into();
        let mut sent = bytes.clone();
        sent.extend(sha);
        let (r, got, data, end) = run_peer(sent, bytes.len() as u64).await;
        assert_eq!(r, Ok("a (1).txt".into()));
        assert_eq!(got[0], ToHelper::Consent(Consent::Allow));
        assert_eq!(data, bytes, "the trailer is not part of the file");
        assert_eq!(end, Some(true));

        // A wrong trailer: the helper deletes what it wrote.
        let mut bad = bytes.clone();
        bad.extend([0u8; 32]);
        let (r, _, _, end) = run_peer(bad, bytes.len() as u64).await;
        assert!(r.unwrap_err().contains("sha256"));
        assert_eq!(end, Some(false));

        // No trailer at all.
        let (r, _, _, end) = run_peer(bytes.clone(), bytes.len() as u64).await;
        assert!(r.unwrap_err().contains("checksum"));
        assert_eq!(end, Some(false));
    }

    /// A helper that answers one `List` or `Get`: as a 1.9.0 helper (`new`), or as an older
    /// one, which knows neither folders nor pages.
    async fn folder_helper(side: tokio::io::DuplexStream, new: bool) -> Vec<ToHelper> {
        let (read, mut write) = tokio::io::split(side);
        let mut bodies = Bodies::new(read, Limit::PIPE);
        let mut got = Vec::new();
        while let Ok(Some(body)) = bodies.next().await {
            let Ok(msg) = ToHelper::decode(&body) else {
                break;
            };
            got.push(msg);
            let mut replies = Vec::new();
            match msg {
                ToHelper::Consent(_) => continue,
                _ if !new => replies.push(FromHelper::NotSaved {
                    reason: "expected a file, got Err(Malformed(\"desktop: trailing bytes\"))"
                        .into(),
                }),
                ToHelper::List { at: Some(at) } => replies.push(FromHelper::Page {
                    total: 41,
                    files: vec![FileEntry {
                        name: format!("{:?}-{}.txt", at.folder, at.page),
                        size: 2,
                        modified: 3,
                    }],
                }),
                ToHelper::Get { .. } => replies.push(FromHelper::Sending { size: 2 }),
                _ => {}
            }
            for r in replies {
                write_body(&mut write, &r.encode().unwrap(), Limit::PIPE)
                    .await
                    .unwrap();
            }
            if matches!(msg, ToHelper::Get { .. }) && new {
                write_body(&mut write, &encode_file_data(b"hi").unwrap(), Limit::PIPE)
                    .await
                    .unwrap();
            }
            break;
        }
        got
    }

    fn fake(ours: tokio::io::DuplexStream) -> FakeHelpers {
        FakeHelpers {
            files: true,
            stream: Mutex::new(Some(ours)),
        }
    }

    #[tokio::test]
    async fn a_page_of_a_folder_and_a_file_from_it_name_the_folder() {
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let h = tokio::spawn(folder_helper(theirs, true));
        let at = FolderPage::new(Folder::Pictures, 1).unwrap();
        let page = list_page(&fake(ours), Consent::Allow, at).await.unwrap();
        assert_eq!(page.folder, Folder::Pictures);
        assert_eq!((page.page, page.total), (1, 41));
        assert_eq!(page.files[0].name, "Pictures-1.txt");
        assert_eq!(h.await.unwrap()[1], ToHelper::List { at: Some(at) });

        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let h = tokio::spawn(folder_helper(theirs, true));
        let name = FileName::new("a.txt").unwrap();
        let mut out = Vec::new();
        let (size, sha) = get(&fake(ours), Consent::Allow, Folder::Desktop, name, &mut out)
            .await
            .unwrap();
        assert_eq!((size, out.as_slice()), (2, b"hi".as_slice()));
        assert_eq!(sha, <[u8; 32]>::from(Sha256::digest(b"hi")));
        assert_eq!(
            h.await.unwrap()[1],
            ToHelper::Get {
                name,
                folder: Folder::Desktop
            }
        );
    }

    #[tokio::test]
    async fn an_older_helper_is_named_as_such() {
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let h = tokio::spawn(folder_helper(theirs, false));
        let at = FolderPage::new(Folder::Documents, 0).unwrap();
        let why = list_page(&fake(ours), Consent::Allow, at)
            .await
            .unwrap_err();
        assert!(why.contains("older than the agent"), "{why}");
        h.await.unwrap();
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let h = tokio::spawn(folder_helper(theirs, false));
        let name = FileName::new("a.txt").unwrap();
        let why = get(
            &fake(ours),
            Consent::Allow,
            Folder::Documents,
            name,
            &mut Vec::new(),
        )
        .await
        .unwrap_err();
        assert!(why.contains("sign out and in"), "{why}");
        h.await.unwrap();
        // Any other reason comes back as it is.
        assert_eq!(older_helper("no space".into()), "no space");
    }
}
