// Drives the screen's Paste text and Copy from device in jsdom: the buttons, the panel, the posts
// to the bot and the device's answers on the stream.
const fs = require("fs");
const path = require("path");
const { JSDOM } = require("jsdom");
const dir = process.argv[2];
let html = fs.readFileSync(path.join(dir, "index.html"), "utf8").replace(/<script[^>]*src="[^"]*"><\/script>/g, "");
const dom = new JSDOM(html, { url: "https://bot.example/app/", runScripts: "outside-only", pretendToBeVisual: true });
const w = dom.window;
const posts = [];
let streamCtl;
w.eval(`var live = true, busy = false, snap = null, API = "https://bot", PAGE_KEY = "f".repeat(64);
  var tg = { initData: "x", BackButton: { show(){}, hide(){} } };
  function $(id) { return document.getElementById(id); }
  function haptic() {} function toast(t) { window.toasts.push(t); } function nativeButtons() {} function at() { return false; }
  function closeSheet() {} async function post() { return { tk: "a".repeat(64) }; }
  window.toasts = [];`);
w.ReadableStream = ReadableStream;
w.TextDecoder = TextDecoder;
w.TextEncoder = TextEncoder;
let refuse = null;
w.fetch = async (url, opt) => {
  const body = JSON.parse(opt.body);
  const action = JSON.parse(body.action);
  if (action.op === "screenstream") {
    const rs = new ReadableStream({ start(c) { streamCtl = c; } });
    return { ok: true, status: 200, body: rs };
  }
  posts.push(action);
  if (refuse && action.op.startsWith("screen") && action.op !== "screenstop") {
    return { ok: false, status: 409, json: async () => ({ ok: false, error: refuse }) };
  }
  return { ok: true, status: 200 };
};
w.createImageBitmap = async () => ({ close() {} });
w.HTMLCanvasElement.prototype.getContext = () => ({ fillRect() {}, drawImage() {} });
w.Element.prototype.setPointerCapture = () => {};
const copied = [];
Object.defineProperty(w, "isSecureContext", { value: true, configurable: true });
Object.defineProperty(w.navigator, "clipboard", { value: { writeText: async (s) => { copied.push(s); } }, configurable: true });
const i18n = fs.readFileSync(path.join(dir, "i18n.js"), "utf8") + "\n";
w.eval(i18n + "setLang('en');\n" + fs.readFileSync(path.join(dir, "screen.js"), "utf8") +
  "\n;window.scr = scr; window.openScreen = openScreen; window.stopScreen = stopScreen; window.setLang = setLang; window.relangScreen = relangScreen;");
const $ = (id) => w.document.getElementById(id);
function frame(kind, body) {
  const b = new Uint8Array(4 + 1 + body.length);
  new DataView(b.buffer).setUint32(0, 1 + body.length);
  b[4] = kind; b.set(body, 5);
  streamCtl.enqueue(b);
}
function size(dw, dh, sw, sh, control) {
  const b = new Uint8Array(9); const v = new DataView(b.buffer);
  v.setUint16(0, dw); v.setUint16(2, dh); v.setUint16(4, sw); v.setUint16(6, sh); b[8] = control ? 1 : 0;
  frame(2, b);
}
const answer = (j) => frame(6, new TextEncoder().encode(JSON.stringify(j)));
const click = (id) => $(id).dispatchEvent(new w.MouseEvent("click", { bubbles: true }));
function typeIn(value) {
  const f = $("screen-text-field");
  f.value = value;
  f.dispatchEvent(new w.Event("input", { bubbles: true }));
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const ops = () => posts.filter((p) => p.op !== "screenwidth").map((p) => p.op);
let fails = 0;
function check(name, got, want) {
  const ok = JSON.stringify(got) === JSON.stringify(want);
  if (!ok) fails++;
  console.log(`${ok ? "ok  " : "FAIL"} ${name}${ok ? "" : `\n     got  ${JSON.stringify(got)}\n     want ${JSON.stringify(want)}`}`);
}

(async () => {
  // --- An agent that knows it (tx 1), control mode.
  await w.openScreen({ id: 7, a: "PC", o: "windows", tx: 1 }, "control");
  await sleep(10);
  size(800, 450, 1600, 900, true);
  await sleep(20);
  check("keys row shows", $("screen-keys").hidden, false);
  check("Paste text shows", [$("screen-paste").hidden, $("screen-paste").textContent], [false, "Paste text"]);
  check("Copy from device shows", [$("screen-copy").hidden, $("screen-copy").textContent], [false, "Copy from device"]);
  check("no panel before a press", $("screen-text").hidden, true);
  check("nothing sent by itself", ops(), []);

  // Paste text: the panel, the counter, the limit, the post.
  click("screen-paste");
  check("panel opens for paste", [$("screen-text").hidden, $("screen-text-title").textContent], [false, "Paste text"]);
  check("send shows, copy hides", [$("screen-text-send").hidden, $("screen-text-copy").hidden], [false, true]);
  check("the field is editable", $("screen-text-field").readOnly, false);
  click("screen-text-send");
  await sleep(10);
  check("an empty text is not sent", [ops(), $("screen-text-note").textContent], [[], "There is no text to send."]);
  const text = "Salam, Əli! Şəhər: Gəncə\r\nüzüm, ögey, çay, ılıq, ğ\nПривет";
  typeIn(text);
  check("counter counts characters", $("screen-text-count").textContent, `${[...text.replace(/\r\n/g, "\n")].length} / 4000`);
  // Keys typed in the field stay in it: no key input goes to the device.
  $("screen-text-field").dispatchEvent(new w.KeyboardEvent("keydown", { bubbles: true, code: "KeyA", key: "a" }));
  await sleep(60);
  check("field keys are not device keys", posts.filter((p) => p.op === "screeninput").length, 0);
  click("screen-text-send");
  await sleep(10);
  const typed = posts.find((p) => p.op === "screentype");
  check("the text goes to the bot, line ends as \\n", typed && [typed.s, typed.tk.length], [text.replace(/\r\n/g, "\n"), 64]);
  check("send waits for the answer", [$("screen-text-send").disabled, $("screen-text-note").textContent], [true, "The device is typing the text…"]);
  answer({ r: "typed" });
  await sleep(20);
  check("typed: panel closes with a notice", [$("screen-text").hidden, w.toasts.at(-1)], [true, "The text was typed on the device."]);

  // The limit: 4000 characters, also for letters outside one UTF-16 unit.
  click("screen-paste");
  typeIn("ğ".repeat(4100));
  check("field cut to 4000 characters", [...$("screen-text-field").value].length, 4000);
  typeIn("😀".repeat(4001));
  check("4000 characters, not UTF-16 units", [...$("screen-text-field").value].length, 4000);
  posts.length = 0;
  click("screen-text-send");
  await sleep(10);
  check("at most 4000 characters sent", [...posts[0].s].length, 4000);
  answer({ r: "unsupported" });
  await sleep(20);
  check("unsupported paste says so", [$("screen-text").hidden, $("screen-text-note").textContent], [false, "This device cannot type a text this way here."]);
  check("send works again", $("screen-text-send").disabled, false);
  click("screen-text-close");
  check("close hides the panel", $("screen-text").hidden, true);

  // Copy from device: one read on the press, the text, the Copy button.
  posts.length = 0;
  click("screen-copy");
  await sleep(10);
  check("copy asks once", ops(), ["screenclip"]);
  check("panel for copy", [$("screen-text-title").textContent, $("screen-text-send").hidden, $("screen-text-field").readOnly], ["Copy from device", true, true]);
  check("copy waits", $("screen-text-note").textContent, "Reading the device's clipboard…");
  answer({ r: "clip", t: "Cihazdan kopyala: ə, ş\nЖ", c: false });
  await sleep(20);
  check("the device's text shows", $("screen-text-field").value, "Cihazdan kopyala: ə, ş\nЖ");
  check("Copy shows", $("screen-text-copy").hidden, false);
  click("screen-text-copy");
  await sleep(10);
  check("Copy writes the phone's clipboard", copied, ["Cihazdan kopyala: ə, ş\nЖ"]);
  check("copied notice", $("screen-text-note").textContent, "Copied.");
  // Without the clipboard API: the text is selected.
  Object.defineProperty(w.navigator, "clipboard", { value: undefined, configurable: true });
  click("screen-text-copy");
  const f = $("screen-text-field");
  check("fallback selects all", [f.selectionStart, f.selectionEnd, $("screen-text-note").textContent], [0, f.value.length, "The text is selected. Copy it with your phone's menu."]);
  // A cut clipboard, an empty one, Wayland, an old helper.
  click("screen-copy");
  answer({ r: "clip", t: "x", c: true });
  await sleep(20);
  check("cut clipboard says so", $("screen-text-note").textContent, "The device's clipboard holds more text. Here are its first 4000 characters.");
  for (const [r, note] of [
    ["empty", "The device's clipboard has no text."],
    ["unsupported", "This device cannot read its clipboard here, for example on Wayland."],
    ["old", "The desktop helper on the device is too old. Send /update to the device, then open the screen again."],
    ["failed", "The device could not do it. Try again."],
  ]) {
    click("screen-copy");
    await sleep(5);
    answer({ r });
    await sleep(20);
    check(`copy: ${r}`, $("screen-text-note").textContent, note);
  }
  // An answer nobody asked for (no panel) changes nothing.
  click("screen-text-close");
  answer({ r: "clip", t: "secret", c: false });
  await sleep(20);
  check("unasked answer ignored", [$("screen-text").hidden, $("screen-text-field").value], [true, ""]);
  // The bot refuses: its reason shows.
  refuse = "the device's agent is older than 1.9.0; send /update to the device first";
  click("screen-copy");
  await sleep(20);
  check("a refusal shows its reason", $("screen-text-note").textContent.includes("send /update"), true);
  refuse = null;
  // Azerbaijani texts.
  w.setLang("az");
  w.relangScreen();
  check("az title", $("screen-text-title").textContent, "Cihazdan kopyala");
  check("az buttons", [$("screen-paste").textContent, $("screen-copy").textContent], ["Mətni yapışdır", "Cihazdan kopyala"]);
  w.setLang("ru");
  check("ru buttons", [$("screen-paste").textContent, $("screen-copy").textContent], ["Вставить текст", "Копировать с устройства"]);
  w.setLang("en");
  w.stopScreen();
  check("stop closes the panel", $("screen-text").hidden, true);

  // --- An older agent (no tx): no buttons, and a press does nothing.
  posts.length = 0;
  await w.openScreen({ id: 8, a: "Old", o: "linux" }, "control");
  await sleep(10);
  size(800, 450, 1600, 900, true);
  await sleep(20);
  check("older agent: no buttons", [$("screen-paste").hidden, $("screen-copy").hidden], [true, true]);
  click("screen-copy");
  await sleep(10);
  check("older agent: nothing sent", ops(), []);
  w.stopScreen();

  // --- View only: the keys row stays hidden, so do the buttons' actions.
  await w.openScreen({ id: 7, a: "PC", o: "windows", tx: 1 }, "view");
  await sleep(10);
  size(800, 450, 1600, 900, false);
  await sleep(20);
  check("view only: keys row hidden", $("screen-keys").hidden, true);
  click("screen-paste");
  check("view only: no panel", $("screen-text").hidden, true);
  w.stopScreen();
  console.log(fails ? `${fails} failed` : "cliptext: all passed");
  process.exit(fails ? 1 : 0);
})().catch((e) => { console.error(e); process.exit(1); });
