//! The portal restore token of the Wayland program (ADR 0028, "Consent on Wayland", threat T32).
//!
//! With `remote_desktop_consent = "allow"` the Wayland program asks the portal with
//! `persist_mode = 2` and keeps the restore token it gets, so that later sessions start without
//! the portal dialog. The token lets any process of the same user start a screen cast or remote
//! desktop session without a prompt, so it is kept like a secret:
//!
//! - In `$XDG_STATE_HOME/devicemesh/portal-token`, or `~/.local/state/devicemesh/portal-token`
//!   when `XDG_STATE_HOME` is unset, empty or not an absolute path (the XDG base directory rule
//!   for a relative path). No home folder: no file, and every session prompts. That file holds
//!   the `control` token; the `view` token is kept the same way in `portal-token-view` beside
//!   it ([`VIEW_FILE_NAME`]), because the portal keeps ScreenCast and RemoteDesktop grants apart.
//! - Folders this module creates get mode 0700 (the XDG rule). The `devicemesh` folder must be a
//!   real folder (not a link) owned by the user; a wider mode is set back to 0700 when a token is
//!   stored.
//! - The file is written to a new temporary file (mode 0600, `create_new`) in the same folder,
//!   flushed to disk and renamed over the old one, so a reader sees the old or the new token,
//!   never half of one.
//! - A file is read only when it is a regular file (not a link), owned by the user, with no
//!   group or other permission bits, in a folder that is the user's with no group or other
//!   permission bits, and when the opened file is the one that was checked (device and inode).
//!   Anything else is refused, and the caller deletes it ([`crate::wayland_consent`]).
//! - A token is 1 to [`MAX_TOKEN`] printable ASCII characters without spaces (the portal gives a
//!   UUID). Anything else is refused on read and never written.
//!
//! A token works once (ADR 0028, Context): every successful start returns a new one. So the
//! consent logic deletes the file before it passes the token to the portal and stores the new
//! one afterwards; with `ask` it deletes the file and never uses it.
//!
//! Where the ADR leaves a detail open this module takes the safer choice: the folder mode is
//! checked too, not only the file's; a file with any group or other bit (not only read) is
//! refused; a refused file is deleted rather than repaired; the user id is read from
//! `/proc/self` on Linux, and a process whose `/proc/self` is not its own (not dumpable) refuses
//! every file, so it prompts.
//!
//! The permission checks run on Unix only. Elsewhere the module only reads and writes the file:
//! the Wayland program runs on Linux, and the rest is built everywhere so its tests run in every
//! CI job.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// The file name in the state folder (the `control` token).
pub const FILE_NAME: &str = "portal-token";
/// The file of the `view` token, beside [`FILE_NAME`].
pub const VIEW_FILE_NAME: &str = "portal-token-view";
/// The folder under the XDG state folder.
pub const FOLDER: &str = "devicemesh";
/// Longest token accepted, in bytes. Portal tokens are UUIDs (36 bytes).
pub const MAX_TOKEN: usize = 256;

/// What a read of the token file found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Loaded {
    /// No file (or no folder).
    Missing,
    /// A token that passed every check.
    Token(String),
    /// A file is there but must not be used; the reason, for the log.
    Refused(String),
}

/// Where the token is kept. [`TokenFile`] is the real one; tests use fakes.
pub trait TokenStore: Send + Sync {
    fn load(&self) -> Loaded;
    /// Replace the stored token.
    fn store(&self, token: &str) -> Result<(), String>;
    /// Remove the stored token. No file is not an error.
    fn delete(&self) -> Result<(), String>;
}

/// The token file's path from the values of `XDG_STATE_HOME` and `HOME`.
pub fn path_from(state_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let absolute = |v: Option<OsString>| {
        v.map(PathBuf::from)
            .filter(|p| p.is_absolute() && !p.as_os_str().is_empty())
    };
    let state = match absolute(state_home) {
        Some(state) => state,
        None => absolute(home)?.join(".local").join("state"),
    };
    Some(state.join(FOLDER).join(FILE_NAME))
}

/// The token file's path for this process's environment.
pub fn default_path() -> Option<PathBuf> {
    path_from(std::env::var_os("XDG_STATE_HOME"), std::env::var_os("HOME"))
}

/// Whether `token` may be stored and passed to the portal.
pub fn valid(token: &str) -> bool {
    !token.is_empty() && token.len() <= MAX_TOKEN && token.bytes().all(|b| b.is_ascii_graphic())
}

/// The token in a user-only file (see the module notes).
#[derive(Clone, Debug)]
pub struct TokenFile {
    path: PathBuf,
    /// The user that must own the folder and the file.
    #[cfg(unix)]
    uid: u32,
}

impl TokenFile {
    /// The file at [`default_path`], owned by this process's user. `None` without a home folder
    /// or when the user id cannot be read.
    pub fn for_this_user() -> Option<Self> {
        Self::at(default_path()?).ok()
    }

    /// The file at `path`, owned by this process's user.
    pub fn at(path: PathBuf) -> io::Result<Self> {
        #[cfg(unix)]
        return Ok(Self::with_owner(path, own_uid()?));
        #[cfg(not(unix))]
        return Ok(Self { path });
    }

    /// The file at `path`, which must be owned by `uid`.
    #[cfg(unix)]
    pub fn with_owner(path: PathBuf, uid: u32) -> Self {
        Self { path, uid }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The file `name` in the same folder, with the same owner.
    pub fn beside(&self, name: &str) -> Self {
        let mut other = self.clone();
        other.path.set_file_name(name);
        other
    }

    fn folder(&self) -> io::Result<&Path> {
        self.path
            .parent()
            .ok_or_else(|| io::Error::other("the token path has no folder"))
    }

    fn read(&self) -> Result<Option<String>, String> {
        let folder = self.folder().map_err(|e| e.to_string())?;
        let checked = match fs::symlink_metadata(&self.path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{}: {e}", self.path.display())),
        };
        #[cfg(unix)]
        {
            let folder_meta =
                fs::symlink_metadata(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
            private_folder(&folder_meta, self.uid)
                .map_err(|e| format!("{}: {e}", folder.display()))?;
            private_file(&checked, self.uid)
                .map_err(|e| format!("{}: {e}", self.path.display()))?;
        }
        #[cfg(not(unix))]
        let _ = folder;
        if !checked.file_type().is_file() {
            return Err(format!("{}: not a regular file", self.path.display()));
        }
        let file = File::open(&self.path).map_err(|e| format!("{}: {e}", self.path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let opened = file
                .metadata()
                .map_err(|e| format!("{}: {e}", self.path.display()))?;
            if (opened.dev(), opened.ino()) != (checked.dev(), checked.ino()) {
                return Err(format!(
                    "{}: the file changed while it was read",
                    self.path.display()
                ));
            }
        }
        let mut text = String::new();
        file.take(MAX_TOKEN as u64 + 1)
            .read_to_string(&mut text)
            .map_err(|e| format!("{}: {e}", self.path.display()))?;
        if !valid(&text) {
            return Err(format!("{}: not a token", self.path.display()));
        }
        Ok(Some(text))
    }

    fn write(&self, token: &str) -> io::Result<()> {
        if !valid(token) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a token: 1 to 256 printable ASCII characters without spaces",
            ));
        }
        let folder = self.folder()?;
        make_folder(folder)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            let meta = fs::symlink_metadata(folder)?;
            if !meta.file_type().is_dir() || meta.uid() != self.uid {
                return Err(io::Error::other(format!(
                    "{} is not a folder of this user",
                    folder.display()
                )));
            }
            if meta.mode() & 0o777 != 0o700 {
                fs::set_permissions(folder, fs::Permissions::from_mode(0o700))?;
            }
        }
        let temp = folder.join(format!(
            ".{FILE_NAME}.{}",
            devicemesh_protocol::Uuid::new_v4().simple()
        ));
        let written = write_new(&temp, token).and_then(|()| fs::rename(&temp, &self.path));
        if written.is_err() {
            let _ = fs::remove_file(&temp);
        }
        written?;
        // The rename is on disk once the folder is (best effort: not every OS opens a folder).
        if let Ok(dir) = File::open(folder) {
            let _ = dir.sync_all();
        }
        Ok(())
    }
}

impl TokenStore for TokenFile {
    fn load(&self) -> Loaded {
        match self.read() {
            Ok(None) => Loaded::Missing,
            Ok(Some(token)) => Loaded::Token(token),
            Err(why) => Loaded::Refused(why),
        }
    }

    fn store(&self, token: &str) -> Result<(), String> {
        self.write(token)
            .map_err(|e| format!("{}: {e}", self.path.display()))
    }

    fn delete(&self) -> Result<(), String> {
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("{}: {e}", self.path.display())),
        }
    }
}

/// A new file with the token, mode 0600 on Unix, flushed to disk.
fn write_new(path: &Path, token: &str) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    #[cfg(unix)]
    {
        // The umask can only take bits away; set the mode exactly anyway.
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(token.as_bytes())?;
    file.sync_all()
}

/// The folder and any missing parents, each new one with mode 0700 on Unix.
fn make_folder(folder: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(folder)
}

/// The folder is a real folder of `uid` with no group or other permission bits.
#[cfg(unix)]
fn private_folder(meta: &fs::Metadata, uid: u32) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    if !meta.file_type().is_dir() {
        return Err("not a folder".into());
    }
    if meta.uid() != uid {
        return Err(format!("owned by user {}, not {uid}", meta.uid()));
    }
    if meta.mode() & 0o077 != 0 {
        return Err(format!(
            "mode {:o}: other users have access",
            meta.mode() & 0o777
        ));
    }
    Ok(())
}

/// The file is a regular file of `uid` with no group or other permission bits.
#[cfg(unix)]
fn private_file(meta: &fs::Metadata, uid: u32) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    if !meta.file_type().is_file() {
        return Err("not a regular file".into());
    }
    if meta.uid() != uid {
        return Err(format!("owned by user {}, not {uid}", meta.uid()));
    }
    if meta.mode() & 0o077 != 0 {
        return Err(format!(
            "mode {:o}: other users have access",
            meta.mode() & 0o777
        ));
    }
    Ok(())
}

/// This process's user id, without `unsafe`: on Linux the owner of `/proc/self` (the effective
/// user of a dumpable process); elsewhere the owner of a new file in the temporary folder.
#[cfg(unix)]
fn own_uid() -> io::Result<u32> {
    use std::os::unix::fs::MetadataExt;
    #[cfg(target_os = "linux")]
    return fs::metadata("/proc/self").map(|m| m.uid());
    #[cfg(not(target_os = "linux"))]
    {
        let probe = std::env::temp_dir().join(format!(
            ".devicemesh-uid-{}",
            devicemesh_protocol::Uuid::new_v4().simple()
        ));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)?;
        let uid = file.metadata().map(|m| m.uid());
        drop(file);
        let _ = fs::remove_file(&probe);
        uid
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "dmh-token-{}",
                devicemesh_protocol::Uuid::new_v4().simple()
            ));
            fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }

        /// A token file two folders below, so the module makes the folders.
        fn token_file(&self) -> TokenFile {
            TokenFile::at(self.0.join("state").join(FOLDER).join(FILE_NAME)).unwrap()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const TOKEN: &str = "0b5e4c1a-7e2b-4b8a-9a52-1f4f3c2d1e0a";

    // Unix only: the XDG folders are Unix paths, and on Windows "/s" is not absolute (no drive),
    // so `path_from` rightly refuses it there. The token file is used on Linux only.
    #[cfg(unix)]
    #[test]
    fn the_path_follows_the_xdg_state_folder() {
        let os = |s: &str| Some(OsString::from(s));
        assert_eq!(
            path_from(os("/s"), os("/home/u")),
            Some(PathBuf::from("/s/devicemesh/portal-token"))
        );
        // Unset, empty or relative XDG_STATE_HOME: ~/.local/state.
        for state in [None, os(""), os("rel/state")] {
            assert_eq!(
                path_from(state, os("/home/u")),
                Some(PathBuf::from(
                    "/home/u/.local/state/devicemesh/portal-token"
                ))
            );
        }
        // No usable home: no file.
        assert_eq!(path_from(None, None), None);
        assert_eq!(path_from(None, os("")), None);
        assert_eq!(path_from(os("x"), os("home")), None);
    }

    #[test]
    fn the_view_token_is_kept_beside_the_control_token() {
        let control = TokenFile::at(PathBuf::from("/s/devicemesh/portal-token")).unwrap();
        let view = control.beside(VIEW_FILE_NAME);
        assert_eq!(view.path(), Path::new("/s/devicemesh/portal-token-view"));
        assert_eq!(control.path(), Path::new("/s/devicemesh/portal-token"));
    }

    #[test]
    fn tokens_are_short_printable_words() {
        assert!(valid(TOKEN));
        assert!(valid(&"a".repeat(MAX_TOKEN)));
        assert!(!valid(""));
        assert!(!valid(&"a".repeat(MAX_TOKEN + 1)));
        assert!(!valid("two words"));
        assert!(!valid("line\n"));
        assert!(!valid("tök"));
    }

    #[test]
    fn store_load_replace_and_delete() {
        let dir = TempDir::new();
        let file = dir.token_file();
        assert_eq!(file.load(), Loaded::Missing);
        assert_eq!(file.delete(), Ok(()));
        file.store(TOKEN).unwrap();
        assert_eq!(file.load(), Loaded::Token(TOKEN.into()));
        file.store("second").unwrap();
        assert_eq!(file.load(), Loaded::Token("second".into()));
        // Only the token file is left: no temporary file.
        let names: Vec<_> = fs::read_dir(file.path().parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![OsString::from(FILE_NAME)]);
        file.delete().unwrap();
        assert_eq!(file.load(), Loaded::Missing);
        assert_eq!(file.delete(), Ok(()));
    }

    #[test]
    fn bad_tokens_are_not_written_and_bad_files_not_read() {
        let dir = TempDir::new();
        let file = dir.token_file();
        assert!(file.store("two words").is_err());
        assert!(file.store("").is_err());
        assert_eq!(file.load(), Loaded::Missing);
        file.store(TOKEN).unwrap();
        for bad in ["", "a b", &"x".repeat(MAX_TOKEN + 1)] {
            fs::write(file.path(), bad).unwrap();
            assert!(
                matches!(file.load(), Loaded::Refused(_)),
                "{bad:?} must be refused"
            );
        }
    }

    #[cfg(unix)]
    mod unix {
        use super::*;
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        fn mode(path: &Path) -> u32 {
            fs::symlink_metadata(path).unwrap().mode() & 0o777
        }

        fn chmod(path: &Path, mode: u32) {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        }

        #[test]
        fn the_file_is_0600_and_new_folders_0700() {
            let dir = TempDir::new();
            let file = dir.token_file();
            file.store(TOKEN).unwrap();
            assert_eq!(mode(file.path()), 0o600);
            let folder = file.path().parent().unwrap();
            assert_eq!(mode(folder), 0o700);
            assert_eq!(mode(folder.parent().unwrap()), 0o700);
            assert_eq!(fs::metadata(file.path()).unwrap().uid(), own_uid().unwrap());
        }

        #[test]
        fn the_user_id_is_this_processs() {
            // The owner of a file this process makes.
            let dir = TempDir::new();
            let probe = dir.0.join("probe");
            fs::write(&probe, b"").unwrap();
            assert_eq!(own_uid().unwrap(), fs::metadata(&probe).unwrap().uid());
        }

        #[test]
        fn a_file_others_can_read_or_write_is_refused() {
            let dir = TempDir::new();
            let file = dir.token_file();
            file.store(TOKEN).unwrap();
            for wide in [0o640, 0o604, 0o620, 0o602, 0o610, 0o601] {
                chmod(file.path(), wide);
                assert!(
                    matches!(file.load(), Loaded::Refused(_)),
                    "mode {wide:o} must be refused"
                );
            }
            chmod(file.path(), 0o400);
            assert_eq!(file.load(), Loaded::Token(TOKEN.into()));
        }

        #[test]
        fn a_file_of_another_user_is_refused() {
            let dir = TempDir::new();
            let mine = dir.token_file();
            mine.store(TOKEN).unwrap();
            let other = TokenFile::with_owner(mine.path().to_owned(), own_uid().unwrap() + 1);
            assert!(matches!(other.load(), Loaded::Refused(_)));
            // Nor does it write into a folder that is not that user's.
            assert!(other.store(TOKEN).is_err());
            assert_eq!(mine.load(), Loaded::Token(TOKEN.into()));
        }

        #[test]
        fn a_folder_others_can_open_is_refused_and_tightened_on_store() {
            let dir = TempDir::new();
            let file = dir.token_file();
            file.store(TOKEN).unwrap();
            let folder = file.path().parent().unwrap().to_owned();
            chmod(&folder, 0o755);
            assert!(matches!(file.load(), Loaded::Refused(_)));
            file.store("new").unwrap();
            assert_eq!(mode(&folder), 0o700);
            assert_eq!(file.load(), Loaded::Token("new".into()));
        }

        #[test]
        fn links_are_refused() {
            let dir = TempDir::new();
            let file = dir.token_file();
            file.store(TOKEN).unwrap();
            // A link in place of the file, to a private file with a token.
            let target = dir.0.join("elsewhere");
            fs::write(&target, TOKEN).unwrap();
            chmod(&target, 0o600);
            fs::remove_file(file.path()).unwrap();
            std::os::unix::fs::symlink(&target, file.path()).unwrap();
            assert!(matches!(file.load(), Loaded::Refused(_)));
            // Deleting removes the link, not its target.
            file.delete().unwrap();
            assert!(target.exists());
            // A link in place of the folder.
            let real = dir.0.join("real");
            fs::create_dir(&real).unwrap();
            chmod(&real, 0o700);
            let linked = dir.0.join("linked");
            std::os::unix::fs::symlink(&real, &linked).unwrap();
            let file = TokenFile::at(linked.join(FILE_NAME)).unwrap();
            fs::write(real.join(FILE_NAME), TOKEN).unwrap();
            chmod(&real.join(FILE_NAME), 0o600);
            assert!(matches!(file.load(), Loaded::Refused(_)));
            assert!(file.store(TOKEN).is_err());
        }

        #[test]
        fn a_folder_in_place_of_the_file_is_refused() {
            let dir = TempDir::new();
            let file = dir.token_file();
            fs::create_dir_all(file.path()).unwrap();
            chmod(file.path().parent().unwrap(), 0o700);
            assert!(matches!(file.load(), Loaded::Refused(_)));
        }
    }
}
