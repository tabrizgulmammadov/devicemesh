#![allow(clippy::unwrap_used, clippy::expect_used)]

//! `run` with DEVICEMESH_LOG_FILE (the macOS LaunchDaemon) writes its log lines to that file, with a
//! millisecond time in front, and nothing to stderr (ADR 0016).

use std::process::Command;

#[test]
fn run_writes_its_log_to_the_file_the_environment_names() {
    let dir = std::env::temp_dir().join(format!("dm-log-file-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("service.log");
    // No installation in the folder: run stops at once with an error, which is a log line.
    let out = Command::new(env!("CARGO_BIN_EXE_devicemesh-agent"))
        .args(["--config"])
        .arg(dir.join("empty"))
        .arg("run")
        .env(devicemesh_store::log::LOG_FILE_ENV, &log)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        out.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(!text.is_empty());
    assert!(
        text.lines().all(|l| l[..13].parse::<u64>().is_ok()),
        "{text}"
    );

    // Without the variable the same error goes to stderr and no file is written.
    std::fs::remove_file(&log).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_devicemesh-agent"))
        .args(["--config"])
        .arg(dir.join("empty"))
        .arg("run")
        .env_remove(devicemesh_store::log::LOG_FILE_ENV)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(!out.stderr.is_empty());
    assert!(!log.exists());
    std::fs::remove_dir_all(&dir).unwrap();
}
