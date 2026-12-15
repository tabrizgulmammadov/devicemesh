//! Frames of the granted streams through PipeWire (ADR 0028, Decision 3).
//!
//! The portal's PipeWire remote (`OpenPipeWireRemote`) is read on a thread of its own, with one
//! PipeWire stream per granted node. Each stream asks for raw video in BGRx, BGRA, RGBx or RGBA
//! (a compositor that draws with GL may offer only RGBx), at most
//! [`MAX_FPS`] frames a second, in shared memory (MemPtr or MemFd, no DMA-BUF modifier), so no
//! GPU import is needed. Every frame that arrives is copied into the tiler's input (tight BGRA,
//! alpha 255) and kept as the stream's latest frame; the stream loop takes it at its own pace.
//!
//! The loop runs on its own thread, not the main one: in `pipewire` 0.10.1 only
//! `Loop::add_signal_local` checks for the thread named "main" (its source), and no signal is
//! used here.

use crate::capture::Frame;
use crate::log;
use ::pipewire as pw;
use devicemesh_protocol::MAX_FPS;
use pw::spa;
use spa::param::ParamType;
use spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use spa::param::video::{VideoFormat, VideoInfoRaw};
use spa::pod::{Object, Pod, Property, PropertyFlags, Value};
use spa::utils::{Choice, ChoiceEnum, ChoiceFlags, Fraction, Rectangle, SpaTypes};
use std::cell::Cell;
use std::os::fd::OwnedFd;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The largest width and height a stream is asked for ([`format_pod`]): no frame is larger.
pub const MAX_SIDE: u32 = 8192;

/// The pixel layouts the helper asks for, all 4 bytes a pixel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// Blue first; the fourth byte has no meaning.
    Bgrx,
    Bgra,
    /// Red first; the fourth byte has no meaning.
    Rgbx,
    Rgba,
}

/// The video format PipeWire agreed on for one stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub layout: Layout,
    pub width: u32,
    pub height: u32,
}

/// One PipeWire buffer to a frame: `stride` bytes a row, rows top to bottom, the first pixel at
/// the start of `bytes`. Rows are copied without their padding and every alpha byte becomes 255
/// (BGRx has none, and the desktop is opaque), as the X11 capture does.
pub fn to_frame(format: Format, stride: i32, bytes: &[u8]) -> Result<Frame, String> {
    let Format {
        layout,
        width,
        height,
    } = format;
    if width == 0 || height == 0 {
        return Err(format!("empty frame {width}x{height}"));
    }
    let row = (width as usize).checked_mul(4).ok_or("frame too wide")?;
    let stride =
        usize::try_from(stride).map_err(|_| format!("stride {stride} (bottom-up rows)"))?;
    if stride < row {
        return Err(format!(
            "stride {stride} is shorter than a row of {width} pixels"
        ));
    }
    // The last row needs only its pixels, not its padding.
    let need = stride
        .checked_mul(height as usize - 1)
        .and_then(|n| n.checked_add(row))
        .ok_or("frame too large")?;
    if bytes.len() < need {
        return Err(format!(
            "{layout:?} {width}x{height} with stride {stride} needs {need} bytes, the buffer has {}",
            bytes.len()
        ));
    }
    let mut bgra = Vec::with_capacity(row * height as usize);
    for y in 0..height as usize {
        let start = y * stride;
        bgra.extend_from_slice(&bytes[start..start + row]);
    }
    let red_first = matches!(layout, Layout::Rgbx | Layout::Rgba);
    for px in bgra.as_chunks_mut::<4>().0 {
        if red_first {
            px.swap(0, 2);
        }
        px[3] = 0xFF;
    }
    Frame::new(width, height, bgra)
}

/// A problem that repeats with every frame, logged the first time and then at most once a
/// minute with the count of the ones in between (frames come many times a second).
#[derive(Default)]
pub struct Throttled {
    /// When the last line was logged.
    logged: Option<Instant>,
    /// Occurrences since then that were not logged.
    more: u64,
}

impl Throttled {
    const EVERY: Duration = Duration::from_secs(60);

    /// The line to log for one more occurrence of `what` at `now`, if any.
    pub fn note(&mut self, now: Instant, what: &str) -> Option<String> {
        if self
            .logged
            .is_some_and(|t| now.saturating_duration_since(t) < Self::EVERY)
        {
            self.more += 1;
            return None;
        }
        self.logged = Some(now);
        let line = match std::mem::take(&mut self.more) {
            0 => what.to_owned(),
            n => format!("{what} (and {n} more since the last report)"),
        };
        Some(line)
    }
}

/// What the PipeWire thread keeps for one stream.
#[derive(Default)]
struct Slot {
    /// The newest frame that the stream loop has not taken yet.
    latest: Option<Frame>,
    /// Whether any frame came.
    seen: bool,
    /// The stream broke (the portal session ended, or the person stopped sharing).
    failed: Option<String>,
}

type Shared = Arc<Mutex<Slot>>;

/// The PipeWire thread of one portal session: one stream per granted node, in the order given.
/// Dropping it stops the thread.
pub struct Frames {
    slots: Vec<Shared>,
    quit: pw::channel::Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl Frames {
    /// Connect to the portal's PipeWire remote `fd` and start reading `nodes`.
    pub async fn start(fd: OwnedFd, nodes: Vec<u32>) -> Result<Self, String> {
        let slots: Vec<Shared> = nodes.iter().map(|_| Shared::default()).collect();
        let (quit, quit_rx) = pw::channel::channel::<()>();
        let (ready, ready_rx) = tokio::sync::oneshot::channel();
        let thread_slots = slots.clone();
        let thread = std::thread::Builder::new()
            .name("pipewire".into())
            .spawn(move || run(fd, &nodes, &thread_slots, quit_rx, ready))
            .map_err(|e| format!("PipeWire thread: {e}"))?;
        let frames = Self {
            slots,
            quit,
            thread: Some(thread),
        };
        match ready_rx.await {
            Ok(Ok(())) => Ok(frames),
            Ok(Err(e)) => Err(e),
            Err(_) => Err("the PipeWire thread stopped before it was ready".into()),
        }
    }

    /// The newest frame of stream `index` since the last call, `None` when none came since.
    /// `Err` when the stream broke.
    pub fn take(&self, index: usize) -> Result<Option<Frame>, String> {
        let slot = self.slots.get(index).ok_or(format!("no stream {index}"))?;
        let mut slot = slot.lock().map_err(|_| "a PipeWire stream panicked")?;
        if let Some(e) = &slot.failed {
            return Err(e.clone());
        }
        Ok(slot.latest.take())
    }

    /// Wait until stream `index` gave a frame or broke, at most `wait`: the first frame of a
    /// session often comes a little after `Start`.
    pub async fn first(&self, index: usize, wait: Duration) {
        let Some(slot) = self.slots.get(index) else {
            return;
        };
        let deadline = tokio::time::Instant::now() + wait;
        while tokio::time::Instant::now() < deadline {
            if slot.lock().map_or(true, |s| s.seen || s.failed.is_some()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        // The loop may have stopped already; then nobody receives.
        let _ = self.quit.send(());
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            log("the PipeWire thread panicked");
        }
    }
}

type Ready = tokio::sync::oneshot::Sender<Result<(), String>>;

/// The PipeWire thread: set up, say whether it worked, run until told to quit.
fn run(
    fd: OwnedFd,
    nodes: &[u32],
    slots: &[Shared],
    quit: pw::channel::Receiver<()>,
    ready: Ready,
) {
    pw::init();
    let mainloop = match pw::main_loop::MainLoopRc::new(None) {
        Ok(l) => l,
        Err(e) => {
            let _ = ready.send(Err(format!("PipeWire main loop: {e}")));
            return;
        }
    };
    let ml = mainloop.clone();
    let _quit = quit.attach(mainloop.loop_(), move |()| ml.quit());
    // Kept alive while the loop runs; dropped after it, which disconnects the streams.
    let streams = match connect(&mainloop, fd, nodes, slots) {
        Ok(streams) => streams,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    if ready.send(Ok(())).is_err() {
        return;
    }
    mainloop.run();
    drop(streams);
}

/// A connected stream and its listener, which must live as long as the stream.
type Connected = (pw::stream::StreamRc, pw::stream::StreamListener<()>);

fn connect(
    mainloop: &pw::main_loop::MainLoopRc,
    fd: OwnedFd,
    nodes: &[u32],
    slots: &[Shared],
) -> Result<(pw::core::CoreRc, Vec<Connected>), String> {
    let context = pw::context::ContextRc::new(mainloop, None)
        .map_err(|e| format!("PipeWire context: {e}"))?;
    let core = context
        .connect_fd_rc(fd, None)
        .map_err(|e| format!("PipeWire connect to the portal's remote: {e}"))?;
    let format = format_pod()?;
    let buffers = Rc::new(buffers_pod()?);
    let mut out = Vec::new();
    for (&node, slot) in nodes.iter().zip(slots) {
        let stream = pw::stream::StreamRc::new(
            core.clone(),
            "devicemesh-desktop-wayland",
            pw::properties::properties! {
                *pw::keys::MEDIA_TYPE => "Video",
                *pw::keys::MEDIA_CATEGORY => "Capture",
                *pw::keys::MEDIA_ROLE => "Screen",
            },
        )
        .map_err(|e| format!("PipeWire stream: {e}"))?;
        let listener = listen(&stream, node, slot.clone(), buffers.clone())?;
        let pod = Pod::from_bytes(&format).ok_or("PipeWire format")?;
        stream
            .connect(
                spa::utils::Direction::Input,
                Some(node),
                pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
                &mut [pod],
            )
            .map_err(|e| format!("PipeWire stream {node}: {e}"))?;
        out.push((stream, listener));
    }
    Ok((core, out))
}

/// The callbacks of one stream: its state, its format, and each frame into `slot`.
fn listen(
    stream: &pw::stream::StreamRc,
    node: u32,
    slot: Shared,
    buffers: Rc<Vec<u8>>,
) -> Result<pw::stream::StreamListener<()>, String> {
    let format: Rc<Cell<Option<Format>>> = Rc::default();
    let mut drops = Throttled::default();
    let (on_format, on_frame) = (format.clone(), format);
    let on_state = slot.clone();
    stream
        .add_local_listener_with_user_data(())
        .state_changed(move |_, _, old, new| {
            let broke = match &new {
                pw::stream::StreamState::Error(e) => Some(format!("PipeWire stream {node}: {e}")),
                // The portal session ended under a running stream.
                pw::stream::StreamState::Unconnected
                    if matches!(
                        old,
                        pw::stream::StreamState::Paused | pw::stream::StreamState::Streaming
                    ) =>
                {
                    Some(format!("PipeWire stream {node} was disconnected"))
                }
                _ => None,
            };
            if let Some(e) = broke
                && let Ok(mut s) = on_state.lock()
            {
                s.failed.get_or_insert(e);
            }
        })
        .param_changed(move |stream, _, id, param| {
            let Some(param) = param else { return };
            if id != ParamType::Format.as_raw() {
                return;
            }
            let mut info = VideoInfoRaw::default();
            if info.parse(param).is_err() {
                return;
            }
            let layout = match info.format() {
                VideoFormat::BGRx => Layout::Bgrx,
                VideoFormat::BGRA => Layout::Bgra,
                VideoFormat::RGBx => Layout::Rgbx,
                VideoFormat::RGBA => Layout::Rgba,
                other => {
                    log(&format!(
                        "PipeWire stream {node}: unexpected format {other:?}"
                    ));
                    on_format.set(None);
                    return;
                }
            };
            let size = info.size();
            on_format.set(Some(Format {
                layout,
                width: size.width,
                height: size.height,
            }));
            if let Some(p) = Pod::from_bytes(&buffers)
                && let Err(e) = stream.update_params(&mut [p])
            {
                log(&format!("PipeWire stream {node}: buffers: {e}"));
            }
        })
        .process(move |stream, _| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let Some(format) = on_frame.get() else {
                return;
            };
            let Some(d) = buffer.datas_mut().first_mut() else {
                return;
            };
            let chunk = d.chunk();
            if chunk.flags().contains(spa::buffer::ChunkFlags::CORRUPTED) {
                return;
            }
            let (offset, size, stride) = (
                chunk.offset() as usize,
                chunk.size() as usize,
                chunk.stride(),
            );
            let Some(bytes) = d.data() else {
                return;
            };
            let end = if size == 0 {
                bytes.len()
            } else {
                offset.saturating_add(size).min(bytes.len())
            };
            let Some(bytes) = bytes.get(offset..end).filter(|b| !b.is_empty()) else {
                return;
            };
            match to_frame(format, stride, bytes) {
                Ok(frame) => {
                    if let Ok(mut s) = slot.lock() {
                        s.latest = Some(frame);
                        s.seen = true;
                    }
                }
                Err(e) => {
                    let what = format!("PipeWire stream {node}: frame dropped: {e}");
                    if let Some(line) = drops.note(Instant::now(), &what) {
                        log(&line);
                    }
                }
            }
        })
        .register()
        .map_err(|e| format!("PipeWire listener: {e}"))
}

fn pod(obj: Object) -> Result<Vec<u8>, String> {
    spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &Value::Object(obj),
    )
    .map(|(c, _)| c.into_inner())
    .map_err(|e| format!("PipeWire pod: {e:?}"))
}

/// EnumFormat: raw video in BGRx (preferred), BGRA, RGBx or RGBA, any size, at most [`MAX_FPS`] frames a
/// second. No modifier is offered, so the producer has no reason to pick DMA-BUF.
fn format_pod() -> Result<Vec<u8>, String> {
    let fps = MAX_FPS;
    pod(spa::pod::object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        spa::pod::property!(FormatProperties::MediaType, Id, MediaType::Video),
        spa::pod::property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
        Property {
            key: FormatProperties::VideoFormat.as_raw(),
            flags: PropertyFlags::empty(),
            value: Value::Choice(spa::pod::ChoiceValue::Id(Choice(
                ChoiceFlags::empty(),
                ChoiceEnum::Enum {
                    default: spa::utils::Id(VideoFormat::BGRx.as_raw()),
                    alternatives: vec![
                        spa::utils::Id(VideoFormat::BGRx.as_raw()),
                        spa::utils::Id(VideoFormat::BGRA.as_raw()),
                        spa::utils::Id(VideoFormat::RGBx.as_raw()),
                        spa::utils::Id(VideoFormat::RGBA.as_raw()),
                    ],
                },
            ))),
        },
        spa::pod::property!(
            FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            Rectangle {
                width: 1920,
                height: 1080
            },
            Rectangle {
                width: 1,
                height: 1
            },
            Rectangle {
                width: MAX_SIDE,
                height: MAX_SIDE
            }
        ),
        spa::pod::property!(
            FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            Fraction { num: fps, denom: 1 },
            Fraction { num: 0, denom: 1 },
            Fraction {
                num: 1000,
                denom: 1
            }
        ),
        spa::pod::property!(
            FormatProperties::VideoMaxFramerate,
            Choice,
            Range,
            Fraction,
            Fraction { num: fps, denom: 1 },
            Fraction { num: 1, denom: 1 },
            Fraction { num: fps, denom: 1 }
        ),
    ))
}

/// Buffers: only shared memory (MemPtr or MemFd), no DMA-BUF.
fn buffers_pod() -> Result<Vec<u8>, String> {
    let shm = (1i32 << spa::sys::SPA_DATA_MemPtr) | (1i32 << spa::sys::SPA_DATA_MemFd);
    pod(Object {
        type_: SpaTypes::ObjectParamBuffers.as_raw(),
        id: ParamType::Buffers.as_raw(),
        properties: vec![Property {
            key: spa::sys::SPA_PARAM_BUFFERS_dataType,
            flags: PropertyFlags::empty(),
            value: Value::Choice(spa::pod::ChoiceValue::Int(Choice(
                ChoiceFlags::empty(),
                ChoiceEnum::Flags {
                    default: shm,
                    flags: vec![],
                },
            ))),
        }],
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn format(layout: Layout, width: u32, height: u32) -> Format {
        Format {
            layout,
            width,
            height,
        }
    }

    #[test]
    fn bgrx_rows_lose_their_padding_and_get_an_opaque_alpha() {
        // 2x2 pixels, stride 12: 8 bytes of pixels and 4 of padding a row.
        let bytes = [
            1, 2, 3, 0, 4, 5, 6, 7, 99, 99, 99, 99, //
            8, 9, 10, 11, 12, 13, 14, 0, 99, 99, 99, 99,
        ];
        let f = to_frame(format(Layout::Bgrx, 2, 2), 12, &bytes).unwrap();
        assert_eq!((f.width, f.height), (2, 2));
        assert_eq!(
            f.bgra,
            vec![1, 2, 3, 255, 4, 5, 6, 255, 8, 9, 10, 255, 12, 13, 14, 255]
        );
    }

    #[test]
    fn bgra_keeps_its_colours_and_the_last_row_needs_no_padding() {
        // Stride 8 for one pixel a row; the buffer ends right after the last pixel.
        let bytes = [10, 20, 30, 0, 0, 0, 0, 0, 40, 50, 60, 128];
        let f = to_frame(format(Layout::Bgra, 1, 2), 8, &bytes).unwrap();
        assert_eq!(f.bgra, vec![10, 20, 30, 255, 40, 50, 60, 255]);
    }

    #[test]
    fn rgbx_and_rgba_become_bgra() {
        // xdg-desktop-portal-wlr on a GL renderer offers RGBx (CI run of #182, 2026-12-15).
        let bytes = [1, 2, 3, 0, 4, 5, 6, 7];
        let f = to_frame(format(Layout::Rgbx, 2, 1), 8, &bytes).unwrap();
        assert_eq!(f.bgra, vec![3, 2, 1, 255, 6, 5, 4, 255]);
        let f = to_frame(format(Layout::Rgba, 2, 1), 8, &bytes).unwrap();
        assert_eq!(f.bgra, vec![3, 2, 1, 255, 6, 5, 4, 255]);
    }

    #[test]
    fn a_tight_buffer_is_copied_as_it_is() {
        let bytes: Vec<u8> = (0..3 * 2 * 4).map(|i| i as u8).collect();
        let f = to_frame(format(Layout::Bgrx, 3, 2), 12, &bytes).unwrap();
        assert_eq!(f.bgra.len(), bytes.len());
        assert_eq!(&f.bgra[..3], &bytes[..3]);
        assert_eq!(f.bgra[3], 255);
    }

    #[test]
    fn dropped_frames_are_logged_once_and_then_counted_at_most_once_a_minute() {
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        let mut drops = Throttled::default();
        assert_eq!(drops.note(at(0), "short").as_deref(), Some("short"));
        // Frames come many times a second: nothing more for a minute.
        for s in 1..60 {
            assert_eq!(drops.note(at(s), "short"), None);
        }
        assert_eq!(
            drops.note(at(60), "bad stride").as_deref(),
            Some("bad stride (and 59 more since the last report)")
        );
        assert_eq!(drops.note(at(61), "short"), None);
        // After a quiet minute the next one is logged with the count.
        assert_eq!(
            drops.note(at(200), "short").as_deref(),
            Some("short (and 1 more since the last report)")
        );
        assert_eq!(drops.note(at(300), "short").as_deref(), Some("short"));
    }

    #[test]
    fn short_buffers_and_bad_strides_are_refused() {
        let f = format(Layout::Bgrx, 2, 2);
        assert!(to_frame(f, 8, &[0; 15]).is_err(), "short");
        assert!(
            to_frame(f, 4, &[0; 64]).is_err(),
            "stride shorter than a row"
        );
        assert!(to_frame(f, -8, &[0; 64]).is_err(), "bottom-up rows");
        assert!(to_frame(format(Layout::Bgra, 0, 2), 8, &[0; 16]).is_err());
        assert!(to_frame(f, 8, &[0; 16]).is_ok());
    }
}
