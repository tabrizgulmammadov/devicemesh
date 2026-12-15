//! The display report in `Hello` and `status` (docs/ARCHITECTURE.md, "Display information").
//!
//! Sessions come from the desktop helpers connected now, so they are known only with
//! `remote_desktop` on. On Linux the agent also counts the kernel's graphics devices and the
//! monitors plugged in, from `/dev/dri` and `/sys/class/drm`, so a headless server says so even
//! with remote desktop off. Windows and macOS get no hardware check.

use devicemesh_protocol::DisplayInfo;
use std::path::Path;

/// DRM card nodes in `dev_dri` (`card0`, `card1`, …; `renderD*` nodes are not cards). A missing
/// folder is 0; another read error is None.
pub fn drm_cards(dev_dri: &Path) -> Option<u32> {
    let entries = match std::fs::read_dir(dev_dri) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(0),
        Err(_) => return None,
    };
    let n = entries
        .filter_map(Result::ok)
        .filter(|e| is_card(&e.file_name().to_string_lossy()))
        .count();
    Some(u32::try_from(n).unwrap_or(u32::MAX))
}

/// `card` and digits only.
fn is_card(name: &str) -> bool {
    name.strip_prefix("card")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Connectors in `sys_drm` (`card0-HDMI-A-1`, …) whose `status` file reads `connected`. A missing
/// folder is 0; another read error is None.
pub fn connected_outputs(sys_drm: &Path) -> Option<u32> {
    let entries = match std::fs::read_dir(sys_drm) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(0),
        Err(_) => return None,
    };
    let n = entries
        .filter_map(Result::ok)
        .filter(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.split_once('-').is_some_and(|(card, _)| is_card(card))
        })
        .filter(|e| {
            std::fs::read_to_string(e.path().join("status")).is_ok_and(|s| s.trim() == "connected")
        })
        .count();
    Some(u32::try_from(n).unwrap_or(u32::MAX))
}

/// The report for this device now.
pub fn info(desktop: &crate::desktop::Desktop) -> DisplayInfo {
    let sessions = desktop.display_sessions();
    #[cfg(target_os = "linux")]
    let (cards, outputs) = (
        drm_cards(Path::new("/dev/dri")),
        connected_outputs(Path::new("/sys/class/drm")),
    );
    #[cfg(not(target_os = "linux"))]
    let (cards, outputs) = (None, None);
    DisplayInfo::new(desktop.enabled(), sessions, cards, outputs)
}

/// The lines that `status` adds: `Display: …` and `Remote desktop: on|off`.
pub fn status_lines(info: &DisplayInfo) -> String {
    format!(
        "Display: {}\n{}",
        info.summary(),
        info.remote_desktop_line()
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::desktop::{Desktop, HelperFuture, Helpers};
    use devicemesh_protocol::{
        DisplayKind, DisplaySession, Monitor, ScreenSize, SessionKind, Target,
    };
    use std::sync::Arc;

    fn monitor(id: u32, width: u16, height: u16) -> Monitor {
        Monitor {
            id,
            name: format!("m{id}"),
            x: 0,
            y: 0,
            width,
            height,
            primary: id == 0,
        }
    }

    /// Helpers with fixed sessions and display kinds.
    struct Fixed(Vec<(DisplayKind, Vec<Monitor>)>);

    impl Helpers for Fixed {
        fn targets(&self) -> Vec<Target> {
            self.0
                .iter()
                .enumerate()
                .map(|(i, (_, m))| Target {
                    session: u32::try_from(i).unwrap() + 1,
                    kind: SessionKind::Console,
                    user: "ann".into(),
                    monitors: m.clone(),
                })
                .collect()
        }

        fn open(&self, _session: u32) -> HelperFuture {
            Box::pin(async { None })
        }

        fn displays(&self) -> Vec<DisplaySession> {
            self.0
                .iter()
                .map(|(k, m)| DisplaySession::new(*k, m))
                .collect()
        }
    }

    fn desktop(enabled: bool, sessions: Vec<(DisplayKind, Vec<Monitor>)>) -> Desktop {
        let helpers: Arc<dyn Helpers> = Arc::new(Fixed(sessions));
        Desktop::new(enabled, Some(helpers))
    }

    fn report(d: &Desktop) -> DisplayInfo {
        DisplayInfo::new(d.enabled(), d.display_sessions(), None, None)
    }

    #[test]
    fn remote_desktop_off_lists_no_session_even_with_helpers() {
        let d = desktop(
            false,
            vec![(DisplayKind::X11, vec![monitor(0, 1920, 1080)])],
        );
        let info = report(&d);
        assert!(info.sessions.is_empty());
        assert_eq!(
            status_lines(&info),
            "Display: sessions not known, because remote desktop is off\nRemote desktop: off"
        );
        let none = Desktop::new(false, None);
        assert_eq!(report(&none), info);
    }

    #[test]
    fn remote_desktop_on_without_helpers() {
        assert_eq!(
            status_lines(&report(&desktop(true, vec![]))),
            "Display: no graphical session with a helper now\nRemote desktop: on"
        );
        // On, but the helper server is not up (for example, no async runtime).
        assert_eq!(
            status_lines(&report(&Desktop::new(true, None))),
            "Display: no graphical session with a helper now\nRemote desktop: on"
        );
    }

    #[test]
    fn one_session() {
        let info = report(&desktop(
            true,
            vec![(DisplayKind::X11, vec![monitor(0, 1920, 1080)])],
        ));
        assert_eq!(
            status_lines(&info),
            "Display: 1 session with a screen (X11: 1 monitor 1920x1080)\nRemote desktop: on"
        );
        assert_eq!(
            info.sessions[0].largest,
            Some(ScreenSize {
                width: 1920,
                height: 1080
            })
        );
    }

    #[test]
    fn several_sessions_of_mixed_kinds_with_zero_monitors_and_the_wayland_placeholder() {
        let info = report(&desktop(
            true,
            vec![
                (
                    DisplayKind::X11,
                    vec![monitor(0, 1920, 1080), monitor(1, 2560, 1440)],
                ),
                (DisplayKind::Wayland, vec![monitor(0, 0, 0)]),
                (DisplayKind::Windows, vec![]),
            ],
        ));
        assert_eq!(
            status_lines(&info),
            "Display: 3 sessions with a screen (X11: 2 monitors, largest 2560x1440; Wayland: \
             screens chosen at the device; Windows: no monitor reported)\nRemote desktop: on"
        );
        assert!(!info.headless);
    }

    #[test]
    fn the_default_helpers_report_unknown_kinds() {
        struct Plain;
        impl Helpers for Plain {
            fn targets(&self) -> Vec<Target> {
                vec![Target {
                    session: 1,
                    kind: SessionKind::Console,
                    user: "ann".into(),
                    monitors: vec![monitor(0, 800, 600)],
                }]
            }
            fn open(&self, _session: u32) -> HelperFuture {
                Box::pin(async { None })
            }
        }
        let d = Desktop::new(true, Some(Arc::new(Plain)));
        assert_eq!(d.display_sessions()[0].kind, DisplayKind::Unknown);
    }

    fn temp(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("devicemesh-display-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn drm_cards_count_card_nodes_only() {
        let dir = temp("dri");
        let dri = dir.join("dri");
        assert_eq!(drm_cards(&dri), Some(0), "a missing /dev/dri is no card");
        std::fs::create_dir_all(&dri).unwrap();
        assert_eq!(drm_cards(&dri), Some(0));
        for name in ["card0", "card1", "renderD128", "by-path", "cardX"] {
            std::fs::write(dri.join(name), b"").unwrap();
        }
        assert_eq!(drm_cards(&dri), Some(2));
        // A file where the folder should be: not readable as a folder, so not known.
        let file = dir.join("file");
        std::fs::write(&file, b"").unwrap();
        assert_eq!(drm_cards(&file), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn connected_outputs_read_each_connector_status() {
        let dir = temp("sys");
        let drm = dir.join("drm");
        assert_eq!(connected_outputs(&drm), Some(0));
        for (name, status) in [
            ("card0-HDMI-A-1", Some("connected\n")),
            ("card0-DP-1", Some("disconnected\n")),
            ("card1-eDP-1", Some("connected")),
            ("card1-VGA-1", None),
            ("renderD128", Some("connected")),
            ("version", Some("connected")),
        ] {
            let p = drm.join(name);
            std::fs::create_dir_all(&p).unwrap();
            if let Some(s) = status {
                std::fs::write(p.join("status"), s).unwrap();
            }
        }
        assert_eq!(connected_outputs(&drm), Some(2));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn headless_from_a_fake_dev_dri() {
        let dir = temp("headless");
        let (dri, drm) = (dir.join("dri"), dir.join("drm"));
        std::fs::create_dir_all(&dri).unwrap();
        std::fs::create_dir_all(&drm).unwrap();
        let d = desktop(false, vec![]);
        let headless = DisplayInfo::new(
            d.enabled(),
            d.display_sessions(),
            drm_cards(&dri),
            connected_outputs(&drm),
        );
        assert!(headless.headless);
        assert_eq!(
            status_lines(&headless),
            "Display: none (headless: no graphical session, no graphics device, no monitor)\n\
             Remote desktop: off"
        );
        std::fs::write(dri.join("card0"), b"").unwrap();
        let with_card = DisplayInfo::new(
            d.enabled(),
            d.display_sessions(),
            drm_cards(&dri),
            connected_outputs(&drm),
        );
        assert!(!with_card.headless);
        assert_eq!(
            with_card.summary(),
            "sessions not known, because remote desktop is off; graphics devices: 1, monitors \
             plugged in: 0"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn info_reads_this_device() {
        let i = info(&desktop(true, vec![]));
        assert!(i.remote_desktop);
        #[cfg(not(target_os = "linux"))]
        assert_eq!(
            (i.drm_cards, i.connected_outputs, i.headless),
            (None, None, false)
        );
    }
}
