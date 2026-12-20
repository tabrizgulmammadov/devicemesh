//! What the stream loop needs from a screen: the monitors and one frame of a monitor.

use devicemesh_protocol::{Consent, DesktopMode, EndReason, Monitor};
use std::future::Future;
use std::pin::Pin;

/// One captured monitor as BGRA rows, top to bottom, 4 bytes a pixel, no padding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl Frame {
    /// A frame whose byte length fits its size.
    pub fn new(width: u32, height: u32, bgra: Vec<u8>) -> Result<Self, String> {
        if width == 0 || height == 0 {
            return Err(format!("empty frame {width}x{height}"));
        }
        let want = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4));
        if want != Some(bgra.len()) {
            return Err(format!(
                "frame {width}x{height} has {} bytes, not {width}x{height}x4",
                bgra.len()
            ));
        }
        Ok(Self {
            width,
            height,
            bgra,
        })
    }

    /// A frame from RGBA pixels, as `xcap` gives them.
    pub fn from_rgba(width: u32, height: u32, mut rgba: Vec<u8>) -> Result<Self, String> {
        for px in rgba.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        Self::new(width, height, rgba)
    }
}

/// A rectangle of a monitor's frame that was captured again, at `(x, y)` in the frame's pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub x: u32,
    pub y: u32,
    pub pixels: Frame,
}

/// What changed on a monitor since the previous [`Capturer::changes`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Changes {
    /// The whole monitor: every tile is compared.
    Whole(Frame),
    /// Only these parts may differ from the frame before, which keeps its size; the rest of the
    /// monitor is unchanged. None: nothing changed, so nothing is captured or sent.
    Parts(Vec<Part>),
}

/// Why a screen could not be opened for a stream, and the end reason the viewer gets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub reason: EndReason,
    pub why: String,
}

/// [`Capturer::open`] in progress.
pub type Opening<'a> = Pin<Box<dyn Future<Output = Result<(), Refused>> + 'a>>;

/// A screen of one session. Each stream makes its own, on its own thread, so an implementation
/// need not be `Send` (one X connection or one capture object per thread).
pub trait Capturer {
    /// Called once per stream, after the consent dialog and before the stream's first
    /// [`Capturer::monitors`]. A screen that must ask the desktop first opens its session here
    /// (Wayland: the portal dialog, ADR 0028); the stream keeps reading the agent meanwhile. The
    /// default has nothing to open.
    fn open(&mut self, _mode: DesktopMode, _consent: Consent) -> Opening<'_> {
        Box::pin(std::future::ready(Ok(())))
    }
    /// The monitors of the session, with their position and size in desktop units.
    fn monitors(&mut self) -> Result<Vec<Monitor>, String>;
    /// One frame of monitor `id`. Its size may differ from the monitor's size in desktop units
    /// (macOS gives pixels, the monitor list gives points).
    fn capture(&mut self, id: u32) -> Result<Frame, String>;
    /// What changed on monitor `id` since the previous call. With `whole` (the first frame, a
    /// monitor switch) the answer is [`Changes::Whole`]; so is the first answer for a monitor.
    /// A screen that can tell which parts changed (X11 with DAMAGE) captures only those. The
    /// default captures the whole monitor every time.
    fn changes(&mut self, id: u32, whole: bool) -> Result<Changes, String> {
        let _ = whole;
        self.capture(id).map(Changes::Whole)
    }
    /// One whole picture for video that the viewer shows at most `max` pixels across. A capturer
    /// may take fewer pixels than the monitor has when that is still `max` across or more (macOS:
    /// the monitor in points, a quarter of a Retina screen's pixels).
    fn capture_video(&mut self, id: u32, max: u32) -> Result<Changes, String> {
        let _ = max;
        self.changes(id, true)
    }
    /// The OS shows this helper only its own windows and the desktop picture (macOS without
    /// Screen Recording): the picture is not the screen the person sees.
    fn screen_blocked(&self) -> bool {
        false
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Damaged rectangles `(x, y, w, h)` of monitor 1, shared with a test.
    pub type Damage = Arc<Mutex<Vec<(u32, u32, u32, u32)>>>;

    /// Two monitors of 100x70 side by side: 1 at (0, 0), primary, with pixels a test can change;
    /// 2 at (100, 0), grey.
    pub struct FakeScreen {
        pixels: Arc<Mutex<Vec<u8>>>,
        captured: Vec<u32>,
        fail_after: Option<usize>,
        fail_next: usize,
        captures: usize,
        opened: Vec<(DesktopMode, Consent)>,
        refuse: Option<Refused>,
        damage: Option<Damage>,
        last: Option<u32>,
        wholes: usize,
        video_widths: Vec<u32>,
        screen_blocked: bool,
    }

    impl FakeScreen {
        pub fn two_monitors() -> Self {
            Self {
                pixels: Arc::new(Mutex::new(vec![0; 100 * 70 * 4])),
                captured: Vec::new(),
                fail_after: None,
                fail_next: 0,
                captures: 0,
                opened: Vec::new(),
                refuse: None,
                damage: None,
                last: None,
                wholes: 0,
                video_widths: Vec::new(),
                screen_blocked: false,
            }
        }

        /// Tell what changed, as X11 with DAMAGE does: after a whole first frame,
        /// [`Capturer::changes`] gives only the rectangles `(x, y, w, h)` put in this list since
        /// the call before, and nothing when it is empty.
        pub fn damage(&mut self) -> Damage {
            self.damage.get_or_insert_default().clone()
        }

        /// The calls of [`Capturer::capture`] that gave a frame.
        pub fn captures(&self) -> usize {
            self.captures
        }

        /// The answers [`Changes::Whole`] of [`Capturer::changes`].
        pub fn wholes(&self) -> usize {
            self.wholes
        }

        /// The widths of the calls of [`Capturer::capture_video`], a repeat counted once.
        pub fn video_widths(&self) -> Vec<u32> {
            let mut out = self.video_widths.clone();
            out.dedup();
            out
        }

        /// [`Capturer::screen_blocked`] says yes.
        pub fn block_screen(&mut self) {
            self.screen_blocked = true;
        }

        /// [`Capturer::open`] refuses with this.
        pub fn refuse_open(&mut self, refused: Refused) {
            self.refuse = Some(refused);
        }

        /// The calls of [`Capturer::open`].
        pub fn opened(&self) -> Vec<(DesktopMode, Consent)> {
            self.opened.clone()
        }

        /// The pixels of monitor 1.
        pub fn pixels(&self) -> Arc<Mutex<Vec<u8>>> {
            self.pixels.clone()
        }

        /// Captures fail after this many.
        pub fn fail_after(&mut self, n: usize) {
            self.fail_after = Some(n);
        }

        /// The next `n` captures fail; later ones work again.
        pub fn fail_next(&mut self, n: usize) {
            self.fail_next = n;
        }

        /// The monitors captured, a repeat counted once.
        pub fn captured(&self) -> Vec<u32> {
            let mut out = self.captured.clone();
            out.dedup();
            out
        }
    }

    pub fn monitor(id: u32, x: i32) -> Monitor {
        Monitor {
            id,
            name: format!("M{id}"),
            x,
            y: 0,
            width: 100,
            height: 70,
            primary: id == 1,
        }
    }

    impl Capturer for FakeScreen {
        fn open(&mut self, mode: DesktopMode, consent: Consent) -> Opening<'_> {
            self.opened.push((mode, consent));
            let result = self.refuse.clone().map_or(Ok(()), Err);
            Box::pin(std::future::ready(result))
        }

        fn monitors(&mut self) -> Result<Vec<Monitor>, String> {
            Ok(vec![monitor(1, 0), monitor(2, 100)])
        }

        fn capture(&mut self, id: u32) -> Result<Frame, String> {
            if self.fail_after.is_some_and(|n| self.captures >= n) {
                return Err("the screen is gone".into());
            }
            if self.fail_next > 0 {
                self.fail_next -= 1;
                return Err("no image".into());
            }
            self.captures += 1;
            self.captured.push(id);
            let bgra = match id {
                1 => self.pixels.lock().map_err(|e| e.to_string())?.clone(),
                2 => vec![0x80; 100 * 70 * 4],
                _ => return Err(format!("no monitor {id}")),
            };
            Frame::new(100, 70, bgra)
        }

        fn screen_blocked(&self) -> bool {
            self.screen_blocked
        }

        fn capture_video(&mut self, id: u32, max: u32) -> Result<Changes, String> {
            self.video_widths.push(max);
            self.changes(id, true)
        }

        fn changes(&mut self, id: u32, whole: bool) -> Result<Changes, String> {
            let Some(damage) = self.damage.clone() else {
                return self.capture(id).map(Changes::Whole);
            };
            if whole || self.last != Some(id) {
                self.last = Some(id);
                self.wholes += 1;
                return self.capture(id).map(Changes::Whole);
            }
            let rects = std::mem::take(&mut *damage.lock().map_err(|e| e.to_string())?);
            let mut parts = Vec::new();
            for (x, y, w, h) in rects {
                let frame = self.capture(id)?;
                let mut bgra = Vec::new();
                for row in y..y + h {
                    let i = ((row * frame.width + x) * 4) as usize;
                    bgra.extend_from_slice(&frame.bgra[i..i + (w * 4) as usize]);
                }
                parts.push(Part {
                    x,
                    y,
                    pixels: Frame::new(w, h, bgra)?,
                });
            }
            Ok(Changes::Parts(parts))
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_checks_its_length_and_rgba_becomes_bgra() {
        assert!(Frame::new(2, 1, vec![0; 8]).is_ok());
        assert!(Frame::new(2, 1, vec![0; 7]).is_err());
        assert!(Frame::new(0, 1, Vec::new()).is_err());
        let f = Frame::from_rgba(1, 1, vec![1, 2, 3, 4]).unwrap();
        assert_eq!(f.bgra, vec![3, 2, 1, 4]);
    }
}
