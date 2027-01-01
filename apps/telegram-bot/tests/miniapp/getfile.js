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
  state.posts = []; w.fetch = async (u, o) => { if (o && o.body) state.posts.push(JSON.parse(o.body)); return { ok: true, status: 200, json: async () => ({ ok: true, s: state.snap }) }; };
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
    { id: "11111111-1111-4111-8111-111111111111", a: "Mac", o: "macos", s: "authorized", fs: 1, fg: 1 },
    { id: "22222222-2222-4222-8222-222222222222", a: "Win", o: "windows", s: "authorized", fs: 1 },
  ];
  const p = page({ devices: devs });
  await p.tick();
  assert.ok(opLabels(p, "Mac").includes("Files on device"), "Mac has Get a file");
  p.$("sheet-close").click();
  assert.ok(!opLabels(p, "Win").includes("Files on device"), "no fg, no button");
  p.$("sheet-close").click();
  console.log("ok   Get a file only with fg");
  opLabels(p, "Mac");
  [...p.w.document.querySelectorAll("#sheet-ops button, #sheet-file-ops button")].find((b) => b.textContent.includes("Files on device")).click();
  await p.tick();
  const a = p.state.posts.map((x) => JSON.parse(x.action)).find((x) => x.op === "filelist");
  assert.ok(a, "filelist posted: " + JSON.stringify(p.state.posts));
  assert.equal(a.dev, devs[0].id);
  assert.ok(p.w.document.body.textContent.includes("Downloads list comes here and in the chat"), "toast");
  console.log("ok   filelist goes to the bot, toast says the chat");

  // The listing in the card: Download, To chat (<= 50 MB), To device (both fb).
  const MB = 1024 * 1024;
  const listed = [
    Object.assign({}, devs[0], { fb: 1, fl: [{ n: "a.txt", s: 10, m: 1 }, { n: "film.mp4", s: 300 * MB, m: 1 }] }),
    Object.assign({}, devs[1], { fb: 1, fg: 1 }),
    { id: "33333333-3333-4333-8333-333333333333", a: "Old", o: "linux", s: "authorized", fg: 1 },
  ];
  const q = page({ devices: listed });
  await q.tick();
  opLabels(q, "Mac");
  const rows = [...q.$("sheet-files-list").querySelectorAll("li.file-row")];
  assert.equal(rows.length, 2);
  assert.ok(!q.$("sheet-files").hidden, "files shown");
  const labels = (li) => [...li.querySelectorAll(".file-acts button")].map((b) => b.textContent.trim());
  assert.deepEqual(labels(rows[0]), ["To phone", "To chat", "To device"]);
  assert.deepEqual(labels(rows[1]), ["To phone", "To device"], "no To chat over 50 MB");
  assert.ok(rows[1].textContent.includes("300 MB"));
  console.log("ok   file rows carry the right buttons");

  // Download: the action carries n; the bot's address goes to downloadFile.
  const calls = [];
  q.w.Telegram.WebApp.downloadFile = (params, cb) => { calls.push(params); cb(true); };
  q.w.fetch = async (u, o) => {
    q.state.posts.push(JSON.parse(o.body));
    return { ok: true, status: 200, json: async () => ({ ok: true, s: q.state.snap, dl: { url: "https://bot.tail1.ts.net/v1/dl/" + "a".repeat(64), name: "film.mp4" } }) };
  };
  [...rows[1].querySelectorAll("button")].find((b) => b.textContent.includes("To phone")).click();
  await q.tick();
  const dl = q.state.posts.map((x) => JSON.parse(x.action)).find((x) => x.op === "download");
  assert.deepEqual(dl, { v: 2, op: "download", dev: listed[0].id, n: 1 });
  assert.equal(calls.length, 1);
  assert.equal(calls[0].file_name, "film.mp4");
  assert.ok(calls[0].url.endsWith("/v1/dl/" + "a".repeat(64)));
  console.log("ok   Download asks the bot and hands the address to Telegram");

  // An address from elsewhere is not opened.
  calls.length = 0;
  q.w.fetch = async (u, o) => ({ ok: true, status: 200, json: async () => ({ ok: true, s: q.state.snap, dl: { url: "https://evil.example/x", name: "x" } }) });
  [...rows[0].querySelectorAll("button")].find((b) => b.textContent.includes("To phone")).click();
  await q.tick();
  assert.equal(calls.length, 0, "foreign address refused");
  console.log("ok   a download address of another host is refused");

  // To device: a picker with the devices that take big files, then peersend.
  q.w.fetch = async (u, o) => {
    q.state.posts.push(JSON.parse(o.body));
    return { ok: true, status: 200, json: async () => ({ ok: true, s: q.state.snap, text: "film.mp4: Mac sends it straight to Win." }) };
  };
  opLabels(q, "Mac");
  const row = [...q.$("sheet-files-list").querySelectorAll("li.file-row")][1];
  [...row.querySelectorAll("button")].find((b) => b.textContent.includes("To device")).click();
  const pick = [...row.querySelectorAll("button")].map((b) => b.textContent.trim());
  assert.deepEqual(pick, ["Win", "Cancel"], "only devices with fb, not itself");
  [...row.querySelectorAll("button")].find((b) => b.textContent.includes("Win")).click();
  await q.tick();
  const ps = q.state.posts.map((x) => JSON.parse(x.action)).find((x) => x.op === "peersend");
  assert.deepEqual(ps, { v: 2, op: "peersend", dev: listed[0].id, n: 1, to: listed[1].id });
  assert.ok(q.w.document.body.textContent.includes("sends it straight to Win"), "toast");
  console.log("ok   To device picks a receiver and posts peersend");

  // To chat posts fileget with n.
  opLabels(q, "Mac");
  const r0 = q.$("sheet-files-list").querySelector("li.file-row");
  [...r0.querySelectorAll("button")].find((b) => b.textContent.includes("To chat")).click();
  await q.tick();
  const fg = q.state.posts.map((x) => JSON.parse(x.action)).find((x) => x.op === "fileget");
  assert.deepEqual(fg, { v: 2, op: "fileget", dev: listed[0].id, n: 0 });
  console.log("ok   To chat posts fileget");

  // Without fb: no To device, and no Download for a big file.
  const r = page({ devices: [Object.assign({}, listed[0], { fb: undefined }), listed[1]] });
  await r.tick();
  opLabels(r, "Mac");
  const rr = [...r.$("sheet-files-list").querySelectorAll("li.file-row")];
  assert.deepEqual(labels(rr[0]), ["To phone", "To chat"]);
  assert.deepEqual(labels(rr[1]), [], "big file needs 1.4.0");
  assert.ok(rr[1].textContent.includes("1.4.0"), "the row says why");
  console.log("ok   an older agent gets only what it can do");

  // "How files move": closed at first, its rows follow what the device can do; an open help stays
  // open while the card is open, and the next card opens with it closed.
  const shownFlows = (pg) => [...pg.$("sheet-fhelp").querySelectorAll("[data-flow]")].filter((li) => !li.hidden).map((li) => li.dataset.flow);
  const h = page({ devices: listed });
  await h.tick();
  opLabels(h, "Mac");
  assert.equal(h.$("sheet-fhelp").hidden, false);
  assert.equal(h.$("sheet-fhelp").open, false, "closed by default");
  assert.deepEqual(shownFlows(h), ["send", "list", "down", "chat", "peer"]);
  assert.ok(h.$("sheet-fhelp").textContent.includes("does not pass through it"));
  const btn = [...h.$("sheet-files-list").querySelector("li.file-row").querySelectorAll("button")];
  assert.ok(btn.every((b) => b.title.length > 10), "every file button has a tip");
  h.$("sheet-fhelp").open = true;
  h.$("tab-checks").click();
  h.$("tab-files").click();
  assert.equal(h.$("sheet-fhelp").open, true, "a tab switch keeps it open");
  h.$("sheet-close").click();
  opLabels(h, "Mac");
  assert.equal(h.$("sheet-fhelp").open, false, "the next card opens with it closed");
  h.$("sheet-close").click();
  // No other device takes big files: no To device row. No file buttons at all: no block.
  const solo = page({ devices: [listed[0]] });
  await solo.tick();
  opLabels(solo, "Mac");
  assert.deepEqual(shownFlows(solo), ["send", "list", "down", "chat"]);
  const none = page({ devices: [{ id: "33333333-3333-4333-8333-333333333333", a: "Box", o: "linux", s: "authorized" }] });
  await none.tick();
  opLabels(none, "Box");
  assert.equal(none.$("sheet-fhelp").hidden, true);
  console.log("ok   How files move follows the device and opens only when asked");
  process.exit(0);
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
