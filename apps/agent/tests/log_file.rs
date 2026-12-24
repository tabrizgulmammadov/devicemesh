#![allow(clippy::unwrap_used, clippy::expect_used)]

//! `run` with DEVICEMESH_LOG_FILE (the macOS LaunchDaemon) writes its log lines to that file, with a
//! millisecond time in front, and nothing to stderr (ADR 0016). Without an identity it waits.

use std::process::Command;

#[test]
fn run_writes_its_log_to_the_file_the_environment_names() {
    let dir = std::env::temp_dir().join(format!("dm-log-file-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("service.log");
    // A damaged identity: run stops at once with an error, which is a log line.
    let damaged = dir.join("damaged");
    std::fs::create_dir_all(&damaged).unwrap();
    std::fs::write(damaged.join("secret"), b"garbage").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_devicemesh-agent"))
        .args(["--config"])
        .arg(&damaged)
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
        .arg(&damaged)
        .arg("run")
        .env_remove(devicemesh_store::log::LOG_FILE_ENV)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(!out.stderr.is_empty());
    assert!(!log.exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

/// No identity (never paired, or deleted in the bot): `run` says so once and waits for the stop,
/// so systemd's `Restart=` and launchd's `KeepAlive` do not start it again and again. SIGTERM, as
/// at a service stop, ends it with success.
#[cfg(unix)]
#[test]
fn run_without_an_identity_says_so_once_and_waits_for_the_stop() {
    let dir = std::env::temp_dir().join(format!("dm-not-paired-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("agent.log");
    let mut child = Command::new(env!("CARGO_BIN_EXE_devicemesh-agent"))
        .args(["--config"])
        .arg(dir.join("data"))
        .arg("run")
        .env(devicemesh_store::log::LOG_FILE_ENV, &log)
        .spawn()
        .unwrap();
    let said = |log: &std::path::Path| {
        std::fs::read_to_string(log)
            .unwrap_or_default()
            .matches(devicemesh_agent::NOT_PAIRED)
            .count()
    };
    for _ in 0..100 {
        if said(&log) > 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(said(&log), 1);
    assert!(
        child.try_wait().unwrap().is_none(),
        "it must wait, not exit"
    );
    let killed = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    let status = child.wait().unwrap();
    assert!(status.success(), "{status:?}");
    assert_eq!(said(&log), 1);
    std::fs::remove_dir_all(&dir).unwrap();
}
