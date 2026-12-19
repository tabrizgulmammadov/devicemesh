//! VideoToolbox compression session, real time, H.264 Baseline, no frame reordering.
//!
//! Every symbol used here is in macOS 10.9 or earlier, older than the helper's minimum, so the
//! helper never fails to load for a missing one.

use std::ffi::c_void;
use std::ptr;
use std::sync::Mutex;

type CFTypeRef = *const c_void;
type OSStatus = i32;

#[repr(C)]
#[derive(Clone, Copy)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

type OutputCallback = unsafe extern "C" fn(*mut c_void, *mut c_void, OSStatus, u32, CFTypeRef);

/// `kCFNumberSInt32Type` and `kCFNumberFloat64Type`.
const NUMBER_SINT32: isize = 3;
const NUMBER_FLOAT64: isize = 6;
/// `kCMVideoCodecType_H264`, 'avc1'.
const CODEC_H264: u32 = 0x6176_6331;
/// `kCVPixelFormatType_32BGRA`, 'BGRA'.
const PIXEL_BGRA: u32 = 0x4247_5241;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: CFTypeRef);
    fn CFNumberCreate(allocator: CFTypeRef, the_type: isize, value: *const c_void) -> CFTypeRef;
    fn CFDictionaryCreate(
        allocator: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFTypeRef;
    fn CFDictionaryGetValue(dict: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    fn CFArrayGetCount(array: CFTypeRef) -> isize;
    fn CFArrayGetValueAtIndex(array: CFTypeRef, index: isize) -> CFTypeRef;
    fn CFBooleanGetValue(boolean: CFTypeRef) -> u8;
    static kCFBooleanTrue: CFTypeRef;
    static kCFBooleanFalse: CFTypeRef;
    // Only their addresses are used.
    static kCFTypeDictionaryKeyCallBacks: u8;
    static kCFTypeDictionaryValueCallBacks: u8;
}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    fn CMSampleBufferGetDataBuffer(sample: CFTypeRef) -> CFTypeRef;
    fn CMSampleBufferGetFormatDescription(sample: CFTypeRef) -> CFTypeRef;
    fn CMSampleBufferGetSampleAttachmentsArray(sample: CFTypeRef, create: u8) -> CFTypeRef;
    fn CMBlockBufferGetDataLength(block: CFTypeRef) -> usize;
    fn CMBlockBufferCopyDataBytes(
        block: CFTypeRef,
        offset: usize,
        length: usize,
        destination: *mut c_void,
    ) -> OSStatus;
    fn CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
        description: CFTypeRef,
        index: usize,
        set_out: *mut *const u8,
        size_out: *mut usize,
        count_out: *mut usize,
        nal_header_length_out: *mut i32,
    ) -> OSStatus;
    fn CMTimeMake(value: i64, timescale: i32) -> CMTime;
    static kCMTimeInvalid: CMTime;
    static kCMSampleAttachmentKey_NotSync: CFTypeRef;
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    fn CVPixelBufferCreate(
        allocator: CFTypeRef,
        width: usize,
        height: usize,
        format: u32,
        attributes: CFTypeRef,
        out: *mut CFTypeRef,
    ) -> i32;
    fn CVPixelBufferLockBaseAddress(buffer: CFTypeRef, flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(buffer: CFTypeRef, flags: u64) -> i32;
    fn CVPixelBufferGetBaseAddress(buffer: CFTypeRef) -> *mut c_void;
    fn CVPixelBufferGetBytesPerRow(buffer: CFTypeRef) -> usize;
}

#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {
    fn VTCompressionSessionCreate(
        allocator: CFTypeRef,
        width: i32,
        height: i32,
        codec: u32,
        encoder_specification: CFTypeRef,
        source_attributes: CFTypeRef,
        compressed_allocator: CFTypeRef,
        output: Option<OutputCallback>,
        refcon: *mut c_void,
        out: *mut CFTypeRef,
    ) -> OSStatus;
    fn VTSessionSetProperty(session: CFTypeRef, key: CFTypeRef, value: CFTypeRef) -> OSStatus;
    fn VTCompressionSessionPrepareToEncodeFrames(session: CFTypeRef) -> OSStatus;
    fn VTCompressionSessionEncodeFrame(
        session: CFTypeRef,
        image: CFTypeRef,
        presentation: CMTime,
        duration: CMTime,
        frame_properties: CFTypeRef,
        source_refcon: *mut c_void,
        info_flags_out: *mut u32,
    ) -> OSStatus;
    fn VTCompressionSessionCompleteFrames(session: CFTypeRef, until: CMTime) -> OSStatus;
    fn VTCompressionSessionInvalidate(session: CFTypeRef);
    static kVTCompressionPropertyKey_RealTime: CFTypeRef;
    static kVTCompressionPropertyKey_ProfileLevel: CFTypeRef;
    static kVTCompressionPropertyKey_AllowFrameReordering: CFTypeRef;
    static kVTCompressionPropertyKey_AverageBitRate: CFTypeRef;
    static kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration: CFTypeRef;
    static kVTCompressionPropertyKey_ExpectedFrameRate: CFTypeRef;
    static kVTProfileLevel_H264_Baseline_AutoLevel: CFTypeRef;
    static kVTEncodeFrameOptionKey_ForceKeyFrame: CFTypeRef;
}

/// One encoded frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub key: bool,
    /// The SPS and the PPS, for a key frame; empty otherwise.
    pub parameter_sets: Vec<Vec<u8>>,
    /// The frame's NAL units, each after a big-endian length of `nal_length_size` bytes.
    pub avcc: Vec<u8>,
    pub nal_length_size: usize,
}

/// What the output callback collects until [`Encoder::encode`] takes it.
type Done = Mutex<Vec<Result<Frame, String>>>;

/// A real-time H.264 encoder of one size. Not `Send`: it stays on the stream's thread.
pub struct Encoder {
    session: CFTypeRef,
    pixels: CFTypeRef,
    width: usize,
    height: usize,
    fps: i32,
    frames: i64,
    // Boxed so its address, given to VideoToolbox, stays the same. Dropped after the session.
    done: Box<Done>,
}

/// A `CFNumber`, released when dropped.
struct Number(CFTypeRef);

impl Number {
    fn i32(v: i32) -> Self {
        // SAFETY: `v` lives during the call; CFNumberCreate copies it.
        Self(unsafe { CFNumberCreate(ptr::null(), NUMBER_SINT32, (&raw const v).cast()) })
    }

    fn f64(v: f64) -> Self {
        // SAFETY: as in `i32`.
        Self(unsafe { CFNumberCreate(ptr::null(), NUMBER_FLOAT64, (&raw const v).cast()) })
    }
}

impl Drop for Number {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: created by CFNumberCreate above and released once.
            unsafe { CFRelease(self.0) };
        }
    }
}

fn check(status: i32, what: &str) -> Result<(), String> {
    if status == 0 {
        Ok(())
    } else {
        Err(format!("{what}: status {status}"))
    }
}

impl Encoder {
    /// A session for `width` × `height` (both even), at about `bitrate` bits a second and
    /// `fps` frames a second, with a key frame at least every `key_every` seconds.
    pub fn new(
        width: u32,
        height: u32,
        bitrate: u32,
        fps: u32,
        key_every: f64,
    ) -> Result<Self, String> {
        let (Ok(w), Ok(h), Ok(rate), Ok(fps)) = (
            i32::try_from(width),
            i32::try_from(height),
            i32::try_from(bitrate),
            i32::try_from(fps),
        ) else {
            return Err("encoder size or rate out of range".into());
        };
        if w < 2 || h < 2 || w % 2 != 0 || h % 2 != 0 || fps < 1 {
            return Err(format!("encoder size {w}x{h} at {fps} fps"));
        }
        let done: Box<Done> = Box::new(Mutex::new(Vec::new()));
        let mut session: CFTypeRef = ptr::null();
        // SAFETY: the out pointer is valid; the refcon is the boxed `done`, which outlives the
        // session (Drop invalidates the session before `done` goes).
        let status = unsafe {
            VTCompressionSessionCreate(
                ptr::null(),
                w,
                h,
                CODEC_H264,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                Some(output),
                (&raw const *done).cast_mut().cast(),
                &raw mut session,
            )
        };
        check(status, "VTCompressionSessionCreate")?;
        if session.is_null() {
            return Err("VTCompressionSessionCreate gave no session".into());
        }
        let mut pixels: CFTypeRef = ptr::null();
        // SAFETY: the out pointer is valid; a null attributes dictionary is allowed.
        let created = unsafe {
            CVPixelBufferCreate(
                ptr::null(),
                width as usize,
                height as usize,
                PIXEL_BGRA,
                ptr::null(),
                &raw mut pixels,
            )
        };
        let encoder = Self {
            session,
            pixels,
            width: width as usize,
            height: height as usize,
            fps,
            frames: 0,
            done,
        };
        check(created, "CVPixelBufferCreate")?;
        if encoder.pixels.is_null() {
            return Err("CVPixelBufferCreate gave no buffer".into());
        }
        // SAFETY: the keys and values are VideoToolbox and CoreFoundation constants or live
        // `Number`s; the session is valid.
        unsafe {
            let set = |key: CFTypeRef, value: CFTypeRef, what: &str| {
                check(VTSessionSetProperty(encoder.session, key, value), what)
            };
            set(
                kVTCompressionPropertyKey_RealTime,
                kCFBooleanTrue,
                "RealTime",
            )?;
            set(
                kVTCompressionPropertyKey_AllowFrameReordering,
                kCFBooleanFalse,
                "AllowFrameReordering",
            )?;
            set(
                kVTCompressionPropertyKey_ProfileLevel,
                kVTProfileLevel_H264_Baseline_AutoLevel,
                "ProfileLevel",
            )?;
            let rate = Number::i32(rate);
            set(
                kVTCompressionPropertyKey_AverageBitRate,
                rate.0,
                "AverageBitRate",
            )?;
            let fps = Number::i32(fps);
            // Some encoders do not take these two: they are hints.
            let _ = set(
                kVTCompressionPropertyKey_ExpectedFrameRate,
                fps.0,
                "ExpectedFrameRate",
            );
            let every = Number::f64(key_every);
            let _ = set(
                kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration,
                every.0,
                "MaxKeyFrameIntervalDuration",
            );
            check(
                VTCompressionSessionPrepareToEncodeFrames(encoder.session),
                "PrepareToEncodeFrames",
            )?;
        }
        Ok(encoder)
    }

    /// Encode one BGRA frame of the encoder's size; `key` forces a key frame. It waits for the
    /// encoder, so the frames it returns are all that this frame gave.
    pub fn encode(&mut self, bgra: &[u8], key: bool) -> Result<Vec<Frame>, String> {
        let row = self.width * 4;
        if bgra.len() != row * self.height {
            return Err(format!(
                "frame of {} bytes for {}x{}",
                bgra.len(),
                self.width,
                self.height
            ));
        }
        // SAFETY: the buffer is ours and BGRA of this size; it is locked while written, and each
        // row is written within `bytes_per_row`, which is at least `row`.
        unsafe {
            check(
                CVPixelBufferLockBaseAddress(self.pixels, 0),
                "CVPixelBufferLockBaseAddress",
            )?;
            let base = CVPixelBufferGetBaseAddress(self.pixels).cast::<u8>();
            let stride = CVPixelBufferGetBytesPerRow(self.pixels);
            if base.is_null() || stride < row {
                CVPixelBufferUnlockBaseAddress(self.pixels, 0);
                return Err("the pixel buffer has no room".into());
            }
            for (y, src) in bgra.chunks_exact(row).enumerate() {
                ptr::copy_nonoverlapping(src.as_ptr(), base.add(y * stride), row);
            }
            CVPixelBufferUnlockBaseAddress(self.pixels, 0);
        }
        let props = if key {
            // SAFETY: one key and one value, both constants; the callbacks are CoreFoundation's.
            unsafe {
                let keys = [kVTEncodeFrameOptionKey_ForceKeyFrame];
                let values = [kCFBooleanTrue];
                CFDictionaryCreate(
                    ptr::null(),
                    keys.as_ptr(),
                    values.as_ptr(),
                    1,
                    (&raw const kCFTypeDictionaryKeyCallBacks).cast(),
                    (&raw const kCFTypeDictionaryValueCallBacks).cast(),
                )
            }
        } else {
            ptr::null()
        };
        // SAFETY: the session and the buffer are valid; `props` is null or a dictionary that is
        // released after the call. CompleteFrames returns after every output callback ran.
        let status = unsafe {
            let pts = CMTimeMake(self.frames, self.fps);
            let duration = CMTimeMake(1, self.fps);
            let status = VTCompressionSessionEncodeFrame(
                self.session,
                self.pixels,
                pts,
                duration,
                props,
                ptr::null_mut(),
                ptr::null_mut(),
            );
            if !props.is_null() {
                CFRelease(props);
            }
            if status == 0 {
                VTCompressionSessionCompleteFrames(self.session, kCMTimeInvalid)
            } else {
                status
            }
        };
        self.frames += 1;
        check(status, "VTCompressionSessionEncodeFrame")?;
        let done = match self.done.lock() {
            Ok(mut d) => std::mem::take(&mut *d),
            Err(_) => return Err("the encoder output lock is poisoned".into()),
        };
        done.into_iter().collect()
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: both were created in `new` and are released once; invalidating first ends the
        // callbacks before `done` is dropped.
        unsafe {
            VTCompressionSessionInvalidate(self.session);
            CFRelease(self.session);
            if !self.pixels.is_null() {
                CFRelease(self.pixels);
            }
        }
    }
}

/// VideoToolbox's output callback: one encoded frame, or why there is none.
unsafe extern "C" fn output(
    refcon: *mut c_void,
    _source: *mut c_void,
    status: OSStatus,
    _flags: u32,
    sample: CFTypeRef,
) {
    if refcon.is_null() {
        return;
    }
    // SAFETY: the refcon is the encoder's boxed `Done`, alive while the session is.
    let done = unsafe { &*refcon.cast::<Done>() };
    let result = if status != 0 {
        Err(format!("encoder output: status {status}"))
    } else if sample.is_null() {
        // A dropped frame: nothing to send.
        return;
    } else {
        // SAFETY: VideoToolbox gives a valid sample buffer for the time of the callback.
        unsafe { frame_of(sample) }
    };
    if let Ok(mut d) = done.lock() {
        d.push(result);
    }
}

/// The frame in `sample`: key or not, the parameter sets of a key frame, and its data.
///
/// # Safety
/// `sample` is a valid `CMSampleBuffer`.
unsafe fn frame_of(sample: CFTypeRef) -> Result<Frame, String> {
    // SAFETY: the caller's sample buffer; every pointer read is checked for null and owned by it.
    unsafe {
        let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, 0);
        let mut key = true;
        if !attachments.is_null() && CFArrayGetCount(attachments) > 0 {
            let first = CFArrayGetValueAtIndex(attachments, 0);
            if !first.is_null() {
                let not_sync = CFDictionaryGetValue(first, kCMSampleAttachmentKey_NotSync);
                key = not_sync.is_null() || CFBooleanGetValue(not_sync) == 0;
            }
        }
        let description = CMSampleBufferGetFormatDescription(sample);
        let mut parameter_sets = Vec::new();
        let mut nal_length_size = 4;
        if !description.is_null() {
            let (mut set, mut size, mut count, mut header) = (ptr::null(), 0usize, 0usize, 0i32);
            let first = CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                description,
                0,
                &raw mut set,
                &raw mut size,
                &raw mut count,
                &raw mut header,
            );
            if first == 0 && (1..=4).contains(&header) {
                nal_length_size = header as usize;
            }
            if key && first == 0 {
                for i in 0..count {
                    let (mut set, mut size) = (ptr::null(), 0usize);
                    let got = CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                        description,
                        i,
                        &raw mut set,
                        &raw mut size,
                        ptr::null_mut(),
                        ptr::null_mut(),
                    );
                    if got == 0 && !set.is_null() {
                        parameter_sets.push(std::slice::from_raw_parts(set, size).to_vec());
                    }
                }
            }
        }
        let block = CMSampleBufferGetDataBuffer(sample);
        if block.is_null() {
            return Err("the encoded frame has no data".into());
        }
        let length = CMBlockBufferGetDataLength(block);
        let mut avcc = vec![0u8; length];
        check(
            CMBlockBufferCopyDataBytes(block, 0, length, avcc.as_mut_ptr().cast()),
            "CMBlockBufferCopyDataBytes",
        )?;
        Ok(Frame {
            key,
            parameter_sets,
            avcc,
            nal_length_size,
        })
    }
}
