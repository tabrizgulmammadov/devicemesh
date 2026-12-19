//! H.264 video for the Mini App screen (ADR 0034): the stream scales the monitor to the width the
//! viewer asked for and gives it to the OS encoder (`mac`, `win`), and sends each encoded frame in
//! Annex B. This module is the part that does not depend on the OS, so it is tested everywhere.

use crate::capture::Frame;
use devicemesh_protocol::ToViewer;
use std::time::{Duration, Instant};

/// A key frame at least this often while the picture changes, so a page that joins late or
/// dropped frames does not wait long.
pub const KEY_EVERY: Duration = Duration::from_secs(4);
/// Frames a second the encoder is told to expect.
pub const FPS: u32 = 30;
/// Most bits a second asked of the encoder (ADR 0034, Decision 5).
pub const MAX_BITRATE: u32 = 4_000_000;

/// One encoded frame in Annex B, the parameter sets in front of a key frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Encoded {
    pub key: bool,
    pub data: Vec<u8>,
}

/// An H.264 encoder of one size, on the stream's thread.
pub trait VideoEncoder {
    /// Encode one BGRA frame of the encoder's size (rows top to bottom, 4 bytes a pixel, no
    /// padding). `key` asks for a key frame. It returns the frames the encoder finished, which
    /// may be none.
    fn encode(&mut self, bgra: &[u8], key: bool) -> Result<Vec<Encoded>, String>;
}

/// Makes encoders. A backend that can encode has one (macOS: VideoToolbox; Windows: Media
/// Foundation).
pub trait VideoMaker {
    fn encoder(&mut self, width: u32, height: u32) -> Result<Box<dyn VideoEncoder>, String>;
}

/// The bit rate for a picture: about 0.1 bit a pixel at [`FPS`], at most [`MAX_BITRATE`], at
/// least 250 kbit/s.
pub fn bitrate(width: u32, height: u32) -> u32 {
    let wanted = u64::from(width) * u64::from(height) * u64::from(FPS) / 10;
    wanted.clamp(250_000, u64::from(MAX_BITRATE)) as u32
}

/// The encoded size for a `width` × `height` monitor when the viewer wants at most `max`
/// pixels across: never larger than the monitor, the same shape, both sides even (4:2:0).
pub fn target_size(width: u32, height: u32, max: u32) -> (u32, u32) {
    let w = width.min(max.max(2));
    let h = (u64::from(height) * u64::from(w) / u64::from(width.max(1))) as u32;
    ((w & !1).max(2), (h & !1).max(2))
}

/// Scale BGRA `src` (`sw` × `sh`) to `dw` × `dh` by averaging the source pixels under each
/// target pixel (a box filter: sharp text, no ringing). The same size is a copy.
pub fn scale_bgra(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    let (sw, sh, dw, dh) = (sw as usize, sh as usize, dw as usize, dh as usize);
    if sw == dw && sh == dh {
        return src.to_vec();
    }
    let span = |d: usize, s: usize, i: usize| {
        let a = i * s / d;
        let b = ((i + 1) * s).div_ceil(d).min(s).max(a + 1);
        (a, b)
    };
    let xs: Vec<(usize, usize)> = (0..dw).map(|i| span(dw, sw, i)).collect();
    let mut out = vec![0u8; dw * dh * 4];
    let mut row = vec![0u32; sw * 4];
    for (y, line) in out.chunks_exact_mut(dw * 4).enumerate() {
        let (y0, y1) = span(dh, sh, y);
        row.iter_mut().for_each(|v| *v = 0);
        for sy in y0..y1 {
            let src_row = &src[sy * sw * 4..(sy + 1) * sw * 4];
            for (acc, &v) in row.iter_mut().zip(src_row) {
                *acc += u32::from(v);
            }
        }
        let rows = (y1 - y0) as u32;
        for (px, &(x0, x1)) in line.as_chunks_mut::<4>().0.iter_mut().zip(&xs) {
            let n = rows * (x1 - x0) as u32;
            for (c, out) in px.iter_mut().enumerate() {
                let sum: u32 = (x0..x1).map(|x| row[x * 4 + c]).sum();
                *out = ((sum + n / 2) / n) as u8;
            }
        }
    }
    out
}

/// Append the NAL units of `avcc` (each after a big-endian length of `len_size` bytes) to `out`
/// in Annex B (each after `00 00 00 01`).
pub fn avcc_to_annexb(out: &mut Vec<u8>, avcc: &[u8], len_size: usize) -> Result<(), String> {
    if !(1..=4).contains(&len_size) {
        return Err(format!("NAL length size {len_size}"));
    }
    let mut rest = avcc;
    while !rest.is_empty() {
        if rest.len() < len_size {
            return Err("a NAL length is cut".into());
        }
        let (len, tail) = rest.split_at(len_size);
        let n = len.iter().fold(0usize, |a, &b| (a << 8) | usize::from(b));
        if n > tail.len() {
            return Err("a NAL unit is cut".into());
        }
        out.extend([0, 0, 0, 1]);
        out.extend(&tail[..n]);
        rest = &tail[n..];
    }
    Ok(())
}

/// Video of one stream, from the viewer's request until it asks for tiles again.
pub struct VideoState {
    maker: Box<dyn VideoMaker>,
    /// The width the viewer asked for.
    pub width: u16,
    encoder: Option<(Box<dyn VideoEncoder>, (u32, u32))>,
    /// The last picture given to the encoder, to skip a frame that did not change.
    last: Vec<u8>,
    force_key: bool,
    last_key: Option<Instant>,
}

impl VideoState {
    pub fn new(maker: Box<dyn VideoMaker>, width: u16) -> Self {
        Self {
            maker,
            width,
            encoder: None,
            last: Vec::new(),
            force_key: true,
            last_key: None,
        }
    }

    /// The viewer asked again: a new width, or the same one for a key frame.
    pub fn ask(&mut self, width: u16) {
        self.width = width;
        self.force_key = true;
    }

    /// The maker back, when the viewer asks for tiles again.
    pub fn into_maker(self) -> Box<dyn VideoMaker> {
        self.maker
    }

    /// A key frame next, for example after a monitor switch.
    pub fn need_key(&mut self) {
        self.force_key = true;
    }

    /// Encode a captured frame. `None`: nothing to send (the picture did not change, or the
    /// encoder holds it). `Err`: the encoder failed; the stream goes back to tiles.
    pub fn frame(&mut self, frame: &Frame) -> Result<Option<ToViewer>, String> {
        let size = target_size(frame.width, frame.height, u32::from(self.width));
        if self.encoder.as_ref().is_none_or(|(_, s)| *s != size) {
            self.encoder = Some((self.maker.encoder(size.0, size.1)?, size));
            self.force_key = true;
            self.last.clear();
        }
        let scaled = scale_bgra(&frame.bgra, frame.width, frame.height, size.0, size.1);
        let due = self.last_key.is_none_or(|t| t.elapsed() >= KEY_EVERY);
        if scaled == self.last && !self.force_key {
            return Ok(None);
        }
        let key = self.force_key || due;
        let Some((encoder, _)) = self.encoder.as_mut() else {
            return Ok(None);
        };
        let done = encoder.encode(&scaled, key)?;
        self.last = scaled;
        if done.is_empty() {
            return Ok(None);
        }
        let key = done.first().is_some_and(|e| e.key);
        if key {
            self.force_key = false;
            self.last_key = Some(Instant::now());
        }
        let data: Vec<u8> = done.into_iter().flat_map(|e| e.data).collect();
        let (Ok(width), Ok(height)) = (u16::try_from(size.0), u16::try_from(size.1)) else {
            return Err(format!("video {}x{} is too large", size.0, size.1));
        };
        Ok(Some(ToViewer::Video {
            width,
            height,
            key,
            data,
        }))
    }
}

/// macOS: VideoToolbox through `devicemesh-macvideo`.
#[cfg(target_os = "macos")]
pub mod mac {
    use super::{Encoded, FPS, KEY_EVERY, VideoEncoder, VideoMaker, avcc_to_annexb, bitrate};
    use std::sync::OnceLock;

    /// Makes VideoToolbox encoders.
    pub struct VideoToolbox;

    /// `true` when this Mac makes an encoder: tried once per helper run.
    pub fn available() -> bool {
        static OK: OnceLock<bool> = OnceLock::new();
        *OK.get_or_init(|| match VideoToolbox.encoder(64, 64) {
            Ok(_) => true,
            Err(e) => {
                crate::log(&format!("no H.264 encoder: {e}"));
                false
            }
        })
    }

    impl VideoMaker for VideoToolbox {
        fn encoder(&mut self, width: u32, height: u32) -> Result<Box<dyn VideoEncoder>, String> {
            let e = devicemesh_macvideo::Encoder::new(
                width,
                height,
                bitrate(width, height),
                FPS,
                KEY_EVERY.as_secs_f64(),
            )?;
            Ok(Box::new(Vt(e)))
        }
    }

    struct Vt(devicemesh_macvideo::Encoder);

    impl VideoEncoder for Vt {
        fn encode(&mut self, bgra: &[u8], key: bool) -> Result<Vec<Encoded>, String> {
            let mut out = Vec::new();
            for f in self.0.encode(bgra, key)? {
                let mut data = Vec::with_capacity(f.avcc.len() + 64);
                for set in &f.parameter_sets {
                    data.extend([0, 0, 0, 1]);
                    data.extend(set);
                }
                avcc_to_annexb(&mut data, &f.avcc, f.nal_length_size)?;
                out.push(Encoded { key: f.key, data });
            }
            Ok(out)
        }
    }
}

/// Windows: Media Foundation through `devicemesh-winvideo`.
#[cfg(windows)]
pub mod win {
    use super::{Encoded, FPS, KEY_EVERY, VideoEncoder, VideoMaker, bitrate};
    use std::sync::OnceLock;

    /// Makes Media Foundation encoders.
    pub struct MediaFoundation;

    /// `true` when this Windows makes an encoder: tried once per helper run.
    pub fn available() -> bool {
        static OK: OnceLock<bool> = OnceLock::new();
        *OK.get_or_init(|| match devicemesh_winvideo::available() {
            Ok(()) => true,
            Err(e) => {
                crate::log(&format!("no H.264 encoder: {e}"));
                false
            }
        })
    }

    impl VideoMaker for MediaFoundation {
        fn encoder(&mut self, width: u32, height: u32) -> Result<Box<dyn VideoEncoder>, String> {
            let e = devicemesh_winvideo::Encoder::new(
                width,
                height,
                bitrate(width, height),
                FPS,
                FPS * KEY_EVERY.as_secs() as u32,
            )?;
            for w in e.warnings() {
                crate::log(&format!("H.264 encoder: {w}"));
            }
            Ok(Box::new(Mf(e)))
        }
    }

    struct Mf(devicemesh_winvideo::Encoder);

    impl VideoEncoder for Mf {
        fn encode(&mut self, bgra: &[u8], key: bool) -> Result<Vec<Encoded>, String> {
            Ok(self
                .0
                .encode(bgra, key)?
                .into_iter()
                .map(|(key, data)| Encoded { key, data })
                .collect())
        }
    }
}

/// The OS encoder of this system, if it makes one.
#[cfg(target_os = "macos")]
pub fn native() -> Option<Box<dyn VideoMaker>> {
    mac::available().then(|| Box::new(mac::VideoToolbox) as Box<dyn VideoMaker>)
}

/// The OS encoder of this system, if it makes one.
#[cfg(windows)]
pub fn native() -> Option<Box<dyn VideoMaker>> {
    win::available().then(|| Box::new(win::MediaFoundation) as Box<dyn VideoMaker>)
}

/// Fakes for tests.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// What the fake encoders were asked: `(width, height, key)` for each frame.
    #[derive(Clone, Default)]
    pub struct FakeMaker {
        pub frames: Arc<Mutex<Vec<(u32, u32, bool)>>>,
        pub fail: bool,
    }

    struct FakeEncoder {
        size: (u32, u32),
        frames: Arc<Mutex<Vec<(u32, u32, bool)>>>,
        fail: bool,
    }

    impl VideoMaker for FakeMaker {
        fn encoder(&mut self, width: u32, height: u32) -> Result<Box<dyn VideoEncoder>, String> {
            Ok(Box::new(FakeEncoder {
                size: (width, height),
                frames: self.frames.clone(),
                fail: self.fail,
            }))
        }
    }

    impl VideoEncoder for FakeEncoder {
        fn encode(&mut self, bgra: &[u8], key: bool) -> Result<Vec<Encoded>, String> {
            if self.fail {
                return Err("the fake encoder fails".into());
            }
            assert_eq!(bgra.len() as u32, self.size.0 * self.size.1 * 4);
            if let Ok(mut f) = self.frames.lock() {
                f.push((self.size.0, self.size.1, key));
            }
            // An IDR slice for a key frame, a non-IDR slice otherwise.
            let nal = if key { 0x65 } else { 0x41 };
            Ok(vec![Encoded {
                key,
                data: vec![0, 0, 0, 1, nal],
            }])
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::testing::FakeMaker;
    use super::*;

    #[test]
    fn the_target_keeps_the_shape_is_even_and_never_grows() {
        assert_eq!(target_size(2940, 1912, 1600), (1600, 1040));
        assert_eq!(target_size(1280, 720, 1600), (1280, 720));
        assert_eq!(target_size(1001, 501, 4000), (1000, 500));
        assert_eq!(target_size(3, 1, 1), (2, 2));
    }

    #[test]
    fn the_bit_rate_follows_the_size_within_its_limits() {
        assert_eq!(bitrate(1280, 720), 2_764_800);
        assert_eq!(bitrate(3840, 2160), MAX_BITRATE);
        assert_eq!(bitrate(64, 64), 250_000);
    }

    #[test]
    fn scaling_averages_the_pixels_under_each_target_pixel() {
        // 4 × 2: a left half of 0 and a right half of 200 in each channel.
        let mut src = Vec::new();
        for _ in 0..2 {
            for x in 0..4 {
                let v = if x < 2 { 0 } else { 200 };
                src.extend([v, v, v, 255]);
            }
        }
        assert_eq!(
            scale_bgra(&src, 4, 2, 2, 1),
            vec![0, 0, 0, 255, 200, 200, 200, 255]
        );
        // 3 to 2 across: the middle source pixel is in both.
        let three = [0, 0, 0, 0, 90, 90, 90, 90, 180, 180, 180, 180];
        assert_eq!(
            scale_bgra(&three, 3, 1, 2, 1),
            vec![45, 45, 45, 45, 135, 135, 135, 135]
        );
        assert_eq!(scale_bgra(&src, 4, 2, 4, 2), src);
    }

    #[test]
    fn avcc_becomes_annex_b_and_a_cut_unit_is_refused() {
        let mut out = Vec::new();
        avcc_to_annexb(&mut out, &[0, 0, 0, 2, 0x65, 0xaa, 0, 0, 0, 1, 0x06], 4).unwrap();
        assert_eq!(out, [0, 0, 0, 1, 0x65, 0xaa, 0, 0, 0, 1, 0x06]);
        assert!(avcc_to_annexb(&mut out, &[0, 0, 0, 5, 1], 4).is_err());
        assert!(avcc_to_annexb(&mut out, &[0, 0], 4).is_err());
        assert!(avcc_to_annexb(&mut out, &[1], 0).is_err());
    }

    #[test]
    fn video_starts_with_a_key_frame_skips_still_pictures_and_keys_on_request() {
        let maker = FakeMaker::default();
        let mut v = VideoState::new(Box::new(maker.clone()), 50);
        let still = Frame::new(100, 70, vec![9; 100 * 70 * 4]).unwrap();
        let Some(ToViewer::Video {
            width,
            height,
            key,
            data,
        }) = v.frame(&still).unwrap()
        else {
            panic!("the first frame is sent");
        };
        assert_eq!((width, height, key), (50, 34, true));
        assert_eq!(data, [0, 0, 0, 1, 0x65]);
        assert_eq!(v.frame(&still).unwrap(), None, "nothing changed");
        let moved = Frame::new(100, 70, vec![10; 100 * 70 * 4]).unwrap();
        assert!(matches!(
            v.frame(&moved).unwrap(),
            Some(ToViewer::Video { key: false, .. })
        ));
        v.ask(50);
        assert!(
            matches!(
                v.frame(&moved).unwrap(),
                Some(ToViewer::Video { key: true, .. })
            ),
            "asked again: a key frame even for the same picture"
        );
        v.ask(40);
        assert!(matches!(
            v.frame(&moved).unwrap(),
            Some(ToViewer::Video {
                width: 40,
                key: true,
                ..
            })
        ));
        assert_eq!(
            maker.frames.lock().unwrap().clone(),
            vec![
                (50, 34, true),
                (50, 34, false),
                (50, 34, true),
                (40, 28, true)
            ]
        );
        let mut failing = VideoState::new(
            Box::new(FakeMaker {
                fail: true,
                ..FakeMaker::default()
            }),
            50,
        );
        assert!(failing.frame(&still).is_err());
    }
}
