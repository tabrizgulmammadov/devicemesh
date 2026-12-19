# 0034. H.264 video from the device for the Mini App screen

- Status: Accepted (owner, 2026-12-19: "Başla", answering "Daha sürətli ekran üçün cihazda H.264 videoya keçim?")
- Date: 2026-12-19
- Amends: ADR 0031 (the picture path of the Mini App screen), ADR 0027 (the helper pipe)
- Related: ADR 0026 (remote desktop), ADR 0033 (the JPEG patches)

## Context

The Mini App screen (ADR 0031) takes the device's tiles to the bot, which keeps the whole picture, scales it to the page width and sends JPEG patches through Tailscale Funnel. After PR #220 and ADR 0033 the bot scales only what changed and encodes JPEG about 3.5 times faster, but every change is still a JPEG on the bot, which has 1/8 of an OCPU, and a scroll or a new window is a whole-picture JPEG (about 375 KB at 1290 px, ADR 0033). The owner asked for a faster screen that uses less CPU, memory and network on the free tier (2026-12-18), and on 2026-12-19 chose H.264 video made on the device.

Checked on 2026-12-19:

- WebCodecs `VideoDecoder`: Safari and Safari on iOS from 16.4 ([caniuse](https://caniuse.com/mdn-api_videodecoder)). Telegram's in-app browser on iOS is WebKit, so the same version; Telegram on Android uses the system WebView (Chromium). Not checked: Telegram Desktop's own web view.
- macOS: VideoToolbox has a hardware H.264 encoder in every Mac that runs macOS 12 or later. Rust bindings: `objc2-video-toolbox` 0.3.2 (MIT OR Zlib OR Apache-2.0, the same family as the `objc2` crates already in `Cargo.lock`).
- Windows: Media Foundation has the Microsoft H.264 encoder MFT in every Windows 10 and 11 desktop edition (not in N editions without the Media Feature Pack). Bindings: the `windows` crate, already in `Cargo.lock`.
- H.264 patents: the encoders are part of macOS and Windows, the decoder part of the browser. DeviceMesh ships no H.264 code.

## Decision

1. **The helper encodes, the bot forwards.** When the page asks for video and the device can, the helper scales the captured monitor to the page width and encodes H.264 (Constrained Baseline, no B-frames, real time). The agent and the bot pass the bytes on unchanged; the bot neither keeps nor scales nor encodes the picture. Tiles and JPEG patches stay for everything else: DeviceMesh Viewer, Linux devices, an older agent or helper, a page without `VideoDecoder`, and a decoder error.
2. **Protocol, in the existing framing (ADR 0026, ADR 0027).**
   - `ToAgent::Video { width }` (tag `0x16`), viewer to agent: send H.264 at most `width` pixels across. Sent again, it asks for a key frame. The bot sends it only to an agent of the version with this ADR or later, as it already does for other features, so an older agent never sees the tag.
   - `ToViewer::Video { width, height, key, data }` (tag `0x05`), agent to viewer: one encoded frame in Annex B, the parameter sets in front of each key frame. A `Screen` with the device's monitor size still comes first, so input keeps using screen pixels.
   - `FromHelper::Features { video }` (tag `0x33`), helper to agent on the control connection after `Hello`. The agent sends `Video` on a stream only to a helper that said it can; an older helper gets tiles as before. From this version the agent ignores control messages it does not know, so a later helper can add features without breaking this agent.
3. **Key frames.** One at the start, after a size or monitor change, when the viewer asks, and at least every 4 seconds. When the page reads too slowly, the bot drops frames up to the next key frame and asks for one, so the page never decodes a frame without its reference.
4. **The page.** It asks for video only where `VideoDecoder.isConfigSupported` accepts the stream's profile and level (read from the first key frame's SPS), with `optimizeForLatency`. It draws each decoded frame on the same canvas, so zoom, the hand and input stay as they are. On any decoder error it reopens the stream without video, for that session.
5. **Bit rate.** About 0.1 bit per pixel per frame at up to 30 frames a second, at most 4 Mbit/s, and nothing while the screen does not change. Oracle's free VM has up to 50 Mbps (ADR 0033).
6. **Order of work.** First the protocol, the agent, the bot and the page, tested with a fake encoder in the helper's tests. Then macOS with VideoToolbox, then Windows with Media Foundation. Linux stays on tiles: no H.264 encoder ships with every distribution.

## Consequences

- Since audit O7 (2026-12-19) the bot checks each frame before it keeps or forwards it: Annex B, defined NAL types, SPS and PPS before the IDR slice of a key frame, a slice in every frame, and smaller limits for the web viewer (`Limits::WEB`: a 6K screen, 2 MiB a frame, 8 MiB kept). A frame that fails ends the session.

- The bot's CPU no longer grows with the size of a change, and the network carries video instead of whole JPEGs.
- The device does the scaling and the encoding, in hardware where the OS has it.
- A second picture path to keep: tiles and JPEG stay for the native viewer and Linux.
- The macOS and Windows encoder code is FFI (`unsafe`), reviewed in `docs/SECURITY_AUDIT.md` like `crates/winsession` and `crates/macurl`.
- Not checked until it runs on the owner's Mac and phone: latency, frame rate and CPU on a real device, and the decoder in Telegram on each platform.

## Rejected

- WebRTC from the device to the phone: the iroh relay cannot carry it, it needs STUN and a TURN relay, and its support inside Telegram's iOS web view could not be confirmed (ADR 0031 also rejected it).
- H.264 in the bot: the bot would decode tiles and encode video on 1/8 of an OCPU, the opposite of the goal.
- OpenH264 built from source: Cisco's patent licence covers only Cisco's own binaries.

## Progress

- 2026-12-19 (PR #230): the protocol, the agent, the viewer session, the bot and the page, without an encoder. The owner reported in the task chat that nothing in control mode works on the Mac; the page's input was checked correct, so the device drops it. `ToViewer::InputBlocked` (tag `0x06`) now tells the page so: the helper sends it when its input sink is not allowed (`InputSink::allowed`), the agent passes it only to a viewer that sent `ToAgent::Video` (the bot sends `width` 0 to an agent of 0.1.15 or later), and the page shows a notice with where to turn on Accessibility. Tests: protocol round trips; the agent passes `Video` and `InputBlocked` only to a viewer that asked and the request only to a helper that encodes; the hub keeps a helper that sends an unknown control message and reads `Features`; the viewer session's video log starts a reader that fell behind at a key frame; the bot test carries the notice from a real agent's helper to the page's stream; the page harness shows it as a toast.
- 2026-12-19 (PR #233): the bot forwards the frames and the page decodes them with WebCodecs, falling back to JPEG in the same session.
- 2026-12-19: macOS. The helper scales the monitor on the Mac with a box filter to the asked width (even sides, never larger), skips a picture that did not change, and gives it to VideoToolbox (`crates/macvideo`: real time, Baseline, no reordering, about 0.1 bit a pixel, at most 4 Mbit/s); the AVCC output becomes Annex B with the SPS and PPS in front of a key frame. The helper says `Features { video: true }` only after a 64 × 64 test encoder was made. A failing encoder puts the stream back on tiles with a new `Screen`, and the bot then sends JPEG patches again. Tests: the stream switches to video and back, a monitor switch gives a key frame, a failing encoder and a helper without encoders keep tiles; the scaler, the size and bit rate rules and the AVCC conversion; `crates/macvideo/tests/encode.rs` on the macOS CI runner.
- 2026-12-19: Windows. The same stream code gives the scaled BGRA to the software H.264 encoder of Media Foundation (`crates/winvideo`): synchronous, Baseline, low latency, the key frame interval and a forced key frame through `ICodecAPI`, BGRA converted to NV12 (BT.601 limited range) in Rust. mfplat.dll is looked up at run time, so the helper still starts without it and keeps tiles. Tests: the colour conversion and the Annex B scan on every system; `crates/winvideo/tests/encode.rs` on the Windows CI runner. Hardware encoders are left out: they are asynchronous, and the software encoder is enough at the page width.
- 2026-12-19: Linux ([ADR 0036](0036-h264-on-linux-with-cisco-openh264.md), amending Decision 6). Both Linux helpers encode with Cisco's OpenH264 binary, which `devicemesh-openh264` downloads from Cisco on the user's yes (asked by `devicemesh-pair`) to `/usr/lib/devicemesh/libopenh264.so.8`; the helper loads only that root-owned file and only when its SHA-256 is one of Cisco's binaries, and keeps tiles otherwise. BGRA to I420 (BT.601 limited range) in Rust. Tests: the conversion (compared with the Windows NV12 conversion), the Annex B scan and the owner check on every Linux run; `apps/desktop-helper/tests/openh264.rs` with Cisco's binary on the Linux CI runner; the download script's hash check in CI and a real download in the release workflow's package test on amd64 and arm64.
