// Languages: the table is whole, the page follows the bot's language, and a pick goes to the bot.
const fs = require("fs");
const path = require("path");
const { JSDOM } = require("jsdom");
const assert = require("assert");
const dir = process.argv[2];
const raw = fs.readFileSync(path.join(dir, "index.html"), "utf8");
const html = raw.replace(/<script[^>]*src="[^"]*"><\/script>/g, "");
const i18n = fs.readFileSync(path.join(dir, "i18n.js"), "utf8");
const app = fs.readFileSync(path.join(dir, "app.js"), "utf8");
const screen = fs.readFileSync(path.join(dir, "screen.js"), "utf8");
assert.ok(raw.indexOf('src="i18n.js"') < raw.indexOf('src="app.js"'), "i18n.js loads first");

// 1. Every text has three languages with the same {names}, and every key the page uses exists.
const S = new Function("window", "localStorage", "navigator", i18n + "\nreturn S;")({}, { getItem: () => "" }, { language: "en" });
const vars = (x) => (x.match(/\{[a-z]+\}/g) || []).sort().join();
for (const [k, row] of Object.entries(S)) {
  assert.strictEqual(row.length, 3, k);
  row.forEach((x, i) => assert.ok(typeof x === "string" && x.trim(), `${k}[${i}]`));
  assert.strictEqual(vars(row[1]), vars(row[0]), `${k} az`);
  assert.strictEqual(vars(row[2]), vars(row[0]), `${k} ru`);
  assert.strictEqual((row[1].match(/\*\*/g) || []).length, (row[0].match(/\*\*/g) || []).length, `${k} az bold`);
  assert.strictEqual((row[2].match(/\*\*/g) || []).length, (row[0].match(/\*\*/g) || []).length, `${k} ru bold`);
}
const used = new Set();
for (const m of (app + screen).matchAll(/\bt\("([A-Za-z0-9]+)"/g)) used.add(m[1]);
for (const m of raw.matchAll(/data-i18n(?:-rich|-aria|-title)?="([A-Za-z0-9]+)"/g)) used.add(m[1]);
// Keys picked in code, as in t(ok ? "a" : "b") or a table of keys.
for (const m of (app + screen).matchAll(/"([a-z][A-Za-z0-9]+)"/g)) if (S[m[1]]) used.add(m[1]);
for (const k of used) assert.ok(S[k], "missing text " + k);
const unused = Object.keys(S).filter((k) => !used.has(k));
assert.deepStrictEqual(unused, [], "texts nobody uses");
// The English text is the one the HTML shows before the script runs.
{
  const d = new JSDOM(raw).window.document;
  const flat = (x) => x.replace(/\*\*/g, "").replace(/\s+/g, " ").trim();
  for (const e of d.querySelectorAll("[data-i18n], [data-i18n-rich]")) {
    const k = e.dataset.i18n || e.dataset.i18nRich;
    assert.strictEqual(flat(e.textContent), flat(S[k][0]), k);
  }
  for (const e of d.querySelectorAll("[data-i18n-aria]")) assert.strictEqual(e.getAttribute("aria-label"), S[e.dataset.i18nAria][0], e.dataset.i18nAria);
}
console.log("ok   table: " + Object.keys(S).length + " texts in 3 languages");

// 2. The live page.
const url = "https://bot.tail1.ts.net/app/?api=https://bot.tail1.ts.net&k=" + "f".repeat(64);
const dom = new JSDOM(html, { url, runScripts: "outside-only", pretendToBeVisual: true });
const w = dom.window;
const posts = [];
let botLang = "az";
const dev = { id: "1", a: "tabriz/work", s: "pending", o: "windows", f: "aaaa-bbbb-cccc-dddd" };
w.Telegram = { WebApp: { initData: "x", initDataUnsafe: { user: { language_code: "ru" } }, platform: "android", version: "6.0", isVersionAtLeast: () => false, ready() {}, expand() {}, onEvent() {}, openLink() {} } };
w.fetch = async (u, opt) => {
  const body = JSON.parse(opt.body);
  const a = JSON.parse(body.action);
  posts.push({ a, lang: body.lang });
  if (a.op === "lang") botLang = a.lang;
  const j = { ok: true, s: { v: 1, t: Date.now(), d: [dev], lg: botLang } };
  return { ok: true, status: 200, json: async () => j };
};
w.matchMedia = () => ({ matches: false, addEventListener() {} });
w.setInterval = () => 0;
w.eval(i18n + "\n" + app + "\n" + screen);
const $ = (id) => w.document.getElementById(id);
const tick = () => new Promise((r) => setTimeout(r, 20));
(async () => {
  // Before the first answer the page speaks Telegram's language, and says so in that request.
  assert.strictEqual(posts[0].lang, "ru");
  await tick();
  // The bot keeps Azerbaijani: the page follows it.
  assert.strictEqual(w.document.documentElement.lang, "az");
  assert.strictEqual($("lang").value, "az");
  assert.strictEqual($("pending-title").textContent, "1 cihaz təsdiqinizi gözləyir");
  assert.match($("fresh").textContent, /^Yeniləndi: /);
  const card = $("devices").querySelector("li");
  assert.match(card.textContent, /Təsdiq gözləyir/);
  assert.match(card.textContent, /Təsdiqlə/);
  assert.strictEqual($("pair").textContent, "Cihaz qoş");
  console.log("ok   page: follows the bot's language (az)");

  // A pick: the page changes at once, and the bot gets it.
  $("lang").value = "ru";
  $("lang").dispatchEvent(new w.Event("change"));
  assert.strictEqual($("pending-title").textContent, "1 устройство ждёт одобрения");
  await tick();
  const sent = posts[posts.length - 1];
  assert.deepStrictEqual(sent.a, { v: 2, op: "lang", lang: "ru" });
  assert.strictEqual(sent.lang, "ru");
  assert.strictEqual(w.document.documentElement.lang, "ru");
  assert.strictEqual(w.localStorage.getItem("devicemesh.lang"), "ru");
  console.log("ok   page: a pick goes to the bot (ru)");

  // The pair guide and the device sheet in Russian.
  $("pair").click();
  w.document.querySelector('.os-tile[data-os="macos"]').click();
  const steps = $("guide-steps").textContent;
  assert.match(steps, /Этот бот пока не может подключить устройство/);
  assert.strictEqual($("guide-pair").textContent, "Показать, что нужно боту");
  $("guide-close").click();
  card.querySelector(".card-main") || null;
  $("devices").querySelector(".card-main").click();
  assert.match($("sheet-facts").textContent, /Отпечаток/);
  // Switching with the sheet open draws it again in the new language.
  $("lang").value = "en";
  $("lang").dispatchEvent(new w.Event("change"));
  assert.match($("sheet-facts").textContent, /Fingerprint/);
  assert.strictEqual($("sheet").hidden, false);
  await tick();
  console.log("ok   page: guide and sheet follow the language");
  console.log("lang: all passed");
  process.exit(0);
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
