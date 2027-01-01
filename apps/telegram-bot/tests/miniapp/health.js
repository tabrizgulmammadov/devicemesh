// The Checks tab shows the health alert limits (`ha`, and `hc` from bots since 1.10.0) only while
// the offline alert is on.
// Usage: node health.js <miniapp dir>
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
  const state = { snap: { v: 1, t: NOW, d: devices, lg: lang } };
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
    { id: "a1", a: "Mac", s: "authorized", o: "macos", w: NOW - 90 * 1000, wt: 1, ha: [15, 85] },
    { id: "b2", a: "Nas", s: "authorized", o: "linux", w: NOW - 90 * 1000, wt: 1 },
    { id: "c3", a: "Old", s: "authorized", o: "windows", w: NOW - 90 * 1000, ha: [10, 90] },
    { id: "d4", a: "Lap", s: "authorized", o: "linux", w: NOW - 90 * 1000, wt: 1, ha: [15, 85], hc: [80, 20] },
    { id: "e5", a: "Bad", s: "authorized", o: "linux", w: NOW - 90 * 1000, wt: 1, ha: [15, 85], hc: [80] },
  ];
  for (const [lang, name, text] of [
    ["en", "Disk and memory alerts", "When less than 15% of the disk is free or more than 85% of memory is in use. /alert in the chat changes this."],
    ["az", "Disk və yaddaş xəbərdarlığı", "Diskin 15%-dən azı boş qalanda və ya yaddaşın 85%-dən çoxu istifadədə olanda. Söhbətdəki /alert əmri bunu dəyişir."],
    ["ru", "Оповещения о диске и памяти", "Когда на диске свободно меньше 15% или занято больше 85% памяти. Команда /alert в чате это меняет."],
  ]) {
    const p = page(devs, lang);
    await p.tick();
    p.open("Mac");
    const facts = () => [...p.$("sheet-facts").querySelectorAll("dt")].map((dt) => [dt.textContent, dt.nextElementSibling.textContent]);
    assert.deepStrictEqual(facts().find(([k]) => k === name), [name, text], lang);
    p.open("Nas");
    assert.ok(!facts().some(([k]) => k === name), "no limits without ha");
    p.open("Old");
    assert.ok(!facts().some(([k]) => k === name), "no limits without the offline alert");
  }
  ok("the Checks tab shows the health alert limits in three languages, only with the watch on");
  for (const [lang, name, text, old] of [
    ["en", "Health alerts", "When less than 15% of the disk is free, more than 85% of memory is in use, more than 80% of the CPU is in use at two checks in a row, or the battery is below 20% while the device runs on it. /alert in the chat changes this.", "Disk and memory alerts"],
    ["az", "Vəziyyət xəbərdarlığı", "Diskin 15%-dən azı boş qalanda, yaddaşın 85%-dən çoxu istifadədə olanda, ardıcıl iki yoxlamada prosessorun 80%-dən çoxu istifadədə olanda və ya cihaz batareyadan işləyərkən batareyanın enerjisi 20%-dən aşağı düşəndə. Söhbətdəki /alert əmri bunu dəyişir.", "Disk və yaddaş xəbərdarlığı"],
    ["ru", "Оповещения о состоянии", "Когда на диске свободно меньше 15%, занято больше 85% памяти, процессор загружен больше чем на 80% две проверки подряд или заряд батареи ниже 20%, а устройство работает от неё. Команда /alert в чате это меняет.", "Оповещения о диске и памяти"],
  ]) {
    const p = page(devs, lang);
    await p.tick();
    const facts = () => [...p.$("sheet-facts").querySelectorAll("dt")].map((dt) => [dt.textContent, dt.nextElementSibling.textContent]);
    p.open("Lap");
    assert.deepStrictEqual(facts().find(([k]) => k === name), [name, text], lang);
    assert.ok(!facts().some(([k]) => k === old), "one line, not both");
    // A broken `hc` falls back to the disk and memory line.
    p.open("Bad");
    assert.ok(facts().some(([k]) => k === old) && !facts().some(([k]) => k === name), "bad hc");
  }
  ok("with CPU and battery limits (hc) the Checks tab shows all four in one line");
  process.exit(0);
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
