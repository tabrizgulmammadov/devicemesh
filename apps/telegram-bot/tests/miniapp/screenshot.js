// "Screenshot" in the device card's Checks tab: only for an approved device with `sc`, never
// for a pending one or one without `sc`. The press posts `screenshot` for the device, without a
// warning, and the toast says that the picture comes in the chat. Without the live page it goes
// by sendData. A reason from the bot (an older agent) shows as the toast.
// Usage: node screenshot.js <miniapp dir>
const fs = require("fs");
const path = require("path");
const { JSDOM } = require("jsdom");
const assert = require("assert");
const dir = process.argv[2];
const r = (f) => fs.readFileSync(path.join(dir, f), "utf8");

function page({ live = true, devices, lang = "en", text }) {
  const html = r("index.html").replace(/<script[^>]*src="[^"]*"><\/script>/g, "");
  const url = live ? "https://bot.tail1.ts.net/app/?api=https://bot.tail1.ts.net&k=" + "f".repeat(64) : "https://x.github.io/devicemesh-miniapp/";
  const dom = new JSDOM(html, { url, runScripts: "outside-only", pretendToBeVisual: true });
  const w = dom.window;
  const state = { posts: [], data: [], asked: [] };
  const app = {
    // A keyboard-button launch (sendData) has no initData.
    initData: live ? "user=x&hash=y" : "", initDataUnsafe: { user: { id: 1, language_code: lang } }, platform: "ios", version: "8.0",
    isVersionAtLeast: () => true, HapticFeedback: { impactOccurred() {}, notificationOccurred() {} },
    MainButton: { setParams() {}, hide() {}, show() {}, onClick() {} }, SecondaryButton: { setParams() {}, hide() {}, show() {}, onClick() {} },
    showConfirm(m, cb) { state.asked.push(m); cb(false); },
    sendData(d) { state.data.push(JSON.parse(d)); },
  };
  const noop = new Proxy(function () {}, { get: () => noop, apply: () => undefined });
  w.Telegram = { WebApp: new Proxy(app, { get: (t, k) => (k in t ? t[k] : noop) }) };
  w.matchMedia = () => ({ matches: false, addEventListener() {} });
  w.setInterval = () => 0;
  w.TextDecoder = TextDecoder;
  state.snap = { v: 1, t: Date.now(), d: devices, lg: lang };
  w.fetch = async (u, o) => {
    if (o && o.body) state.posts.push(JSON.parse(o.body));
    return { ok: true, status: 200, json: async () => Object.assign({ ok: true, s: state.snap }, text ? { text } : {}) };
  };
  if (!live) w.location.hash = "#s=" + Buffer.from(JSON.stringify(state.snap)).toString("base64url");
  w.eval(r("i18n.js") + "\n" + r("app.js"));
  const $ = (id) => w.document.getElementById(id);
  const tick = () => new Promise((res) => setTimeout(res, 30));
  return { w, $, tick, state };
}

function open(p, name) {
  const card = [...p.w.document.querySelectorAll("#devices li")].find((li) => li.textContent.includes(name));
  (card.querySelector("button") || card).click();
}
const shotButton = (p) => [...p.$("sheet-ops").querySelectorAll("button")].find((b) => b.textContent.trim() === "Screenshot");
const labels = (p) => [...p.$("sheet-ops").querySelectorAll("button")].map((b) => b.textContent.trim());

(async () => {
  const devs = [
    { id: "11111111-1111-4111-8111-111111111111", a: "Mac", o: "macos", s: "authorized", x: "screen", sc: 1 },
    { id: "22222222-2222-4222-8222-222222222222", a: "Win", o: "windows", s: "authorized", x: "screen" },
    { id: "33333333-3333-4333-8333-333333333333", a: "New", o: "linux", s: "pending", f: "ab:cd", sc: 1 },
  ];
  const p = page({ devices: devs });
  await p.tick();
  open(p, "Mac");
  assert.ok(shotButton(p), "Mac has Screenshot: " + labels(p));
  assert.ok(shotButton(p).querySelector("use").getAttribute("href").endsWith("i-camera") || shotButton(p).innerHTML.includes("i-camera"), "camera icon");
  assert.ok(p.$("panel-checks").contains(shotButton(p)), "in the Checks tab");
  p.$("sheet-close").click();
  open(p, "Win");
  assert.ok(!shotButton(p), "no sc, no button");
  p.$("sheet-close").click();
  open(p, "New");
  assert.ok(!shotButton(p), "pending: no button");
  p.$("sheet-close").click();
  console.log("ok   Screenshot only for an approved device with sc, in Checks");

  open(p, "Mac");
  shotButton(p).click();
  await p.tick();
  assert.deepStrictEqual(p.state.asked, [], "no warning first");
  const a = p.state.posts.map((x) => JSON.parse(x.action)).find((x) => x.op === "screenshot");
  assert.deepStrictEqual(a, { v: 2, op: "screenshot", dev: devs[0].id });
  assert.ok(p.w.document.body.textContent.includes("The picture of the screen comes in the chat."), "toast");
  console.log("ok   the press posts screenshot and the toast points to the chat");

  // The bot's reason (an agent older than 1.9.0) is the toast.
  const why = "Mac needs DeviceMesh 1.9.0 or newer for a screenshot. Update the device first.";
  const q = page({ devices: devs, text: why });
  await q.tick();
  open(q, "Mac");
  shotButton(q).click();
  await q.tick();
  assert.ok(q.w.document.body.textContent.includes(why), "the bot's reason shows");
  console.log("ok   the bot's reason shows as the toast");

  // In Azerbaijani and Russian.
  for (const [lang, label, toast] of [
    ["az", "Ekran şəkli", "Ekranın şəkli söhbətə gələcək."],
    ["ru", "Снимок экрана", "Снимок экрана придёт в чат."],
  ]) {
    const z = page({ devices: devs, lang });
    await z.tick();
    open(z, "Mac");
    const b = [...z.$("sheet-ops").querySelectorAll("button")].find((x) => x.textContent.trim() === label);
    assert.ok(b, lang + ": " + labels(z));
    b.click();
    await z.tick();
    assert.ok(z.w.document.body.textContent.includes(toast), lang + " toast");
  }
  console.log("ok   Azerbaijani and Russian label and toast");

  // Without the live page: sendData with the same action.
  const s = page({ live: false, devices: devs });
  await s.tick();
  open(s, "Mac");
  assert.ok(shotButton(s), "the button without the live page too");
  shotButton(s).click();
  await s.tick();
  assert.deepStrictEqual(s.state.data.find((x) => x.op === "screenshot"), { v: 2, op: "screenshot", dev: devs[0].id });
  console.log("ok   without the live page it goes by sendData");
  process.exit(0);
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
