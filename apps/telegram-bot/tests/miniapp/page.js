// The whole page (app.js + screen.js) with a fake Telegram bridge and a fake live bot:
// theme, first load (skeleton, error, retry), the list, the sheet and the screen view's new parts.
const fs = require("fs");
const path = require("path");
const { JSDOM } = require("jsdom");

const NOW = Date.now();
const SNAP = {
  v: 1,
  t: NOW,
  d: [
    { id: "a1", a: "studio-mac", s: "authorized", o: "macos", x: "screen", w: NOW - 60000, l: { op: "status", r: "ok", t: NOW - 60000 }, u: "0.1.18" },
    { id: "b2", a: "nas-box", s: "authorized", o: "linux", x: "no screen", w: NOW - 2 * 86400000, l: { op: "publicip", r: "unreachable", t: NOW - 3600000 } },
    { id: "c3", a: "new-laptop", s: "pending", o: "windows", f: "ab12-cd34-ef56-7890", w: NOW - 120000 },
    { id: "d4", a: "old-pc", s: "revoked", o: "windows" },
  ],
};

function page(dir, opt) {
  const html = fs.readFileSync(path.join(dir, "index.html"), "utf8").replace(/<script[^>]*src="[^"]*"><\/script>/g, "");
  const dom = new JSDOM(html, { url: "https://owner.github.io/devicemesh-miniapp/?api=https://home.tail1234.ts.net&k=" + "f".repeat(64), runScripts: "outside-only", pretendToBeVisual: true });
  const w = dom.window;
  const calls = [];
  const events = {};
  const btn = () => ({ setParams() {}, hide() {}, show() {}, onClick() {} });
  w.Telegram = {
    WebApp: {
      platform: "ios", version: "8.0", initData: "query_id=x", colorScheme: opt.scheme || "light",
      isVersionAtLeast: (v) => {
        const [a, b = 0] = v.split(".").map(Number);
        return a < 8 || (a === 8 && b <= 0);
      },
      onEvent: (n, f) => ((events[n] = events[n] || []).push(f)),
      ready() {}, expand() {}, close() {}, sendData() {}, openLink() {},
      setHeaderColor: (c) => calls.push(["header", c]),
      setBackgroundColor: (c) => calls.push(["background", c]),
      setBottomBarColor: (c) => calls.push(["bottom", c]),
      BackButton: { show() {}, hide() {}, onClick() {} },
      MainButton: btn(), SecondaryButton: btn(),
      HapticFeedback: { impactOccurred() {}, notificationOccurred() {} },
      showConfirm: (t, cb) => (opt.confirm ? opt.confirm(t, cb) : cb(true)),
      checkHomeScreenStatus: (cb) => cb("unknown"),
      disableVerticalSwipes() {}, enableVerticalSwipes() {}, enableClosingConfirmation() {}, disableClosingConfirmation() {},
    },
  };
  w.innerWidth = opt.width || 375;
  w.innerHeight = opt.height || 667;
  w.ReadableStream = ReadableStream;
  w.TextDecoder = TextDecoder;
  w.TextEncoder = TextEncoder;
  w.HTMLCanvasElement.prototype.getContext = () => ({ fillRect() {}, drawImage() {} });
  w.Element.prototype.setPointerCapture = () => {};
  w.createImageBitmap = async () => ({ close() {} });
  // The bot: answers per op from opt.bot(op), which returns a Promise of a JSON body or throws.
  const posted = [];
  let streamCtl = null;
  w.fetch = async (url, o) => {
    const action = JSON.parse(JSON.parse(o.body).action);
    posted.push(action.op);
    if (action.op === "screenstream") {
      const rs = new ReadableStream({ start(c) { streamCtl = c; } });
      return { ok: true, status: 200, body: rs };
    }
    const j = action.op === "screen" ? { ok: true, tk: "a".repeat(64) } : await opt.bot(action.op, action);
    return { ok: j.ok !== false, status: j.ok === false ? 502 : 200, json: async () => j };
  };
  const i18n = fs.existsSync(path.join(dir, "i18n.js")) ? fs.readFileSync(path.join(dir, "i18n.js"), "utf8") + "\n" : "";
  w.eval(i18n + fs.readFileSync(path.join(dir, "app.js"), "utf8") + "\n" + fs.readFileSync(path.join(dir, "screen.js"), "utf8") +
    "\n;window.scr = scr; window.openSheet = openSheet; window.streamWidth = streamWidth;");
  const frame = (kind, body) => {
    const b = new Uint8Array(4 + 1 + body.length);
    new DataView(b.buffer).setUint32(0, 1 + body.length);
    b[4] = kind; b.set(body, 5);
    streamCtl.enqueue(b);
  };
  return { w, d: w.document, calls, events, posted, frame };
}

// Shown: the element and every ancestor without the hidden attribute.
const shown = (d, id) => {
  for (let n = d.getElementById(id); n && n.nodeType === 1; n = n.parentElement) if (n.hidden) return false;
  return true;
};

module.exports = async function run(dir, check, sleep) {
  // --- Theme from Telegram, and themeChanged.
  {
    let answer;
    const p = page(dir, { scheme: "dark", bot: () => new Promise((r) => { answer = r; }) });
    check("page: data-scheme from tg.colorScheme", p.d.documentElement.dataset.scheme, "dark");
    p.w.Telegram.WebApp.colorScheme = "light";
    p.events.themeChanged.forEach((f) => f());
    check("page: themeChanged updates data-scheme", p.d.documentElement.dataset.scheme, "light");

    // --- Live first load without a snapshot: placeholder rows and a Loading chip.
    check("page: loading shows the skeleton", [p.d.body.classList.contains("loading"), shown(p.d, "skeleton")], [true, true]);
    check("page: loading chip", [p.d.getElementById("fresh").textContent, p.d.getElementById("fresh").className], ["Loading…", "chip loading"]);
    check("page: no error panel while loading", shown(p.d, "load-error"), false);
    answer({ ok: true, s: SNAP });
    await sleep(20);
    check("page: list loaded, skeleton gone", [p.d.body.classList.contains("loading"), shown(p.d, "skeleton"), p.d.querySelectorAll("#devices > li").length], [false, false, 3]);
    check("page: chip says updated", p.d.getElementById("fresh").className, "chip fresh");

    // --- The list.
    check("page: no filter tabs, a banner for the waiting device", [p.d.querySelector(".stat"), shown(p.d, "pending"), p.d.getElementById("pending-title").textContent, p.d.getElementById("pending-go").textContent], [null, true, "1 device waits for approval", "View"]);
    check("page: an older bot's revoked device is not listed", [...p.d.querySelectorAll("#devices .name")].some((n) => n.textContent === "old-pc"), false);
    const cards = [...p.d.querySelectorAll("#devices > li")];
    check("page: pending card first", cards[0].querySelector(".name").textContent, "new-laptop");
    check("page: pending quick buttons", [...cards[0].querySelectorAll(".quick .btn")].map((b) => [b.textContent, b.className]), [["Reject", "btn danger"], ["Approve", "btn primary"]]);
    const mac = cards.find((c) => c.querySelector(".name").textContent === "studio-mac");
    const nas = cards.find((c) => c.querySelector(".name").textContent === "nas-box");
    check("page: E1 View/Control on a live device with a screen", [...mac.querySelectorAll(".quick .btn")].map((b) => b.textContent), ["View", "Control"]);
    check("page: no quick row for a device with no screen", nas.querySelector(".quick"), null);
    check("page: presence, not a pill, on an approved device", [mac.querySelector(".meta .pill"), mac.querySelector(".meta .presence.online").textContent, mac.querySelector(".meta .rest").textContent], [null, "Online", "macOS · screen"]);
    check("page: seen over a day ago is stale", [!!nas.querySelector(".meta .stale"), !!mac.querySelector(".meta .stale"), nas.querySelector(".meta .presence").textContent.startsWith("seen ")], [true, false, true]);
    check("page: the pending device keeps its pill", cards[0].querySelector(".meta .pill.pending").textContent, "Pending");
    // A poll with the same devices keeps the cards (focus, scroll); a change draws them again.
    {
      const before = p.d.querySelector("#devices > li");
      p.d.getElementById("refresh").click();
      answer({ ok: true, s: { ...SNAP, t: NOW + 5000 } });
      await sleep(20);
      check("page: same list keeps the cards", p.d.querySelector("#devices > li") === before, true);
      p.d.getElementById("refresh").click();
      answer({ ok: true, s: { ...SNAP, t: NOW + 9000, d: SNAP.d.map((x) => (x.id === "a1" ? { ...x, a: "studio-mac2" } : x)) } });
      await sleep(20);
      check("page: a changed list is drawn again", [p.d.querySelector("#devices > li") === before, [...p.d.querySelectorAll("#devices .name")].map((n) => n.textContent).includes("studio-mac2")], [false, true]);
      p.d.getElementById("refresh").click();
      answer({ ok: true, s: SNAP });
      await sleep(20);
    }
    check("page: last line icons", [mac.querySelector(".last svg use").getAttribute("href"), nas.querySelector(".last svg use").getAttribute("href"), nas.querySelector(".last svg").classList.contains("r-bad")], ["#i-check", "#i-alert", true]);

    // --- The sheet: section titles, emphasis classes, the desk above the checks.
    p.w.openSheet(SNAP.d[0]);
    check("page: sheet subtitle has the presence", p.d.querySelector("#sheet-sub .presence.online").textContent, "Online");
    check("page: an approved card has tabs, no files here: Checks first", [shown(p.d, "sheet-tabs"), shown(p.d, "tab-files"), p.d.getElementById("tab-checks").getAttribute("aria-selected"), shown(p.d, "panel-checks"), shown(p.d, "panel-power")], [true, false, "true", true, false]);
    check("page: the update line over the tabs", [shown(p.d, "sheet-update"), p.d.getElementById("sheet-update-go").textContent, p.d.querySelector("#sheet-ops .op-update")], [true, "Update to 0.1.18", null]);
    const order = [...p.d.getElementById("sheet").children].map((c) => c.id).filter((x) => ["sheet-desk", "sheet-update", "sheet-tabs", "panel-files", "panel-checks", "panel-power"].includes(x));
    check("page: remote desktop and the update line above the tabs", order, ["sheet-desk", "sheet-update", "sheet-tabs", "panel-files", "panel-checks", "panel-power"]);
    check("page: one primary row, View screen first", [...p.d.querySelectorAll("#sheet-desk-ops .op")].map((b) => b.textContent), ["View screen", "Control"]);
    check("page: the Mac note waits for a screen with no picture", shown(p.d, "sheet-desk-mac"), false);
    p.d.getElementById("tab-power").click();
    check("page: Power tab shows its panel only", [shown(p.d, "panel-power"), shown(p.d, "panel-checks"), p.d.getElementById("tab-power").tabIndex], [true, false, 0]);
    p.w.openSheet(SNAP.d[1]);
    check("page: the last tab stays for the next card", shown(p.d, "panel-power"), true);
    p.d.getElementById("tab-checks").click();
    p.w.openSheet(SNAP.d[2]);
    check("page: pending sheet: no tabs, facts, Approve and Reject together", [shown(p.d, "sheet-tabs"), shown(p.d, "panel-checks"), shown(p.d, "panel-power"), shown(p.d, "panel-files"), p.d.querySelector("#sheet-ops .op").className, p.d.querySelector("#sheet-danger .btn").textContent], [false, true, true, false, "op op-primary", "Reject"]);
    check("page: pending fingerprint", p.d.querySelector("#sheet-facts dd.fingerprint").textContent, "ab12-cd34-ef56-7890");
    p.d.getElementById("sheet-close").click();

    // --- Screen view: mode chip, header colors, the dock, the consent note.
    p.calls.length = 0;
    mac.querySelectorAll(".quick .btn")[0].click(); // E1 View
    await sleep(20);
    check("page: E1 View opens the screen", [shown(p.d, "screen"), p.d.getElementById("screen").dataset.mode, p.d.getElementById("screen-mode").textContent], [true, "view", "View only"]);
    check("page: mode chip class", p.d.getElementById("screen-mode").className, "screen-chip");
    check("page: header and bottom bar take the console color", p.calls, [["header", "#0b0d10"], ["bottom", "#0b0d10"]]);
    const dock = p.d.querySelector(".screen-dock");
    check("page: zoom and monitors live in the dock", [dock.contains(p.d.getElementById("screen-zoom")), dock.contains(p.d.getElementById("screen-monitor")), p.d.querySelector(".screen-top").contains(p.d.getElementById("screen-zoom"))], [true, true, false]);
    check("page: canvas still a direct child of the stage", p.d.getElementById("screen-canvas").parentElement.className, "screen-stage");
    check("page: wait note not at once", shown(p.d, "screen-wait-note"), false);
    await sleep(4200);
    check("page: wait note after 4 s with no picture", shown(p.d, "screen-wait-note"), true);
    // The first JPEG patch: the note goes with the status.
    const patch = new Uint8Array(8 + 2);
    p.frame(3, patch);
    await sleep(30);
    check("page: first picture hides status and note", [shown(p.d, "screen-status"), shown(p.d, "screen-wait-note")], [false, false]);
    await sleep(1050);
    check("page: rate shows bytes a second after a picture", [shown(p.d, "screen-rate"), /KB\/s$/.test(p.d.getElementById("screen-rate").textContent)], [true, true]);
    await sleep(1050);
    check("page: rate says no changes when nothing came", p.d.getElementById("screen-rate").textContent, "no changes");
    // Ended: the status turns bad, no note.
    p.frame(1, new Uint8Array([2, ...new TextEncoder().encode("The person at the device pressed Deny.")]));
    await sleep(20);
    await sleep(1050);
    check("page: rate goes when the stream ends", shown(p.d, "screen-rate"), false);
    check("page: ended status is bad", [p.d.getElementById("screen-status").className.trim(), shown(p.d, "screen-retry")], ["screen-status bad", true]);
    p.calls.length = 0;
    p.d.getElementById("screen-stop").click();
    check("page: stop restores Telegram's colors", p.calls, [["header", "secondary_bg_color"], ["bottom", "secondary_bg_color"]]);

    // Control from the card asks first, then opens in control mode.
    mac.querySelectorAll(".quick .btn")[1].click();
    await sleep(20);
    check("page: E1 Control opens control mode", [p.d.getElementById("screen").dataset.mode, p.d.getElementById("screen-mode").textContent], ["control", "Control"]);
    // Closed while waiting: the next session does not start with the note up.
    await sleep(4200);
    check("page: control wait note shows", shown(p.d, "screen-wait-note"), true);
    p.d.getElementById("screen-stop").click();
    check("page: closing hides the wait note", p.d.getElementById("screen-wait-note").hidden, true);
  }

  // --- First load fails: the error panel; Try again; then Refresh also clears it.
  {
    let mode = "fail";
    const p = page(dir, { bot: async () => (mode === "fail" ? { ok: false, error: "the bot did not answer" } : { ok: true, s: SNAP }) });
    await sleep(20);
    check("page: failed load shows the error panel", [p.d.body.classList.contains("load-failed"), shown(p.d, "load-error"), shown(p.d, "skeleton")], [true, true, false]);
    check("page: error text", p.d.getElementById("load-error-text").textContent, "the bot did not answer. Check that the bot is running and that its live link is on.");
    check("page: chip after failure", p.d.getElementById("fresh").textContent, "No data");
    p.d.getElementById("load-error-retry").click();
    check("page: retry shows the skeleton again", [p.d.body.classList.contains("loading"), shown(p.d, "skeleton"), shown(p.d, "load-error")], [true, true, false]);
    await sleep(20);
    check("page: retry fails again", shown(p.d, "load-error"), true);
    mode = "ok";
    p.d.getElementById("load-error-retry").click();
    await sleep(20);
    check("page: retry succeeds", [p.d.body.classList.contains("load-failed"), shown(p.d, "load-error"), p.d.querySelectorAll("#devices > li").length], [false, false, 3]);
  }
  {
    let mode = "fail";
    const p = page(dir, { bot: async () => (mode === "fail" ? { ok: false, error: "down" } : { ok: true, s: SNAP }) });
    await sleep(20);
    mode = "ok";
    p.d.getElementById("refresh").click(); // the in-page bar's Refresh (send devices)
    await sleep(20);
    check("page: Refresh after a failed load clears the error", [p.d.body.classList.contains("load-failed"), shown(p.d, "load-error"), p.d.querySelectorAll("#devices > li").length], [false, false, 3]);
  }

  // --- Delete: the warning says the device leaves the bot and how to pair it again; Yes sends
  // the action (wire name "revoke", which every bot knows); No sends nothing.
  {
    const asked = [];
    const acts = [];
    let yes = false;
    const p = page(dir, {
      confirm: (t, cb) => { asked.push(t); cb(yes); },
      bot: async (op, a) => {
        if (op !== "revoke") return { ok: true, s: SNAP };
        acts.push(a);
        return { ok: true, text: "Deleted studio-mac from the bot.", s: { ...SNAP, d: SNAP.d.filter((x) => x.id !== a.dev) } };
      },
    });
    await sleep(20);
    p.w.openSheet(SNAP.d[0]);
    const del = [...p.d.querySelectorAll("#sheet-danger .btn")].find((b) => b.textContent === "Delete");
    check("page: an approved device has Delete, not Revoke", [!!del, [...p.d.querySelectorAll("#sheet-danger .btn")].some((b) => b.textContent === "Revoke")], [true, false]);
    del.click();
    await sleep(20);
    check("page: delete asks first", asked.length, 1);
    check("page: the delete warning", [asked[0].startsWith("Delete studio-mac from the bot?"), asked[0].includes("devicemesh-pair --reset"), asked[0].includes("run devicemesh-pair on it"), asked[0].includes("full command"), asked[0].length <= 256], [true, true, true, true, true]);
    check("page: No sends nothing", acts.length, 0);
    yes = true;
    p.w.openSheet(SNAP.d[0]);
    [...p.d.querySelectorAll("#sheet-danger .btn")].find((b) => b.textContent === "Delete").click();
    await sleep(20);
    check("page: Yes sends the delete", acts.map((a) => [a.op, a.dev]), [["revoke", "a1"]]);
    check("page: the deleted device leaves the list", [...p.d.querySelectorAll("#devices .name")].map((n) => n.textContent).includes("studio-mac"), false);
    check("page: the bot's answer shows", p.d.getElementById("toast").textContent, "Deleted studio-mac from the bot.");
    // Reject on a pending device deletes it too, after its own warning.
    const pending = [...p.d.querySelectorAll("#devices > li")].find((c) => c.querySelector(".name").textContent === "new-laptop");
    [...pending.querySelectorAll(".quick .btn")].find((b) => b.textContent === "Reject").click();
    await sleep(20);
    check("page: the reject warning", asked[asked.length - 1], "Reject new-laptop? It is deleted from the bot and must pair again.");
    check("page: Yes sends the reject as a delete", acts.map((a) => [a.op, a.dev])[1], ["revoke", "c3"]);
  }

  // --- Phone widths: the stream width the page asks for (CSS layout is not computed by jsdom).
  for (const [wd, ht, dpr, want] of [[375, 667, 2, 1334], [320, 568, 2, 1136], [320, 568, 1, 568]]) {
    const p = page(dir, { width: wd, height: ht, bot: async () => ({ ok: true, s: SNAP }) });
    p.w.devicePixelRatio = dpr;
    check(`page: stream width at ${wd}x${ht} @${dpr}x`, p.w.streamWidth(), want);
  }
};
