// Drives screen.js in jsdom: a fake bot stream, then mouse, touch, wheel and zoom.
const fs = require("fs");
const path = require("path");
const { JSDOM } = require("jsdom");
const dir = process.argv[2];
let html = fs.readFileSync(path.join(dir, "index.html"), "utf8").replace(/<script[^>]*src="[^"]*"><\/script>/g, "");
const dom = new JSDOM(html, { runScripts: "outside-only", pretendToBeVisual: true });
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
w.eval(i18n + fs.readFileSync(path.join(dir, "screen.js"), "utf8") + "\n;window.scr = scr; window.openScreen = openScreen; window.stopScreen = stopScreen;");
const stage = w.document.querySelector(".screen-stage");
const canvas = w.document.getElementById("screen-canvas");
const rect = (r) => ({ ...r, right: r.left + r.width, bottom: r.top + r.height, x: r.left, y: r.top });
stage.getBoundingClientRect = () => rect(STAGE);
canvas.getBoundingClientRect = () => {
  const m = /translate\(([-\d.]+)px, ([-\d.]+)px\) scale\(([\d.]+)\)/.exec(canvas.style.transform);
  const [tx, ty, z] = m ? [+m[1], +m[2], +m[3]] : [0, 0, 1];
  // The canvas box: its CSS size when the page sets one, else the whole stage.
  const cw = parseFloat(canvas.style.width) || STAGE.width;
  const ch = parseFloat(canvas.style.height) || STAGE.height;
  return rect({ left: STAGE.left + tx, top: STAGE.top + ty, width: cw * z, height: ch * z });
};
function frame(kind, body) {
  const b = new Uint8Array(4 + 1 + body.length);
  new DataView(b.buffer).setUint32(0, 1 + body.length);
  b[4] = kind; b.set(body, 5);
  streamCtl.enqueue(b);
}
function size(dw, dh, sw, sh, control) {
  const b = new Uint8Array(9); const v = new DataView(b.buffer);
  v.setUint16(0, dw); v.setUint16(2, dh); v.setUint16(4, sw); v.setUint16(6, sh); b[8] = control ? 1 : 0;
  frame(2, b);
}
function ev(type, o) {
  const e = new w.MouseEvent(type, { bubbles: true, cancelable: true, clientX: o.x, clientY: o.y, button: o.button || 0, ctrlKey: !!o.ctrl });
  Object.defineProperty(e, "pointerId", { value: o.id || 1 });
  Object.defineProperty(e, "pointerType", { value: o.type || "mouse" });
  canvas.dispatchEvent(e);
}
function wheel(o) {
  const e = new w.WheelEvent("wheel", { bubbles: true, cancelable: true, clientX: o.x, clientY: o.y, deltaY: o.dy, deltaX: 0, ctrlKey: !!o.ctrl });
  canvas.dispatchEvent(e);
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function flushed() { await sleep(120); const out = posts.flatMap((p) => p.e || []); posts.length = 0; return out; }
let fails = 0;
function check(name, got, want) {
  const ok = JSON.stringify(got) === JSON.stringify(want);
  if (!ok) fails++;
  console.log(`${ok ? "ok  " : "FAIL"} ${name}${ok ? "" : `\n     got  ${JSON.stringify(got)}\n     want ${JSON.stringify(want)}`}`);
}

(async () => {
  // --- Control mode, a 1600 × 900 device shown in an 800 × 450 stage: 2 device pixels per CSS pixel.
  await w.openScreen({ id: 7, a: "Mac", o: "macos" }, "control");
  await sleep(10);
  size(800, 450, 1600, 900, true);
  await sleep(20);
  check("control mode on", w.scr.control, true);
  check("keys row shows", w.document.getElementById("screen-keys").hidden, false);
  check("mouse keeps its pointer (no drawn one)", w.document.getElementById("screen-cursor").hidden, true);
  ev("pointermove", { x: 100, y: 150 });
  check("mouse move", await flushed(), [["m", 200, 100]]);
  ev("pointerdown", { x: 400, y: 325 });
  ev("pointerup", { x: 400, y: 325 });
  check("mouse click", await flushed(), [["m", 800, 450], ["b", 0, 1], ["m", 800, 450], ["b", 0, 0]]);
  ev("pointerdown", { x: 10, y: 110, button: 2 });
  ev("pointerup", { x: 10, y: 110, button: 2 });
  check("right click", await flushed(), [["m", 20, 20], ["b", 2, 1], ["m", 20, 20], ["b", 2, 0]]);
  wheel({ x: 10, y: 110, dy: 100 });
  check("wheel scrolls the device", await flushed(), [["w", 0, -2]]);

  // --- Zoom with Ctrl and the wheel at the stage centre, then a click maps through the zoom.
  wheel({ x: 400, y: 325, dy: -300 * Math.log(2), ctrl: true });
  check("ctrl+wheel zooms to 2x", Math.round(w.scr.zoom * 100), 200);
  check("ctrl+wheel sends nothing", await flushed(), []);
  ev("pointerdown", { x: 400, y: 325 });
  ev("pointerup", { x: 400, y: 325 });
  check("the centre is still the device's centre", (await flushed())[0], ["m", 800, 450]);
  ev("pointermove", { x: 200, y: 200 });
  check("zoomed: 1 CSS px = 1 device px", (await flushed())[0], ["m", 600, 325]);
  w.document.getElementById("screen-zoom-in").click();
  check("zoom button: 3x", Math.round(w.scr.zoom * 100), 300);
  check("label", w.document.getElementById("screen-zoom").textContent, "300%");
  w.document.getElementById("screen-zoom-in").click();
  check("zoom stops at 4x", w.scr.zoom, 4);
  check("zoom in off at max", w.document.getElementById("screen-zoom-in").disabled, true);
  w.document.getElementById("screen-zoom").click();
  check("fit button: 1x, no move", [w.scr.zoom, canvas.style.transform], [1, "translate(0px, 0px) scale(1)"]);

  // --- The hand: shows only when zoomed in control mode; on, the mouse moves the picture.
  const hand = w.document.getElementById("screen-hand");
  check("hand hidden at fit", hand.hidden, true);
  w.document.getElementById("screen-zoom-in").click();
  check("hand shows when zoomed", hand.hidden, false);
  hand.click();
  check("hand on", hand.getAttribute("aria-pressed"), "true");
  const px = w.scr.panX;
  ev("pointerdown", { x: 400, y: 325 });
  ev("pointermove", { x: 500, y: 325 });
  ev("pointerup", { x: 500, y: 325 });
  check("hand: drag right moves the picture right", Math.round(w.scr.panX - px), 100);
  check("hand: the device gets nothing", await flushed(), []);
  const px2 = w.scr.panX;
  canvas.dispatchEvent(new w.WheelEvent("wheel", { bubbles: true, cancelable: true, clientX: 400, clientY: 325, deltaY: 40, shiftKey: true }));
  check("hand: shift+wheel moves sideways", Math.round(w.scr.panX - px2), -40);
  hand.click();
  ev("pointerdown", { x: 400, y: 325 });
  ev("pointerup", { x: 400, y: 325 });
  check("hand off: clicks go to the device again", (await flushed()).map((e) => e[0]), ["m", "b", "m", "b"]);
  w.document.getElementById("screen-zoom").click();
  check("fit hides the hand and turns it off", [hand.hidden, w.scr.hand], [true, false]);

  // --- Touch in control mode: a tap clicks, the drawn pointer shows.
  ev("pointerdown", { x: 200, y: 200, type: "touch", id: 5 });
  ev("pointerup", { x: 200, y: 200, type: "touch", id: 5 });
  check("tap clicks", await flushed(), [["m", 400, 200], ["b", 0, 1], ["b", 0, 0]]);
  check("touch draws the pointer", w.document.getElementById("screen-cursor").hidden, false);
  // Two fingers apart: zoom, nothing to the device.
  ev("pointerdown", { x: 300, y: 300, type: "touch", id: 1 });
  ev("pointerdown", { x: 500, y: 300, type: "touch", id: 2 });
  ev("pointermove", { x: 200, y: 300, type: "touch", id: 1 });
  ev("pointermove", { x: 600, y: 300, type: "touch", id: 2 });
  ev("pointerup", { x: 200, y: 300, type: "touch", id: 1 });
  ev("pointerup", { x: 600, y: 300, type: "touch", id: 2 });
  check("pinch zooms about 2x", Math.round(w.scr.zoom * 10) / 10, 2);
  const after = await flushed();
  check("pinch sends no click or scroll", after.filter((e) => e[0] === "b" || e[0] === "w"), []);
  w.document.getElementById("screen-zoom").click();
  // Two fingers down together at fit: the device scrolls.
  ev("pointerdown", { x: 300, y: 300, type: "touch", id: 1 });
  ev("pointerdown", { x: 400, y: 300, type: "touch", id: 2 });
  ev("pointermove", { x: 300, y: 400, type: "touch", id: 1 });
  ev("pointermove", { x: 400, y: 400, type: "touch", id: 2 });
  ev("pointerup", { x: 300, y: 400, type: "touch", id: 1 });
  ev("pointerup", { x: 400, y: 400, type: "touch", id: 2 });
  check("two-finger drag at fit scrolls", (await flushed()).filter((e) => e[0] === "w"), [["w", 0, 1]]);

  // --- The device says it drops input: a toast, the picture stays (ADR 0034).
  const note = new TextEncoder().encode("The device does not take the clicks.");
  frame(1, new Uint8Array([3, ...note]));
  await sleep(20);
  console.log("toasts", JSON.stringify(w.eval("window.toasts")), w.document.getElementById("screen-status").textContent);
  check("notice shows as a toast", w.eval("window.toasts").at(-1), "The device does not take the clicks.");
  check("notice keeps the picture", w.document.getElementById("screen-status").textContent.includes("clicks"), false);

  // --- H.264 (ADR 0034): the page asks for it, decodes key then delta, falls back on an error.
  check("the stream asked for video", streams.at(-1).vc, 1);
  const sps = [0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x1f, 0xda, 0, 0, 0, 1, 0x68, 0xce, 0x3c];
  const vframe = (key, nal) => {
    const b = new Uint8Array(5 + nal.length); const v = new DataView(b.buffer);
    v.setUint16(0, 800); v.setUint16(2, 450); b[4] = key ? 1 : 0; b.set(nal, 5);
    frame(5, b);
  };
  vframe(false, [0, 0, 0, 1, 0x41]);
  await sleep(20);
  check("a delta before any key frame is skipped", decoders.length, 0);
  vframe(true, [...sps, 0, 0, 0, 1, 0x65, 0x88]);
  vframe(false, [0, 0, 0, 1, 0x41, 0x9a]);
  await sleep(20);
  check("one decoder, codec from the SPS", [decoders.length, decoders[0] && decoders[0].config.codec], [1, "avc1.42c01f"]);
  check("key then delta decoded", decoders[0].chunks.map((c) => c.type), ["key", "delta"]);
  check("avcC description from the SPS and PPS", Array.from(decoders[0].config.description),
    [1, 0x42, 0xc0, 0x1f, 0xff, 0xe1, 0, 5, 0x67, 0x42, 0xc0, 0x1f, 0xda, 1, 0, 3, 0x68, 0xce, 0x3c]);
  check("chunks are length-prefixed, without SPS and PPS", [Array.from(decoders[0].chunks[0].data), Array.from(decoders[0].chunks[1].data)],
    [[0, 0, 0, 2, 0x65, 0x88], [0, 0, 0, 2, 0x41, 0x9a]]);
  decoderFails = true;
  vframe(false, [0, 0, 0, 1, 0x41, 0x9b]);
  await sleep(30);
  decoderFails = false;
  check("a decoder error asks again without video", [streams.length >= 2, streams.at(-1).vc], [true, undefined]);
  check("the decoder is closed", decoders[0].state, "closed");

  // --- A decoder that takes frames but shows none: JPEG after the watch time.
  decoderSilent = true;
  w.scr.ended = true;
  await w.openScreen({ id: 7, a: "Mac", o: "macos" }, "view");
  await sleep(30);
  const silentFrom = streams.length;
  check("a new screen asks for video again", streams.at(-1).vc, 1);
  vframe(true, [...sps, 0, 0, 0, 1, 0x65, 0x88]);
  await sleep(4300);
  decoderSilent = false;
  check("a silent decoder gives way to JPEG", [streams.length > silentFrom, streams.at(-1).vc], [true, undefined]);

  // --- An older bot refuses the field: the page asks again for JPEG.
  refuseVideo = true;
  const before = streams.length;
  w.scr.ended = true;
  await w.openScreen({ id: 7, a: "Mac", o: "macos" }, "control");
  await sleep(30);
  check("400 with vc: asked again without it", streams.slice(before).map((a) => a.vc), [1, undefined]);
  refuseVideo = false;

  // --- Modifier keys, the lock key and the typing layout (control mode, Mac).
  w.scr.ended = true;
  await w.openScreen({ id: 7, a: "Mac", o: "macos" }, "control");
  await sleep(10);
  size(800, 450, 1600, 900, true);
  await sleep(20);
  const doc = w.document;
  check("mac: the GUI key reads Cmd", doc.getElementById("screen-mod-gui").textContent.trim(), "Cmd");
  doc.querySelector('[data-mod="224"]').click();
  check("ctrl tap holds it", doc.querySelector('[data-mod="224"]').getAttribute("aria-pressed"), "true");
  doc.querySelector('[data-hid="41"]').click();
  check("ctrl + Esc", await flushed(), [["k", 224, 1], ["k", 41, 1], ["k", 41, 0], ["k", 224, 0]]);
  check("ctrl lets go after one key", doc.querySelector('[data-mod="224"]').getAttribute("aria-pressed"), "false");
  doc.querySelector('[data-mod="227"]').click();
  const type = doc.getElementById("screen-type");
  type.value = "c";
  type.dispatchEvent(new w.Event("input"));
  check("cmd + typed c", await flushed(), [["k", 227, 1], ["k", 6, 1], ["k", 6, 0], ["k", 227, 0]]);
  doc.getElementById("screen-lock").click();
  check("mac lock: Ctrl+Cmd+Q", await flushed(), [["k", 224, 1], ["k", 227, 1], ["k", 20, 1], ["k", 20, 0], ["k", 227, 0], ["k", 224, 0]]);
  type.dispatchEvent(new w.Event("focus"));
  check("typing hides the top bar and dock", doc.getElementById("screen").classList.contains("typing"), true);
  type.dispatchEvent(new w.Event("blur"));
  check("typing ends with the keyboard", doc.getElementById("screen").classList.contains("typing"), false);
  w.scr.ended = true;
  await w.openScreen({ id: 8, a: "PC", o: "windows" }, "control");
  await sleep(10);
  size(800, 450, 1600, 900, true);
  await sleep(20);
  check("windows: the GUI key reads Win", doc.getElementById("screen-mod-gui").textContent.trim(), "Win");
  doc.getElementById("screen-lock").click();
  check("windows lock: Win+L", await flushed(), [["k", 227, 1], ["k", 15, 1], ["k", 15, 0], ["k", 227, 0]]);

  // --- View mode: no input, zoom and pan work.
  w.scr.ended = true;
  await w.openScreen({ id: 7, a: "Mac", o: "macos" }, "view");
  await sleep(10);
  size(800, 450, 1600, 900, false);
  await sleep(20);
  check("view mode", w.scr.control, false);
  ev("pointerdown", { x: 400, y: 325 });
  ev("pointerup", { x: 400, y: 325 });
  check("view: a click sends nothing", await flushed(), []);
  w.document.getElementById("screen-zoom-in").click();
  w.document.getElementById("screen-zoom-in").click();
  check("view: zoom 2.25x", w.scr.zoom, 2.25);
  const x0 = w.scr.panX;
  ev("pointerdown", { x: 400, y: 325 });
  ev("pointermove", { x: 300, y: 325 });
  ev("pointerup", { x: 300, y: 325 });
  check("view: drag pans", Math.round(w.scr.panX - x0), -100);
  wheel({ x: 400, y: 325, dy: 50 });
  check("view: wheel pans, sends nothing", await flushed(), []);
  ev("pointerdown", { x: 0, y: 0 });
  ev("pointermove", { x: 5000, y: 5000 });
  ev("pointerup", { x: 5000, y: 5000 });
  check("view: pan stops at the edge", [w.scr.panX, w.scr.panY], [0, 0]);

  // --- A phone turned sideways: a 1728 × 1117 Mac in a wide, low stage. The whole picture shows,
  // centred, and a zoomed picture moves with a finger.
  STAGE.width = 700; STAGE.height = 160;
  w.document.getElementById("screen-zoom").click();
  size(1728, 1117, 1728, 1117, false);
  await sleep(20);
  const fitW = (1728 * 160) / 1117;
  check("landscape: the whole picture fits the stage height", [canvas.style.height, Math.round(parseFloat(canvas.style.width))], ["160px", Math.round(fitW)]);
  const tm = /translate\(([-\d.]+)px, ([-\d.]+)px\) scale\(1\)/.exec(canvas.style.transform);
  check("landscape: the picture is centred", tm && [Math.round(+tm[1]), +tm[2]], [Math.round((700 - fitW) / 2), 0]);
  w.dispatchEvent(new w.Event("resize"));
  w.scr.control = true;
  ev("pointermove", { x: 350.5, y: 180 });
  check("landscape: the centre is the device's centre", (await flushed())[0], ["m", 867, 558]);
  w.scr.control = false;
  w.document.getElementById("screen-zoom-in").click();
  w.document.getElementById("screen-zoom-in").click();
  const y0 = w.scr.panY;
  ev("pointerdown", { x: 350, y: 180, type: "touch" });
  ev("pointermove", { x: 350, y: 140, type: "touch" });
  ev("pointerup", { x: 350, y: 140, type: "touch" });
  check("landscape zoomed: a finger moves the picture up", Math.round(w.scr.panY - y0), -40);
  const zx = w.scr.panX;
  check("landscape zoomed: still narrower than the stage, so centred", Math.round(zx), Math.round((700 - fitW * 2.25) / 2));
  STAGE.width = 800; STAGE.height = 450;
  w.document.getElementById("screen-zoom").click();
  // --- A Mac session that ends: the page shows the bot's text as it is. The bot adds the
  // permission hint only for an end a permission can cause, so Deny gets none.
  const ended = (text) => frame(1, new Uint8Array([2, ...new TextEncoder().encode(text)]));
  w.scr.ended = true;
  await w.openScreen({ id: 7, a: "Mac", o: "macos" }, "control");
  await sleep(10);
  ended("The person at the device pressed Deny.");
  await sleep(20);
  check("mac: Deny ends without the permission hint", w.document.getElementById("screen-status").textContent.trim(), "The person at the device pressed Deny.");
  w.scr.ended = true;
  await w.openScreen({ id: 7, a: "Mac", o: "macos" }, "control");
  await sleep(10);
  const hinted = "Remote desktop is not running for the user signed in on the device, or it could not read the screen. On a Mac, turn on devicemesh-desktop under Screen Recording and Accessibility in System Settings > Privacy & Security.";
  ended(hinted);
  await sleep(20);
  check("mac: the bot's hint shows once", w.document.getElementById("screen-status").textContent.trim(), hinted);

  // --- The bot ends a stream after 15 minutes: a long stream gets a new session by itself and
  // keeps the zoom; a short one that fails waits for Open again.
  w.eval(`window.screenPosts = []; post = async (op, dev, ver, extra) => { window.screenPosts.push([op, dev, extra && extra.mode]); return { tk: "b".repeat(64) }; };`);
  w.scr.ended = true;
  await w.openScreen({ id: 7, a: "Mac", o: "macos" }, "control");
  await sleep(10);
  size(1600, 900, 1600, 900, true);
  w.scr.zoom = 2;
  const longFrom = streams.length;
  w.eval("window.realNow = Date.now; Date.now = () => window.realNow() + 15 * 60 * 1000;");
  streamCtl.error(new TypeError("network error"));
  await sleep(30);
  w.eval("Date.now = window.realNow;");
  check("a 15-minute stream asks for a new session", w.eval("window.screenPosts").slice(-1), [["screen", "7", "control"]]);
  check("and streams again with the new ticket", [streams.length - longFrom, streams.at(-1).tk], [1, "b".repeat(64)]);
  check("the zoom stays", w.scr.zoom, 2);
  check("no Open again", w.document.getElementById("screen-retry").hidden, true);
  const shortPosts = w.eval("window.screenPosts").length;
  streamCtl.error(new TypeError("network error"));
  await sleep(30);
  check("a short stream that fails asks nothing", w.eval("window.screenPosts").length, shortPosts);
  check("and offers Open again", w.document.getElementById("screen-retry").hidden, false);

  // --- Keys row: the fade goes when the row is scrolled to its end.
  const keysRow = w.document.getElementById("screen-keys");
  Object.defineProperty(keysRow, "clientWidth", { configurable: true, value: 300 });
  Object.defineProperty(keysRow, "scrollWidth", { configurable: true, value: 500 });
  keysRow.scrollLeft = 0; keysRow.dispatchEvent(new w.Event("scroll"));
  check("keys: fade while keys are hidden to the right", keysRow.classList.contains("at-end"), false);
  keysRow.scrollLeft = 200; keysRow.dispatchEvent(new w.Event("scroll"));
  check("keys: no fade at the end", keysRow.classList.contains("at-end"), true);

  // --- A phone: the screen view goes full screen so Telegram turns it with the phone.
  w.eval(`window.fs = []; at = (v) => true;
    Object.assign(tg, { platform: "android", isFullscreen: false, isOrientationLocked: true,
      setHeaderColor(){}, setBottomBarColor(){}, disableVerticalSwipes(){}, enableVerticalSwipes(){},
      enableClosingConfirmation(){}, disableClosingConfirmation(){},
      requestFullscreen(){ window.fs.push("full"); tg.isFullscreen = true; },
      exitFullscreen(){ window.fs.push("exit"); tg.isFullscreen = false; },
      unlockOrientation(){ window.fs.push("unlock"); tg.isOrientationLocked = false; } });`);
  await w.openScreen({ id: 7, a: "Mac", o: "macos" }, "view");
  check("phone: full screen and free turning on open", w.eval("window.fs"), ["full", "unlock"]);
  w.stopScreen();
  check("phone: full screen ends with the view", w.eval("window.fs").slice(-1), ["exit"]);
  w.eval(`window.fs = []; tg.isFullscreen = true;`);
  await w.openScreen({ id: 7, a: "Mac", o: "macos" }, "view");
  w.stopScreen();
  check("phone already full screen: left as it was", [w.eval("window.fs"), w.eval("tg.isFullscreen")], [[], true]);
  w.eval(`window.fs = []; tg.isFullscreen = false; tg.platform = "tdesktop";`);
  await w.openScreen({ id: 7, a: "Mac", o: "macos" }, "view");
  w.stopScreen();
  check("desktop: no full screen", w.eval("window.fs"), []);
  w.eval("at = () => false; delete tg.platform;");

  // --- The whole page: theme, first load, list, sheet, screen view (page.js).
  await require("./page.js")(dir, check, sleep);
  console.log(fails ? `${fails} FAILED` : "all passed");
  process.exit(fails ? 1 : 0);
})();
