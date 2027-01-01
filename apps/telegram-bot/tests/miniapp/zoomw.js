// Checks wantedWidth/widen in screen.js: a zoomed picture asks for the device's own pixels.
const fs = require("fs"), path = require("path"), { JSDOM } = require("jsdom");
const dir = process.argv[2];
const src = fs.readFileSync(path.join(dir, "screen.js"), "utf8");
const consts = src.slice(src.indexOf("const MAX_STREAM_WIDTH"), src.indexOf("// After a click")) +
  src.slice(src.indexOf("const ZOOM_STREAM_MAX"), src.indexOf("// The new width goes out"));
const fn = src.slice(src.indexOf("function quality()"), src.indexOf("// A new session for the same device"));
const dom = new JSDOM("<!doctype html><html><body></body></html>", { runScripts: "outside-only" });
const w = dom.window;
Object.defineProperty(w, "innerWidth", { value: 400 });
Object.defineProperty(w, "innerHeight", { value: 800 });
Object.defineProperty(w, "devicePixelRatio", { value: 3 });
w.calls = []; w.status = 200;
w.fetch = async (url, o) => { w.calls.push(JSON.parse(JSON.parse(o.body).action)); return { status: w.status, ok: w.status === 200 }; };
w.eval(`const API = "x", PAGE_KEY = "k", tg = { initData: "" }; function haptic() {} function $() { return {}; }
const scr = { tk: "t", ended: false, zoom: 1, sw: 0, askedW: 0, widenTimer: 0, noWiden: false };
${consts}
const WIDEN_AFTER_MS = 400;
${fn}
window.scr = scr; window.ww = wantedWidth; window.widen = widen;`);
let bad = 0;
const check = (name, got, want) => { if (got !== want) { bad++; console.log("FAIL", name, JSON.stringify(got), "want", JSON.stringify(want)); } };
(async () => {
  const s = w.scr;
  check("fit", w.ww(), 1600);
  s.zoom = 2; s.sw = 1920; check("1080p zoomed: native", w.ww(), 1920);
  s.sw = 3024; check("retina zoomed: bot limit", w.ww(), 2560);
  s.sw = 0; check("screen not known yet", w.ww(), 2560);
  s.sw = 1280; check("small screen: no less than fit", w.ww(), 1600);
  s.zoom = 1.1; s.sw = 3024; check("a little zoom", w.ww(), 1760);
  // widen: ask once for the zoomed width, not for a small change, back at fit.
  s.askedW = 1600; s.zoom = 2; s.sw = 1920;
  await w.widen();
  check("asks", JSON.stringify(w.calls.pop()), JSON.stringify({ v: 2, op: "screenwidth", tk: "t", w: 1920 }));
  check("kept", s.askedW, 1920);
  await w.widen(); check("same width: nothing", w.calls.length, 0);
  s.zoom = 1; await w.widen();
  check("back at fit", w.calls.pop() && s.askedW, 1600);
  s.sw = 3024; s.zoom = 1.1; await w.widen(); check("small change: nothing", w.calls.length, 0);
  s.zoom = 3; w.status = 400; await w.widen();
  check("old bot asked once", w.calls.length, 1); check("old bot", s.noWiden, true);
  w.calls = []; await w.widen(); check("old bot: not again", w.calls.length, 0);
  console.log(bad ? `zoomw: ${bad} failed` : "zoomw: all passed"); process.exit(bad ? 1 : 0);
})();
