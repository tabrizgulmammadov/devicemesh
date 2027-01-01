// Ready actions help in the device card's Power tab: an i (44 px, aria-label, aria-expanded) next
// to the lead line opens a help panel in the page (no browser dialog): what a ready action is,
// what a run does, how to add one, and "Full guide" to the README's #ready-actions section, which
// Telegram opens with openLink (a plain link outside Telegram). Close and the i close it again.
// A device with no actions shows the same help at once, in place of an empty list. A new list
// keeps the help open. Texts in Azerbaijani and Russian.
// Usage: node actionshelp.js <miniapp dir>
const fs = require("fs");
const path = require("path");
const { JSDOM } = require("jsdom");
const assert = require("assert");
const dir = process.argv[2];
const r = (f) => fs.readFileSync(path.join(dir, f), "utf8");
const GUIDE = "https://github.com/tabrizgulmammadov/devicemesh#ready-actions";
const NOW = Date.now();

function page(devices, { lang = "en", telegram = true } = {}) {
  const html = r("index.html").replace(/<script[^>]*src="[^"]*"><\/script>/g, "");
  const url = "https://bot.tail1.ts.net/app/?api=https://bot.tail1.ts.net&k=" + "f".repeat(64);
  const dom = new JSDOM(html, { url, runScripts: "outside-only", pretendToBeVisual: true });
  const w = dom.window;
  const state = { posts: [], links: [], opened: [], snap: { v: 1, t: NOW, d: devices, lg: lang } };
  const app = {
    initData: "user=x&hash=y", initDataUnsafe: { user: { id: 1, language_code: lang } }, platform: "ios", version: "8.0",
    isVersionAtLeast: () => telegram, HapticFeedback: { impactOccurred() {}, notificationOccurred() {} },
    MainButton: { setParams() {}, hide() {}, show() {}, onClick() {} }, SecondaryButton: { setParams() {}, hide() {}, show() {}, onClick() {} },
    showConfirm(m, cb) { cb(false); },
    openLink(u) { state.links.push(u); },
  };
  const noop = new Proxy(function () {}, { get: () => noop, apply: () => undefined });
  w.Telegram = { WebApp: new Proxy(app, { get: (t, k) => (k in t ? t[k] : noop) }) };
  w.matchMedia = () => ({ matches: false, addEventListener() {} });
  w.setInterval = () => 0;
  w.alert = () => { throw new Error("browser alert used"); };
  w.confirm = () => { throw new Error("browser confirm used"); };
  w.open = (u) => state.opened.push(u);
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
const shown = (p, el) => {
  for (let n = el; n && n.nodeType === 1; n = n.parentElement) if (n.hidden) return false;
  return true;
};
const ok = (name) => console.log("ok   " + name);

(async () => {
  const devs = [
    { id: "11111111-1111-4111-8111-111111111111", a: "Win", o: "windows", s: "authorized", x: "screen", w: NOW - 30000 },
    { id: "22222222-2222-4222-8222-222222222222", a: "Web", o: "linux", s: "authorized", x: "screen", w: NOW - 30000, ac: ["restart-web"] },
    { id: "33333333-3333-4333-8333-333333333333", a: "Empty", o: "macos", s: "authorized", x: "screen", w: NOW - 30000, ac: [] },
    { id: "44444444-4444-4444-8444-444444444444", a: "New", o: "linux", s: "pending", f: "ab:cd", w: NOW - 30000 },
  ];
  const p = page(devs);
  await p.tick();

  // 1. The i next to the lead line, beside Show ready actions; the help starts closed.
  p.open("Win");
  p.$("tab-power").click();
  const info = p.$("sheet-actions-info");
  const help = p.$("sheet-actions-help");
  assert.ok(info && help, "an i and a help panel");
  assert.ok(info.closest(".actions-head").contains(p.$("sheet-actions").querySelector(".actions-head .sub")), "next to the lead line");
  assert.ok(shown(p, info), "the i shows in Power");
  assert.deepStrictEqual(
    [info.tagName, info.type, info.className, info.getAttribute("aria-label"), info.getAttribute("aria-controls"), info.getAttribute("aria-expanded")],
    ["BUTTON", "button", "icon-btn info-btn", "What ready actions are and how to add one", "sheet-actions-help", "false"],
  );
  assert.ok(/\.icon-btn \{[^}]*width: var\(--tap\); height: var\(--tap\)/.test(r("app.css")) && /--tap: 44px/.test(r("app.css")), "44 px target");
  assert.ok(info.querySelector("use").getAttribute("href") === "#i-info", "the info icon");
  assert.strictEqual(help.hidden, true, "closed at first");
  assert.deepStrictEqual([...p.$("sheet-actions").querySelectorAll(".ops button")].map((b) => b.textContent.trim()), ["Show ready actions"]);
  ok("the i sits by the lead line, closed at first");

  // 2. Opens in the page: role region, 3 short paragraphs, the guide link. No request.
  info.click();
  assert.deepStrictEqual([help.hidden, info.getAttribute("aria-expanded"), help.getAttribute("role"), help.getAttribute("aria-label")], [false, "true", "region", "About ready actions"]);
  const paras = [...help.querySelectorAll("p")].map((x) => x.textContent);
  assert.strictEqual(paras.length, 3);
  assert.ok(paras[0].includes("config.toml") && paras[0].includes("only its name") && paras[0].includes("No shell"), paras[0]);
  assert.ok(paras[1].includes("confirm first") && paras[1].includes("exit code and output") && paras[1].includes("time limit"), paras[1]);
  assert.ok(paras[2].includes("[actions.NAME]") && paras[2].includes("program, args and timeout_secs") && paras[2].includes("no restart"), paras[2]);
  for (const x of paras) assert.ok(x.split(/[.!?](\s|$)/).filter((s) => s && s.trim()).length <= 3, "short: " + x);
  const link = help.querySelector("a.ahelp-link");
  assert.deepStrictEqual([link.textContent, link.getAttribute("href"), link.target, link.rel], ["Full guide on GitHub", GUIDE, "_blank", "noopener noreferrer"]);
  assert.deepStrictEqual(p.state.posts.filter((a) => a.op !== "devices"), [], "the help asks the bot nothing");
  ok("opens in the page with what, run, add and the guide link");

  // 3. The link goes by Telegram's openLink; the event's default is stopped.
  const ev = new p.w.MouseEvent("click", { bubbles: true, cancelable: true });
  link.dispatchEvent(ev);
  assert.deepStrictEqual([p.state.links, ev.defaultPrevented], [[GUIDE], true]);
  ok("Full guide opens with Telegram.WebApp.openLink");

  // 4. Close, and the i, close it; focus goes back to the i.
  help.querySelector(".ahelp-close").click();
  assert.deepStrictEqual([help.hidden, info.getAttribute("aria-expanded"), p.w.document.activeElement.id], [true, "false", "sheet-actions-info"]);
  info.click();
  assert.strictEqual(help.hidden, false);
  info.click();
  assert.strictEqual(help.hidden, true, "the i closes it too");
  ok("Close and the i close the help");

  // 5. A new list for the open card keeps the help open; a new card opens with it closed.
  info.click();
  p.state.snap = { ...p.state.snap, t: NOW + 5000, d: devs.map((d) => (d.a === "Win" ? { ...d, ac: ["backup"] } : d)) };
  await p.w.post("devices");
  assert.deepStrictEqual([...p.$("sheet-actions").querySelectorAll(".ops button")].map((b) => b.textContent.trim()), ["backup", "Ask the device again"]);
  assert.deepStrictEqual([p.$("sheet-actions-help").hidden, p.$("sheet-actions-info").getAttribute("aria-expanded")], [false, "true"], "still open after the list came");
  p.$("sheet-close").click();
  p.open("Web");
  assert.strictEqual(p.$("sheet-actions-help").hidden, true, "another card: closed");
  p.$("sheet-close").click();
  p.open("Win");
  p.$("sheet-actions-info").click();
  p.$("sheet-close").click();
  p.open("Win");
  assert.strictEqual(p.$("sheet-actions-help").hidden, true, "the same card opened again: closed");
  p.$("sheet-close").click();
  ok("a new list keeps the help open, another card starts closed");

  // 6. No actions: the same help at once, in place of an empty list, with no i and no Close.
  p.open("Empty");
  const box = p.$("sheet-actions");
  assert.ok(box.textContent.includes("no ready actions"), "says so");
  assert.strictEqual(p.$("sheet-actions-info"), null, "no i: the help already shows");
  const inline = p.$("sheet-actions-help");
  assert.ok(shown(p, inline) && !inline.hidden, "the help shows");
  assert.strictEqual(inline.querySelector(".ahelp-close"), null, "nothing to close");
  assert.ok(inline.textContent.includes("[actions.NAME]"));
  assert.strictEqual(inline.querySelector("a.ahelp-link").getAttribute("href"), GUIDE);
  assert.deepStrictEqual([...box.querySelectorAll(".ops button")].map((b) => b.textContent.trim()), ["Ask the device again"]);
  p.$("sheet-close").click();
  // A pending device has no ready actions part at all.
  p.open("New");
  assert.strictEqual(p.$("sheet-actions").childElementCount, 0);
  p.$("sheet-close").click();
  ok("no actions: the help in place of an empty list");

  // 7. Outside Telegram (no openLink): a normal link, not stopped.
  const plain = page(devs, { telegram: false });
  await plain.tick();
  plain.open("Empty");
  const l2 = plain.$("sheet-actions-help").querySelector("a.ahelp-link");
  const ev2 = new plain.w.MouseEvent("click", { bubbles: true, cancelable: true });
  // After the page's own handler: a kept default is what lets the browser open the link. The test
  // stops it then, as jsdom does not open pages.
  let kept = null;
  plain.w.document.addEventListener("click", (e) => {
    kept = !e.defaultPrevented;
    e.preventDefault();
  });
  l2.dispatchEvent(ev2);
  assert.deepStrictEqual([kept, plain.state.links], [true, []]);
  ok("without Telegram it stays a plain link");

  // 8. No inline script or style: the CSP stays strict.
  assert.ok(/script-src 'self' https:\/\/telegram.org; style-src 'self'/.test(r("index.html")));
  assert.ok(!/\bonclick=|\sstyle="/.test(r("index.html")), "no inline handlers or styles");
  ok("strict CSP");

  // 9. Azerbaijani and Russian.
  const az = page(devs, { lang: "az" });
  await az.tick();
  az.open("Empty");
  const azp = [...az.$("sheet-actions-help").querySelectorAll("p")].map((x) => x.textContent);
  assert.strictEqual(azp[0], "Hazır əməliyyat cihazın config.toml faylında sahibin yazdığı proqramdır. Bot yalnız onun adını göndərir. Shell istifadə olunmur.");
  assert.ok(azp[2].includes("[actions.AD]") && azp[2].includes("yenidən başlatmaq lazım deyil"), azp[2]);
  assert.strictEqual(az.$("sheet-actions-help").querySelector("a").textContent, "GitHub-da ətraflı təlimat");
  az.$("sheet-close").click();
  az.open("Win");
  assert.strictEqual(az.$("sheet-actions-info").getAttribute("aria-label"), "Hazır əməliyyatlar nədir və necə əlavə olunur");
  const ru = page(devs, { lang: "ru" });
  await ru.tick();
  ru.open("Empty");
  assert.ok(ru.$("sheet-actions-help").textContent.includes("[actions.ИМЯ]"));
  assert.strictEqual(ru.$("sheet-actions-help").querySelector("a").textContent, "Полное руководство на GitHub");
  ok("az, ru");
  console.log("actionshelp: all passed");
  process.exit(0);
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
