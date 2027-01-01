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
  ],
  pending: [["delete", "reject", "i-ban"]],
};
// Rare and lasting: behind More in the Power tab, Delete last. Rename and Group open a field
// in the page (EDIT); they change only what the bot shows.
const MORE = {
  authorized: [
    ["rename", "opRename", "i-edit"],
    ["group", "opGroup", "i-folder"],
    ["rotatekey", "opRotatekey", "i-key"],
    ["delete", "opDelete", "i-trash"],
  ],
};
// The actions in WARN act at once in the bot, so the page asks first (ADR 0018).
const WARN = {
  approve: (d) => t("warnApprove", { name: d.a, fp: d.f || t("unknown") }),
  // Delete removes the device from the bot; it pairs again only with a new code or QR join.
  delete: (d) => t(d.s === "pending" ? "warnReject" : "warnDelete", { name: d.a }),
  restart: (d) => t("warnRestart", { name: d.a }),
  // A ready action runs a program on the device: one question, as for a restart.
  runaction: (d, x) =>
    x.vals && x.vals.length
      ? t("warnActionValues", { name: d.a, action: x.act, vals: x.vals.map((v) => `${v.k}=${v.v}`).join(", ") })
      : t("warnAction", { name: d.a, action: x.act }),
  shutdown: (d) => t("warnShutdown", { name: d.a }),
  rotatekey: (d) => t("warnRotatekey", { name: d.a }),
  update: (d) => t("warnUpdate", { name: d.a, v: d.u }),
  // ADR 0030: control acts at once in the bot, like a restart.
  desktopcontrol: (d) => t("warnDesktopControl", { name: d.a }),
  desktopstop: (d) => t("warnDesktopStop", { name: d.a }),
  // ADR 0031: control from this page.
  screencontrol: (d) => t("warnScreenControl", { name: d.a }),
};
// An approved device shows when the bot last heard from it (`w`); the snapshot has no online
// flag. Heard from in the last 2 minutes: online. Not for a day: the time shows in amber.
const ONLINE_MS = 2 * 60000;
const STALE_MS = 24 * 60 * 60000;
function presence(d) {
  if (d.s !== "authorized" || typeof d.w !== "number") return null;
  const age = Date.now() - d.w;
  if (age < ONLINE_MS) return { text: t("online"), cls: "presence online" };
  return { text: t("seen", { ago: ago(d.w) }), cls: age > STALE_MS ? "presence stale" : "presence" };
}
// A pill only for a device that waits for approval; an approved one shows its presence.
function stateBadge(d) {
  if (d.s === "pending") return el("span", "pill pending", t("statePending"));
  const p = presence(d);
  return p ? el("span", p.cls, p.text) : null;
}
function stateText(d) {
  if (d.s === "pending") return t("statePending");
  const p = presence(d);
  return p ? p.text : d.s === "authorized" ? t("unknown") : String(d.s);
}
const OS = { windows: ["Windows", "i-windows"], linux: ["Linux", "i-linux"], macos: ["macOS", "i-apple"] };
const OP_NAME = { actions: "opActions", action: "opAction", status: "opStatus", uptime: "opUptime", netdiag: "opNetdiag", publicip: "opPublicip", restart: "opRestart", shutdown: "opShutdown", rotatekey: "opRotatekey", update: "opUpdate", desktop: "opDesktop", "desktop stop": "opDesktopStop", file: "opFile", files: "opFiles", getfile: "opGetFile", filegrant: "opFileGrant", sendfile: "opSendFile", screenshot: "opScreenshot", wake: "opWake" };
const RESULT = { ok: "resultOk", failed: "resultFailed", rejected: "resultRejected", unreachable: "resultUnreachable", uncertain: "resultUncertain", executing: "resultExecuting" };
const opText = (op) => (OP_NAME[op] ? t(OP_NAME[op]) : String(op));
const resultText = (r) => (RESULT[r] ? t(RESULT[r]) : String(r));

let snap = null;
// "all", or "pending" after View in the banner.
let filter = "all";
let busy = false;
let watch = null;
// Devices whose screen view had no picture from a Mac this session (screen.js noPictureWatch).
const noPicture = new Set();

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
  const waiting = all.filter((d) => d.s === "pending").length;
  // The last waiting device was approved or rejected: the whole list again.
  if (!waiting) filter = "all";
  renderPending(waiting);
  // With group labels (`g`): the devices under their label, A to Z, those without one last.
  // Pending devices first in each part: they wait for the owner.
  const shown = all
    .filter((d) => filter === "all" || d.s === filter)
    .sort((a, b) => groupOrder(a, b) || (b.s === "pending") - (a.s === "pending"));
  const grouped = shown.some((d) => groupOf(d));
  let head = null;
  for (const d of shown) {
    if (grouped && groupOf(d).toLowerCase() !== head) {
      head = groupOf(d).toLowerCase();
      list.append(el("li", "list-group", groupOf(d) || t("noGroup")));
    }
    list.append(card(d));
  }
  $("empty").hidden = all.length > 0;
  renderFresh();
  renderBotUpdate();
  renderViewers();
  if (!$("guide").hidden && guideState(guideOs()) !== guideDrawn) pickOs(guideOs());
  // A list came after a failed first load (Refresh, a later answer): the error panel goes.
  if (snap) {
    document.body.classList.remove("load-failed");
    $("load-error").hidden = true;
  }
}

// The group label the bot sent, or "".
const groupOf = (d) => (typeof d.g === "string" ? d.g : "");
// Labelled groups first, by label; the devices without one last.
function groupOrder(a, b) {
  const [x, y] = [groupOf(a).toLowerCase(), groupOf(b).toLowerCase()];
  if (!x || !y) return (!x) - (!y);
  return x.localeCompare(y);
}

// The banner over the list while devices wait for approval.
function renderPending(n) {
  $("pending").hidden = n === 0;
  if (!n) return;
  $("pending-title").textContent = t(n === 1 ? "pendingOne" : "pendingMany", { n });
  $("pending-go").textContent = t(filter === "pending" ? "showAll" : "view");
}

function card(d) {
  const li = el("li", "card " + String(d.s));
  const main = el("button", "card-main");
  main.type = "button";
  const body = el("span", "body");
  const name = el("span", "name", String(d.a));
  const meta = el("span", "meta");
  const badge = stateBadge(d);
  const rest = el("span", "rest", `${osOf(d)[0]}${screenOf(d)}`);
  if (badge) meta.append(badge);
  meta.append(rest);
  // A waiting device: when it asked.
  if (d.s === "pending" && typeof d.w === "number") rest.append(" · ", t("seen", { ago: ago(d.w) }));
  body.append(name, meta);
  const chev = icon("i-chevron");
  chev.classList.add("chev");
  main.append(osBadge(d), body, chev);
  const last = lastLine(d);
  if (last) main.append(last);
  main.setAttribute("aria-label", t("openActions", { name: d.a, state: stateText(d), os: osOf(d)[0] }));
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
  const badge = stateBadge(d);
  $("sheet-sub").replaceChildren(...(badge ? [badge] : []), osOf(d)[0]);
  const facts = $("sheet-facts");
  facts.replaceChildren();
  fact(facts, t("factId"), String(d.id), true);
  if (typeof d.w === "number") fact(facts, t("factSeen"), `${ago(d.w)} (${new Date(d.w).toLocaleString(locale())})`);
  if (d.s === "pending") fact(facts, t("factFp"), String(d.f || t("unknown")), "fingerprint");
  if (screenWord(d)) fact(facts, t("factDisplay"), screenWord(d));
  if (d.l && typeof d.l === "object") {
    fact(facts, t("factLast"), t("factLastText", { op: opText(d.l.op), r: resultText(d.l.r), at: clock(d.l.t) }));
  }
  // Health alerts (`/alert`): `ha` is [disk free %, memory in use %] and `hc` [CPU in use %,
  // battery %], sent only while the offline alert is on and the health alerts are not turned off.
  // A bot before 1.10.0 sends no `hc`.
  if (d.wt === 1 && Array.isArray(d.ha) && d.ha.length === 2) {
    const limits = { d: Number(d.ha[0]), m: Number(d.ha[1]) };
    if (Array.isArray(d.hc) && d.hc.length === 2) {
      limits.c = Number(d.hc[0]);
      limits.b = Number(d.hc[1]);
      fact(facts, t("factHealthAll"), t("factHealthAllText", limits));
    } else {
      fact(facts, t("factHealth"), t("factHealthText", limits));
    }
  }
  const ops = $("sheet-ops");
  ops.replaceChildren();
  if (d.s === "pending") ops.append(button(t("approve"), "op op-primary", "i-check", () => act("approve", d)));
  for (const [op, label, ic] of OPS[d.s] || []) ops.append(button(t(label), "op", ic, () => act(op, d)));
  // Offline alert (`/watch`): the bot asks the device every 10 minutes and says when it stops
  // answering. `wt`: it is on. Live mode only: the bot that serves the page knows the action.
  if (live && d.s === "authorized") {
    const on = d.wt === 1;
    ops.append(button(t(on ? "watchOff" : "watchOn"), "op", "i-alert", () => act("watch", d, { on: !on })));
  }
  // `sc`: remote desktop is on, so the device can send one picture of its screen to the chat. It
  // asks the person at the device like a view session; an older agent gets an update note.
  if (d.s === "authorized" && d.sc === 1) {
    // `sp`: an agent from 1.10.0 with several screens; a small selector beside the button picks
    // one, or all of a session. Without it the bot takes the default screen or asks in the chat.
    const pick = shotPicker(d);
    ops.append(button(t("screenshot"), "op", "i-camera", () => act("screenshot", d, pick && pick.value ? { scr: pick.value } : undefined)));
    if (pick) ops.append(pick);
  }
  renderUpdate(d);
  const fileOps = $("sheet-file-ops");
  fileOps.replaceChildren();
  // The bot sends `fs` when the device can take a file; the upload needs the live endpoint.
  if (live && d.s === "authorized" && d.fs === 1) {
    fileOps.append(button(t("sendFile"), "op", "i-upload", () => pickFile(d)));
  }
  renderSendTo(d);
  // `fg`: the device lists its Downloads folder; the list and the files come in the chat.
  if (live && d.s === "authorized" && d.fg === 1) {
    fileOps.append(button(t("getFile"), "op", "i-download", () => act("filelist", d)));
  }
  renderFolders(d);
  renderFiles(d);
  renderFileHelp(d);
  // Each card opens with the help closed; it stays as the person leaves it while the card is open.
  $("sheet-fhelp").open = false;
  renderDesk(d);
  renderWake(d);
  // Each card opens with the ready actions help closed (renderActions keeps it only for a new list).
  delete $("sheet-actions").dataset.dev;
  renderActions(d);
  const danger = $("sheet-danger");
  danger.replaceChildren();
  // Every one of these asks first (WARN). Only Reject and Delete are red.
  const red = (op) => op === "delete";
  for (const [op, label, ic] of DANGER[d.s] || []) danger.append(button(t(label), red(op) ? "btn danger" : "btn neutral", ic, () => act(op, d)));
  if (MORE[d.s]) {
    const more = el("details", "more-ops");
    const list = el("div", "more-ops-list");
    for (const [op, label, ic] of MORE[d.s]) {
      const cls = red(op) ? "btn danger" : EDIT[op] ? "btn neutral calm" : "btn neutral";
      list.append(button(t(label), cls, ic, () => (EDIT[op] ? openEdit(op, d) : act(op, d))));
    }
    more.append(el("summary", "", t("moreOps")), list);
    danger.append(more);
  }
  renderPlans(d);
  $("sheet-edit").hidden = true;
  renderTabs(d, fileOps.childElementCount > 0);
  $("scrim").hidden = false;
  $("sheet").hidden = false;
  document.body.classList.add("locked");
  nativeButtons(false);
  if (at("6.1")) tg.BackButton.show();
  $("sheet-close").focus();
}

// The bot sends `u` only when a newer release is known (ADR 0024): one line over the tabs, seen
// in every tab. After Update the device's last result is "started" until it answers again.
function renderUpdate(d) {
  const box = $("sheet-update");
  const v = d.s === "authorized" && typeof d.u === "string" ? d.u : null;
  box.hidden = !v;
  if (!v) return;
  const started = !!(d.l && d.l.op === "update" && d.l.r === "executing");
  box.classList.toggle("started", started);
  $("sheet-update-text").textContent = t(started ? "updateStarted" : "updateLine", { v });
  $("sheet-update-label").textContent = t("updateTo", { v });
}

// Scheduled commands (`/schedule`), read-only: `pl` holds [number, every day (1) or once (0),
// clock time, command], and the group label fifth for a schedule of the device's group; `tz` is
// the owner's zone, such as UTC+04:00. The chat changes them.
const PLAN_OP = { restart: "planRestart", shutdown: "planShutdown", update: "planUpdate", status: "planStatus", uptime: "planUptime" };
function renderPlans(d) {
  const box = $("sheet-plans");
  const list = $("sheet-plans-list");
  list.replaceChildren();
  const plans = d.s === "authorized" && Array.isArray(d.pl) ? d.pl.filter((p) => Array.isArray(p) && (p.length === 4 || p.length === 5)) : [];
  const tz = snap && typeof snap.tz === "string" ? snap.tz : "UTC";
  for (const [n, daily, at, op, group] of plans) {
    const what = PLAN_OP[op] ? t(PLAN_OP[op]) : String(op);
    const plan = t(daily === 1 ? "planDaily" : "planOnce", { n: Number(n), at: String(at), tz, op: what });
    list.append(el("li", "", typeof group === "string" ? t("planGroup", { plan, g: group }) : plan));
  }
  box.hidden = plans.length === 0;
}

// Rename and Group: the field's label, hint, longest text (the bot's limits) and first value.
const EDIT = {
  rename: { label: "renameLabel", hint: "renameHint", max: 32, value: (d) => String(d.a) },
  group: { label: "groupLabel", hint: "groupHint", max: 16, value: (d) => groupOf(d) },
};
function openEdit(kind, d) {
  haptic("tap");
  const e = EDIT[kind];
  const form = $("sheet-edit");
  form.dataset.kind = kind;
  form.dataset.dev = String(d.id);
  $("sheet-edit-label").textContent = t(e.label, { name: d.a });
  $("sheet-edit-hint").textContent = t(e.hint);
  const input = $("sheet-edit-input");
  input.maxLength = e.max;
  input.value = e.value(d);
  form.hidden = false;
  input.focus();
  input.select();
}
// Save sends the text as it is; empty clears the name or the group. The bot checks it again.
function saveEdit(ev) {
  ev.preventDefault();
  const form = $("sheet-edit");
  const kind = form.dataset.kind;
  if (!EDIT[kind]) return;
  const text = $("sheet-edit-input").value.trim().slice(0, EDIT[kind].max);
  form.hidden = true;
  send(kind, form.dataset.dev, undefined, kind === "rename" ? { name: text } : { label: text });
}

// An approved device's card: Files, Checks and Power, one at a time. The last tab picked stays
// for the next card while the page is open; a card without file buttons has no Files tab. A
// pending device shows its facts, Approve and Reject together, without tabs.
let sheetTab = "files";
function renderTabs(d, files) {
  const tabbed = d.s === "authorized";
  $("sheet-tabs").hidden = !tabbed;
  $("tab-files").hidden = !files;
  if (!tabbed) {
    for (const p of document.querySelectorAll("#sheet .tab-panel")) p.hidden = p.dataset.panel === "files";
    return;
  }
  showTab(sheetTab === "files" && !files ? "checks" : sheetTab, false);
}

// `keep`: the person picked it, so the next card opens on it too.
function showTab(name, keep) {
  if (keep) sheetTab = name;
  for (const b of document.querySelectorAll("#sheet-tabs .tab")) {
    const on = b.dataset.tab === name;
    b.setAttribute("aria-selected", String(on));
    b.tabIndex = on ? 0 : -1;
  }
  for (const p of document.querySelectorAll("#sheet .tab-panel")) p.hidden = p.dataset.panel !== name;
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
  box.dataset.key = filesKey(d);
  box.hidden = !files;
  const where = listingPlace(d);
  const other = where.f !== "downloads";
  $("sheet-files-head").textContent = other ? t("filesHeadIn", { folder: folderText(where.f) }) : t("filesHead");
  renderPages(d, where);
  if (!files) return;
  if (files.length === 0) {
    list.append(el("li", "file-empty", other ? t("filesEmptyIn", { folder: folderText(where.f) }) : t("filesEmpty")));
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

// The folders an agent from 1.9.0 lists (`fx`), by their wire names; Downloads first.
const FOLDERS = ["downloads", "desktop", "documents", "pictures"];
const FOLDER_TEXT = { downloads: "folderDownloads", desktop: "folderDesktop", documents: "folderDocuments", pictures: "folderPictures" };
function folderText(f) {
  return t(FOLDER_TEXT[f] || "folderDownloads");
}

// `fw`: the folder and page of the listing in `fl`, `{f, p, n}` (n: pages). Without it, the
// newest files of Downloads, one page.
function listingPlace(d) {
  const w = d.fw && typeof d.fw === "object" ? d.fw : {};
  const f = FOLDERS.includes(w.f) ? w.f : "downloads";
  const p = Number.isInteger(w.p) && w.p >= 0 ? w.p : 0;
  const n = Number.isInteger(w.n) && w.n > p ? w.n : p + 1;
  return { f, p, n };
}

function filesKey(d) {
  return JSON.stringify([d.fl || null, d.fw || null, d.fx || 0, d.fb || 0, (snap ? snap.d : []).filter((x) => x.fb === 1).map((x) => x.id)]);
}

// One button per folder; the listed one is pressed. A tap lists that folder's newest files.
function renderFolders(d) {
  const box = $("sheet-folders");
  box.replaceChildren();
  box.hidden = !(live && d.s === "authorized" && d.fg === 1 && d.fx === 1);
  if (box.hidden) return;
  const shown = Array.isArray(d.fl) ? listingPlace(d).f : null;
  for (const f of FOLDERS) {
    const b = button(folderText(f), "fbtn fchip", "i-folder", () => act("filelist", d, { folder: f }));
    b.dataset.folder = f;
    b.setAttribute("aria-pressed", String(f === shown));
    box.append(b);
  }
}

// The screens of `sp`, `[session, monitor or null, width, height, primary]`, as the bot
// numbers them in the chat: one option per screen, then "All screens" for each session with
// more than one. The value is the pick the bot takes: `SESSION.MONITOR` or `SESSION.a`.
function shotPicker(d) {
  if (!Array.isArray(d.sp) || d.sp.length < 2) return null;
  const ok = (v) => Number.isInteger(v) && v >= 0;
  const rows = d.sp.filter((x) => Array.isArray(x) && ok(x[0]) && (x[1] === null || ok(x[1])));
  const sessions = [...new Set(rows.map((x) => x[0]))];
  const several = sessions.length > 1;
  const sel = el("select", "shot-pick");
  sel.setAttribute("aria-label", t("shotPickLabel"));
  let n = 0;
  for (const [session, monitor, w, h, primary] of rows) {
    const k = sessions.indexOf(session) + 1;
    let text;
    if (monitor === null) {
      text = several ? t("shotAllOf", { k }) : t("shotAll");
    } else {
      n += 1;
      const main = primary === 1;
      const key = several ? (main ? "shotScreenPrimaryIn" : "shotScreenIn") : main ? "shotScreenPrimary" : "shotScreen";
      text = t(key, { n, w, h, k });
    }
    const o = el("option", "", text);
    o.value = `${session}.${monitor === null ? "a" : monitor}`;
    sel.append(o);
  }
  return sel.options.length > 1 ? sel : null;
}

// Where Send from phone saves the files: `fp` (an agent from 1.10.0) shows one chip per
// folder, Downloads pressed until the person picks another. Each card starts at Downloads.
let sendFolder = "downloads";
function renderSendTo(d) {
  const box = $("sheet-send-to");
  const chips = $("sheet-send-folders");
  chips.replaceChildren();
  const dev = String(d.id);
  if (box.dataset.dev !== dev) sendFolder = "downloads";
  box.dataset.dev = dev;
  box.hidden = !(live && d.s === "authorized" && d.fs === 1 && d.fp === 1);
  if (box.hidden) {
    sendFolder = "downloads";
    return;
  }
  for (const f of FOLDERS) {
    const b = button(folderText(f), "fbtn fchip", "i-folder", () => {
      sendFolder = f;
      haptic("tap");
      renderSendTo(d);
    });
    b.dataset.folder = f;
    b.setAttribute("aria-pressed", String(f === sendFolder));
    chips.append(b);
  }
}

// Back and Next under a listing of more than one page.
function renderPages(d, where) {
  const box = $("sheet-files-pages");
  box.replaceChildren();
  box.hidden = !(Array.isArray(d.fl) && d.fx === 1 && where.n > 1);
  if (box.hidden) return;
  const go = (page) => () => act("filelist", d, { folder: where.f, page });
  const back = button(t("filesBack"), "fbtn", "i-chevron", go(where.p - 1));
  back.classList.add("back");
  back.disabled = where.p === 0;
  const next = button(t("filesNext"), "fbtn", "i-chevron", go(where.p + 1));
  next.append(next.firstChild);
  next.disabled = where.p + 1 >= where.n;
  box.append(back, el("p", "sub", t("filesPage", { p: where.p + 1, n: where.n })), next);
}

// "How files move": shown with any file button, closed until the person opens it; the rows show
// only the ways this device has.
function renderFileHelp(d) {
  const box = $("sheet-fhelp");
  const send = live && d.s === "authorized" && d.fs === 1;
  const get = live && d.s === "authorized" && d.fg === 1;
  box.hidden = !(send || get);
  if (box.hidden) return;
  const others = (snap ? snap.d : []).some((x) => x.s === "authorized" && x.fb === 1 && String(x.id) !== String(d.id));
  const shown = { send, list: get, down: get, chat: get, peer: get && d.fb === 1 && others };
  for (const li of box.querySelectorAll("[data-flow]")) li.hidden = !shown[li.dataset.flow];
}

// An open card gets a new listing as soon as the bot has it: the rest of the card stays as it
// is (scroll place, an open device choice for a file that is still listed).
function refreshSheetFiles() {
  if ($("sheet").hidden || !snap) return;
  const d = snap.d.find((x) => String(x.id) === $("sheet").dataset.dev);
  if (!d) return;
  if ($("sheet-files").dataset.key === filesKey(d)) return;
  renderFolders(d);
  renderFiles(d);
  renderFileHelp(d);
}

// Ready actions (`/action`): `ac` holds the names of the device's last listing. Each name's
// button asks first, as Restart does. "Show ready actions" asks the device for its list; it
// comes in the chat too. From agent 1.11.0 `acx` says, in the same order, whether each asks
// first (`c`) and needs a value that has no default (`v`); in live mode `acd` holds each
// description (`d`) and parameters (`p`) for a small form, and `ah` the last runs. The device
// checks every value against its own rules; the page only helps to fill them in.
const ACTION_NAME = /^[a-z0-9-]{1,32}$/;
const PARAM_KEY = /^[a-z0-9-]{1,32}$/;
function actionsKey(d) {
  return JSON.stringify([d.ac || null, d.acx || null, d.acd || null, d.ah || null]);
}
function renderActions(d) {
  const box = $("sheet-actions");
  // A new list keeps the help open if the person opened it; a new card opens with it closed.
  const keep = box.dataset.dev === String(d.id) && !!box.querySelector(".ahelp:not([hidden])");
  box.replaceChildren();
  box.dataset.key = actionsKey(d);
  box.dataset.dev = String(d.id);
  if (d.s !== "authorized") return;
  const all = Array.isArray(d.ac) ? d.ac : null;
  const names = all ? all.filter((n) => typeof n === "string" && ACTION_NAME.test(n)) : null;
  const none = !!names && names.length === 0;
  const head = el("div", "actions-head");
  head.append(el("p", "sub", t(none ? "actionsNone" : "actionsHead")));
  // No actions: the help shows at once, in place of an empty list. Otherwise the i opens it.
  const help = actionsHelp(!none);
  if (!none) {
    const info = el("button", "icon-btn info-btn");
    info.type = "button";
    info.id = "sheet-actions-info";
    info.setAttribute("aria-label", t("ahelpOpen"));
    info.setAttribute("aria-controls", help.id);
    info.append(icon("i-info"));
    const show = (on) => {
      help.hidden = !on;
      info.setAttribute("aria-expanded", String(on));
    };
    info.addEventListener("click", () => {
      haptic("tap");
      show(help.hidden);
    });
    help.querySelector(".ahelp-close").addEventListener("click", () => {
      show(false);
      info.focus();
    });
    show(keep);
    head.append(info);
  }
  box.append(head, help);
  const list = el("div", "ops");
  const notes = el("div", "action-notes");
  let chatOnly = false;
  for (const n of names || []) {
    const i = all.indexOf(n);
    const flags = actionFlags(d, i);
    const details = live ? actionDetails(d, i) : null;
    const b = button(n, "op", "i-pointer", () => startAction(d, n, flags, details));
    // sendData cannot carry a form: an action that needs a value runs from the chat.
    if (!live && flags.v) {
      b.disabled = true;
      b.setAttribute("aria-describedby", "sheet-actions-chat");
      chatOnly = true;
    }
    list.append(b);
    if (details && details.d) notes.append(el("p", "sub action-desc", `${n}: ${details.d}`));
  }
  list.append(button(t(names ? "actionsAgain" : "actionsShow"), "op", "i-refresh", () => act("actions", d)));
  box.append(list);
  if (chatOnly) {
    const line = el("p", "sub action-chat", t("actionsNeedChat"));
    line.id = "sheet-actions-chat";
    box.append(line);
  }
  if (notes.childElementCount) box.append(notes);
  const form = el("div", "edit action-form");
  form.id = "sheet-action-form";
  form.hidden = true;
  box.append(form);
  if (live) renderRecentRuns(box, d);
}

// `acx[i]` as {c, v}; an older bot or agent sends none: it asks first and needs no values.
function actionFlags(d, i) {
  const x = Array.isArray(d.acx) && d.acx.length === d.ac.length ? d.acx[i] : null;
  return { c: !(x && x.c === 0), v: !!(x && x.v === 1) };
}

// `acd[i]` as {d, p} with the parameters that the page can show, or null.
function actionDetails(d, i) {
  const x = Array.isArray(d.acd) && d.acd.length === d.ac.length ? d.acd[i] : null;
  if (!x || typeof x !== "object") return null;
  const params = Array.isArray(x.p) ? x.p.filter((p) => p && typeof p.key === "string" && PARAM_KEY.test(p.key) && ["choice", "int", "text"].includes(p.kind)) : [];
  return { d: typeof x.d === "string" ? x.d : "", p: params };
}

// A tap on an action: its form when it has parameters (live mode), else the question or, for
// `confirm = false`, the run at once.
function startAction(d, n, flags, details) {
  if (details && details.p.length) return openActionForm(d, n, flags, details);
  runAction(d, n, flags, []);
}

function runAction(d, n, flags, vals) {
  const extra = { act: n };
  if (vals.length) extra.vals = vals;
  if (!flags.c) {
    haptic("tap");
    return send("runaction", String(d.id), undefined, extra);
  }
  act("runaction", d, extra);
}

// One field per parameter, the defaults filled in. Run checks only what the page can see (a
// choice, a whole number in range, a text's length and its first character); the device checks
// each value against its own rules.
function openActionForm(d, n, flags, details) {
  haptic("tap");
  const form = $("sheet-action-form");
  form.replaceChildren();
  form.hidden = false;
  form.dataset.act = n;
  form.append(el("p", "action-form-title", t("actionFormHead", { action: n })));
  if (details.d) form.append(el("p", "sub", details.d));
  const fields = [];
  for (const p of details.p) {
    const id = `af-${p.key}`;
    const label = el("label", "", typeof p.label === "string" && p.label ? p.label : p.key);
    label.htmlFor = id;
    let input;
    if (p.kind === "choice") {
      input = el("select", "");
      for (const v of Array.isArray(p.values) ? p.values : []) {
        if (typeof v !== "string") continue;
        const o = el("option", "", v);
        o.value = v;
        input.append(o);
      }
      if (typeof p.default === "string") input.value = p.default;
    } else if (p.kind === "int") {
      input = el("input", "");
      input.type = "number";
      input.step = "1";
      if (Number.isSafeInteger(p.min)) input.min = String(p.min);
      if (Number.isSafeInteger(p.max)) input.max = String(p.max);
      input.inputMode = "numeric";
      if (Number.isSafeInteger(p.default)) input.value = String(p.default);
    } else {
      input = el("input", "");
      input.type = "text";
      input.autocomplete = "off";
      input.spellcheck = false;
      if (Number.isInteger(p.max_len)) input.maxLength = p.max_len;
      if (typeof p.hint === "string") input.placeholder = p.hint;
      if (typeof p.default === "string") input.value = p.default;
    }
    input.id = id;
    input.dataset.key = p.key;
    form.append(label, input);
    fields.push({ p, input });
  }
  const err = el("p", "sub action-form-error");
  err.setAttribute("role", "alert");
  err.hidden = true;
  form.append(el("p", "sub", t("actionFormCheck")), err);
  const row = el("div", "edit-ops");
  const go = el("button", "btn primary", t("actionFormRun"));
  go.type = "button";
  const cancel = el("button", "btn", t("editCancel"));
  cancel.type = "button";
  cancel.addEventListener("click", () => {
    form.hidden = true;
    form.replaceChildren();
  });
  go.addEventListener("click", () => {
    const vals = [];
    for (const { p, input } of fields) {
      const v = String(input.value);
      const why = checkValue(p, v);
      if (why) {
        err.textContent = why;
        err.hidden = false;
        input.focus();
        haptic("error");
        return;
      }
      vals.push({ k: p.key, v });
    }
    err.hidden = true;
    runAction(d, n, flags, vals);
  });
  row.append(go, cancel);
  form.append(row);
  if (fields.length) fields[0].input.focus();
}

// What the page can see is wrong with a value, or "".
function checkValue(p, v) {
  const name = typeof p.label === "string" && p.label ? p.label : p.key;
  if (p.kind === "choice") return Array.isArray(p.values) && p.values.includes(v) ? "" : t("actionValueChoice", { name });
  if (p.kind === "int") {
    const ok = /^-?[0-9]{1,19}$/.test(v) && Number(v) >= p.min && Number(v) <= p.max;
    return ok ? "" : t("actionValueRange", { name, min: p.min, max: p.max });
  }
  if (v === "" || v.startsWith("-") || /[\u0000-\u001f\u007f]/.test(v)) return t("actionValueText", { name });
  if (new TextEncoder().encode(v).length > (p.max_len || 100)) return t("actionValueLong", { name, n: p.max_len || 100 });
  return "";
}

// `ah`: the device's last runs that the bot saw, newest first (no values, no output).
function renderRecentRuns(box, d) {
  const runs = Array.isArray(d.ah) ? d.ah.filter((r) => r && typeof r.a === "string" && ACTION_NAME.test(r.a) && Number.isFinite(r.t)) : [];
  if (!runs.length) return;
  const wrap = el("div", "plans action-runs");
  wrap.id = "sheet-action-runs";
  wrap.append(el("p", "group-title", t("actionsRecent")));
  const ul = el("ul", "plan-list");
  for (const r of runs.slice(0, 20)) {
    const secs = Number.isFinite(r.d) ? (r.d / 1000).toFixed(1) : "?";
    const line = `${clock(r.t)} · ${r.a} · ${t("actionSecs", { n: secs })} · ${runOutcome(String(r.o || ""))}`;
    ul.append(el("li", "", line));
  }
  wrap.append(ul);
  box.append(wrap);
}

// The bot's outcome words in the page's language.
function runOutcome(o) {
  let m;
  if ((m = /^exit (-?\d+)$/.exec(o))) return t("outcomeExit", { code: m[1] });
  if ((m = /^signal (\d+)$/.exec(o))) return t("outcomeSignal", { n: m[1] });
  if (o === "stopped at time limit") return t("outcomeTime");
  if (o === "result unknown") return t("outcomeUnknown");
  if (o.startsWith("failed: ")) return t("outcomeFailed", { why: o.slice(8) });
  if (o.startsWith("refused: ")) return t("outcomeRefused", { why: o.slice(9) });
  return o;
}

// What a ready action is, what a run does, how to add one, and the README's section.
const ACTIONS_GUIDE = "https://github.com/tabrizgulmammadov/devicemesh#ready-actions";
function actionsHelp(closable) {
  const help = el("div", "ahelp");
  help.id = "sheet-actions-help";
  help.setAttribute("role", "region");
  help.setAttribute("aria-label", t("ahelpHead"));
  help.append(el("p", "", t("ahelpWhat")), el("p", "", t("ahelpRun")), el("p", "", t("ahelpAdd")));
  const row = el("div", "ahelp-row");
  // Telegram opens the page in the browser; outside Telegram it is a plain link.
  const link = el("a", "btn text ahelp-link", t("ahelpGuide"));
  link.href = ACTIONS_GUIDE;
  link.target = "_blank";
  link.rel = "noopener noreferrer";
  link.addEventListener("click", (e) => {
    if (!tg || !at("6.1")) return;
    e.preventDefault();
    tg.openLink(ACTIONS_GUIDE);
  });
  row.append(link);
  if (closable) {
    const close = el("button", "btn text ahelp-close", t("close"));
    close.type = "button";
    row.append(close);
  }
  help.append(row);
  return help;
}

// `wk`: the bot has not heard from the device lately and knows its network card. Wake asks
// another device in the same network to send the Wake-on-LAN signal; the bot's answer names it.
function renderWake(d) {
  const box = $("sheet-wake");
  box.replaceChildren();
  box.hidden = !(d.s === "authorized" && d.wk === 1);
  if (box.hidden) return;
  const list = el("div", "ops");
  list.append(button(t("wake"), "op", "i-power", () => act("wake", d)));
  box.append(el("p", "sub", t("wakeHint")), list);
}

// The device of the open card, as the newest list has it.
function sheetDevice() {
  if ($("sheet").hidden || !snap) return null;
  return snap.d.find((x) => String(x.id) === $("sheet").dataset.dev) || null;
}

// An open card gets a new list of actions, and the update line its new state, as soon as the
// bot has them.
function refreshSheetActions() {
  const d = sheetDevice();
  if (!d) return;
  renderUpdate(d);
  if ($("sheet-actions").dataset.key === actionsKey(d)) return;
  // An open form stays while the person fills it in.
  if (!$("sheet-actions").querySelector("#sheet-action-form:not([hidden])")) renderActions(d);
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
    // A receiver from 1.10.0 (`fp`) asks for its folder next; an older one takes Downloads.
    const go = o.fp === 1 ? () => pickFolder(li, d, n, f, o) : () => sendToDevice(d, o, n, f, "downloads");
    row.append(button(String(o.a), "fbtn fbtn-primary", "i-device", go));
  }
  row.append(button(t("fileCancel"), "fbtn", "i-close", () => renderFiles(d)));
  pick.append(row);
  li.replaceChildren(li.firstChild, pick);
}

// One button per folder of the receiver, Downloads first, in place of the device buttons.
function pickFolder(li, d, n, f, to) {
  haptic("tap");
  const pick = el("div", "file-pick");
  pick.append(el("p", "sub", t("filePickFolder", { file: f.n, name: to.a })));
  const row = el("div", "file-acts");
  for (const folder of FOLDERS) {
    const b = button(folderText(folder), "fbtn fbtn-primary", "i-folder", () => sendToDevice(d, to, n, f, folder));
    b.dataset.folder = folder;
    row.append(b);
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
async function sendToDevice(d, to, n, f, folder) {
  if (busy) return;
  busy = true;
  document.body.classList.add("busy");
  const dev = String(d.id);
  const before = lastAt(dev);
  // Downloads is not named, so an older bot takes the action as before.
  const into = FOLDERS.includes(folder) && folder !== "downloads" ? folder : null;
  try {
    const extra = { n, to: String(to.id) };
    if (into) extra.into = into;
    const j = await post("peersend", dev, null, extra);
    closeSheet();
    const sending = into ? t("fileToDeviceIn", { name: to.a, folder: folderText(into) }) : t("fileToDevice", { name: to.a });
    toast(j.text || sending, "ok");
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
  // The long Mac note: only after the screen view got no picture from this Mac (screen.js), or
  // without the live page, where the screen opens in a viewer app and the page cannot tell.
  const mac = String(d.o || "").toLowerCase() === "macos";
  $("sheet-desk-mac").hidden = !mac || (live && !noPicture.has(String(d.id)));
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
// With `jp` the device shows a QR code and the person types the code that Telegram shows. Without
// it the bot cannot pair a device (no relay or no live page): the button under the steps asks the
// bot, which says in the chat what it lacks. Pairing by code ended in 1.5.0.
function pairSteps(os) {
  const jp = joinCmds();
  return jp ? joinSteps(os, jp) : [[t("pairNeedsBot"), [], ""]];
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
  // The Mac note has its own place, #sheet-desk-mac.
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
  // With QR pairing the steps say it all; without it, a button asks the bot what it lacks.
  const join = !!joinCmds();
  guideDrawn = guideState(os);
  const known = !!os;
  $("guide-none").hidden = known;
  $("guide-steps").hidden = !known;
  $("guide-go").hidden = !known || join;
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
const DIALS = new Set(["status", "uptime", "netdiag", "publicip", "restart", "shutdown", "rotatekey", "update", "desktop", "desktopstop", "runaction"]);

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
  if (extra && typeof extra.on === "boolean") a.on = extra.on;
  if (extra && typeof extra.name === "string") a.name = extra.name;
  if (extra && typeof extra.label === "string") a.label = extra.label;
  if (extra && typeof extra.folder === "string") a.folder = extra.folder;
  if (extra && typeof extra.into === "string") a.into = extra.into;
  if (extra && Number.isInteger(extra.page)) a.page = extra.page;
  if (extra && typeof extra.act === "string") a.act = extra.act;
  // A ready action's values: at most 5, as the bot reads them.
  if (extra && Array.isArray(extra.vals) && extra.vals.length) a.vals = extra.vals.slice(0, 5).map((x) => ({ k: String(x.k), v: String(x.v) }));
  if (extra && typeof extra.scr === "string" && /^\d+\.(\d+|a)$/.test(extra.scr)) a.scr = extra.scr;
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
    refreshSheetActions();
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
          showTab("files", true);
          refreshSheetFiles();
          $("sheet-files").scrollIntoView({ block: "start" });
        }
      }
      // The list of ready actions came: its buttons open in the card's Power tab.
      if (d.l.op === "actions" && d.l.r === "ok" && !busy) {
        if ($("sheet").hidden) openSheet(d);
        if ($("sheet").dataset.dev === dev) {
          showTab("power", true);
          refreshSheetActions();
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
// sends it to the device, and the device's helper saves it in the user's Downloads folder, or in
// the folder picked beside the button (`fp`).
function pickFile(d) {
  const input = $("file-pick");
  input.value = "";
  input.dataset.dev = String(d.id);
  input.dataset.folder = d.fp === 1 && FOLDERS.includes(sendFolder) ? sendFolder : "downloads";
  input.click();
}

$("file-pick").addEventListener("change", () => {
  const input = $("file-pick");
  const files = input.files ? [...input.files] : [];
  const d = snap && snap.d.find((x) => String(x.id) === input.dataset.dev);
  if (files.length === 0 || !d) return;
  sendFiles(d, files, FOLDERS.includes(input.dataset.folder) ? input.dataset.folder : "downloads");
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
async function sendFiles(d, files, folder) {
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
      const took = await uploadFile(dev, file, (p) => xfer(title, t("fileUploading", { p }), p), folder);
      // null: the bot answered 504 and goes on sending; the result still comes.
      const sending = folder && folder !== "downloads" ? t("fileToDeviceIn", { name: d.a, folder: folderText(folder) }) : t("fileToDevice", { name: d.a });
      xfer(title, took === null ? t("fileStillWorking") : sending);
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
function uploadFile(dev, file, progress, folder) {
  return new Promise((resolve, reject) => {
    const q = new URLSearchParams({ dev, name: file.name, lang: LANG });
    // Downloads is not named, so an older bot takes the upload as before.
    if (FOLDERS.includes(folder) && folder !== "downloads") q.set("folder", folder);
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
      const f = extra && FOLDERS.includes(extra.folder) ? extra.folder : "downloads";
      toast(f === "downloads" ? t("filesInChat") : t("filesInChatIn", { folder: folderText(f) }), "ok");
      // The bot waits up to 90 s for the device: watch a little longer, for the listing only.
      watchResult(dev, before, 40, "files");
    } else if (op === "actions" && !j.text) {
      toast(t("actionsInChat"), "ok");
      watchResult(dev, before, 20, "actions");
    } else if (op === "screenshot" && !j.text) {
      toast(t("shotInChat"), "ok");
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

// The setup page (live mode, an account without a setup): one tap, no fields.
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
  const err = $("setup-error");
  const say = (text) => {
    err.textContent = text;
    err.hidden = false;
    haptic("error");
  };
  err.hidden = true;
  busy = true;
  document.body.classList.add("busy");
  const go = $("setup-go");
  go.disabled = true;
  go.textContent = t("setupChecking");
  try {
    const j = await postAction(JSON.stringify({ v: 2, op: "setup" }));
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
  confirmThen(warn(d, extra), go);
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
  if (/has no relay/i.test(why)) return t("joinNoRelay");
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

$("pending-go").addEventListener("click", () => {
  haptic("tap");
  filter = filter === "pending" ? "all" : "pending";
  render();
});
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
$("sheet-update-go").addEventListener("click", () => {
  const d = sheetDevice();
  if (d && typeof d.u === "string") act("update", d);
});
$("sheet-edit").addEventListener("submit", saveEdit);
$("sheet-edit-cancel").addEventListener("click", () => ($("sheet-edit").hidden = true));
for (const b of document.querySelectorAll("#sheet-tabs .tab")) {
  b.addEventListener("click", () => {
    haptic("tap");
    showTab(b.dataset.tab, true);
  });
  // Arrow keys move between the tabs that show, as in a tab list.
  b.addEventListener("keydown", (e) => {
    const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
    if (!step) return;
    e.preventDefault();
    const tabs = [...document.querySelectorAll("#sheet-tabs .tab")].filter((x) => !x.hidden);
    const next = tabs[(tabs.indexOf(b) + step + tabs.length) % tabs.length];
    showTab(next.dataset.tab, true);
    next.focus();
  });
}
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
