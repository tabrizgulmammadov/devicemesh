//! Windows + L from the viewer locks a Windows device.
//!
//! Windows takes Windows + L only from the real keyboard: injected with `SendInput`, it does
//! nothing. So the Windows key from the viewer waits here until the next key: L locks the
//! session with `LockWorkStation`, any other key goes on with the Windows key held, and the
//! Windows key alone is pressed and released as sent, so the Start menu still opens.

use crate::input::{InputSink, TextFail, TextStep};
use crate::keys::{Key, Side};
use devicemesh_protocol::Button;

/// The Windows key's state between the viewer and the sink.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Meta {
    Up,
    /// Down from the viewer, not yet sent to the sink.
    Waiting(Side),
    /// Down from the viewer and sent to the sink.
    Sent(Side),
    /// Down from the viewer and used for a lock: its release and L's release are dropped.
    Locked(Side),
}

/// An input sink that turns Windows + L into a lock.
pub struct WinLock<S, L> {
    inner: S,
    lock: L,
    meta: Meta,
}

impl<S: InputSink, L: FnMut() -> Result<(), String>> WinLock<S, L> {
    pub fn new(inner: S, lock: L) -> Self {
        Self {
            inner,
            lock,
            meta: Meta::Up,
        }
    }

    /// Sends a waiting Windows key, before a key or button that goes with it.
    fn flush(&mut self) -> Result<(), String> {
        if let Meta::Waiting(side) = self.meta {
            self.meta = Meta::Sent(side);
            self.inner.key(Key::Meta(side), true)?;
        }
        Ok(())
    }
}

impl<S: InputSink, L: FnMut() -> Result<(), String>> InputSink for WinLock<S, L> {
    fn mouse_move(&mut self, x: i32, y: i32) -> Result<(), String> {
        self.inner.mouse_move(x, y)
    }

    fn button(&mut self, button: Button, down: bool) -> Result<(), String> {
        self.flush()?;
        self.inner.button(button, down)
    }

    fn wheel(&mut self, dx: i32, dy: i32) -> Result<(), String> {
        self.flush()?;
        self.inner.wheel(dx, dy)
    }

    fn key(&mut self, key: Key, down: bool) -> Result<(), String> {
        match (key, down, self.meta) {
            (Key::Meta(side), true, Meta::Up) => {
                self.meta = Meta::Waiting(side);
                Ok(())
            }
            (Key::Meta(_), false, Meta::Waiting(side)) => {
                self.meta = Meta::Up;
                self.inner.key(Key::Meta(side), true)?;
                self.inner.key(Key::Meta(side), false)
            }
            (Key::Meta(_), false, Meta::Locked(_)) => {
                self.meta = Meta::Up;
                Ok(())
            }
            (Key::Meta(_), false, Meta::Sent(side)) => {
                self.meta = Meta::Up;
                self.inner.key(Key::Meta(side), false)
            }
            (Key::Char('l'), true, Meta::Waiting(side)) => {
                self.meta = Meta::Locked(side);
                (self.lock)()
            }
            (Key::Char('l'), false, Meta::Locked(_)) => Ok(()),
            _ => {
                self.flush()?;
                self.inner.key(key, down)
            }
        }
    }

    fn allowed(&mut self) -> bool {
        self.inner.allowed()
    }

    fn type_text(&mut self, steps: &[TextStep]) -> Result<(), TextFail> {
        // A waiting Windows key goes first, as it would before a key.
        self.flush().map_err(TextFail::Failed)?;
        self.inner.type_text(steps)
    }

    fn clipboard(&mut self) -> Result<Option<String>, TextFail> {
        self.inner.clipboard()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Default)]
    struct Log(Rc<RefCell<Vec<String>>>);

    impl InputSink for Log {
        fn mouse_move(&mut self, x: i32, y: i32) -> Result<(), String> {
            self.0.borrow_mut().push(format!("move {x} {y}"));
            Ok(())
        }
        fn button(&mut self, button: Button, down: bool) -> Result<(), String> {
            self.0.borrow_mut().push(format!("{button:?} {down}"));
            Ok(())
        }
        fn wheel(&mut self, dx: i32, dy: i32) -> Result<(), String> {
            self.0.borrow_mut().push(format!("wheel {dx} {dy}"));
            Ok(())
        }
        fn key(&mut self, key: Key, down: bool) -> Result<(), String> {
            self.0.borrow_mut().push(format!("{key:?} {down}"));
            Ok(())
        }
    }

    type Shared = Rc<RefCell<Vec<String>>>;

    fn sink() -> (WinLock<Log, impl FnMut() -> Result<(), String>>, Shared) {
        let log = Rc::new(RefCell::new(Vec::new()));
        let locks = log.clone();
        let s = WinLock::new(Log(log.clone()), move || {
            locks.borrow_mut().push("lock".to_string());
            Ok(())
        });
        (s, log)
    }

    const WIN: Key = Key::Meta(Side::Left);
    const L: Key = Key::Char('l');

    #[test]
    fn windows_l_locks_and_sends_no_key() {
        let (mut s, log) = sink();
        for (k, d) in [(WIN, true), (L, true), (L, false), (WIN, false)] {
            s.key(k, d).unwrap();
        }
        assert_eq!(*log.borrow(), ["lock"]);
    }

    #[test]
    fn windows_key_alone_is_pressed_and_released() {
        let (mut s, log) = sink();
        s.key(WIN, true).unwrap();
        s.key(WIN, false).unwrap();
        assert_eq!(*log.borrow(), ["Meta(Left) true", "Meta(Left) false"]);
    }

    #[test]
    fn windows_with_another_key_goes_on_held() {
        let (mut s, log) = sink();
        for (k, d) in [
            (WIN, true),
            (Key::Char('e'), true),
            (Key::Char('e'), false),
            (WIN, false),
        ] {
            s.key(k, d).unwrap();
        }
        assert_eq!(
            *log.borrow(),
            [
                "Meta(Left) true",
                "Char('e') true",
                "Char('e') false",
                "Meta(Left) false"
            ]
        );
    }

    #[test]
    fn l_without_windows_is_typed() {
        let (mut s, log) = sink();
        s.key(L, true).unwrap();
        s.key(L, false).unwrap();
        assert_eq!(*log.borrow(), ["Char('l') true", "Char('l') false"]);
    }

    #[test]
    fn a_click_with_windows_held_sends_the_windows_key_first() {
        let (mut s, log) = sink();
        s.key(WIN, true).unwrap();
        s.button(Button::Left, true).unwrap();
        assert_eq!(*log.borrow(), ["Meta(Left) true", "Left true"]);
    }
}
