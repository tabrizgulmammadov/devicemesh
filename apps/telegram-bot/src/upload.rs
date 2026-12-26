//! A file that the owner uploads from the live page (`POST /v1/file`) for one device.
//!
//! The endpoint writes it to `uploads/<16 hex>.part` in the host's data folder while it hashes it.
//! The [`Upload`] travels with the call and the dial; when it is dropped (the dial ended, or the
//! bot refused it) the file is deleted and the account's upload slot is free again.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Uploads at once on this host.
pub const MAX_UPLOADS: usize = 2;
const PART: &str = ".part";

/// Who uploads now: at most one upload per account and [`MAX_UPLOADS`] in all.
#[derive(Default)]
pub struct Slots(Mutex<HashSet<i64>>);

/// One account's upload slot; free again when dropped.
pub struct Slot {
    slots: Arc<Slots>,
    user: i64,
}

impl Slots {
    /// Take the slot of `user`, or say why not.
    pub fn take(self: &Arc<Self>, user: i64) -> Result<Slot, &'static str> {
        let mut busy = self.0.lock().map_err(|_| "lock poisoned")?;
        if busy.contains(&user) {
            return Err("one file at a time: wait until the last one has arrived");
        }
        if busy.len() >= MAX_UPLOADS {
            return Err("the bot is receiving other files; try again in a few minutes");
        }
        busy.insert(user);
        Ok(Slot {
            slots: self.clone(),
            user,
        })
    }

    #[cfg(test)]
    fn count(&self) -> usize {
        self.0.lock().map_or(0, |b| b.len())
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Ok(mut busy) = self.slots.0.lock() {
            busy.remove(&self.user);
        }
    }
}

/// The uploaded file on the bot's disk. Dropping it deletes the file and frees the slot.
pub struct Upload {
    path: PathBuf,
    _slot: Slot,
}

impl Upload {
    /// A new empty file in `dir` (made 0700 if missing), opened for writing.
    pub fn create(dir: &Path, slot: Slot) -> std::io::Result<(Self, std::fs::File)> {
        make_dir(dir)?;
        let id: [u8; 8] = devicemesh_protocol::random_bytes()
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        let hex: String = id.iter().map(|b| format!("{b:02x}")).collect();
        let path = dir.join(format!("{hex}{PART}"));
        let mut open = std::fs::OpenOptions::new();
        open.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
        let file = open.open(&path)?;
        Ok((Self { path, _slot: slot }, file))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Upload {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl std::fmt::Debug for Upload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Upload({})", self.path.display())
    }
}

fn make_dir(dir: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)
}

/// Delete what a stopped bot left in `dir`.
pub fn clean(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        if e.file_name().to_string_lossy().ends_with(PART) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn one_upload_per_account_and_two_in_all() {
        let slots = Arc::new(Slots::default());
        let a = slots.take(1).unwrap();
        assert!(slots.take(1).is_err());
        let b = slots.take(2).unwrap();
        assert!(slots.take(3).is_err());
        drop(a);
        assert!(slots.take(1).is_ok());
        drop(b);
        assert_eq!(slots.count(), 0);
    }

    #[test]
    fn a_dropped_upload_deletes_its_file_and_frees_the_slot() {
        let slots = Arc::new(Slots::default());
        let id: [u8; 8] = devicemesh_protocol::random_bytes().unwrap();
        let dir = std::env::temp_dir().join(format!("dm-up-{}", id[0] as u32 * 256 + id[1] as u32));
        let (up, mut f) = Upload::create(&dir, slots.take(7).unwrap()).unwrap();
        std::io::Write::write_all(&mut f, b"abc").unwrap();
        let path = up.path().to_path_buf();
        assert!(path.exists());
        drop(f);
        drop(up);
        assert!(!path.exists());
        assert_eq!(slots.count(), 0);
        std::fs::write(dir.join("old.part"), b"x").unwrap();
        std::fs::write(dir.join("keep.txt"), b"x").unwrap();
        clean(&dir);
        assert!(!dir.join("old.part").exists());
        assert!(dir.join("keep.txt").exists());
    }
}
