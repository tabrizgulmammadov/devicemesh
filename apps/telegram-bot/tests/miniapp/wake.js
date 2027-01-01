// "Wake" in the device card's Power tab: only for an approved device with `wk` (the bot has not
// heard from it lately and knows its network card), never for a pending one or one without `wk`.
// The press posts `wake` for the device, without a warning, and the bot's answer (which device
// sends the signal, or why none can) shows as the toast. Without the live page it goes by sendData.
// Usage: node wake.js <miniapp dir>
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
const wakeButton = (p, label = "Wake") => [...p.$("sheet-wake").querySelectorAll("button")].find((b) => b.textContent.trim() === label);

(async () => {
  const hourAgo = Date.now() - 3600000;
  const devs = [
    { id: "11111111-1111-4111-8111-111111111111", a: "Desk", o: "windows", s: "authorized", w: hourAgo, wk: 1 },
    { id: "22222222-2222-4222-8222-222222222222", a: "Laptop", o: "macos", s: "authorized", w: Date.now() },
    { id: "33333333-3333-4333-8333-333333333333", a: "New", o: "linux", s: "pending", f: "ab:cd", wk: 1 },
  ];
  const p = page({ devices: devs });
  await p.tick();
  open(p, "Desk");
  assert.ok(wakeButton(p), "Desk has Wake");
  assert.ok(!p.$("sheet-wake").hidden, "the box shows");
  assert.ok(p.$("panel-power").contains(wakeButton(p)), "in the Power tab");
  assert.ok(p.$("sheet-wake").textContent.includes("Wake-on-LAN signal"), "the hint says what it does");
  p.$("sheet-close").click();
  open(p, "Laptop");
  assert.ok(!wakeButton(p), "no wk, no button");
  assert.ok(p.$("sheet-wake").hidden, "box hidden");
  p.$("sheet-close").click();
  open(p, "New");
  assert.ok(!wakeButton(p), "pending: no button");
  p.$("sheet-close").click();
  console.log("ok   Wake only for an approved device with wk, in the Power tab");

  const said = "Asking Laptop to send the Wake-on-LAN signal to Desk. Laptop is in the same network.";
  const q = page({ devices: devs, text: said });
  await q.tick();
  open(q, "Desk");
  wakeButton(q).click();
  await q.tick();
  assert.deepStrictEqual(q.state.asked, [], "no warning first");
  const a = q.state.posts.map((x) => JSON.parse(x.action)).find((x) => x.op === "wake");
  assert.deepStrictEqual(a, { v: 2, op: "wake", dev: devs[0].id });
  assert.ok(q.w.document.body.textContent.includes(said), "the bot's answer is the toast");
  console.log("ok   the press posts wake and the bot's answer shows");

  for (const [lang, label, hint] of [
    ["az", "Oyat", "Wake-on-LAN siqnalını"],
    ["ru", "Разбудить", "сигнал Wake-on-LAN"],
  ]) {
    const z = page({ devices: devs, lang });
    await z.tick();
    open(z, "Desk");
    assert.ok(wakeButton(z, label), lang + " label");
    assert.ok(z.$("sheet-wake").textContent.includes(hint), lang + " hint");
  }
  console.log("ok   Azerbaijani and Russian label and hint");

  const s = page({ live: false, devices: devs });
  await s.tick();
  open(s, "Desk");
  assert.ok(wakeButton(s), "the button without the live page too");
  wakeButton(s).click();
  await s.tick();
  assert.deepStrictEqual(s.state.data.find((x) => x.op === "wake"), { v: 2, op: "wake", dev: devs[0].id });
  console.log("ok   without the live page it goes by sendData");
  process.exit(0);
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
