"use strict";
// ADR 0011, ADR 0018: the page shows the bot's snapshot and sends one action with sendData.
// ADR 0021: with ?api= set, the page posts actions to the owner's bot through Tailscale
// Funnel, stays open and shows the answers. The bot checks initData; the page proves nothing.
// Text goes in with textContent only, never as HTML.

const tg = window.Telegram && window.Telegram.WebApp;
const $ = (id) => document.getElementById(id);
const inTelegram = Boolean(tg && tg.platform && tg.platform !== "unknown");
const at = (v) => Boolean(tg && tg.isVersionAtLeast && tg.isVersionAtLeast(v));
// Telegram: initData "is empty if the Mini App was launched from a keyboard button".
// sendData works only for that launch, so any other launch (menu, profile, link) cannot act.
const canSend = inTelegram && tg.initData === "" && typeof tg.sendData === "function";
// The live endpoint: only a Tailscale Funnel address, the same form the bot accepts.
const API = (() => {
  const api = new URLSearchParams(location.search).get("api");
  return api && /^https:\/\/[a-z0-9-]{1,63}\.[a-z0-9-]{1,63}\.ts\.net(:(443|8443|10000))?$/.test(api) ? api : null;
})();
// ADR 0035: the page key from the address that the bot gave its menu button. The bot serves
// this page itself in live mode and answers only requests that carry the key.
const PAGE_KEY = (() => {
  const k = new URLSearchParams(location.search).get("k");
  return k && /^[0-9a-f]{64}$/.test(k) ? k : "";
})();
// Live works only in the page that the bot serves (it has the key) with initData: the menu button.
const live = Boolean(API && PAGE_KEY && inTelegram && tg.initData);
const canAct = canSend || live;

// Telegram's theme can be dark while the system is light, so the page follows
// tg.colorScheme (app.css :root[data-scheme]); outside Telegram the media query decides.
function applyScheme() {
  if (tg && (tg.colorScheme === "dark" || tg.colorScheme === "light")) {
    document.documentElement.dataset.scheme = tg.colorScheme;
  }
}
applyScheme();
if (tg && typeof tg.onEvent === "function") tg.onEvent("themeChanged", applyScheme);

function readSnapshot() {
  const params = new URLSearchParams(location.hash.slice(1));
  const raw = params.get("s");
  if (!raw) return { raw: null, snap: null, error: "no s= in the fragment" };
  try {
    const b64 = raw.replace(/-/g, "+").replace(/_/g, "/");
    const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
    const snap = JSON.parse(new TextDecoder().decode(bytes));
    if (snap.v !== 1 || !Array.isArray(snap.d)) throw new Error("unknown snapshot version");
    return { raw, snap, error: null };
  } catch (e) {
    return { raw, snap: null, error: String(e.message || e) };
  }
}

// What the owner can do in each state. The bot checks the state again.
const OPS = {
  authorized: [
    ["status", "Status", "i-status"],
    ["uptime", "Uptime", "i-clock"],
    ["netdiag", "Network", "i-network"],
    ["publicip", "Public IP", "i-globe"],
  ],
  pending: [],
};
const DANGER = {
  authorized: [
    ["restart", "Restart", "i-restart"],
    ["shutdown", "Shut down", "i-power"],
    ["rotatekey", "New key", "i-key"],
    ["revoke", "Revoke", "i-ban"],
  ],
  pending: [["revoke", "Reject", "i-ban"]],
};
// The actions in WARN act at once in the bot, so the page asks first (ADR 0018).
const WARN = {
  approve: (d) =>
    `Approve ${d.a}?\n\nFingerprint: ${d.f || "unknown"}\n` +
    "Approve only if it is the same as the fingerprint on the device screen.",
  revoke: (d) =>
    d.s === "pending"
      ? `Reject ${d.a}? It must pair again.`
      : `Revoke ${d.a}? Its events are then rejected, and it must pair again.`,
  restart: (d) => `Restart ${d.a} now? Open apps on it close without saving.`,
  shutdown: (d) =>
    `Shut down ${d.a} now? Open apps on it close without saving. ` +
    "It stays off until someone turns it on.",
  rotatekey: (d) =>
    `Give ${d.a} a new device key? It must be online now. ` +
    "Its Device ID and history stay; its fingerprint changes.",
  update: (d) =>
    `Update ${d.a} to ${d.u}? It must be online now. ` +
    "It downloads the signed release, checks it and installs it; the agent restarts.",
  // ADR 0030: control acts at once in the bot, like a restart.
  desktopcontrol: (d) =>
    `Open a control session on ${d.a}? The viewer can use its mouse and keyboard. ` +
    "The person at the device may be asked to allow it. The link comes in the chat.",
  desktopstop: (d) => `End the remote desktop session on ${d.a}?`,
  // ADR 0031: control from this page.
  screencontrol: (d) =>
    `Control ${d.a} from here? You use its mouse and keyboard. A notice shows on its screen.`,
};
const STATE = { authorized: "Active", pending: "Pending", revoked: "Revoked" };
// A device not heard from for this long shows its "seen" time in amber.
const STALE_MS = 24 * 60 * 60000;
const OS = { windows: ["Windows", "i-windows"], linux: ["Linux", "i-linux"], macos: ["macOS", "i-apple"] };
const OP_NAME = { status: "Status", uptime: "Uptime", netdiag: "Network", publicip: "Public IP", restart: "Restart", shutdown: "Shut down", rotatekey: "New key", update: "Update", desktop: "Remote desktop", "desktop stop": "End session" };
const RESULT = { ok: "done", failed: "failed", rejected: "refused", unreachable: "not reached" };

let snap = null;
let filter = "all";
let busy = false;
let watch = null;

function haptic(kind) {
  if (!at("6.1")) return;
  if (kind === "tap") tg.HapticFeedback.impactOccurred("light");
  else tg.HapticFeedback.notificationOccurred(kind);
}

function el(tag, cls, text) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
}

function icon(id) {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("class", "ic");
  svg.setAttribute("aria-hidden", "true");
  const use = document.createElementNS(ns, "use");
  use.setAttribute("href", "#" + id);
  svg.append(use);
  return svg;
}

function clock(ms) {
  return new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
}

function ago(ms) {
  const min = Math.round((Date.now() - ms) / 60000);
  if (min < 1) return "just now";
  if (min < 60) return `${min} min ago`;
  if (min < 24 * 60) return `${Math.round(min / 60)} h ago`;
  return new Date(ms).toLocaleDateString([], { day: "numeric", month: "short" });
}

function osOf(d) {
  const key = String(d.o || "").toLowerCase();
  return OS[key] || [d.o && d.o !== "?" ? String(d.o) : "Unknown OS", "i-device"];
}

function osBadge(d) {
  const span = el("span", "os " + String(d.s));
  span.append(icon(osOf(d)[1]));
  return span;
}

function lastLine(d) {
  if (!d.l || typeof d.l !== "object") return null;
  const ok = d.l.r === "ok";
  const p = el("span", "last");
  const r = icon(ok ? "i-check" : "i-alert");
  r.classList.add(ok ? "r-ok" : "r-bad");
  p.append(r, `${OP_NAME[d.l.op] || d.l.op} ${RESULT[d.l.r] || d.l.r} · ${clock(d.l.t)}`);
  return p;
}

function renderFresh() {
  const chip = $("fresh");
  if (!snap) {
    chip.textContent = "No data";
    chip.className = "chip";
    return;
  }
  const old = Date.now() - snap.t > 10 * 60000;
  chip.textContent = "Updated " + ago(snap.t);
  chip.className = "chip " + (old ? "old" : "fresh");
}

function renderPairing() {
  const until = snap && typeof snap.p === "number" ? snap.p : 0;
  const open = until > Date.now();
  $("pairing").hidden = !open;
  if (open) {
    const left = Math.max(1, Math.round((until - Date.now()) / 60000));
    // When the bot last read its mailbox: a new device shows below as pending after the next read.
    const read = typeof snap.m === "number" ? ` Mailbox last read at ${clock(snap.m)}; it is read about every 2 minutes.` : "";
    $("pairing-text").textContent =
      `It works until ${clock(until)} (${left} min left). Copy it from the chat with the Copy code button, ` +
      `then run the pair command for the device's system (tap Pair a device for the steps).${read} ` +
      `The device shows here as pending when its mail arrives.`;
  }
}

// The bot sends `b` only when a newer bot release is known (ADR 0030).
function renderBotUpdate() {
  const v = snap && typeof snap.b === "string" ? snap.b : null;
  $("botupdate").hidden = !v;
  if (v) $("botupdate-title").textContent = `Bot release ${v} is out`;
}

// Viewer fingerprints (`vw`): the bot key to compare stays in the chat (T31).
const PRINT = /^[0-9a-f]{4}(-[0-9a-f]{4}){3}$/;
function viewers() {
  const vw = snap && Array.isArray(snap.vw) ? snap.vw : [];
  return vw.filter((v) => v && typeof v.f === "string" && PRINT.test(v.f));
}

function renderViewers() {
  const list = $("viewers-list");
  list.replaceChildren();
  const vw = viewers();
  $("viewers-none").hidden = vw.length > 0;
  for (const v of vw) {
    const li = el("li");
    const added = typeof v.t === "number" ? ` · added ${ago(v.t)}` : "";
    const label = el("span", "mono", v.f);
    li.append(label, el("span", "sub", added));
    li.append(button("Remove", "btn danger", "i-ban", () => removeViewer(v.f)));
    list.append(li);
  }
}

function removeViewer(f) {
  const text = `Remove viewer ${f}? New sessions never name it. A link sent in the last 10 minutes can still open one session.`;
  const go = () => send("viewerrevoke", undefined, undefined, { fp: f });
  if (at("6.2")) tg.showConfirm(text, (ok) => ok && go());
  else if (window.confirm(text)) go();
}

function render() {
  const list = $("devices");
  list.replaceChildren();
  const all = snap ? snap.d : [];
  const count = { all: all.length, authorized: 0, pending: 0, revoked: 0 };
  for (const d of all) if (d.s in count) count[d.s] += 1;
  for (const k of Object.keys(count)) $("n-" + k).textContent = String(count[k]);
  for (const b of document.querySelectorAll(".stat")) {
    b.setAttribute("aria-pressed", String(b.dataset.filter === filter));
    b.dataset.count = String(count[b.dataset.filter]);
  }
  // Pending devices first: they wait for the owner.
  const shown = all
    .filter((d) => filter === "all" || d.s === filter)
    .sort((a, b) => (b.s === "pending") - (a.s === "pending"));
  for (const d of shown) list.append(card(d));
  const none = shown.length === 0;
  $("empty").hidden = !none;
  if (none && all.length > 0) {
    $("empty-title").textContent = "Nothing here";
    $("empty-text").textContent = "No device is in this group.";
  }
  renderFresh();
  renderPairing();
  renderBotUpdate();
  renderViewers();
  // A list came after a failed first load (Refresh, a later answer): the error panel goes.
  if (snap) {
    document.body.classList.remove("load-failed");
    $("load-error").hidden = true;
  }
}

function card(d) {
  const li = el("li", "card " + String(d.s));
  const main = el("button", "card-main");
  main.type = "button";
  const body = el("span", "body");
  const name = el("span", "name", String(d.a));
  const meta = el("span", "meta");
  const pill = el("span", "pill " + String(d.s), STATE[d.s] || String(d.s));
  const rest = el("span", "rest", `${osOf(d)[0]}${screenOf(d)}`);
  meta.append(pill, rest);
  if (typeof d.w === "number") {
    // Not heard from for a day: shown in amber. The snapshot has no online flag.
    const stale = d.s === "authorized" && Date.now() - d.w > STALE_MS;
    rest.append(" · ", el("span", stale ? "stale" : "", "seen " + ago(d.w)));
  }
  body.append(name, meta);
  const chev = icon("i-chevron");
  chev.classList.add("chev");
  main.append(osBadge(d), body, chev);
  const last = lastLine(d);
  if (last) main.append(last);
  main.setAttribute("aria-label", `${d.a}, ${STATE[d.s] || d.s}, ${osOf(d)[0]}. Open actions.`);
  main.addEventListener("click", () => openSheet(d));
  li.append(main);
  if (d.s === "pending") {
    const quick = el("div", "quick");
    const reject = button("Reject", "btn danger", "i-ban", () => act("revoke", d));
    const approve = button("Approve", "btn primary", "i-check", () => act("approve", d));
    quick.append(reject, approve);
    li.append(quick);
  } else if (live && d.s === "authorized" && screenWord(d) !== "no screen") {
    // The screen in one tap from the list (ADR 0031), live mode only. Control still asks first.
    const quick = el("div", "quick");
    quick.append(
      button("View", "btn neutral", "i-screen", () => openScreen(d, "view")),
      button("Control", "btn neutral", "i-pointer", () => act("screencontrol", d)),
    );
    li.append(quick);
  }
  return li;
}

// The bot sends `x` ("screen" or "no screen") from the device's newest Hello; absent when not known.
const SCREEN = { screen: "screen", "no screen": "no screen" };
const screenWord = (d) =>
  typeof d.x === "string" && Object.prototype.hasOwnProperty.call(SCREEN, d.x) ? SCREEN[d.x] : null;
function screenOf(d) {
  return screenWord(d) ? " · " + screenWord(d) : "";
}

function button(label, cls, ic, onClick) {
  const b = el("button", cls);
  b.type = "button";
  b.append(icon(ic), label);
  b.addEventListener("click", onClick);
  return b;
}

function fact(dl, name, value, cls) {
  dl.append(el("dt", "", name), el("dd", cls === true ? "mono" : cls || "", value));
}

function openSheet(d) {
  haptic("tap");
  $("sheet-os").replaceWith(Object.assign(osBadge(d), { id: "sheet-os" }));
  $("sheet-title").textContent = String(d.a);
  $("sheet-sub").replaceChildren(el("span", "pill " + String(d.s), STATE[d.s] || String(d.s)), osOf(d)[0]);
  const facts = $("sheet-facts");
  facts.replaceChildren();
  fact(facts, "Device ID", String(d.id), true);
  if (typeof d.w === "number") fact(facts, "Last seen", `${ago(d.w)} (${new Date(d.w).toLocaleString()})`);
  if (d.s === "pending") fact(facts, "Fingerprint", String(d.f || "unknown"), "fingerprint");
  if (screenWord(d)) fact(facts, "Display", screenWord(d));
  if (d.l && typeof d.l === "object") {
    fact(facts, "Last action", `${OP_NAME[d.l.op] || d.l.op} ${RESULT[d.l.r] || d.l.r} at ${clock(d.l.t)}`);
  }
  if (d.s === "revoked") fact(facts, "Note", "Pair it again to use it.");
  const ops = $("sheet-ops");
  ops.replaceChildren();
  if (d.s === "pending") ops.append(button("Approve", "op op-primary", "i-check", () => act("approve", d)));
  for (const [op, label, ic] of OPS[d.s] || []) ops.append(button(label, "op", ic, () => act(op, d)));
  // The bot sends `u` only when a newer release is known (ADR 0024).
  if (d.s === "authorized" && typeof d.u === "string") {
    ops.append(button(`Update to ${d.u}`, "op op-update", "i-download", () => act("update", d)));
  }
  $("sheet-ops-head").hidden = d.s !== "authorized";
  // An update is not a check: the title names it when the button is there.
  $("sheet-ops-head").textContent = typeof d.u === "string" ? "Checks and update" : "Checks";
  renderDesk(d);
  const danger = $("sheet-danger");
  danger.replaceChildren();
  for (const [op, label, ic] of DANGER[d.s] || []) danger.append(button(label, "btn danger", ic, () => act(op, d)));
  $("sheet-danger-head").hidden = d.s !== "authorized";
  $("scrim").hidden = false;
  $("sheet").hidden = false;
  document.body.classList.add("locked");
  nativeButtons(false);
  if (at("6.1")) tg.BackButton.show();
  $("sheet-close").focus();
}

// Remote desktop from the page (ADR 0030): view, control and end, for an approved device that
// is not known to have no screen. The bot names only a viewer the owner added in the chat.
function renderDesk(d) {
  const show = d.s === "authorized" && screenWord(d) !== "no screen";
  $("sheet-desk").hidden = !show;
  if (!show) return;
  $("sheet-desk-mac").hidden = String(d.o || "").toLowerCase() !== "macos";
  renderCommands(d);
  $("sheet-desk-live").hidden = !live;
  // Live (ADR 0031): the screen opens in this page; no viewer app and no link.
  if (live) {
    $("sheet-viewer-row").hidden = true;
    $("sheet-desk-none").hidden = true;
    $("sheet-desk-ops").replaceChildren(
      button("View screen", "op", "i-screen", () => openScreen(d, "view")),
      button("Control", "op", "i-pointer", () => act("screencontrol", d)),
    );
    return;
  }
  const vw = viewers();
  const pick = $("sheet-viewer");
  pick.replaceChildren();
  for (const v of vw) pick.append(Object.assign(el("option", "", v.f), { value: v.f }));
  $("sheet-viewer-row").hidden = vw.length < 2;
  $("sheet-desk-none").hidden = vw.length > 0;
  const ops = $("sheet-desk-ops");
  ops.replaceChildren();
  if (vw.length === 0) return;
  const fp = () => (vw.length > 1 ? pick.value : undefined);
  ops.append(
    button("View screen", "op", "i-screen", () => send("desktop", String(d.id), undefined, { mode: "view", fp: fp() })),
    button("Control", "op", "i-pointer", () => act("desktopcontrol", d, { mode: "control", fp: fp() })),
    button("End session", "op", "i-stop", () => act("desktopstop", d)),
  );
}

// Help per system: the real commands from scripts/install/<os>/ (their usage lines).
const RELEASES = "https://github.com/tabrizgulmammadov/devicemesh-releases/releases/latest";
const WIN_DIR = "C:\\Program Files\\DeviceMesh\\";
const WIN_PS = "powershell -ExecutionPolicy Bypass -File ";
const PAIR_UNIX = "sudo devicemesh-pair --alias NAME --mail ADDRESS --smtp HOST:PORT";
const PAIR_NOTE =
  "Replace NAME with a name for the device, ADDRESS with the bot's mailbox and HOST:PORT with its SMTP server, " +
  "for example smtp.gmail.com:465. It asks for the code and the mailbox app password.";
const MAC_SCREEN =
  "Once on this Mac: in System Settings > Privacy & Security, turn on devicemesh-desktop under Screen Recording " +
  "and under Accessibility. If it is missing, add it with +: /Library/Application Support/DeviceMesh/bin/devicemesh-desktop " +
  "(agent 0.1.20 and later) or /usr/local/bin/devicemesh-desktop (earlier). Without this, the screen stays black.";
const LINUX_SIGNIN = "After turning it on, sign out and in again, so the screen helper starts.";
const APPROVE_STEP = "Back here, the device shows as pending. Compare its fingerprint with the one the device showed, then tap Approve.";

// [label, command] for remote desktop on, ask and off.
function deskCommands(os) {
  if (os === "windows") {
    const rd = `${WIN_PS}"${WIN_DIR}devicemesh-remote-desktop.ps1" `;
    return [
      ["On, no question", rd + "on -Consent allow"],
      ["On, ask each time", rd + "on -Consent ask"],
      ["Off", rd + "off"],
    ];
  }
  return [
    ["On, no question", "sudo devicemesh-remote-desktop on --consent allow"],
    ["On, ask each time", "sudo devicemesh-remote-desktop on --consent ask"],
    ["Off", "sudo devicemesh-remote-desktop off"],
  ];
}

// The steps of "Pair a device" for one system: [text, commands, note, link].
function pairSteps(os) {
  const download = (files) => [`Download the agent: ${files}. Take the newest version.`, [], "", RELEASES];
  if (os === "windows") {
    return [
      download("devicemesh-agent-VERSION-setup.exe"),
      ["Run the setup as an administrator. Keep Allow remote desktop ticked.", [], ""],
      [
        "Tap Get a pairing code below. On the last setup page, tick the box and click Finish. A window asks for the code: paste it from the chat.",
        [["To pair later, in PowerShell as administrator:", `${WIN_PS}"${WIN_DIR}devicemesh-pair.ps1"`]],
        "",
      ],
      [APPROVE_STEP, [], ""],
    ];
  }
  if (os === "macos") {
    return [
      download("devicemesh-agent-VERSION-macos-arm64.pkg for Apple silicon (M1 and newer), or -macos-x86_64.pkg for Intel"),
      [
        "Open the .pkg file and install it. If macOS says it cannot check the file, open System Settings > Privacy & Security and click Open Anyway.",
        [],
        "",
      ],
      ["Tap Get a pairing code below. Then run this in Terminal:", [["", PAIR_UNIX]], PAIR_NOTE],
      ["Allow screen access. " + MAC_SCREEN, [], ""],
      ["Pairing turns remote desktop on. If it is off, run:", [["", "sudo devicemesh-remote-desktop on --consent allow"]], ""],
      [APPROVE_STEP, [], ""],
    ];
  }
  return [
    download("devicemesh-agent_VERSION_amd64.deb or _arm64.deb for Ubuntu and Debian; devicemesh-agent-VERSION-1.x86_64.rpm or -1.aarch64.rpm for Fedora and RHEL"),
    [
      "Install it from the folder you downloaded it to:",
      [["Ubuntu, Debian:", "sudo apt install ./devicemesh-agent_*.deb"], ["Fedora, RHEL:", "sudo dnf install ./devicemesh-agent-*.rpm"]],
      "",
    ],
    ["Tap Get a pairing code below. Then run:", [["", PAIR_UNIX]], PAIR_NOTE],
    ["Pairing turns remote desktop on. If it is off, run:", [["", "sudo devicemesh-remote-desktop on --consent allow"]], LINUX_SIGNIN],
    [APPROVE_STEP, [], ""],
  ];
}

// A command in one line, with a Copy button. The text stays selectable as a fallback.
function command(label, text) {
  const box = el("div", "cmd");
  if (label) box.append(el("span", "cmd-label", label));
  const row = el("div", "cmd-row");
  const code = el("code", "mono", text);
  const copy = button("Copy", "btn tonal cmd-copy", "i-copy", () => copyText(text));
  copy.setAttribute("aria-label", `Copy: ${text}`);
  row.append(code, copy);
  box.append(row);
  return box;
}

function copyText(text) {
  const done = () => {
    haptic("success");
    toast("Copied.", "ok");
  };
  if (navigator.clipboard && window.isSecureContext) {
    navigator.clipboard.writeText(text).then(done, () => toast("Copy did not work. Select the text and copy it.", "error"));
  } else {
    toast("Copy is not available here. Select the text and copy it.", "error");
  }
}

function renderCommands(d) {
  const os = String(d.o || "").toLowerCase();
  const known = os === "windows" || os === "macos" || os === "linux";
  $("sheet-cmds").hidden = !known;
  if (!known) return;
  $("sheet-cmds-lead").textContent =
    os === "windows" ? "In PowerShell as administrator, on the device:" : "In a terminal on the device:";
  $("sheet-cmds-list").replaceChildren(...deskCommands(os).map(([l, c]) => command(l, c)));
  // The Mac note already stands above, in #sheet-desk-mac.
  const note = os === "linux" ? LINUX_SIGNIN : "";
  $("sheet-cmds-note").textContent = note;
  $("sheet-cmds-note").hidden = !note;
}

const GUIDE_KEY = "devicemesh.pair-os";
function guideOs() {
  try {
    return localStorage.getItem(GUIDE_KEY) || "";
  } catch {
    return "";
  }
}

function pickOs(os) {
  try {
    localStorage.setItem(GUIDE_KEY, os);
  } catch {
    /* private mode: the choice is not kept */
  }
  for (const t of document.querySelectorAll(".os-tile")) {
    const on = t.dataset.os === os;
    t.setAttribute("aria-checked", String(on));
    t.tabIndex = on || !os ? 0 : -1;
  }
  const known = !!os;
  $("guide-none").hidden = known;
  $("guide-steps").hidden = !known;
  $("guide-go").hidden = !known;
  if (!known) return;
  const steps = $("guide-steps");
  steps.replaceChildren();
  for (const [text, cmds, note, link] of pairSteps(os)) {
    const li = el("li");
    li.append(el("p", "", text));
    if (link) li.append(button("Open releases", "btn tonal", "i-download", () => openLink(link)));
    for (const [label, c] of cmds) li.append(command(label, c));
    if (note) li.append(el("p", "sub", note));
    steps.append(li);
  }
}

function openLink(url) {
  if (tg && at("6.1")) tg.openLink(url);
  else window.open(url, "_blank", "noopener");
}

function openGuide() {
  haptic("tap");
  closeSheet();
  pickOs(guideOs());
  $("scrim").hidden = false;
  $("guide").hidden = false;
  document.body.classList.add("locked");
  nativeButtons(false);
  if (at("6.1")) tg.BackButton.show();
  $("guide-close").focus();
}

function closeGuide() {
  if ($("guide").hidden) return false;
  $("scrim").hidden = true;
  $("guide").hidden = true;
  document.body.classList.remove("locked");
  nativeButtons(true);
  if (at("6.1")) tg.BackButton.hide();
  return true;
}

function closeSheet() {
  if ($("sheet").hidden) return;
  $("scrim").hidden = true;
  $("sheet").hidden = true;
  document.body.classList.remove("locked");
  nativeButtons(true);
  if (at("6.1")) tg.BackButton.hide();
}

let toastTimer = 0;
function toast(text, kind) {
  const t = $("toast");
  t.textContent = text;
  t.className = "toast " + (kind || "");
  t.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (t.hidden = true), kind === "error" ? 8000 : 5000);
}

// Operations that dial the device. Their result comes later, so the page asks again.
const DIALS = new Set(["status", "uptime", "netdiag", "publicip", "restart", "shutdown", "rotatekey", "update", "desktop", "desktopstop"]);

// The action the bot reads: `dev` where the action needs it, `ver` only with update and
// updatebot, `mode` only with desktop, `fp` only with desktop and viewerrevoke.
function action(op, dev, ver, extra) {
  const a = { v: 2, op };
  if (dev) a.dev = dev;
  if (ver) a.ver = ver;
  if (extra && extra.mode) a.mode = extra.mode;
  if (extra && extra.fp) a.fp = extra.fp;
  return JSON.stringify(a);
}

async function post(op, dev, ver, extra) {
  return postAction(action(op, dev, ver, extra));
}

async function postAction(wire) {
  const r = await fetch(API + "/v1", {
    method: "POST",
    // text/plain keeps this a simple request: no preflight.
    headers: { "Content-Type": "text/plain" },
    body: JSON.stringify({ init_data: tg.initData, key: PAGE_KEY, action: wire }),
    cache: "no-store",
    credentials: "omit",
  });
  let j = null;
  try {
    j = await r.json();
  } catch (_) {
    j = null;
  }
  if (!r.ok || !j || !j.ok) {
    const why = j && typeof j.error === "string" ? j.error : `the bot answered ${r.status}`;
    throw new Error(why);
  }
  // This Telegram account has no setup on the bot yet: the page shows the setup form.
  if (j.setup && typeof j.setup === "object") {
    showSetup(j.setup.open !== false);
    return j;
  }
  if (document.body.classList.contains("needs-setup")) hideSetup();
  const was = snapKey(snap);
  if (j.s && j.s.v === 1 && Array.isArray(j.s.d)) snap = j.s;
  // The list is drawn again only when it changed, so a poll keeps focus, an open card and the
  // scroll place; otherwise only the "Updated" chip moves.
  if (snapKey(snap) !== was) render();
  else renderFresh();
  return j;
}

// A snapshot without its time: two answers with the same devices give the same key.
function snapKey(s) {
  return s ? JSON.stringify(Object.assign({}, s, { t: 0 })) : "";
}

function lastAt(dev) {
  const d = snap && snap.d.find((x) => String(x.id) === dev);
  return d && d.l && typeof d.l.t === "number" ? d.l.t : 0;
}

// Ask for the list until the device has a newer result, up to one minute.
function watchResult(dev, before) {
  clearInterval(watch);
  let tries = 0;
  watch = setInterval(async () => {
    tries += 1;
    try {
      await post("devices");
    } catch (_) {
      // The next try or the chat has the answer.
    }
    const d = snap && snap.d.find((x) => String(x.id) === dev);
    if (lastAt(dev) > before && d) {
      clearInterval(watch);
      haptic(d.l.r === "ok" ? "success" : "error");
      toast(`${d.a}: ${OP_NAME[d.l.op] || d.l.op} ${RESULT[d.l.r] || d.l.r}. Details are in the chat.`, d.l.r === "ok" ? "ok" : "error");
    } else if (tries >= 20) {
      clearInterval(watch);
      toast("No result yet. The bot sends it to the chat when it comes.");
    }
  }, 3000);
}

async function sendLive(op, dev, ver, extra) {
  if (busy) return;
  busy = true;
  document.body.classList.add("busy");
  const before = dev ? lastAt(dev) : 0;
  try {
    const j = await post(op, dev, ver, extra);
    closeSheet();
    if (op === "devices") {
      toast("List updated.", "ok");
    } else if (op === "updatebot" && !j.text) {
      toast("The bot is updating. It tells you in the chat when it is done.", "ok");
    } else if (DIALS.has(op) && !j.text) {
      const d = snap && snap.d.find((x) => String(x.id) === dev);
      toast(`Sent to ${d ? d.a : "the device"}. Waiting for the answer…`);
      watchResult(dev, before);
    } else if (j.text) {
      toast(j.text, "ok");
    }
    haptic("success");
  } catch (e) {
    haptic("error");
    toast(`Not done: ${e.message || e}`, "error");
  } finally {
    busy = false;
    document.body.classList.remove("busy");
  }
}

// The setup form (live mode, an account without a setup). The password goes only to the
// bot's own endpoint and is not kept in the page.
function showSetup(open) {
  document.body.classList.add("needs-setup");
  $("setup").hidden = false;
  $("setup-form").hidden = !open;
  $("setup-full").hidden = open;
  nativeButtons(false);
}

function hideSetup() {
  document.body.classList.remove("needs-setup");
  $("setup").hidden = true;
  nativeButtons(true);
}

async function sendSetup(e) {
  e.preventDefault();
  if (busy) return;
  const mail = $("setup-mail").value.trim();
  const pw = $("setup-pw").value;
  const imap = $("setup-imap").value.trim();
  const err = $("setup-error");
  const say = (text, field) => {
    err.textContent = text;
    err.hidden = false;
    if (field) field.focus();
    haptic("error");
  };
  if (!mail.includes("@")) return say("Enter your Gmail address.", $("setup-mail"));
  if (pw.replace(/\s/g, "").length < 8) return say("Paste the 16-letter app password from Google.", $("setup-pw"));
  err.hidden = true;
  busy = true;
  document.body.classList.add("busy");
  const go = $("setup-go");
  go.disabled = true;
  go.textContent = "Checking your mailbox…";
  const a = { v: 2, op: "setup", mail, pw };
  if (imap) a.imap = imap;
  try {
    const j = await postAction(JSON.stringify(a));
    $("setup-pw").value = "";
    haptic("success");
    toast(j.text || "Your DeviceMesh is ready.", "ok");
  } catch (x) {
    say(`Not set up: ${x.message || x}`);
  } finally {
    busy = false;
    document.body.classList.remove("busy");
    go.disabled = false;
    go.textContent = "Set up";
  }
}

// sendData closes the page; the bot answers in the chat. Live mode stays open.
function send(op, dev, ver, extra) {
  if (live) return sendLive(op, dev, ver, extra);
  if (!canSend) {
    closeSheet();
    haptic("error");
    $("launch").hidden = false;
    $("launch").scrollIntoView({ behavior: "smooth", block: "start" });
    return;
  }
  haptic("success");
  tg.sendData(action(op, dev, ver, extra));
}

// Cancel sends nothing. showConfirm needs Bot API 6.2; older clients get the browser dialog.
// `desktopcontrol` is the warning for a desktop action in control mode.
function act(op, d, extra) {
  const wire = op === "desktopcontrol" ? "desktop" : op;
  const go =
    op === "screencontrol"
      ? () => openScreen(d, "control")
      : () => send(wire, String(d.id), op === "update" ? String(d.u) : undefined, extra);
  const warn = WARN[op];
  if (!warn) return go();
  if (op !== "approve") haptic("warning");
  const text = warn(d);
  if (at("6.2")) {
    tg.showConfirm(text, (ok) => ok && go());
  } else if (window.confirm(text)) {
    go();
  }
}

// Telegram's own bottom buttons (Bot API 7.10) where the page can act; the in-page bar elsewhere.
const native = canAct && at("7.10");
function nativeButtons(show) {
  if (!native) return;
  if (show) {
    tg.MainButton.setParams({ text: "Pair a device", is_visible: true });
    tg.SecondaryButton.setParams({ text: "Refresh", position: "left", is_visible: true });
  } else {
    tg.MainButton.hide();
    tg.SecondaryButton.hide();
  }
}

function check(name, value) {
  $("checks").append(el("dt", "", name), el("dd", "", value));
}

const read = readSnapshot();
snap = read.snap;
render();
$("launch").hidden = canAct;
document.body.classList.toggle("cannot-act", !canAct);
// Live: the first list. Without a snapshot (menu button, profile, Home Screen) the page shows
// placeholder rows, then the list, or an error panel with Try again.
function loadList() {
  const first = !snap;
  document.body.classList.toggle("loading", first);
  document.body.classList.remove("load-failed");
  $("load-error").hidden = true;
  $("skeleton").hidden = !first;
  if (first) {
    $("fresh").textContent = "Loading…";
    $("fresh").className = "chip loading";
  }
  post("devices")
    .catch((e) => {
      if (snap) {
        toast(`List not loaded: ${e.message || e}`, "error");
        return;
      }
      renderFresh();
      document.body.classList.add("load-failed");
      $("load-error-text").textContent =
        `${e.message || e}. Check that the bot is running and that its live link is on.`;
      $("load-error").hidden = false;
    })
    .finally(() => {
      document.body.classList.remove("loading");
      $("skeleton").hidden = true;
    });
}
if (live) {
  document.body.classList.add("live");
  loadList();
}
$("launch-close").hidden = !inTelegram;

// Bot API 8.0: an icon on the Home Screen, offered only on the page that cannot act.
// checkHomeScreenStatus answers unsupported, unknown, added or missed.
function homeScreen(status) {
  $("home-add").hidden = status !== "missed" && status !== "unknown";
  $("home-added").hidden = status !== "added";
}
if (!canAct && at("8.0")) {
  tg.checkHomeScreenStatus(homeScreen);
  tg.onEvent("homeScreenAdded", () => {
    haptic("success");
    homeScreen("added");
  });
  $("home-add").addEventListener("click", () => tg.addToHomeScreen());
}

if (tg) {
  tg.ready();
  tg.expand();
  if (at("6.1")) {
    tg.setHeaderColor("secondary_bg_color");
    tg.setBackgroundColor("secondary_bg_color");
    // The screen view first (screen.js), then the device sheet.
    tg.BackButton.onClick(() => stopScreen() || closeGuide() || closeSheet());
  }
  if (at("7.10")) tg.setBottomBarColor("secondary_bg_color");
  if (native) {
    document.body.classList.add("native-buttons");
    $("bar").hidden = true;
    tg.MainButton.onClick(openGuide);
    tg.SecondaryButton.onClick(() => send("devices"));
    nativeButtons(true);
  }
}

for (const b of document.querySelectorAll(".stat")) {
  b.addEventListener("click", () => {
    haptic("tap");
    filter = b.dataset.filter;
    render();
  });
}
$("refresh").addEventListener("click", () => send("devices"));
$("pair").addEventListener("click", openGuide);
$("empty-how").addEventListener("click", openGuide);
$("guide-close").addEventListener("click", closeGuide);
$("guide-pair").addEventListener("click", () => {
  closeGuide();
  send("pair");
});
for (const t of document.querySelectorAll(".os-tile")) {
  t.addEventListener("click", () => {
    haptic("tap");
    pickOs(t.dataset.os);
  });
  // Arrow keys move the choice, as in a radio group.
  t.addEventListener("keydown", (e) => {
    const tiles = [...document.querySelectorAll(".os-tile")];
    const step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[e.key];
    if (!step) return;
    e.preventDefault();
    const next = tiles[(tiles.indexOf(t) + step + tiles.length) % tiles.length];
    pickOs(next.dataset.os);
    next.focus();
  });
}
$("ping").addEventListener("click", () => send("ping"));
$("setup-form").addEventListener("submit", sendSetup);
$("setup-howto").addEventListener("click", () => openLink("https://myaccount.google.com/apppasswords"));
$("load-error-retry").addEventListener("click", loadList);
$("viewers-show").addEventListener("click", () => send("viewers"));
$("botupdate-go").addEventListener("click", () => {
  const v = snap && typeof snap.b === "string" ? snap.b : null;
  if (!v) return;
  const text = `Update the bot to ${v} now? It restarts, and the page closes.`;
  const go = () => send("updatebot", undefined, v);
  if (at("6.2")) tg.showConfirm(text, (ok) => ok && go());
  else if (window.confirm(text)) go();
});
$("scrim").addEventListener("click", () => closeGuide() || closeSheet());
$("sheet-close").addEventListener("click", closeSheet);
$("launch-close").addEventListener("click", () => tg.close());
document.addEventListener("keydown", (e) => e.key === "Escape" && $("screen").hidden && (closeGuide() || closeSheet()));
// The relative times ("5 min ago") move on while the page is open.
setInterval(() => snap && render(), 30000);
// Live: a fresh list every 10 seconds while the page is in view, and at once when it comes back
// into view, so a device that asks to pair shows without Refresh. Not while the screen is open.
// Six a minute stay well under the bot's limit of 60 calls a minute.
function pollList() {
  if (!document.hidden && !busy && $("screen").hidden) post("devices").catch(() => {});
}
if (live) {
  setInterval(pollList, 10000);
  document.addEventListener("visibilitychange", pollList);
  if (tg && typeof tg.onEvent === "function") tg.onEvent("activated", pollList);
}

check("launch", canSend ? "keyboard button" : inTelegram ? "other (sendData off)" : "outside Telegram");
check("live link", live ? API : API && !PAGE_KEY ? "set, but not the bot's own page" : API ? "set, but no initData" : "off");
check("snapshot", snap ? `${snap.d.length} devices, ${read.raw.length} chars` : `missing: ${read.error}`);
check("page URL length", String(location.href.length));
check("WebApp version", tg ? tg.version : "no Telegram bridge");
check("platform", tg ? tg.platform : "-");
check("initData length", tg ? String(tg.initData.length) : "-");
