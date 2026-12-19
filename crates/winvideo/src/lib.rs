//! Windows FFI for the desktop helper: H.264 with Media Foundation (ADR 0034).
//!
//! [`Encoder`] takes BGRA frames of one size, converts them to NV12 and gives each encoded frame
//! in Annex B, the SPS and PPS in front of a key frame. The colour conversion and the Annex B
//! scan are plain Rust and are tested on every system; the encoder exists only on Windows.

#[cfg(windows)]
mod win;

#[cfg(windows)]
pub use win::{Encoder, available};

/// Convert BGRA (`width` × `height`, both even, 4 bytes a pixel, no padding) to NV12: the luma
/// plane, then one plane of interleaved U and V at half the size each way. BT.601 limited range,
/// what a decoder assumes for H.264 without colour information.
pub fn bgra_to_nv12(bgra: &[u8], width: usize, height: usize) -> Result<Vec<u8>, String> {
    if !width.is_multiple_of(2) || !height.is_multiple_of(2) || width == 0 || height == 0 {
        return Err(format!("{width}x{height} is not even"));
    }
    if bgra.len() != width * height * 4 {
        return Err(format!("{} bytes for {width}x{height} BGRA", bgra.len()));
    }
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
    Ok(out)
}

/// The NAL unit types in Annex B `data`, in order.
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn white_black_and_grey_convert_to_their_limited_range_values() {
        let mut px = Vec::new();
        // Row 0: white, black; row 1: white, black. One 2 × 2 block.
        for _ in 0..2 {
            px.extend([255, 255, 255, 255, 0, 0, 0, 255]);
        }
        let nv12 = bgra_to_nv12(&px, 2, 2).unwrap();
        assert_eq!(&nv12[..4], &[235, 16, 235, 16]);
        // The block averages to grey: no colour.
        assert_eq!(&nv12[4..], &[128, 128]);
    }

    #[test]
    fn pure_red_and_blue_move_the_chroma_the_right_way() {
        let red = [0u8, 0, 255, 255].repeat(4);
        let nv12 = bgra_to_nv12(&red, 2, 2).unwrap();
        assert_eq!(nv12[0], 82);
        assert!(nv12[4] < 128 && nv12[5] > 200, "{:?}", &nv12[4..]);
        let blue = [255u8, 0, 0, 255].repeat(4);
        let nv12 = bgra_to_nv12(&blue, 2, 2).unwrap();
        assert_eq!(nv12[0], 41);
        assert!(nv12[4] > 200 && nv12[5] < 128, "{:?}", &nv12[4..]);
    }

    #[test]
    fn the_planes_have_the_nv12_layout() {
        let (w, h) = (6, 4);
        let px: Vec<u8> = (0..w * h).flat_map(|i| [i as u8, 0, 0, 255]).collect();
        let nv12 = bgra_to_nv12(&px, w, h).unwrap();
        assert_eq!(nv12.len(), w * h * 3 / 2);
        assert!(bgra_to_nv12(&px, 5, 4).is_err());
        assert!(bgra_to_nv12(&px[4..], w, h).is_err());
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
    }
}
