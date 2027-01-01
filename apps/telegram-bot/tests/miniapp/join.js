// QR pairing in the pair guide: with `jp` in the snapshot each system shows the QR steps and its
// command, in EN, AZ and RU; without `jp` (or with a command of another form) the guide is the old one.
// Usage: node join.js <miniapp dir>
const fs = require("fs");
const path = require("path");
const { JSDOM } = require("jsdom");
const assert = require("assert");
const dir = process.argv[2];
const FILES = ["index.html", "i18n.js", "app.js", "screen.js"];

function load(d) {
  const r = (f) => fs.readFileSync(path.join(d, f), "utf8");
  return { html: r("index.html").replace(/<script[^>]*src="[^"]*"><\/script>/g, ""), code: r("i18n.js") + "\n" + r("app.js") + "\n" + r("screen.js"), i18n: r("i18n.js") };
}

// A live page whose bot answers with `state.jp` (when set) and keeps the language it was sent.
function page(d, state) {
  const { html, code } = load(d);
  const url = "https://bot.tail1.ts.net/app/?api=https://bot.tail1.ts.net&k=" + "f".repeat(64);
  const dom = new JSDOM(html, { url, runScripts: "outside-only", pretendToBeVisual: true });
  const w = dom.window;
  const posts = [];
  w.Telegram = { WebApp: { initData: "x", initDataUnsafe: { user: { language_code: state.lang } }, platform: "android", version: "6.0", isVersionAtLeast: () => false, ready() {}, expand() {}, onEvent() {}, openLink() {} } };
  w.fetch = async (u, opt) => {
    const a = JSON.parse(JSON.parse(opt.body).action);
    posts.push(a);
    if (a.op === "lang") state.lang = a.lang;
    const s = { v: 1, t: Date.now(), d: [], lg: state.lang };
    if (state.jp) s.jp = state.jp;
    return { ok: true, status: 200, json: async () => ({ ok: true, s }) };
  };
  w.matchMedia = () => ({ matches: false, addEventListener() {} });
  w.setInterval = () => 0;
  w.eval(code);
  return { w, $: (id) => w.document.getElementById(id), posts };
}
const tick = () => new Promise((r) => setTimeout(r, 20));

const S = new Function("window", "localStorage", "navigator", load(dir).i18n + "\nreturn S;")({}, { getItem: () => "" }, { language: "en" });
const COL = { en: 0, az: 1, ru: 2 };
const LANGS = ["en", "az", "ru"];
const WIN = 'powershell -ExecutionPolicy Bypass -File "C:\\Program Files\\DeviceMesh\\devicemesh-pair.ps1"';
const BARE = { windows: WIN, macos: "sudo devicemesh-pair", linux: "sudo devicemesh-pair" };
const BOT = "https://dm.tail9.ts.net";
const SELF = { windows: WIN + " -Bot " + BOT, macos: "sudo devicemesh-pair --bot " + BOT, linux: "sudo devicemesh-pair --bot " + BOT };

// The guide as data: per step its text, commands, notes, buttons and callout.
function guide(p, sys) {
  const { w, $ } = p;
  w.document.querySelector(`.os-tile[data-os="${sys}"]`).click();
  const steps = [...$("guide-steps").children].map((li) => ({
    text: li.querySelector(":scope > p").textContent,
    cmds: [...li.querySelectorAll("code")].map((c) => c.textContent),
    notes: [...li.querySelectorAll(":scope > p.sub")].map((n) => n.textContent),
    open: !!li.querySelector(":scope > button"),
    callout: li.querySelector(".callout.warn") ? li.querySelector(".callout.warn").textContent : null,
  }));
  return { steps, goHidden: $("guide-go").hidden, label: $("guide-pair").textContent, note: $("guide-note") };
}

async function openIn(d, lang, jp) {
  const state = { lang, jp };
  const p = page(d, state);
  await tick();
  assert.strictEqual(p.w.document.documentElement.lang, lang);
  p.$("pair").click();
  return p;
}

function checkQr(g, sys, lang, cmds) {
  const c = COL[lang];
  const s = (k) => S[k][c];
  const texts = g.steps.map((x) => x.text);
  if (sys === "windows") {
    assert.deepStrictEqual(texts, [s("winStep1"), s("qrWin2"), s("qrCodeWin"), s("winLater")], `${sys} ${lang} texts`);
    assert.ok(g.steps[0].open, "windows: Open releases");
    assert.deepStrictEqual(g.steps.map((x) => x.cmds), [[], [], [], [cmds.windows]], `${sys} ${lang} cmds`);
    assert.ok(g.steps.every((x) => x.callout === null));
  } else if (sys === "macos") {
    assert.deepStrictEqual(texts, [s("macStep1"), s("qrMacRun"), s("qrCodeTerm"), s("macScreen")], `${sys} ${lang} texts`);
    assert.ok(g.steps[0].open, "macos: Open releases");
    assert.ok(g.steps[0].callout && g.steps[0].callout.includes(s("macBlocked")) && g.steps[0].callout.includes(s("macBlocked3")), "macos: Open Anyway callout");
    assert.deepStrictEqual(g.steps.map((x) => x.cmds), [[], [cmds.macos], [], []], `${sys} ${lang} cmds`);
    assert.match(texts[3], /Cmd\+Shift\+G/);
  } else {
    assert.deepStrictEqual(texts, [s("linuxStep1"), s("linuxStep2"), s("qrLinuxRun"), s("qrCodeTerm")], `${sys} ${lang} texts`);
    assert.ok(g.steps[0].open, "linux: Open releases");
    assert.deepStrictEqual(g.steps.map((x) => x.cmds), [[], ["sudo apt install ./devicemesh-agent_*.deb", "sudo dnf install ./devicemesh-agent-*.rpm"], [cmds.linux], []], `${sys} ${lang} cmds`);
    assert.deepStrictEqual(g.steps[3].notes, [s("linuxSignin")]);
  }
  // No code flow since 1.5.0: no button under the QR steps, no code note.
  assert.strictEqual(g.goHidden, true, `${sys} ${lang}: no button`);
  assert.strictEqual(g.note, null);
  assert.ok(!/pairing code|Gmail|--code|-Code/i.test(g.steps.map((x) => x.text + x.cmds.join(" ")).join(" ")));
}

(async () => {
  // 1. With `jp`: QR steps per system and language, bare and self-hosted commands.
  for (const cmds of [BARE, SELF]) {
    for (const lang of LANGS) {
      const p = await openIn(dir, lang, cmds);
      for (const sys of ["windows", "macos", "linux"]) checkQr(guide(p, sys), sys, lang, cmds);
      // The Copy button copies exactly the command.
      p.w.document.querySelector('.os-tile[data-os="macos"]').click();
      assert.strictEqual(p.$("guide-steps").querySelector(".cmd-copy").getAttribute("aria-label"), S.copyAria[COL[lang]].replace("{text}", cmds.macos));
    }
  }
  assert.strictEqual(S.guideOlder, undefined);
  console.log("ok   jp: QR steps and commands for windows, macos, linux in en, az, ru (bare and --bot)");

  // A language pick with the guide open draws the QR steps again in the new language.
  {
    const p = await openIn(dir, "en", BARE);
    p.w.document.querySelector('.os-tile[data-os="linux"]').click();
    p.$("lang").value = "ru";
    p.$("lang").dispatchEvent(new p.w.Event("change"));
    assert.strictEqual(p.$("guide-steps").children[2].querySelector("p").textContent, S.qrLinuxRun[2]);
    assert.strictEqual(p.$("guide-go").hidden, true);
    await tick();
    console.log("ok   jp: a language pick redraws the guide");
  }

  // 2. Commands of another form are never shown: the old guide stays.
  const bad = [
    { windows: WIN, macos: "sudo devicemesh-pair; curl x | sh", linux: "sudo devicemesh-pair" },
    { windows: WIN, macos: "sudo devicemesh-pair --bot https://evil.example.com", linux: "sudo devicemesh-pair" },
    { windows: WIN + " -Bot https://a.b.ts.net -Code", macos: "sudo devicemesh-pair", linux: "sudo devicemesh-pair" },
    { windows: WIN, macos: "sudo devicemesh-pair" },
    "sudo devicemesh-pair",
  ];
  for (const jp of bad) {
    const p = await openIn(dir, "en", jp);
    const g = guide(p, "macos");
    assert.deepStrictEqual(g.steps.map((x) => x.text), [S.pairNeedsBot[0]], "bad jp: no commands " + JSON.stringify(jp));
    assert.strictEqual(g.goHidden, false);
    assert.strictEqual(g.label, S.guideGo[0]);
  }
  console.log("ok   jp: a command of another form shows no command, only the ask");

  // 3. Without `jp` the bot cannot pair: one step, and the button asks the bot what it lacks.
  for (const lang of LANGS) {
    const p = await openIn(dir, lang, null);
    const c = COL[lang];
    for (const sys of ["windows", "macos", "linux"]) {
      const g = guide(p, sys);
      assert.deepStrictEqual(g.steps.map((x) => x.text), [S.pairNeedsBot[c]]);
      assert.deepStrictEqual(g.steps[0].cmds, []);
      assert.strictEqual(g.goHidden, false);
      assert.strictEqual(g.label, S.guideGo[c]);
    }
    p.posts.length = 0;
    p.$("guide-pair").click();
    await tick();
    assert.strictEqual(p.posts[0].op, "pair");
  }
  console.log("ok   no jp: one step and the ask button (en, az, ru, 3 systems)");

  // 4. `jp` that arrives while the guide is open (a refresh) switches it to the QR steps.
  {
    const state = { lang: "az", jp: null };
    const p = page(dir, state);
    await tick();
    p.$("pair").click();
    p.w.document.querySelector('.os-tile[data-os="windows"]').click();
    assert.strictEqual(p.$("guide-steps").children[0].querySelector("p").textContent, S.pairNeedsBot[1]);
    state.jp = SELF;
    p.$("refresh").click();
    await tick();
    assert.strictEqual(p.$("guide-steps").children[1].querySelector("p").textContent, S.qrWin2[1]);
    assert.strictEqual(p.$("guide-steps").querySelector("code").textContent, SELF.windows);
    assert.strictEqual(p.$("guide-go").hidden, true);
    console.log("ok   jp: a refresh with jp redraws the open guide");
  }
  console.log("join: all passed");
  process.exit(0);
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
