// Presence in place of "Active", the banner for devices that wait for approval, the device card's
// tabs (Files, Checks, Power), the Power tab's More, and the Mac note after a screen with no picture.
// Usage: node cardtabs.js <miniapp dir>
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
    { id: "a1", a: "Mac", s: "authorized", o: "macos", x: "screen", w: NOW - 90 * 1000, fs: 1, fg: 1, u: "1.8.0" },
    { id: "b2", a: "Nas", s: "authorized", o: "linux", x: "no screen", w: NOW - 3 * 3600 * 1000 },
    { id: "c3", a: "Old", s: "authorized", o: "windows", x: "screen", w: NOW - 3 * 86400 * 1000 },
    { id: "d4", a: "New1", s: "pending", o: "windows", f: "ab12-cd34-ef56-7890", w: NOW - 60000 },
    { id: "e5", a: "New2", s: "pending", o: "linux", f: "1111-2222-3333-4444", w: NOW - 60000 },
  ];
  const p = page(devs);
  await p.tick();

  // 1. Presence: online within 2 minutes, then the time, in amber after a day. No "Active".
  const pres = (n) => p.card(n).querySelector(".meta .presence");
  assert.deepStrictEqual([pres("Mac").textContent, pres("Mac").className], ["Online", "presence online"]);
  assert.deepStrictEqual([pres("Nas").textContent, pres("Nas").className], ["seen 3 h ago", "presence"]);
  assert.strictEqual(pres("Old").className, "presence stale");
  assert.ok(pres("Old").textContent.startsWith("seen "));
  assert.ok(!p.w.document.body.textContent.includes("Active"), "no Active anywhere");
  assert.strictEqual(p.card("Mac").querySelector(".pill"), null, "no pill on an approved device");
  assert.strictEqual(p.card("New1").querySelector(".meta .pill.pending").textContent, "Pending");
  assert.ok(p.card("Mac").querySelector(".card-main").getAttribute("aria-label").startsWith("Mac, Online, macOS."));
  // 2 min 1 s later: no longer online.
  p.state.snap = { ...p.state.snap, d: devs.map((x) => (x.id === "a1" ? { ...x, w: NOW - 121 * 1000 } : x)) };
  p.$("refresh").click();
  await p.tick();
  assert.deepStrictEqual([pres("Mac").textContent, pres("Mac").className], ["seen 2 min ago", "presence"]);
  p.state.snap = { ...p.state.snap, d: devs };
  p.$("refresh").click();
  await p.tick();
  ok("presence: online, then when last seen, amber after a day; a pill only when pending");

  // 2. The banner: only with pending devices; View lists them, Show all brings the rest back.
  assert.strictEqual(p.w.document.querySelector(".stat, #stats"), null, "no filter tabs");
  assert.ok(shown(p, "pending"));
  assert.strictEqual(p.$("pending-title").textContent, "2 devices wait for approval");
  assert.strictEqual(p.$("pending-go").textContent, "View");
  p.$("pending-go").click();
  const names = () => [...p.w.document.querySelectorAll("#devices .name")].map((n) => n.textContent);
  assert.deepStrictEqual(names(), ["New1", "New2"]);
  assert.strictEqual(p.$("pending-go").textContent, "Show all");
  p.$("pending-go").click();
  assert.strictEqual(names().length, 5);
  // One left, then none: the banner follows, and an empty pending view goes back to all.
  p.$("pending-go").click();
  p.state.snap = { ...p.state.snap, d: devs.filter((x) => x.id !== "e5") };
  p.$("refresh").click();
  await p.tick();
  assert.strictEqual(p.$("pending-title").textContent, "1 device waits for approval");
  p.state.snap = { ...p.state.snap, d: devs.filter((x) => x.s !== "pending") };
  p.$("refresh").click();
  await p.tick();
  assert.strictEqual(shown(p, "pending"), false);
  assert.deepStrictEqual(names(), ["Mac", "Nas", "Old"]);
  p.state.snap = { ...p.state.snap, d: devs };
  p.$("refresh").click();
  await p.tick();
  ok("banner: only while devices wait; View and Show all");

  // 3. Tabs: header, one primary row, then one section. Files first where the device has files.
  p.open("Mac");
  assert.deepStrictEqual([p.$("sheet-title").textContent, p.$("sheet-sub").querySelector(".presence").textContent], ["Mac", "Online"]);
  assert.deepStrictEqual([...p.$("sheet-desk-ops").querySelectorAll(".op")].map((b) => b.textContent), ["View screen", "Control"]);
  assert.ok(shown(p, "sheet-tabs"));
  assert.deepStrictEqual([...p.w.document.querySelectorAll("#sheet-tabs .tab")].map((b) => [b.textContent, !b.hidden, b.getAttribute("aria-selected")]), [["Files", true, "true"], ["Checks", true, "false"], ["Power", true, "false"]]);
  assert.deepStrictEqual(["panel-files", "panel-checks", "panel-power"].map((id) => shown(p, id)), [true, false, false]);
  assert.strictEqual(p.$("sheet-fhelp").open, false, "file help closed");
  // A newer agent: one line over the tabs, not a button inside Checks.
  assert.deepStrictEqual([shown(p, "sheet-update"), p.$("sheet-update-badge").textContent, p.$("sheet-update-go").textContent], [true, "New", "Update to 1.8.0"]);
  assert.strictEqual(p.$("sheet-ops").querySelector(".op-update"), null, "no update button in Checks");
  assert.strictEqual(shown(p, "sheet-desk-mac"), false, "no Mac note before a screen without picture");
  // Arrow keys move between tabs, with a roving tabindex.
  p.$("tab-files").dispatchEvent(new p.w.KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
  assert.deepStrictEqual([p.$("tab-checks").getAttribute("aria-selected"), p.$("tab-checks").tabIndex, p.$("tab-files").tabIndex, p.w.document.activeElement.id], ["true", 0, -1, "tab-checks"]);
  assert.ok(shown(p, "panel-checks") && !shown(p, "panel-files"));
  assert.ok(p.$("sheet-facts").textContent.includes("Device ID"), "facts in Checks");
  p.$("tab-checks").dispatchEvent(new p.w.KeyboardEvent("keydown", { key: "ArrowLeft", bubbles: true }));
  p.$("tab-files").dispatchEvent(new p.w.KeyboardEvent("keydown", { key: "ArrowLeft", bubbles: true }));
  assert.strictEqual(p.$("tab-power").getAttribute("aria-selected"), "true", "wraps to the last tab");
  p.$("sheet-close").click();
  // The last tab stays for the next card; a card without files has no Files tab.
  p.open("Nas");
  assert.ok(shown(p, "panel-power"));
  assert.strictEqual(shown(p, "tab-files"), false);
  assert.strictEqual(shown(p, "sheet-update"), false, "no newer agent: no update line");
  assert.strictEqual(shown(p, "sheet-desk"), false, "no screen: no primary row");
  p.$("tab-files").click(); // hidden; nothing to do with it but the memory
  p.$("tab-checks").click();
  p.$("sheet-close").click();
  p.open("Old");
  assert.ok(shown(p, "panel-checks"));
  p.$("tab-files").click();
  p.$("sheet-close").click();
  p.open("Nas");
  assert.ok(shown(p, "panel-checks"), "remembered Files falls back to Checks without files");
  p.$("sheet-close").click();
  // A pending device: no tabs, its facts, Approve and Reject together.
  p.open("New1");
  assert.deepStrictEqual([shown(p, "sheet-tabs"), shown(p, "panel-files"), shown(p, "panel-checks"), shown(p, "panel-power")], [false, false, true, true]);
  assert.deepStrictEqual([p.$("sheet-ops").textContent, p.$("sheet-danger").textContent], ["Approve", "Reject"]);
  assert.ok(p.$("sheet-sub").querySelector(".pill.pending"));
  p.$("sheet-close").click();
  ok("tabs: one section at a time, remembered, arrow keys; pending without tabs");

  // 4. Power: Restart and Shut down; More holds New key, then Delete across the width.
  p.open("Nas");
  p.$("tab-power").click();
  const zone = p.$("sheet-danger");
  assert.deepStrictEqual([...zone.children].map((c) => c.tagName + ":" + (c.tagName === "DETAILS" ? c.querySelector("summary").textContent : c.textContent)), ["BUTTON:Restart", "BUTTON:Shut down", "DETAILS:More"]);
  const more = zone.querySelector("details.more-ops");
  assert.strictEqual(more.open, false);
  // Rename and Group (calm: they ask nothing and change only the bot's list) may come first.
  assert.deepStrictEqual([...more.querySelectorAll(".more-ops-list > .btn:not(.calm)")].map((b) => [b.textContent, b.className]), [["New key", "btn neutral"], ["Delete", "btn danger"]]);
  const calm = [...more.querySelectorAll(".more-ops-list > .btn.calm")].map((b) => b.textContent);
  assert.ok(calm.length === 0 || JSON.stringify(calm) === JSON.stringify(["Rename", "Group"]), String(calm));
  assert.deepStrictEqual([...zone.querySelectorAll(":scope > .btn")].map((b) => b.className), ["btn neutral", "btn neutral"]);
  // The confirms stay.
  for (const b of [...zone.querySelectorAll(".btn")]) b.click();
  assert.strictEqual(p.asked.length, 4);
  assert.ok(p.asked[0].startsWith("Restart Nas now?") && p.asked[3].startsWith("Delete Nas from the bot?"));
  p.$("sheet-close").click();
  ok("power: Restart and Shut down; More with New key and Delete; confirms stay");

  // 5. The long Mac note shows only once the screen view got no picture from that Mac.
  p.w.scr.tk = "t"; p.w.scr.dev = "a1"; p.w.scr.os = "macos"; p.w.scr.frames = 0; p.w.scr.ended = false;
  p.open("Mac");
  assert.strictEqual(shown(p, "sheet-desk-mac"), false);
  p.$("sheet-close").click();
  // The 10 s wait, at once.
  const later = p.w.setTimeout;
  p.w.setTimeout = (fn) => (fn(), 0);
  p.w.noPictureWatch("t");
  p.w.setTimeout = later;
  assert.ok(p.$("screen-status").textContent.startsWith("No picture from the Mac yet."));
  p.w.scr.tk = null; p.w.scr.ended = true;
  p.open("Mac");
  assert.ok(shown(p, "sheet-desk-mac"), "the Mac note after no picture");
  p.$("sheet-close").click();
  ok("mac note: only after a screen with no picture");

  // 6. Azerbaijani and Russian: the banner and presence words.
  const az = page(devs, "az");
  await az.tick();
  assert.strictEqual(az.$("pending-title").textContent, "2 cihaz təsdiqinizi gözləyir");
  assert.strictEqual(az.card("Mac").querySelector(".presence").textContent, "Şəbəkədə");
  az.open("Mac");
  assert.deepStrictEqual([az.$("sheet-update-badge").textContent, az.$("sheet-update-text").textContent, az.$("sheet-update-go").textContent], ["Yeni", "Bu cihaz üçün agentin yeni versiyası çıxıb.", "1.8.0 versiyasına yenilə"]);
  const ru = page(devs.slice(0, 4), "ru");
  await ru.tick();
  assert.strictEqual(ru.$("pending-title").textContent, "1 устройство ждёт одобрения");
  assert.strictEqual(ru.card("Mac").querySelector(".presence").textContent, "В сети");
  ok("az, ru: banner and presence");
  console.log("cardtabs: all passed");
  process.exit(0);
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
