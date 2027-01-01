// Drives screen.js in jsdom: a fake bot stream, then mouse, touch, wheel and zoom.
const fs = require("fs");
const path = require("path");
const { JSDOM } = require("jsdom");
const dir = process.argv[2];
let html = fs.readFileSync(path.join(dir, "index.html"), "utf8").replace(/<script[^>]*src="[^"]*"><\/script>/g, "");
const dom = new JSDOM(html, { url: "https://bot.example/app/", runScripts: "outside-only", pretendToBeVisual: true });
const w = dom.window;
const posts = [];
const streams = [];
let streamCtl;
let refuseVideo = false;
w.eval(`var live = true, busy = false, snap = null, API = "https://bot", PAGE_KEY = "f".repeat(64);
  var tg = { initData: "x", BackButton: { show(){}, hide(){} } };
  function $(id) { return document.getElementById(id); }
  function haptic() {} function toast(t) { window.toasts.push(t); } function nativeButtons() {} function at() { return false; }
  function closeSheet() {} async function post() { return { tk: "a".repeat(64) }; }
  window.toasts = [];`);
w.ReadableStream = ReadableStream;
w.TextDecoder = TextDecoder;
w.TextEncoder = TextEncoder;
w.fetch = async (url, opt) => {
  const body = JSON.parse(opt.body);
  const action = JSON.parse(body.action);
  if (action.op === "screenstream") {
    streams.push(action);
    if (refuseVideo && action.vc) return { ok: false, status: 400, body: null, json: async () => ({ error: "bad screen request" }) };
    const rs = new ReadableStream({ start(c) { streamCtl = c; } });
    return { ok: true, status: 200, body: rs };
  }
  posts.push(action);
  return { ok: true, status: 200 };
};
w.createImageBitmap = async () => ({ close() {} });
// A fake WebCodecs decoder: records its config and chunks, outputs a frame per chunk.
const decoders = [];
let decoderFails = false;
let decoderSilent = false;
w.EncodedVideoChunk = class { constructor(o) { Object.assign(this, o); } };
w.VideoDecoder = class {
  constructor(init) { this.init = init; this.state = "unconfigured"; this.chunks = []; this.decodeQueueSize = 0; decoders.push(this); }
  static async isConfigSupported(c) { return { supported: c.codec.startsWith("avc1."), config: c }; }
  configure(c) { this.config = c; this.state = "configured"; }
  decode(chunk) {
    if (decoderFails) { this.init.error(new Error("bad")); return; }
    this.chunks.push(chunk); if (!decoderSilent) this.init.output({ close() {} });
  }
  close() { this.state = "closed"; }
};
w.HTMLCanvasElement.prototype.getContext = () => ({ fillRect() {}, drawImage() {} });
w.Element.prototype.setPointerCapture = () => {};
// Layout: the stage is 800 × 450 at (0, 100); the canvas box is the stage, moved by its transform.
const STAGE = { left: 0, top: 100, width: 800, height: 450 };
const i18n = fs.existsSync(path.join(dir, "i18n.js")) ? fs.readFileSync(path.join(dir, "i18n.js"), "utf8") + "\n" : "";
w.eval(i18n + fs.readFileSync(path.join(dir, "screen.js"), "utf8") + "\n;window.scr = scr; window.openScreen = openScreen; window.stopScreen = stopScreen; window.pickQuality = pickQuality; window.streamWidth = streamWidth;");
const stage = w.document.querySelector(".screen-stage");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let fails = 0;
function check(name, got, want) {
  const ok = JSON.stringify(got) === JSON.stringify(want);
  if (!ok) fails++;
  console.log(`${ok ? "ok  " : "FAIL"} ${name}${ok ? "" : `\n     got  ${JSON.stringify(got)}\n     want ${JSON.stringify(want)}`}`);
}
(async () => {
  Object.defineProperty(w, "innerWidth", { value: 900, configurable: true });
  Object.defineProperty(w, "innerHeight", { value: 400, configurable: true });
  Object.defineProperty(w, "devicePixelRatio", { value: 3, configurable: true });
  const sel = w.document.getElementById("screen-quality");
  check("picker starts on balanced", sel.value, "balanced");
  check("balanced width: 2x of 900, capped at 1600", w.streamWidth(), 1600);
  await w.openScreen({ id: 7, a: "Mac", o: "macos" }, "control");
  await sleep(20);
  check("balanced stream has no q", streams[0].q, undefined);
  // Sharp: the running stream gets screenquality, then a wider picture.
  posts.length = 0;
  w.pickQuality("sharp");
  await sleep(30);
  check("sharp kept on the phone", w.localStorage.getItem("devicemesh.screen-quality"), "sharp");
  check("sharp asks the bot", posts.map((p) => [p.op, p.q, p.w]), [["screenquality", 2, undefined], ["screenwidth", undefined, 2560]]);
  check("sharp width: 3x of 900, capped at 2560", w.streamWidth(), 2560);
  // Fast: smaller picture.
  posts.length = 0;
  w.pickQuality("fast");
  await sleep(30);
  check("fast asks the bot", posts.map((p) => [p.op, p.q, p.w]), [["screenquality", 0, undefined], ["screenwidth", undefined, 1280]]);
  // A new session keeps the pick.
  w.stopScreen();
  streams.length = 0;
  await w.openScreen({ id: 7, a: "Mac", o: "macos" }, "control");
  await sleep(20);
  check("a new stream carries q 0 and 1280", [streams[0].q, streams[0].w], [0, 1280]);
  // A bad value is ignored.
  w.pickQuality("ultra");
  check("unknown quality ignored", w.localStorage.getItem("devicemesh.screen-quality"), "fast");
  console.log(fails ? `${fails} failed` : "quality: all passed");
  process.exit(fails ? 1 : 0);
})().catch((e) => { console.error(e); process.exit(1); });
