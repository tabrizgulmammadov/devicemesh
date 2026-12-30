//! Cisco's OpenH264 binary on Linux (ADR 0036): a key frame with its SPS and PPS in Baseline,
//! then frames that are not key frames, a key frame again on request, and a short frame refused.
//! Every frame also passes the bot's check before the page decodes it (audit O7).
//!
//! The library comes from `DEVICEMESH_TEST_OPENH264`, a copy that the CI job downloads from Cisco
//! with the install script's hash check (`devicemesh-openh264 fetch DIR`). Only this test reads
//! the variable; the helper loads only `/usr/lib/devicemesh/libopenh264.so.8`. Without the
//! variable the test says so and passes, as `cargo test --workspace` runs it everywhere.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[cfg(target_os = "linux")]
#[test]
fn a_key_frame_has_its_parameter_sets_and_later_frames_are_not_keys() {
    use devicemesh_desktop::video::linux::OpenH264;
    use devicemesh_desktop::video::{VideoMaker, nal_types};
    use devicemesh_viewer_session::{Limits, check_annex_b};
    let bot_accepts = |data: &[u8], key: bool| {
        check_annex_b(data, key, Limits::WEB.max_video_frame)
            .unwrap_or_else(|e| panic!("the bot refuses the frame: {e}"));
    };
    let Some(path) = std::env::var_os("DEVICEMESH_TEST_OPENH264") else {
        eprintln!("DEVICEMESH_TEST_OPENH264 is not set, skipped");
        return;
    };
    let (w, h) = (320u32, 240u32);
    let mut e = OpenH264::at(path).encoder(w, h, 2_000_000).unwrap();
    let gradient: Vec<u8> = (0..w * h)
        .flat_map(|i| {
            let v = (i % 251) as u8;
            [v, v / 2, 255 - v, 255]
        })
        .collect();
    let first = e.encode(&gradient, true).unwrap();
    assert_eq!(
        first.len(),
        1,
        "no frame delay: the first frame comes back at once"
    );
    let frame = &first[0];
    assert!(frame.key);
    bot_accepts(&frame.data, true);
    let types = nal_types(&frame.data);
    assert!(
        types.contains(&7) && types.contains(&8) && types.contains(&5),
        "SPS, PPS and an IDR slice: {types:?}"
    );
    assert!(
        frame.data.starts_with(&[0, 0, 0, 1]) || frame.data.starts_with(&[0, 0, 1]),
        "Annex B"
    );
    let sps = types.iter().position(|&t| t == 7).unwrap();
    let idr = types.iter().position(|&t| t == 5).unwrap();
    assert!(sps < idr, "the parameter sets come before the IDR slice");
    let at = frame
        .data
        .windows(4)
        .position(|w| w[..3] == [0, 0, 1] && w[3] & 0x1f == 7)
        .unwrap();
    assert_eq!(frame.data[at + 4], 66, "Baseline profile");
    let mut moved = gradient.clone();
    let mut later = Vec::new();
    for i in 0..5 {
        moved[i * 4096..(i + 1) * 4096].fill(0);
        let out = e.encode(&moved, false).unwrap();
        assert_eq!(out.len(), 1, "each frame comes back at once");
        bot_accepts(&out[0].data, out[0].key);
        later.extend(out);
    }
    assert!(later.iter().all(|f| !f.key), "later frames are not keys");
    assert!(
        later.iter().all(|f| !nal_types(&f.data).contains(&7)),
        "no parameter sets without a key frame"
    );
    let again = e.encode(&gradient, true).unwrap();
    assert!(again.iter().any(|f| f.key), "a key frame on request");
    for f in &again {
        bot_accepts(&f.data, f.key);
    }
    assert!(
        again.iter().any(|f| nal_types(&f.data).contains(&7)),
        "the requested key frame has its SPS"
    );
    assert!(
        e.encode(&gradient[..10], false).is_err(),
        "a short frame is an error"
    );
    eprintln!(
        "first {} bytes, later {:?}",
        frame.data.len(),
        later.iter().map(|f| f.data.len()).collect::<Vec<_>>()
    );
}
