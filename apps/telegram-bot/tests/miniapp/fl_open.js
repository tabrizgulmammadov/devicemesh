// After "Files on device", the device's card opens with the list once the listing comes.
const fs = require("fs"); const path = require("path"); const { JSDOM } = require("jsdom"); const assert = require("assert");
const dir = process.argv[2]; const r = (f) => fs.readFileSync(path.join(dir, f), "utf8");
(async () => {
  const html = r("index.html").replace(/<script[^>]*src="[^"]*"><\/script>/g, "");
  const dom = new JSDOM(html, { url: "https://bot.tail1.ts.net/app/?api=https://bot.tail1.ts.net&k=" + "f".repeat(64), runScripts: "outside-only", pretendToBeVisual: true });
  const w = dom.window;
  const app = { initData: "user=x&hash=y", initDataUnsafe: { user: { id: 1, language_code: "en" } }, platform: "ios", version: "8.0", isVersionAtLeast: () => true, HapticFeedback: { impactOccurred() {}, notificationOccurred() {} }, MainButton: { setParams() {}, hide() {}, show() {}, onClick() {} }, SecondaryButton: { setParams() {}, hide() {}, show() {}, onClick() {} } };
  const noop = new Proxy(function () {}, { get: () => noop, apply: () => undefined });
  w.Telegram = { WebApp: new Proxy(app, { get: (t, k) => (k in t ? t[k] : noop) }) };
  w.matchMedia = () => ({ matches: false, addEventListener() {} });
  w.Element.prototype.scrollIntoView = function () {};
  const realSet = w.setInterval.bind(w);
  w.setInterval = (fn, ms) => setInterval(fn, ms === 3000 ? 20 : 100000);
  w.clearInterval = (id) => clearInterval(id);
  const dev = { id: "11111111-1111-4111-8111-111111111111", a: "Win", o: "windows", s: "authorized", fs: 1, fg: 1, l: { op: "uptime", r: "ok", t: 1000 } };
  let snap = { v: 1, t: Date.now(), d: [dev] }; let calls = 0;
  w.fetch = async (u, o) => {
    const a = JSON.parse(JSON.parse(o.body).action); calls++;
    if (a.op === "devices" && calls > 3) snap = { v: 1, t: Date.now(), d: [Object.assign({}, dev, { l: { op: "files", r: "ok", t: 5000 }, fl: [{ n: "a.txt", s: 10, m: 1 }] })] };
    return { ok: true, status: 200, json: async () => ({ ok: true, s: snap }) };
  };
  w.eval(r("i18n.js") + "\n" + r("app.js"));
  const $ = (id) => w.document.getElementById(id);
  const tick = (ms) => new Promise((res) => setTimeout(res, ms || 30));
  await tick();
  w.document.querySelector("#devices li button").click();
  [...$("sheet-file-ops").querySelectorAll("button")].find((b) => b.textContent.includes("Files on device")).click();
  await tick(400);
  assert.equal($("sheet").hidden, false, "the card opens");
  assert.equal($("sheet-files").hidden, false);
  assert.equal($("sheet-files-list").children.length, 1);
  console.log("ok   the listing opens the card");
  // The person opened the card again while waiting: the list shows there, with no reopen.
  w.document.getElementById("sheet-close").click();
  snap = { v: 1, t: Date.now(), d: [dev] };
  calls = 0;
  w.document.querySelector("#devices li button").click();
  [...$("sheet-file-ops").querySelectorAll("button")].find((b) => b.textContent.includes("Files on device")).click();
  await tick(5);
  w.document.querySelector("#devices li button").click();
  assert.equal($("sheet-files").hidden, true, "no list yet");
  await tick(400);
  assert.equal($("sheet").hidden, false);
  assert.equal($("sheet-files").hidden, false, "the list shows in the open card");
  assert.equal($("sheet-files-list").children.length, 1);
  console.log("ok   an open card gets the listing when it comes");
  process.exit(0);
})().catch((e) => { console.error(e); process.exit(1); });
