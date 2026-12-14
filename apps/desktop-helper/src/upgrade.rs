//! Replacing a running helper after an upgrade (ADR 0027 Progress, 2026-12-14).
//!
//! On Linux and macOS the helper starts at sign-in (XDG autostart, the LaunchAgent) and would
//! keep its old program until the next sign-in, while the upgraded agent may speak another pipe
//! protocol. So the helper notes its program file when it starts and looks at it again every
//! [`CHECK_EVERY`]. A package upgrade puts a new file there (a new inode, size or time); then the
//! helper exits with [`REPLACED`] as soon as no stream runs, and its starter runs the new
//! program: the autostart script starts it again for that exit code, launchd's `KeepAlive`
//! starts it again after any exit. A stream is never cut for this.
//!
//! Windows needs none of it: the agent starts the helpers, its setup stops the agent (which ends
//! them) before it replaces the files, and the new agent starts the new helpers.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

/// Exit status of a helper whose program file was replaced (`EX_TEMPFAIL`). The Linux autostart
/// script starts the helper again only for this status.
pub const REPLACED: u8 = 75;

/// How often the helper looks at its program file.
pub const CHECK_EVERY: Duration = Duration::from_secs(10);

/// What identifies one version of a file on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileId {
    pub dev: u64,
    pub ino: u64,
    pub len: u64,
    pub modified: Option<SystemTime>,
}

impl FileId {
    /// The file at `path` now, or `None` when it cannot be read (for example while it is gone).
    pub fn of(path: &Path) -> Option<FileId> {
        let meta = std::fs::metadata(path).ok()?;
        #[cfg(unix)]
        let (dev, ino) = {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino())
        };
        #[cfg(not(unix))]
        let (dev, ino) = (0, 0);
        Some(FileId {
            dev,
            ino,
            len: meta.len(),
            modified: meta.modified().ok(),
        })
    }
}

/// Whether the helper should exit now so that its starter runs the new program.
///
/// Only when the file it started from was known, a file is there again and it is another one,
/// and no stream runs. A missing file (the package was removed, or the name cannot be read) is
/// no reason: the removal stops the helper itself.
pub fn should_exit(started: Option<FileId>, now: Option<FileId>, streams: usize) -> bool {
    match (started, now) {
        (Some(started), Some(now)) => started != now && streams == 0,
        _ => false,
    }
}

/// The helper's program file, as it was when the helper started.
#[derive(Clone, Debug)]
pub struct Program {
    path: Option<PathBuf>,
    started: Option<FileId>,
    every: Duration,
}

impl Program {
    /// This process's program file. Not watched on Windows (see the module notes).
    pub fn current() -> Self {
        if cfg!(windows) {
            return Self::unwatched();
        }
        // On Linux the name is read from /proc/self/exe now, before any upgrade, so it has no
        // " (deleted)" suffix yet.
        match std::env::current_exe() {
            Ok(path) => Self::at(path, CHECK_EVERY),
            Err(_) => Self::unwatched(),
        }
    }

    /// The file at `path`, looked at every `every`.
    pub fn at(path: PathBuf, every: Duration) -> Self {
        let started = FileId::of(&path);
        Program {
            path: Some(path),
            started,
            every,
        }
    }

    /// No file: the helper is never replaced.
    pub fn unwatched() -> Self {
        Program {
            path: None,
            started: None,
            every: CHECK_EVERY,
        }
    }

    /// Returns once the file was replaced while no stream runs; never when it is not watched.
    pub async fn replaced(&self, streams: &Streams) {
        let Some(path) = &self.path else {
            return std::future::pending().await;
        };
        let mut tick = tokio::time::interval(self.every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            if should_exit(self.started, FileId::of(path), streams.active()) {
                return;
            }
        }
    }
}

/// The count of running streams. A stream counts from the `Open` that starts it (before its
/// thread runs) until its thread ends, the consent dialog included.
#[derive(Clone, Debug, Default)]
pub struct Streams(Arc<AtomicUsize>);

impl Streams {
    /// Count one stream until the guard is dropped.
    pub fn start(&self) -> StreamGuard {
        self.0.fetch_add(1, Ordering::SeqCst);
        StreamGuard(self.0.clone())
    }

    pub fn active(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

/// One running stream; dropping it ends the count.
#[derive(Debug)]
pub struct StreamGuard(Arc<AtomicUsize>);

impl Drop for StreamGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn id(ino: u64) -> Option<FileId> {
        Some(FileId {
            dev: 1,
            ino,
            len: 10,
            modified: None,
        })
    }

    #[test]
    fn the_decision() {
        // Same file: stay, with or without a stream.
        assert!(!should_exit(id(5), id(5), 0));
        assert!(!should_exit(id(5), id(5), 1));
        // Replaced: exit when idle, wait while a stream runs.
        assert!(should_exit(id(5), id(6), 0));
        assert!(!should_exit(id(5), id(6), 1));
        assert!(!should_exit(id(5), id(6), 2));
        // Gone or never known: stay.
        assert!(!should_exit(id(5), None, 0));
        assert!(!should_exit(None, id(6), 0));
        assert!(!should_exit(None, None, 0));
        // A new size or time alone also counts as another file.
        let mut other = id(5).unwrap();
        other.len = 11;
        assert!(should_exit(id(5), Some(other), 0));
        let mut other = id(5).unwrap();
        other.modified = Some(SystemTime::UNIX_EPOCH);
        assert!(should_exit(id(5), Some(other), 0));
    }

    #[test]
    fn stream_guards_count_until_dropped() {
        let streams = Streams::default();
        assert_eq!(streams.active(), 0);
        let a = streams.start();
        let b = streams.clone().start();
        assert_eq!(streams.active(), 2);
        drop(a);
        assert_eq!(streams.active(), 1);
        drop(b);
        assert_eq!(streams.active(), 0);
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("dmh-upg-{}", uuid_like()));
            std::fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn uuid_like() -> String {
        devicemesh_protocol::Uuid::new_v4().simple().to_string()
    }

    /// What a package manager does: write the new file next to the old one and rename it over.
    fn replace(path: &Path, content: &[u8]) {
        let new = path.with_extension("new");
        std::fs::write(&new, content).unwrap();
        std::fs::rename(&new, path).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_renamed_over_file_is_another_file_and_a_removed_one_is_none() {
        let dir = TempDir::new();
        let path = dir.0.join("helper");
        std::fs::write(&path, b"old").unwrap();
        let started = FileId::of(&path);
        assert!(started.is_some());
        assert_eq!(FileId::of(&path), started);
        // Same size and content, new inode: still another file.
        replace(&path, b"old");
        assert!(should_exit(started, FileId::of(&path), 0));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(FileId::of(&path), None);
    }

    #[tokio::test]
    async fn replaced_waits_for_the_file_and_for_the_streams() {
        let dir = TempDir::new();
        let path = dir.0.join("helper");
        std::fs::write(&path, b"old").unwrap();
        let program = Program::at(path.clone(), Duration::from_millis(20));
        let streams = Streams::default();
        let soon = Duration::from_millis(300);

        // Unchanged: it does not return.
        assert!(
            tokio::time::timeout(soon, program.replaced(&streams))
                .await
                .is_err()
        );
        // Replaced while a stream runs: it waits for the stream.
        let stream = streams.start();
        replace(&path, b"new program");
        assert!(
            tokio::time::timeout(soon, program.replaced(&streams))
                .await
                .is_err()
        );
        drop(stream);
        assert!(
            tokio::time::timeout(soon, program.replaced(&streams))
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn an_unwatched_program_is_never_replaced() {
        let streams = Streams::default();
        let program = Program::unwatched();
        let wait = program.replaced(&streams);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), wait)
                .await
                .is_err()
        );
    }

    #[test]
    fn the_current_program_is_watched_except_on_windows() {
        let program = Program::current();
        assert_eq!(program.path.is_some(), !cfg!(windows));
        if !cfg!(windows) {
            assert!(program.started.is_some());
        }
    }
}
