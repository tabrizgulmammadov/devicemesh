//! Windows and macOS: capture with `xcap`, input with `enigo`.
//!
//! Windows: the stream thread follows the input desktop (`Default`, or `Winlogon` for the sign-in
//! screen, the lock screen, UAC prompts and Ctrl+Alt+Del; ADR 0027 point 2) through
//! `devicemesh_winsession::InputDesktop`. Neither crate keeps desktop state of its own: `xcap`
//! (without its `wgc` feature) takes a new screen DC of `GetDesktopWindow()` for each capture, and
//! `enigo` calls `SendInput` and reads the foreground window per event, both on the calling
//! thread's desktop. So setting the thread's desktop before each call is enough, and the cached
//! `xcap::Monitor` values stay valid: monitors belong to the session, not to a desktop.
//!
//! Not covered yet: on macOS capture and input need the Screen Recording and Accessibility
//! permissions, which the person grants in System Settings.

#[cfg(target_os = "macos")]
use crate::capture::Changes;
use crate::capture::{Capturer, Frame};
use crate::control::Backend;
#[cfg(windows)]
use crate::desktop::{Desktop, DesktopKind};
use crate::input::{InputSink, TextFail, TextStep};
use crate::keys::{Key, Side};
use devicemesh_protocol::{Button, Monitor};
#[cfg(not(windows))]
use enigo::Coordinate;
use enigo::{Axis, Direction, Enigo, Keyboard, Mouse, Settings};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Failed captures tried again before one fails.
const RETRIES: u32 = 3;
/// Without input (macOS before Accessibility is on), input is tried again at most this often, so
/// turning it on takes effect in the running session.
const INPUT_RETRY: Duration = Duration::from_secs(1);
/// macOS: the system's Accessibility question opens once per helper run, at the first input.
static ASKED: AtomicBool = AtomicBool::new(false);

fn new_enigo(prompt: bool) -> Result<Enigo, String> {
    let settings = Settings {
        // macOS: the system's question also lists devicemesh-desktop under Accessibility, so the
        // person only turns it on and need not find the program with +.
        open_prompt_to_get_permissions: prompt,
        ..Settings::default()
    };
    Enigo::new(&settings).map_err(|e| format!("input: {e}"))
}

/// The `xcap` and `enigo` backend.
pub struct Native;

impl Backend for Native {
    fn capturer(&self) -> Result<Box<dyn Capturer>, String> {
        Ok(Box::new(XcapScreen { cache: Vec::new() }))
    }

    fn input(&self) -> Result<Box<dyn InputSink>, String> {
        // macOS: input is made at the first input event, so a View session never opens the
        // system's Accessibility question; it shows only when someone controls the screen.
        if cfg!(target_os = "macos") {
            return Ok(Box::new(EnigoInput::lazy()));
        }
        let enigo = new_enigo(false)?;
        let input = EnigoInput::with(Ok(enigo));
        // Windows takes Windows + L only from the real keyboard: the helper locks instead.
        #[cfg(windows)]
        let input = crate::winlock::WinLock::new(input, || {
            devicemesh_winsession::lock_workstation().map_err(|e| format!("lock: {e}"))
        });
        Ok(Box::new(input))
    }

    #[cfg(any(target_os = "macos", windows))]
    fn video(&self) -> Option<Box<dyn crate::video::VideoMaker>> {
        crate::video::native()
    }

    #[cfg(any(target_os = "macos", windows))]
    fn encodes_video(&self) -> bool {
        crate::video::native().is_some()
    }

    #[cfg(windows)]
    fn desktop(&self) -> Result<Box<dyn Desktop>, String> {
        let desktop =
            devicemesh_winsession::InputDesktop::new().map_err(|e| format!("desktop: {e}"))?;
        Ok(Box::new(InputDesktop(desktop)))
    }
}

/// The stream thread's desktop, kept on the input desktop. The stream thread has no windows (the
/// dialog and the indicator run on the main thread), so `SetThreadDesktop` can move it.
#[cfg(windows)]
struct InputDesktop(devicemesh_winsession::InputDesktop);

#[cfg(windows)]
impl Desktop for InputDesktop {
    fn follow(&mut self) -> Result<DesktopKind, String> {
        let moved = self.0.follow().map_err(|e| e.to_string())?;
        if moved {
            crate::log(&format!("the input desktop is now {}", self.0.name()));
        }
        Ok(if self.0.is_user_desktop() {
            DesktopKind::User
        } else {
            DesktopKind::Other
        })
    }
}

struct XcapScreen {
    cache: Vec<(u32, xcap::Monitor)>,
}

fn describe(id: u32, m: &xcap::Monitor) -> Result<Monitor, String> {
    let e = |e: xcap::XCapError| format!("monitor {id}: {e}");
    let side = |v: u32| u16::try_from(v).map_err(|_| format!("monitor {id}: size {v}"));
    Ok(Monitor {
        id,
        name: m.name().map_err(e)?,
        x: m.x().map_err(e)?,
        y: m.y().map_err(e)?,
        width: side(m.width().map_err(e)?)?,
        height: side(m.height().map_err(e)?)?,
        primary: m.is_primary().unwrap_or(false),
    })
}

impl Capturer for XcapScreen {
    fn monitors(&mut self) -> Result<Vec<Monitor>, String> {
        let all = xcap::Monitor::all().map_err(|e| format!("monitors: {e}"))?;
        self.cache.clear();
        let mut out = Vec::new();
        for m in all {
            let id = m.id().map_err(|e| format!("monitor id: {e}"))?;
            out.push(describe(id, &m)?);
            self.cache.push((id, m));
        }
        Ok(out)
    }

    /// macOS: without Screen Recording, captures hold only the desktop picture and this helper's
    /// own windows.
    #[cfg(target_os = "macos")]
    fn screen_blocked(&self) -> bool {
        !objc2_core_graphics::CGPreflightScreenCaptureAccess()
    }

    /// macOS: a Retina screen has twice its size in points across. When the viewer shows no more
    /// than the points, the picture is taken at 1x: a quarter of the pixels to grab, copy, scale
    /// and encode, so more frames a second with less CPU. A failed 1x capture is tried again like
    /// any other, so one empty image (a Space or full-screen switch) does not end the session.
    #[cfg(target_os = "macos")]
    fn capture_video(&mut self, id: u32, max: u32) -> Result<Changes, String> {
        if !self.cache.iter().any(|(i, _)| *i == id) {
            self.monitors()?;
        }
        let points = self
            .cache
            .iter()
            .find(|(i, _)| *i == id)
            .and_then(|(_, m)| m.width().ok());
        if points.is_some_and(|w| max <= w) {
            return retried(|| capture_points(id)).map(Changes::Whole);
        }
        self.changes(id, true)
    }

    fn capture(&mut self, id: u32) -> Result<Frame, String> {
        if !self.cache.iter().any(|(i, _)| *i == id) {
            self.monitors()?;
        }
        let monitor = self
            .cache
            .iter()
            .find(|(i, _)| *i == id)
            .map(|(_, m)| m)
            .ok_or_else(|| format!("no monitor {id}"))?;
        let image = retried(|| monitor.capture_image().map_err(|e| format!("capture: {e}")))?;
        let (w, h) = (image.width(), image.height());
        Frame::from_rgba(w, h, image.into_raw())
    }
}

/// `capture` again after a failure, up to `RETRIES` more times; the last error ends it.
fn retried<T>(mut capture: impl FnMut() -> Result<T, String>) -> Result<T, String> {
    let mut tries = 0;
    loop {
        match capture() {
            Ok(v) => return Ok(v),
            Err(e) if tries >= RETRIES => return Err(e),
            Err(_) => tries += 1,
        }
    }
}

/// The display `id` (a `CGDirectDisplayID`, as xcap's monitor id) at 1x. The image is BGRA (32-bit
/// little-endian, alpha first), rows maybe padded, as xcap reads it, so no colour swap is needed.
#[cfg(target_os = "macos")]
#[allow(deprecated)] // CGWindowListCreateImage: the call xcap makes, with one more option.
fn capture_points(id: u32) -> Result<Frame, String> {
    use objc2_core_graphics::{
        CGDataProvider, CGDisplayBounds, CGImage, CGWindowImageOption, CGWindowListCreateImage,
        CGWindowListOption,
    };
    let image = CGWindowListCreateImage(
        CGDisplayBounds(id),
        CGWindowListOption::OptionAll,
        0,
        CGWindowImageOption::NominalResolution,
    )
    .ok_or("capture: no image")?;
    let (w, h) = (CGImage::width(Some(&image)), CGImage::height(Some(&image)));
    let row = CGImage::bytes_per_row(Some(&image));
    if CGImage::bits_per_pixel(Some(&image)) != 32 || row < w * 4 {
        return Err(format!("capture: {w}x{h} is not 32-bit BGRA"));
    }
    let data = CGDataProvider::data(CGImage::data_provider(Some(&image)).as_deref())
        .ok_or("capture: no pixels")?
        .to_vec();
    let bgra = if row == w * 4 {
        data
    } else {
        data.chunks_exact(row)
            .flat_map(|r| &r[..w * 4])
            .copied()
            .collect()
    };
    let side = |v: usize| u32::try_from(v).map_err(|_| format!("capture: size {v}"));
    Frame::new(side(w)?, side(h)?, bgra)
}

/// Input through `enigo`, or the reason there is none yet, tried again now and then.
struct EnigoInput {
    /// `None` until the first input event (macOS).
    enigo: Option<Result<Enigo, String>>,
    tried: Instant,
}

impl EnigoInput {
    fn with(enigo: Result<Enigo, String>) -> Self {
        Self {
            enigo: Some(enigo),
            tried: Instant::now(),
        }
    }

    fn lazy() -> Self {
        Self {
            enigo: None,
            tried: Instant::now(),
        }
    }

    fn get(&mut self) -> Result<&mut Enigo, String> {
        match &self.enigo {
            None => {
                // macOS: only the first try of a helper run opens the system's question.
                let prompt = cfg!(target_os = "macos") && !ASKED.swap(true, Ordering::Relaxed);
                self.tried = Instant::now();
                let made = new_enigo(prompt);
                if let Err(e) = &made {
                    crate::log(&format!(
                        "{e}; turn on devicemesh-desktop under Accessibility"
                    ));
                }
                self.enigo = Some(made);
            }
            Some(Err(_)) if self.tried.elapsed() >= INPUT_RETRY => {
                self.tried = Instant::now();
                let made = new_enigo(false);
                if made.is_ok() {
                    crate::log("input is allowed now");
                }
                self.enigo = Some(made);
            }
            Some(_) => {}
        }
        match self.enigo.as_mut() {
            Some(Ok(enigo)) => Ok(enigo),
            Some(Err(e)) => Err(e.clone()),
            None => Err("input: not made".into()),
        }
    }
}

/// The `enigo` key of a key on this OS, `None` where this OS has none.
pub fn enigo_key(key: Key) -> Option<enigo::Key> {
    use enigo::Key as E;
    Some(match key {
        Key::Char(c) => E::Unicode(c),
        Key::Enter => E::Return,
        Key::Escape => E::Escape,
        Key::Backspace => E::Backspace,
        Key::Tab => E::Tab,
        Key::Space => E::Space,
        Key::CapsLock => E::CapsLock,
        Key::F(n) => match n {
            1 => E::F1,
            2 => E::F2,
            3 => E::F3,
            4 => E::F4,
            5 => E::F5,
            6 => E::F6,
            7 => E::F7,
            8 => E::F8,
            9 => E::F9,
            10 => E::F10,
            11 => E::F11,
            12 => E::F12,
            13 => E::F13,
            14 => E::F14,
            15 => E::F15,
            16 => E::F16,
            17 => E::F17,
            18 => E::F18,
            19 => E::F19,
            20 => E::F20,
            #[cfg(windows)]
            21 => E::F21,
            #[cfg(windows)]
            22 => E::F22,
            #[cfg(windows)]
            23 => E::F23,
            #[cfg(windows)]
            24 => E::F24,
            _ => return None,
        },
        #[cfg(windows)]
        Key::PrintScreen => E::PrintScr,
        #[cfg(windows)]
        Key::ScrollLock => E::Scroll,
        #[cfg(windows)]
        Key::Pause => E::Pause,
        #[cfg(windows)]
        Key::Insert => E::Insert,
        // The Help key sits where Insert is on Mac keyboards.
        #[cfg(target_os = "macos")]
        Key::Insert => E::Help,
        #[cfg(windows)]
        Key::NumLock => E::Numlock,
        #[cfg(target_os = "macos")]
        Key::ScrollLock | Key::Pause | Key::NumLock => return None,
        Key::Home => E::Home,
        Key::PageUp => E::PageUp,
        Key::Delete => E::Delete,
        Key::End => E::End,
        Key::PageDown => E::PageDown,
        Key::Right => E::RightArrow,
        Key::Left => E::LeftArrow,
        Key::Down => E::DownArrow,
        Key::Up => E::UpArrow,
        Key::Control(Side::Left) => E::LControl,
        Key::Control(Side::Right) => E::RControl,
        Key::Shift(Side::Left) => E::LShift,
        Key::Shift(Side::Right) => E::RShift,
        #[cfg(windows)]
        Key::Alt(Side::Left) => E::LMenu,
        #[cfg(windows)]
        Key::Alt(Side::Right) => E::RMenu,
        #[cfg(windows)]
        Key::Meta(Side::Left) => E::LWin,
        #[cfg(windows)]
        Key::Meta(Side::Right) => E::RWin,
        #[cfg(target_os = "macos")]
        Key::Alt(Side::Left) => E::Option,
        #[cfg(target_os = "macos")]
        Key::Alt(Side::Right) => E::ROption,
        #[cfg(target_os = "macos")]
        Key::Meta(Side::Left) => E::Meta,
        #[cfg(target_os = "macos")]
        Key::Meta(Side::Right) => E::RCommand,
        // Keys that enigo has only on some systems (on macOS: PrintScreen, ScrollLock, ...).
        #[allow(unreachable_patterns)]
        _ => return None,
    })
}

fn direction(down: bool) -> Direction {
    if down {
        Direction::Press
    } else {
        Direction::Release
    }
}

impl InputSink for EnigoInput {
    fn mouse_move(&mut self, x: i32, y: i32) -> Result<(), String> {
        // enigo's absolute move on Windows reaches the primary monitor only: a point on another
        // monitor lands on the primary one's edge, so clicks there did nothing.
        #[cfg(windows)]
        {
            self.get()?;
            devicemesh_winsession::move_mouse(x, y).map_err(|e| format!("mouse move: {e}"))
        }
        #[cfg(not(windows))]
        self.get()?
            .move_mouse(x, y, Coordinate::Abs)
            .map_err(|e| e.to_string())
    }

    fn button(&mut self, button: Button, down: bool) -> Result<(), String> {
        let button = match button {
            Button::Left => enigo::Button::Left,
            Button::Right => enigo::Button::Right,
            Button::Middle => enigo::Button::Middle,
        };
        self.get()?
            .button(button, direction(down))
            .map_err(|e| e.to_string())
    }

    fn wheel(&mut self, dx: i32, dy: i32) -> Result<(), String> {
        // enigo: positive scrolls down and right; the protocol: positive dy is up, dx is left.
        if dy != 0 {
            self.get()?
                .scroll(-dy, Axis::Vertical)
                .map_err(|e| e.to_string())?;
        }
        if dx != 0 {
            self.get()?
                .scroll(-dx, Axis::Horizontal)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn allowed(&mut self) -> bool {
        self.get().is_ok()
    }

    fn key(&mut self, key: Key, down: bool) -> Result<(), String> {
        let Some(k) = enigo_key(key) else {
            return Err(format!("no key for {key:?} on this OS"));
        };
        self.get()?
            .key(k, direction(down))
            .map_err(|e| e.to_string())
    }

    /// Characters as Unicode, whatever the layout: `SendInput` with `KEYEVENTF_UNICODE` on
    /// Windows, `CGEventKeyboardSetUnicodeString` on macOS (both through `enigo::Keyboard::text`).
    /// Line ends and tabs are the Enter and Tab keys.
    fn type_text(&mut self, steps: &[TextStep]) -> Result<(), TextFail> {
        let enigo = self.get().map_err(TextFail::Failed)?;
        for step in steps {
            let done = match step {
                TextStep::Chars(run) => {
                    for chunk in crate::input::text_chunks(run, TEXT_CHUNK) {
                        enigo
                            .text(chunk)
                            .map_err(|e| TextFail::Failed(e.to_string()))?;
                        // macOS: events posted at once can arrive out of order in some apps.
                        if cfg!(target_os = "macos") {
                            std::thread::sleep(TEXT_PAUSE);
                        }
                    }
                    Ok(())
                }
                TextStep::Enter => enigo.key(enigo::Key::Return, Direction::Click),
                TextStep::Tab => enigo.key(enigo::Key::Tab, Direction::Click),
            };
            done.map_err(|e| TextFail::Failed(e.to_string()))?;
        }
        Ok(())
    }

    fn clipboard(&mut self) -> Result<Option<String>, TextFail> {
        read_clipboard()
    }
}

/// Characters given to `enigo` at once; macOS takes 20 per event, `enigo` splits them.
const TEXT_CHUNK: usize = 100;
/// macOS: the pause after each chunk.
const TEXT_PAUSE: Duration = Duration::from_millis(5);

/// The clipboard's text through the Windows clipboard API.
#[cfg(windows)]
fn read_clipboard() -> Result<Option<String>, TextFail> {
    // UTF-16 units: a character takes one or two, so twice the limit is always enough.
    devicemesh_winsession::clipboard_text(2 * devicemesh_protocol::MAX_TEXT_CHARS + 2)
        .map_err(|e| TextFail::Failed(format!("clipboard: {e}")))
}

/// The clipboard's text through `pbpaste`, which comes with macOS, in UTF-8.
#[cfg(target_os = "macos")]
fn read_clipboard() -> Result<Option<String>, TextFail> {
    let mut cmd = std::process::Command::new("/usr/bin/pbpaste");
    cmd.args(["-Prefer", "txt"])
        .env("LANG", "en_US.UTF-8")
        .env("LC_ALL", "en_US.UTF-8")
        // pbpaste writes the text in this encoding: UTF-8 (0x08000100).
        .env("__CF_USER_TEXT_ENCODING", "0x1F5:0x08000100:0x08000100");
    let out = output(
        cmd,
        CLIPBOARD_WAIT,
        4 * (devicemesh_protocol::MAX_TEXT_CHARS + 1),
    )
    .map_err(|e| TextFail::Failed(format!("pbpaste: {e}")))?;
    let text = String::from_utf8_lossy(&out).into_owned();
    Ok((!text.is_empty()).then_some(text))
}

/// macOS: how long `pbpaste` may take.
#[cfg(target_os = "macos")]
const CLIPBOARD_WAIT: Duration = Duration::from_secs(3);

/// The first `max` bytes `cmd` writes, once it ended within `wait`; it is stopped after `wait`.
#[cfg(target_os = "macos")]
fn output(mut cmd: std::process::Command, wait: Duration, max: usize) -> Result<Vec<u8>, String> {
    use std::io::Read;
    use std::process::Stdio;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut stdout = child.stdout.take().ok_or("no output")?;
    // The reading thread ends when the program ends or is stopped: its pipe closes then.
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match stdout.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let room = max.saturating_sub(out.len());
                    out.extend_from_slice(&buf[..n.min(room)]);
                }
            }
        }
        out
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) => break status,
            None if started.elapsed() >= wait => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("no answer in {} s", wait.as_secs()));
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    let out = reader.join().map_err(|_| "the reader stopped")?;
    if !status.success() {
        return Err(format!("ended with {status}"));
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::keys::from_hid;

    #[test]
    fn a_failed_capture_is_tried_again_and_the_last_error_ends_it() {
        let mut calls = 0;
        let got = retried(|| {
            calls += 1;
            if calls < 3 {
                Err("empty".to_string())
            } else {
                Ok(calls)
            }
        });
        assert_eq!(got, Ok(3));
        let mut calls = 0;
        let got: Result<(), String> = retried(|| {
            calls += 1;
            Err(format!("empty {calls}"))
        });
        assert_eq!(got, Err(format!("empty {}", RETRIES + 1)));
    }

    #[test]
    fn hid_codes_to_enigo_keys() {
        let k = |code| from_hid(code).and_then(enigo_key);
        assert_eq!(k(0x04), Some(enigo::Key::Unicode('a')));
        assert_eq!(k(0x27), Some(enigo::Key::Unicode('0')));
        assert_eq!(k(0x28), Some(enigo::Key::Return));
        assert_eq!(k(0x29), Some(enigo::Key::Escape));
        assert_eq!(k(0x2A), Some(enigo::Key::Backspace));
        assert_eq!(k(0x2B), Some(enigo::Key::Tab));
        assert_eq!(k(0x2C), Some(enigo::Key::Space));
        assert_eq!(k(0x4F), Some(enigo::Key::RightArrow));
        assert_eq!(k(0x52), Some(enigo::Key::UpArrow));
        assert_eq!(k(0x3A), Some(enigo::Key::F1));
        assert_eq!(k(0x6F), Some(enigo::Key::F20));
        assert_eq!(k(0x4C), Some(enigo::Key::Delete));
        assert_eq!(k(0xE0), Some(enigo::Key::LControl));
        assert_eq!(k(0xE5), Some(enigo::Key::RShift));
        assert_eq!(k(0x99), None);
        #[cfg(windows)]
        {
            assert_eq!(k(0x73), Some(enigo::Key::F24));
            assert_eq!(k(0xE2), Some(enigo::Key::LMenu));
            assert_eq!(k(0xE3), Some(enigo::Key::LWin));
        }
        #[cfg(target_os = "macos")]
        {
            assert_eq!(k(0x73), None);
            assert_eq!(k(0xE2), Some(enigo::Key::Option));
            assert_eq!(k(0xE3), Some(enigo::Key::Meta));
        }
    }
}
