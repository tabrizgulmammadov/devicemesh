// Ready actions with values (agents from 1.11.0). `acx` says for each name whether it asks
// first (`c`) and needs a value without a default (`v`); in live mode `acd` holds the
// description and parameters. An action with parameters opens a form (choice: select, int:
// number with min/max, text: maxlength and the hint as placeholder), defaults filled in; Run
// posts `runaction` with `vals`. `confirm = false` sends without the question. In sendData mode
// an action that needs values is disabled with the chat line, and one whose values all have
// defaults runs by its name with no form. "Recent runs" lists `ah` in live mode. An older bot's
// names only look as before. The "i" help says that the device checks each value.
// Usage: node actionvalues.js <miniapp dir>. A page without values (older main) is skipped.
const fs = require("fs");
const path = require("path");
const { JSDOM } = require("jsdom");
const assert = require("assert");
const dir = process.argv[2];
const r = (f) => fs.readFileSync(path.join(dir, f), "utf8");
if (!r("app.js").includes("acx")) {
  console.log("skip actionvalues.js: this page has no values for ready actions");
  process.exit(0);
}

function page({ live = true, devices, lang = "en", yes = true }) {
  const html = r("index.html").replace(/<script[^>]*src="[^"]*"><\/script>/g, "");
  const url = live ? "https://bot.tail1.ts.net/app/?api=https://bot.tail1.ts.net&k=" + "f".repeat(64) : "https://x.github.io/devicemesh-miniapp/";
  const dom = new JSDOM(html, { url, runScripts: "outside-only", pretendToBeVisual: true });
  const w = dom.window;
  const state = { posts: [], raw: [], data: [], asked: [] };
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
  w.TextEncoder = TextEncoder;
  w.confirm = () => { throw new Error("browser confirm used"); };
  state.snap = { v: 1, t: Date.now(), d: devices, lg: lang };
  w.fetch = async (u, o) => {
    if (o && o.body) {
      state.raw.push(JSON.parse(o.body).action);
      state.posts.push(JSON.parse(JSON.parse(o.body).action));
    }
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
const buttons = (p) => [...p.$("sheet-actions").querySelectorAll(".ops button")];
const find = (p, label) => buttons(p).find((b) => b.textContent.trim() === label);
const runs = (p) => p.state.posts.filter((x) => x.op === "runaction");

const ID = "11111111-1111-4111-8111-111111111111";
const dev = (extra) =>
  Object.assign(
    {
      id: ID, a: "Web", o: "linux", s: "authorized", x: "screen",
      ac: ["ping", "restart-service", "restart-web", "tail-log"],
      acx: [{ c: 0, v: 1 }, { c: 1, v: 1 }, { c: 1, v: 0 }, { c: 0, v: 0 }],
      acd: [
        { p: [{ key: "host", label: "host", kind: "text", max_len: 200, hint: "example.com" }] },
        { d: "Restart one of the web services", p: [{ key: "unit", label: "Service", kind: "choice", values: ["nginx.service", "php-fpm.service"], default: "php-fpm.service" }] },
        { p: [] },
        { p: [{ key: "lines", label: "lines", kind: "int", min: 1, max: 2000, default: 100 }] },
      ],
      ah: [
        { a: "tail-log", t: Date.now() - 60000, d: 1234, o: "exit 0" },
        { a: "ping", t: Date.now() - 120000, d: 61000, o: "stopped at time limit" },
        { a: "restart-service", t: Date.now() - 180000, d: 50, o: "failed: value for unit: not one of the choices" },
      ],
    },
    extra,
  );

(async () => {
  // 1. A form per kind, with the defaults.
  const p = page({ devices: [dev()] });
  await p.tick();
  open(p, "Web");
  find(p, "restart-service").click();
  const form = p.$("sheet-action-form");
  assert.strictEqual(form.hidden, false, "the form opens");
  assert.ok(form.textContent.includes("Values for restart-service") && form.textContent.includes("Restart one of the web services"), form.textContent);
  const sel = form.querySelector("select");
  assert.deepStrictEqual([...sel.options].map((o) => o.value), ["nginx.service", "php-fpm.service"]);
  assert.strictEqual(sel.value, "php-fpm.service", "the default");
  assert.strictEqual(form.querySelector("label").textContent, "Service");
  assert.ok(form.textContent.includes("The device checks each value against its own rules."));
  assert.deepStrictEqual(runs(p), [], "nothing before Run");
  find(p, "tail-log").click();
  const num = p.$("sheet-action-form").querySelector("input");
  assert.deepStrictEqual([num.type, num.min, num.max, num.value], ["number", "1", "2000", "100"]);
  find(p, "ping").click();
  const txt = p.$("sheet-action-form").querySelector("input");
  assert.deepStrictEqual([txt.type, txt.maxLength, txt.placeholder, txt.value], ["text", 200, "example.com", ""]);
  console.log("ok   a form per kind: select, number with min and max, text with maxlength and hint; defaults filled");

  // 2. Run: a question with the values when the action asks first; none for confirm = false.
  find(p, "restart-service").click();
  const run = [...p.$("sheet-action-form").querySelectorAll("button")].find((b) => b.textContent === "Run");
  run.click();
  await p.tick();
  assert.strictEqual(p.state.asked.length, 1);
  assert.ok(p.state.asked[0].includes("restart-service") && p.state.asked[0].includes("unit=php-fpm.service"), p.state.asked[0]);
  assert.deepStrictEqual(runs(p)[0], { v: 2, op: "runaction", dev: ID, act: "restart-service", vals: [{ k: "unit", v: "php-fpm.service" }] });
  open(p, "Web");
  find(p, "ping").click();
  const host = p.$("sheet-action-form").querySelector("input");
  const runPing = () => [...p.$("sheet-action-form").querySelectorAll("button")].find((b) => b.textContent === "Run").click();
  // What the page can see is wrong stays in the page.
  for (const bad of ["", "-rf", "a\tb", "h".repeat(201)]) {
    host.value = bad;
    runPing();
    await p.tick();
    assert.strictEqual(runs(p).length, 1, "not sent: " + JSON.stringify(bad));
    assert.strictEqual(p.$("sheet-action-form").querySelector(".action-form-error").hidden, false);
  }
  host.value = "example.com";
  runPing();
  await p.tick();
  assert.strictEqual(p.state.asked.length, 1, "confirm = false: no question");
  assert.deepStrictEqual(runs(p)[1], { v: 2, op: "runaction", dev: ID, act: "ping", vals: [{ k: "host", v: "example.com" }] });
  open(p, "Web");
  find(p, "tail-log").click();
  const lines = p.$("sheet-action-form").querySelector("input");
  lines.value = "2001";
  [...p.$("sheet-action-form").querySelectorAll("button")].find((b) => b.textContent === "Run").click();
  await p.tick();
  assert.strictEqual(runs(p).length, 2, "out of range stays in the page");
  assert.ok(p.$("sheet-action-form").textContent.includes("lines: a whole number from 1 to 2000."));
  // An action without parameters asks as before.
  find(p, "restart-web").click();
  await p.tick();
  assert.strictEqual(p.state.asked.length, 2);
  assert.deepStrictEqual(runs(p)[2], { v: 2, op: "runaction", dev: ID, act: "restart-web" });
  console.log("ok   Run posts the values; confirm = false sends without the question; bad values stay in the page");

  // 3. Recent runs in live mode, in the owner's words; the description under the buttons.
  open(p, "Web");
  const recent = p.$("sheet-action-runs");
  assert.ok(recent && recent.textContent.includes("Recent runs"), "recent runs");
  const items = [...recent.querySelectorAll("li")].map((li) => li.textContent);
  assert.strictEqual(items.length, 3);
  assert.ok(items[0].includes("tail-log") && items[0].includes("1.2 s") && items[0].includes("exit code 0"), items[0]);
  assert.ok(items[1].includes("stopped at the time limit"), items[1]);
  assert.ok(p.$("sheet-actions").textContent.includes("restart-service: Restart one of the web services"));
  console.log("ok   recent runs with time, duration and outcome; the description under the buttons");

  // 4. sendData: an action that needs values is disabled with the chat line; defaults only run by name.
  const s = page({ live: false, devices: [dev({ acd: undefined, ah: undefined })] });
  await s.tick();
  open(s, "Web");
  assert.strictEqual(find(s, "ping").disabled, true);
  assert.strictEqual(find(s, "restart-service").disabled, true);
  assert.strictEqual(find(s, "tail-log").disabled, false);
  assert.ok(s.$("sheet-actions").textContent.includes("This action needs values: run it with /action in the chat."));
  assert.strictEqual(s.$("sheet-action-runs"), null, "no recent runs without the live page");
  find(s, "tail-log").click();
  await s.tick();
  assert.strictEqual(s.$("sheet-action-form").hidden, true, "no form");
  assert.deepStrictEqual(s.state.data.find((x) => x.op === "runaction"), { v: 2, op: "runaction", dev: ID, act: "tail-log" });
  assert.deepStrictEqual(s.state.asked, [], "confirm = false");
  // Five values of the longest kind fit the 4096 bytes of sendData: the page's action wire.
  const keys = [...Array(5)].map((_, i) => String(i).padEnd(32, "k"));
  const big = page({
    devices: [dev({
      ac: ["a".repeat(32)], acx: [{ c: 0, v: 1 }], ah: undefined,
      acd: [{ p: keys.map((k) => ({ key: k, label: "l".repeat(40), kind: "text", max_len: 200 })) }],
    })],
  });
  await big.tick();
  open(big, "Web");
  find(big, "a".repeat(32)).click();
  for (const input of big.$("sheet-action-form").querySelectorAll("input")) input.value = "v".repeat(200);
  [...big.$("sheet-action-form").querySelectorAll("button")].find((b) => b.textContent === "Run").click();
  await big.tick();
  const wire = big.state.raw.find((x) => x.includes("runaction"));
  assert.ok(wire && Buffer.byteLength(wire) <= 4096, String(wire && Buffer.byteLength(wire)));
  assert.strictEqual(JSON.parse(wire).vals.length, 5);
  for (const [lang, line] of [
    ["az", "Bu əməliyyat dəyər istəyir: söhbətdə /action ilə işə salın."],
    ["ru", "Этому действию нужны значения: запустите его командой /action в чате."],
  ]) {
    const z = page({ live: false, lang, devices: [dev({ acd: undefined, ah: undefined })] });
    await z.tick();
    open(z, "Web");
    assert.ok(z.$("sheet-actions").textContent.includes(line), lang);
  }
  console.log("ok   sendData: values-only actions disabled with the chat line; defaults run by name; 5 values fit 4096 bytes");

  // 5. An older agent (names only): as before, each asks first and posts the name.
  const o = page({ devices: [{ id: ID, a: "Web", o: "linux", s: "authorized", x: "screen", ac: ["restart-web"] }] });
  await o.tick();
  open(o, "Web");
  assert.deepStrictEqual(buttons(o).map((b) => [b.textContent.trim(), b.disabled]), [["restart-web", false], ["Ask the device again", false]]);
  find(o, "restart-web").click();
  await o.tick();
  assert.strictEqual(o.$("sheet-action-form").hidden, true);
  assert.strictEqual(o.state.asked.length, 1);
  assert.deepStrictEqual(runs(o), [{ v: 2, op: "runaction", dev: ID, act: "restart-web" }]);
  assert.strictEqual(o.$("sheet-action-runs"), null);
  console.log("ok   an older agent's names look and act as before");

  // 6. The i help says that the device checks each value.
  o.$("sheet-actions-info").click();
  assert.ok(o.$("sheet-actions-help").textContent.includes("An action can also ask for values, and the device checks each value against its own rules."));
  console.log("ok   the i help names values");
  console.log("actionvalues: all passed");
  process.exit(0);
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
