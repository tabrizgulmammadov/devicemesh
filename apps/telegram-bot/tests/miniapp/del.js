// Delete from the device sheet reaches the bot, with Telegram's 256-character confirm limit.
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
const asked = [];
const name = "tabriz/" + "w".repeat(57);
const list = [{ id: "7e067ffb-b0ee-4fab-b62a-638bc17cdf6c", a: name, s: "authorized", o: "windows", x: "screen", w: Date.now() }];
const btn = { setParams() {}, hide() {}, show() {}, onClick() {}, isVisible: false };
const app = {
  initData: "x", platform: "android", version: "7.10", isVersionAtLeast: () => true,
  ready() {}, expand() {}, onEvent() {}, openLink() {}, MainButton: btn, SecondaryButton: btn,
  HapticFeedback: { impactOccurred() {}, notificationOccurred() {} },
  // As telegram-web-app.js: a message over 256 characters throws.
  showConfirm(m, cb) { if (!m.length || m.length > 256) throw new Error("WebAppPopupParamInvalid"); asked.push(m); cb(true); },
};
// Any other WebApp call is a no-op.
const noop = new Proxy(function () {}, { get: () => noop, apply: () => undefined });
w.Telegram = { WebApp: new Proxy(app, { get: (t, k) => (k in t ? t[k] : noop) }) };
w.confirm = () => { throw new Error("browser confirm used"); };
w.fetch = async (u, opt) => {
  posts.push(JSON.parse(JSON.parse(opt.body).action));
  const j = { ok: true, s: { v: 1, t: Date.now(), d: list } };
  return { ok: true, status: 200, json: async () => j };
};
w.matchMedia = () => ({ matches: false, addEventListener() {} });
w.setInterval = () => 0;
w.eval(fs.readFileSync(path.join(dir, "i18n.js"), "utf8") + "\n" + fs.readFileSync(path.join(dir, "app.js"), "utf8"));
const tick = () => new Promise((r) => setTimeout(r, 20));
(async () => {
  await tick();
  w.document.querySelector("#devices li button").click();
  await tick();
  const del = [...w.document.querySelectorAll("#sheet button")].find((b) => /Delete|Sil|Удалить/.test(b.textContent));
  assert.ok(del, "Delete button in the sheet");
  del.click();
  await tick();
  assert.strictEqual(asked.length, 1, "Telegram confirm shown");
  assert.ok(asked[0].length <= 256);
  const sent = posts.filter((p) => p.op === "revoke");
  assert.strictEqual(sent.length, 1, "delete reached the bot");
  assert.strictEqual(sent[0].dev, list[0].id);
  console.log("del ok:", asked[0].length, "chars");
  process.exit(0);
})().catch((e) => { console.error("FAIL", e.message); process.exit(1); });
