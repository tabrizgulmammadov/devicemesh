// The device card's update line: a newer agent (`u`) shows one line over the tabs, in every tab,
// with Update. Update asks first and posts `update` with the version; Cancel sends nothing. No
// line without `u` or for a pending device. After Update the line says it started, and a new list
// redraws it in the open card. Texts in Azerbaijani and Russian.
// Usage: node updateline.js <miniapp dir>
const fs = require("fs");
const path = require("path");
const { JSDOM } = require("jsdom");
const assert = require("assert");
const dir = process.argv[2];
const r = (f) => fs.readFileSync(path.join(dir, f), "utf8");
const NOW = Date.now();

function page(devices, { lang = "en", yes = false } = {}) {
  const html = r("index.html").replace(/<script[^>]*src="[^"]*"><\/script>/g, "");
  const url = "https://bot.tail1.ts.net/app/?api=https://bot.tail1.ts.net&k=" + "f".repeat(64);
  const dom = new JSDOM(html, { url, runScripts: "outside-only", pretendToBeVisual: true });
  const w = dom.window;
  const state = { posts: [], asked: [], snap: { v: 1, t: NOW, d: devices, lg: lang } };
  const app = {
    initData: "user=x&hash=y", initDataUnsafe: { user: { id: 1, language_code: lang } }, platform: "ios", version: "8.0",
    isVersionAtLeast: () => true, HapticFeedback: { impactOccurred() {}, notificationOccurred() {} },
    MainButton: { setParams() {}, hide() {}, show() {}, onClick() {} }, SecondaryButton: { setParams() {}, hide() {}, show() {}, onClick() {} },
    showConfirm(m, cb) { state.asked.push(m); cb(state.yes); },
  };
  state.yes = yes;
  const noop = new Proxy(function () {}, { get: () => noop, apply: () => undefined });
  w.Telegram = { WebApp: new Proxy(app, { get: (t, k) => (k in t ? t[k] : noop) }) };
  w.matchMedia = () => ({ matches: false, addEventListener() {} });
  w.setInterval = () => 0;
  w.confirm = () => { throw new Error("browser confirm used"); };
  w.alert = () => { throw new Error("browser alert used"); };
  w.fetch = async (u, o) => {
    if (o && o.body) state.posts.push(JSON.parse(JSON.parse(o.body).action));
    return { ok: true, status: 200, json: async () => ({ ok: true, s: state.snap }) };
  };
  w.eval(r("i18n.js") + "\n" + r("app.js") + "\n;window.post = post;");
  const $ = (id) => w.document.getElementById(id);
  const tick = () => new Promise((res) => setTimeout(res, 30));
  const open = (name) => [...w.document.querySelectorAll("#devices > li")].find((li) => li.querySelector(".name").textContent === name).querySelector(".card-main").click();
  return { w, $, tick, state, open };
}
const shown = (p, id) => {
  for (let n = p.$(id); n && n.nodeType === 1; n = n.parentElement) if (n.hidden) return false;
  return true;
};
const ok = (name) => console.log("ok   " + name);

(async () => {
  const devs = [
    { id: "11111111-1111-4111-8111-111111111111", a: "Mac", s: "authorized", o: "macos", x: "screen", w: NOW - 30000, fs: 1, u: "1.10.0" },
    { id: "22222222-2222-4222-8222-222222222222", a: "Nas", s: "authorized", o: "linux", x: "no screen", w: NOW - 30000 },
    { id: "33333333-3333-4333-8333-333333333333", a: "New", s: "pending", o: "linux", f: "ab:cd", w: NOW - 30000, u: "1.10.0" },
  ];
  const p = page(devs);
  await p.tick();
  // The page's own first list.
  p.state.posts.length = 0;

  // 1. Over the tabs, the same in every tab.
  p.open("Mac");
  const kids = [...p.$("sheet").children].map((c) => c.id);
  assert.ok(kids.indexOf("sheet-update") >= 0 && kids.indexOf("sheet-update") === kids.indexOf("sheet-tabs") - 1, "just above the tab bar");
  for (const tab of ["files", "checks", "power"]) {
    p.$("tab-" + tab).click();
    assert.ok(shown(p, "panel-" + tab), tab + " shows");
    assert.ok(shown(p, "sheet-update"), "the line shows in " + tab);
  }
  assert.deepStrictEqual(
    [p.$("sheet-update-badge").textContent, p.$("sheet-update-text").textContent, p.$("sheet-update-go").textContent],
    ["New", "A newer agent is out for this device.", "Update to 1.10.0"],
  );
  // Accessible: a labelled group; a real button with a 44 px target (btn small keeps the hit area).
  assert.deepStrictEqual([p.$("sheet-update").getAttribute("role"), p.$("sheet-update").getAttribute("aria-labelledby")], ["group", "sheet-update-text"]);
  assert.deepStrictEqual([p.$("sheet-update-go").tagName, p.$("sheet-update-go").type, p.$("sheet-update-go").className], ["BUTTON", "button", "btn tonal small"]);
  assert.strictEqual(p.$("sheet-ops").querySelector(".op-update"), null, "no second Update in Checks");
  assert.strictEqual(p.w.document.querySelector(".tab.dot"), null, "no dot on a tab");
  p.$("sheet-close").click();
  ok("the line shows over the tabs in Files, Checks and Power");

  // 2. No line without `u`, and none for a pending device.
  p.open("Nas");
  assert.strictEqual(shown(p, "sheet-update"), false);
  p.$("sheet-close").click();
  p.open("New");
  assert.strictEqual(shown(p, "sheet-update"), false, "pending: no update line");
  p.$("sheet-close").click();
  ok("hidden without a newer release and for a pending device");

  // 3. Update asks first: Cancel sends nothing, Yes posts update with the version.
  p.open("Mac");
  p.$("tab-power").click();
  p.$("sheet-update-go").click();
  await p.tick();
  assert.strictEqual(p.state.asked.length, 1, "asks first");
  assert.ok(p.state.asked[0].includes("1.10.0"), p.state.asked[0]);
  assert.deepStrictEqual(p.state.posts, [], "Cancel sends nothing");
  p.state.yes = true;
  p.$("sheet-update-go").click();
  await p.tick();
  assert.deepStrictEqual(p.state.posts.map((a) => [a.op, a.dev, a.ver]), [["update", devs[0].id, "1.10.0"]]);
  ok("Update asks, then posts update with the version");

  // 4. Started: the device's last result is update / executing. A new list redraws the open card.
  p.state.posts.length = 0;
  p.open("Mac");
  assert.strictEqual(p.$("sheet-update").classList.contains("started"), false);
  p.state.snap = { ...p.state.snap, t: NOW + 5000, d: devs.map((d) => (d.a === "Mac" ? { ...d, l: { op: "update", r: "executing", t: NOW + 4000 } } : d)) };
  await p.w.post("devices");
  assert.ok(p.$("sheet-update").classList.contains("started"), "the open card shows the new state");
  assert.strictEqual(p.$("sheet-update-text").textContent, "The update to 1.10.0 has started. The device shows the new version when it answers again.");
  assert.ok(shown(p, "sheet-update-go"), "Update stays, for a device that did not come back");
  // The device came back with the new agent: the bot sends no `u`, and the line goes.
  p.state.snap = { ...p.state.snap, t: NOW + 9000, d: devs.map((d) => (d.a === "Mac" ? { ...d, u: undefined, l: { op: "update", r: "ok", t: NOW + 8000 } } : d)) };
  await p.w.post("devices");
  assert.strictEqual(shown(p, "sheet-update"), false, "no newer release: no line");
  p.$("sheet-close").click();
  ok("started state, and a new list redraws the line in the open card");

  // 5. While a send is on its way, the line's button dims like the others (body.busy).
  const css = r("app.css");
  assert.ok(/body\.busy \.btn/.test(css), "busy dims .btn");
  assert.ok(!/\.tab\.dot/.test(css), "the tab dot is gone");
  assert.ok(!/style=/.test(r("index.html").match(/<div id="sheet-update"[\s\S]*?<\/div>/)[0]), "no inline style");
  ok("busy state and no inline style");

  // 6. Azerbaijani and Russian.
  const az = page(devs, { lang: "az" });
  await az.tick();
  az.open("Mac");
  assert.deepStrictEqual(
    [az.$("sheet-update-badge").textContent, az.$("sheet-update-text").textContent, az.$("sheet-update-go").textContent],
    ["Yeni", "Bu cihaz üçün agentin yeni versiyası çıxıb.", "1.10.0 versiyasına yenilə"],
  );
  const ru = page(devs, { lang: "ru" });
  await ru.tick();
  ru.open("Mac");
  assert.deepStrictEqual(
    [ru.$("sheet-update-badge").textContent, ru.$("sheet-update-text").textContent, ru.$("sheet-update-go").textContent],
    ["Новое", "Для этого устройства вышла новая версия агента.", "Обновить до 1.10.0"],
  );
  ok("az, ru");
  console.log("updateline: all passed");
  process.exit(0);
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
