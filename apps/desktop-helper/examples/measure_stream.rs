//! Resource use of the X11 helper's stream path (docs/TESTING.md, Resource use): the real X11
//! capture and [`Tiler`] of the stream, at its frame rate, on the primary monitor of `DISPLAY`.
//! `scripts/measure-resources.sh` runs it on Xvfb and reads its CPU time from `/proc`.
//!
//! `measure_stream capture SECONDS` prints one line: frames, whole captures, tiles and encoded
//! bytes per second, and whether the server reports damage (then a frame captures only what
//! changed). Tiles and bytes leave out the first frame, which is sent whole.
//! `measure_stream draw SECONDS SIDE` changes a SIDE×SIDE square at the top left of the screen
//! with random pixels 15 times a second, for the "changing screen" case; run it as a second
//! process, so its own CPU does not count for the helper.
//!
//! Linux (X11) only.

#[cfg(all(unix, not(target_os = "macos")))]
fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let num = |i: usize, what: &str| -> Result<u64, String> {
        args.get(i).and_then(|a| a.parse().ok()).ok_or_else(|| {
            format!("usage: measure_stream capture SECONDS | draw SECONDS SIDE ({what})")
        })
    };
    let seconds = num(1, "seconds")?;
    match args.first().map(String::as_str) {
        Some("capture") => x11::capture(seconds),
        Some("draw") => x11::draw(seconds, num(2, "side")? as u16),
        _ => Err("usage: measure_stream capture SECONDS | draw SECONDS SIDE".into()),
    }
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
fn main() {
    eprintln!("measure_stream: Linux (X11) only");
}

#[cfg(all(unix, not(target_os = "macos")))]
mod x11 {
    use devicemesh_desktop::capture::{Capturer, Changes};
    use devicemesh_desktop::stream::FRAME_INTERVAL;
    use devicemesh_desktop::tiler::Tiler;
    use devicemesh_desktop::x11::X11Screen;
    use devicemesh_protocol::ToViewer;
    use std::time::{Duration, Instant};
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConnectionExt, CreateGCAux, ImageFormat};

    /// Capture and tile the primary monitor at the stream's frame rate, as `stream::run_stream`
    /// does after `Start` (`Capturer::changes`), and count what it would send.
    pub fn capture(seconds: u64) -> Result<(), String> {
        let mut screen = X11Screen::connect(None)?;
        let monitors = screen.monitors()?;
        let m = monitors
            .iter()
            .find(|m| m.primary)
            .or(monitors.first())
            .ok_or("no monitor")?
            .clone();
        let mut tiler = Tiler::new()?;
        let (mut frames, mut wholes, mut tiles, mut bytes) = (0u64, 0u64, 0u64, 0u64);
        let start = Instant::now();
        let mut next = start;
        while start.elapsed() < Duration::from_secs(seconds) {
            let msgs = match screen.changes(m.id, !tiler.has_frame())? {
                Changes::Whole(frame) => {
                    wholes += 1;
                    tiler.frame(frame)?
                }
                Changes::Parts(parts) => tiler.parts(parts)?,
            };
            for msg in msgs {
                if frames == 0 {
                    continue;
                }
                if let ToViewer::Frame { tiles: t, .. } = &msg {
                    tiles += t.len() as u64;
                }
                bytes += msg.encode().map_err(|e| e.to_string())?.len() as u64;
            }
            frames += 1;
            next += FRAME_INTERVAL;
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
        let s = start.elapsed().as_secs_f64();
        println!(
            "monitor {}x{}, damage {}: {:.1} frames/s, {:.1} whole captures/s, {:.1} tiles/s, \
             {:.0} KiB/s encoded",
            m.width,
            m.height,
            if screen.tracks_damage() { "yes" } else { "no" },
            frames as f64 / s,
            wholes as f64 / s,
            tiles as f64 / s,
            bytes as f64 / s / 1024.0
        );
        Ok(())
    }

    /// Random pixels in a SIDE×SIDE square, 15 times a second.
    pub fn draw(seconds: u64, side: u16) -> Result<(), String> {
        let (conn, n) = x11rb::connect(None).map_err(|e| e.to_string())?;
        let screen = &conn.setup().roots[n];
        let (root, depth) = (screen.root, screen.root_depth);
        let gc = conn.generate_id().map_err(|e| e.to_string())?;
        conn.create_gc(gc, root, &CreateGCAux::new())
            .map_err(|e| e.to_string())?;
        // Strips of 32 rows keep each request under the 256 KiB core limit.
        let rows = 32u16;
        let mut rng = 0x9E37_79B9_7F4A_7C15u64;
        let mut strip = vec![0u8; usize::from(side) * usize::from(rows) * 4];
        let start = Instant::now();
        let mut next = start;
        while start.elapsed() < Duration::from_secs(seconds) {
            for y in (0..side).step_by(usize::from(rows)) {
                for b in strip.chunks_mut(8) {
                    rng ^= rng << 13;
                    rng ^= rng >> 7;
                    rng ^= rng << 17;
                    b.copy_from_slice(&rng.to_le_bytes()[..b.len()]);
                }
                let h = rows.min(side - y);
                let len = usize::from(side) * usize::from(h) * 4;
                conn.put_image(
                    ImageFormat::Z_PIXMAP,
                    root,
                    gc,
                    side,
                    h,
                    0,
                    y as i16,
                    0,
                    depth,
                    &strip[..len],
                )
                .map_err(|e| e.to_string())?;
            }
            // A round trip, so the server drew the square before the next one.
            conn.get_input_focus()
                .map_err(|e| e.to_string())?
                .reply()
                .map_err(|e| e.to_string())?;
            next += FRAME_INTERVAL;
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
        Ok(())
    }
}
