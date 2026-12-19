//! The Media Foundation H.264 encoder (`CLSID_MSH264EncoderMFT`), driven synchronously: one NV12
//! sample in, the finished samples out, on the thread that made the encoder.
//!
//! The four Media Foundation functions come from mfplat.dll through `GetProcAddress`, so the
//! helper does not import mfplat.dll and starts where it is missing. COM interfaces are called
//! through their vtables, which import nothing.

use crate::{bgra_to_nv12, is_key, nal_types};
use std::mem::ManuallyDrop;
use std::sync::OnceLock;
use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, VARIANT_TRUE};
use windows::Win32::Media::MediaFoundation::{
    CLSID_MSH264EncoderMFT, CODECAPI_AVEncMPVGOPSize, CODECAPI_AVEncVideoForceKeyFrame,
    CODECAPI_AVLowLatencyMode, ICodecAPI, IMFMediaBuffer, IMFMediaType, IMFSample, IMFTransform,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_MT_AVG_BITRATE,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
    MF_MT_MPEG_SEQUENCE_HEADER, MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
    MF_VERSION, MFMediaType_Video, MFSTARTUP_LITE, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
    MFVideoFormat_H264, MFVideoFormat_NV12, MFVideoInterlace_Progressive, eAVEncH264VProfile_Base,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::System::Variant::{VARENUM, VARIANT, VT_BOOL, VT_UI4};
use windows::core::{HRESULT, Interface, s, w};

type MfStartup = unsafe extern "system" fn(u32, u32) -> HRESULT;
type MfShutdown = unsafe extern "system" fn() -> HRESULT;
type MfCreate = unsafe extern "system" fn(*mut *mut core::ffi::c_void) -> HRESULT;
type MfCreateBuffer = unsafe extern "system" fn(u32, *mut *mut core::ffi::c_void) -> HRESULT;

/// The Media Foundation functions the encoder needs.
struct Mf {
    startup: MfStartup,
    shutdown: MfShutdown,
    media_type: MfCreate,
    sample: MfCreate,
    buffer: MfCreateBuffer,
}

/// mfplat.dll's functions, looked up once. `None` where Media Foundation is not installed.
fn mf() -> Option<&'static Mf> {
    static MF: OnceLock<Option<Mf>> = OnceLock::new();
    MF.get_or_init(|| {
        // SAFETY: a system DLL by name from System32 only; the module stays loaded for the
        // process, so the looked-up pointers stay valid.
        let module =
            unsafe { LoadLibraryExW(w!("mfplat.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }.ok()?;
        // SAFETY: each name is an export of mfplat.dll with the signature of the type it is
        // turned into (mfapi.h); a missing export gives `None`.
        unsafe {
            Some(Mf {
                startup: std::mem::transmute::<unsafe extern "system" fn() -> isize, MfStartup>(
                    GetProcAddress(module, s!("MFStartup"))?,
                ),
                shutdown: std::mem::transmute::<unsafe extern "system" fn() -> isize, MfShutdown>(
                    GetProcAddress(module, s!("MFShutdown"))?,
                ),
                media_type: std::mem::transmute::<unsafe extern "system" fn() -> isize, MfCreate>(
                    GetProcAddress(module, s!("MFCreateMediaType"))?,
                ),
                sample: std::mem::transmute::<unsafe extern "system" fn() -> isize, MfCreate>(
                    GetProcAddress(module, s!("MFCreateSample"))?,
                ),
                buffer: std::mem::transmute::<unsafe extern "system" fn() -> isize, MfCreateBuffer>(
                    GetProcAddress(module, s!("MFCreateMemoryBuffer"))?,
                ),
            })
        }
    })
    .as_ref()
}

/// Call a Media Foundation create function and wrap what it made.
///
/// # Safety
/// `f` must write a new reference to a `T` on success.
unsafe fn create<T: Interface>(
    f: impl FnOnce(*mut *mut core::ffi::c_void) -> HRESULT,
) -> Result<T, String> {
    let mut raw = std::ptr::null_mut();
    f(&mut raw).ok().map_err(|e| e.to_string())?;
    if raw.is_null() {
        return Err("Media Foundation gave nothing".into());
    }
    // SAFETY: the caller's promise: `raw` is a new reference to a `T`, now owned here.
    Ok(unsafe { T::from_raw(raw) })
}

fn text(e: windows::core::Error) -> String {
    e.to_string()
}

/// `Ok` when Windows makes an H.264 encoder: tried once per run, on a thread of its own so the
/// COM apartment of the caller is not touched.
pub fn available() -> Result<(), String> {
    static OK: OnceLock<Result<(), String>> = OnceLock::new();
    OK.get_or_init(|| {
        std::thread::Builder::new()
            .name("video probe".into())
            .spawn(|| Encoder::new(320, 240, 250_000, 30, 120).map(drop))
            .map_err(|e| e.to_string())?
            .join()
            .map_err(|_| "the video probe panicked".to_string())?
    })
    .clone()
}

/// A VARIANT that holds `vt` and the 32-bit `value`.
fn variant(vt: VARENUM, value: u32) -> VARIANT {
    let mut v = VARIANT::default();
    // SAFETY: a zeroed VARIANT; only plain-data fields of its first member are written.
    unsafe {
        let inner = &mut *v.Anonymous.Anonymous;
        inner.vt = vt;
        if vt == VT_BOOL {
            inner.Anonymous.boolVal = if value != 0 {
                VARIANT_TRUE
            } else {
                Default::default()
            };
        } else {
            inner.Anonymous.ulVal = value;
        }
    }
    v
}

/// An H.264 encoder of one size. Use it on the thread that made it.
pub struct Encoder {
    transform: Option<IMFTransform>,
    codec: Option<ICodecAPI>,
    width: u32,
    height: u32,
    /// Samples given so far, for the time stamps.
    count: i64,
    /// 100 ns a frame.
    duration: i64,
    /// The SPS and PPS in Annex B, from the output type, put in front of a key frame that lacks
    /// them.
    header: Vec<u8>,
    provides_samples: bool,
    out_size: u32,
    /// `MFStartup` succeeded, so `Drop` calls `MFShutdown`.
    started: bool,
    com: bool,
    warnings: Vec<String>,
}

impl Encoder {
    /// An encoder for `width` × `height` (both even) at `bitrate` bits a second and `fps`, a key
    /// frame at least every `gop` frames. Baseline profile, low latency: every frame comes back
    /// from the [`Encoder::encode`] call that gave it.
    pub fn new(width: u32, height: u32, bitrate: u32, fps: u32, gop: u32) -> Result<Self, String> {
        if !width.is_multiple_of(2)
            || !height.is_multiple_of(2)
            || width == 0
            || height == 0
            || fps == 0
        {
            return Err(format!("{width}x{height} at {fps} fps"));
        }
        let mf = mf().ok_or("Media Foundation is not installed")?;
        // SAFETY: COM for this thread, undone in `Drop` when this call did it.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let com = hr.is_ok();
        if hr.is_err() && hr != RPC_E_CHANGED_MODE {
            return Err(format!("COM: {hr:?}"));
        }
        let mut me = Self {
            transform: None,
            codec: None,
            width,
            height,
            count: 0,
            duration: 10_000_000 / i64::from(fps),
            header: Vec::new(),
            provides_samples: false,
            out_size: 0,
            started: false,
            com,
            warnings: Vec::new(),
        };
        // SAFETY: Media Foundation started for this encoder, shut down in `Drop`.
        unsafe { (mf.startup)(MF_VERSION, MFSTARTUP_LITE) }
            .ok()
            .map_err(text)?;
        me.started = true;
        // SAFETY: the in-process H.264 encoder of Windows; COM is on for this thread.
        let transform: IMFTransform =
            unsafe { CoCreateInstance(&CLSID_MSH264EncoderMFT, None, CLSCTX_INPROC_SERVER) }
                .map_err(|e| format!("no H.264 encoder: {e}"))?;
        me.transform = Some(transform.clone());
        let size = (u64::from(width) << 32) | u64::from(height);
        let rate = (u64::from(fps) << 32) | 1;
        // SAFETY: the media types are new objects of this thread; the GUIDs and values are the
        // documented attributes of the H.264 encoder (settings, then the output type, then the
        // input type).
        unsafe {
            // Low latency and the key frame interval, before the media types as the encoder
            // wants. An encoder without them still works, so a refusal is only noted.
            match transform.cast::<ICodecAPI>() {
                Ok(codec) => {
                    if let Err(e) = codec.SetValue(&CODECAPI_AVLowLatencyMode, &variant(VT_BOOL, 1))
                    {
                        me.warnings.push(format!("low latency: {e}"));
                    }
                    if let Err(e) = codec.SetValue(&CODECAPI_AVEncMPVGOPSize, &variant(VT_UI4, gop))
                    {
                        me.warnings.push(format!("key frame interval: {e}"));
                    }
                    me.codec = Some(codec);
                }
                Err(e) => me.warnings.push(format!("no codec settings: {e}")),
            }
            let out: IMFMediaType = create(|p| (mf.media_type)(p))?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(text)?;
            out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
                .map_err(text)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, bitrate).map_err(text)?;
            out.SetUINT64(&MF_MT_FRAME_SIZE, size).map_err(text)?;
            out.SetUINT64(&MF_MT_FRAME_RATE, rate).map_err(text)?;
            out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1 << 32) | 1)
                .map_err(text)?;
            out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(text)?;
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Base.0 as u32)
                .map_err(text)?;
            transform
                .SetOutputType(0, &out, 0)
                .map_err(|e| format!("output type: {e}"))?;

            let input: IMFMediaType = create(|p| (mf.media_type)(p))?;
            input
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(text)?;
            input
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
                .map_err(text)?;
            input.SetUINT64(&MF_MT_FRAME_SIZE, size).map_err(text)?;
            input.SetUINT64(&MF_MT_FRAME_RATE, rate).map_err(text)?;
            input
                .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1 << 32) | 1)
                .map_err(text)?;
            input
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(text)?;
            transform
                .SetInputType(0, &input, 0)
                .map_err(|e| format!("input type: {e}"))?;

            me.read_output_type()?;
            transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                .map_err(text)?;
            transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                .map_err(text)?;
        }
        Ok(me)
    }

    /// Settings the encoder refused; it works without them.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// The sequence header and the output buffer needs of the current output type.
    fn read_output_type(&mut self) -> Result<(), String> {
        let transform = self.transform.as_ref().ok_or("no encoder")?;
        // SAFETY: calls on the encoder of this thread.
        unsafe {
            let info = transform.GetOutputStreamInfo(0).map_err(text)?;
            self.provides_samples = info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;
            self.out_size = info.cbSize.max(self.width * self.height * 3 / 2);
            self.header.clear();
            if let Ok(kind) = transform.GetOutputCurrentType(0)
                && let Ok(size) = kind.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER)
            {
                let mut blob = vec![0u8; size as usize];
                if kind
                    .GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut blob, None)
                    .is_ok()
                {
                    self.header = blob;
                }
            }
        }
        Ok(())
    }

    /// Encode one BGRA frame of the encoder's size. `key` asks for a key frame. It returns the
    /// finished frames in Annex B, each with whether it is a key frame.
    pub fn encode(&mut self, bgra: &[u8], key: bool) -> Result<Vec<(bool, Vec<u8>)>, String> {
        let nv12 = bgra_to_nv12(bgra, self.width as usize, self.height as usize)?;
        let mf = mf().ok_or("Media Foundation is not installed")?;
        let transform = self.transform.clone().ok_or("no encoder")?;
        if key && let Some(codec) = &self.codec {
            // SAFETY: a documented codec property on the encoder of this thread.
            unsafe {
                let _ = codec.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &variant(VT_UI4, 1));
            }
        }
        let len = u32::try_from(nv12.len()).map_err(|e| e.to_string())?;
        // SAFETY: a new sample and buffer of this thread; the buffer is locked for exactly the
        // copy of `len` bytes, which is its size.
        unsafe {
            let buffer: IMFMediaBuffer = create(|p| (mf.buffer)(len, p))?;
            let mut at = std::ptr::null_mut();
            buffer.Lock(&mut at, None, None).map_err(text)?;
            std::ptr::copy_nonoverlapping(nv12.as_ptr(), at, nv12.len());
            buffer.Unlock().map_err(text)?;
            buffer.SetCurrentLength(len).map_err(text)?;
            let sample: IMFSample = create(|p| (mf.sample)(p))?;
            sample.AddBuffer(&buffer).map_err(text)?;
            sample
                .SetSampleTime(self.count * self.duration)
                .map_err(text)?;
            sample.SetSampleDuration(self.duration).map_err(text)?;
            transform
                .ProcessInput(0, &sample, 0)
                .map_err(|e| format!("encode: {e}"))?;
        }
        self.count += 1;
        let mut done = Vec::new();
        while let Some(data) = self.output(mf, &transform)? {
            let key = is_key(&data);
            let data = if key && !nal_types(&data).contains(&7) {
                [self.header.as_slice(), &data].concat()
            } else {
                data
            };
            done.push((key, data));
        }
        Ok(done)
    }

    /// One finished frame, or `None` when the encoder wants more input.
    fn output(&mut self, mf: &Mf, transform: &IMFTransform) -> Result<Option<Vec<u8>>, String> {
        // A handful of type changes at most; more is a broken encoder.
        for _ in 0..4 {
            let given: Option<IMFSample> = if self.provides_samples {
                None
            } else {
                // SAFETY: a new sample with one buffer of the size the encoder asked for.
                unsafe {
                    let buffer: IMFMediaBuffer = create(|p| (mf.buffer)(self.out_size, p))?;
                    let sample: IMFSample = create(|p| (mf.sample)(p))?;
                    sample.AddBuffer(&buffer).map_err(text)?;
                    Some(sample)
                }
            };
            let mut slot = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(given),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            // SAFETY: one output buffer for stream 0, read below and then released.
            let result = unsafe { transform.ProcessOutput(0, &mut slot, &mut status) };
            let [slot] = slot;
            let sample = ManuallyDrop::into_inner(slot.pSample);
            drop(ManuallyDrop::into_inner(slot.pEvents));
            match result {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    // SAFETY: the encoder's own first output type, as it asks.
                    unsafe {
                        let kind = transform.GetOutputAvailableType(0, 0).map_err(text)?;
                        transform.SetOutputType(0, &kind, 0).map_err(text)?;
                    }
                    self.read_output_type()?;
                    continue;
                }
                Err(e) => return Err(format!("encoder output: {e}")),
            }
            let sample = sample.ok_or("the encoder gave no sample")?;
            // SAFETY: the sample's one contiguous buffer, locked for the copy of its length.
            return unsafe {
                let buffer = sample.ConvertToContiguousBuffer().map_err(text)?;
                let mut at = std::ptr::null_mut();
                let mut length = 0u32;
                buffer
                    .Lock(&mut at, None, Some(&mut length))
                    .map_err(text)?;
                let data = std::slice::from_raw_parts(at, length as usize).to_vec();
                buffer.Unlock().map_err(text)?;
                Ok(Some(data))
            };
        }
        Err("the encoder keeps changing its output type".into())
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        self.codec = None;
        self.transform = None;
        if self.started
            && let Some(mf) = mf()
        {
            // SAFETY: balances the `MFStartup` of `new`; the encoder is released above.
            unsafe {
                let _ = (mf.shutdown)();
            }
        }
        if self.com {
            // SAFETY: balances this encoder's successful `CoInitializeEx` on this thread.
            unsafe { CoUninitialize() };
        }
    }
}
