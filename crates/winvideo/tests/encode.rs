//! Media Foundation on the Windows CI runner: a key frame with its SPS and PPS, then frames that
//! are not key frames, and a key frame again on request. Empty elsewhere. A Windows without Media
//! Foundation says so and passes, as the helper then keeps tiles.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[cfg(windows)]
#[test]
fn a_key_frame_has_its_parameter_sets_and_later_frames_are_not_keys() {
    use devicemesh_winvideo::{Encoder, available, nal_types};
    if let Err(e) = available() {
        eprintln!("no H.264 encoder on this Windows, skipped: {e}");
        return;
    }
    let (w, h) = (320u32, 240u32);
    let mut e = Encoder::new(w, h, 500_000, 30, 120).unwrap();
    let gradient: Vec<u8> = (0..w * h)
        .flat_map(|i| {
            let v = (i % 251) as u8;
            [v, v / 2, 255 - v, 255]
        })
        .collect();
    eprintln!("refused settings: {:?}", e.warnings());
    let mut first = e.encode(&gradient, true).unwrap();
    let mut waited = 0;
    while first.is_empty() && waited < 30 {
        waited += 1;
        first = e.encode(&gradient, false).unwrap();
    }
    eprintln!("frames held before the first output: {waited}");
    assert_eq!(waited, 0, "low latency: the frame comes back at once");
    let (key, data) = &first[0];
    assert!(key);
    let types = nal_types(data);
    assert!(
        types.contains(&7) && types.contains(&8),
        "SPS and PPS: {types:?}"
    );
    let sps = data.windows(4).position(|w| w == [0, 0, 1, 0x67]).unwrap();
    assert_eq!(data[sps + 4], 66, "Baseline profile");
    let mut moved = gradient.clone();
    let mut later = Vec::new();
    for i in 0..5 {
        moved[i * 4096..(i + 1) * 4096].fill(0);
        later.extend(e.encode(&moved, false).unwrap());
    }
    assert!(
        later.iter().any(|(k, _)| !k),
        "later frames are not all keys"
    );
    let again = e.encode(&gradient, true).unwrap();
    assert!(again.iter().any(|(k, _)| *k), "a key frame on request");
    assert!(
        e.encode(&gradient[..10], false).is_err(),
        "a short frame is an error"
    );
    eprintln!(
        "first {} bytes, later {:?}",
        data.len(),
        later.iter().map(|(_, d)| d.len()).collect::<Vec<_>>()
    );
}
