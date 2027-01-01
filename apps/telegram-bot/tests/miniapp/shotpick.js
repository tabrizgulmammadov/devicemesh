// The screen selector beside Screenshot (agents from 1.10.0, `sp`): shown only with two or more
// choices, labelled as the chat numbers them, and its value goes on the action as `scr`.
const fs = require("fs");
const path = require("path");
const { JSDOM } = require("jsdom");
const assert = require("assert");
const dir = process.argv[2];
const r = (f) => fs.readFileSync(path.join(dir, f), "utf8");

function page({ devices, live = true }) {
  const html = r("index.html").replace(/<script[^>]*src="[^"]*"><\/script>/g, "");
  const url = live ? "https://bot.tail1.ts.net/app/?api=https://bot.tail1.ts.net&k=" + "f".repeat(64) : "https://x.github.io/devicemesh-miniapp/";
  const dom = new JSDOM(html, { url, runScripts: "outside-only", pretendToBeVisual: true });
  const w = dom.window;
  const state = { posts: [], data: [] };
  const app = {
    initData: live ? "user=x&hash=y" : "", initDataUnsafe: { user: { id: 1, language_code: "en" } }, platform: "ios", version: "8.0",
    isVersionAtLeast: () => true, HapticFeedback: { impactOccurred() {}, notificationOccurred() {} },
    MainButton: { setParams() {}, hide() {}, show() {}, onClick() {} }, SecondaryButton: { setParams() {}, hide() {}, show() {}, onClick() {} },
    sendData(d) { state.data.push(JSON.parse(d)); },
  };
  const noop = new Proxy(function () {}, { get: () => noop, apply: () => undefined });
  w.Telegram = { WebApp: new Proxy(app, { get: (t, k) => (k in t ? t[k] : noop) }) };
  w.matchMedia = () => ({ matches: false, addEventListener() {} });
  w.setInterval = () => 0;
  w.TextDecoder = TextDecoder;
  state.snap = { v: 1, t: Date.now(), d: devices, lg: "en" };
  w.fetch = async (u, o) => {
    if (o && o.body) state.posts.push(JSON.parse(JSON.parse(o.body).action));
    return { ok: true, status: 200, json: async () => ({ ok: true, s: state.snap }) };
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
const shot = (p) => [...p.$("sheet-ops").querySelectorAll("button")].find((b) => b.textContent.trim() === "Screenshot");
const picker = (p) => p.$("sheet-ops").querySelector("select.shot-pick");

(async () => {
  const mac = "11111111-1111-4111-8111-111111111111";
  const two = "44444444-4444-4444-8444-444444444444";
  const devs = [
    { id: mac, a: "Mac", o: "macos", s: "authorized", x: "screen", sc: 1, sp: [[3, 9, 2560, 1440, 1], [3, 7, 1920, 1080, 0], [3, null, 0, 0, 0]] },
    { id: "22222222-2222-4222-8222-222222222222", a: "Win", o: "windows", s: "authorized", x: "screen", sc: 1 },
    { id: two, a: "Srv", o: "windows", s: "authorized", x: "screen", sc: 1, sp: [[1, 1, 1920, 1080, 1], [4, 2, 1280, 720, 1], [4, 3, 800, 600, 0], [4, null, 0, 0, 0]] },
  ];
  let p = page({ devices: devs });
  await p.tick();
  open(p, "Mac");
  const sel = picker(p);
  assert.ok(sel, "a selector with sp");
  assert.ok(p.$("panel-checks").contains(sel), "in the Checks tab");
  assert.strictEqual(sel.previousElementSibling, shot(p), "right after Screenshot");
  assert.deepEqual([...sel.options].map((o) => o.textContent), ["Screen 1 (2560×1440, primary)", "Screen 2 (1920×1080)", "All screens"]);
  assert.deepEqual([...sel.options].map((o) => o.value), ["3.9", "3.7", "3.a"]);
  assert.strictEqual(sel.getAttribute("aria-label"), "Screen for the screenshot");
  // The first screen by default.
  shot(p).click();
  await p.tick();
  assert.deepEqual(p.state.posts.find((a) => a.op === "screenshot"), { v: 2, op: "screenshot", dev: mac, scr: "3.9" });
  console.log("ok   selector with the chat's numbers; the first screen by default");

  p = page({ devices: devs });
  await p.tick();
  open(p, "Mac");
  picker(p).value = "3.a";
  shot(p).click();
  await p.tick();
  assert.deepEqual(p.state.posts.find((a) => a.op === "screenshot"), { v: 2, op: "screenshot", dev: mac, scr: "3.a" });
  console.log("ok   All screens goes as SESSION.a");

  p = page({ devices: devs });
  await p.tick();
  open(p, "Win");
  assert.ok(!picker(p), "no sp: no selector");
  shot(p).click();
  await p.tick();
  assert.deepEqual(p.state.posts.find((a) => a.op === "screenshot"), { v: 2, op: "screenshot", dev: devs[1].id }, "no scr");
  p.$("sheet-close").click();
  open(p, "Srv");
  assert.deepEqual([...picker(p).options].map((o) => o.textContent), [
    "Screen 1 (1920×1080, primary, session 1)",
    "Screen 2 (1280×720, primary, session 2)",
    "Screen 3 (800×600, session 2)",
    "All screens of session 2",
  ]);
  console.log("ok   no selector without sp; sessions named when several");

  // Odd data from a snapshot is left out; one choice left is no selector.
  p = page({ devices: [{ id: mac, a: "Mac", o: "macos", s: "authorized", x: "screen", sc: 1, sp: [[3, 9, 1, 1, 1], ["x", 1, 1, 1, 0], [3, -1, 1, 1, 0]] }] });
  await p.tick();
  open(p, "Mac");
  assert.ok(!picker(p), "one good choice: no selector");
  // sendData (no live page) carries scr too.
  p = page({ devices: devs, live: false });
  await p.tick();
  open(p, "Mac");
  picker(p).value = "3.7";
  shot(p).click();
  await p.tick();
  assert.deepEqual(p.state.data[0], { v: 2, op: "screenshot", dev: mac, scr: "3.7" });
  console.log("ok   odd entries dropped; sendData carries scr");
  process.exit(0);
})().catch((e) => { console.error("FAIL", e.message); process.exit(1); });
