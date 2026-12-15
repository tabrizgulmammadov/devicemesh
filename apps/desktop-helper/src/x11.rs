//! Linux X11: monitors from RandR, capture with `GetImage`, input with XTEST. All through the X
//! protocol in Rust (`x11rb`), with one connection per object, so the build needs no C library.
//! The spike saw `xcap` fail some captures because it opens a new connection each time (ADR 0026,
//! Spike results); here a broken connection is opened again a few times before a capture fails.
//!
//! Wayland sessions are served by `devicemesh-desktop-wayland` through the portal (ADR 0028,
//! the `wayland` module), not here.

use crate::capture::{Capturer, Frame};
use crate::control::Backend;
use crate::input::InputSink;
use crate::keys::{Key, Side};
use devicemesh_protocol::{Button, Monitor};
use std::collections::HashMap;
use x11rb::connection::{Connection, RequestConnection};
use x11rb::errors::ReplyError;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{self, ConnectionExt as _, ImageFormat, ImageOrder, Window};
use x11rb::protocol::xtest::{self, ConnectionExt as _};
use x11rb::rust_connection::RustConnection;

/// Captures tried again on a new connection before one fails.
const RECONNECTS: u32 = 3;

/// The X11 backend: the display from `DISPLAY`.
pub struct X11;

impl Backend for X11 {
    fn capturer(&self) -> Result<Box<dyn Capturer>, String> {
        Ok(Box::new(X11Screen::connect(None)?))
    }

    fn input(&self) -> Result<Box<dyn InputSink>, String> {
        Ok(Box::new(X11Input::connect(None)?))
    }
}

struct Display {
    conn: RustConnection,
    root: Window,
}

fn open(display: Option<&str>) -> Result<Display, String> {
    let (conn, screen) = x11rb::connect(display).map_err(|e| format!("X11: {e}"))?;
    let root = conn.setup().roots.get(screen).ok_or("X11: no screen")?.root;
    Ok(Display { conn, root })
}

fn err(e: impl std::fmt::Display) -> String {
    format!("X11: {e}")
}

/// The monitors and screen of one display.
pub struct X11Screen {
    display: Option<String>,
    x: Display,
    rects: HashMap<u32, (i16, i16, u16, u16)>,
}

impl X11Screen {
    /// `display` like `:1`; `None` for `DISPLAY`.
    pub fn connect(display: Option<&str>) -> Result<Self, String> {
        Ok(Self {
            display: display.map(str::to_owned),
            x: open(display)?,
            rects: HashMap::new(),
        })
    }

    fn list(&mut self) -> Result<Vec<Monitor>, Fail> {
        let conn = &self.x.conn;
        let mut out = Vec::new();
        // RandR 1.5 monitors; without RandR, the whole screen is monitor 0.
        let randr = conn
            .extension_information(x11rb::protocol::randr::X11_EXTENSION_NAME)?
            .is_some();
        if randr {
            let reply = conn.randr_get_monitors(self.x.root, true)?.reply()?;
            for m in reply.monitors {
                if m.width == 0 || m.height == 0 {
                    continue;
                }
                let name = conn.get_atom_name(m.name)?.reply()?.name;
                // xcap's id on X11: the first RandR output of the monitor.
                let id = m.outputs.first().copied().unwrap_or(m.name);
                out.push(Monitor {
                    id,
                    name: String::from_utf8_lossy(&name).into_owned(),
                    x: i32::from(m.x),
                    y: i32::from(m.y),
                    width: m.width,
                    height: m.height,
                    primary: m.primary,
                });
            }
        }
        if out.is_empty()
            && let Some(screen) = conn.setup().roots.iter().find(|s| s.root == self.x.root)
        {
            out.push(Monitor {
                id: 0,
                name: "screen".into(),
                x: 0,
                y: 0,
                width: screen.width_in_pixels,
                height: screen.height_in_pixels,
                primary: true,
            });
        }
        self.rects = out
            .iter()
            .map(|m| (m.id, (m.x as i16, m.y as i16, m.width, m.height)))
            .collect();
        Ok(out)
    }

    fn grab(&mut self, id: u32) -> Result<Frame, Fail> {
        if !self.rects.contains_key(&id) {
            self.list()?;
        }
        let &(x, y, w, h) = self
            .rects
            .get(&id)
            .ok_or_else(|| Fail::Other(format!("no monitor {id}")))?;
        let conn = &self.x.conn;
        let reply = conn
            .get_image(ImageFormat::Z_PIXMAP, self.x.root, x, y, w, h, !0)?
            .reply()?;
        let setup = conn.setup();
        let bpp = setup
            .pixmap_formats
            .iter()
            .find(|f| f.depth == reply.depth)
            .map(|f| f.bits_per_pixel);
        if bpp != Some(32) || setup.image_byte_order != ImageOrder::LSB_FIRST {
            return Err(Fail::Other(format!(
                "depth {} is not supported, only 32 bit pixels with the low byte first",
                reply.depth
            )));
        }
        // 32 bits a pixel, least significant byte first: B, G, R and a byte with no meaning.
        let mut bgra = reply.data;
        for px in bgra.as_chunks_mut::<4>().0 {
            px[3] = 0xFF;
        }
        Frame::new(u32::from(w), u32::from(h), bgra).map_err(Fail::Other)
    }

    /// Open the display again after the connection broke.
    fn reconnect(&mut self) -> Result<(), String> {
        self.x = open(self.display.as_deref())?;
        self.rects.clear();
        Ok(())
    }
}

/// Why a request failed: the connection broke (open it again) or anything else.
enum Fail {
    Broken(String),
    Other(String),
}

impl From<x11rb::errors::ConnectionError> for Fail {
    fn from(e: x11rb::errors::ConnectionError) -> Self {
        Fail::Broken(e.to_string())
    }
}

impl From<ReplyError> for Fail {
    fn from(e: ReplyError) -> Self {
        match e {
            ReplyError::ConnectionError(e) => Fail::Broken(e.to_string()),
            ReplyError::X11Error(e) => Fail::Other(format!("{:?} error", e.error_kind)),
        }
    }
}

impl Capturer for X11Screen {
    fn monitors(&mut self) -> Result<Vec<Monitor>, String> {
        match self.list() {
            Ok(list) => Ok(list),
            Err(Fail::Broken(e)) => {
                crate::log(&format!("X11 connection broke ({e}), opening it again"));
                self.reconnect()?;
                self.list().map_err(|f| match f {
                    Fail::Broken(e) | Fail::Other(e) => err(e),
                })
            }
            Err(Fail::Other(e)) => Err(err(e)),
        }
    }

    fn capture(&mut self, id: u32) -> Result<Frame, String> {
        let mut tries = 0;
        loop {
            match self.grab(id) {
                Ok(frame) => return Ok(frame),
                Err(Fail::Broken(e)) if tries < RECONNECTS => {
                    crate::log(&format!("X11 connection broke ({e}), opening it again"));
                    tries += 1;
                    self.reconnect()?;
                }
                Err(Fail::Broken(e) | Fail::Other(e)) => return Err(err(e)),
            }
        }
    }
}

/// Input through XTEST.
pub struct X11Input {
    x: Display,
    keys: HashMap<u32, u8>,
}

impl X11Input {
    pub fn connect(display: Option<&str>) -> Result<Self, String> {
        let x = open(display)?;
        if x.conn
            .extension_information(xtest::X11_EXTENSION_NAME)
            .map_err(err)?
            .is_none()
        {
            return Err("X11: the server has no XTEST extension".into());
        }
        let mut input = Self {
            x,
            keys: HashMap::new(),
        };
        input.load_keys()?;
        Ok(input)
    }

    /// Keysym to keycode, from the server's keyboard map; the first column wins.
    fn load_keys(&mut self) -> Result<(), String> {
        let setup = self.x.conn.setup();
        let (min, max) = (setup.min_keycode, setup.max_keycode);
        let map = self
            .x
            .conn
            .get_keyboard_mapping(min, max - min + 1)
            .map_err(err)?
            .reply()
            .map_err(err)?;
        let per = usize::from(map.keysyms_per_keycode);
        self.keys.clear();
        if per == 0 {
            return Ok(());
        }
        for column in 0..per {
            for (i, syms) in map.keysyms.chunks(per).enumerate() {
                if let Some(&sym) = syms.get(column)
                    && sym != 0
                {
                    self.keys.entry(sym).or_insert(min + i as u8);
                }
            }
        }
        Ok(())
    }

    fn fake(&self, kind: u8, detail: u8, x: i16, y: i16) -> Result<(), String> {
        self.x
            .conn
            .xtest_fake_input(kind, detail, x11rb::CURRENT_TIME, self.x.root, x, y, 0)
            .map_err(err)?;
        Ok(())
    }

    fn flush(&self) -> Result<(), String> {
        self.x.conn.flush().map_err(err)
    }
}

/// The X keysym of a key.
pub fn keysym(key: Key) -> u32 {
    match key {
        // Latin-1 keysyms are the character's code.
        Key::Char(c) => u32::from(c),
        Key::Enter => 0xFF0D,
        Key::Escape => 0xFF1B,
        Key::Backspace => 0xFF08,
        Key::Tab => 0xFF09,
        Key::Space => 0x20,
        Key::CapsLock => 0xFFE5,
        Key::F(n) => 0xFFBE + u32::from(n.saturating_sub(1)),
        Key::PrintScreen => 0xFF61,
        Key::ScrollLock => 0xFF14,
        Key::Pause => 0xFF13,
        Key::Insert => 0xFF63,
        Key::Home => 0xFF50,
        Key::PageUp => 0xFF55,
        Key::Delete => 0xFFFF,
        Key::End => 0xFF57,
        Key::PageDown => 0xFF56,
        Key::Right => 0xFF53,
        Key::Left => 0xFF51,
        Key::Down => 0xFF54,
        Key::Up => 0xFF52,
        Key::NumLock => 0xFF7F,
        Key::Shift(Side::Left) => 0xFFE1,
        Key::Shift(Side::Right) => 0xFFE2,
        Key::Control(Side::Left) => 0xFFE3,
        Key::Control(Side::Right) => 0xFFE4,
        Key::Alt(Side::Left) => 0xFFE9,
        Key::Alt(Side::Right) => 0xFFEA,
        Key::Meta(Side::Left) => 0xFFEB,
        Key::Meta(Side::Right) => 0xFFEC,
    }
}

/// X pointer buttons: 4 and 5 turn the wheel up and down, 6 and 7 scroll left and right.
fn button_number(button: Button) -> u8 {
    match button {
        Button::Left => 1,
        Button::Middle => 2,
        Button::Right => 3,
    }
}

impl InputSink for X11Input {
    fn mouse_move(&mut self, x: i32, y: i32) -> Result<(), String> {
        let clamp = |v: i32| v.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        self.fake(xproto::MOTION_NOTIFY_EVENT, 0, clamp(x), clamp(y))?;
        self.flush()
    }

    fn button(&mut self, button: Button, down: bool) -> Result<(), String> {
        let kind = if down {
            xproto::BUTTON_PRESS_EVENT
        } else {
            xproto::BUTTON_RELEASE_EVENT
        };
        self.fake(kind, button_number(button), 0, 0)?;
        self.flush()
    }

    fn wheel(&mut self, dx: i32, dy: i32) -> Result<(), String> {
        let vertical = if dy > 0 { 4 } else { 5 };
        let horizontal = if dx > 0 { 6 } else { 7 };
        for (button, n) in [(vertical, dy), (horizontal, dx)] {
            for _ in 0..n.unsigned_abs().min(100) {
                self.fake(xproto::BUTTON_PRESS_EVENT, button, 0, 0)?;
                self.fake(xproto::BUTTON_RELEASE_EVENT, button, 0, 0)?;
            }
        }
        self.flush()
    }

    fn key(&mut self, key: Key, down: bool) -> Result<(), String> {
        let sym = keysym(key);
        if !self.keys.contains_key(&sym) {
            // The keyboard map may have changed since the stream started.
            self.load_keys()?;
        }
        let Some(&code) = self.keys.get(&sym) else {
            return Err(format!("X11: no key gives keysym {sym:#x} ({key:?})"));
        };
        let kind = if down {
            xproto::KEY_PRESS_EVENT
        } else {
            xproto::KEY_RELEASE_EVENT
        };
        self.fake(kind, code, 0, 0)?;
        self.flush()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::keys::from_hid;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    #[test]
    fn keysyms_of_the_named_keys() {
        assert_eq!(keysym(Key::Char('a')), 0x61);
        assert_eq!(keysym(Key::Char('/')), 0x2F);
        assert_eq!(keysym(Key::F(1)), 0xFFBE);
        assert_eq!(keysym(Key::F(12)), 0xFFC9);
        assert_eq!(keysym(Key::F(24)), 0xFFD5);
        assert_eq!(keysym(Key::Left), 0xFF51);
        assert_eq!(keysym(Key::Meta(Side::Left)), 0xFFEB);
        let mut seen = HashMap::new();
        for code in 0..=0xFFu16 {
            if let Some(key) = from_hid(code)
                && let Some(other) = seen.insert(keysym(key), key)
            {
                panic!("{key:?} and {other:?} share a keysym");
            }
        }
    }

    /// An Xvfb server on a free display, stopped on drop.
    struct Xvfb {
        child: Child,
        display: String,
    }

    impl Drop for Xvfb {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// `None` when Xvfb is not installed or does not come up.
    fn xvfb() -> Option<Xvfb> {
        let base = 100 + std::process::id() % 700;
        let n = (base..base + 50).find(|n| {
            !Path::new(&format!("/tmp/.X{n}-lock")).exists()
                && !Path::new(&format!("/tmp/.X11-unix/X{n}")).exists()
        })?;
        let child = Command::new("Xvfb")
            .args([
                &format!(":{n}"),
                "-screen",
                "0",
                "320x240x24",
                "-nolisten",
                "tcp",
                // Without it the server resets when the probe connection below closes, and the
                // test's own connection can meet that reset ("Connection reset by peer").
                "-noreset",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let server = Xvfb {
            child,
            display: format!(":{n}"),
        };
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(10) {
            if x11rb::connect(Some(&server.display)).is_ok() {
                return Some(server);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        None
    }

    /// The real backend on Xvfb, where it is installed (the CI image has it).
    #[test]
    fn xvfb_lists_captures_and_moves_the_pointer() {
        let Some(server) = xvfb() else {
            eprintln!("Xvfb not available: skipped");
            return;
        };
        let mut screen = X11Screen::connect(Some(&server.display)).unwrap();
        let monitors = screen.monitors().unwrap();
        assert!(!monitors.is_empty());
        let m = &monitors[0];
        assert_eq!((m.x, m.y, m.width, m.height), (0, 0, 320, 240));
        let frame = screen.capture(m.id).unwrap();
        assert_eq!((frame.width, frame.height), (320, 240));
        assert!(frame.bgra.as_chunks::<4>().0.iter().all(|px| px[3] == 0xFF));
        assert!(screen.capture(m.id + 1000).is_err());

        let mut input = X11Input::connect(Some(&server.display)).unwrap();
        input.mouse_move(17, 23).unwrap();
        let pointer = input
            .x
            .conn
            .query_pointer(input.x.root)
            .unwrap()
            .reply()
            .unwrap();
        assert_eq!((pointer.root_x, pointer.root_y), (17, 23));
        input.key(Key::Char('a'), true).unwrap();
        input.key(Key::Char('a'), false).unwrap();
        input.key(Key::Shift(Side::Left), true).unwrap();
        input.key(Key::Shift(Side::Left), false).unwrap();
        input.button(Button::Left, true).unwrap();
        input.button(Button::Left, false).unwrap();
        input.wheel(1, -2).unwrap();
    }
}
