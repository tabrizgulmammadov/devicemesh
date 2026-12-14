#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_store::log::to_file;
use devicemesh_store::log_line;

// One test only: the log sink is global to the process.
#[test]
fn the_service_log_moves_to_dot_1_before_it_passes_the_cap_and_keeps_one_old_file() {
    let dir = std::env::temp_dir().join(format!("dm-log-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("service.log");
    let old = dir.join("service.log.1");
    // Lines are about 30 bytes: "<13-digit ms> line NN xxxxxxxxx\n".
    let max = 100;
    to_file(path.clone(), max).unwrap();
    for n in 0..20 {
        log_line!("line {n:02} xxxxxxxxx");
    }
    let now = std::fs::read_to_string(&path).unwrap();
    let before = std::fs::read_to_string(&old).unwrap();
    assert!(now.len() as u64 <= max, "{now}");
    assert!(before.len() as u64 <= max, "{before}");
    assert!(now.ends_with("line 19 xxxxxxxxx\n"), "{now}");
    // The old file holds the lines just before the current file, in order.
    let last_old: u32 = before.lines().last().unwrap()[19..21].parse().unwrap();
    let first_now: u32 = now.lines().next().unwrap()[19..21].parse().unwrap();
    assert_eq!(last_old + 1, first_now);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    // Each line starts with a millisecond Unix time.
    assert!(now.lines().all(|l| l[..13].parse::<u64>().is_ok()), "{now}");

    // A line longer than the cap still gets written, alone in a new file.
    let long = "y".repeat(150);
    log_line!("{long}");
    let now = std::fs::read_to_string(&path).unwrap();
    assert_eq!(now.lines().count(), 1);
    assert!(now.contains(&long));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(&old), 0o600);
    }

    // A restart appends to the file that is there.
    to_file(path.clone(), max).unwrap();
    log_line!("after restart");
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .ends_with("after restart\n")
    );
}
