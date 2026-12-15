//! Keys and mouse buttons to Linux evdev codes, for the Wayland program (ADR 0028 Decision 5).
//!
//! The RemoteDesktop portal's `NotifyPointerButton` takes Linux evdev button codes (`BTN_*`).
//! `NotifyKeyboardKeycode` takes a key code; the portal spec does not say that it is an evdev
//! code (not verified), but libei uses evdev codes, so this table gives evdev codes (`KEY_*`)
//! for both.
//!
//! The numbers come from `linux/input-event-codes.h` (Ubuntu 24.04, `linux-libc-dev`
//! 6.8.0). A key is the key position on a US layout, as [`crate::keys::from_hid`] names it, so
//! `Key::Char('a')` is `KEY_A` and `Key::Char('[')` is `KEY_LEFTBRACE`; the desktop's own layout
//! then decides the character. Print Screen is `KEY_SYSRQ` (99), the code the kernel and
//! xkeyboard-config's `evdev` key codes (`<PRSC> = 107`, evdev + 8) use for that key, not
//! `KEY_PRINT` (210, "AC Print").
//!
//! The module needs no OS, so its tests run everywhere.

use crate::keys::{Key, Side};
use devicemesh_protocol::Button;

// From linux/input-event-codes.h.
const KEY_ESC: u32 = 1;
const KEY_1: u32 = 2;
const KEY_0: u32 = 11;
const KEY_MINUS: u32 = 12;
const KEY_EQUAL: u32 = 13;
const KEY_BACKSPACE: u32 = 14;
const KEY_TAB: u32 = 15;
const KEY_Q: u32 = 16;
const KEY_W: u32 = 17;
const KEY_E: u32 = 18;
const KEY_R: u32 = 19;
const KEY_T: u32 = 20;
const KEY_Y: u32 = 21;
const KEY_U: u32 = 22;
const KEY_I: u32 = 23;
const KEY_O: u32 = 24;
const KEY_P: u32 = 25;
const KEY_LEFTBRACE: u32 = 26;
const KEY_RIGHTBRACE: u32 = 27;
const KEY_ENTER: u32 = 28;
const KEY_LEFTCTRL: u32 = 29;
const KEY_A: u32 = 30;
const KEY_S: u32 = 31;
const KEY_D: u32 = 32;
const KEY_F: u32 = 33;
const KEY_G: u32 = 34;
const KEY_H: u32 = 35;
const KEY_J: u32 = 36;
const KEY_K: u32 = 37;
const KEY_L: u32 = 38;
const KEY_SEMICOLON: u32 = 39;
const KEY_APOSTROPHE: u32 = 40;
const KEY_GRAVE: u32 = 41;
const KEY_LEFTSHIFT: u32 = 42;
const KEY_BACKSLASH: u32 = 43;
const KEY_Z: u32 = 44;
const KEY_X: u32 = 45;
const KEY_C: u32 = 46;
const KEY_V: u32 = 47;
const KEY_B: u32 = 48;
const KEY_N: u32 = 49;
const KEY_M: u32 = 50;
const KEY_COMMA: u32 = 51;
const KEY_DOT: u32 = 52;
const KEY_SLASH: u32 = 53;
const KEY_RIGHTSHIFT: u32 = 54;
const KEY_LEFTALT: u32 = 56;
const KEY_SPACE: u32 = 57;
const KEY_CAPSLOCK: u32 = 58;
/// F1 to F10 are 59 to 68.
const KEY_F1: u32 = 59;
const KEY_NUMLOCK: u32 = 69;
const KEY_SCROLLLOCK: u32 = 70;
const KEY_F11: u32 = 87;
const KEY_F12: u32 = 88;
const KEY_RIGHTCTRL: u32 = 97;
const KEY_SYSRQ: u32 = 99;
const KEY_RIGHTALT: u32 = 100;
const KEY_HOME: u32 = 102;
const KEY_UP: u32 = 103;
const KEY_PAGEUP: u32 = 104;
const KEY_LEFT: u32 = 105;
const KEY_RIGHT: u32 = 106;
const KEY_END: u32 = 107;
const KEY_DOWN: u32 = 108;
const KEY_PAGEDOWN: u32 = 109;
const KEY_INSERT: u32 = 110;
const KEY_DELETE: u32 = 111;
const KEY_PAUSE: u32 = 119;
const KEY_LEFTMETA: u32 = 125;
const KEY_RIGHTMETA: u32 = 126;
/// F13 to F24 are 183 to 194.
const KEY_F13: u32 = 183;
const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;

/// The evdev key code of a key, `None` for a character that is no key on a US layout or a
/// function key outside F1 to F24 ([`crate::keys::from_hid`] makes neither).
pub fn key_code(key: Key) -> Option<u32> {
    Some(match key {
        Key::Char(c) => char_code(c)?,
        Key::Enter => KEY_ENTER,
        Key::Escape => KEY_ESC,
        Key::Backspace => KEY_BACKSPACE,
        Key::Tab => KEY_TAB,
        Key::Space => KEY_SPACE,
        Key::CapsLock => KEY_CAPSLOCK,
        Key::F(n @ 1..=10) => KEY_F1 + u32::from(n - 1),
        Key::F(11) => KEY_F11,
        Key::F(12) => KEY_F12,
        Key::F(n @ 13..=24) => KEY_F13 + u32::from(n - 13),
        Key::F(_) => return None,
        Key::PrintScreen => KEY_SYSRQ,
        Key::ScrollLock => KEY_SCROLLLOCK,
        Key::Pause => KEY_PAUSE,
        Key::Insert => KEY_INSERT,
        Key::Home => KEY_HOME,
        Key::PageUp => KEY_PAGEUP,
        Key::Delete => KEY_DELETE,
        Key::End => KEY_END,
        Key::PageDown => KEY_PAGEDOWN,
        Key::Right => KEY_RIGHT,
        Key::Left => KEY_LEFT,
        Key::Down => KEY_DOWN,
        Key::Up => KEY_UP,
        Key::NumLock => KEY_NUMLOCK,
        Key::Control(Side::Left) => KEY_LEFTCTRL,
        Key::Control(Side::Right) => KEY_RIGHTCTRL,
        Key::Shift(Side::Left) => KEY_LEFTSHIFT,
        Key::Shift(Side::Right) => KEY_RIGHTSHIFT,
        Key::Alt(Side::Left) => KEY_LEFTALT,
        Key::Alt(Side::Right) => KEY_RIGHTALT,
        Key::Meta(Side::Left) => KEY_LEFTMETA,
        Key::Meta(Side::Right) => KEY_RIGHTMETA,
    })
}

/// The key of a character on a US layout without Shift.
fn char_code(c: char) -> Option<u32> {
    Some(match c {
        'a' => KEY_A,
        'b' => KEY_B,
        'c' => KEY_C,
        'd' => KEY_D,
        'e' => KEY_E,
        'f' => KEY_F,
        'g' => KEY_G,
        'h' => KEY_H,
        'i' => KEY_I,
        'j' => KEY_J,
        'k' => KEY_K,
        'l' => KEY_L,
        'm' => KEY_M,
        'n' => KEY_N,
        'o' => KEY_O,
        'p' => KEY_P,
        'q' => KEY_Q,
        'r' => KEY_R,
        's' => KEY_S,
        't' => KEY_T,
        'u' => KEY_U,
        'v' => KEY_V,
        'w' => KEY_W,
        'x' => KEY_X,
        'y' => KEY_Y,
        'z' => KEY_Z,
        // KEY_1 to KEY_9 are 2 to 10, KEY_0 is 11 (the row order, not the digit order).
        '1'..='9' => KEY_1 + (u32::from(c) - u32::from('1')),
        '0' => KEY_0,
        '-' => KEY_MINUS,
        '=' => KEY_EQUAL,
        '[' => KEY_LEFTBRACE,
        ']' => KEY_RIGHTBRACE,
        '\\' => KEY_BACKSLASH,
        ';' => KEY_SEMICOLON,
        '\'' => KEY_APOSTROPHE,
        '`' => KEY_GRAVE,
        ',' => KEY_COMMA,
        '.' => KEY_DOT,
        '/' => KEY_SLASH,
        _ => return None,
    })
}

/// The evdev code of a mouse button, for `NotifyPointerButton`.
pub fn button_code(button: Button) -> u32 {
    match button {
        Button::Left => BTN_LEFT,
        Button::Right => BTN_RIGHT,
        Button::Middle => BTN_MIDDLE,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::keys;
    use std::collections::HashMap;

    /// Every key the HID table makes.
    fn hid_keys() -> Vec<(u16, Key)> {
        (0..=0xFFu16)
            .filter_map(|code| keys::from_hid(code).map(|key| (code, key)))
            .collect()
    }

    #[test]
    fn every_hid_key_has_a_code_and_no_two_keys_share_one() {
        let keys = hid_keys();
        // 99 today: 0x04-0x31, 0x33-0x53, 0x68-0x73, 0xE0-0xE7.
        assert!(keys.len() >= 99, "{}", keys.len());
        let mut seen: HashMap<u32, Key> = HashMap::new();
        for (hid, key) in keys {
            let code = key_code(key).unwrap_or_else(|| panic!("{hid:#x} {key:?} has no code"));
            if let Some(other) = seen.insert(code, key) {
                panic!("{key:?} and {other:?} are both {code}");
            }
        }
    }

    #[test]
    fn codes_match_the_header() {
        // Values read from linux/input-event-codes.h (linux-libc-dev 6.8.0, Ubuntu 24.04).
        let checks = [
            (Key::Char('a'), 30),
            (Key::Char('z'), 44),
            (Key::Char('1'), 2),
            (Key::Char('9'), 10),
            (Key::Char('0'), 11),
            (Key::Char('`'), 41),
            (Key::Char('/'), 53),
            (Key::Enter, 28),
            (Key::Escape, 1),
            (Key::Shift(Side::Left), 42),
            (Key::Meta(Side::Right), 126),
            (Key::F(1), 59),
            (Key::F(10), 68),
            (Key::F(11), 87),
            (Key::F(12), 88),
            (Key::F(13), 183),
            (Key::F(24), 194),
            (Key::PrintScreen, 99),
            (Key::Pause, 119),
            (Key::Delete, 111),
        ];
        for (key, code) in checks {
            assert_eq!(key_code(key), Some(code), "{key:?}");
        }
        assert_eq!(button_code(Button::Left), 0x110);
        assert_eq!(button_code(Button::Right), 0x111);
        assert_eq!(button_code(Button::Middle), 0x112);
    }

    #[test]
    fn keys_outside_the_table_are_none() {
        for key in [
            Key::Char('A'),
            Key::Char('!'),
            Key::Char('é'),
            Key::F(0),
            Key::F(25),
        ] {
            assert_eq!(key_code(key), None, "{key:?}");
        }
    }

    /// The `KEY_*` name of each key, written from the names (not the numbers), to compare the
    /// table with the header when the header is installed (Linux with linux-libc-dev).
    fn header_name(key: Key) -> String {
        let side = |s: Side, left: &str, right: &str| match s {
            Side::Left => left.to_string(),
            Side::Right => right.to_string(),
        };
        let name = match key {
            Key::Char(c) if c.is_ascii_alphanumeric() => c.to_ascii_uppercase().to_string(),
            Key::Char(c) => match c {
                '-' => "MINUS",
                '=' => "EQUAL",
                '[' => "LEFTBRACE",
                ']' => "RIGHTBRACE",
                '\\' => "BACKSLASH",
                ';' => "SEMICOLON",
                '\'' => "APOSTROPHE",
                '`' => "GRAVE",
                ',' => "COMMA",
                '.' => "DOT",
                '/' => "SLASH",
                _ => panic!("no name for {c:?}"),
            }
            .to_string(),
            Key::Enter => "ENTER".into(),
            Key::Escape => "ESC".into(),
            Key::Backspace => "BACKSPACE".into(),
            Key::Tab => "TAB".into(),
            Key::Space => "SPACE".into(),
            Key::CapsLock => "CAPSLOCK".into(),
            Key::F(n) => format!("F{n}"),
            Key::PrintScreen => "SYSRQ".into(),
            Key::ScrollLock => "SCROLLLOCK".into(),
            Key::Pause => "PAUSE".into(),
            Key::Insert => "INSERT".into(),
            Key::Home => "HOME".into(),
            Key::PageUp => "PAGEUP".into(),
            Key::Delete => "DELETE".into(),
            Key::End => "END".into(),
            Key::PageDown => "PAGEDOWN".into(),
            Key::Right => "RIGHT".into(),
            Key::Left => "LEFT".into(),
            Key::Down => "DOWN".into(),
            Key::Up => "UP".into(),
            Key::NumLock => "NUMLOCK".into(),
            Key::Control(s) => side(s, "LEFTCTRL", "RIGHTCTRL"),
            Key::Shift(s) => side(s, "LEFTSHIFT", "RIGHTSHIFT"),
            Key::Alt(s) => side(s, "LEFTALT", "RIGHTALT"),
            Key::Meta(s) => side(s, "LEFTMETA", "RIGHTMETA"),
        };
        format!("KEY_{name}")
    }

    /// `#define NAME VALUE` lines of the header, decimal or hex values only.
    fn parse_header(text: &str) -> HashMap<String, u32> {
        let mut defines = HashMap::new();
        for line in text.lines() {
            let mut words = line.split_whitespace();
            if words.next() != Some("#define") {
                continue;
            }
            let (Some(name), Some(value)) = (words.next(), words.next()) else {
                continue;
            };
            let value = match value.strip_prefix("0x") {
                Some(hex) => u32::from_str_radix(hex, 16).ok(),
                None => value.parse().ok(),
            };
            if let Some(value) = value {
                defines.insert(name.to_string(), value);
            }
        }
        defines
    }

    #[test]
    fn table_matches_the_installed_header() {
        let path = "/usr/include/linux/input-event-codes.h";
        let Ok(text) = std::fs::read_to_string(path) else {
            eprintln!("{path} not installed; skipped");
            return;
        };
        let defines = parse_header(&text);
        for (hid, key) in hid_keys() {
            let name = header_name(key);
            let want = *defines
                .get(&name)
                .unwrap_or_else(|| panic!("{name} not in {path}"));
            assert_eq!(key_code(key), Some(want), "{hid:#x} {key:?} {name}");
        }
        for (button, name) in [
            (Button::Left, "BTN_LEFT"),
            (Button::Right, "BTN_RIGHT"),
            (Button::Middle, "BTN_MIDDLE"),
        ] {
            assert_eq!(Some(&button_code(button)), defines.get(name), "{name}");
        }
    }
}
