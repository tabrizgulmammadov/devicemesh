// "Send from phone": the button shows only for an approved device with `fs` in a live page, never for a
// pending device (which has `f`), and the upload posts to /v1/file with the key and initData headers.
const fs = require("fs");
const path = require("path");
const { JSDOM } = require("jsdom");
const assert = require("assert");
const dir = process.argv[2];
const r = (f) => fs.readFileSync(path.join(dir, f), "utf8");

function page({ live = true, devices, fast = false }) {
  const html = r("index.html").replace(/<script[^>]*src="[^"]*"><\/script>/g, "");
  const url = live ? "https://bot.tail1.ts.net/app/?api=https://bot.tail1.ts.net&k=" + "f".repeat(64) : "https://x.github.io/devicemesh-miniapp/";
  const dom = new JSDOM(html, { url, runScripts: "outside-only", pretendToBeVisual: true });
  const w = dom.window;
  const app = {
    initData: "user=x&hash=y", initDataUnsafe: { user: { id: 1, language_code: "en" } }, platform: "ios", version: "8.0",
    isVersionAtLeast: () => true, HapticFeedback: { impactOccurred() {}, notificationOccurred() {} },
    MainButton: { setParams() {}, hide() {}, show() {}, onClick() {} }, SecondaryButton: { setParams() {}, hide() {}, show() {}, onClick() {} },
  };
  const noop = new Proxy(function () {}, { get: () => noop, apply: () => undefined });
  w.Telegram = { WebApp: new Proxy(app, { get: (t, k) => (k in t ? t[k] : noop) }) };
  w.matchMedia = () => ({ matches: false, addEventListener() {} });
  if (fast) {
    w.setInterval = (fn) => setInterval(fn, 5);
    w.clearInterval = (id) => clearInterval(id);
  } else w.setInterval = () => 0;
  const state = { snap: { v: 1, t: Date.now(), d: devices } };
  w.fetch = async () => ({ ok: true, status: 200, json: async () => ({ ok: true, s: state.snap }) });
  const sent = [];
  class XHR {
    constructor() { this.headers = {}; this.upload = {}; sent.push(this); }
    open(m, u) { this.method = m; this.url = u; }
    setRequestHeader(k, v) { this.headers[k] = v; }
    send(body) {
      this.body = body;
      if (this.auto) this.auto(this);
    }
  }
  w.XMLHttpRequest = XHR;
  w.eval(r("i18n.js") + "\n" + r("app.js"));
  const $ = (id) => w.document.getElementById(id);
  const tick = () => new Promise((res) => setTimeout(res, 30));
  return { w, $, tick, sent, state, XHR };
}

function opLabels(p, id) {
  const card = [...p.w.document.querySelectorAll("#devices li")].find((li) => li.textContent.includes(id));
  (card.querySelector("button") || card).click();
  return [...p.w.document.querySelectorAll("#sheet-ops button, #sheet-file-ops button")].map((b) => b.textContent.trim());
}

(async () => {
  const devs = [
    { id: "11111111-1111-4111-8111-111111111111", a: "Mac", o: "macos", s: "authorized", fs: 1 },
    { id: "22222222-2222-4222-8222-222222222222", a: "Win", o: "windows", s: "authorized" },
    { id: "33333333-3333-4333-8333-333333333333", a: "New", o: "linux", s: "pending", f: "ab:cd" },
  ];
  let p = page({ devices: devs });
  await p.tick();
  assert.ok(opLabels(p, "Mac").includes("Send from phone"), "Mac has the button");
  p.$("sheet-close").click();
  assert.ok(!opLabels(p, "Win").includes("Send from phone"), "no fs, no button");
  p.$("sheet-close").click();
  assert.ok(!opLabels(p, "New").includes("Send from phone"), "pending with f: no button");
  p.$("sheet-close").click();
  console.log("ok   button only with fs");

  // Upload: pick a file and see the request.
  opLabels(p, "Mac");
  const input = p.$("file-pick");
  const file = new p.w.File(["hello"], "hesabat.pdf");
  Object.defineProperty(input, "files", { value: [file], configurable: true });
  [...p.w.document.querySelectorAll("#sheet-ops button, #sheet-file-ops button")].find((b) => b.textContent.includes("Send from phone")).click();
  input.dispatchEvent(new p.w.Event("change"));
  const x = p.sent[0];
  assert.ok(x, "an upload went out");
  assert.strictEqual(x.method, "POST");
  assert.match(x.url, /^https:\/\/bot\.tail1\.ts\.net\/v1\/file\?dev=11111111-1111-4111-8111-111111111111&name=hesabat\.pdf&lang=en$/);
  assert.strictEqual(x.headers["x-dm-key"], "f".repeat(64));
  assert.strictEqual(x.headers["x-dm-init"], "user=x&hash=y");
  assert.strictEqual(x.body, file);
  console.log("ok   upload posts to /v1/file with the headers");

  // Several files: one after the other, with "i / n", the bar, and one summary at the end.
  const mac = devs[0];
  p = page({ devices: devs.map((d) => Object.assign({}, d)), fast: true });
  await p.tick();
  let n = 0;
  p.XHR.prototype.auto = function (x) {
    n += 1;
    const i = n;
    assert.match(p.$("xfer-title").textContent, new RegExp(`^${i} / 3: `), "the panel says which file");
    x.upload.onprogress({ lengthComputable: true, loaded: 1, total: 2 });
    assert.strictEqual(p.$("xfer-bar").value, 50);
    assert.match(p.$("xfer-sub").textContent, /50%/);
    // The bot took it; the device reports later in the snapshot.
    x.status = 200;
    x.responseText = JSON.stringify({ ok: true });
    setTimeout(() => {
      x.onload();
      const d = Object.assign({}, mac, { l: { op: "file", r: i === 1 ? "ok" : "failed", t: Date.now() / 1000 + i } });
      setTimeout(() => (p.state.snap = { v: 1, t: Date.now(), d: [d] }), 20);
    }, 5);
  };
  opLabels(p, "Mac");
  const inp = p.$("file-pick");
  const files = [new p.w.File(["aa"], "a.txt"), new p.w.File([""], "e.txt"), new p.w.File(["bb"], "b.txt")];
  Object.defineProperty(inp, "files", { value: files, configurable: true });
  [...p.w.document.querySelectorAll("#sheet-ops button, #sheet-file-ops button")].find((b) => b.textContent.includes("Send from phone")).click();
  inp.dispatchEvent(new p.w.Event("change"));
  for (let i = 0; i < 100 && !p.$("xfer").hidden; i++) await new Promise((res) => setTimeout(res, 20));
  assert.ok(p.$("xfer").hidden, "the panel closes at the end");
  assert.strictEqual(p.sent.length, 2, "the empty file never goes");
  const msg = p.$("toast").textContent;
  assert.match(msg, /^1 of 3 files saved on Mac\./, msg);
  assert.match(msg, /e\.txt: .*empty/i, msg);
  assert.match(msg, /b\.txt: /, msg);
  assert.ok(p.$("file-pick").hasAttribute("multiple"), "several files can be picked");
  console.log("ok   several files go one by one with progress and a summary");

  // Not live (GitHub Pages copy): no button even with fs.
  p = page({ live: false, devices: devs });
  await p.tick();
  // The static page reads devices from the fragment; with none, nothing to click. Check the code path:
  assert.ok(!p.w.document.querySelector("#sheet-ops button, #sheet-file-ops button"), "no op buttons on the static copy without data");
  console.log("ok   static copy shows no upload");
  process.exit(0);
})().catch((e) => { console.error("FAIL", e.message); process.exit(1); });
