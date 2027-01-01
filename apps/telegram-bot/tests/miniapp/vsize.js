// Checks videoFrame in screen.js: video at a new size gets a new decoder from its key frame.
const fs = require("fs"), path = require("path"), { JSDOM } = require("jsdom");
const dir = process.argv[2];
const src = fs.readFileSync(path.join(dir, "screen.js"), "utf8");
const fn = src.slice(src.indexOf("function closeDecoder"), src.indexOf("// --- Input (control mode) ---"));
const dom = new JSDOM("<!doctype html><html><body></body></html>", { runScripts: "outside-only" });
const w = dom.window;
w.made = [];
w.VideoDecoder = class { constructor(o) { this.state = "unconfigured"; this.decodeQueueSize = 0; this.chunks = 0; w.made.push(this); }
  static isConfigSupported(c) { return Promise.resolve({ supported: true, config: c }); }
  configure(c) { this.state = "configured"; this.config = c; } decode() { this.chunks++; } close() { this.state = "closed"; } };
w.EncodedVideoChunk = class { constructor(o) { Object.assign(this, o); } };
w.eval(`const scr = { noVideo: false, ended: false, tk: "t", decoder: null, videoQueue: null, videoTs: 0, skipToKey: false, videoW: 0, videoH: 0, frames: 0 };
const VIDEO_WATCH_MS = 100000, MAX_DECODE_QUEUE = 10;
const canvas = () => ({ width: 1, height: 1 });
function stream() { window.restarted = true; }
function screenStatus() {}
${fn}
window.scr = scr; window.vf = videoFrame;`);
let bad = 0;
const check = (name, got, want) => { if (got !== want) { bad++; console.log("FAIL", name, JSON.stringify(got), "want", JSON.stringify(want)); } };
const key = new Uint8Array([0, 0, 0, 1, 0x67, 0x42, 0, 0x1f, 0xaa, 0, 0, 0, 1, 0x68, 0xce, 0x38, 0x80, 0, 0, 0, 1, 0x65, 1, 2, 3]);
const delta = new Uint8Array([0, 0, 0, 1, 0x41, 9, 9]);
const tick = () => new Promise((r) => setTimeout(r, 5));
(async () => {
  const ctx = {};
  w.vf(ctx, 640, 320, true, key); await tick();
  w.vf(ctx, 640, 320, false, delta);
  check("one decoder", w.made.length, 1);
  check("both frames decoded", w.made[0].chunks, 2);
  // The page zoomed: deltas at the new size wait for its key frame, then a new decoder.
  w.vf(ctx, 1280, 640, false, delta);
  check("old decoder closed", w.made[0].state, "closed");
  check("no decoder before the key", w.made.length, 1);
  w.vf(ctx, 1280, 640, true, key); await tick();
  check("new decoder", w.made.length, 2);
  check("its size", w.made[1].config && w.made[1].config.codedWidth, 1280);
  check("key decoded", w.made[1].chunks, 1);
  check("still video", w.scr.noVideo, false);
  check("no restart", w.restarted, undefined);
  console.log(bad ? `vsize: ${bad} failed` : "vsize: all passed"); process.exit(bad ? 1 : 0);
})();
