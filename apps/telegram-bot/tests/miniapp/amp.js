// A Main Mini App address stored with &amp; still gives the page its key.
const fs = require("fs"), path = require("path"), { JSDOM } = require("jsdom"), assert = require("assert");
const dir = process.argv[2];
const r = (f) => fs.readFileSync(path.join(dir, f), "utf8");
for (const sep of ["&", "&amp;"]) {
  const html = r("index.html").replace(/<script[^>]*src="[^"]*"><\/script>/g, "");
  const url = "https://bot.tail1.ts.net/app/?api=https://bot.tail1.ts.net" + sep + "k=" + "f".repeat(64);
  const dom = new JSDOM(html, { url, runScripts: "outside-only", pretendToBeVisual: true });
  const w = dom.window;
  const app = { initData: "user=x&hash=y", initDataUnsafe: { user: { id: 1, language_code: "en" } }, platform: "web", version: "9.6", isVersionAtLeast: () => true };
  const noop = new Proxy(function () {}, { get: () => noop, apply: () => undefined });
  w.Telegram = { WebApp: new Proxy(app, { get: (t, k) => (k in t ? t[k] : noop) }) };
  w.matchMedia = () => ({ matches: false, addEventListener() {} });
  let key = null;
  w.fetch = async (u, opt) => { key = JSON.parse(opt.body).k || opt.headers; return { ok: true, status: 200, json: async () => ({ ok: true, s: { v: 1, t: 1, d: [] } }) }; };
  w.eval(r("i18n.js") + "\n" + r("app.js"));
  assert.ok(w.document.body.classList.contains("live"), sep + " live");
  const diag = w.document.getElementById("diag") || w.document.body;
  const txt = w.document.body.textContent;
  assert.ok(txt.includes("https://bot.tail1.ts.net/app/?api=https://bot.tail1.ts.net&k=" + "f".repeat(64)), sep + " main url");
  console.log("ok", sep, "keys line:", /query keys/.test(txt));
}
process.exit(0);
