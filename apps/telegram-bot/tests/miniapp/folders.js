// Folders other than Downloads: an agent from 1.9.0 (`fx`) gets a folder picker in the Files tab;
// a tap posts filelist with the folder; a listing of another folder (`fw`) names it in the head,
// and a listing of more than one page has Back and Next that post the page. An older agent gets
// no picker and the page posts filelist as before.
const fs = require("fs");
const path = require("path");
const { JSDOM } = require("jsdom");
const assert = require("assert");
const dir = process.argv[2];
const r = (f) => fs.readFileSync(path.join(dir, f), "utf8");

function page(devices, lang = "en") {
  const html = r("index.html").replace(/<script[^>]*src="[^"]*"><\/script>/g, "");
  const url = "https://bot.tail1.ts.net/app/?api=https://bot.tail1.ts.net&k=" + "f".repeat(64);
  const dom = new JSDOM(html, { url, runScripts: "outside-only", pretendToBeVisual: true });
  const w = dom.window;
  const app = {
    initData: "user=x&hash=y", initDataUnsafe: { user: { id: 1, language_code: lang } }, platform: "ios", version: "8.0",
    isVersionAtLeast: () => true, HapticFeedback: { impactOccurred() {}, notificationOccurred() {} },
    MainButton: { setParams() {}, hide() {}, show() {}, onClick() {} }, SecondaryButton: { setParams() {}, hide() {}, show() {}, onClick() {} },
  };
  const noop = new Proxy(function () {}, { get: () => noop, apply: () => undefined });
  w.Telegram = { WebApp: new Proxy(app, { get: (t, k) => (k in t ? t[k] : noop) }) };
  w.matchMedia = () => ({ matches: false, addEventListener() {} });
  w.setInterval = () => 0;
  const state = { snap: { v: 1, t: Date.now(), d: devices }, posts: [] };
  w.fetch = async (u, o) => {
    if (o && o.body) state.posts.push(JSON.parse(o.body));
    return { ok: true, status: 200, json: async () => ({ ok: true, s: state.snap }) };
  };
  w.eval(r("i18n.js") + "\n" + r("app.js"));
  const $ = (id) => w.document.getElementById(id);
  const tick = () => new Promise((res) => setTimeout(res, 30));
  const open = (name) => {
    const card = [...w.document.querySelectorAll("#devices li")].find((li) => li.textContent.includes(name));
    (card.querySelector("button") || card).click();
    $("tab-files").click();
  };
  const actions = () => state.posts.map((x) => JSON.parse(x.action));
  return { w, $, tick, open, state, actions };
}

const MAC = "11111111-1111-4111-8111-111111111111";
const OLD = "22222222-2222-4222-8222-222222222222";

(async () => {
  // The picker: four folders for an agent with fx, none for an older one.
  const p = page([
    { id: MAC, a: "Mac", o: "macos", s: "authorized", fs: 1, fg: 1, fx: 1 },
    { id: OLD, a: "Old", o: "linux", s: "authorized", fs: 1, fg: 1 },
  ]);
  await p.tick();
  p.open("Mac");
  const chips = () => [...p.$("sheet-folders").querySelectorAll("button")];
  assert.ok(!p.$("sheet-folders").hidden, "picker shown");
  assert.deepEqual(chips().map((b) => b.textContent.trim()), ["Downloads", "Desktop", "Documents", "Pictures"]);
  assert.ok(chips().every((b) => b.getAttribute("aria-pressed") === "false"), "nothing listed yet");
  assert.ok(p.$("panel-files").contains(p.$("sheet-folders")), "in the Files tab");
  chips()[2].click();
  await p.tick();
  assert.deepEqual(p.actions().find((a) => a.op === "filelist"), { v: 2, op: "filelist", dev: MAC, folder: "documents" });
  assert.ok(p.w.document.body.textContent.includes("Documents list comes here and in the chat"), "toast names the folder");
  console.log("ok   the picker posts filelist with the folder");
  p.$("sheet-close").click();
  p.open("Old");
  assert.ok(p.$("sheet-folders").hidden, "no picker without fx");
  console.log("ok   an older agent has no picker");

  // A listing of page 2 of 3 of Pictures: head, pressed chip, Back and Next.
  const files = [{ n: "IMG_1.jpeg", s: 2048, m: 1 }];
  const q = page([{ id: MAC, a: "Mac", o: "macos", s: "authorized", fs: 1, fg: 1, fx: 1, fb: 1, fl: files, fw: { f: "pictures", p: 1, n: 3 } }]);
  await q.tick();
  q.open("Mac");
  assert.equal(q.$("sheet-files-head").textContent, "Pictures on this device");
  const pressed = [...q.$("sheet-folders").querySelectorAll("button")].filter((b) => b.getAttribute("aria-pressed") === "true");
  assert.deepEqual(pressed.map((b) => b.dataset.folder), ["pictures"]);
  assert.ok(!q.$("sheet-files-pages").hidden, "pages shown");
  const nav = [...q.$("sheet-files-pages").querySelectorAll("button")];
  assert.deepEqual(nav.map((b) => b.textContent.trim()), ["Back", "Next"]);
  assert.ok(q.$("sheet-files-pages").textContent.includes("Page 2 of 3"));
  nav[1].click();
  await q.tick();
  assert.deepEqual(q.actions().find((a) => a.op === "filelist"), { v: 2, op: "filelist", dev: MAC, folder: "pictures", page: 2 });
  console.log("ok   a page of a folder has its head and Back and Next");

  // The last page: Next is off. One page: no pager.
  const z = page([{ id: MAC, a: "Mac", o: "macos", s: "authorized", fg: 1, fx: 1, fl: files, fw: { f: "desktop", p: 2, n: 3 } }]);
  await z.tick();
  z.open("Mac");
  const zn = [...z.$("sheet-files-pages").querySelectorAll("button")];
  assert.ok(!zn[0].disabled && zn[1].disabled, "Next off on the last page");
  zn[0].click();
  await z.tick();
  assert.deepEqual(z.actions().find((a) => a.op === "filelist"), { v: 2, op: "filelist", dev: MAC, folder: "desktop", page: 1 });
  const o = page([{ id: MAC, a: "Mac", o: "macos", s: "authorized", fg: 1, fx: 1, fl: [], fw: { f: "documents", p: 0, n: 1 } }]);
  await o.tick();
  o.open("Mac");
  assert.ok(o.$("sheet-files-pages").hidden, "one page: no pager");
  assert.ok(o.$("sheet-files-list").textContent.includes("The Documents folder has no files."));
  console.log("ok   the last page and an empty folder");

  // A Downloads listing without fw reads as before.
  const d = page([{ id: MAC, a: "Mac", o: "macos", s: "authorized", fg: 1, fl: files }]);
  await d.tick();
  d.open("Mac");
  assert.equal(d.$("sheet-files-head").textContent, "Downloads on this device");
  assert.ok(d.$("sheet-files-pages").hidden && d.$("sheet-folders").hidden);
  console.log("ok   an older listing keeps the Downloads head");

  // Azerbaijani names.
  const a = page([{ id: MAC, a: "Mac", o: "macos", s: "authorized", fg: 1, fx: 1, fl: files, fw: { f: "documents", p: 0, n: 2 } }], "az");
  await a.tick();
  a.open("Mac");
  assert.deepEqual([...a.$("sheet-folders").querySelectorAll("button")].map((b) => b.textContent.trim()), ["Downloads", "Masaüstü", "Sənədlər", "Şəkillər"]);
  assert.equal(a.$("sheet-files-head").textContent, "Bu cihazın Sənədlər qovluğu");
  assert.ok(a.$("sheet-files-pages").textContent.includes("Səhifə: 1/2"));
  console.log("ok   Azerbaijani folder names");

  // Bad fw values fall back to Downloads, one page.
  const b = page([{ id: MAC, a: "Mac", o: "macos", s: "authorized", fg: 1, fx: 1, fl: files, fw: { f: "../etc", p: -1, n: "x" } }]);
  await b.tick();
  b.open("Mac");
  assert.equal(b.$("sheet-files-head").textContent, "Downloads on this device");
  assert.ok(b.$("sheet-files-pages").hidden);
  console.log("ok   a bad fw is Downloads, one page");
  process.exit(0);
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
