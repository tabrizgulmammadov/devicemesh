// The Power tab lists a device's schedules (`pl`, `tz`), read-only, in three languages.
// Usage: node plans.js <miniapp dir>
const fs = require("fs");
const path = require("path");
const { JSDOM } = require("jsdom");
const assert = require("assert");
const dir = process.argv[2];
const r = (f) => fs.readFileSync(path.join(dir, f), "utf8");
const NOW = Date.now();

function page(devices, lang = "en") {
  const html = r("index.html").replace(/<script[^>]*src="[^"]*"><\/script>/g, "");
  const url = "https://bot.tail1.ts.net/app/?api=https://bot.tail1.ts.net&k=" + "f".repeat(64);
  const dom = new JSDOM(html, { url, runScripts: "outside-only", pretendToBeVisual: true });
  const w = dom.window;
  const asked = [];
  const app = {
    initData: "user=x&hash=y", initDataUnsafe: { user: { id: 1, language_code: lang } }, platform: "android", version: "7.0",
    isVersionAtLeast: (v) => Number(v) <= 7, HapticFeedback: { impactOccurred() {}, notificationOccurred() {} },
    showConfirm(m, cb) { if (m.length > 256) throw new Error("too long"); asked.push(m); cb(false); },
  };
  const noop = new Proxy(function () {}, { get: () => noop, apply: () => undefined });
  w.Telegram = { WebApp: new Proxy(app, { get: (t, k) => (k in t ? t[k] : noop) }) };
  w.matchMedia = () => ({ matches: false, addEventListener() {} });
  w.setInterval = () => 0;
  const state = { snap: { v: 1, t: NOW, d: devices, lg: lang, tz: "UTC+04:00" } };
  w.fetch = async () => ({ ok: true, status: 200, json: async () => ({ ok: true, s: state.snap }) });
  w.eval(r("i18n.js") + "\n" + r("app.js") + "\n" + r("screen.js") + "\n;window.noPictureWatch = noPictureWatch; window.scr = scr; window.render = render;");
  const $ = (id) => w.document.getElementById(id);
  const tick = () => new Promise((res) => setTimeout(res, 30));
  const card = (name) => [...w.document.querySelectorAll("#devices > li")].find((li) => li.querySelector(".name").textContent === name);
  const open = (name) => card(name).querySelector(".card-main").click();
  return { w, $, tick, state, card, open, asked };
}
// Shown: the element and every ancestor without the hidden attribute.
const shown = (p, id) => {
  for (let n = p.$(id); n && n.nodeType === 1; n = n.parentElement) if (n.hidden) return false;
  return true;
};
const ok = (name) => console.log("ok   " + name);

(async () => {
  const devs = [
    { id: "a1", a: "BIKI-DEV-10-T", s: "authorized", o: "windows", w: NOW - 90 * 1000, pl: [[2, 1, "03:00", "restart"], [5, 0, "22:30", "update"]] },
    { id: "b2", a: "Nas", s: "authorized", o: "linux", w: NOW - 90 * 1000 },
  ];
  for (const [lang, head, lines, hint] of [
    ["en", "Schedules", ["#2 Every day at 03:00 (UTC+04:00): restart", "#5 Once at 22:30 (UTC+04:00): update to the newest release"], "/schedule in the chat adds and removes schedules."],
    ["az", "Planlar", ["#2 Hər gün, 03:00 (UTC+04:00): yenidən başlatma", "#5 Bir dəfə, 22:30 (UTC+04:00): ən yeni buraxılışa yeniləmə"], "Planları söhbətdəki /schedule əmri əlavə edir və silir."],
    ["ru", "Расписания", ["#2 Каждый день в 03:00 (UTC+04:00): перезагрузка", "#5 Один раз в 22:30 (UTC+04:00): обновление до новейшего выпуска"], "Команда /schedule в чате добавляет и удаляет расписания."],
  ]) {
    const p = page(devs, lang);
    await p.tick();
    p.open("BIKI-DEV-10-T");
    p.$("tab-power").click();
    assert.ok(shown(p, "sheet-plans"), "the list shows in the Power tab");
    assert.ok(p.$("panel-power").contains(p.$("sheet-plans")), "inside the Power tab");
    assert.strictEqual(p.$("sheet-plans").querySelector("h3").textContent, head, lang);
    assert.deepStrictEqual([...p.$("sheet-plans-list").children].map((li) => li.textContent), lines, lang);
    assert.strictEqual(p.$("sheet-plans").querySelector(".sub").textContent, hint, lang);
    assert.strictEqual(p.$("sheet-plans").querySelectorAll("button").length, 0, "read-only: no buttons");
    p.$("sheet-close").click();
    p.open("Nas");
    p.$("tab-power").click();
    assert.ok(p.$("sheet-plans").hidden, "no list without schedules");
    assert.strictEqual(p.$("sheet-plans-list").children.length, 0, "the old list is gone");
  }
  ok("the Power tab lists a device's schedules read-only in three languages, none without");
  process.exit(0);
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
