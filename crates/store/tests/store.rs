#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_store::*;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Rec {
    n: u32,
}

fn temp_dir() -> PathBuf {
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "dm-store-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn crc32_matches_the_standard_check_value() {
    assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    assert_eq!(crc32(b""), 0);
}

#[test]
fn state_round_trip_and_backup_of_previous_version() {
    let p = temp_dir().join("state.json");
    assert_eq!(load_json::<Rec>(&p).unwrap(), Loaded::Missing);
    save_json(&p, &Rec { n: 1 }).unwrap();
    save_json(&p, &Rec { n: 2 }).unwrap();
    assert_eq!(load_json::<Rec>(&p).unwrap(), Loaded::Primary(Rec { n: 2 }));
    fs::write(&p, b"{ broken").unwrap();
    assert_eq!(load_json::<Rec>(&p).unwrap(), Loaded::Backup(Rec { n: 1 }));
}

#[test]
fn crash_between_the_two_renames_falls_back_to_backup() {
    let p = temp_dir().join("state.json");
    save_json(&p, &Rec { n: 1 }).unwrap();
    save_json(&p, &Rec { n: 2 }).unwrap();
    fs::remove_file(&p).unwrap();
    assert_eq!(load_json::<Rec>(&p).unwrap(), Loaded::Backup(Rec { n: 1 }));
}

#[test]
fn both_state_files_damaged_is_reported_not_hidden() {
    let p = temp_dir().join("state.json");
    save_json(&p, &Rec { n: 1 }).unwrap();
    save_json(&p, &Rec { n: 2 }).unwrap();
    fs::write(&p, b"x").unwrap();
    fs::write(p.with_extension("json.bak"), b"y").unwrap();
    assert_eq!(load_json::<Rec>(&p).unwrap(), Loaded::Corrupt);
}

#[test]
fn journal_keeps_records_across_reopen() {
    let p = temp_dir().join("journal.jsonl");
    let (mut j, recs) = Journal::open::<Rec>(&p).unwrap();
    assert!(recs.is_empty());
    j.append(&Rec { n: 1 }).unwrap();
    j.append(&Rec { n: 2 }).unwrap();
    drop(j);
    let (_, recs) = Journal::open::<Rec>(&p).unwrap();
    assert_eq!(recs, vec![Rec { n: 1 }, Rec { n: 2 }]);
}

#[test]
fn torn_last_line_is_cut_and_earlier_records_stay() {
    let p = temp_dir().join("journal.jsonl");
    let (mut j, _) = Journal::open::<Rec>(&p).unwrap();
    j.append(&Rec { n: 1 }).unwrap();
    drop(j);
    fs::OpenOptions::new()
        .append(true)
        .open(&p)
        .unwrap()
        .write_all(b"1234abcd {\"n\":")
        .unwrap();
    let (mut j, recs) = Journal::open::<Rec>(&p).unwrap();
    assert_eq!(recs, vec![Rec { n: 1 }]);
    j.append(&Rec { n: 3 }).unwrap();
    drop(j);
    let (_, recs) = Journal::open::<Rec>(&p).unwrap();
    assert_eq!(recs, vec![Rec { n: 1 }, Rec { n: 3 }]);
}

#[test]
fn last_line_with_bad_crc_is_cut() {
    let p = temp_dir().join("journal.jsonl");
    let (mut j, _) = Journal::open::<Rec>(&p).unwrap();
    j.append(&Rec { n: 1 }).unwrap();
    j.append(&Rec { n: 2 }).unwrap();
    drop(j);
    let text = fs::read_to_string(&p)
        .unwrap()
        .replace("{\"n\":2}", "{\"n\":9}");
    fs::write(&p, text).unwrap();
    let (_, recs) = Journal::open::<Rec>(&p).unwrap();
    assert_eq!(recs, vec![Rec { n: 1 }]);
}

#[test]
fn damaged_line_in_the_middle_is_an_error() {
    let p = temp_dir().join("journal.jsonl");
    let (mut j, _) = Journal::open::<Rec>(&p).unwrap();
    for n in 1..=3 {
        j.append(&Rec { n }).unwrap();
    }
    drop(j);
    let text = fs::read_to_string(&p)
        .unwrap()
        .replace("{\"n\":2}", "{\"n\":9}");
    fs::write(&p, text).unwrap();
    assert!(matches!(
        Journal::open::<Rec>(&p),
        Err(StoreError::Corrupt { line: 2, .. })
    ));
}

/// A journal of records 1 to `n` whose line `bad` has a wrong CRC.
fn damaged_journal(n: u32, bad: u32) -> (PathBuf, Vec<u8>) {
    let p = temp_dir().join("ops.jsonl");
    let (mut j, _) = Journal::open::<Rec>(&p).unwrap();
    for n in 1..=n {
        j.append(&Rec { n }).unwrap();
    }
    drop(j);
    let text = fs::read_to_string(&p)
        .unwrap()
        .replace(&format!("{{\"n\":{bad}}}"), "{\"n\":99}");
    fs::write(&p, &text).unwrap();
    (p, text.into_bytes())
}

#[test]
fn a_damaged_middle_line_is_set_aside_and_every_good_record_stays() {
    let (p, before) = damaged_journal(5, 2);
    let (mut j, recs, aside) = Journal::open_setting_aside::<Rec>(&p, 1_000).unwrap();
    assert_eq!(recs, [1, 3, 4, 5].map(|n| Rec { n }));
    let aside = aside.unwrap();
    assert_eq!(aside.moved_to, p.with_extension("jsonl.damaged-1000"));
    assert_eq!((aside.line, aside.dropped, aside.kept), (2, 1, 4));
    assert_eq!(
        fs::read(&aside.moved_to).unwrap(),
        before,
        "moved unchanged"
    );
    assert!(!p.with_extension("jsonl.new").exists());
    // The new journal is whole: the strict open reads it, and appends follow the good lines.
    j.append(&Rec { n: 6 }).unwrap();
    drop(j);
    assert_eq!(read(&p), [1, 3, 4, 5, 6].map(|n| Rec { n }));
    let (_, _, again) = Journal::open_setting_aside::<Rec>(&p, 2_000).unwrap();
    assert_eq!(again, None, "nothing more to set aside");
    assert_eq!(set_aside_files(&p).unwrap(), [aside.moved_to]);
}

#[test]
fn only_the_three_newest_damaged_files_stay_and_a_second_in_the_same_millisecond_gets_a_new_name() {
    let (p, _) = damaged_journal(3, 2);
    let dir = p.parent().unwrap().to_owned();
    // Another journal's damaged file in the same folder is not counted.
    fs::write(dir.join("outbox.jsonl.damaged-1"), b"x").unwrap();
    for round in 0..5u64 {
        if round > 0 {
            let good = fs::read_to_string(&p).unwrap();
            fs::write(&p, format!("00000000 {{\"n\":1}}\n{good}")).unwrap();
        }
        let at = if round == 4 { 13 } else { 10 + round };
        let (_, _, aside) = Journal::open_setting_aside::<Rec>(&p, at).unwrap();
        assert!(aside.is_some(), "round {round}");
    }
    let names: Vec<String> = set_aside_files(&p)
        .unwrap()
        .iter()
        .map(|f| f.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names,
        [
            "ops.jsonl.damaged-12",
            "ops.jsonl.damaged-13",
            "ops.jsonl.damaged-14"
        ]
    );
    assert!(dir.join("outbox.jsonl.damaged-1").exists());
}

#[test]
fn a_torn_last_line_is_still_only_cut_off() {
    let p = temp_dir().join("ops.jsonl");
    let (mut j, _) = Journal::open::<Rec>(&p).unwrap();
    j.append(&Rec { n: 1 }).unwrap();
    drop(j);
    let mut f = fs::OpenOptions::new().append(true).open(&p).unwrap();
    f.write_all(b"0badf00d {\"n\":").unwrap();
    drop(f);
    let (_, recs, aside) = Journal::open_setting_aside::<Rec>(&p, 5).unwrap();
    assert_eq!((recs, aside), (vec![Rec { n: 1 }], None));
    assert!(set_aside_files(&p).unwrap().is_empty());
    assert_eq!(read(&p), [Rec { n: 1 }]);
}

#[test]
fn a_crash_while_setting_aside_leaves_one_whole_journal() {
    // Cut after the good lines were written and before the damaged file moved: done again.
    let (p, before) = damaged_journal(3, 2);
    let new = p.with_extension("jsonl.new");
    fs::write(&new, b"00000000 {\"n\":").unwrap();
    let (_, recs, aside) = Journal::open_setting_aside::<Rec>(&p, 7).unwrap();
    assert_eq!(recs, [Rec { n: 1 }, Rec { n: 3 }]);
    assert_eq!(fs::read(aside.unwrap().moved_to).unwrap(), before);

    // Cut after the damaged file moved: the good lines take the journal's place.
    let (p, _) = damaged_journal(3, 2);
    let (_, _, aside) = Journal::open_setting_aside::<Rec>(&p, 7).unwrap();
    let new = p.with_extension("jsonl.new");
    fs::rename(&p, &new).unwrap();
    assert_eq!(read(&p), [Rec { n: 1 }, Rec { n: 3 }]);
    assert!(!new.exists() && aside.unwrap().moved_to.exists());
}

fn read(p: &std::path::Path) -> Vec<Rec> {
    Journal::open::<Rec>(p).unwrap().1
}

#[test]
fn rotation_starts_with_the_snapshot_and_keeps_two_old_files() {
    let p = temp_dir().join("ops.jsonl");
    let (mut j, _) = Journal::open::<Rec>(&p).unwrap();
    for round in 1..=3u32 {
        j.append(&Rec { n: round * 10 }).unwrap();
        j.rotate(&[Rec { n: round }]).unwrap();
        j.append(&Rec { n: round * 10 + 1 }).unwrap();
    }
    assert_eq!(read(&p), [Rec { n: 3 }, Rec { n: 31 }]);
    let old = |s: &str| read(&p.with_extension(format!("jsonl.{s}")));
    assert_eq!(old("1"), [Rec { n: 2 }, Rec { n: 21 }, Rec { n: 30 }]);
    assert_eq!(old("2"), [Rec { n: 1 }, Rec { n: 11 }, Rec { n: 20 }]);
    assert!(!p.with_extension("jsonl.3").exists());
    assert!(!j.is_full().unwrap());
}

#[test]
fn crash_during_rotation_keeps_one_complete_journal() {
    let dir = temp_dir();
    let p = dir.join("ops.jsonl");
    let new = dir.join("ops.jsonl.new");
    let (mut j, _) = Journal::open::<Rec>(&p).unwrap();
    j.append(&Rec { n: 1 }).unwrap();
    drop(j);

    // Cut before the renames: the half-written new file goes, the journal stays.
    fs::write(&new, b"00000000 {\"n\":").unwrap();
    assert_eq!(read(&p), [Rec { n: 1 }]);
    assert!(!new.exists());

    // Cut after the journal became `.1`: the complete new file takes its place.
    let (mut j, _) = Journal::open::<Rec>(&p).unwrap();
    j.rotate(&[Rec { n: 9 }]).unwrap();
    drop(j);
    fs::rename(&p, &new).unwrap();
    assert_eq!(read(&p), [Rec { n: 9 }]);
    assert!(!new.exists());
}

#[test]
fn a_secret_write_leaves_no_backup_copy() {
    let p = temp_dir().join("secret");
    save_secret_json(&p, &Rec { n: 1 }).unwrap();
    save_secret_json(&p, &Rec { n: 2 }).unwrap();
    assert!(!PathBuf::from(format!("{}.bak", p.display())).exists());
    assert_eq!(load_json::<Rec>(&p).unwrap(), Loaded::Primary(Rec { n: 2 }));
}

#[cfg(unix)]
fn mode(p: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::symlink_metadata(p).unwrap().permissions().mode() & 0o777
}

#[cfg(unix)]
#[test]
fn a_state_write_is_0600_even_over_a_left_tmp_file_and_does_not_follow_a_link() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir();
    let p = dir.join("state.json");
    let tmp = dir.join("state.json.tmp");
    fs::write(&tmp, "old").unwrap();
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644)).unwrap();
    save_json(&p, &Rec { n: 1 }).unwrap();
    assert_eq!(mode(&p), 0o600);

    let other = dir.join("other.txt");
    fs::write(&other, "keep").unwrap();
    std::os::unix::fs::symlink(&other, &tmp).unwrap();
    save_json(&p, &Rec { n: 2 }).unwrap();
    assert_eq!(fs::read_to_string(&other).unwrap(), "keep");
    assert_eq!(load_json::<Rec>(&p).unwrap(), Loaded::Primary(Rec { n: 2 }));
    assert_eq!(mode(&p), 0o600);
}

#[cfg(unix)]
#[test]
fn a_journal_is_0600_also_when_an_older_version_made_it_readable() {
    use std::os::unix::fs::PermissionsExt;
    let p = temp_dir().join("journal.jsonl");
    drop(Journal::open::<Rec>(&p).unwrap());
    assert_eq!(mode(&p), 0o600);
    fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
    drop(Journal::open::<Rec>(&p).unwrap());
    assert_eq!(mode(&p), 0o600);
}
