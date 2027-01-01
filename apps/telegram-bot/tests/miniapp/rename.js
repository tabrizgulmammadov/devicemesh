// Rename and Group in the device card's More menu: an in-page field (no browser prompt) sends
// the rename and group actions with `name` and `label`; the list shows devices under their group.
const fs = require("fs");
const path = require("path");
const { JSDOM } = require("jsdom");
const assert = require("assert");
const dir = process.argv[2];
const html = fs.readFileSync(path.join(dir, "index.html"), "utf8").replace(/<script[^>]*src="[^"]*"><\/script>/g, "");
const url = "https://bot.tail1.ts.net/app/?api=https://bot.tail1.ts.net&k=" + "f".repeat(64);
const dom = new JSDOM(html, { url, runScripts: "outside-only", pretendToBeVisual: true });
const w = dom.window;
const posts = [];
const list = [
  { id: "7e067ffb-b0ee-4fab-b62a-638bc17cdf6c", a: "DESKTOP-4FJ2", s: "authorized", o: "windows", x: "screen", w: Date.now() },
  { id: "0b9f9d3e-0a4f-4c1e-9b7e-2f6c1d1e9a01", a: "laptop", s: "authorized", o: "linux", x: "screen", w: Date.now(), g: "Ev" },
];
const btn = { setParams() {}, hide() {}, show() {}, onClick() {}, isVisible: false };
const app = {
  initData: "x", platform: "android", version: "7.10", isVersionAtLeast: () => true,
  ready() {}, expand() {}, onEvent() {}, openLink() {}, MainButton: btn, SecondaryButton: btn,
  HapticFeedback: { impactOccurred() {}, notificationOccurred() {} },
  showConfirm() { throw new Error("rename must not ask"); },
};
const noop = new Proxy(function () {}, { get: () => noop, apply: () => undefined });
w.Telegram = { WebApp: new Proxy(app, { get: (t, k) => (k in t ? t[k] : noop) }) };
w.confirm = () => { throw new Error("browser confirm used"); };
w.prompt = () => { throw new Error("browser prompt used"); };
w.fetch = async (u, opt) => {
  const a = JSON.parse(JSON.parse(opt.body).action);
  posts.push(a);
  const j = { ok: true, s: { v: 1, t: Date.now(), d: list, lg: "en" } };
  if (a.op === "rename" || a.op === "group") j.text = "done";
  return { ok: true, status: 200, json: async () => j };
};
w.matchMedia = () => ({ matches: false, addEventListener() {} });
w.setInterval = () => 0;
w.eval(fs.readFileSync(path.join(dir, "i18n.js"), "utf8") + "\n" + fs.readFileSync(path.join(dir, "app.js"), "utf8"));
const tick = () => new Promise((r) => setTimeout(r, 20));
const $ = (id) => w.document.getElementById(id);
const items = () => [...w.document.querySelectorAll("#devices > li")];
function openCard(name) {
  const li = items().find((l) => l.querySelector(".name") && l.querySelector(".name").textContent === name);
  assert.ok(li, "card " + name);
  li.querySelector("button").click();
}
function more(label) {
  const b = [...w.document.querySelectorAll("#sheet .more-ops-list button")].find((x) => x.textContent === label);
  assert.ok(b, label + " in More");
  b.click();
}
function submit(text) {
  $("sheet-edit-input").value = text;
  $("sheet-edit").dispatchEvent(new w.Event("submit", { cancelable: true, bubbles: true }));
}
(async () => {
  await tick();
  // The group comes first, under its label; the device without one last, under "No group".
  const shown = items().map((l) => (l.classList.contains("list-group") ? "# " + l.textContent : l.querySelector(".name").textContent));
  assert.deepStrictEqual(shown, ["# Ev", "laptop", "# No group", "DESKTOP-4FJ2"]);

  openCard("DESKTOP-4FJ2");
  await tick();
  assert.ok($("sheet-edit").hidden, "field hidden until Rename");
  more("Rename");
  assert.ok(!$("sheet-edit").hidden, "field shown");
  assert.strictEqual($("sheet-edit-input").value, "DESKTOP-4FJ2");
  assert.strictEqual($("sheet-edit-input").maxLength, 32);
  assert.ok($("sheet-edit-label").textContent.includes("DESKTOP-4FJ2"));
  submit("  Office PC ");
  await tick();
  let sent = posts.filter((p) => p.op === "rename");
  assert.deepStrictEqual(sent, [{ v: 2, op: "rename", dev: list[0].id, name: "Office PC" }]);

  // Group: prefilled with the label, 16 characters at most; empty clears.
  openCard("laptop");
  await tick();
  more("Group");
  assert.strictEqual($("sheet-edit-input").value, "Ev");
  assert.strictEqual($("sheet-edit-input").maxLength, 16);
  submit("İş");
  await tick();
  openCard("laptop");
  await tick();
  more("Group");
  submit("");
  await tick();
  sent = posts.filter((p) => p.op === "group");
  assert.deepStrictEqual(sent, [
    { v: 2, op: "group", dev: list[1].id, label: "İş" },
    { v: 2, op: "group", dev: list[1].id, label: "" },
  ]);

  // Cancel sends nothing.
  openCard("laptop");
  await tick();
  more("Rename");
  $("sheet-edit-cancel").click();
  assert.ok($("sheet-edit").hidden);
  assert.strictEqual(posts.filter((p) => p.op === "rename").length, 1);
  console.log("rename ok");
  process.exit(0);
})().catch((e) => { console.error("FAIL", e.message); process.exit(1); });
