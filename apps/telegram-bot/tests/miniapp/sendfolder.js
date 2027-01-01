// The target folder (agents from 1.10.0, `fp`): Send from phone shows folder chips, Downloads
// pressed first; a picked folder goes on the upload as `folder`, Downloads never does. To device
// asks for the receiver's folder when it has `fp`, and posts `into` only for another folder.
const fs = require("fs");
const path = require("path");
const { JSDOM } = require("jsdom");
const assert = require("assert");
const dir = process.argv[2];
const r = (f) => fs.readFileSync(path.join(dir, f), "utf8");

function page({ devices }) {
  const html = r("index.html").replace(/<script[^>]*src="[^"]*"><\/script>/g, "");
  const url = "https://bot.tail1.ts.net/app/?api=https://bot.tail1.ts.net&k=" + "f".repeat(64);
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
  w.setInterval = () => 0;
  const state = { snap: { v: 1, t: Date.now(), d: devices }, posts: [] };
  w.fetch = async (u, o) => {
    if (o && o.body) state.posts.push(JSON.parse(JSON.parse(o.body).action));
    return { ok: true, status: 200, json: async () => ({ ok: true, s: state.snap }) };
  };
  const sent = [];
  class XHR {
    constructor() { this.headers = {}; this.upload = {}; sent.push(this); }
    open(m, u) { this.method = m; this.url = u; }
    setRequestHeader(k, v) { this.headers[k] = v; }
    send(body) { this.body = body; }
  }
  w.XMLHttpRequest = XHR;
  w.eval(r("i18n.js") + "\n" + r("app.js"));
  const $ = (id) => w.document.getElementById(id);
  const tick = () => new Promise((res) => setTimeout(res, 30));
  return { w, $, tick, sent, state };
}

function open(p, name) {
  const card = [...p.w.document.querySelectorAll("#devices li")].find((li) => li.textContent.includes(name));
  (card.querySelector("button") || card).click();
}

function upload(p, fileName) {
  const input = p.$("file-pick");
  Object.defineProperty(input, "files", { value: [new p.w.File(["hi"], fileName)], configurable: true });
  [...p.w.document.querySelectorAll("#sheet-file-ops button")].find((b) => b.textContent.includes("Send from phone")).click();
  input.dispatchEvent(new p.w.Event("change"));
  return p.sent[p.sent.length - 1];
}

(async () => {
  const mac = "11111111-1111-4111-8111-111111111111";
  const win = "22222222-2222-4222-8222-222222222222";
  const old = "33333333-3333-4333-8333-333333333333";
  const listing = [{ n: "film.mp4", s: 2000, m: 1 }];
  const devs = [
    { id: mac, a: "Mac", o: "macos", s: "authorized", fs: 1, fg: 1, fb: 1, fp: 1, fl: listing },
    { id: win, a: "Win", o: "windows", s: "authorized", fs: 1, fg: 1, fb: 1, fp: 1 },
    { id: old, a: "Old", o: "linux", s: "authorized", fs: 1, fg: 1, fb: 1 },
  ];
  let p = page({ devices: devs });
  await p.tick();

  // The chips: only with fp, Downloads pressed.
  open(p, "Mac");
  assert.ok(!p.$("sheet-send-to").hidden, "fp: the folder chips show");
  const chips = () => [...p.$("sheet-send-folders").querySelectorAll("button")];
  assert.deepEqual(chips().map((b) => b.textContent.trim()), ["Downloads", "Desktop", "Documents", "Pictures"]);
  assert.deepEqual(chips().map((b) => b.getAttribute("aria-pressed")), ["true", "false", "false", "false"]);
  let x = upload(p, "a.pdf");
  assert.ok(!/folder=/.test(x.url), "Downloads is not named: " + x.url);
  console.log("ok   chips with fp, Downloads first and not on the upload");

  p = page({ devices: devs });
  await p.tick();
  open(p, "Mac");
  chips().find((b) => b.textContent.includes("Documents")).click();
  assert.deepEqual(chips().map((b) => b.getAttribute("aria-pressed")), ["false", "false", "true", "false"]);
  x = upload(p, "b.pdf");
  assert.match(x.url, /[?&]folder=documents(&|$)/, x.url);
  console.log("ok   a picked folder goes on the upload");

  // Another device's card starts at Downloads again; a device without fp has no chips.
  p = page({ devices: devs });
  await p.tick();
  open(p, "Mac");
  chips().find((b) => b.textContent.includes("Desktop")).click();
  p.$("sheet-close").click();
  open(p, "Win");
  assert.deepEqual(chips().map((b) => b.getAttribute("aria-pressed")), ["true", "false", "false", "false"]);
  p.$("sheet-close").click();
  open(p, "Old");
  assert.ok(p.$("sheet-send-to").hidden, "no fp: no chips");
  x = upload(p, "c.pdf");
  assert.ok(!/folder=/.test(x.url), x.url);
  p.$("sheet-close").click();
  console.log("ok   chips per card, none for an older agent");

  // To device: Win (fp) asks for the folder; Old goes to Downloads at once.
  p = page({ devices: devs });
  await p.tick();
  open(p, "Mac");
  let row = p.$("sheet-files-list").querySelector("li.file-row");
  [...row.querySelectorAll("button")].find((b) => b.textContent.includes("To device")).click();
  [...row.querySelectorAll("button")].find((b) => b.textContent.trim() === "Win").click();
  const labels = [...row.querySelectorAll("button")].map((b) => b.textContent.trim());
  assert.deepEqual(labels, ["Downloads", "Desktop", "Documents", "Pictures", "Cancel"]);
  assert.ok(row.textContent.includes("Which folder on Win gets film.mp4?"), row.textContent);
  [...row.querySelectorAll("button")].find((b) => b.textContent.trim() === "Pictures").click();
  await p.tick();
  let ps = p.state.posts.find((a) => a.op === "peersend");
  assert.deepEqual(ps, { v: 2, op: "peersend", dev: mac, n: 0, to: win, into: "pictures" });
  console.log("ok   To device asks the folder of a receiver with fp and posts into");

  p = page({ devices: devs });
  await p.tick();
  open(p, "Mac");
  row = p.$("sheet-files-list").querySelector("li.file-row");
  [...row.querySelectorAll("button")].find((b) => b.textContent.includes("To device")).click();
  [...row.querySelectorAll("button")].find((b) => b.textContent.trim() === "Win").click();
  [...row.querySelectorAll("button")].find((b) => b.textContent.trim() === "Downloads").click();
  await p.tick();
  ps = p.state.posts.find((a) => a.op === "peersend");
  assert.deepEqual(ps, { v: 2, op: "peersend", dev: mac, n: 0, to: win }, "Downloads is not named");

  p = page({ devices: devs });
  await p.tick();
  open(p, "Mac");
  row = p.$("sheet-files-list").querySelector("li.file-row");
  [...row.querySelectorAll("button")].find((b) => b.textContent.includes("To device")).click();
  [...row.querySelectorAll("button")].find((b) => b.textContent.trim() === "Old").click();
  await p.tick();
  ps = p.state.posts.find((a) => a.op === "peersend");
  assert.deepEqual(ps, { v: 2, op: "peersend", dev: mac, n: 0, to: old }, "older receiver: Downloads at once");
  console.log("ok   Downloads and an older receiver post the older form");
  process.exit(0);
})().catch((e) => { console.error("FAIL", e.message); process.exit(1); });
