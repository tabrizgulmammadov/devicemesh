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
// The page's query. BotFather can store a pasted Main Mini App address with "&" as "&amp;",
// which would hide k= behind a key named "amp;k"; the same address then works either way.
const QUERY = new URLSearchParams(location.search.replace(/&amp;/g, "&"));
// The live endpoint: only a Tailscale Funnel address, the same form the bot accepts.
const FUNNEL = /^https:\/\/[a-z0-9-]{1,63}\.[a-z0-9-]{1,63}\.ts\.net(:(443|8443|10000))?$/;
const API = (() => {
  const api = QUERY.get("api");
  return api && FUNNEL.test(api) ? api : null;
})();
// ADR 0035: the page key from the address that the bot gave its menu button. The bot serves
// this page itself in live mode and answers only requests that carry the key.
const PAGE_KEY = (() => {
  const k = QUERY.get("k");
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
// [op, text key, icon].
const OPS = {
  authorized: [
    ["status", "opStatus", "i-status"],
    ["uptime", "opUptime", "i-clock"],
    ["netdiag", "opNetdiag", "i-network"],
    ["publicip", "opPublicip", "i-globe"],
  ],
  pending: [],
};
const DANGER = {
  authorized: [
    ["restart", "opRestart", "i-restart"],
    ["shutdown", "opShutdown", "i-power"],
    ["rotatekey", "opRotatekey", "i-key"],
    ["delete", "opDelete", "i-trash"],
  ],
  pending: [["delete", "reject", "i-ban"]],
};
// The actions in WARN act at once in the bot, so the page asks first (ADR 0018).
const WARN = {
  approve: (d) => t("warnApprove", { name: d.a, fp: d.f || t("unknown") }),
  // Delete removes the device from the bot; it pairs again only with a new code or QR join.
  delete: (d) => t(d.s === "pending" ? "warnReject" : "warnDelete", { name: d.a }),
  restart: (d) => t("warnRestart", { name: d.a }),
  shutdown: (d) => t("warnShutdown", { name: d.a }),
  rotatekey: (d) => t("warnRotatekey", { name: d.a }),
  update: (d) => t("warnUpdate", { name: d.a, v: d.u }),
  // ADR 0030: control acts at once in the bot, like a restart.
  desktopcontrol: (d) => t("warnDesktopControl", { name: d.a }),
  desktopstop: (d) => t("warnDesktopStop", { name: d.a }),
  // ADR 0031: control from this page.
  screencontrol: (d) => t("warnScreenControl", { name: d.a }),
};
const STATE = { authorized: "stateActive", pending: "statePending" };
const stateText = (s) => (STATE[s] ? t(STATE[s]) : String(s));
// A device not heard from for this long shows its "seen" time in amber.
const STALE_MS = 24 * 60 * 60000;
const OS = { windows: ["Windows", "i-windows"], linux: ["Linux", "i-linux"], macos: ["macOS", "i-apple"] };
const OP_NAME = { status: "opStatus", uptime: "opUptime", netdiag: "opNetdiag", publicip: "opPublicip", restart: "opRestart", shutdown: "opShutdown", rotatekey: "opRotatekey", update: "opUpdate", desktop: "opDesktop", "desktop stop": "opDesktopStop", file: "opFile", files: "opFiles", getfile: "opGetFile", filegrant: "opFileGrant", sendfile: "opSendFile" };
const RESULT = { ok: "resultOk", failed: "resultFailed", rejected: "resultRejected", unreachable: "resultUnreachable", uncertain: "resultUncertain", executing: "resultExecuting" };
const opText = (op) => (OP_NAME[op] ? t(OP_NAME[op]) : String(op));
const resultText = (r) => (RESULT[r] ? t(RESULT[r]) : String(r));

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
  return new Date(ms).toLocaleTimeString(locale(), { hour: "2-digit", minute: "2-digit" });
}

function ago(ms) {
  // Whole minutes and hours, rounded down, as the chat counts them.
  const min = Math.floor((Date.now() - ms) / 60000);
  if (min < 1) return t("justNow");
  if (min < 60) return t("minAgo", { n: min });
  if (min < 24 * 60) return t("hAgo", { n: Math.floor(min / 60) });
  return new Date(ms).toLocaleDateString(locale(), { day: "numeric", month: "short" });
}

function osOf(d) {
  const key = String(d.o || "").toLowerCase();
  return OS[key] || [d.o && d.o !== "?" ? String(d.o) : t("unknownOs"), "i-device"];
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
  p.append(r, `${opText(d.l.op)}: ${resultText(d.l.r)} · ${clock(d.l.t)}`);
  return p;
}

function renderFresh() {
  const chip = $("fresh");
  if (!snap) {
    chip.textContent = t("noData");
    chip.className = "chip";
    return;
  }
  const old = Date.now() - snap.t > 10 * 60000;
  chip.textContent = t("updated", { ago: ago(snap.t) });
  chip.className = "chip " + (old ? "old" : "fresh");
}

function renderPairing() {
  const until = snap && typeof snap.p === "number" ? snap.p : 0;
  const open = until > Date.now();
  $("pairing").hidden = !open;
  if (open) {
    const left = Math.max(1, Math.round((until - Date.now()) / 60000));
    // When the bot last read its mailbox: a new device shows below after the next read.
    const read = typeof snap.m === "number" ? t("pairingMail", { at: clock(snap.m) }) : "";
    $("pairing-text").textContent = t("pairingText", { until: clock(until), left }) + read;
  }
}

// The bot sends `b` only when a newer bot release is known (ADR 0030).
function renderBotUpdate() {
  const v = snap && typeof snap.b === "string" ? snap.b : null;
  $("botupdate").hidden = !v;
  if (v) $("botupdate-title").textContent = t("botUpdateTitle", { v });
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
    const added = typeof v.t === "number" ? t("viewerAdded", { ago: ago(v.t) }) : "";
    const label = el("span", "mono", v.f);
    li.append(label, el("span", "sub", added));
    li.append(button(t("viewerRemove"), "btn danger", "i-ban", () => removeViewer(v.f)));
    list.append(li);
  }
}

function removeViewer(f) {
  const text = t("viewerRemoveAsk", { fp: f });
  confirmThen(text, () => send("viewerrevoke", undefined, undefined, { fp: f }));
}

function render() {
  const list = $("devices");
  list.replaceChildren();
  // A bot before delete still lists the devices it revoked: they count as deleted.
  const all = snap ? snap.d.filter((d) => d.s !== "revoked") : [];
  const count = { all: all.length, authorized: 0, pending: 0 };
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
  $("empty-title").textContent = t(none && all.length > 0 ? "nothingHere" : "emptyTitle");
  $("empty-text").textContent = t(none && all.length > 0 ? "noneInGroup" : "emptyText");
  renderFresh();
  renderPairing();
  renderBotUpdate();
  renderViewers();
  if (!$("guide").hidden && guideState(guideOs()) !== guideDrawn) pickOs(guideOs());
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
  const pill = el("span", "pill " + String(d.s), stateText(d.s));
  const rest = el("span", "rest", `${osOf(d)[0]}${screenOf(d)}`);
  meta.append(pill, rest);
  if (typeof d.w === "number") {
    // Not heard from for a day: shown in amber. The snapshot has no online flag.
    const stale = d.s === "authorized" && Date.now() - d.w > STALE_MS;
    rest.append(" · ", el("span", stale ? "stale" : "", t("seen", { ago: ago(d.w) })));
  }
  body.append(name, meta);
  const chev = icon("i-chevron");
  chev.classList.add("chev");
  main.append(osBadge(d), body, chev);
  const last = lastLine(d);
  if (last) main.append(last);
  main.setAttribute("aria-label", t("openActions", { name: d.a, state: stateText(d.s), os: osOf(d)[0] }));
  main.addEventListener("click", () => openSheet(d));
  li.append(main);
  if (d.s === "pending") {
    const quick = el("div", "quick");
    const reject = button(t("reject"), "btn danger", "i-ban", () => act("delete", d));
    const approve = button(t("approve"), "btn primary", "i-check", () => act("approve", d));
    quick.append(reject, approve);
    li.append(quick);
  } else if (live && d.s === "authorized" && d.x !== "no screen") {
    // The screen in one tap from the list (ADR 0031), live mode only. Control still asks first.
    const quick = el("div", "quick");
    quick.append(
      button(t("view"), "btn neutral", "i-screen", () => openScreen(d, "view")),
      button(t("control"), "btn neutral", "i-pointer", () => act("screencontrol", d)),
    );
    li.append(quick);
  }
  return li;
}

// The bot sends `x` ("screen" or "no screen") from the device's newest Hello; absent when not known.
const SCREEN = { screen: "screen", "no screen": "noScreen" };
const screenWord = (d) =>
  typeof d.x === "string" && Object.prototype.hasOwnProperty.call(SCREEN, d.x) ? t(SCREEN[d.x]) : null;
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
  $("sheet").dataset.dev = String(d.id);
  $("sheet-sub").replaceChildren(el("span", "pill " + String(d.s), stateText(d.s)), osOf(d)[0]);
  const facts = $("sheet-facts");
  facts.replaceChildren();
  fact(facts, t("factId"), String(d.id), true);
  if (typeof d.w === "number") fact(facts, t("factSeen"), `${ago(d.w)} (${new Date(d.w).toLocaleString(locale())})`);
  if (d.s === "pending") fact(facts, t("factFp"), String(d.f || t("unknown")), "fingerprint");
  if (screenWord(d)) fact(facts, t("factDisplay"), screenWord(d));
  if (d.l && typeof d.l === "object") {
    fact(facts, t("factLast"), t("factLastText", { op: opText(d.l.op), r: resultText(d.l.r), at: clock(d.l.t) }));
  }
  const ops = $("sheet-ops");
  ops.replaceChildren();
  if (d.s === "pending") ops.append(button(t("approve"), "op op-primary", "i-check", () => act("approve", d)));
  for (const [op, label, ic] of OPS[d.s] || []) ops.append(button(t(label), "op", ic, () => act(op, d)));
  // The bot sends `u` only when a newer release is known (ADR 0024).
  if (d.s === "authorized" && typeof d.u === "string") {
    ops.append(button(t("updateTo", { v: d.u }), "op op-update", "i-download", () => act("update", d)));
  }
  // The bot sends `fs` when the device can take a file; the upload needs the live endpoint.
  if (live && d.s === "authorized" && d.fs === 1) {
    ops.append(button(t("sendFile"), "op", "i-upload", () => pickFile(d)));
  }
  // `fg`: the device lists its Downloads folder; the list and the files come in the chat.
  if (live && d.s === "authorized" && d.fg === 1) {
    ops.append(button(t("getFile"), "op", "i-download", () => act("filelist", d)));
  }
  renderFiles(d);
  renderFileHelp(d);
  $("sheet-ops-head").hidden = d.s !== "authorized";
  // An update is not a check: the title names it when the button is there.
  $("sheet-ops-head").textContent = t(typeof d.u === "string" ? "checksUpdate" : "checks");
  renderDesk(d);
  const danger = $("sheet-danger");
  danger.replaceChildren();
  for (const [op, label, ic] of DANGER[d.s] || []) danger.append(button(t(label), "btn danger", ic, () => act(op, d)));
  $("sheet-danger-head").hidden = d.s !== "authorized";
  $("scrim").hidden = false;
  $("sheet").hidden = false;
  document.body.classList.add("locked");
  nativeButtons(false);
  if (at("6.1")) tg.BackButton.show();
  $("sheet-close").focus();
}

// The bot's limit for a file sent as a chat message (sendDocument), and the page's download limit.
const CHAT_SEND_MAX = 50 * 1000 * 1000;
const BIG_FILE = 50 * 1024 * 1024;

// `fl`: the device's last Downloads listing (fresh, live mode only), `[{n, s, m}]`. Each file
// gets Download (to this phone), To chat (up to 50 MB) and To device (to another device that
// takes big files, `fb`). The bot checks every one again.
function renderFiles(d) {
  const box = $("sheet-files");
  const list = $("sheet-files-list");
  list.replaceChildren();
  const files = live && d.s === "authorized" && d.fg === 1 && Array.isArray(d.fl) ? d.fl : null;
  box.dataset.key = JSON.stringify([d.fl || null, d.fb || 0, (snap ? snap.d : []).filter((x) => x.fb === 1).map((x) => x.id)]);
  box.hidden = !files;
  if (!files) return;
  if (files.length === 0) {
    list.append(el("li", "file-empty", t("filesEmpty")));
    return;
  }
  const others = (snap ? snap.d : []).filter((x) => x.s === "authorized" && x.fb === 1 && String(x.id) !== String(d.id));
  files.forEach((f, n) => {
    if (!f || typeof f.n !== "string" || typeof f.s !== "number") return;
    const li = el("li", "file-row");
    const head = el("div", "file-head");
    head.append(el("span", "file-name", f.n), el("span", "file-size", sizeText(f.s)));
    const acts = el("div", "file-acts");
    const big = f.s > BIG_FILE;
    const tip = (btn, key) => ((btn.title = t(key)), btn);
    if (!big || d.fb === 1) acts.append(tip(button(t("fileDownload"), "fbtn", "i-phone", () => downloadFile(d, n, f)), "fhelpDown"));
    if (f.s <= CHAT_SEND_MAX) acts.append(tip(button(t("fileToChat"), "fbtn", "i-chat", () => act("fileget", d, { n })), "fhelpToChat"));
    if (d.fb === 1 && others.length) acts.append(tip(button(t("fileToDev"), "fbtn", "i-device", () => pickDevice(li, d, n, f, others)), "fhelpPeer"));
    li.append(head, acts.childElementCount ? acts : el("p", "sub", t("fileNeedsUpdate")));
    list.append(li);
  });
}

// "How files move": shown with any file button. Open until the person closes it once; the rows
// show only the ways this device has.
const FHELP_KEY = "dm.fhelp.closed";
function renderFileHelp(d) {
  const box = $("sheet-fhelp");
  const send = live && d.s === "authorized" && d.fs === 1;
  const get = live && d.s === "authorized" && d.fg === 1;
  box.hidden = !(send || get);
  if (box.hidden) return;
  const others = (snap ? snap.d : []).some((x) => x.s === "authorized" && x.fb === 1 && String(x.id) !== String(d.id));
  const shown = { send, list: get, down: get, chat: get, peer: get && d.fb === 1 && others };
  for (const li of box.querySelectorAll("[data-flow]")) li.hidden = !shown[li.dataset.flow];
  let closed = false;
  try {
    closed = localStorage.getItem(FHELP_KEY) === "1";
  } catch (_) {}
  box.open = !closed;
}

// An open card gets a new listing as soon as the bot has it: the rest of the card stays as it
// is (scroll place, an open device choice for a file that is still listed).
function refreshSheetFiles() {
  if ($("sheet").hidden || !snap) return;
  const d = snap.d.find((x) => String(x.id) === $("sheet").dataset.dev);
  if (!d) return;
  const key = JSON.stringify([d.fl || null, d.fb || 0, snap.d.filter((x) => x.fb === 1).map((x) => x.id)]);
  if ($("sheet-files").dataset.key === key) return;
  renderFiles(d);
  renderFileHelp(d);
}

function sizeText(bytes) {
  if (bytes < 1024 * 1024) return `${Math.max(1, Math.round(bytes / 1024))} KB`;
  const mb = bytes / (1024 * 1024);
  return `${mb < 10 ? mb.toFixed(1) : Math.round(mb)} MB`;
}

// One button for each device that can take the file, in place of the row's buttons.
function pickDevice(li, d, n, f, others) {
  haptic("tap");
  const pick = el("div", "file-pick");
  pick.append(el("p", "sub", t("filePickDev", { file: f.n })));
  const row = el("div", "file-acts");
  for (const o of others) {
    row.append(button(String(o.a), "fbtn fbtn-primary", "i-device", () => sendToDevice(d, o, n, f)));
  }
  row.append(button(t("fileCancel"), "fbtn", "i-close", () => renderFiles(d)));
  pick.append(row);
  li.replaceChildren(li.firstChild, pick);
}

// "Download": the bot mints a one-time address; Telegram (Bot API 8.0+) saves the file.
async function downloadFile(d, n, f) {
  if (busy) return;
  busy = true;
  document.body.classList.add("busy");
  try {
    const j = await post("download", String(d.id), null, { n });
    const dl = j.dl && typeof j.dl.url === "string" && j.dl.url.startsWith(API + "/v1/dl/") ? j.dl : null;
    if (!dl) {
      toast(j.text || t("notDone", { why: t("botAnswered", { status: 200 }) }), j.text ? "ok" : "error");
      return;
    }
    if (at("8.0") && typeof tg.downloadFile === "function") {
      tg.downloadFile({ url: dl.url, file_name: String(dl.name || f.n) }, (accepted) => {
        toast(accepted ? t("fileDownloading", { file: f.n }) : t("fileDeclined"), accepted ? "ok" : undefined);
      });
    } else {
      toast(t("fileDownloadOld"));
      if (at("6.1")) tg.openLink(dl.url);
    }
    haptic("success");
  } catch (e) {
    haptic("error");
    toast(t("notDone", { why: e.message || e }), "error");
  } finally {
    busy = false;
    document.body.classList.remove("busy");
  }
}

// "To device": the bot gives the receiver a one-time permission, then the sender sends the
// file straight to it. The result is the sender's `sendfile`.
async function sendToDevice(d, to, n, f) {
  if (busy) return;
  busy = true;
  document.body.classList.add("busy");
  const dev = String(d.id);
  const before = lastAt(dev);
  try {
    const j = await post("peersend", dev, null, { n, to: String(to.id) });
    closeSheet();
    toast(j.text || t("fileToDevice", { name: to.a }), "ok");
    haptic("success");
    // 5 minutes, plus 1 minute for each 10 MB.
    const minutes = 5 + Math.ceil(f.s / (10 * 1024 * 1024));
    watchResult(dev, before, minutes * 20, "sendfile");
  } catch (e) {
    haptic("error");
    toast(t("notDone", { why: e.message || e }), "error");
  } finally {
    busy = false;
    document.body.classList.remove("busy");
  }
}

// Remote desktop from the page (ADR 0030): view, control and end, for an approved device that
// is not known to have no screen. The bot names only a viewer the owner added in the chat.
function renderDesk(d) {
  const show = d.s === "authorized" && d.x !== "no screen";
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
      button(t("viewScreen"), "op", "i-screen", () => openScreen(d, "view")),
      button(t("control"), "op", "i-pointer", () => act("screencontrol", d)),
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
    button(t("viewScreen"), "op", "i-screen", () => send("desktop", String(d.id), undefined, { mode: "view", fp: fp() })),
    button(t("control"), "op", "i-pointer", () => act("desktopcontrol", d, { mode: "control", fp: fp() })),
    button(t("opDesktopStop"), "op", "i-stop", () => act("desktopstop", d)),
  );
}

// Help per system: the real commands from scripts/install/<os>/ (their usage lines).
const RELEASES = "https://github.com/tabrizgulmammadov/devicemesh-releases/releases/latest";
const WIN_DIR = "C:\\Program Files\\DeviceMesh\\";
const WIN_PS = "powershell -ExecutionPolicy Bypass -File ";
// [label, command] for remote desktop on, ask and off.
function deskCommands(os) {
  if (os === "windows") {
    const rd = `${WIN_PS}"${WIN_DIR}devicemesh-remote-desktop.ps1" `;
    return [
      [t("rdAllow"), rd + "on -Consent allow"],
      [t("rdAsk"), rd + "on -Consent ask"],
      [t("rdOff"), rd + "off"],
    ];
  }
  return [
    [t("rdAllow"), "sudo devicemesh-remote-desktop on --consent allow"],
    [t("rdAsk"), "sudo devicemesh-remote-desktop on --consent ask"],
    [t("rdOff"), "sudo devicemesh-remote-desktop off"],
  ];
}

// QR pairing: the bot sends `jp`, the pair command per system, only when its live API takes joins.
// Only the exact forms below are shown, with an optional bot address in the Funnel form, so a
// snapshot can never put another command in front of someone about to run it as administrator.
const JOIN_BASE = { windows: `${WIN_PS}"${WIN_DIR}devicemesh-pair.ps1"`, macos: "sudo devicemesh-pair", linux: "sudo devicemesh-pair" };
const JOIN_FLAG = { windows: " -Bot ", macos: " --bot ", linux: " --bot " };
function joinCmds() {
  const jp = live && snap && snap.jp;
  if (!jp || typeof jp !== "object") return null;
  const out = {};
  for (const os of Object.keys(JOIN_BASE)) {
    const c = jp[os];
    const base = JOIN_BASE[os];
    const flag = base + JOIN_FLAG[os];
    const ok = typeof c === "string" && (c === base || (c.startsWith(flag) && FUNNEL.test(c.slice(flag.length))));
    if (!ok) return null;
    out[os] = c;
  }
  return out;
}

// The steps of "Pair a device" for one system: [text, commands, note, link, warning]. A warning is
// [title, lead, steps] and shows as a callout under the step. The setup .exe asks
// Windows for administrator rights itself and pairs on its last page; sudo does it on macOS and Linux.
// With `jp` the device shows a QR code and the person types the code that Telegram shows.
function pairSteps(os) {
  const jp = joinCmds();
  if (jp) return joinSteps(os, jp);
  if (os === "windows") {
    return [
      [t("winStep1"), [], "", RELEASES],
      [t("winStep2"), [], t("pairAsks")],
      [t("approveStep"), [], ""],
      [t("winLater"), [["", `${WIN_PS}"${WIN_DIR}devicemesh-pair.ps1"`]], ""],
    ];
  }
  if (os === "macos") {
    return [
      [t("macStep1"), [], "", RELEASES, macBlocked()],
      [t("macStep2"), [["", "sudo devicemesh-pair"]], t("pairAsks")],
      [t("macScreen"), [], ""],
      [t("approveStep"), [], ""],
    ];
  }
  return [
    [t("linuxStep1"), [], "", RELEASES],
    [
      t("linuxStep2"),
      [["Ubuntu, Debian:", "sudo apt install ./devicemesh-agent_*.deb"], ["Fedora, RHEL:", "sudo dnf install ./devicemesh-agent-*.rpm"]],
      "",
    ],
    [t("linuxStep3"), [["", "sudo devicemesh-pair"]], `${t("pairAsks")} ${t("linuxSignin")}`],
    [t("approveStep"), [], ""],
  ];
}

function joinSteps(os, jp) {
  if (os === "windows") {
    return [
      [t("winStep1"), [], "", RELEASES],
      [t("qrWin2"), [], ""],
      [t("qrCodeWin"), [], ""],
      [t("winLater"), [["", jp.windows]], ""],
    ];
  }
  if (os === "macos") {
    return [
      [t("macStep1"), [], "", RELEASES, macBlocked()],
      [t("qrMacRun"), [["", jp.macos]], ""],
      [t("qrCodeTerm"), [], ""],
      [t("macScreen"), [], ""],
    ];
  }
  return [
    [t("linuxStep1"), [], "", RELEASES],
    [
      t("linuxStep2"),
      [["Ubuntu, Debian:", "sudo apt install ./devicemesh-agent_*.deb"], ["Fedora, RHEL:", "sudo dnf install ./devicemesh-agent-*.rpm"]],
      "",
    ],
    [t("qrLinuxRun"), [["", jp.linux]], ""],
    [t("qrCodeTerm"), [], t("linuxSignin")],
  ];
}

// What to do when Gatekeeper refuses the unnotarized .pkg on its first open.
function macBlocked() {
  return [t("macBlocked"), t("macBlockedWhy"), [t("macBlocked1"), t("macBlocked2"), t("macBlocked3"), t("macBlocked4")]];
}

// A warning callout: an icon, a bold title, a lead line and numbered steps.
function callout([title, lead, steps]) {
  const box = el("div", "callout warn");
  box.setAttribute("role", "note");
  const body = el("div", "callout-body");
  body.append(el("p", "callout-title", title), el("p", "", lead));
  const ol = el("ol", "callout-steps");
  for (const s of steps) ol.append(el("li", "", s));
  body.append(ol);
  box.append(icon("i-alert"), body);
  return box;
}

// A command in one line, with a Copy button. The text stays selectable as a fallback.
function command(label, text) {
  const box = el("div", "cmd");
  if (label) box.append(el("span", "cmd-label", label));
  const row = el("div", "cmd-row");
  const code = el("code", "mono", text);
  const copy = button(t("copy"), "btn tonal cmd-copy", "i-copy", () => copyText(text));
  copy.setAttribute("aria-label", t("copyAria", { text }));
  row.append(code, copy);
  box.append(row);
  return box;
}

function copyText(text) {
  const done = () => {
    haptic("success");
    toast(t("copied"), "ok");
  };
  if (navigator.clipboard && window.isSecureContext) {
    navigator.clipboard.writeText(text).then(done, () => toast(t("copyFailed"), "error"));
  } else {
    toast(t("copyNone"), "error");
  }
}

function renderCommands(d) {
  const os = String(d.o || "").toLowerCase();
  const known = os === "windows" || os === "macos" || os === "linux";
  $("sheet-cmds").hidden = !known;
  if (!known) return;
  $("sheet-cmds-lead").textContent = t(os === "windows" ? "cmdsWindows" : "cmdsUnix");
  $("sheet-cmds-list").replaceChildren(...deskCommands(os).map(([l, c]) => command(l, c)));
  // The Mac note already stands above, in #sheet-desk-mac.
  const note = os === "linux" ? t("linuxSignin") : "";
  $("sheet-cmds-note").textContent = note;
  $("sheet-cmds-note").hidden = !note;
}

const GUIDE_KEY = "devicemesh.pair-os";
// What the open guide shows: drawn again when a new snapshot changes the commands.
let guideDrawn = "";
const guideState = (os) => JSON.stringify([os, LANG, joinCmds()]);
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
  // With QR pairing the code button stays for agents before it, as a quiet text button.
  const join = !!joinCmds();
  $("guide-pair").className = join ? "btn text" : "btn primary";
  $("guide-pair-label").textContent = t(join ? "guideOlder" : "guideGo");
  $("guide-note").hidden = join;
  guideDrawn = guideState(os);
  const known = !!os;
  $("guide-none").hidden = known;
  $("guide-steps").hidden = !known;
  $("guide-go").hidden = !known;
  if (!known) return;
  const steps = $("guide-steps");
  steps.replaceChildren();
  for (const [text, cmds, note, link, warn] of pairSteps(os)) {
    const li = el("li");
    li.append(el("p", "", text));
    if (link) li.append(button(t("openReleases"), "btn tonal", "i-download", () => openLink(link)));
    if (warn) li.append(callout(warn));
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
  if (extra && extra.lang) a.lang = extra.lang;
  if (extra && Number.isInteger(extra.n)) a.n = extra.n;
  if (extra && extra.to) a.to = extra.to;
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
    body: JSON.stringify({ init_data: tg.initData, key: PAGE_KEY, action: wire, lang: LANG }),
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
    const why = j && typeof j.error === "string" ? j.error : t("botAnswered", { status: r.status });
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
  // The bot keeps the language: the chat and every page of this account follow it. Not while
  // this page's own choice is on its way.
  if (!langSending && snap && typeof snap.lg === "string" && setLang(snap.lg, true)) relang();
  // The list is drawn again only when it changed, so a poll keeps focus, an open card and the
  // scroll place; otherwise only the "Updated" chip moves.
  else if (snapKey(snap) !== was) {
    render();
    refreshSheetFiles();
  } else renderFresh();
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

// Ask for the list until the device has a newer result, up to one minute (or `maxTries` × 3 s),
// only a result of `op` when it is given.
function watchResult(dev, before, maxTries, op) {
  clearInterval(watch);
  let tries = 0;
  const limit = maxTries || 20;
  watch = setInterval(async () => {
    tries += 1;
    try {
      await post("devices");
    } catch (_) {
      // The next try or the chat has the answer.
    }
    const d = snap && snap.d.find((x) => String(x.id) === dev);
    if (lastAt(dev) > before && d && (!op || (d.l && d.l.op === op))) {
      clearInterval(watch);
      haptic(d.l.r === "ok" ? "success" : "error");
      toast(t("resultToast", { name: d.a, op: opText(d.l.op), r: resultText(d.l.r) }), d.l.r === "ok" ? "ok" : "error");
      // The listing came: its files open in the device's card, with their buttons.
      if (d.l.op === "files" && d.l.r === "ok" && Array.isArray(d.fl) && !busy) {
        // Its card opens, or shows the list if the person opened it again while waiting.
        if ($("sheet").hidden) openSheet(d);
        if ($("sheet").dataset.dev === dev) {
          refreshSheetFiles();
          $("sheet-files").scrollIntoView({ block: "start" });
        }
      }
    } else if (tries >= limit) {
      clearInterval(watch);
      toast(t("noResultYet"));
    }
  }, 3000);
}

const MAX_FILE = 500 * 1024 * 1024;

// "Send file": the person picks a file, the page uploads it to the bot (POST /v1/file), the bot
// sends it to the device, and the device's helper saves it in the user's Downloads folder.
function pickFile(d) {
  const input = $("file-pick");
  input.value = "";
  input.dataset.dev = String(d.id);
  input.click();
}

$("file-pick").addEventListener("change", () => {
  const input = $("file-pick");
  const files = input.files ? [...input.files] : [];
  const d = snap && snap.d.find((x) => String(x.id) === input.dataset.dev);
  if (files.length === 0 || !d) return;
  sendFiles(d, files);
});

// The panel above the toasts: which file, how many, and the upload's progress.
function xfer(title, sub, p) {
  $("xfer").hidden = false;
  $("xfer-title").textContent = title;
  $("xfer-sub").textContent = sub;
  const bar = $("xfer-bar");
  // No value: the bar moves without a number (the device's part has no progress).
  if (typeof p === "number") bar.value = p;
  else bar.removeAttribute("value");
}

// Files go one after the other: the device takes one at a time, and the bot one per account.
async function sendFiles(d, files) {
  if (busy) return;
  busy = true;
  document.body.classList.add("busy");
  closeSheet();
  const dev = String(d.id);
  let ok = 0;
  const failed = [];
  for (let i = 0; i < files.length; i++) {
    const file = files[i];
    const title = t("fileCount", { i: i + 1, n: files.length, file: file.name });
    if (file.size === 0 || file.size > MAX_FILE) {
      failed.push(t("fileSkipped", { file: file.name, why: t(file.size === 0 ? "fileEmpty" : "fileTooBig") }));
      continue;
    }
    const before = lastAt(dev);
    try {
      const took = await uploadFile(dev, file, (p) => xfer(title, t("fileUploading", { p }), p));
      // null: the bot answered 504 and goes on sending; the result still comes.
      xfer(title, took === null ? t("fileStillWorking") : t("fileToDevice", { name: d.a }));
      // The copy to the device takes a while: 10 minutes, plus 1 minute for each 20 MB.
      const minutes = 10 + Math.ceil(file.size / (20 * 1024 * 1024));
      const r = await fileResult(dev, before, minutes * 20);
      if (r === "ok") ok += 1;
      else failed.push(t("fileSkipped", { file: file.name, why: r ? resultText(r) : t("noResultYet") }));
    } catch (e) {
      failed.push(t("fileSkipped", { file: file.name, why: e.message || e }));
    }
  }
  $("xfer").hidden = true;
  busy = false;
  document.body.classList.remove("busy");
  const summary = t("filesDone", { ok, n: files.length, name: d.a });
  haptic(failed.length ? "error" : "success");
  toast(failed.length ? [summary, ...failed].join("\n") : summary, failed.length ? "error" : "ok");
}

// The outcome word of the device's next `file` result, or null after `maxTries` × 3 s.
function fileResult(dev, before, maxTries) {
  return new Promise((resolve) => {
    let tries = 0;
    const timer = setInterval(async () => {
      tries += 1;
      try {
        await post("devices");
      } catch (_) {
        // The next try or the chat has the answer.
      }
      const d = snap && snap.d.find((x) => String(x.id) === dev);
      if (d && d.l && d.l.op === "file" && lastAt(dev) > before) {
        clearInterval(timer);
        resolve(d.l.r);
      } else if (tries >= maxTries) {
        clearInterval(timer);
        resolve(null);
      }
    }, 3000);
  });
}

// POST one file to the bot; `progress` gets whole percents. Resolves once the bot took it.
function uploadFile(dev, file, progress) {
  return new Promise((resolve, reject) => {
    const q = new URLSearchParams({ dev, name: file.name, lang: LANG });
    const x = new XMLHttpRequest();
    x.open("POST", `${API}/v1/file?${q}`);
    x.setRequestHeader("x-dm-key", PAGE_KEY);
    x.setRequestHeader("x-dm-init", tg.initData);
    progress(0);
    x.upload.onprogress = (e) => {
      if (e.lengthComputable) progress(Math.floor((e.loaded / e.total) * 100));
    };
    x.onerror = () => reject(new Error(t("botAnswered", { status: 0 })));
    x.onload = () => {
      let j = null;
      try {
        j = JSON.parse(x.responseText);
      } catch (_) {
        j = null;
      }
      // The bot has the file and may still send it; the result comes in the chat.
      if (x.status === 504) return resolve(null);
      if (x.status !== 200 || !j || !j.ok) {
        return reject(new Error(j && typeof j.error === "string" ? j.error : t("botAnswered", { status: x.status })));
      }
      if (j.s && j.s.v === 1 && Array.isArray(j.s.d)) {
        snap = j.s;
        render();
      }
      resolve(j);
    };
    x.send(file);
  });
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
      toast(t("listUpdated"), "ok");
    } else if (op === "updatebot" && !j.text) {
      toast(t("botUpdating"), "ok");
    } else if (op === "filelist" && !j.text) {
      toast(t("filesInChat"), "ok");
      // The bot waits up to 90 s for the device: watch a little longer, for the listing only.
      watchResult(dev, before, 40, "files");
    } else if (DIALS.has(op) && !j.text) {
      const d = snap && snap.d.find((x) => String(x.id) === dev);
      toast(t("sentTo", { name: d ? d.a : t("theDevice") }));
      watchResult(dev, before);
    } else if (j.text) {
      toast(j.text, "ok");
    }
    haptic("success");
  } catch (e) {
    haptic("error");
    toast(t("notDone", { why: e.message || e }), "error");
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
  if (!mail.includes("@")) return say(t("setupNeedMail"), $("setup-mail"));
  if (pw.replace(/\s/g, "").length < 8) return say(t("setupNeedPw"), $("setup-pw"));
  err.hidden = true;
  busy = true;
  document.body.classList.add("busy");
  const go = $("setup-go");
  go.disabled = true;
  go.textContent = t("setupChecking");
  const a = { v: 2, op: "setup", mail, pw };
  if (imap) a.imap = imap;
  try {
    const j = await postAction(JSON.stringify(a));
    $("setup-pw").value = "";
    haptic("success");
    toast(j.text || t("setupReady"), "ok");
  } catch (x) {
    say(t("setupFailed", { why: x.message || x }));
  } finally {
    busy = false;
    document.body.classList.remove("busy");
    go.disabled = false;
    go.textContent = t("setupGo");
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

// showConfirm needs Bot API 6.2; older clients get the browser dialog (confirmThen).
// `desktopcontrol` is the warning for a desktop action in control mode.
// The bot's name for some page actions: delete goes as "revoke", which every bot release knows.
const WIRE = { desktopcontrol: "desktop", delete: "revoke" };

function act(op, d, extra) {
  const wire = WIRE[op] || op;
  const go =
    op === "screencontrol"
      ? () => openScreen(d, "control")
      : () => send(wire, String(d.id), op === "update" ? String(d.u) : undefined, extra);
  const warn = WARN[op];
  if (!warn) return go();
  if (op !== "approve") haptic("warning");
  confirmThen(warn(d), go);
}

// Telegram's confirm takes at most 256 characters and throws past that, which left the page
// doing nothing after the warning buzz. The texts fit (tests/miniapp_text.rs); a longer one is
// cut, and a client that still refuses gets the browser dialog. Cancel sends nothing.
const CONFIRM_MAX = 256;
function confirmThen(text, go) {
  if (at("6.2")) {
    const short = text.length > CONFIRM_MAX ? text.slice(0, CONFIRM_MAX - 1) + "\u2026" : text;
    try {
      tg.showConfirm(short, (ok) => ok && go());
      return;
    } catch (_) {
      // The browser dialog below.
    }
  }
  if (window.confirm(text)) go();
}

// Telegram's own bottom buttons (Bot API 7.10) where the page can act; the in-page bar elsewhere.
const native = canAct && at("7.10");
function nativeButtons(show) {
  if (!native) return;
  if (show) {
    tg.MainButton.setParams({ text: t("pairShort"), is_visible: true });
    tg.SecondaryButton.setParams({ text: t("refresh"), position: "left", is_visible: true });
  } else {
    tg.MainButton.hide();
    tg.SecondaryButton.hide();
  }
}

function check(name, value) {
  $("checks").append(el("dt", "", name), el("dd", "", value));
}

// Draw every text again in the new language.
function relang() {
  $("lang").value = LANG;
  render();
  if (!$("guide").hidden) pickOs(guideOs());
  if (!$("sheet").hidden) {
    const d = snap && snap.d.find((x) => String(x.id) === $("sheet").dataset.dev);
    if (d) openSheet(d);
  }
  if ($("setup-go") && !busy) $("setup-go").textContent = t("setupGo");
  if (joinLast && !$("join").hidden) showJoin(joinLast);
  if (native && tg.MainButton.isVisible) nativeButtons(true);
  if (typeof relangScreen === "function") relangScreen();
}

// The owner picks a language: the page changes at once, and in live mode the bot keeps it for
// the chat too.
let langSending = false;
async function pickLang(code) {
  if (!setLang(code, true)) return;
  haptic("tap");
  relang();
  if (!live || document.body.classList.contains("needs-setup")) return;
  langSending = true;
  try {
    await post("lang", undefined, undefined, { lang: code });
  } catch (e) {
    toast(t("notDone", { why: e.message || e }), "error");
  } finally {
    langSending = false;
  }
}

const read = readSnapshot();
snap = read.snap;
// A snapshot in the address carries the bot's language.
if (snap && typeof snap.lg === "string") setLang(snap.lg, true);
applyStatic();
$("lang").value = LANG;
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
    $("fresh").textContent = t("loading");
    $("fresh").className = "chip loading";
  }
  post("devices")
    .catch((e) => {
      if (snap) {
        toast(t("listNotLoaded", { why: e.message || e }), "error");
        return;
      }
      renderFresh();
      document.body.classList.add("load-failed");
      $("load-error-text").textContent = t("loadErrorText", { why: e.message || e });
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

// QR pairing: a device's QR opened this page (start_param j + token, in the signed initData).
// The bot takes the token from the initData, not from the page. The page asks every 2 seconds
// until the device is paired, the pairing ends or the join expires.
const JOIN_PARAM = (() => {
  const p = tg && tg.initDataUnsafe ? tg.initDataUnsafe.start_param : null;
  return typeof p === "string" && /^j[A-Za-z0-9_-]{22}$/.test(p) ? p : null;
})();
const JOIN_EVERY = 2000;
const JOIN_CLOSE_AFTER = 2000;
let joinTimer = null;
let joinShown = null;
let joinLast = null;
let joinSawCode = false;

function joinStatus(text, kind) {
  const el = $("join-status");
  el.textContent = text;
  el.className = "join-status" + (kind ? " " + kind : "");
}

function stopJoin() {
  clearInterval(joinTimer);
  joinTimer = null;
}

// The bot's reasons are English constants (join.rs); the known ones get the page's language.
function refusedText(why) {
  if (/not Gmail/i.test(why)) return t("joinNotGmail");
  if (/too many wrong codes/i.test(why)) return t("joinTooMany");
  return t("joinRefused", { why });
}

function showJoin(j) {
  joinLast = j;
  const panel = $("join");
  panel.hidden = false;
  panel.classList.toggle("done", j.st !== "code");
  if (j.st === "code" || j.st === "setup") joinSawCode = true;
  const over = ["done", "refused", "taken", "gone", "nolive"].includes(j.st);
  $("join-close").hidden = !over;
  if (j.a) $("join-title").textContent = j.o ? t("joinTitle", { name: j.a, os: j.o }) : j.a;
  $("join-code").textContent = j.st === "code" && typeof j.code === "string" ? j.code.slice(0, 3) + " " + j.code.slice(3) : "";
  if (j.st === "code") {
    if (j.wrong > 0) joinStatus(t("joinWrong", { n: j.left }), "bad");
    else joinStatus(t("joinWaiting"), "wait");
    if (typeof j.end === "number" && Date.now() > j.end) showJoin({ st: "gone" });
  } else if (j.st === "setup") {
    joinStatus(t("joinSetup"));
  } else if (j.st === "done") {
    $("join-title").textContent = t("joinDone", { name: j.a || joinShown || "" });
    // A QR scan opens a second Mini App window (Telegram opens every startapp link anew): close it, so the
    // person is back where they were. Only when this page showed the code first, not a page opened later.
    const closing = joinSawCode && inTelegram;
    joinStatus(closing ? `${t("joinDoneSub")} ${t("joinClosing")}` : t("joinDoneSub"), "ok");
    if (joinTimer) haptic("success");
    if (closing) setTimeout(() => tg.close(), JOIN_CLOSE_AFTER);
  } else if (j.st === "refused") {
    joinStatus(refusedText(String(j.why || "")), "bad");
  } else if (j.st === "taken") {
    joinStatus(t("joinTaken"), "bad");
  } else if (j.st === "gone") {
    joinStatus(t("joinGone"), "bad");
  } else if (j.st === "nolive") {
    joinStatus(t("joinNoLive"), "bad");
  }
  if (j.a) joinShown = j.a;
  if (over) stopJoin();
}

async function pollJoin() {
  if (document.hidden) return;
  try {
    const j = await postAction(action("join"));
    if (j && j.join && typeof j.join.st === "string") showJoin(j.join);
  } catch (e) {
    joinStatus(t("joinNoAnswer", { why: e.message || e }), "bad");
  }
}

if (JOIN_PARAM) {
  $("join").hidden = false;
  $("join-close").addEventListener("click", () => {
    stopJoin();
    $("join").hidden = true;
  });
  if (live) {
    joinStatus(t("loading"), "wait");
    pollJoin();
    joinTimer = setInterval(pollJoin, JOIN_EVERY);
  } else {
    showJoin({ st: "nolive" });
  }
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
$("lang").addEventListener("change", (e) => pickLang(e.target.value));
$("setup-form").addEventListener("submit", sendSetup);
$("setup-howto").addEventListener("click", () => openLink("https://myaccount.google.com/apppasswords"));
$("load-error-retry").addEventListener("click", loadList);
$("viewers-show").addEventListener("click", () => send("viewers"));
$("botupdate-go").addEventListener("click", () => {
  const v = snap && typeof snap.b === "string" ? snap.b : null;
  if (!v) return;
  const text = t("botUpdateAsk", { v });
  confirmThen(text, () => send("updatebot", undefined, v));
});
$("scrim").addEventListener("click", () => closeGuide() || closeSheet());
$("sheet-close").addEventListener("click", closeSheet);
// Closing "How files move" once keeps it closed on the next device; opening it again keeps it open.
$("sheet-fhelp").addEventListener("toggle", (e) => {
  if (e.target.hidden) return;
  try {
    localStorage.setItem(FHELP_KEY, e.target.open ? "0" : "1");
  } catch (_) {}
});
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
// BotFather's Main Mini App must be this address, so that a device's QR opens it (README).
check("Main Mini App URL", live ? `${location.origin}${location.pathname}?api=${API}&k=${PAGE_KEY}` : "-");
// The names only: a value can be the page key.
check("query keys", [...new URLSearchParams(location.search).keys()].join(", ") || "-");
check("WebApp version", tg ? tg.version : "no Telegram bridge");
check("platform", tg ? tg.platform : "-");
check("initData length", tg ? String(tg.initData.length) : "-");
