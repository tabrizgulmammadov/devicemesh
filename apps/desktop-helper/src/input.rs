//! Input from the viewer, in the `ToAgent` encoding, to the OS (ADR 0026, Decision 7).

use crate::keys::{Key, from_hid};
use devicemesh_protocol::{Button, DesktopMode, Monitor, TextReply, ToAgent, clean_text};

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
    /// Type a text as characters, whatever the keyboard layout is: [`text_steps`] made the steps.
    fn type_text(&mut self, _steps: &[TextStep]) -> Result<(), TextFail> {
        Err(TextFail::Unsupported)
    }
    /// The text on the clipboard of this session, read once; `None` when it holds no text.
    fn clipboard(&mut self) -> Result<Option<String>, TextFail> {
        Err(TextFail::Unsupported)
    }
}

/// One step of typing a text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextStep {
    /// Characters without a line end or a tab, typed as they are.
    Chars(String),
    /// A line end: the Enter key.
    Enter,
    Tab,
}

/// Why a text request did not work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextFail {
    /// This desktop has no way to do it.
    Unsupported,
    /// The OS refused or failed, and why (for the log).
    Failed(String),
}

/// The steps that type `text`: at most [`devicemesh_protocol::MAX_TEXT_CHARS`] characters,
/// line ends as Enter, tabs as Tab, other control characters dropped (`clean_text`).
pub fn text_steps(text: &str) -> Vec<TextStep> {
    let (text, _) = clean_text(text);
    let mut steps = Vec::new();
    let mut run = String::new();
    for c in text.chars() {
        let key = match c {
            '\n' => TextStep::Enter,
            '\t' => TextStep::Tab,
            c => {
                run.push(c);
                continue;
            }
        };
        if !run.is_empty() {
            steps.push(TextStep::Chars(std::mem::take(&mut run)));
        }
        steps.push(key);
    }
    if !run.is_empty() {
        steps.push(TextStep::Chars(run));
    }
    steps
}

/// `text` in pieces of at most `chars` characters, never inside a character.
pub fn text_chunks(text: &str, chars: usize) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let end = rest
            .char_indices()
            .nth(chars)
            .map_or(rest.len(), |(i, _)| i);
        let (head, tail) = rest.split_at(end);
        rest = tail;
        Some(head)
    })
}

/// The answer to a text request (`Type`, `ReadClipboard`), `None` for any other message and in
/// view mode, where the agent drops them already. Typing and reading happen here, once.
pub fn text_reply(sink: &mut dyn InputSink, mode: DesktopMode, msg: &ToAgent) -> Option<TextReply> {
    if !mode.allows_input() {
        return None;
    }
    let failed = |e: TextFail| match e {
        TextFail::Unsupported => TextReply::Unsupported,
        TextFail::Failed(why) => {
            crate::log(&format!("text: {why}"));
            TextReply::Failed
        }
    };
    Some(match msg {
        ToAgent::Type { text } => match sink.type_text(&text_steps(text)) {
            Ok(()) => TextReply::Typed,
            Err(e) => failed(e),
        },
        ToAgent::ReadClipboard => match sink.clipboard() {
            Ok(Some(text)) => match clean_text(&text) {
                (t, _) if t.trim().is_empty() => TextReply::Empty,
                (text, cut) => TextReply::Clipboard { text, cut },
            },
            Ok(None) => TextReply::Empty,
            Err(e) => failed(e),
        },
        _ => return None,
    })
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
        // Text requests answer the viewer: [`text_reply`].
        ToAgent::Hello { .. }
        | ToAgent::Select { .. }
        | ToAgent::Video { .. }
        | ToAgent::Type { .. }
        | ToAgent::ReadClipboard => Ok(()),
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
        Text(Vec<TextStep>),
        Clipboard,
    }

    /// What the fake's [`InputSink::clipboard`] answers; unset, the fake has no clipboard.
    pub type Clip = Arc<Mutex<Option<Result<Option<String>, TextFail>>>>;

    /// Records every call; clones share the record and the clipboard.
    #[derive(Clone, Default)]
    pub struct FakeSink(pub Arc<Mutex<Vec<Call>>>, pub Clip);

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
        fn type_text(&mut self, steps: &[TextStep]) -> Result<(), TextFail> {
            self.push(Call::Text(steps.to_vec()))
                .map_err(TextFail::Failed)
        }
        fn clipboard(&mut self) -> Result<Option<String>, TextFail> {
            self.push(Call::Clipboard).map_err(TextFail::Failed)?;
            self.1
                .lock()
                .map_err(|e| TextFail::Failed(e.to_string()))?
                .clone()
                .unwrap_or(Err(TextFail::Unsupported))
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

    #[test]
    fn long_texts_are_cut_in_whole_characters() {
        let text = "əşğüöçı".repeat(30);
        let chunks: Vec<&str> = text_chunks(&text, 100).collect();
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks.concat(), text);
        assert!(chunks.iter().all(|c| c.chars().count() <= 100));
        assert_eq!(chunks[0].chars().count(), 100);
        assert_eq!(text_chunks("ab", 5).collect::<Vec<_>>(), vec!["ab"]);
        assert_eq!(text_chunks("", 5).count(), 0);
    }

    #[test]
    fn a_text_becomes_runs_of_characters_with_enter_and_tab_between() {
        use TextStep::{Chars, Enter, Tab};
        let c = |s: &str| Chars(s.into());
        assert_eq!(
            text_steps("Salam, Əli!\r\nŞəhər: Gəncə\tüzüm, ögey, çay, ılıq\n\nПривет"),
            vec![
                c("Salam, Əli!"),
                Enter,
                c("Şəhər: Gəncə"),
                Tab,
                c("üzüm, ögey, çay, ılıq"),
                Enter,
                Enter,
                c("Привет"),
            ]
        );
        assert_eq!(text_steps("\nə\r"), vec![Enter, c("ə"), Enter]);
        // Control characters go; nothing to type gives no steps.
        assert_eq!(text_steps("a\u{0}\u{7}b\u{1b}"), vec![c("ab")]);
        assert!(text_steps("\u{0}").is_empty());
        // At most the protocol's limit.
        let long = "ğ".repeat(devicemesh_protocol::MAX_TEXT_CHARS + 10);
        let steps = text_steps(&long);
        let [Chars(run)] = steps.as_slice() else {
            panic!("one run");
        };
        assert_eq!(run.chars().count(), devicemesh_protocol::MAX_TEXT_CHARS);
    }

    #[test]
    fn text_requests_are_typed_or_read_once_in_control_mode_only() {
        let mut sink = FakeSink::default();
        let typed = ToAgent::Type {
            text: "ə\nş".into(),
        };
        assert_eq!(text_reply(&mut sink, DesktopMode::View, &typed), None);
        assert_eq!(
            text_reply(&mut sink, DesktopMode::View, &ToAgent::ReadClipboard),
            None
        );
        assert!(sink.calls().is_empty());
        assert_eq!(
            text_reply(&mut sink, DesktopMode::Control, &typed),
            Some(TextReply::Typed)
        );
        // No clipboard on this fake: not supported here.
        assert_eq!(
            text_reply(&mut sink, DesktopMode::Control, &ToAgent::ReadClipboard),
            Some(TextReply::Unsupported)
        );
        let read = |sink: &mut FakeSink, clip: Result<Option<String>, TextFail>| {
            *sink.1.lock().unwrap() = Some(clip);
            text_reply(sink, DesktopMode::Control, &ToAgent::ReadClipboard)
        };
        assert_eq!(
            read(&mut sink, Ok(Some("Mətn\r\nЁж".into()))),
            Some(TextReply::Clipboard {
                text: "Mətn\nЁж".into(),
                cut: false
            })
        );
        assert_eq!(read(&mut sink, Ok(None)), Some(TextReply::Empty));
        assert_eq!(
            read(&mut sink, Ok(Some(" \n".into()))),
            Some(TextReply::Empty)
        );
        assert_eq!(
            read(&mut sink, Err(TextFail::Failed("no".into()))),
            Some(TextReply::Failed)
        );
        let long = "ç".repeat(devicemesh_protocol::MAX_TEXT_CHARS + 1);
        let Some(TextReply::Clipboard { text, cut }) = read(&mut sink, Ok(Some(long))) else {
            panic!("the clipboard's text");
        };
        assert!(cut);
        assert_eq!(text.chars().count(), devicemesh_protocol::MAX_TEXT_CHARS);
        // Other messages are not text requests; text requests are not `apply`'s.
        assert_eq!(
            text_reply(
                &mut sink,
                DesktopMode::Control,
                &ToAgent::MouseMove { x: 1, y: 1 }
            ),
            None
        );
        let calls = sink.calls();
        let s = shown(0, 0, (100, 100), (100, 100));
        apply(&mut sink, DesktopMode::Control, &s, &typed).unwrap();
        assert_eq!(sink.calls(), calls);
        assert_eq!(
            calls[0],
            Call::Text(vec![
                TextStep::Chars("ə".into()),
                TextStep::Enter,
                TextStep::Chars("ş".into())
            ])
        );
    }
}
