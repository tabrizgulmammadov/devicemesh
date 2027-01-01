// Drives app.js in jsdom as an account without a setup: the one-tap setup and the answer.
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
let answer = () => ({ ok: true, setup: { open: true } });
w.Telegram = { WebApp: { initData: "x", platform: "android", version: "6.0", isVersionAtLeast: () => false, ready() {}, expand() {}, onEvent() {}, openLink(u) { w.opened = u; } } };
w.fetch = async (u, opt) => {
  const a = JSON.parse(JSON.parse(opt.body).action);
  posts.push(a);
  const j = answer(a);
  return { ok: j.ok, status: j.ok ? 200 : 400, json: async () => j };
};
w.matchMedia = () => ({ matches: false, addEventListener() {} });
w.open = (u) => { w.opened = u; };
const i18n = fs.existsSync(path.join(dir, "i18n.js")) ? fs.readFileSync(path.join(dir, "i18n.js"), "utf8") + "\n" : "";
w.eval(i18n + fs.readFileSync(path.join(dir, "app.js"), "utf8"));
const $ = (id) => w.document.getElementById(id);
const tick = () => new Promise((r) => setTimeout(r, 20));
(async () => {
  await tick();
  assert.deepStrictEqual(posts[0], { v: 2, op: "devices" });
  assert.ok(w.document.body.classList.contains("needs-setup"), "setup view on");
  assert.strictEqual($("setup").hidden, false);
  assert.strictEqual($("setup-form").hidden, false);
  // A refused setup: the reason shows, and the button works again.
  answer = () => ({ ok: false, error: "This bot has no room for another setup right now." });
  $("setup-form").dispatchEvent(new w.Event("submit", { cancelable: true }));
  await tick();
  assert.deepStrictEqual(posts[1], { v: 2, op: "setup" });
  assert.match($("setup-error").textContent, /no room/);
  assert.strictEqual($("setup-go").disabled, false);
  // No mailbox fields since 1.5.0.
  assert.strictEqual($("setup-mail"), null);
  assert.strictEqual($("setup-pw"), null);
  // Accepted: the device list replaces the setup page; exactly {v, op} is sent.
  answer = () => ({ ok: true, text: "Your DeviceMesh is ready.", s: { v: 1, t: Date.now(), d: [] } });
  $("setup-form").dispatchEvent(new w.Event("submit", { cancelable: true }));
  await tick();
  assert.deepStrictEqual(posts[2], { v: 2, op: "setup" });
  assert.ok(!w.document.body.classList.contains("needs-setup"), "setup view off");
  assert.strictEqual($("setup").hidden, true);
  // A full bot shows no form.
  answer = () => ({ ok: true, setup: { open: false } });
  $("load-error-retry").click();
  await tick();
  assert.strictEqual($("setup-form").hidden, true);
  assert.strictEqual($("setup-full").hidden, false);
  console.log("setup: all passed");
  process.exit(0);
})().catch((e) => { console.error(e); process.exit(1); });
