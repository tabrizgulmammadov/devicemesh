# 0035. H.264 on Linux with Cisco's OpenH264 binary

- Status: Accepted (owner, 2026-12-19: "linux ucun h.264 elave et", "add H.264 for Linux")
- Date: 2026-12-19
- Amends: ADR 0034 (Decision 6: "Linux stays on tiles")
- Related: ADR 0017 (Linux packages), ADR 0026 and ADR 0028 (the X11 and Wayland helpers), ADR 0010 (supply chain)

## Context

ADR 0034 gave the Mini App screen H.264 video made on the device, with the encoders of macOS (VideoToolbox) and Windows (Media Foundation). Linux stayed on tiles and JPEG patches, because no H.264 encoder ships with every distribution. The owner asked on 2026-12-19 for H.264 on Linux too, for both helpers: `devicemesh-desktop` (X11) and `devicemesh-desktop-wayland` (ADR 0028).

H.264 is covered by patents (the AVC pool, now run by Via LA). Cisco publishes OpenH264 as BSD source and, separately, as prebuilt binaries for which Cisco pays the pool's royalties. Checked on 2026-12-19:

- Cisco's binary licence (https://www.openh264.org/BINARY_LICENSE.txt, v1.0) grants the patent licence for Cisco's binary only if: (1) the binary is downloaded separately to the end user's device, not integrated or combined with third-party software before the download; (2) the end user can enable, disable and re-enable its use; (3) where the user controls it, the software shows "OpenH264 Video Codec provided by Cisco Systems, Inc."; (4) the software reproduces the licence text, this condition included, where its licensing information is shown.
- The FAQ (https://www.openh264.org/faq.html): Cisco covers the fees only for its own binary module, and products that use it "must download it at the time the product or project is installed". A build from source, or Cisco's binary copied into our package, is not covered. Where an application has no EULA, the text goes where its other licensing information is.
- Cisco's 2.6.0 release lists `libopenh264-2.6.0-linux64.8.so.bz2` (x86_64) and `libopenh264-2.6.0-linux-arm64.8.so.bz2` (aarch64) on `ciscobinary.openh264.org`, which also answers over HTTPS. Cisco publishes signed MD5 files next to them, no SHA-256.
- Rust: the `openh264` crate 0.9.10 and `openh264-sys2` 0.9.10 (BSD-2-Clause, Ralf Biedert) have a `libloading` feature that loads the library at run time and no `source` feature in that build. `DynamicAPI::from_blob_path` reads the file and loads it only when its SHA-256 is in the crate's list of Cisco binaries (2.6.0 and 2.7.0, every platform: `src/blobs/hashes-2.6.0.txt`). New in `Cargo.lock`: `openh264`, `openh264-sys2`, `wide` (Zlib OR Apache-2.0 OR MIT), and `sha2` 0.10 with `digest` 0.10 and `block-buffer` 0.10 (MIT OR Apache-2.0) beside the 0.11 line already there. `cargo deny check` passes with no new exception.

## Decision

1. **Encoder: Cisco's binary, loaded at run time.** The helper uses the `openh264` crate with `default-features = false, features = ["libloading"]`. Nothing of OpenH264 is built from source or linked, and the packages never contain the binary. The crate's FFI is the only `unsafe` code: the helper itself stays `unsafe_code = "forbid"`, so no `crates/linvideo` is needed.
2. **One fixed path.** The helper loads only `/usr/lib/devicemesh/libopenh264.so.8`, never a name looked up through `LD_LIBRARY_PATH`, the working folder or the system's library folders. Before it loads it, it checks that the file is a regular file (not a link), and that the file and every folder above it belong to root and are not writable by group or others; then the crate checks the SHA-256. If any check fails, the helper does not say `Features { video: true }`, logs once why, and the screen keeps tiles. The tests load a downloaded copy from the path in `DEVICEMESH_TEST_OPENH264`; only the test reads that variable.
3. **Download on the user's computer, as root, only on the user's yes.** `devicemesh-openh264` (in the package as `/usr/bin/devicemesh-openh264`, `scripts/install/linux/devicemesh-openh264.sh`) is the one place that downloads it:
   - `on`: shows the notice, downloads `https://ciscobinary.openh264.org/libopenh264-2.6.0-<linux64|linux-arm64>.8.so.bz2` with `curl --proto =https --tlsv1.2`, unpacks it with `bzip2`, compares the SHA-256 of the unpacked file with the pinned value, and only then renames it into place, mode 0644, `root:root`, in `/usr/lib/devicemesh` (0755, root). A wrong file leaves nothing behind and the old file as it was.
   - `off`: removes the file and the folder. `status`: says on or off. `refresh`: run by the package's postinstall, replaces the file only where one is there and differs from the pinned version, so an update that pins a newer version follows it, and a failed download keeps the old file. `fetch DIR`: the same download and check into any folder, without root, for CI.
   - Pinned: OpenH264 2.6.0. SHA-256 of the unpacked files, the values the crate checks: x86_64 `2f0cde7c6a6abcf5cae76942894ea42897fa677bce4ed6c91a24dd1b041d5f04`, aarch64 `12e7b33623667cdab0e575170c147b1b36eadb77d0d2aa7ceb5afd3e58902140`. Both values come from `openh264-sys2` 0.9.10; this session's network could not reach Cisco's server, so CI's download checks them (the `test` job on x86_64, the release workflow's package test on amd64 and arm64).
   - `devicemesh-pair` asks, while remote desktop is on: "H.264 video makes the Mini App screen faster. It downloads the OpenH264 Video Codec provided by Cisco Systems, Inc. (about 1 MB) from Cisco; without it the screen uses pictures." Default yes; `--openh264 on|off` answers without the question; without a terminal and without the flag nothing changes. A failed download does not stop the pairing.
   - Removing the package removes the downloaded file (postremove). The package does not own the file, so dpkg and rpm would leave it.
4. **The licence text** is in the package as `/usr/share/doc/devicemesh-agent/OPENH264_BINARY_LICENSE.txt`, next to `THIRD_PARTY_LICENSES.txt`, and `devicemesh-openh264 on` names it. The package README, `devicemesh-openh264 on` and `status` show the notice line.
5. **Encoder settings.** Constrained Baseline in practice (`Profile::Baseline`, OpenH264 makes no B-frames), `UsageType::ScreenContentRealTime`, bit rate mode at `bitrate()`, `FPS` frames a second, an IDR at least every `FPS × KEY_EVERY` frames and on request (`ForceIntraFrame`, sent only after the first frame, which is an IDR anyway), one thread, one slice, no frame skipping (a skipped frame would lose a change, because `VideoState` does not send a still picture again), adaptive quantisation and background detection off (OpenH264 turns them off for screen content and warns). Each input gives its output at once. OpenH264's output is already Annex B, with the SPS and PPS in front of every IDR. The VUI says BT.601 limited range.
6. **Colour.** BGRA to I420 (BT.601 limited range) in plain Rust in `video.rs` (`bgra_to_i420`), the same arithmetic as `devicemesh_winvideo::bgra_to_nv12`; a test compares the two.

## Consequences

- Linux devices get video in both helpers once the person says yes; X11 captures the whole monitor for each video frame (the stream already skips a picture that did not change).
- The download needs `curl` and `bzip2`; the packages recommend them.
- The pinned version is ours to move: a new Cisco release needs a new hash in `devicemesh-openh264.sh` and an `openh264` crate that knows it.
- The H.264 patent cover is Cisco's, under its conditions. The binary licence also says that its pool licence is for personal use or use without remuneration; that fits DeviceMesh, an owner managing their own devices.
- Not checked until a real Linux desktop runs it: frame rate, CPU and latency, and the frames in Telegram.

## Rejected

- OpenH264 built from source (the crate's default `source` feature), or Cisco's binary inside our packages: not covered by Cisco's patent licence (FAQ).
- The distribution's own OpenH264 (`libopenh264-7` and others on Debian and Ubuntu): built from source, so not covered, and the version and ABI differ by release (2.4.1 on Ubuntu 24.04 lacks the PSNR fields of 2.6, so the crate's structures do not fit it).
- x264 or FFmpeg with libx264: GPL, and the same patent question.
- VA-API hardware encoders: not on every machine, a C library, and a second path to test.
- Downloading in the package's postinstall without a question: Cisco's condition 2 wants the user in control, and a package install must not reach the network unasked.
- Loading from `LD_LIBRARY_PATH` or a path in the helper's environment: the helper runs in the user's session, so another program of that user could point it at any library.
