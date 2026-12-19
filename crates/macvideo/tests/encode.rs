//! VideoToolbox on the macOS CI runner: a key frame with its SPS and PPS, then a frame that is
//! not a key frame. Empty elsewhere.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[cfg(target_os = "macos")]
#[test]
fn a_key_frame_has_its_parameter_sets_and_a_later_frame_is_not_a_key() {
    use devicemesh_macvideo::Encoder;
    let (w, h) = (128u32, 64u32);
    let mut e = Encoder::new(w, h, 500_000, 30, 4.0).unwrap();
    let gradient: Vec<u8> = (0..w * h)
        .flat_map(|i| {
            let v = (i % 251) as u8;
            [v, v / 2, 255 - v, 255]
        })
        .collect();
    let first = e.encode(&gradient, true).unwrap();
    assert!(
        !first.is_empty(),
        "a frame comes back before encode returns"
    );
    let f = &first[0];
    assert!(f.key);
    assert_eq!(f.parameter_sets.len(), 2, "SPS and PPS");
    assert_eq!(f.parameter_sets[0][0] & 0x1f, 7, "SPS");
    assert_eq!(f.parameter_sets[1][0] & 0x1f, 8, "PPS");
    assert_eq!(f.parameter_sets[0][1], 66, "Baseline profile");
    assert!(f.nal_length_size >= 1 && f.nal_length_size <= 4);
    assert!(!f.avcc.is_empty());
    let mut moved = gradient.clone();
    moved[..w as usize * 4 * 8].fill(0);
    let mut later = Vec::new();
    for _ in 0..3 {
        later.extend(e.encode(&moved, false).unwrap());
    }
    assert!(later.iter().any(|f| !f.key), "{later:?}");
    assert!(later.iter().all(|f| f.key || f.parameter_sets.is_empty()));
    assert!(
        e.encode(&gradient[..10], false).is_err(),
        "a wrong size is refused"
    );
    assert!(
        Encoder::new(3, 2, 500_000, 30, 4.0).is_err(),
        "odd sizes are refused"
    );
}
