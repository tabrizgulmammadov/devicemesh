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
