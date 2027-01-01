//! A file that the owner uploads from the live page (`POST /v1/file`) for one device.
//!
//! The endpoint writes it to `uploads/<16 hex>.part` in the host's data folder while it hashes it.
//! The [`Upload`] travels with the call and the dial; when it is dropped (the dial ended, or the
//! bot refused it) the file is deleted and the account's upload slot is free again.

use crate::i18n::Lang;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

/// Uploads at once on this host.
pub const MAX_UPLOADS: usize = 2;
/// Slots that only the bot's owner may take: other accounts share the rest, so a slow upload
/// from a guest setup never keeps the owner waiting.
pub const OWNER_SLOTS: usize = 1;
const PART: &str = ".part";

/// Who uploads now: at most one upload per account, [`MAX_UPLOADS`] in all, and
/// [`OWNER_SLOTS`] of them kept for the owner ([`Slots::set_owner`]).
#[derive(Default)]
pub struct Slots {
    busy: Mutex<HashSet<i64>>,
    /// The Telegram account of the bot's own setup; 0 while nobody owns the bot.
    owner: AtomicI64,
}

/// Why an upload got no slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotRefused {
    /// The account uploads a file already.
    OneAtATime,
    /// All slots that this account may take are in use.
    Full,
    /// The slots' lock broke.
    Broken,
}

impl SlotRefused {
    pub fn text(self, l: Lang) -> &'static str {
        match self {
            Self::OneAtATime => ts!(
                l,
                "one file at a time: wait until the last one has arrived",
                "bir dəfəyə bir fayl göndərilir; əvvəlki fayl çatana qədər gözləyin",
                "по одному файлу за раз: подождите, пока придёт предыдущий",
            ),
            Self::Full => ts!(
                l,
                "the bot is receiving other files; try again in a few minutes",
                "bot indi başqa faylları qəbul edir; bir neçə dəqiqədən sonra yenidən cəhd edin",
                "бот сейчас принимает другие файлы; попробуйте через несколько минут",
            ),
            Self::Broken => "lock poisoned",
        }
    }
}

/// One account's upload slot; free again when dropped.
pub struct Slot {
    slots: Arc<Slots>,
    user: i64,
}

impl Slots {
    /// The account of the bot's own setup, whose slots no other account may take. None while
    /// nobody owns the bot. The main loop sets it each turn.
    pub fn set_owner(&self, owner: Option<i64>) {
        self.owner.store(owner.unwrap_or(0), Ordering::Relaxed);
    }

    /// Take the slot of `user`, or say why not.
    pub fn take(self: &Arc<Self>, user: i64) -> Result<Slot, SlotRefused> {
        let mut busy = self.busy.lock().map_err(|_| SlotRefused::Broken)?;
        if busy.contains(&user) {
            return Err(SlotRefused::OneAtATime);
        }
        let owner = self.owner.load(Ordering::Relaxed);
        let owner_uploads = usize::from(owner != 0 && busy.contains(&owner));
        let room = if owner != 0 && user == owner {
            MAX_UPLOADS
        } else {
            // Each other account has one at most (above); together they leave the owner's.
            MAX_UPLOADS - OWNER_SLOTS + owner_uploads
        };
        if busy.len() >= room {
            return Err(SlotRefused::Full);
        }
        busy.insert(user);
        Ok(Slot {
            slots: self.clone(),
            user,
        })
    }

    #[cfg(test)]
    fn count(&self) -> usize {
        self.busy.lock().map_or(0, |b| b.len())
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Ok(mut busy) = self.slots.busy.lock() {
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

    const OWNER: i64 = 1;

    fn owned() -> Arc<Slots> {
        let slots = Arc::new(Slots::default());
        slots.set_owner(Some(OWNER));
        slots
    }

    #[test]
    fn one_upload_per_account_and_two_in_all() {
        let slots = owned();
        let a = slots.take(OWNER).unwrap();
        assert_eq!(slots.take(OWNER).err(), Some(SlotRefused::OneAtATime));
        let b = slots.take(2).unwrap();
        assert_eq!(slots.take(2).err(), Some(SlotRefused::OneAtATime));
        assert_eq!(slots.take(3).err(), Some(SlotRefused::Full));
        drop(a);
        assert!(slots.take(OWNER).is_ok());
        drop(b);
        assert_eq!(slots.count(), 0);
    }

    #[test]
    fn other_accounts_never_take_the_owners_slot() {
        let slots = owned();
        // A guest's slow upload holds the one shared slot.
        let guest = slots.take(2).unwrap();
        assert_eq!(slots.take(3).err(), Some(SlotRefused::Full));
        // The owner still gets a slot at once, and then nobody else does.
        let owner = slots.take(OWNER).unwrap();
        assert_eq!(slots.take(3).err(), Some(SlotRefused::Full));
        // With the guest gone, the next guest gets the shared slot beside the owner's.
        drop(guest);
        let next = slots.take(3).unwrap();
        assert_eq!(slots.count(), MAX_UPLOADS);
        drop(owner);
        // The owner's slot stays the owner's while it is free.
        assert_eq!(slots.take(4).err(), Some(SlotRefused::Full));
        drop(next);
        assert!(slots.take(4).is_ok());
    }

    #[test]
    fn a_new_owner_gets_the_kept_slot() {
        let slots = owned();
        let _guest = slots.take(5).unwrap();
        assert_eq!(slots.take(6).err(), Some(SlotRefused::Full));
        // The bot is bound to account 6 now (rebind-owner).
        slots.set_owner(Some(6));
        let _owner = slots.take(6).unwrap();
        assert_eq!(slots.take(OWNER).err(), Some(SlotRefused::Full));
    }

    #[test]
    fn the_refusals_are_in_three_languages() {
        for why in [SlotRefused::OneAtATime, SlotRefused::Full] {
            let texts = [Lang::En, Lang::Az, Lang::Ru].map(|l| why.text(l));
            assert!(texts[0] != texts[1] && texts[1] != texts[2], "{texts:?}");
        }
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
