//! Input from the viewer, in the `ToAgent` encoding, to the OS (ADR 0026, Decision 7).

use crate::keys::{Key, from_hid};
use devicemesh_protocol::{Button, DesktopMode, Monitor, ToAgent};

/// What applies input to the session. Each stream makes its own on its own thread, so an
/// implementation need not be `Send`.
pub trait InputSink {
    /// Move the pointer to `(x, y)` in desktop units: the monitor's position is added already.
    fn mouse_move(&mut self, x: i32, y: i32) -> Result<(), String>;
    fn button(&mut self, button: Button, down: bool) -> Result<(), String>;
    /// Wheel notches. Positive `dy` turns the wheel away from the person (scroll up); positive
    /// `dx` scrolls left. The same signs as the viewer (egui).
    fn wheel(&mut self, dx: i32, dy: i32) -> Result<(), String>;
    fn key(&mut self, key: Key, down: bool) -> Result<(), String>;
    /// `false` while the OS does not let this helper send input (macOS before Accessibility is
    /// on): the viewer is told (ADR 0034).
    fn allowed(&mut self) -> bool {
        true
    }
}

/// The monitor being streamed and the size of its frames, to map viewer positions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub monitor: Monitor,
    /// Size of the frames sent, in pixels. It differs from the monitor's size when the OS
    /// captures in pixels but places monitors in points (macOS with a Retina screen).
    pub frame: (u32, u32),
}

impl Shown {
    /// A position in frame pixels to desktop units: scaled to the monitor's size, plus the
    /// monitor's position.
    pub fn to_desktop(&self, x: u16, y: u16) -> (i32, i32) {
        let scale = |v: u16, monitor: u16, frame: u32| -> i32 {
            if frame == 0 || u32::from(monitor) == frame {
                return i32::from(v);
            }
            (i64::from(v) * i64::from(monitor) / i64::from(frame)) as i32
        };
        let m = &self.monitor;
        (
            m.x.saturating_add(scale(x, m.width, self.frame.0)),
            m.y.saturating_add(scale(y, m.height, self.frame.1)),
        )
    }
}

/// Apply one input event. In view mode nothing happens: the agent drops input already, and the
/// helper does too. `Hello`, `Select` and `Video` are not input and are ignored. Unknown key
/// codes are ignored.
pub fn apply(
    sink: &mut dyn InputSink,
    mode: DesktopMode,
    shown: &Shown,
    msg: &ToAgent,
) -> Result<(), String> {
    if !mode.allows_input() {
        return Ok(());
    }
    match *msg {
        ToAgent::MouseMove { x, y } => {
            let (x, y) = shown.to_desktop(x, y);
            sink.mouse_move(x, y)
        }
        ToAgent::Button { button, down } => sink.button(button, down),
        ToAgent::Wheel { dx, dy } => sink.wheel(i32::from(dx), i32::from(dy)),
        ToAgent::Key { code, down } => match from_hid(code) {
            Some(key) => sink.key(key, down),
            None => Ok(()),
        },
        ToAgent::Hello { .. } | ToAgent::Select { .. } | ToAgent::Video { .. } => Ok(()),
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// One call on the fake sink.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Call {
        Move(i32, i32),
        Button(Button, bool),
        Wheel(i32, i32),
        Key(Key, bool),
    }

    /// Records every call; clones share the record.
    #[derive(Clone, Default)]
    pub struct FakeSink(pub Arc<Mutex<Vec<Call>>>);

    impl FakeSink {
        pub fn calls(&self) -> Vec<Call> {
            self.0.lock().map(|c| c.clone()).unwrap_or_default()
        }

        fn push(&self, call: Call) -> Result<(), String> {
            self.0.lock().map_err(|e| e.to_string())?.push(call);
            Ok(())
        }
    }

    impl InputSink for FakeSink {
        fn mouse_move(&mut self, x: i32, y: i32) -> Result<(), String> {
            self.push(Call::Move(x, y))
        }
        fn button(&mut self, button: Button, down: bool) -> Result<(), String> {
            self.push(Call::Button(button, down))
        }
        fn wheel(&mut self, dx: i32, dy: i32) -> Result<(), String> {
            self.push(Call::Wheel(dx, dy))
        }
        fn key(&mut self, key: Key, down: bool) -> Result<(), String> {
            self.push(Call::Key(key, down))
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::testing::{Call, FakeSink};
    use super::*;
    use crate::keys::Side;

    fn shown(x: i32, y: i32, size: (u16, u16), frame: (u32, u32)) -> Shown {
        Shown {
            monitor: Monitor {
                id: 1,
                name: "m".into(),
                x,
                y,
                width: size.0,
                height: size.1,
                primary: false,
            },
            frame,
        }
    }

    #[test]
    fn a_mouse_move_gets_the_monitor_offset() {
        let mut sink = FakeSink::default();
        let s = shown(1920, -200, (1280, 1024), (1280, 1024));
        apply(
            &mut sink,
            DesktopMode::Control,
            &s,
            &ToAgent::MouseMove { x: 10, y: 20 },
        )
        .unwrap();
        assert_eq!(sink.calls(), vec![Call::Move(1930, -180)]);
    }

    #[test]
    fn frame_pixels_are_scaled_to_points() {
        // A Retina monitor: 1440x900 points, frames of 2880x1800 pixels, left of the main one.
        let s = shown(-1440, 0, (1440, 900), (2880, 1800));
        assert_eq!(s.to_desktop(2880, 1800), (0, 900));
        assert_eq!(s.to_desktop(100, 51), (-1390, 25));
    }

    #[test]
    fn buttons_wheel_and_keys_reach_the_sink_and_unknown_keys_are_ignored() {
        let mut sink = FakeSink::default();
        let s = shown(0, 0, (100, 100), (100, 100));
        let msgs = [
            ToAgent::Button {
                button: Button::Right,
                down: true,
            },
            ToAgent::Wheel { dx: -1, dy: 3 },
            ToAgent::Key {
                code: 0x04,
                down: true,
            },
            ToAgent::Key {
                code: 0xE1,
                down: false,
            },
            ToAgent::Key {
                code: 0x99,
                down: true,
            },
            ToAgent::Select {
                session: 1,
                monitor: 2,
            },
        ];
        for m in &msgs {
            apply(&mut sink, DesktopMode::Control, &s, m).unwrap();
        }
        assert_eq!(
            sink.calls(),
            vec![
                Call::Button(Button::Right, true),
                Call::Wheel(-1, 3),
                Call::Key(Key::Char('a'), true),
                Call::Key(Key::Shift(Side::Left), false),
            ]
        );
    }

    #[test]
    fn view_mode_ignores_input() {
        let mut sink = FakeSink::default();
        let s = shown(0, 0, (100, 100), (100, 100));
        for m in [
            ToAgent::MouseMove { x: 1, y: 1 },
            ToAgent::Button {
                button: Button::Left,
                down: true,
            },
            ToAgent::Wheel { dx: 0, dy: 1 },
            ToAgent::Key {
                code: 0x28,
                down: true,
            },
        ] {
            apply(&mut sink, DesktopMode::View, &s, &m).unwrap();
        }
        assert!(sink.calls().is_empty());
    }
}
