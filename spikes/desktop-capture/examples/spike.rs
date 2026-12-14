//! ADR 0026, Plan step 1: measure screen capture, changed-tile detection, zstd and input.
//!
//! Run on a desktop session, in `spikes/desktop-capture`:
//! `cargo run --release --locked --example spike`.
//! The manual workflow `desktop-measure` runs it on Windows and macOS.
//!
//! Prints the OS and the monitor, then one line per measure. A measure that fails prints its
//! error and the others still run; the exit code is 1 if any failed. Moves the mouse by
//! 10 pixels and back.

use enigo::{Coordinate, Enigo, Mouse, Settings};
use std::process::ExitCode;
use std::time::{Duration, Instant};
use xcap::Monitor;

const TILE: usize = 64;
const FRAMES: u32 = 30;
/// Failed captures the timed loop retries before it gives up.
const MAX_FAILED: u32 = 30;
/// A call that hangs (for example on a permission prompt) ends the run after this long.
const WATCHDOG: Duration = Duration::from_secs(300);

type Result<T> = std::result::Result<T, String>;

/// One captured RGBA frame.
struct Frame {
    rgba: Vec<u8>,
    w: usize,
    h: usize,
}

/// Indexes of the 64×64 tiles that differ between two RGBA frames of the same size.
fn changed_tiles(a: &[u8], b: &[u8], w: usize, h: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for ty in (0..h).step_by(TILE) {
        for tx in (0..w).step_by(TILE) {
            let tw = TILE.min(w - tx) * 4;
            let changed = (ty..(ty + TILE).min(h)).any(|y| {
                let i = (y * w + tx) * 4;
                a[i..i + tw] != b[i..i + tw]
            });
            if changed {
                out.push((tx, ty));
            }
        }
    }
    out
}

fn tile_bytes(frame: &[u8], w: usize, h: usize, (tx, ty): (usize, usize)) -> Vec<u8> {
    let tw = TILE.min(w - tx) * 4;
    let mut v = Vec::with_capacity(TILE * TILE * 4);
    for y in ty..(ty + TILE).min(h) {
        let i = (y * w + tx) * 4;
        v.extend_from_slice(&frame[i..i + tw]);
    }
    v
}

fn capture(m: &Monitor) -> Result<Frame> {
    let img = m.capture_image().map_err(|e| format!("capture: {e}"))?;
    let (w, h) = (img.width() as usize, img.height() as usize);
    let rgba = img.into_raw();
    if w == 0 || h == 0 || rgba.len() != w * h * 4 {
        return Err(format!(
            "capture: unexpected frame {w}x{h} with {} bytes",
            rgba.len()
        ));
    }
    Ok(Frame { rgba, w, h })
}

/// Captures one frame. xcap opens a new display connection for each capture on X11, and some
/// fail; this retries them, counts them in `failed`, and gives up after `MAX_FAILED` in all.
fn capture_retry(m: &Monitor, failed: &mut u32) -> Result<Frame> {
    loop {
        match capture(m) {
            Ok(f) => return Ok(f),
            Err(e) if *failed >= MAX_FAILED => {
                return Err(format!("{failed} captures failed, last: {e}"));
            }
            Err(_) => *failed += 1,
        }
    }
}

/// The primary monitor, or the first one, and a line that describes it.
fn find_monitor() -> Result<(Monitor, String)> {
    let monitors = Monitor::all().map_err(|e| format!("list monitors: {e}"))?;
    let count = monitors.len();
    let primary = monitors
        .iter()
        .position(|m| m.is_primary().unwrap_or(false))
        .unwrap_or(0);
    let m = monitors
        .into_iter()
        .nth(primary)
        .ok_or("no monitor found")?;
    let size = match (m.width(), m.height()) {
        (Ok(w), Ok(h)) => format!("{w}x{h}"),
        (Err(e), _) | (_, Err(e)) => format!("size unknown ({e})"),
    };
    let scale = m
        .scale_factor()
        .map_or_else(|e| format!("unknown ({e})"), |s| s.to_string());
    let name = m.name().unwrap_or_default();
    let line = format!("{count} found, using \"{name}\" {size}, scale {scale}");
    Ok((m, line))
}

/// Captures `FRAMES` frames after `last`, diffs each with the one before, and leaves the
/// newest frame in `last`. `failed` counts the captures already retried for `last`.
fn measure_capture(m: &Monitor, last: &mut Frame, mut failed: u32) -> Result<String> {
    let started = Instant::now();
    let mut changed_total = 0usize;
    let mut diff_time = Duration::ZERO;
    for _ in 0..FRAMES {
        let next = capture_retry(m, &mut failed)?;
        if (next.w, next.h) != (last.w, last.h) {
            return Err(format!(
                "frame size changed from {}x{} to {}x{}",
                last.w, last.h, next.w, next.h
            ));
        }
        let t = Instant::now();
        changed_total += changed_tiles(&last.rgba, &next.rgba, next.w, next.h).len();
        diff_time += t.elapsed();
        *last = next;
    }
    let per = started.elapsed() / FRAMES;
    Ok(format!(
        "frame {}x{}, {per:?} a frame ({:.1} fps), diff alone {:?} a frame, {changed_total} changed tiles in {FRAMES} frames, {failed} failed captures retried",
        last.w,
        last.h,
        1.0 / per.as_secs_f64(),
        diff_time / FRAMES,
    ))
}

/// A full frame as tiles through zstd: what a first frame costs.
fn measure_zstd(frame: &Frame, level: i32) -> Result<String> {
    let (w, h) = (frame.w, frame.h);
    let t = Instant::now();
    let mut out = 0usize;
    for ty in (0..h).step_by(TILE) {
        for tx in (0..w).step_by(TILE) {
            out += zstd::bulk::compress(&tile_bytes(&frame.rgba, w, h, (tx, ty)), level)
                .map_err(|e| format!("compress: {e}"))?
                .len();
        }
    }
    Ok(format!(
        "full frame {} KiB -> {} KiB in {:?}",
        frame.rgba.len() / 1024,
        out / 1024,
        t.elapsed()
    ))
}

/// Moves the mouse by 10 pixels, reads the position back, and moves it back.
fn measure_input() -> Result<String> {
    let settings = Settings {
        // Nobody can answer a macOS permission prompt on a CI runner.
        open_prompt_to_get_permissions: false,
        ..Settings::default()
    };
    let mut enigo = Enigo::new(&settings).map_err(|e| format!("start: {e}"))?;
    let (x, y) = enigo.location().map_err(|e| format!("location: {e}"))?;
    enigo
        .move_mouse(x + 10, y + 10, Coordinate::Abs)
        .map_err(|e| format!("move: {e}"))?;
    let moved = enigo.location();
    let back = enigo.move_mouse(x, y, Coordinate::Abs);
    let moved = moved.map_err(|e| format!("location after move: {e}"))?;
    back.map_err(|e| format!("move back: {e}"))?;
    Ok(format!("mouse at ({x}, {y}), moved to {moved:?} and back"))
}

/// Prints one line for a measure and says whether it worked.
fn report(name: &str, result: Result<String>) -> bool {
    match result {
        Ok(line) => {
            println!("{name}: {line}");
            true
        }
        Err(e) => {
            println!("{name}: error: {e}");
            false
        }
    }
}

/// Ends the run with a line if a call hangs, so CI still gets the lines printed so far.
fn start_watchdog() {
    std::thread::spawn(|| {
        std::thread::sleep(WATCHDOG);
        println!(
            "watchdog: error: still running after {} s, a call hung (for example on a permission prompt)",
            WATCHDOG.as_secs()
        );
        std::process::exit(2);
    });
}

fn main() -> ExitCode {
    start_watchdog();
    println!("os: {} {}", std::env::consts::OS, std::env::consts::ARCH);

    let mut ok = true;
    let mut frame = None;
    match find_monitor() {
        Ok((m, line)) => {
            println!("monitor: {line}");
            let mut failed = 0;
            match capture_retry(&m, &mut failed) {
                Ok(mut f) => {
                    ok &= report("capture+diff", measure_capture(&m, &mut f, failed));
                    frame = Some(f);
                }
                Err(e) => ok &= report("capture+diff", Err(e)),
            }
        }
        Err(e) => {
            ok &= report("monitor", Err(e));
            ok &= report("capture+diff", Err("no monitor".to_owned()));
        }
    }

    for level in [1, 3] {
        let result = match &frame {
            Some(f) => measure_zstd(f, level),
            None => Err("no frame".to_owned()),
        };
        ok &= report(&format!("zstd level {level}"), result);
    }

    ok &= report("input", measure_input());

    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
