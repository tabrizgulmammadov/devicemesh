//! Changed tiles of a monitor (ADR 0026, Decision 7): 64×64 BGRA tiles (smaller at the right and
//! bottom edge) that differ from the previous frame, each compressed with zstd level 1.

use crate::capture::Frame;
use devicemesh_protocol::{MAX_DESKTOP_MESSAGE, MAX_TILE_BYTES, TILE_SIZE, Tile, ToViewer};

/// zstd level: the spike found level 3 barely smaller and slower (ADR 0026, Spike results).
const LEVEL: i32 = 1;
/// Bytes of a `Frame` body before its tiles: tag, number, count.
const FRAME_HEAD: usize = 1 + 4 + 2;
/// Bytes of one tile before its data: x, y, w, h, length.
const TILE_HEAD: usize = 2 + 2 + 1 + 1 + 4;

/// Keeps the previous frame of the monitor being streamed.
pub struct Tiler {
    prev: Option<Frame>,
    number: u32,
    zstd: zstd::bulk::Compressor<'static>,
}

impl Tiler {
    pub fn new() -> Result<Self, String> {
        let zstd = zstd::bulk::Compressor::new(LEVEL).map_err(|e| format!("zstd: {e}"))?;
        Ok(Self {
            prev: None,
            number: 0,
            zstd,
        })
    }

    /// Forget the previous frame, so the next one is sent whole (after `Start` and a monitor
    /// switch).
    pub fn reset(&mut self) {
        self.prev = None;
    }

    /// The `Frame` messages for what changed since the previous frame: every tile after
    /// [`Tiler::reset`] or a new size, none when nothing changed. Tiles are split over as many
    /// messages as [`MAX_DESKTOP_MESSAGE`] needs; the parts of one frame share its number.
    pub fn frame(&mut self, frame: Frame) -> Result<Vec<ToViewer>, String> {
        let (w, h) = (frame.width as usize, frame.height as usize);
        if w > usize::from(u16::MAX) || h > usize::from(u16::MAX) {
            return Err(format!("frame {w}x{h} is too large"));
        }
        let prev = self
            .prev
            .take()
            .filter(|p| p.width == frame.width && p.height == frame.height);
        let side = usize::from(TILE_SIZE);
        let mut tiles = Vec::new();
        for ty in (0..h).step_by(side) {
            for tx in (0..w).step_by(side) {
                let tw = side.min(w - tx);
                let th = side.min(h - ty);
                let changed = match &prev {
                    None => true,
                    Some(p) => (ty..ty + th).any(|y| {
                        let i = (y * w + tx) * 4;
                        p.bgra[i..i + tw * 4] != frame.bgra[i..i + tw * 4]
                    }),
                };
                if !changed {
                    continue;
                }
                let mut raw = Vec::with_capacity(tw * th * 4);
                for y in ty..ty + th {
                    let i = (y * w + tx) * 4;
                    raw.extend_from_slice(&frame.bgra[i..i + tw * 4]);
                }
                let zstd = self.zstd.compress(&raw).map_err(|e| format!("zstd: {e}"))?;
                if zstd.len() > MAX_TILE_BYTES {
                    return Err(format!("a tile compressed to {} bytes", zstd.len()));
                }
                tiles.push(Tile {
                    x: tx as u16,
                    y: ty as u16,
                    w: tw as u16,
                    h: th as u16,
                    zstd,
                });
            }
        }
        self.prev = Some(frame);
        if tiles.is_empty() {
            return Ok(Vec::new());
        }
        self.number = self.number.wrapping_add(1);
        Ok(split(self.number, tiles))
    }
}

/// Group tiles into `Frame` messages that each encode within [`MAX_DESKTOP_MESSAGE`].
fn split(number: u32, tiles: Vec<Tile>) -> Vec<ToViewer> {
    let mut out = Vec::new();
    let mut part = Vec::new();
    let mut size = FRAME_HEAD;
    for tile in tiles {
        let len = TILE_HEAD + tile.zstd.len();
        if !part.is_empty()
            && (size + len > MAX_DESKTOP_MESSAGE || part.len() == usize::from(u16::MAX))
        {
            out.push(ToViewer::Frame {
                number,
                tiles: std::mem::take(&mut part),
            });
            size = FRAME_HEAD;
        }
        size += len;
        part.push(tile);
    }
    if !part.is_empty() {
        out.push(ToViewer::Frame {
            number,
            tiles: part,
        });
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn frame(w: u32, h: u32, fill: u8) -> Frame {
        Frame::new(w, h, vec![fill; (w * h * 4) as usize]).unwrap()
    }

    fn tiles(msgs: &[ToViewer]) -> Vec<Tile> {
        msgs.iter()
            .flat_map(|m| match m {
                ToViewer::Frame { tiles, .. } => tiles.clone(),
                other => panic!("not a frame: {other:?}"),
            })
            .collect()
    }

    fn unpack(t: &Tile) -> Vec<u8> {
        let len = usize::from(t.w) * usize::from(t.h) * 4;
        zstd::bulk::decompress(&t.zstd, len).unwrap()
    }

    #[test]
    fn the_first_frame_is_whole_and_an_unchanged_one_sends_nothing() {
        let mut tiler = Tiler::new().unwrap();
        let msgs = tiler.frame(frame(128, 128, 7)).unwrap();
        assert_eq!(msgs.len(), 1);
        let all = tiles(&msgs);
        assert_eq!(all.len(), 4);
        assert!(all.iter().all(|t| t.w == 64 && t.h == 64));
        assert_eq!(unpack(&all[0]), vec![7; 64 * 64 * 4]);
        assert!(tiler.frame(frame(128, 128, 7)).unwrap().is_empty());
    }

    #[test]
    fn one_changed_pixel_sends_one_tile_with_its_pixels() {
        let mut tiler = Tiler::new().unwrap();
        tiler.frame(frame(200, 100, 0)).unwrap();
        let mut next = frame(200, 100, 0);
        // Pixel (130, 70): tile column 2, row 1.
        let i = (70 * 200 + 130) * 4;
        next.bgra[i..i + 4].copy_from_slice(&[1, 2, 3, 255]);
        let all = tiles(&tiler.frame(next).unwrap());
        assert_eq!(all.len(), 1);
        let t = &all[0];
        assert_eq!((t.x, t.y, t.w, t.h), (128, 64, 64, 36));
        let px = unpack(t);
        let j = ((70 - 64) * 64 + (130 - 128)) * 4;
        assert_eq!(&px[j..j + 4], &[1, 2, 3, 255]);
    }

    #[test]
    fn edge_tiles_are_smaller() {
        let mut tiler = Tiler::new().unwrap();
        let all = tiles(&tiler.frame(frame(100, 70, 1)).unwrap());
        let sizes: Vec<_> = all.iter().map(|t| (t.x, t.y, t.w, t.h)).collect();
        assert_eq!(
            sizes,
            vec![
                (0, 0, 64, 64),
                (64, 0, 36, 64),
                (0, 64, 64, 6),
                (64, 64, 36, 6)
            ]
        );
        assert_eq!(unpack(&all[3]).len(), 36 * 6 * 4);
    }

    #[test]
    fn reset_and_a_new_size_send_the_whole_frame_again() {
        let mut tiler = Tiler::new().unwrap();
        tiler.frame(frame(128, 64, 3)).unwrap();
        tiler.reset();
        assert_eq!(tiles(&tiler.frame(frame(128, 64, 3)).unwrap()).len(), 2);
        assert_eq!(tiles(&tiler.frame(frame(64, 64, 3)).unwrap()).len(), 1);
    }

    #[test]
    fn a_large_frame_is_split_by_size_and_every_part_encodes() {
        // Noise does not compress: about 16 KiB a tile, 512 tiles, more than 4 MiB.
        let (w, h) = (2048u32, 1024u32);
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let bgra = (0..w * h * 4)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state as u8
            })
            .collect();
        let mut tiler = Tiler::new().unwrap();
        let msgs = tiler.frame(Frame::new(w, h, bgra).unwrap()).unwrap();
        assert!(msgs.len() >= 2, "{} parts", msgs.len());
        let mut count = 0;
        for m in &msgs {
            let body = m.encode().unwrap();
            assert!(body.len() <= MAX_DESKTOP_MESSAGE);
            match ToViewer::decode(&body).unwrap() {
                ToViewer::Frame { number, tiles } => {
                    assert_eq!(number, 1);
                    count += tiles.len();
                }
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(count, 32 * 16);
    }
}
