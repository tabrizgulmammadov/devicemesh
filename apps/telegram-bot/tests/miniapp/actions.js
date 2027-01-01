// Ready actions in the device card's Power tab: "Show ready actions" posts `actions` without a
// warning; with `ac` from the bot, each name is a button that asks first (as Restart does) and
// posts `runaction` with the name only. Cancel sends nothing. A pending device has none. Without
// the live page it goes by sendData. Texts in Azerbaijani and Russian.
// Usage: node actions.js <miniapp dir>. A page without ready actions (older main) is skipped.
const fs = require("fs");
const path = require("path");
const { JSDOM } = require("jsdom");
const assert = require("assert");
const dir = process.argv[2];
const r = (f) => fs.readFileSync(path.join(dir, f), "utf8");
if (!r("app.js").includes("runaction")) {
  console.log("skip actions.js: this page has no ready actions");
  process.exit(0);
}

function page({ live = true, devices, lang = "en", yes = false }) {
  const html = r("index.html").replace(/<script[^>]*src="[^"]*"><\/script>/g, "");
  const url = live ? "https://bot.tail1.ts.net/app/?api=https://bot.tail1.ts.net&k=" + "f".repeat(64) : "https://x.github.io/devicemesh-miniapp/";
  const dom = new JSDOM(html, { url, runScripts: "outside-only", pretendToBeVisual: true });
  const w = dom.window;
  const state = { posts: [], data: [], asked: [] };
  const app = {
    initData: live ? "user=x&hash=y" : "", initDataUnsafe: { user: { id: 1, language_code: lang } }, platform: "ios", version: "8.0",
    isVersionAtLeast: () => true, HapticFeedback: { impactOccurred() {}, notificationOccurred() {} },
    MainButton: { setParams() {}, hide() {}, show() {}, onClick() {} }, SecondaryButton: { setParams() {}, hide() {}, show() {}, onClick() {} },
    showConfirm(m, cb) { state.asked.push(m); cb(yes); },
    sendData(d) { state.data.push(JSON.parse(d)); },
  };
  const noop = new Proxy(function () {}, { get: () => noop, apply: () => undefined });
  w.Telegram = { WebApp: new Proxy(app, { get: (t, k) => (k in t ? t[k] : noop) }) };
  w.matchMedia = () => ({ matches: false, addEventListener() {} });
  w.setInterval = () => 0;
  w.TextDecoder = TextDecoder;
  w.confirm = () => { throw new Error("browser confirm used"); };
  state.snap = { v: 1, t: Date.now(), d: devices, lg: lang };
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
// The action buttons; the i and the help's own buttons are not in the list.
const buttons = (p) => [...p.$("sheet-actions").querySelectorAll(".ops button")];
const find = (p, label) => buttons(p).find((b) => b.textContent.trim() === label);
const labels = (p) => buttons(p).map((b) => b.textContent.trim());

(async () => {
  const devs = [
    { id: "11111111-1111-4111-8111-111111111111", a: "Web", o: "linux", s: "authorized", x: "screen", ac: ["restart-web", "clear-cache", "Bad Name"] },
    { id: "22222222-2222-4222-8222-222222222222", a: "Win", o: "windows", s: "authorized", x: "screen" },
    { id: "33333333-3333-4333-8333-333333333333", a: "New", o: "linux", s: "pending", f: "ab:cd", ac: ["x"] },
    { id: "44444444-4444-4444-8444-444444444444", a: "Empty", o: "macos", s: "authorized", x: "screen", ac: [] },
  ];
  const p = page({ devices: devs });
  await p.tick();
  open(p, "Web");
  assert.deepStrictEqual(labels(p), ["restart-web", "clear-cache", "Ask the device again"], "a name that is not an action name gets no button");
  assert.ok(p.$("panel-power").contains(find(p, "restart-web")), "in the Power tab");
  assert.ok(p.$("sheet-actions").textContent.includes("Each asks before it runs."));
  p.$("sheet-close").click();
  open(p, "Win");
  assert.deepStrictEqual(labels(p), ["Show ready actions"], "no list yet: only the list button");
  p.$("sheet-close").click();
  open(p, "New");
  assert.deepStrictEqual(labels(p), [], "pending: nothing");
  p.$("sheet-close").click();
  open(p, "Empty");
  assert.ok(p.$("sheet-actions").textContent.includes("no ready actions"), "an empty list says so");
  p.$("sheet-close").click();
  console.log("ok   names from ac as buttons in Power, only for an approved device");

  open(p, "Win");
  find(p, "Show ready actions").click();
  await p.tick();
  assert.deepStrictEqual(p.state.asked, [], "the list asks nothing");
  assert.deepStrictEqual(p.state.posts.find((x) => x.op === "actions"), { v: 2, op: "actions", dev: devs[1].id });
  assert.ok(p.w.document.body.textContent.includes("The list of ready actions comes here and in the chat."), "toast");
  console.log("ok   the list button posts actions without a question");

  open(p, "Web");
  find(p, "restart-web").click();
  await p.tick();
  assert.strictEqual(p.state.asked.length, 1, "one question");
  assert.ok(p.state.asked[0].includes("restart-web") && p.state.asked[0].includes("Web"), p.state.asked[0]);
  assert.ok(!p.state.posts.some((x) => x.op === "runaction"), "cancel sends nothing");
  const y = page({ devices: devs, yes: true });
  await y.tick();
  open(y, "Web");
  find(y, "clear-cache").click();
  await y.tick();
  assert.deepStrictEqual(y.state.posts.find((x) => x.op === "runaction"), { v: 2, op: "runaction", dev: devs[0].id, act: "clear-cache" });
  console.log("ok   an action asks first and posts the name only");

  for (const [lang, show, ask] of [
    ["az", "Hazır əməliyyatları göstər", "icra olunsun?"],
    ["ru", "Показать готовые действия", "Выполнить restart-web на Web сейчас?"],
  ]) {
    const z = page({ devices: devs, lang });
    await z.tick();
    open(z, "Win");
    assert.ok(find(z, show), lang + ": " + labels(z));
    z.$("sheet-close").click();
    open(z, "Web");
    find(z, "restart-web").click();
    await z.tick();
    assert.ok(z.state.asked[0].includes(ask), lang + ": " + z.state.asked[0]);
  }
  console.log("ok   Azerbaijani and Russian label and question");

  const s = page({ live: false, devices: devs, yes: true });
  await s.tick();
  open(s, "Web");
  find(s, "restart-web").click();
  await s.tick();
  assert.deepStrictEqual(s.state.data.find((x) => x.op === "runaction"), { v: 2, op: "runaction", dev: devs[0].id, act: "restart-web" });
  console.log("ok   without the live page it goes by sendData");
  process.exit(0);
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
