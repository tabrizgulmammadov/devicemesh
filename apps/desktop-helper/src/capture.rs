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
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Two monitors of 100x70 side by side: 1 at (0, 0), primary, with pixels a test can change;
    /// 2 at (100, 0), grey.
    pub struct FakeScreen {
        pixels: Arc<Mutex<Vec<u8>>>,
        captured: Vec<u32>,
        fail_after: Option<usize>,
        captures: usize,
        opened: Vec<(DesktopMode, Consent)>,
        refuse: Option<Refused>,
    }

    impl FakeScreen {
        pub fn two_monitors() -> Self {
            Self {
                pixels: Arc::new(Mutex::new(vec![0; 100 * 70 * 4])),
                captured: Vec::new(),
                fail_after: None,
                captures: 0,
                opened: Vec::new(),
                refuse: None,
            }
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
            self.captures += 1;
            self.captured.push(id);
            let bgra = match id {
                1 => self.pixels.lock().map_err(|e| e.to_string())?.clone(),
                2 => vec![0x80; 100 * 70 * 4],
                _ => return Err(format!("no monitor {id}")),
            };
            Frame::new(100, 70, bgra)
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
