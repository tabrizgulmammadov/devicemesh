//! egui keys to USB HID usage IDs on the keyboard page (0x07), the key codes of the desktop
//! protocol. A usage ID names a key position on a US layout, so the viewer maps the physical key
//! where egui knows it; the device's own layout then gives the character. egui reports the
//! modifier keys (Shift, Control, Alt, Super) as keys of their own, left and right.

use eframe::egui::Key;

/// The usage ID of a key, `None` for keys without a fixed place (Copy, Paste and the like).
pub fn hid_usage(key: Key) -> Option<u16> {
    use Key::*;
    let letters = [
        A, B, C, D, E, F, G, H, I, J, K, L, M, N, O, P, Q, R, S, T, U, V, W, X, Y, Z,
    ];
    if let Some(i) = letters.iter().position(|k| *k == key) {
        return Some(0x04 + i as u16);
    }
    // 1 to 9, then 0, as on the keyboard row.
    let digits = [Num1, Num2, Num3, Num4, Num5, Num6, Num7, Num8, Num9, Num0];
    if let Some(i) = digits.iter().position(|k| *k == key) {
        return Some(0x1E + i as u16);
    }
    let f1_f12 = [F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12];
    if let Some(i) = f1_f12.iter().position(|k| *k == key) {
        return Some(0x3A + i as u16);
    }
    let f13_f24 = [F13, F14, F15, F16, F17, F18, F19, F20, F21, F22, F23, F24];
    if let Some(i) = f13_f24.iter().position(|k| *k == key) {
        return Some(0x68 + i as u16);
    }
    Some(match key {
        Enter => 0x28,
        Escape => 0x29,
        Backspace => 0x2A,
        Tab => 0x2B,
        Space => 0x2C,
        Minus => 0x2D,
        Equals => 0x2E,
        OpenBracket => 0x2F,
        CloseBracket => 0x30,
        Backslash => 0x31,
        Semicolon => 0x33,
        Quote => 0x34,
        Backtick => 0x35,
        Comma => 0x36,
        Period => 0x37,
        Slash => 0x38,
        Insert => 0x49,
        Home => 0x4A,
        PageUp => 0x4B,
        Delete => 0x4C,
        End => 0x4D,
        PageDown => 0x4E,
        ArrowRight => 0x4F,
        ArrowLeft => 0x50,
        ArrowDown => 0x51,
        ArrowUp => 0x52,
        CapsLock => 0x39,
        PrintScreen => 0x46,
        ScrollLock => 0x47,
        Pause => 0x48,
        NumLock => 0x53,
        IntlBackslash => 0x64,
        ControlLeft => 0xE0,
        ShiftLeft => 0xE1,
        AltLeft => 0xE2,
        SuperLeft => 0xE3,
        ControlRight => 0xE4,
        ShiftRight => 0xE5,
        AltRight => 0xE6,
        SuperRight => 0xE7,
        _ => return None,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn letters_digits_and_named_keys_have_their_usage_ids() {
        assert_eq!(hid_usage(Key::A), Some(0x04));
        assert_eq!(hid_usage(Key::M), Some(0x10));
        assert_eq!(hid_usage(Key::Z), Some(0x1D));
        assert_eq!(hid_usage(Key::Num1), Some(0x1E));
        assert_eq!(hid_usage(Key::Num9), Some(0x26));
        assert_eq!(hid_usage(Key::Num0), Some(0x27));
        assert_eq!(hid_usage(Key::Enter), Some(0x28));
        assert_eq!(hid_usage(Key::Escape), Some(0x29));
        assert_eq!(hid_usage(Key::Backspace), Some(0x2A));
        assert_eq!(hid_usage(Key::Tab), Some(0x2B));
        assert_eq!(hid_usage(Key::Space), Some(0x2C));
        assert_eq!(hid_usage(Key::ArrowRight), Some(0x4F));
        assert_eq!(hid_usage(Key::ArrowLeft), Some(0x50));
        assert_eq!(hid_usage(Key::ArrowDown), Some(0x51));
        assert_eq!(hid_usage(Key::ArrowUp), Some(0x52));
        assert_eq!(hid_usage(Key::F1), Some(0x3A));
        assert_eq!(hid_usage(Key::F12), Some(0x45));
        assert_eq!(hid_usage(Key::F13), Some(0x68));
        assert_eq!(hid_usage(Key::Delete), Some(0x4C));
        assert_eq!(hid_usage(Key::Slash), Some(0x38));
        assert_eq!(hid_usage(Key::ControlLeft), Some(0xE0));
        assert_eq!(hid_usage(Key::ShiftLeft), Some(0xE1));
        assert_eq!(hid_usage(Key::AltLeft), Some(0xE2));
        assert_eq!(hid_usage(Key::SuperLeft), Some(0xE3));
        assert_eq!(hid_usage(Key::ControlRight), Some(0xE4));
        assert_eq!(hid_usage(Key::AltRight), Some(0xE6));
        assert_eq!(hid_usage(Key::SuperRight), Some(0xE7));
    }

    #[test]
    fn keys_without_a_place_have_none_and_no_two_keys_share_an_id() {
        assert_eq!(hid_usage(Key::Copy), None);
        assert_eq!(hid_usage(Key::Paste), None);
        assert_eq!(hid_usage(Key::Questionmark), None);
        let mut seen = std::collections::HashMap::new();
        for key in Key::ALL {
            if let Some(code) = hid_usage(*key) {
                assert!(
                    (0x04..=0x73).contains(&code) || (0xE0..=0xE7).contains(&code),
                    "{key:?} has {code:#x}, outside the keyboard keys"
                );
                if let Some(other) = seen.insert(code, *key) {
                    panic!("{key:?} and {other:?} both have {code:#x}");
                }
            }
        }
    }
}
