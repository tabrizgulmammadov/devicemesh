//! The Linux autostart script (`scripts/package/linux/devicemesh-desktop-autostart.sh`) picks the
//! program by `XDG_SESSION_TYPE` (ADR 0028 Decision 1): the X11 helper, or on Wayland the portal
//! program when it is installed and executable, else nothing. It runs here with a fake socket
//! folder and fake programs, through the script's environment overrides.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::time::{Duration, Instant};

const SCRIPT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../scripts/package/linux/devicemesh-desktop-autostart.sh"
);

struct Setup {
    root: PathBuf,
    _socket: UnixListener,
}

impl Setup {
    /// A socket folder with the agent's socket, and no programs yet.
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "dmh-auto-{}",
            devicemesh_protocol::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(root.join("run")).unwrap();
        let socket = UnixListener::bind(root.join("run/desktop.sock")).unwrap();
        Setup {
            root,
            _socket: socket,
        }
    }

    fn x11(&self) -> PathBuf {
        self.root.join("devicemesh-desktop")
    }

    fn wayland(&self) -> PathBuf {
        self.root.join("devicemesh-desktop-wayland")
    }

    fn runs(&self) -> PathBuf {
        self.root.join("runs")
    }

    /// A fake program that notes `name` in the runs file and exits with the next of `statuses`
    /// (the last one again once they are used up).
    fn program(&self, path: &Path, name: &str, statuses: &[u8]) {
        let count = self.root.join(format!("{name}.count"));
        let mut cases = String::new();
        for (i, status) in statuses.iter().enumerate() {
            cases.push_str(&format!("    {}) exit {status} ;;\n", i + 1));
        }
        let last = statuses.last().copied().unwrap_or(0);
        let text = format!(
            "#!/bin/sh\necho {name} >> '{runs}'\nn=$(($(cat '{count}' 2>/dev/null || echo 0) + 1))\necho $n > '{count}'\ncase $n in\n{cases}    *) exit {last} ;;\nesac\n",
            runs = self.runs().display(),
            count = count.display(),
        );
        std::fs::write(path, text).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Runs the script with this session type (`None`: unset) and returns its status and the
    /// programs it ran, in order.
    fn run(&self, session_type: Option<&str>) -> (ExitStatus, Vec<String>) {
        let mut cmd = Command::new("sh");
        cmd.arg(SCRIPT)
            .env("DEVICEMESH_RUN_DIR", self.root.join("run"))
            .env("DEVICEMESH_DESKTOP_HELPER", self.x11())
            .env("DEVICEMESH_DESKTOP_WAYLAND_HELPER", self.wayland())
            .env_remove("XDG_SESSION_TYPE");
        if let Some(t) = session_type {
            cmd.env("XDG_SESSION_TYPE", t);
        }
        let mut child = cmd.spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                panic!("the script did not end within 30 s");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let runs = std::fs::read_to_string(self.runs()).unwrap_or_default();
        let _ = std::fs::remove_file(self.runs());
        (status, runs.lines().map(str::to_owned).collect())
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn x11_and_other_session_types_start_the_x11_helper() {
    let setup = Setup::new();
    setup.program(&setup.x11(), "x11", &[0]);
    setup.program(&setup.wayland(), "wayland", &[0]);
    for session_type in [Some("x11"), None, Some("tty"), Some("")] {
        let (status, runs) = setup.run(session_type);
        assert_eq!(status.code(), Some(0), "{session_type:?}");
        assert_eq!(runs, vec!["x11"], "{session_type:?}");
    }
}

#[test]
fn wayland_starts_the_wayland_program_when_it_is_installed() {
    let setup = Setup::new();
    setup.program(&setup.x11(), "x11", &[0]);
    setup.program(&setup.wayland(), "wayland", &[0]);
    let (status, runs) = setup.run(Some("wayland"));
    assert_eq!(status.code(), Some(0));
    assert_eq!(runs, vec!["wayland"]);
}

#[test]
fn wayland_without_the_wayland_program_starts_nothing() {
    let setup = Setup::new();
    setup.program(&setup.x11(), "x11", &[0]);
    // Missing.
    let (status, runs) = setup.run(Some("wayland"));
    assert_eq!(status.code(), Some(0));
    assert!(runs.is_empty(), "{runs:?}");
    // There, but not executable.
    setup.program(&setup.wayland(), "wayland", &[0]);
    std::fs::set_permissions(setup.wayland(), std::fs::Permissions::from_mode(0o644)).unwrap();
    let (status, runs) = setup.run(Some("wayland"));
    assert_eq!(status.code(), Some(0));
    assert!(runs.is_empty(), "{runs:?}");
    // A folder by that name.
    std::fs::remove_file(setup.wayland()).unwrap();
    std::fs::create_dir(setup.wayland()).unwrap();
    let (status, runs) = setup.run(Some("wayland"));
    assert_eq!(status.code(), Some(0));
    assert!(runs.is_empty(), "{runs:?}");
}

#[test]
fn the_wayland_program_gets_the_same_upgrade_loop_and_its_status_is_the_scripts() {
    let setup = Setup::new();
    setup.program(&setup.x11(), "x11", &[0]);
    // Replaced once (75): started again; then it exits with 3, which ends the script.
    setup.program(&setup.wayland(), "wayland", &[75, 3]);
    let (status, runs) = setup.run(Some("wayland"));
    assert_eq!(status.code(), Some(3));
    assert_eq!(runs, vec!["wayland", "wayland"]);
}
