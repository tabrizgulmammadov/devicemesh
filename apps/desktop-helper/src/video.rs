//! H.264 video for the Mini App screen (ADR 0034): the stream scales the monitor to the width the
//! viewer asked for and gives it to the encoder of the system (`mac`, `win`, `linux`), and sends
//! each encoded frame in Annex B. The parts that do not depend on the OS (sizes, scaling, colour
//! conversion, the Annex B scan) are tested everywhere.

use crate::capture::Frame;
use devicemesh_protocol::{Quality, ToViewer};
use std::time::{Duration, Instant};

/// A key frame at least this often while the picture changes, so a page that joins late or
/// dropped frames does not wait long.
pub const KEY_EVERY: Duration = Duration::from_secs(4);
/// Frames a second the encoder is told to expect.
pub const FPS: u32 = 30;
/// After the picture stops changing, the encoder gets it this many more times (one second).
/// A rate-controlled encoder gives a key frame only a few times the bits of an average frame,
/// too few for sharp text; each repeat spends the budget on what the last one lost, so a still
/// screen becomes sharp and then costs nothing.
pub const REFINE_FRAMES: u32 = FPS;
/// Most bits a second asked of the encoder at [`Quality::Balanced`] (ADR 0034, Decision 5).
/// 8 Mbit/s lets a 1920 × 1080 screen have its full 0.1 bit a pixel, so text stays sharp while
/// the picture moves; a screen that does not change costs far less. A free Oracle micro host
/// has 50 Mbit/s. [`Quality::Sharp`] allows twice this, [`Quality::Fast`] half.
pub const MAX_BITRATE: u32 = 8_000_000;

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
    fn encoder(
        &mut self,
        width: u32,
        height: u32,
        bitrate: u32,
    ) -> Result<Box<dyn VideoEncoder>, String>;
}

/// The bit rate for a picture at [`FPS`], at least 250 kbit/s: [`Quality::Balanced`] about
/// 0.1 bit a pixel up to [`MAX_BITRATE`]; [`Quality::Fast`] half of both; [`Quality::Sharp`]
/// twice both.
pub fn bitrate(width: u32, height: u32, quality: Quality) -> u32 {
    let (num, den, max) = match quality {
        Quality::Fast => (1, 20, MAX_BITRATE / 2),
        Quality::Balanced => (1, 10, MAX_BITRATE),
        Quality::Sharp => (1, 5, MAX_BITRATE * 2),
    };
    let wanted = u64::from(width) * u64::from(height) * u64::from(FPS) * num / den;
    wanted.clamp(250_000, u64::from(max)) as u32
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

/// Convert BGRA (`width` × `height`, both even, 4 bytes a pixel, no padding) to I420 in `out`:
/// the luma plane, then the U plane and the V plane at half the size each way. BT.601 limited
/// range, as `devicemesh_winvideo::bgra_to_nv12` (ADR 0034), with the chroma in two planes.
pub fn bgra_to_i420(
    bgra: &[u8],
    width: usize,
    height: usize,
    out: &mut Vec<u8>,
) -> Result<(), String> {
    if !width.is_multiple_of(2) || !height.is_multiple_of(2) || width == 0 || height == 0 {
        return Err(format!("{width}x{height} is not even"));
    }
    if bgra.len() != width * height * 4 {
        return Err(format!("{} bytes for {width}x{height} BGRA", bgra.len()));
    }
    let (cw, ch) = (width / 2, height / 2);
    out.clear();
    out.resize(width * height + 2 * cw * ch, 0);
    let (luma, chroma) = out.split_at_mut(width * height);
    let (u_plane, v_plane) = chroma.split_at_mut(cw * ch);
    for (y, px) in luma.iter_mut().zip(bgra.as_chunks::<4>().0) {
        let (b, g, r) = (i32::from(px[0]), i32::from(px[1]), i32::from(px[2]));
        *y = (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8;
    }
    let row = width * 4;
    for cy in 0..ch {
        let top = &bgra[2 * cy * row..(2 * cy + 1) * row];
        let bottom = &bgra[(2 * cy + 1) * row..(2 * cy + 2) * row];
        let us = &mut u_plane[cy * cw..(cy + 1) * cw];
        let vs = &mut v_plane[cy * cw..(cy + 1) * cw];
        for (cx, (u, v)) in us.iter_mut().zip(vs.iter_mut()).enumerate() {
            let at = cx * 8;
            let sum = |c: usize| {
                i32::from(top[at + c])
                    + i32::from(top[at + 4 + c])
                    + i32::from(bottom[at + c])
                    + i32::from(bottom[at + 4 + c])
            };
            let (b, g, r) = ((sum(0) + 2) / 4, (sum(1) + 2) / 4, (sum(2) + 2) / 4);
            *u = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128) as u8;
            *v = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128) as u8;
        }
    }
    Ok(())
}

/// The NAL unit types in Annex B `data`, in order (after three and four byte start codes).
pub fn nal_types(data: &[u8]) -> Vec<u8> {
    let mut types = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            if let Some(&header) = data.get(i + 3) {
                types.push(header & 0x1f);
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    types
}

/// `data` holds an IDR slice (NAL type 5).
pub fn is_key(data: &[u8]) -> bool {
    nal_types(data).contains(&5)
}

/// Video of one stream, from the viewer's request until it asks for tiles again.
pub struct VideoState {
    maker: Box<dyn VideoMaker>,
    /// The width the viewer asked for.
    pub width: u16,
    /// The quality the viewer asked for: the encoder's bit rate.
    pub quality: Quality,
    encoder: Option<(Box<dyn VideoEncoder>, (u32, u32))>,
    /// The last picture given to the encoder, to skip a frame that did not change.
    last: Vec<u8>,
    force_key: bool,
    last_key: Option<Instant>,
    /// Repeats of the still picture left ([`REFINE_FRAMES`]).
    refine: u32,
}

impl VideoState {
    pub fn new(maker: Box<dyn VideoMaker>, width: u16, quality: Quality) -> Self {
        Self {
            maker,
            width,
            quality,
            encoder: None,
            last: Vec::new(),
            force_key: true,
            last_key: None,
            refine: 0,
        }
    }

    /// The viewer asked again: a new width or quality, or the same for a key frame. A new
    /// quality needs a new encoder, made at the next frame.
    pub fn ask(&mut self, width: u16, quality: Quality) {
        if quality != self.quality {
            self.quality = quality;
            self.encoder = None;
        }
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

    /// Encode a captured frame. `None`: nothing to send (the picture did not change and is
    /// sharp already, or the encoder holds it). `Err`: the encoder failed; the stream goes back
    /// to tiles.
    pub fn frame(&mut self, frame: &Frame) -> Result<Option<ToViewer>, String> {
        let size = target_size(frame.width, frame.height, u32::from(self.width));
        if self.encoder.as_ref().is_none_or(|(_, s)| *s != size) {
            let rate = bitrate(size.0, size.1, self.quality);
            self.encoder = Some((self.maker.encoder(size.0, size.1, rate)?, size));
            self.force_key = true;
            self.last.clear();
        }
        let scaled = scale_bgra(&frame.bgra, frame.width, frame.height, size.0, size.1);
        let due = self.last_key.is_none_or(|t| t.elapsed() >= KEY_EVERY);
        let changed = scaled != self.last;
        if changed || self.force_key {
            self.refine = REFINE_FRAMES;
        } else if self.refine == 0 {
            return Ok(None);
        } else {
            // The same picture again, never as a key frame: that would start over.
            self.refine -= 1;
        }
        let key = self.force_key || (changed && due);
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
    use super::{Encoded, FPS, KEY_EVERY, VideoEncoder, VideoMaker, avcc_to_annexb};
    use std::sync::OnceLock;

    /// Makes VideoToolbox encoders.
    pub struct VideoToolbox;

    /// `true` when this Mac makes an encoder: tried once per helper run.
    pub fn available() -> bool {
        static OK: OnceLock<bool> = OnceLock::new();
        *OK.get_or_init(|| match VideoToolbox.encoder(64, 64, 250_000) {
            Ok(_) => true,
            Err(e) => {
                crate::log(&format!("no H.264 encoder: {e}"));
                false
            }
        })
    }

    impl VideoMaker for VideoToolbox {
        fn encoder(
            &mut self,
            width: u32,
            height: u32,
            bitrate: u32,
        ) -> Result<Box<dyn VideoEncoder>, String> {
            let e = devicemesh_macvideo::Encoder::new(
                width,
                height,
                bitrate,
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
    use super::{Encoded, FPS, KEY_EVERY, VideoEncoder, VideoMaker};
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
        fn encoder(
            &mut self,
            width: u32,
            height: u32,
            bitrate: u32,
        ) -> Result<Box<dyn VideoEncoder>, String> {
            let e = devicemesh_winvideo::Encoder::new(
                width,
                height,
                bitrate,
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

/// Linux: Cisco's OpenH264 binary (ADR 0036), loaded at run time through the `openh264` crate.
/// The install scripts download it from Cisco to [`linux::LIBRARY`]; the helper loads only that
/// file, only when it and its folders belong to root and nobody else can write them, and only when
/// its SHA-256 is one of Cisco's binaries (the crate's check). Without it the helper keeps tiles.
#[cfg(target_os = "linux")]
pub mod linux {
    use super::{Encoded, FPS, KEY_EVERY, VideoEncoder, VideoMaker, bgra_to_i420, is_key};
    use openh264::encoder::{
        BitRate, Complexity, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, Profile,
        RateControlMode, UsageType, VuiConfig,
    };
    use openh264::formats::YUVSlices;
    use openh264::{OpenH264API, Timestamp};
    use std::fs::Metadata;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;
    use std::time::Instant;

    /// The one place the helper loads OpenH264 from. `devicemesh-openh264 on` (root) puts Cisco's
    /// binary there; the library's own name (soname) is `libopenh264.so.8`.
    pub const LIBRARY: &str = "/usr/lib/devicemesh/libopenh264.so.8";

    /// Makes OpenH264 encoders from the library at one path.
    pub struct OpenH264 {
        path: PathBuf,
    }

    impl OpenH264 {
        /// The installed library at [`LIBRARY`], once its owner and mode were checked.
        pub fn installed() -> Result<Self, String> {
            let path = Path::new(LIBRARY);
            trusted_path(path)?;
            Ok(Self { path: path.into() })
        }

        /// The library at `path`, without the owner check: for the tests, which download Cisco's
        /// binary into a folder of their own.
        pub fn at(path: impl Into<PathBuf>) -> Self {
            Self { path: path.into() }
        }
    }

    /// `true` when this system makes an encoder: tried once per helper run, and the reason logged
    /// once when not.
    pub fn available() -> bool {
        static OK: OnceLock<bool> = OnceLock::new();
        *OK.get_or_init(|| {
            match OpenH264::installed().and_then(|mut o| o.encoder(64, 64, 250_000).map(drop)) {
                Ok(()) => true,
                Err(e) => {
                    crate::log(&format!("no H.264 encoder, the screen uses tiles: {e}"));
                    false
                }
            }
        })
    }

    /// The file and each folder above it belong to root and only root can write them, and the
    /// file itself is a regular file, not a link. Otherwise another account could swap the library
    /// between the hash check and the load.
    pub fn trusted_path(path: &Path) -> Result<(), String> {
        let at = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
        let meta = std::fs::symlink_metadata(path).map_err(|e| at(path, e))?;
        if !meta.file_type().is_file() {
            return Err(format!("{} is not a regular file", path.display()));
        }
        trusted(path, &meta)?;
        for dir in path.ancestors().skip(1) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            let meta = std::fs::metadata(dir).map_err(|e| at(dir, e))?;
            trusted(dir, &meta)?;
        }
        Ok(())
    }

    fn trusted(path: &Path, meta: &Metadata) -> Result<(), String> {
        if meta.uid() != 0 {
            return Err(format!("{} does not belong to root", path.display()));
        }
        if meta.mode() & 0o022 != 0 {
            return Err(format!(
                "{} can be written by others (mode {:o})",
                path.display(),
                meta.mode() & 0o7777
            ));
        }
        Ok(())
    }

    impl VideoMaker for OpenH264 {
        fn encoder(
            &mut self,
            width: u32,
            height: u32,
            bitrate: u32,
        ) -> Result<Box<dyn VideoEncoder>, String> {
            Ok(Box::new(Oh264::new(&self.path, width, height, bitrate)?))
        }
    }

    /// One OpenH264 encoder of one size.
    struct Oh264 {
        encoder: Encoder,
        size: (usize, usize),
        yuv: Vec<u8>,
        start: Instant,
        /// The encoder took its first frame, so it is initialised and takes a key frame request.
        started: bool,
    }

    impl Oh264 {
        fn new(path: &Path, width: u32, height: u32, bitrate: u32) -> Result<Self, String> {
            // The crate reads the file, compares its SHA-256 with the Cisco binaries it knows and
            // only then loads it.
            let api = OpenH264API::from_blob_path(path)
                .map_err(|e| format!("OpenH264 at {}: {e}", path.display()))?;
            let config = EncoderConfig::new()
                .usage_type(UsageType::ScreenContentRealTime)
                .profile(Profile::Baseline)
                .rate_control_mode(RateControlMode::Bitrate)
                .bitrate(BitRate::from_bps(bitrate))
                .max_frame_rate(FrameRate::from_hz(FPS as f32))
                // Each frame comes back: a still picture is not sent at all (`VideoState`), so a
                // skipped frame would only lose a change.
                .skip_frames(false)
                .intra_frame_period(IntraFramePeriod::from_num_frames(
                    FPS * KEY_EVERY.as_secs() as u32,
                ))
                // OpenH264 turns both off for screen content anyway, with a warning each time.
                .adaptive_quantization(false)
                .background_detection(false)
                .complexity(Complexity::Low)
                .num_threads(1)
                .vui(VuiConfig::bt601());
            let encoder = Encoder::with_api_config(api, config)
                .map_err(|e| format!("OpenH264 encoder: {e}"))?;
            Ok(Self {
                encoder,
                size: (width as usize, height as usize),
                yuv: Vec::new(),
                start: Instant::now(),
                started: false,
            })
        }
    }

    impl VideoEncoder for Oh264 {
        fn encode(&mut self, bgra: &[u8], key: bool) -> Result<Vec<Encoded>, String> {
            let (w, h) = self.size;
            bgra_to_i420(bgra, w, h, &mut self.yuv)?;
            if key && self.started {
                self.encoder.force_intra_frame();
            }
            let (y, uv) = self.yuv.split_at(w * h);
            let (u, v) = uv.split_at(w * h / 4);
            let source = YUVSlices::new((y, u, v), (w, h), (w, w / 2, w / 2));
            let at = Timestamp::from_millis(self.start.elapsed().as_millis() as u64);
            let data = self
                .encoder
                .encode_at(&source, at)
                .map_err(|e| format!("OpenH264 encode: {e}"))?
                .to_vec();
            self.started = true;
            if data.is_empty() {
                return Ok(Vec::new());
            }
            Ok(vec![Encoded {
                key: is_key(&data),
                data,
            }])
        }
    }
}

/// The OS encoder of this system, if it makes one.
#[cfg(target_os = "linux")]
pub fn native() -> Option<Box<dyn VideoMaker>> {
    if !linux::available() {
        return None;
    }
    match linux::OpenH264::installed() {
        Ok(o) => Some(Box::new(o)),
        Err(e) => {
            crate::log(&format!("no H.264 encoder: {e}"));
            None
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

    /// What the fake encoders were asked: `(width, height, key)` for each frame, and the bit
    /// rate of each encoder made.
    #[derive(Clone, Default)]
    pub struct FakeMaker {
        pub frames: Arc<Mutex<Vec<(u32, u32, bool)>>>,
        pub rates: Arc<Mutex<Vec<u32>>>,
        pub fail: bool,
    }

    struct FakeEncoder {
        size: (u32, u32),
        frames: Arc<Mutex<Vec<(u32, u32, bool)>>>,
        fail: bool,
    }

    impl VideoMaker for FakeMaker {
        fn encoder(
            &mut self,
            width: u32,
            height: u32,
            bitrate: u32,
        ) -> Result<Box<dyn VideoEncoder>, String> {
            if let Ok(mut r) = self.rates.lock() {
                r.push(bitrate);
            }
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
        let b = Quality::Balanced;
        assert_eq!(bitrate(1280, 720, b), 2_764_800);
        assert_eq!(
            bitrate(1920, 1080, b),
            6_220_800,
            "a full HD screen is not capped"
        );
        assert_eq!(bitrate(3840, 2160, b), MAX_BITRATE);
        assert_eq!(bitrate(64, 64, b), 250_000);
    }

    #[test]
    fn fast_halves_and_sharp_doubles_the_bits_and_the_cap() {
        assert_eq!(bitrate(1280, 720, Quality::Fast), 1_382_400);
        assert_eq!(bitrate(3840, 2160, Quality::Fast), MAX_BITRATE / 2);
        assert_eq!(bitrate(1920, 1080, Quality::Sharp), 12_441_600);
        assert_eq!(bitrate(2560, 1440, Quality::Sharp), MAX_BITRATE * 2);
        assert_eq!(bitrate(64, 64, Quality::Sharp), 250_000);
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
    fn white_black_and_grey_convert_to_their_limited_range_values() {
        let mut px = Vec::new();
        // Row 0: white, black; row 1: white, black. One 2 × 2 block.
        for _ in 0..2 {
            px.extend([255, 255, 255, 255, 0, 0, 0, 255]);
        }
        let mut i420 = Vec::new();
        bgra_to_i420(&px, 2, 2, &mut i420).unwrap();
        assert_eq!(&i420[..4], &[235, 16, 235, 16]);
        // The block averages to grey: no colour.
        assert_eq!(&i420[4..], &[128, 128]);
    }

    #[test]
    fn pure_red_and_blue_move_the_chroma_the_right_way() {
        let mut i420 = Vec::new();
        bgra_to_i420(&[0u8, 0, 255, 255].repeat(4), 2, 2, &mut i420).unwrap();
        assert_eq!(i420[0], 82);
        assert!(i420[4] < 128 && i420[5] > 200, "{:?}", &i420[4..]);
        bgra_to_i420(&[255u8, 0, 0, 255].repeat(4), 2, 2, &mut i420).unwrap();
        assert_eq!(i420[0], 41);
        assert!(i420[4] > 200 && i420[5] < 128, "{:?}", &i420[4..]);
    }

    #[test]
    fn the_planes_have_the_i420_layout_and_match_the_windows_conversion() {
        let (w, h) = (6, 4);
        // Blue grows to the right, red down: each 2 × 2 block has its own colour.
        let px: Vec<u8> = (0..w * h)
            .flat_map(|i| [(i % w * 40) as u8, 90, (i / w * 60) as u8, 255])
            .collect();
        let mut i420 = Vec::new();
        bgra_to_i420(&px, w, h, &mut i420).unwrap();
        assert_eq!(i420.len(), w * h * 3 / 2);
        let (u, v) = i420[w * h..].split_at(w * h / 4);
        // Blue raises U to the right; red raises V downwards.
        assert!(u[0] < u[1] && u[1] < u[2], "{u:?}");
        assert!(v[0] < v[3], "{v:?}");
        // The same values as the NV12 conversion of the Windows encoder, in two planes.
        let mut nv12 = Vec::new();
        nv12.extend(&i420[..w * h]);
        for (a, b) in u.iter().zip(v) {
            nv12.extend([*a, *b]);
        }
        assert_eq!(nv12, nv12_reference(&px, w, h));
        assert!(bgra_to_i420(&px, 5, 4, &mut i420).is_err());
        assert!(
            bgra_to_i420(&px[4..], w, h, &mut i420).is_err(),
            "a short frame"
        );
        assert!(bgra_to_i420(&[], 0, 0, &mut i420).is_err());
    }

    /// `devicemesh_winvideo::bgra_to_nv12`, copied: that crate is not a dependency on Linux.
    fn nv12_reference(bgra: &[u8], width: usize, height: usize) -> Vec<u8> {
        let mut out = vec![0u8; width * height * 3 / 2];
        let (luma, chroma) = out.split_at_mut(width * height);
        for (y, px) in luma.iter_mut().zip(bgra.as_chunks::<4>().0) {
            let (b, g, r) = (i32::from(px[0]), i32::from(px[1]), i32::from(px[2]));
            *y = (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8;
        }
        let row = width * 4;
        for (cy, line) in chroma.chunks_exact_mut(width).enumerate() {
            let top = &bgra[2 * cy * row..(2 * cy + 1) * row];
            let bottom = &bgra[(2 * cy + 1) * row..(2 * cy + 2) * row];
            for (cx, uv) in line.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                let at = cx * 8;
                let sum = |c: usize| {
                    i32::from(top[at + c])
                        + i32::from(top[at + 4 + c])
                        + i32::from(bottom[at + c])
                        + i32::from(bottom[at + 4 + c])
                };
                let (b, g, r) = ((sum(0) + 2) / 4, (sum(1) + 2) / 4, (sum(2) + 2) / 4);
                uv[0] = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128) as u8;
                uv[1] = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128) as u8;
            }
        }
        out
    }

    #[test]
    fn the_scan_finds_the_nal_types_after_three_and_four_byte_start_codes() {
        let data = [
            0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 9,
        ];
        assert_eq!(nal_types(&data), vec![7, 8, 5]);
        assert!(is_key(&data));
        assert!(!is_key(&[0, 0, 0, 1, 0x41, 7]));
        assert!(nal_types(&[0, 0, 1]).is_empty());
        assert!(nal_types(&[]).is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_a_root_owned_library_that_nobody_else_can_write_is_loaded() {
        use super::linux::{OpenH264, trusted_path};
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("dm-oh264-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let lib = dir.join("libopenh264.so.8");
        std::fs::write(&lib, b"not a library").unwrap();
        // The temporary folder is writable by everyone (and the file is not root's in CI).
        assert!(trusted_path(&lib).is_err());
        std::fs::set_permissions(&lib, std::fs::Permissions::from_mode(0o666)).unwrap();
        let err = trusted_path(&lib).unwrap_err();
        assert!(
            err.contains("written by others") || err.contains("root"),
            "{err}"
        );
        let link = dir.join("link.so");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&lib, &link).unwrap();
        assert!(
            trusted_path(&link)
                .unwrap_err()
                .contains("not a regular file")
        );
        assert!(trusted_path(&dir.join("missing.so")).is_err());
        // A file that is not one of Cisco's binaries is refused before it is loaded.
        let err = match OpenH264::at(&lib).encoder(64, 64, 250_000) {
            Err(e) => e,
            Ok(_) => panic!("a file that is not Cisco's binary was loaded"),
        };
        assert!(err.contains("OpenH264"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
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
        let mut v = VideoState::new(Box::new(maker.clone()), 50, Quality::Balanced);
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
        // The still picture goes to the encoder again for a second, so it gets sharp, then no more.
        for _ in 0..REFINE_FRAMES {
            assert!(matches!(
                v.frame(&still).unwrap(),
                Some(ToViewer::Video { key: false, .. })
            ));
        }
        assert_eq!(v.frame(&still).unwrap(), None, "nothing changed");
        maker.frames.lock().unwrap().truncate(1);
        let moved = Frame::new(100, 70, vec![10; 100 * 70 * 4]).unwrap();
        assert!(matches!(
            v.frame(&moved).unwrap(),
            Some(ToViewer::Video { key: false, .. })
        ));
        // A change starts the repeats again.
        for _ in 0..REFINE_FRAMES {
            assert!(v.frame(&moved).unwrap().is_some());
        }
        assert_eq!(v.frame(&moved).unwrap(), None);
        maker.frames.lock().unwrap().truncate(2);
        v.ask(50, Quality::Balanced);
        assert!(
            matches!(
                v.frame(&moved).unwrap(),
                Some(ToViewer::Video { key: true, .. })
            ),
            "asked again: a key frame even for the same picture"
        );
        v.ask(40, Quality::Balanced);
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
            Quality::Balanced,
        );
        assert!(failing.frame(&still).is_err());
    }

    #[test]
    fn a_new_quality_makes_a_new_encoder_with_its_bit_rate() {
        let maker = FakeMaker::default();
        let mut v = VideoState::new(Box::new(maker.clone()), 1280, Quality::Balanced);
        let frame = Frame::new(1280, 720, vec![9; 1280 * 720 * 4]).unwrap();
        assert!(v.frame(&frame).unwrap().is_some());
        v.ask(1280, Quality::Balanced);
        assert!(v.frame(&frame).unwrap().is_some());
        assert_eq!(
            maker.rates.lock().unwrap().len(),
            1,
            "the same quality keeps the encoder"
        );
        v.ask(1280, Quality::Sharp);
        assert!(matches!(
            v.frame(&frame).unwrap(),
            Some(ToViewer::Video { key: true, .. })
        ));
        v.ask(1280, Quality::Fast);
        assert!(v.frame(&frame).unwrap().is_some());
        assert_eq!(
            maker.rates.lock().unwrap().clone(),
            [
                bitrate(1280, 720, Quality::Balanced),
                bitrate(1280, 720, Quality::Sharp),
                bitrate(1280, 720, Quality::Fast)
            ]
        );
    }
}
