// Live list poll: a device that asks to pair shows without Refresh.
const fs = require("fs");
const path = require("path");
const { JSDOM } = require("jsdom");
const assert = require("assert");
const dir = process.argv[2];
const html = fs.readFileSync(path.join(dir, "index.html"), "utf8").replace(/<script[^>]*src="[^"]*"><\/script>/g, "");
const url = "https://bot.tail1.ts.net/app/?api=https://bot.tail1.ts.net&k=" + "f".repeat(64);
const dom = new JSDOM(html, { url, runScripts: "outside-only", pretendToBeVisual: true });
const w = dom.window;
const posts = [];
const intervals = [];
const events = {};
const dev = (id, a, s) => ({ id, a, s, o: "windows", k: "screen", ls: Date.now() });
let list = [dev("1", "tabriz/work", "authorized")];
w.Telegram = { WebApp: { initData: "x", platform: "android", version: "6.0", isVersionAtLeast: () => false, ready() {}, expand() {}, onEvent(n, f) { events[n] = f; }, openLink() {} } };
w.fetch = async (u, opt) => {
  posts.push(JSON.parse(JSON.parse(opt.body).action));
  const j = { ok: true, s: { v: 1, t: Date.now(), d: list } };
  return { ok: true, status: 200, json: async () => j };
};
w.matchMedia = () => ({ matches: false, addEventListener() {} });
const realInterval = w.setInterval.bind(w);
w.setInterval = (f, ms) => { intervals.push({ f, ms }); return 0; };
const i18n = fs.existsSync(path.join(dir, "i18n.js")) ? fs.readFileSync(path.join(dir, "i18n.js"), "utf8") + "\n" : "";
w.eval(i18n + fs.readFileSync(path.join(dir, "app.js"), "utf8"));
const $ = (id) => w.document.getElementById(id);
const tick = () => new Promise((r) => setTimeout(r, 20));
const names = () => [...w.document.querySelectorAll("#devices li")].map((li) => li.textContent);
(async () => {
  await tick();
  assert.strictEqual(posts.length, 1, "first list");
  assert.strictEqual(names().length, 1);
  const poll = intervals.find((i) => i.ms === 10000);
  assert.ok(poll, "a 10 s poll");
  // A device asks to pair; the next poll shows it, pending first.
  list = [list[0], dev("2", "tabriz/home", "pending")];
  poll.f();
  await tick();
  assert.strictEqual(posts.length, 2);
  assert.match(names()[0], /tabriz\/home/);
  assert.strictEqual($("pending").hidden, false);
  assert.strictEqual($("pending-title").textContent, "1 device waits for approval");
  // Hidden page: no call.
  Object.defineProperty(w.document, "hidden", { configurable: true, get: () => true });
  poll.f();
  await tick();
  assert.strictEqual(posts.length, 2, "no poll while hidden");
  // Back in view: at once.
  Object.defineProperty(w.document, "hidden", { configurable: true, get: () => false });
  w.document.dispatchEvent(new w.Event("visibilitychange"));
  await tick();
  assert.strictEqual(posts.length, 3, "visibilitychange polls");
  assert.ok(events.activated, "Telegram activated handler");
  events.activated();
  await tick();
  assert.strictEqual(posts.length, 4, "activated polls");
  // Screen open: no call.
  $("screen").hidden = false;
  poll.f();
  await tick();
  assert.strictEqual(posts.length, 4, "no poll while the screen is open");
  assert.ok(posts.every((p) => p.op === "devices"));
  console.log("poll: all passed");
  process.exit(0);
})().catch((e) => { console.error(e); process.exit(1); });
