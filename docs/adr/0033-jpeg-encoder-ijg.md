# 0033. jpeg-encoder for the Mini App screen, with the IJG license

- Status: Accepted (owner, 2026-12-18: "Qəbul et")
- Date: 2026-12-18
- Amends: ADR 0031 (the JPEG encoder of the screen patches)
- Related: ADR 0012 (license exceptions), docs/DEPENDENCIES.md

## Context

Owner report, 2026-12-18: the screen in the Mini App is slow and comes in single pictures. The bot runs on an Oracle Always Free E2.1.Micro: "1/8th of an OCPU with the ability to use additional CPU resources" and "up to 50 Mbps network bandwidth via the internet" ([Always Free resources](https://docs.oracle.com/en-us/iaas/Content/FreeTier/resourceref.htm), read 2026-12-18).

After the bot scales only the changed parts (PR #220), a whole-screen change (scrolling, a new window) still needs a JPEG of the whole picture. Measured on a 4-core cloud machine, release build, a 2940 × 1912 screen in 32-pixel strips at quality 72 (2026-12-18):

| Width | `image` 0.25.10 | `jpeg-encoder` 0.7.1 | Size, both |
|-------|-----------------|----------------------|------------|
| 2560 | 131 to 228 ms | 55 to 76 ms | about 1.5 MB |
| 1290 | 37 to 54 ms | 11 to 15 ms | about 375 KB |
| 860 | 17 to 26 ms | 5 to 8 ms | about 170 KB |

`jpeg-encoder` 0.7.1 (crates.io): license `(MIT OR Apache-2.0) AND IJG`, no dependencies, `forbid(unsafe_code)` without its `simd` feature. Its forward DCT is ported from mozjpeg, which is IJG code (the crate's `LICENSE-IJG`). The IJG terms: no warranty; use for any purpose; "If you use it in a program, you must acknowledge somewhere in your documentation that you've used the IJG code."

`deny.toml` and `scripts/package/about.toml` allow no IJG today.

## Decision

1. The bot encodes the screen patches with `jpeg-encoder` 0.7.1, default features off, `std` on, no `simd`. The `image` crate leaves the bot.
2. `deny.toml` allows `IJG` for the crate `jpeg-encoder` only.
3. The acknowledgment the IJG terms ask for stands in `README.md`, under License: the bot's screen JPEG encoder "is based in part on the work of the Independent JPEG Group". The bot is not in `THIRD_PARTY_LICENSES.txt` today (it lists the agent, the desktop helper and the viewer), so `about.toml` does not change. When the bot joins that file, `IJG` goes into its `accepted` list too.

## Consequences

- A whole-screen change costs the bot about a third of the CPU time it did.
- One more license in the tree, for one crate, with a documentation line as its only duty.
