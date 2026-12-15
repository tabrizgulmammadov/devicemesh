//! A full disk (ENOSPC) during the store's writes, on a real small tmpfs (ADR 0008).
//! Needs Linux and root for `mount`, so the tests are ignored by default. Run them with
//! `cargo test -p devicemesh-store --test disk_full -- --ignored` as root.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_store::*;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard};

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Rec {
    n: u32,
    pad: String,
}

fn rec(n: u32) -> Rec {
    Rec {
        n,
        pad: "x".repeat(100),
    }
}

/// A 256 KiB tmpfs, unmounted on drop. One at a time: with the tests in parallel, a write after
/// the filler was removed at times still got "No space left" (kernel 6.18; cause not verified).
struct Tmpfs(PathBuf, #[allow(dead_code)] MutexGuard<'static, ()>);

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

impl Tmpfs {
    fn new(tag: &str) -> Self {
        let guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("dm-full-{tag}-{}", std::process::id()));
        let _ = Command::new("umount").arg(&dir).status();
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let ok = Command::new("mount")
            .args(["-t", "tmpfs", "-o", "size=256k", "tmpfs"])
            .arg(&dir)
            .status()
            .unwrap()
            .success();
        assert!(ok, "mount needs root");
        Self(dir, guard)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// Fill every free block. Removing the returned file frees them again.
    fn fill(&self) -> PathBuf {
        let p = self.path("filler");
        let mut f = fs::File::create(&p).unwrap();
        let block = [0u8; 4096];
        while f.write_all(&block).is_ok() {}
        let probe = fs::write(self.path("probe"), [1u8; 4096]);
        assert!(probe.is_err(), "the disk is not full");
        let _ = fs::remove_file(self.path("probe"));
        p
    }
}

impl Drop for Tmpfs {
    fn drop(&mut self) {
        let _ = Command::new("umount").arg(&self.0).status();
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn len(p: &Path) -> u64 {
    fs::metadata(p).unwrap().len()
}

#[test]
#[ignore = "needs root: mounts a tmpfs"]
fn a_journal_append_on_a_full_disk_leaves_no_partial_line() {
    let fs_ = Tmpfs::new("append");
    let p = fs_.path("journal.jsonl");
    let (mut j, _) = Journal::open::<Rec>(&p).unwrap();
    j.append(&rec(0)).unwrap();
    let line = len(&p);
    // Records until the next one crosses a 4 KiB block: its first part fits in the
    // block the file already has, the rest needs a new block, which a full disk refuses.
    let mut n = 1;
    while len(&p) % 4096 + line <= 4096 {
        j.append(&rec(n)).unwrap();
        n += 1;
    }
    let before = len(&p);
    let filler = fs_.fill();

    assert!(j.append(&rec(999)).is_err(), "the disk is full");
    assert_eq!(len(&p), before, "no part of the refused line stays");

    // Space comes back (logs rotated): the next record follows the last good one.
    fs::remove_file(filler).unwrap();
    j.append(&rec(1000)).unwrap();
    drop(j);
    let (_, recs) = Journal::open::<Rec>(&p).unwrap();
    let ns: Vec<u32> = recs.iter().map(|r| r.n).collect();
    let mut expected: Vec<u32> = (0..n).collect();
    expected.push(1000);
    assert_eq!(ns, expected);
}

#[test]
#[ignore = "needs root: mounts a tmpfs"]
fn a_state_write_on_a_full_disk_keeps_the_last_good_file() {
    let fs_ = Tmpfs::new("state");
    let p = fs_.path("state.json");
    save_json(&p, &rec(1)).unwrap();
    let filler = fs_.fill();

    assert!(save_json(&p, &rec(2)).is_err(), "the disk is full");
    assert_eq!(load_json::<Rec>(&p).unwrap(), Loaded::Primary(rec(1)));

    fs::remove_file(filler).unwrap();
    save_json(&p, &rec(3)).unwrap();
    assert_eq!(load_json::<Rec>(&p).unwrap(), Loaded::Primary(rec(3)));
    assert!(!fs_.path("state.json.tmp").exists());
}

#[test]
#[ignore = "needs root: mounts a tmpfs"]
fn a_journal_rotation_on_a_full_disk_keeps_the_current_journal() {
    let fs_ = Tmpfs::new("rotate");
    let p = fs_.path("journal.jsonl");
    let (mut j, _) = Journal::open::<Rec>(&p).unwrap();
    for n in 0..3 {
        j.append(&rec(n)).unwrap();
    }
    let filler = fs_.fill();

    assert!(j.rotate(&[rec(100)]).is_err(), "the disk is full");
    drop(j);
    let (_, recs) = Journal::open::<Rec>(&p).unwrap();
    assert_eq!(recs, vec![rec(0), rec(1), rec(2)]);
    assert!(!fs_.path("journal.jsonl.new").exists());

    fs::remove_file(filler).unwrap();
    let (mut j, _) = Journal::open::<Rec>(&p).unwrap();
    j.rotate(&[rec(100)]).unwrap();
    drop(j);
    let (_, recs) = Journal::open::<Rec>(&p).unwrap();
    assert_eq!(recs, vec![rec(100)]);
}
