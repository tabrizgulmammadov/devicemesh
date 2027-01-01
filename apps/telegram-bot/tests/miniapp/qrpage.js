// The page that a device's QR opens (start_param j+token): code, wrong code, paired; setup first
// for a new account; a page that cannot act says so.
const fs = require("fs");
const path = require("path");
const { JSDOM } = require("jsdom");
const assert = require("assert");
const dir = process.argv[2];
const r = (f) => fs.readFileSync(path.join(dir, f), "utf8");
const TOKEN = "j" + "A".repeat(22);

function page({ live = true, param = TOKEN, answers, lang = "en" }) {
  const html = r("index.html").replace(/<script[^>]*src="[^"]*"><\/script>/g, "");
  const url = live ? "https://bot.tail1.ts.net/app/?api=https://bot.tail1.ts.net&k=" + "f".repeat(64) : "https://x.github.io/devicemesh-miniapp/";
  const dom = new JSDOM(html, { url, runScripts: "outside-only", pretendToBeVisual: true });
  const w = dom.window;
  const posts = [];
  const timers = [];
  const haptics = [];
  const closes = [];
  const app = {
    initData: "user=x&hash=y", initDataUnsafe: { start_param: param, user: { id: 1, language_code: lang } }, platform: "ios", version: "8.0",
    isVersionAtLeast: () => true, HapticFeedback: { impactOccurred() {}, notificationOccurred(k) { haptics.push(k); } },
    close() { closes.push(Date.now()); },
    MainButton: { setParams() {}, hide() {}, show() {}, onClick() {} }, SecondaryButton: { setParams() {}, hide() {}, show() {}, onClick() {} },
  };
  const noop = new Proxy(function () {}, { get: () => noop, apply: () => undefined });
  w.Telegram = { WebApp: new Proxy(app, { get: (t, k) => (k in t ? t[k] : noop) }) };
  w.matchMedia = () => ({ matches: false, addEventListener() {} });
  w.setInterval = (f, ms) => { timers.push({ f, ms }); return timers.length; };
  w.clearInterval = (id) => { if (timers[id - 1]) timers[id - 1].dead = true; };
  w.fetch = async (u, opt) => {
    const a = JSON.parse(JSON.parse(opt.body).action);
    posts.push(a.op);
    let j = { ok: true, s: { v: 1, t: Date.now(), d: [] } };
    if (a.op === "join") j = answers.shift() || j;
    return { ok: true, status: 200, json: async () => j };
  };
  w.eval(r("i18n.js") + "\n" + r("app.js"));
  const $ = (id) => w.document.getElementById(id);
  const tick = () => new Promise((res) => setTimeout(res, 20));
  const joinPoll = () => timers.find((t) => t.ms === 2000);
  return { w, $, tick, posts, joinPoll, haptics, closes };
}

(async () => {
  // Code, a wrong code, then paired.
  const code = (extra) => ({ ok: true, s: { v: 1, t: Date.now(), d: [] }, join: Object.assign({ st: "code", code: "482913", a: "Temirs-Mac-mini", o: "macos", wrong: 0, left: 5, end: Date.now() + 600000 }, extra) });
  let p = page({ answers: [code(), code({ wrong: 1, left: 4 }), { ok: true, s: { v: 1, t: 1, d: [{ id: "1", a: "Temirs-Mac-mini", s: "authorized", o: "macos" }] }, join: { st: "done", a: "Temirs-Mac-mini" } }] });
  await p.tick();
  assert.strictEqual(p.$("join").hidden, false, "panel shows");
  assert.strictEqual(p.$("join-code").textContent, "482 913");
  assert.match(p.$("join-title").textContent, /Temirs-Mac-mini · macos/);
  assert.match(p.$("join-status").textContent, /Waiting for the code/);
  assert.ok(p.joinPoll(), "polls every 2 s");
  p.joinPoll().f();
  await p.tick();
  assert.match(p.$("join-status").textContent, /wrong\. 4 tries left/);
  p.joinPoll().f();
  await p.tick();
  assert.strictEqual(p.$("join-title").textContent, "Temirs-Mac-mini is paired");
  assert.strictEqual(p.$("join-code").textContent, "");
  assert.ok(p.joinPoll().dead, "polling stopped");
  assert.ok(p.haptics.includes("success"));
  assert.strictEqual(p.$("join-close").hidden, false);
  assert.strictEqual(p.w.document.querySelectorAll("#devices li").length, 1, "list refreshed");
  assert.match(p.$("join-status").textContent, /closes in 2 seconds/);
  assert.strictEqual(p.closes.length, 0, "not closed at once");
  await new Promise((res) => setTimeout(res, 2100));
  assert.strictEqual(p.closes.length, 1, "closed after 2 s");
  p.$("join-close").click();
  assert.strictEqual(p.$("join").hidden, true);
  console.log("ok   code, wrong, done, closes after 2 s");

  // A page opened on a join that is already done: says so, and does not close itself.
  p = page({ answers: [{ ok: true, join: { st: "done", a: "Temirs-Mac-mini" } }] });
  await p.tick();
  assert.strictEqual(p.$("join-title").textContent, "Temirs-Mac-mini is paired");
  assert.doesNotMatch(p.$("join-status").textContent, /closes/);
  await new Promise((res) => setTimeout(res, 2100));
  assert.strictEqual(p.closes.length, 0, "an old done does not close");
  console.log("ok   done on open: no close");

  // AZ text.
  p = page({ lang: "az", answers: [code(), { ok: true, join: { st: "done", a: "Mac" } }] });
  await p.tick();
  p.joinPoll().f();
  await p.tick();
  assert.match(p.$("join-status").textContent, /2 saniyəyə bağlanır/);
  console.log("ok   closing text (az)");

  // A new account: the setup form with the panel above it; then the code.
  p = page({ lang: "az", answers: [{ ok: true, setup: { open: true }, join: { st: "setup" } }, code()] });
  await p.tick();
  assert.ok(p.w.document.body.classList.contains("needs-setup"));
  assert.strictEqual(p.$("setup").hidden, false);
  assert.match(p.$("join-status").textContent, /quraşdırın/);
  const style = p.w.getComputedStyle(p.$("join"));
  assert.notStrictEqual(style.display, "none", "panel visible in setup mode (css not loaded in jsdom: hidden attr only)");
  p.joinPoll().f();
  await p.tick();
  assert.strictEqual(p.$("join-code").textContent, "482 913");
  assert.ok(!p.w.document.body.classList.contains("needs-setup"), "setup hidden after it is done");
  console.log("ok   setup first, then code (az)");

  // Refused (no relay), taken, gone.
  for (const [ans, re] of [
    [{ st: "refused", why: "this bot has no relay, so a device cannot reach it" }, /has no relay/],
    [{ st: "refused", why: "too many wrong codes; run devicemesh-pair again" }, /Too many wrong/],
    [{ st: "taken" }, /Another Telegram account/],
    [{ st: "gone" }, /expired/],
  ]) {
    p = page({ answers: [{ ok: true, join: ans }] });
    await p.tick();
    assert.match(p.$("join-status").textContent, re);
    assert.ok(p.joinPoll().dead);
  }
  // An expired join that still says code.
  p = page({ answers: [code({ end: Date.now() - 1 })] });
  await p.tick();
  assert.match(p.$("join-status").textContent, /expired/);
  console.log("ok   refused, taken, gone, expired");

  // The Pages copy cannot act: it says what to do, and asks nothing.
  p = page({ live: false, answers: [] });
  await p.tick();
  assert.match(p.$("join-status").textContent, /cannot show the code/);
  assert.ok(!p.posts.includes("join"));
  // No start_param: no panel, no join request.
  p = page({ param: null, answers: [] });
  await p.tick();
  assert.strictEqual(p.$("join").hidden, true);
  assert.ok(!p.posts.includes("join"));
  // A start_param that is not a join token.
  p = page({ param: "jshort", answers: [] });
  await p.tick();
  assert.strictEqual(p.$("join").hidden, true);
  console.log("ok   no live page, no or other start_param");
  process.exit(0);
})().catch((e) => { console.error("FAIL", e.message); process.exit(1); });
