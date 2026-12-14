//! USB HID usage IDs (keyboard page 0x07, the key codes of the desktop protocol) to keys.
//!
//! A usage ID names a key position on a US layout. Letters, digits and punctuation become the
//! character of that key on a US layout without Shift; the input backend presses the key that
//! gives this character, and Shift or another modifier the viewer holds applies as usual.
//! Unknown codes give `None` and are ignored.

/// Left or right modifier key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// A key the input backends know.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// A letter (lower case), digit or punctuation key: its character on a US layout.
    Char(char),
    Enter,
    Escape,
    Backspace,
    Tab,
    Space,
    CapsLock,
    /// F1 to F24.
    F(u8),
    PrintScreen,
    ScrollLock,
    Pause,
    Insert,
    Home,
    PageUp,
    Delete,
    End,
    PageDown,
    Right,
    Left,
    Down,
    Up,
    NumLock,
    Control(Side),
    Shift(Side),
    Alt(Side),
    /// Windows key, Command on macOS, Super on Linux.
    Meta(Side),
}

/// The key of a HID usage ID, `None` for codes the helper does not handle.
pub fn from_hid(code: u16) -> Option<Key> {
    Some(match code {
        // a to z.
        0x04..=0x1D => Key::Char(char::from(b'a' + (code - 0x04) as u8)),
        // 1 to 9, then 0.
        0x1E..=0x26 => Key::Char(char::from(b'1' + (code - 0x1E) as u8)),
        0x27 => Key::Char('0'),
        0x28 => Key::Enter,
        0x29 => Key::Escape,
        0x2A => Key::Backspace,
        0x2B => Key::Tab,
        0x2C => Key::Space,
        0x2D => Key::Char('-'),
        0x2E => Key::Char('='),
        0x2F => Key::Char('['),
        0x30 => Key::Char(']'),
        0x31 => Key::Char('\\'),
        0x33 => Key::Char(';'),
        0x34 => Key::Char('\''),
        0x35 => Key::Char('`'),
        0x36 => Key::Char(','),
        0x37 => Key::Char('.'),
        0x38 => Key::Char('/'),
        0x39 => Key::CapsLock,
        0x3A..=0x45 => Key::F((code - 0x3A) as u8 + 1),
        0x46 => Key::PrintScreen,
        0x47 => Key::ScrollLock,
        0x48 => Key::Pause,
        0x49 => Key::Insert,
        0x4A => Key::Home,
        0x4B => Key::PageUp,
        0x4C => Key::Delete,
        0x4D => Key::End,
        0x4E => Key::PageDown,
        0x4F => Key::Right,
        0x50 => Key::Left,
        0x51 => Key::Down,
        0x52 => Key::Up,
        0x53 => Key::NumLock,
        0x68..=0x73 => Key::F((code - 0x68) as u8 + 13),
        0xE0 => Key::Control(Side::Left),
        0xE1 => Key::Shift(Side::Left),
        0xE2 => Key::Alt(Side::Left),
        0xE3 => Key::Meta(Side::Left),
        0xE4 => Key::Control(Side::Right),
        0xE5 => Key::Shift(Side::Right),
        0xE6 => Key::Alt(Side::Right),
        0xE7 => Key::Meta(Side::Right),
        _ => return None,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn letters_digits_and_named_keys() {
        assert_eq!(from_hid(0x04), Some(Key::Char('a')));
        assert_eq!(from_hid(0x10), Some(Key::Char('m')));
        assert_eq!(from_hid(0x1D), Some(Key::Char('z')));
        assert_eq!(from_hid(0x1E), Some(Key::Char('1')));
        assert_eq!(from_hid(0x26), Some(Key::Char('9')));
        assert_eq!(from_hid(0x27), Some(Key::Char('0')));
        assert_eq!(from_hid(0x28), Some(Key::Enter));
        assert_eq!(from_hid(0x29), Some(Key::Escape));
        assert_eq!(from_hid(0x2A), Some(Key::Backspace));
        assert_eq!(from_hid(0x2B), Some(Key::Tab));
        assert_eq!(from_hid(0x2C), Some(Key::Space));
        assert_eq!(from_hid(0x4F), Some(Key::Right));
        assert_eq!(from_hid(0x50), Some(Key::Left));
        assert_eq!(from_hid(0x51), Some(Key::Down));
        assert_eq!(from_hid(0x52), Some(Key::Up));
        assert_eq!(from_hid(0x3A), Some(Key::F(1)));
        assert_eq!(from_hid(0x45), Some(Key::F(12)));
        assert_eq!(from_hid(0x68), Some(Key::F(13)));
        assert_eq!(from_hid(0x73), Some(Key::F(24)));
        assert_eq!(from_hid(0x2D), Some(Key::Char('-')));
        assert_eq!(from_hid(0x35), Some(Key::Char('`')));
        assert_eq!(from_hid(0x38), Some(Key::Char('/')));
        assert_eq!(from_hid(0x4A), Some(Key::Home));
        assert_eq!(from_hid(0x4E), Some(Key::PageDown));
        assert_eq!(from_hid(0x4C), Some(Key::Delete));
        assert_eq!(from_hid(0xE0), Some(Key::Control(Side::Left)));
        assert_eq!(from_hid(0xE1), Some(Key::Shift(Side::Left)));
        assert_eq!(from_hid(0xE6), Some(Key::Alt(Side::Right)));
        assert_eq!(from_hid(0xE7), Some(Key::Meta(Side::Right)));
    }

    #[test]
    fn unknown_codes_are_none_and_no_two_codes_share_a_key() {
        for code in [
            0x00, 0x01, 0x03, 0x32, 0x54, 0x64, 0x67, 0x74, 0xDF, 0xE8, 0xFFFF,
        ] {
            assert_eq!(from_hid(code), None, "{code:#x}");
        }
        let mut seen = std::collections::HashMap::new();
        for code in 0..=0xFFu16 {
            if let Some(key) = from_hid(code)
                && let Some(other) = seen.insert(format!("{key:?}"), code)
            {
                panic!("{code:#x} and {other:#x} are both {key:?}");
            }
        }
        // Every key the viewer sends (its table in apps/viewer/src/keymap.rs) is known, except
        // IntlBackslash (0x64), which has no fixed character.
        let viewer = (0x04..=0x31)
            .chain(0x33..=0x53)
            .chain(0x68..=0x73)
            .chain(0xE0..=0xE7);
        for code in viewer {
            assert!(from_hid(code).is_some(), "{code:#x}");
        }
    }
}
