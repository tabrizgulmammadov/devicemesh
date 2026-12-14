//! ADR 0026, Plan step 1: measure screen capture, changed-tile detection, zstd and input.
//!
//! Run on a desktop session: `cargo run --release -p devicemesh-desktop --example spike`.
//! Prints one line per measure. Moves the mouse by 10 pixels and back.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use enigo::{Coordinate, Enigo, Mouse, Settings};
use std::time::{Duration, Instant};
use xcap::Monitor;

const TILE: usize = 64;
const FRAMES: u32 = 30;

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

fn main() {
    let monitors = Monitor::all().expect("list monitors");
    println!("monitors: {}", monitors.len());
    let m = monitors
        .into_iter()
        .find(|m| m.is_primary().unwrap_or(false))
        .or_else(|| Monitor::all().ok()?.into_iter().next())
        .expect("no monitor");
    let first = m.capture_image().expect("capture");
    let (w, h) = (first.width() as usize, first.height() as usize);
    println!("primary: {w}x{h}");

    // Capture speed.
    let started = Instant::now();
    let mut prev = first.into_raw();
    let mut changed_total = 0usize;
    let mut diff_time = Duration::ZERO;
    let mut failed = 0u32;
    for _ in 0..FRAMES {
        // xcap opens a new display connection for each capture; count the ones that fail.
        let next = loop {
            match m.capture_image() {
                Ok(img) => break img.into_raw(),
                Err(_) => failed += 1,
            }
        };
        let t = Instant::now();
        changed_total += changed_tiles(&prev, &next, w, h).len();
        diff_time += t.elapsed();
        prev = next;
    }
    let per = started.elapsed() / FRAMES;
    println!(
        "capture+diff: {per:?} a frame ({:.1} fps), diff alone {:?} a frame, {} changed tiles in {FRAMES} frames, {failed} failed captures retried",
        1.0 / per.as_secs_f64(),
        diff_time / FRAMES,
        changed_total
    );

    // Full frame as tiles through zstd level 1 and 3: what a first frame costs.
    let tiles: Vec<(usize, usize)> = (0..h)
        .step_by(TILE)
        .flat_map(|ty| (0..w).step_by(TILE).map(move |tx| (tx, ty)))
        .collect();
    for level in [1, 3] {
        let t = Instant::now();
        let mut out = 0usize;
        for &tile in &tiles {
            out += zstd::bulk::compress(&tile_bytes(&prev, w, h, tile), level)
                .expect("zstd")
                .len();
        }
        println!(
            "zstd level {level}: full frame {} KiB -> {} KiB in {:?}",
            prev.len() / 1024,
            out / 1024,
            t.elapsed()
        );
    }

    // Input: move the mouse and read the position back.
    let mut enigo = Enigo::new(&Settings::default()).expect("input");
    let (x, y) = enigo.location().expect("location");
    enigo
        .move_mouse(x + 10, y + 10, Coordinate::Abs)
        .expect("move");
    let moved = enigo.location().expect("location");
    enigo.move_mouse(x, y, Coordinate::Abs).expect("move back");
    println!("input: mouse at ({x}, {y}), moved to {moved:?}");
}
