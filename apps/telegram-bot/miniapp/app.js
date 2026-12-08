"use strict";
// ADR 0011, ADR 0013: the page only shows the bot's snapshot and sends one action with sendData.
// Text goes in with textContent only, never as HTML.

const tg = window.Telegram && window.Telegram.WebApp;
const $ = (id) => document.getElementById(id);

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

// What the owner can ask for each state. The bot checks the state again. Approve, revoke,
// restart and shutdown only ask: the owner confirms with a button in the chat (ADR 0013).
const ACTIONS = {
  authorized: [
    ["status", "Status"],
    ["uptime", "Uptime"],
    ["netdiag", "Net diag"],
    ["publicip", "Public IP"],
    ["restart", "Restart"],
    ["shutdown", "Shut down"],
    ["revoke", "Revoke"],
  ],
  pending: [
    ["approve", "Approve"],
    ["revoke", "Reject"],
  ],
};
const DANGER = new Set(["restart", "shutdown", "revoke"]);

function time(ms) {
  return new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
}

function render(snap) {
  const list = $("devices");
  list.replaceChildren();
  $("asof").textContent = "As of " + new Date(snap.t).toLocaleString();
  $("empty").hidden = snap.d.length > 0;
  const open = typeof snap.p === "number" && snap.p > Date.now();
  $("pairing").hidden = !open;
  if (open) {
    $("pairing").textContent =
      "A pairing code is open until " + time(snap.p) + ". Tap Copy code under it in the chat.";
  }
  for (const d of snap.d) {
    const li = document.createElement("li");
    li.className = "card";
    const dot = document.createElement("span");
    dot.className = "dot " + String(d.s);
    const name = document.createElement("span");
    name.className = "name";
    name.textContent = d.a;
    const meta = document.createElement("span");
    meta.className = "meta";
    meta.textContent = [d.o, d.s, String(d.id).slice(0, 8)].join(" · ");
    li.append(dot, name, meta);
    if (d.l && typeof d.l === "object") {
      const last = document.createElement("span");
      last.className = "meta last";
      last.textContent = `Last: ${d.l.op} ${d.l.r} at ${time(d.l.t)} (output in the chat)`;
      li.append(last);
    }
    const ops = ACTIONS[d.s] || [];
    if (ops.length) {
      const row = document.createElement("div");
      row.className = "ops";
      for (const [op, label] of ops) {
        const b = document.createElement("button");
        b.type = "button";
        b.textContent = label;
        if (DANGER.has(op)) b.className = "danger";
        b.addEventListener("click", () => send(op, String(d.id)));
        row.append(b);
      }
      li.append(row);
    }
    list.append(li);
  }
}

// sendData closes the page; the bot answers in the chat.
function send(op, dev) {
  const data = JSON.stringify(dev ? { v: 1, op, dev } : { v: 1, op });
  if (tg && tg.sendData) tg.sendData(data);
}

function check(name, value) {
  const dt = document.createElement("dt");
  dt.textContent = name;
  const dd = document.createElement("dd");
  dd.textContent = value;
  $("checks").append(dt, dd);
}

const { raw, snap, error } = readSnapshot();
if (snap) render(snap);
if (tg) {
  tg.ready();
  tg.expand();
}

check("fragment keys", [...new URLSearchParams(location.hash.slice(1)).keys()].join(", ") || "(none)");
check("snapshot", snap ? `${snap.d.length} devices, ${raw.length} chars` : `missing: ${error}`);
check("page URL length", String(location.href.length));
check("WebApp version", tg ? tg.version : "no Telegram bridge");
check("platform", tg ? tg.platform : "-");
check("initData length", tg ? String(tg.initData.length) : "-");
check("sendData", tg && tg.sendData ? "available" : "missing");

$("refresh").addEventListener("click", () => send("devices"));
$("pair").addEventListener("click", () => send("pair"));
$("ping").addEventListener("click", () => send("ping"));
