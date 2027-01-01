//! What a device has for a screen, as its agent sees it. The agent puts it in every `Hello`
//! (docs/ARCHITECTURE.md, "Display information"). It is a report for the owner, not a check: the
//! bot uses it only to show or hide buttons (such as "Send file"); the agent decides.

use crate::Monitor;
use serde::{Deserialize, Serialize};

/// Most sessions one [`DisplayInfo`] lists, as many as one `Targets` message carries.
pub const MAX_DISPLAY_SESSIONS: usize = crate::MAX_TARGETS;

/// The display system of one graphical session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayKind {
    /// Linux: logind says the session's `Type` is `x11`.
    X11,
    /// Linux: logind says the session's `Type` is `wayland`.
    Wayland,
    /// A Windows session (console, Remote Desktop or sign-in screen).
    Windows,
    /// A macOS session (signed-in user or sign-in window).
    Macos,
    /// Not known, or a kind that a newer agent sends.
    #[serde(other)]
    Unknown,
}

impl DisplayKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::X11 => "X11",
            Self::Wayland => "Wayland",
            Self::Windows => "Windows",
            Self::Macos => "macOS",
            Self::Unknown => "Unknown",
        }
    }
}

/// Width and height of one monitor in the session's desktop pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenSize {
    pub width: u16,
    pub height: u16,
}

/// Monitors listed one by one in a [`DisplayInfo`], at most, over all its sessions: enough for a
/// pick, and small in a `Hello`.
pub const MAX_LISTED_SCREENS: usize = 16;

/// One monitor of a session with a known size, for a screenshot of that monitor
/// ([`crate::ShotPick`]). Short keys: it is in every `Hello`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListedScreen {
    /// The helper's number of the monitor, as in [`Monitor::id`].
    pub id: u32,
    #[serde(rename = "w")]
    pub width: u16,
    #[serde(rename = "h")]
    pub height: u16,
    #[serde(rename = "p", default, skip_serializing_if = "std::ops::Not::not")]
    pub primary: bool,
}

/// Which screen a screenshot takes ([`crate::Op::ScreenshotOf`]): one monitor of one session
/// as the agent listed it, or every monitor of that session as one picture (`monitor` None).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShotPick {
    pub session: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor: Option<u32>,
}

/// One graphical session that has a desktop helper connected to the agent (ADR 0027).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplaySession {
    pub kind: DisplayKind,
    /// Monitors the helper reported with a known size. A Wayland helper reports none before a
    /// remote desktop session: the person at the device picks the screens then (ADR 0028,
    /// Decision 4), so it lists one placeholder of size 0x0, which is not counted.
    #[serde(default)]
    pub monitors: u32,
    /// The largest of those monitors by area. None when no monitor has a known size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub largest: Option<ScreenSize>,
    /// The agent's number of the session ([`crate::Target::session`]), which a
    /// [`crate::ShotPick`] names. None from an agent before 1.10.0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<u32>,
    /// Those monitors one by one, the primary first. Empty from an agent before 1.10.0; an
    /// older bot ignores the field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub screens: Vec<ListedScreen>,
}

impl DisplaySession {
    /// A session from the monitors its helper reported.
    pub fn new(kind: DisplayKind, monitors: &[Monitor]) -> Self {
        let sized = || monitors.iter().filter(|m| m.width > 0 && m.height > 0);
        let largest = sized()
            .max_by_key(|m| u32::from(m.width) * u32::from(m.height))
            .map(|m| ScreenSize {
                width: m.width,
                height: m.height,
            });
        let mut screens: Vec<ListedScreen> = sized()
            .take(MAX_LISTED_SCREENS)
            .map(|m| ListedScreen {
                id: m.id,
                width: m.width,
                height: m.height,
                primary: m.primary,
            })
            .collect();
        // The primary first; the others keep the helper's order.
        screens.sort_by_key(|s| !s.primary);
        Self {
            kind,
            monitors: u32::try_from(sized().count()).unwrap_or(u32::MAX),
            largest,
            session: None,
            screens,
        }
    }

    /// The same report for the agent's session `session`.
    pub fn in_session(mut self, session: u32) -> Self {
        self.session = Some(session);
        self
    }

    /// `X11: 1 monitor 1920x1080` or `Wayland: screens chosen at the device`.
    fn text(&self) -> String {
        let kind = self.kind.name();
        match (self.monitors, self.largest) {
            (0, _) if self.kind == DisplayKind::Wayland => {
                format!("{kind}: screens chosen at the device")
            }
            (0, _) => format!("{kind}: no monitor reported"),
            (1, Some(s)) => format!("{kind}: 1 monitor {}x{}", s.width, s.height),
            (n, Some(s)) => format!("{kind}: {n} monitors, largest {}x{}", s.width, s.height),
            (1, None) => format!("{kind}: 1 monitor"),
            (n, None) => format!("{kind}: {n} monitors"),
        }
    }
}

/// What the agent knows about the device's screens (docs/ARCHITECTURE.md, "Display
/// information"). Sent in `Hello` on every connection; an older agent sends none.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayInfo {
    /// `remote_desktop` in the agent's `config.toml`. Desktop helpers run only when it is on, so
    /// with it off `sessions` is always empty and says nothing about the screens.
    pub remote_desktop: bool,
    /// Graphical sessions with a connected desktop helper that the OS check accepted, at most
    /// [`MAX_DISPLAY_SESSIONS`].
    #[serde(default)]
    pub sessions: Vec<DisplaySession>,
    /// Linux: DRM card nodes (`/dev/dri/card*`), the kernel's graphics devices. None on Windows
    /// and macOS, or when `/dev/dri` could not be read: not checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drm_cards: Option<u32>,
    /// Linux: DRM connectors whose `/sys/class/drm/card*-*/status` reads `connected`, that is
    /// monitors plugged in. None on Windows and macOS, or when it could not be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connected_outputs: Option<u32>,
    /// True only when the agent knows the device has no screen: no session with a helper, and on
    /// Linux no DRM card and no connected output. Always false on Windows and macOS, where the
    /// agent checks no hardware: there "no session" can mean that nobody is signed in.
    #[serde(default)]
    pub headless: bool,
}

impl DisplayInfo {
    /// The report from its parts. `headless` follows from them.
    pub fn new(
        remote_desktop: bool,
        mut sessions: Vec<DisplaySession>,
        drm_cards: Option<u32>,
        connected_outputs: Option<u32>,
    ) -> Self {
        sessions.truncate(MAX_DISPLAY_SESSIONS);
        // At most MAX_LISTED_SCREENS monitors listed in all: later sessions list none.
        let mut left = MAX_LISTED_SCREENS;
        for s in &mut sessions {
            s.screens.truncate(left);
            left -= s.screens.len();
        }
        let headless = sessions.is_empty() && drm_cards == Some(0) && connected_outputs == Some(0);
        Self {
            remote_desktop,
            sessions,
            drm_cards,
            connected_outputs,
            headless,
        }
    }

    /// True when a session with a helper runs or a monitor is plugged in.
    pub fn has_screen(&self) -> bool {
        !self.sessions.is_empty() || self.connected_outputs.is_some_and(|n| n > 0)
    }

    /// One word for a device list: `screen`, `no screen`, or None when not known.
    pub fn marker(&self) -> Option<&'static str> {
        if self.has_screen() {
            Some("screen")
        } else if self.headless {
            Some("no screen")
        } else {
            None
        }
    }

    /// The text after `Display: `, one line.
    pub fn summary(&self) -> String {
        let hardware = || match (self.drm_cards, self.connected_outputs) {
            (None, None) => None,
            (cards, outputs) => Some(format!(
                "graphics devices: {}, monitors plugged in: {}",
                cards.map_or("unknown".into(), |n| n.to_string()),
                outputs.map_or("unknown".into(), |n| n.to_string()),
            )),
        };
        if !self.sessions.is_empty() {
            let n = self.sessions.len();
            let list: Vec<String> = self.sessions.iter().map(DisplaySession::text).collect();
            let what = if n == 1 { "session" } else { "sessions" };
            return format!("{n} {what} with a screen ({})", list.join("; "));
        }
        if self.headless {
            return "none (headless: no graphical session, no graphics device, no monitor)".into();
        }
        let why = if self.remote_desktop {
            "no graphical session with a helper now"
        } else {
            "sessions not known, because remote desktop is off"
        };
        match hardware() {
            Some(h) => format!("{why}; {h}"),
            None => why.into(),
        }
    }

    /// `Remote desktop: on` or `off`.
    pub fn remote_desktop_line(&self) -> &'static str {
        if self.remote_desktop {
            "Remote desktop: on"
        } else {
            "Remote desktop: off"
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn monitor(width: u16, height: u16) -> Monitor {
        Monitor {
            id: 0,
            name: "m".into(),
            x: 0,
            y: 0,
            width,
            height,
            primary: true,
        }
    }

    #[test]
    fn a_session_counts_only_monitors_with_a_size_and_finds_the_largest() {
        let s = DisplaySession::new(
            DisplayKind::X11,
            &[monitor(1920, 1080), monitor(2560, 1440), monitor(0, 0)],
        );
        assert_eq!(s.monitors, 2);
        assert_eq!(
            s.largest,
            Some(ScreenSize {
                width: 2560,
                height: 1440
            })
        );
        let none = DisplaySession::new(DisplayKind::X11, &[]);
        assert_eq!((none.monitors, none.largest), (0, None));
    }

    #[test]
    fn the_wayland_placeholder_is_not_a_monitor() {
        let s = DisplaySession::new(DisplayKind::Wayland, &[monitor(0, 0)]);
        assert_eq!((s.monitors, s.largest), (0, None));
        assert_eq!(s.text(), "Wayland: screens chosen at the device");
    }

    #[test]
    fn headless_needs_no_session_no_card_and_no_output() {
        assert!(DisplayInfo::new(true, vec![], Some(0), Some(0)).headless);
        assert!(DisplayInfo::new(false, vec![], Some(0), Some(0)).headless);
        assert!(!DisplayInfo::new(true, vec![], Some(1), Some(0)).headless);
        assert!(!DisplayInfo::new(true, vec![], Some(0), Some(1)).headless);
        // Windows and macOS: no hardware check, so never headless.
        assert!(!DisplayInfo::new(true, vec![], None, None).headless);
        let one = vec![DisplaySession::new(DisplayKind::Windows, &[])];
        assert!(!DisplayInfo::new(true, one, Some(0), Some(0)).headless);
    }

    #[test]
    fn summaries_and_markers() {
        let off = DisplayInfo::new(false, vec![], None, None);
        assert_eq!(
            off.summary(),
            "sessions not known, because remote desktop is off"
        );
        assert_eq!(off.remote_desktop_line(), "Remote desktop: off");
        assert_eq!(off.marker(), None);

        let on_empty = DisplayInfo::new(true, vec![], Some(1), Some(1));
        assert_eq!(
            on_empty.summary(),
            "no graphical session with a helper now; graphics devices: 1, monitors plugged in: 1"
        );
        assert_eq!(on_empty.marker(), Some("screen"));
        assert_eq!(on_empty.remote_desktop_line(), "Remote desktop: on");

        let on_no_monitor = DisplayInfo::new(true, vec![], Some(1), Some(0));
        assert_eq!(on_no_monitor.marker(), None);

        let headless = DisplayInfo::new(true, vec![], Some(0), Some(0));
        assert_eq!(
            headless.summary(),
            "none (headless: no graphical session, no graphics device, no monitor)"
        );
        assert_eq!(headless.marker(), Some("no screen"));

        let mixed = DisplayInfo::new(
            true,
            vec![
                DisplaySession::new(DisplayKind::X11, &[monitor(1920, 1080)]),
                DisplaySession::new(DisplayKind::Wayland, &[monitor(0, 0)]),
                DisplaySession::new(DisplayKind::Unknown, &[]),
            ],
            Some(1),
            Some(1),
        );
        assert_eq!(
            mixed.summary(),
            "3 sessions with a screen (X11: 1 monitor 1920x1080; Wayland: screens chosen at the \
             device; Unknown: no monitor reported)"
        );
        assert_eq!(mixed.marker(), Some("screen"));

        let two = DisplayInfo::new(
            true,
            vec![DisplaySession::new(
                DisplayKind::Windows,
                &[monitor(1280, 1024), monitor(3840, 2160)],
            )],
            None,
            None,
        );
        assert_eq!(
            two.summary(),
            "1 session with a screen (Windows: 2 monitors, largest 3840x2160)"
        );
    }

    #[test]
    fn at_most_max_sessions_are_kept() {
        let many = vec![DisplaySession::new(DisplayKind::Macos, &[]); MAX_DISPLAY_SESSIONS + 5];
        assert_eq!(
            DisplayInfo::new(true, many, None, None).sessions.len(),
            MAX_DISPLAY_SESSIONS
        );
    }

    #[test]
    fn json_round_trip_and_unknown_kind() {
        let info = DisplayInfo::new(
            true,
            vec![DisplaySession::new(DisplayKind::X11, &[monitor(800, 600)])],
            Some(1),
            Some(1),
        );
        let text = serde_json::to_string(&info).unwrap();
        assert_eq!(
            text,
            r#"{"remote_desktop":true,"sessions":[{"kind":"x11","monitors":1,"largest":{"width":800,"height":600},"screens":[{"id":0,"w":800,"h":600,"p":true}]}],"drm_cards":1,"connected_outputs":1,"headless":false}"#
        );
        assert_eq!(serde_json::from_str::<DisplayInfo>(&text).unwrap(), info);
        // A newer agent: a kind this side does not know, and a field it does not know.
        let newer: DisplayInfo = serde_json::from_str(
            r#"{"remote_desktop":true,"sessions":[{"kind":"mir","monitors":2,"refresh":60}],"gpu":"x"}"#,
        )
        .unwrap();
        assert_eq!(newer.sessions[0].kind, DisplayKind::Unknown);
        assert_eq!(newer.sessions[0].monitors, 2);
        assert!(!newer.headless);
        // Windows and macOS: no hardware fields on the wire.
        let win = serde_json::to_string(&DisplayInfo::new(false, vec![], None, None)).unwrap();
        assert_eq!(
            win,
            r#"{"remote_desktop":false,"sessions":[],"headless":false}"#
        );
    }
}
