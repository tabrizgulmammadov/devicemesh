"use strict";
// ADR 0031: the device's screen inside the Mini App, in live mode only. The bot is the viewer:
// the `screen` action sends the grant and returns a token, `screenstream` streams the picture
// as JPEG patches of the changed areas, `screeninput` sends the mouse and keys of control mode.
// Uses tg, $, API, live, el, icon, haptic, toast and post from app.js.

// Stream messages: a u32 big-endian length, then the kind and its body (apps/telegram-bot/src/screen.rs).
const M_STATUS = 1;
const M_SIZE = 2;
const M_PATCH = 3;
const M_TARGETS = 4;
// One H.264 frame from the device (ADR 0034): width, height (u16), key (u8), Annex B.
const M_VIDEO = 5;
// The device's answer to Paste text or Copy from device, as JSON (screen.rs text_json).
const M_TEXT = 6;
// Paste text sends at most this many characters (the protocol's MAX_TEXT_CHARS).
const MAX_TEXT = 4000;
// A text request that has no answer after this long says so.
const TEXT_WAIT_MS = 30000;
// Decoded frames waiting before deltas are dropped until the next key frame.
const MAX_DECODE_QUEUE = 8;
// A video decoder that shows no frame this long after its first key frame is given up for JPEG.
const VIDEO_WATCH_MS = 4000;
// No picture this long after the device connected: on a Mac, say what usually causes it.
const NO_PICTURE_MS = 10000;
// The bot ends a screen stream after 15 minutes (live.rs STREAM_TIMEOUT). A stream that ran this
// long and ends while the owner still looks at it gets a new session without a press.
const RENEW_AFTER_MS = 14 * 60 * 1000;
const S_CONNECTED = 1;
const S_ENDED = 2;
// The device dropped input (ADR 0034): a notice, the picture stays.
const S_NOTICE = 3;
// The bot sends at most this many pixels across. More costs the bot's CPU and the network far
// more than it adds: the bot scales and encodes every pixel, and a phone shows about this many.
const MAX_STREAM_WIDTH = 1600;
// Device pixels per CSS pixel that are worth sending: a 3x phone gets 2x.
const MAX_STREAM_RATIO = 2;
// After a click, a screen that sends nothing for this long may not take input (macOS).
const NO_CHANGE_MS = 2500;
// Input goes out in batches, one request at most this often.
const INPUT_EVERY_MS = 30;
// Browser wheel pixels per wheel notch (the same as DeviceMesh Viewer for touchpads).
const PIXELS_PER_NOTCH = 50;
// A touch held this long without moving is a right click.
const LONG_PRESS_MS = 550;
// The picture zooms from fit (1) to this many times, in both modes.
const ZOOM_MAX = 4;
// One zoom button press multiplies or divides by this.
const ZOOM_STEP = 1.5;
// A zoomed picture asks for this many pixels across at most (the bot's limit, screen.rs
// MAX_WIDTH), never more than the device's screen has.
const ZOOM_STREAM_MAX = 2560;
// Picture quality, kept on this phone: the width asked for, and on agent 1.6.0 or later the
// video's bits (the bot's `q`: 0 fast, 1 balanced, 2 sharp). Sharp asks for the device's own
// pixels, up to the bot's limit.
const QUALITY_KEY = "devicemesh.screen-quality";
const QUALITY_Q = { fast: 0, balanced: 1, sharp: 2 };
const QUALITY_WIDTH = { fast: 1280, balanced: MAX_STREAM_WIDTH, sharp: ZOOM_STREAM_MAX };
const QUALITY_RATIO = { fast: 1.5, balanced: MAX_STREAM_RATIO, sharp: 3 };
// The new width goes out once the zoom stays put this long.
const WIDEN_AFTER_MS = 400;
// In control mode with the mouse, a zoomed picture moves when the pointer is this close to an edge.
const EDGE_PX = 48;
const EDGE_STEP_PX = 16;

// KeyboardEvent.code to USB HID usage IDs (keyboard page), the key codes of the desktop protocol.
const HID = (() => {
  const m = {
    Enter: 0x28, NumpadEnter: 0x28, Escape: 0x29, Backspace: 0x2a, Tab: 0x2b, Space: 0x2c,
    Minus: 0x2d, Equal: 0x2e, BracketLeft: 0x2f, BracketRight: 0x30, Backslash: 0x31,
    Semicolon: 0x33, Quote: 0x34, Backquote: 0x35, Comma: 0x36, Period: 0x37, Slash: 0x38,
    CapsLock: 0x39, PrintScreen: 0x46, ScrollLock: 0x47, Pause: 0x48, Insert: 0x49, Home: 0x4a,
    PageUp: 0x4b, Delete: 0x4c, End: 0x4d, PageDown: 0x4e, ArrowRight: 0x4f, ArrowLeft: 0x50,
    ArrowDown: 0x51, ArrowUp: 0x52, NumLock: 0x53, NumpadDecimal: 0x37,
    ControlLeft: 0xe0, ShiftLeft: 0xe1, AltLeft: 0xe2, MetaLeft: 0xe3,
    ControlRight: 0xe4, ShiftRight: 0xe5, AltRight: 0xe6, MetaRight: 0xe7,
  };
  for (let i = 0; i < 26; i++) m["Key" + String.fromCharCode(65 + i)] = 0x04 + i;
  for (let i = 1; i <= 9; i++) {
    m["Digit" + i] = 0x1e + i - 1;
    m["Numpad" + i] = 0x1e + i - 1;
  }
  m.Digit0 = 0x27;
  m.Numpad0 = 0x27;
  for (let i = 1; i <= 12; i++) m["F" + i] = 0x3a + i - 1;
  return m;
})();
const SHIFT = 0xe1;

// Typed text (the phone keyboard) on a US layout: [usage, shift].
const CHARS = (() => {
  const m = { " ": [0x2c, 0], "\n": [0x28, 0] };
  for (let i = 0; i < 26; i++) {
    m[String.fromCharCode(97 + i)] = [0x04 + i, 0];
    m[String.fromCharCode(65 + i)] = [0x04 + i, 1];
  }
  "1234567890".split("").forEach((c, i) => (m[c] = [0x1e + i, 0]));
  "!@#$%^&*()".split("").forEach((c, i) => (m[c] = [0x1e + i, 1]));
  const pairs = [["-", "_", 0x2d], ["=", "+", 0x2e], ["[", "{", 0x2f], ["]", "}", 0x30], ["\\", "|", 0x31],
    [";", ":", 0x33], ["'", '"', 0x34], ["`", "~", 0x35], [",", "<", 0x36], [".", ">", 0x37], ["/", "?", 0x38]];
  for (const [a, b, u] of pairs) {
    m[a] = [u, 0];
    m[b] = [u, 1];
  }
  return m;
})();

const scr = {
  tk: null,
  dev: null,
  name: "",
  os: "",
  mode: "view",
  // The screen view asked Telegram for full screen (a phone), so closing it leaves full screen.
  madeFullscreen: false,
  control: false,
  abort: null,
  sw: 0,
  sh: 0,
  // Patches decode in parallel and are drawn in order.
  chain: Promise.resolve(),
  queue: [],
  sending: false,
  timer: 0,
  ended: true,
  frames: 0,
  pointers: new Map(),
  press: null,
  wheel: 0,
  // When the last click went out, for the macOS input hint; 0 once the hint showed.
  clicked: 0,
  hinted: false,
  // Zoom and pan of the picture in the stage, in CSS pixels; zoom 1 fits the stage.
  zoom: 1,
  panX: 0,
  panY: 0,
  // Two fingers: their distance and middle at the last move.
  pinch: null,
  // Control mode: where the last press went, as a share of the picture's width and height.
  tap: null,
  // While the phone keyboard is open: the picture keeps the size it had before, and the stage
  // height at the last layout, so a smaller stage scrolls the last press into view.
  typingFit: null,
  stageH: 0,
  // The picture width this stream asked for, the timer that asks again after a zoom, and
  // `noWiden` once the bot does not know the request.
  askedW: 0,
  widenTimer: 0,
  noWiden: false,
  // ADR 0034: H.264 from the device. `noVideo` once the bot, the device or the decoder could not;
  // the decoder, frames waiting for it while it starts, and the next timestamp.
  noVideo: false,
  // The bot is older than 1.6.0: no `q`, no screenquality.
  noQuality: false,
  decoder: null,
  videoQueue: null,
  videoTs: 0,
  skipToKey: false,
  // The size the decoder was set up for.
  videoW: 0,
  videoH: 0,
  // Where the drag that pans was at the last move: view mode, or control mode with the hand on.
  drag: null,
  // Control mode: the hand button is on, so the mouse or one finger moves the zoomed picture.
  hand: false,
  // The device's agent types text and reads its clipboard (snapshot `tx`, agent 1.9.0).
  textOk: false,
  // The open text panel: "paste" or "copy", and the timer of an answer the page waits for.
  textKind: null,
  textWait: 0,
};

// The console's background (app.css .screen --c-bg), for Telegram's header and bottom bar.
const CONSOLE_BG = "#0b0d10";

const canvas = () => $("screen-canvas");

// After this long with a "wait" status and no picture, the page says why it may wait:
// a device set to ask each time waits up to 30 s for the person at it.
const WAIT_NOTE_MS = 4000;
let waitNoteTimer = 0;

function hideWaitNote() {
  clearTimeout(waitNoteTimer);
  waitNoteTimer = 0;
  $("screen-wait-note").hidden = true;
}

function screenStatus(text, kind) {
  const s = $("screen-status");
  s.textContent = text;
  s.className = "screen-status " + (kind || "");
  s.hidden = !text;
  const note = $("screen-wait-note");
  if (!text || kind !== "wait") {
    hideWaitNote();
  } else if (!waitNoteTimer && note.hidden) {
    waitNoteTimer = setTimeout(() => {
      waitNoteTimer = 0;
      if (!scr.ended && scr.frames === 0 && !$("screen-status").hidden) note.hidden = false;
    }, WAIT_NOTE_MS);
  }
}

// Open the screen of device `d`. Control asks first, like a restart (app.js act).
async function openScreen(d, mode) {
  if (!live || busy) return;
  busy = true;
  document.body.classList.add("busy");
  try {
    const j = await post("screen", String(d.id), undefined, { mode });
    if (typeof j.tk !== "string" || !/^[0-9a-f]{64}$/.test(j.tk)) {
      throw new Error(j.text || t("noScreenSession"));
    }
    closeSheet();
    scr.tk = j.tk;
    scr.dev = String(d.id);
    scr.name = String(d.a);
    scr.os = String(d.o || "");
    scr.mode = mode;
    scr.noVideo = false;
    scr.textOk = d.tx === 1;
    showScreen();
    stream();
    haptic("success");
  } catch (e) {
    haptic("error");
    toast(t("notDone", { why: e.message || e }), "error");
  } finally {
    busy = false;
    document.body.classList.remove("busy");
  }
}

function showScreen() {
  $("screen-title").textContent = scr.name;
  $("screen-mode").textContent = t(scr.mode === "control" ? "modeControl" : "modeView");
  keyLabels();
  // app.css colors the mode chip: control acts on the device.
  $("screen").dataset.mode = scr.mode;
  $("screen").hidden = false;
  $("screen-retry").hidden = true;
  $("screen-keys").hidden = true;
  // Paste text and Copy from device: in the keys row, which shows in control mode only.
  $("screen-paste").hidden = !scr.textOk;
  $("screen-copy").hidden = !scr.textOk;
  closeText();
  document.body.classList.add("locked", "screen-open");
  nativeButtons(false);
  if (at("6.1")) tg.BackButton.show();
  if (at("7.7") && typeof tg.disableVerticalSwipes === "function") tg.disableVerticalSwipes();
  if (at("6.2") && typeof tg.enableClosingConfirmation === "function") tg.enableClosingConfirmation();
  // Telegram's header and bottom bar take the console's color (hex colors: Bot API 6.9).
  if (at("6.9")) tg.setHeaderColor(CONSOLE_BG);
  if (at("7.10")) tg.setBottomBarColor(CONSOLE_BG);
  // A phone shows the screen full screen, where Telegram turns the Mini App with the phone, so a
  // phone on its side shows the device's screen across (Bot API 8.0). Desktop apps keep their window.
  if (at("8.0") && (tg.platform === "ios" || tg.platform === "android")) {
    if (!tg.isFullscreen && typeof tg.requestFullscreen === "function") {
      scr.madeFullscreen = true;
      tg.requestFullscreen();
    }
    if (tg.isOrientationLocked && typeof tg.unlockOrientation === "function") tg.unlockOrientation();
  }
}

function hideScreen() {
  $("screen").hidden = true;
  // A session closed while waiting must not open the next one with the note already up.
  hideWaitNote();
  document.body.classList.remove("locked", "screen-open");
  nativeButtons(true);
  if (at("6.1")) tg.BackButton.hide();
  if (at("7.7") && typeof tg.enableVerticalSwipes === "function") tg.enableVerticalSwipes();
  if (at("6.2") && typeof tg.disableClosingConfirmation === "function") tg.disableClosingConfirmation();
  if (at("6.9")) tg.setHeaderColor("secondary_bg_color");
  if (at("7.10")) tg.setBottomBarColor("secondary_bg_color");
  // Only the full screen that the screen view asked for ends with it.
  if (scr.madeFullscreen) {
    scr.madeFullscreen = false;
    if (tg.isFullscreen && typeof tg.exitFullscreen === "function") tg.exitFullscreen();
  }
}

// End the session: the device's indicator goes away and the grant is spent.
function stopScreen() {
  if ($("screen").hidden) return false;
  const tk = scr.tk;
  scr.tk = null;
  scr.ended = true;
  if (scr.abort) scr.abort.abort();
  closeDecoder();
  clearTimeout(scr.timer);
  clearTimeout(scr.widenTimer);
  scr.queue = [];
  scr.typingFit = null;
  closeText();
  hideScreen();
  if (tk) {
    fetch(API + "/v1", {
      method: "POST",
      headers: { "Content-Type": "text/plain" },
      body: JSON.stringify({ init_data: tg.initData, key: PAGE_KEY, action: JSON.stringify({ v: 2, op: "screenstop", tk }) }),
      cache: "no-store",
      credentials: "omit",
      keepalive: true,
    }).catch(() => {});
  }
  return true;
}

function quality() {
  try {
    const q = localStorage.getItem(QUALITY_KEY);
    return Object.prototype.hasOwnProperty.call(QUALITY_Q, q) ? q : "balanced";
  } catch {
    return "balanced";
  }
}

function streamWidth() {
  const q = quality();
  const ratio = Math.min(QUALITY_RATIO[q], window.devicePixelRatio || 1);
  const across = Math.max(window.innerWidth, window.innerHeight) * ratio;
  return Math.max(320, Math.min(QUALITY_WIDTH[q], Math.round(across)));
}

// Another quality: kept on this phone, then the running stream gets the bits and the width.
async function pickQuality(q) {
  if (!Object.prototype.hasOwnProperty.call(QUALITY_Q, q)) return;
  try {
    localStorage.setItem(QUALITY_KEY, q);
  } catch {
    /* private mode: only this session */
  }
  $("screen-quality").value = q;
  haptic("tap");
  const tk = scr.tk;
  if (!tk || scr.ended) return;
  if (!scr.noQuality) {
    try {
      const r = await fetch(API + "/v1", {
        method: "POST",
        headers: { "Content-Type": "text/plain" },
        body: JSON.stringify({ init_data: tg.initData, key: PAGE_KEY, action: JSON.stringify({ v: 2, op: "screenquality", tk, q: QUALITY_Q[q] }) }),
        cache: "no-store",
        credentials: "omit",
      });
      // A bot older than this request refuses it: only the width follows.
      if (r.status === 400) scr.noQuality = true;
    } catch (_) {
      // The stream shows when the connection is gone.
    }
  }
  if (scr.tk === tk) widen();
}

// The width worth asking for at this zoom: zoomed in, the device's own pixels, so the picture
// stays sharp rather than a small picture made larger.
function wantedWidth() {
  const base = streamWidth();
  if (scr.zoom <= 1) return base;
  const cap = scr.sw ? Math.max(base, Math.min(ZOOM_STREAM_MAX, scr.sw)) : ZOOM_STREAM_MAX;
  return Math.round(Math.min(cap, base * scr.zoom));
}

function widenSoon() {
  clearTimeout(scr.widenTimer);
  scr.widenTimer = setTimeout(widen, WIDEN_AFTER_MS);
}

// Ask the running stream for the width of this zoom; a small change is not worth a new picture.
async function widen() {
  scr.widenTimer = 0;
  const tk = scr.tk;
  if (!tk || scr.ended || scr.noWiden) return;
  const w = wantedWidth();
  const small = Math.abs(w - scr.askedW) < scr.askedW * 0.15;
  if (w === scr.askedW || (small && w !== streamWidth())) return;
  try {
    const r = await fetch(API + "/v1", {
      method: "POST",
      headers: { "Content-Type": "text/plain" },
      body: JSON.stringify({ init_data: tg.initData, key: PAGE_KEY, action: JSON.stringify({ v: 2, op: "screenwidth", tk, w }) }),
      cache: "no-store",
      credentials: "omit",
    });
    // A bot older than this request refuses it: the picture keeps its width.
    if (r.status === 400) scr.noWiden = true;
    else if (r.ok && scr.tk === tk) scr.askedW = w;
  } catch (_) {
    // The stream shows when the connection is gone.
  }
}

// A new session for the same device and mode, in place of `tk` that the bot's time bound ended.
async function renewScreen(tk) {
  if (!live || document.hidden || scr.tk !== tk) return false;
  try {
    const j = await post("screen", scr.dev, undefined, { mode: scr.mode });
    if (typeof j.tk !== "string" || !/^[0-9a-f]{64}$/.test(j.tk) || scr.tk !== tk) return false;
    scr.tk = j.tk;
    stream(true);
    return true;
  } catch (_) {
    return false;
  }
}

async function stream(renew = false) {
  const tk = scr.tk;
  const began = Date.now();
  scr.ended = false;
  scr.sw = 0;
  scr.sh = 0;
  scr.frames = 0;
  scr.bytes = 0;
  scr.clicked = 0;
  scr.hinted = false;
  scr.pinch = null;
  scr.drag = null;
  if (!renew) {
    scr.zoom = 1;
    scr.hand = false;
  }
  clearTimeout(scr.widenTimer);
  scr.askedW = wantedWidth();
  applyZoom();
  scr.chain = Promise.resolve();
  closeDecoder();
  scr.abort = new AbortController();
  hideCursor();
  showMonitors([]);
  screenStatus(t("askingDevice"), "wait");
  rateWatch(tk);
  const ctx = canvas().getContext("2d", { alpha: false });
  let reason = t("botConnEnded");
  try {
    const r = await fetch(API + "/v1", {
      method: "POST",
      headers: { "Content-Type": "text/plain" },
      body: JSON.stringify({
        init_data: tg.initData,
        key: PAGE_KEY,
        action: JSON.stringify(streamAction(tk)),
      }),
      cache: "no-store",
      credentials: "omit",
      signal: scr.abort.signal,
    });
    if (r.status === 400 && QUALITY_Q[quality()] !== 1 && !scr.noQuality) {
      // A bot older than 1.6.0 refuses `q`: ask again without it.
      scr.noQuality = true;
      if (scr.tk === tk) stream();
      return;
    }
    if (r.status === 400 && wantsVideo()) {
      // A bot older than ADR 0034 refuses the field: ask again for JPEG.
      scr.noVideo = true;
      if (scr.tk === tk) stream();
      return;
    }
    if (!r.ok || !r.body) {
      let why = t("botAnswered", { status: r.status });
      try {
        const j = await r.json();
        if (j && typeof j.error === "string") why = j.error;
      } catch (_) {
        // Keep the status line.
      }
      throw new Error(why);
    }
    const reader = r.body.getReader();
    let buf = new Uint8Array(0);
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      scr.bytes += value.length;
      const joined = new Uint8Array(buf.length + value.length);
      joined.set(buf);
      joined.set(value, buf.length);
      buf = joined;
      let at0 = 0;
      while (buf.length - at0 >= 4) {
        const view = new DataView(buf.buffer, buf.byteOffset + at0);
        const n = view.getUint32(0);
        if (buf.length - at0 < 4 + n) break;
        if (n > 0) message(ctx, buf.subarray(at0 + 4, at0 + 4 + n));
        at0 += 4 + n;
      }
      buf = buf.slice(at0);
    }
  } catch (e) {
    if (e && e.name === "AbortError") return;
    reason = t("screenStopped", { why: e.message || e });
  }
  if (scr.tk !== tk) return;
  if (!scr.ended && Date.now() - began >= RENEW_AFTER_MS && (await renewScreen(tk))) return;
  if (scr.tk !== tk) return;
  if (!scr.ended) {
    scr.ended = true;
    screenStatus(reason, "bad");
  }
  $("screen-retry").hidden = false;
}

function message(ctx, m) {
  const kind = m[0];
  const view = new DataView(m.buffer, m.byteOffset, m.byteLength);
  if (kind === M_STATUS) {
    const code = m[1];
    const text = new TextDecoder().decode(m.subarray(2));
    if (code === S_ENDED) {
      scr.ended = true;
      // The bot adds the Mac permission hint when the end can come from a missing permission.
      screenStatus(text || t("sessionEnded"), "bad");
      $("screen-retry").hidden = false;
      haptic("error");
    } else if (code === S_NOTICE) {
      scr.hinted = true;
      toast(text, "error");
      haptic("error");
    } else if (code === S_CONNECTED) {
      screenStatus(scr.frames ? "" : t("waitingPicture"), "wait");
      noPictureWatch(scr.tk);
    } else {
      screenStatus(text || t("connecting"), "wait");
    }
  } else if (kind === M_SIZE && m.length >= 10) {
    const c = canvas();
    const sw = view.getUint16(5);
    const sh = view.getUint16(7);
    // The same screen at another width (a zoom): the old picture stays, scaled, until the new
    // one comes, rather than a black frame.
    let old = null;
    if (scr.frames && sw === scr.sw && sh === scr.sh && c.width && c.height) {
      old = document.createElement("canvas");
      old.width = c.width;
      old.height = c.height;
      old.getContext("2d").drawImage(c, 0, 0);
    }
    c.width = view.getUint16(1);
    c.height = view.getUint16(3);
    scr.sw = sw;
    scr.sh = sh;
    scr.control = m[9] === 1;
    $("screen-keys").hidden = !scr.control;
    c.classList.toggle("control", scr.control);
    applyZoom();
    if (old) {
      ctx.drawImage(old, 0, 0, c.width, c.height);
    } else {
      ctx.fillStyle = "#000";
      ctx.fillRect(0, 0, c.width, c.height);
    }
  } else if (kind === M_TARGETS) {
    try {
      const list = JSON.parse(new TextDecoder().decode(m.slice(1)));
      if (Array.isArray(list)) showMonitors(list);
    } catch (_) {
      // A broken list leaves the picker as it was.
    }
  } else if (kind === M_TEXT) {
    textAnswer(m.slice(1));
  } else if (kind === M_VIDEO && m.length > 6) {
    videoFrame(ctx, view.getUint16(1), view.getUint16(3), m[5] === 1, m.slice(6));
  } else if (kind === M_PATCH && m.length > 9) {
    const x = view.getUint16(1);
    const y = view.getUint16(3);
    const jpeg = new Blob([m.slice(9)], { type: "image/jpeg" });
    const image = createImageBitmap(jpeg);
    scr.chain = scr.chain
      .then(() => image)
      .then((bmp) => {
        ctx.drawImage(bmp, x, y);
        bmp.close();
        scr.clicked = 0;
        if (scr.frames++ === 0) screenStatus("");
      })
      .catch(() => {});
  }
}

// Frames and bytes a second, once a second, while this stream runs. Frames only for video: JPEG
// patches are parts of a picture. Nothing new is not a stuck stream: the device sends only changes.
function rateWatch(tk) {
  clearInterval(scr.rateTimer);
  const out = $("screen-rate");
  out.hidden = true;
  let frames = 0;
  let bytes = 0;
  let at = performance.now();
  scr.rateTimer = setInterval(() => {
    if (scr.tk !== tk || scr.ended) {
      clearInterval(scr.rateTimer);
      out.hidden = true;
      return;
    }
    const now = performance.now();
    const s = (now - at) / 1000;
    const fps = Math.round((scr.frames - frames) / s);
    const kb = Math.round((scr.bytes - bytes) / 1024 / s);
    frames = scr.frames;
    bytes = scr.bytes;
    at = now;
    if (!scr.frames) return;
    out.textContent = fps === 0 ? t("noChanges") : scr.decoder ? `${fps} fps · ${kb} KB/s` : `${kb} KB/s`;
    out.hidden = false;
  }, 1000);
}

// --- Monitors: the device's screens the page can switch to ---

function showMonitors(list) {
  const pick = $("screen-monitor");
  const ok = list.filter((t) => Number.isInteger(t.s) && Number.isInteger(t.m) && typeof t.l === "string");
  pick.replaceChildren();
  ok.forEach((t, i) => {
    const o = el("option", "", monitorText(t, i + 1));
    o.value = `${t.s}:${t.m}`;
    o.selected = t.on === true;
    pick.append(o);
  });
  // One monitor needs no picker.
  pick.hidden = ok.length < 2;
}

// "Screen 2 · 2560×1440 · main". A bot before 1.1.5 sends only the English label `l`.
function monitorText(m, n) {
  if (!Number.isInteger(m.w) || !Number.isInteger(m.h)) return `${n}. ${m.l}`;
  const parts = [t("screenN", { n })];
  parts.push(m.w > 0 && m.h > 0 ? `${m.w}×${m.h}` : t("screenChosen"));
  if (m.p === true) parts.push(t("screenMain"));
  const text = parts.join(" · ");
  return typeof m.g === "string" && m.g ? `${m.g} · ${text}` : text;
}

// Works in view mode too: choosing a screen is not input to the device.
function pickMonitor(value) {
  const [s, m] = value.split(":").map(Number);
  if (scr.ended || !scr.tk || !Number.isInteger(s) || !Number.isInteger(m)) return;
  screenStatus(t("switching"), "wait");
  scr.frames = 0;
  scr.queue.push(["t", s, m]);
  clearTimeout(scr.timer);
  scr.timer = 0;
  flushInput();
  // The same picture on the new screen sends no patch; do not leave the note up.
  setTimeout(() => {
    if (!scr.ended && scr.frames === 0) screenStatus("");
  }, 3000);
}

// No picture long after the device connected: a Mac without Screen Recording for the helper
// sends none. Say so, and keep waiting.
function noPictureWatch(tk) {
  clearTimeout(scr.picWatch);
  scr.picWatch = setTimeout(() => {
    if (scr.tk !== tk || scr.ended || scr.frames) return;
    if (String(scr.os).toLowerCase() !== "macos") return;
    // The device's card shows the long Mac note from now on (app.js renderDesk).
    if (typeof noPicture === "object") noPicture.add(scr.dev);
    screenStatus(
      t("macNoPicture"),
      "wait",
    );
  }, NO_PICTURE_MS);
}

// --- Video (ADR 0034) ---

// The stream request: `vc` for H.264 where the page decodes it, `q` only when not balanced, so
// a bot before 1.6.0 reads the request as before.
function streamAction(tk) {
  const a = { v: 2, op: "screenstream", tk, w: scr.askedW };
  if (wantsVideo()) a.vc = 1;
  const q = QUALITY_Q[quality()];
  if (q !== 1 && !scr.noQuality) a.q = q;
  return a;
}

function wantsVideo() {
  return !scr.noVideo && typeof window.VideoDecoder === "function";
}

function closeDecoder() {
  if (scr.decoder && scr.decoder.state !== "closed") {
    try {
      scr.decoder.close();
    } catch (_) {
      // Closed already.
    }
  }
  clearTimeout(scr.videoWatch);
  scr.videoWatch = 0;
  scr.decoder = null;
  scr.videoQueue = null;
  scr.videoTs = 0;
  scr.skipToKey = false;
}

// The NAL units of Annex B data, without their start codes.
function nalUnits(data) {
  const starts = [];
  for (let i = 0; i + 2 < data.length; i++) {
    if (data[i] === 0 && data[i + 1] === 0 && data[i + 2] === 1) {
      starts.push(i + 3);
      i += 2;
    }
  }
  return starts.map((at, n) => {
    let end = n + 1 < starts.length ? starts[n + 1] - 3 : data.length;
    // A four-byte start code leaves one zero byte before the next unit.
    while (end > at && data[end - 1] === 0 && n + 1 < starts.length) end--;
    return data.subarray(at, end);
  });
}

// Annex B to the length-prefixed form that goes with an avcC description, without the SPS and
// PPS, which the description carries. Safari's decoder takes only this form.
function toAvcc(data) {
  const units = nalUnits(data).filter((u) => u.length && (u[0] & 0x1f) !== 7 && (u[0] & 0x1f) !== 8);
  const out = new Uint8Array(units.reduce((n, u) => n + 4 + u.length, 0));
  const v = new DataView(out.buffer);
  let at = 0;
  for (const u of units) {
    v.setUint32(at, u.length);
    out.set(u, at + 4);
    at += 4 + u.length;
  }
  return out;
}

// The avcC record (ISO 14496-15) of a key frame's SPS and PPS, or null without them.
function avcConfig(data) {
  const units = nalUnits(data);
  const sps = units.find((u) => u.length > 3 && (u[0] & 0x1f) === 7);
  const pps = units.find((u) => u.length && (u[0] & 0x1f) === 8);
  if (!sps || !pps) return null;
  const out = new Uint8Array(11 + sps.length + pps.length);
  out.set([1, sps[1], sps[2], sps[3], 0xff, 0xe1, sps.length >> 8, sps.length & 0xff]);
  out.set(sps, 8);
  let at = 8 + sps.length;
  out.set([1, pps.length >> 8, pps.length & 0xff], at);
  out.set(pps, at + 3);
  return out;
}

// The codec string of an Annex B key frame, from its SPS: "avc1.PPCCLL".
function codecOf(data) {
  for (let i = 0; i + 7 < data.length; i++) {
    if (data[i] === 0 && data[i + 1] === 0 && data[i + 2] === 1 && (data[i + 3] & 0x1f) === 7) {
      const hex = (b) => b.toString(16).padStart(2, "0");
      return `avc1.${hex(data[i + 4])}${hex(data[i + 5])}${hex(data[i + 6])}`;
    }
  }
  return null;
}

// The decoder failed or cannot start: the same session goes on with JPEG.
function videoFailed() {
  if (scr.noVideo || scr.ended || !scr.tk) return;
  scr.noVideo = true;
  closeDecoder();
  if (scr.abort) scr.abort.abort();
  stream();
}

function decode(ctx, key, data) {
  const d = scr.decoder;
  if (!d || d.state !== "configured") return;
  if (scr.skipToKey && !key) return;
  if (!key && d.decodeQueueSize > MAX_DECODE_QUEUE) {
    // Too far behind: wait for the next key frame rather than show old pictures.
    scr.skipToKey = true;
    return;
  }
  if (key) scr.skipToKey = false;
  try {
    const chunk = toAvcc(data);
    if (!chunk.length) return;
    d.decode(new window.EncodedVideoChunk({ type: key ? "key" : "delta", timestamp: scr.videoTs, data: chunk }));
    scr.videoTs += 33333;
  } catch (_) {
    videoFailed();
  }
}

function videoFrame(ctx, w, h, key, data) {
  // A new size (a zoom or another monitor) comes with its own SPS: a new decoder from its key
  // frame.
  if (scr.decoder && (w !== scr.videoW || h !== scr.videoH)) closeDecoder();
  if (scr.decoder) {
    if (scr.videoQueue) scr.videoQueue.push([key, data]);
    else decode(ctx, key, data);
    return;
  }
  // The first frame the page can use is a key frame with its SPS.
  if (!key) return;
  const codec = codecOf(data);
  const description = avcConfig(data);
  if (!codec || !description) return videoFailed();
  const config = { codec, description, codedWidth: w, codedHeight: h, optimizeForLatency: true };
  const decoder = new window.VideoDecoder({
    output: (frame) => {
      clearTimeout(scr.videoWatch);
      scr.videoWatch = 0;
      const c = canvas();
      ctx.drawImage(frame, 0, 0, c.width, c.height);
      frame.close();
      scr.clicked = 0;
      if (scr.frames++ === 0) screenStatus("");
    },
    error: () => videoFailed(),
  });
  scr.decoder = decoder;
  scr.videoW = w;
  scr.videoH = h;
  scr.videoQueue = [[key, data]];
  // A decoder that takes frames but shows none (or never answers) gets JPEG instead.
  clearTimeout(scr.videoWatch);
  scr.videoWatch = setTimeout(() => {
    if (scr.decoder === decoder) videoFailed();
  }, VIDEO_WATCH_MS);
  window.VideoDecoder.isConfigSupported(config)
    .then((r) => {
      if (scr.decoder !== decoder) return;
      if (!r || !r.supported) return videoFailed();
      decoder.configure(config);
      const queued = scr.videoQueue || [];
      scr.videoQueue = null;
      for (const [k, d] of queued) decode(ctx, k, d);
    })
    .catch(() => videoFailed());
}

// --- Input (control mode) ---

function queueInput(e) {
  if (!scr.control || scr.ended || !scr.tk) return;
  if (e[0] === "b" && e[2] === 1) noteClick();
  const last = scr.queue[scr.queue.length - 1];
  // Only the newest position of a run of moves matters.
  if (e[0] === "m" && last && last[0] === "m") scr.queue[scr.queue.length - 1] = e;
  else scr.queue.push(e);
  if (!scr.timer) scr.timer = setTimeout(flushInput, INPUT_EVERY_MS);
}

async function flushInput() {
  scr.timer = 0;
  if (scr.sending || !scr.queue.length || !scr.tk) return;
  const batch = scr.queue.splice(0, 200);
  scr.sending = true;
  try {
    const r = await fetch(API + "/v1", {
      method: "POST",
      headers: { "Content-Type": "text/plain" },
      body: JSON.stringify({ init_data: tg.initData, key: PAGE_KEY, action: JSON.stringify({ v: 2, op: "screeninput", tk: scr.tk, e: batch }) }),
      cache: "no-store",
      credentials: "omit",
    });
    if (r.status === 429) toast(t("tooMuchInput"), "error");
  } catch (_) {
    // The stream shows when the connection is gone.
  } finally {
    scr.sending = false;
    if (scr.queue.length && !scr.timer) scr.timer = setTimeout(flushInput, INPUT_EVERY_MS);
  }
}

// A point on the canvas in screen pixels of the device. The canvas box is the picture itself,
// sized by applyZoom and moved by its transform, so its box maps straight to the device's screen.
function toScreen(ev) {
  const r = canvas().getBoundingClientRect();
  if (!scr.sw || !r.width || !r.height) return null;
  const x = Math.floor(((ev.clientX - r.left) / r.width) * scr.sw);
  const y = Math.floor(((ev.clientY - r.top) / r.height) * scr.sh);
  return [Math.max(0, Math.min(scr.sw - 1, x)), Math.max(0, Math.min(scr.sh - 1, y))];
}

const BUTTON = { 0: 0, 1: 1, 2: 2 };

// --- Zoom (both modes) ---

function stage() {
  return canvas().parentElement;
}

// The picture's size at zoom 1: as large as the stage allows, with the device's shape. Set in
// pixels, not with object-fit, because WebKit in Telegram for iOS let a sideways picture grow
// past the stage and cut it.
function fitSize(st) {
  const c = canvas();
  if (!c.width || !c.height || !st.width || !st.height) return [st.width, st.height];
  const s = Math.min(st.width / c.width, st.height / c.height);
  return [c.width * s, c.height * s];
}

// One axis: a picture smaller than the stage stays in the middle; a larger one covers it.
function place(pan, room, size) {
  return size <= room ? (room - size) / 2 : Math.min(0, Math.max(room - size, pan));
}

// Sizes the picture to the stage and draws it at its zoom and pan.
function applyZoom() {
  const st = stage().getBoundingClientRect();
  const [w, h] = scr.typingFit || fitSize(st);
  const c = canvas();
  c.style.width = `${w}px`;
  c.style.height = `${h}px`;
  const z = scr.zoom;
  // The keyboard took room: the place of the last press goes to the middle of what is left.
  if (scr.typingFit && scr.tap && st.height !== scr.stageH) {
    scr.panX = st.width / 2 - scr.tap[0] * w * z;
    scr.panY = st.height / 2 - scr.tap[1] * h * z;
  }
  scr.stageH = st.height;
  scr.panX = place(scr.panX, st.width, w * z);
  scr.panY = place(scr.panY, st.height, h * z);
  c.style.transform = `translate(${scr.panX}px, ${scr.panY}px) scale(${z})`;
  const label = $("screen-zoom");
  if (label) {
    label.textContent = `${Math.round(z * 100)}%`;
    $("screen-zoom-out").disabled = z <= 1;
    $("screen-zoom-in").disabled = z >= ZOOM_MAX;
  }
  // The hand is only for a zoomed picture in control mode; view mode always moves it.
  if (z === 1) scr.hand = false;
  const hand = $("screen-hand");
  if (hand) {
    hand.hidden = !(scr.control && z > 1);
    hand.setAttribute("aria-pressed", String(scr.hand));
  }
  canvas().classList.toggle("pan", z > 1 && (!scr.control || scr.hand));
}

// Moving the picture, not the device's pointer: view mode, or the hand in control mode.
function panning() {
  return !scr.control || scr.hand;
}

// Zoom to `z`, keeping the picture point under (cx, cy), in client pixels, where it is.
function zoomAt(z, cx, cy) {
  let next = Math.max(1, Math.min(ZOOM_MAX, z));
  if (next < 1.05) next = 1;
  const st = stage().getBoundingClientRect();
  const x = cx - st.left;
  const y = cy - st.top;
  scr.panX = x - ((x - scr.panX) * next) / scr.zoom;
  scr.panY = y - ((y - scr.panY) * next) / scr.zoom;
  scr.zoom = next;
  applyZoom();
  widenSoon();
}

function zoomStep(times) {
  const st = stage().getBoundingClientRect();
  zoomAt(scr.zoom * times, st.left + st.width / 2, st.top + st.height / 2);
}

function panBy(dx, dy) {
  if (scr.zoom === 1 && !scr.typingFit) return;
  scr.panX += dx;
  scr.panY += dy;
  applyZoom();
}

// Two fingers: their distance and middle.
function pinchOf() {
  const [a, b] = [...scr.pointers.values()];
  if (!a || !b) return null;
  return { d: Math.hypot(a.x - b.x, a.y - b.y), x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 };
}

// Two fingers, both modes: apart or together zooms; moving together pans a zoomed picture, and
// in control mode scrolls the device when the picture is not zoomed.
function onPinchMove(ev) {
  ev.preventDefault();
  const now = pinchOf();
  const was = scr.pinch;
  scr.pinch = now;
  if (!now || !was || !was.d) return;
  const ratio = now.d / was.d;
  if (Math.abs(ratio - 1) > 0.01) zoomAt(scr.zoom * ratio, now.x, now.y);
  const dx = now.x - was.x;
  const dy = now.y - was.y;
  if (scr.zoom > 1) {
    panBy(dx, dy);
  } else if (scr.control) {
    scr.wheel += dy / PIXELS_PER_NOTCH;
    const notches = Math.trunc(scr.wheel);
    if (notches) {
      scr.wheel -= notches;
      // Fingers moving down scroll the content down: the wheel turns away (positive).
      queueInput(["w", 0, notches]);
    }
  }
}

// Control mode with the mouse: near an edge, a zoomed picture moves to show more on that side.
function edgePan(ev) {
  if (scr.zoom === 1) return;
  const st = stage().getBoundingClientRect();
  let dx = 0;
  let dy = 0;
  if (ev.clientX - st.left < EDGE_PX) dx = EDGE_STEP_PX;
  else if (st.right - ev.clientX < EDGE_PX) dx = -EDGE_STEP_PX;
  if (ev.clientY - st.top < EDGE_PX) dy = EDGE_STEP_PX;
  else if (st.bottom - ev.clientY < EDGE_PX) dy = -EDGE_STEP_PX;
  if (dx || dy) panBy(dx, dy);
}

// With a touch screen the device's pointer is not in the picture (the macOS capture leaves it
// out) and no pointer shows on the phone, so the page draws it where it sent the pointer. It
// stays after a touch ends, to show where a tap went. A mouse keeps its own pointer.
function showCursor(ev) {
  const cur = $("screen-cursor");
  const stage = cur.parentElement.getBoundingClientRect();
  cur.style.transform = `translate(${Math.round(ev.clientX - stage.left)}px, ${Math.round(ev.clientY - stage.top)}px)`;
  cur.hidden = false;
}

function hideCursor() {
  $("screen-cursor").hidden = true;
}

// A click shows as a short ring on the pointer.
function pulseCursor() {
  const cur = $("screen-cursor");
  cur.classList.remove("click");
  void cur.offsetWidth;
  cur.classList.add("click");
}

// On a Mac without Accessibility the helper drops input without a word. A click that changes
// nothing on the screen for a while is the sign: say once where to turn it on.
function noteClick() {
  pulseCursor();
  if (scr.hinted || String(scr.os).toLowerCase() !== "macos") return;
  const at = Date.now();
  scr.clicked = at;
  setTimeout(() => {
    if (scr.clicked !== at || scr.ended || scr.hinted) return;
    scr.hinted = true;
    toast(t("clickNothing"), "error");
  }, NO_CHANGE_MS);
}

function onPointerDown(ev) {
  ev.preventDefault();
  canvas().setPointerCapture(ev.pointerId);
  scr.pointers.set(ev.pointerId, { x: ev.clientX, y: ev.clientY });
  if (ev.pointerType === "touch" && scr.pointers.size === 2) {
    scr.pinch = pinchOf();
    scr.drag = null;
  }
  if (panning()) {
    // One finger or the mouse moves a zoomed picture.
    if (scr.pointers.size === 1) scr.drag = { x: ev.clientX, y: ev.clientY };
    return;
  }
  const p = toScreen(ev);
  if (!p) return;
  scr.tap = [p[0] / scr.sw, p[1] / scr.sh];
  if (ev.pointerType !== "touch") {
    if (!(ev.button in BUTTON)) return;
    queueInput(["m", p[0], p[1]]);
    queueInput(["b", BUTTON[ev.button], 1]);
    return;
  }
  if (scr.pointers.size === 2) {
    // Two fingers zoom or scroll: drop the one-finger press.
    if (scr.press) clearTimeout(scr.press.timer);
    if (scr.press && scr.press.down) queueInput(["b", 0, 0]);
    scr.press = null;
    scr.wheel = 0;
    return;
  }
  if (scr.pointers.size > 2) return;
  // One finger: the pointer goes there. A quick tap clicks, a drag drags, a long press right-clicks.
  showCursor(ev);
  queueInput(["m", p[0], p[1]]);
  const press = { x: ev.clientX, y: ev.clientY, down: false, right: false, timer: 0 };
  press.timer = setTimeout(() => {
    if (scr.press !== press || press.down) return;
    press.right = true;
    queueInput(["b", 2, 1]);
    queueInput(["b", 2, 0]);
    haptic("tap");
  }, LONG_PRESS_MS);
  scr.press = press;
}

function onPointerMove(ev) {
  const before = scr.pointers.get(ev.pointerId);
  if (before) scr.pointers.set(ev.pointerId, { x: ev.clientX, y: ev.clientY });
  if (before && ev.pointerType === "touch" && scr.pointers.size === 2) {
    onPinchMove(ev);
    return;
  }
  if (panning()) {
    if (before && scr.drag) {
      ev.preventDefault();
      panBy(ev.clientX - scr.drag.x, ev.clientY - scr.drag.y);
      scr.drag = { x: ev.clientX, y: ev.clientY };
    }
    return;
  }
  if (ev.pointerType !== "touch") edgePan(ev);
  const p = toScreen(ev);
  if (!p) return;
  if (ev.pointerType === "touch") {
    if (!before) return;
    ev.preventDefault();
    if (scr.pointers.size > 1) return;
    const press = scr.press;
    if (press && !press.down && !press.right && Math.hypot(ev.clientX - press.x, ev.clientY - press.y) > 8) {
      // A drag: press where it started, then move.
      clearTimeout(press.timer);
      press.down = true;
      queueInput(["b", 0, 1]);
    }
    if (press && press.right) return;
    showCursor(ev);
  }
  queueInput(["m", p[0], p[1]]);
}

function onPointerUp(ev) {
  const had = scr.pointers.delete(ev.pointerId);
  if (scr.pointers.size < 2) scr.pinch = null;
  if (panning() || scr.drag) {
    if (scr.pointers.size === 0) scr.drag = null;
    return;
  }
  if (ev.pointerType !== "touch") {
    if (!(ev.button in BUTTON)) return;
    const p = toScreen(ev);
    if (p) queueInput(["m", p[0], p[1]]);
    queueInput(["b", BUTTON[ev.button], 0]);
    return;
  }
  if (!had) return;
  const press = scr.press;
  if (!press || scr.pointers.size > 0) return;
  scr.press = null;
  clearTimeout(press.timer);
  if (press.right) return;
  if (press.down) {
    queueInput(["b", 0, 0]);
  } else {
    queueInput(["b", 0, 1]);
    queueInput(["b", 0, 0]);
  }
}

function onWheel(ev) {
  ev.preventDefault();
  // Ctrl and the wheel, or a touchpad pinch (the browser sends it so), zoom in both modes.
  if (ev.ctrlKey) {
    zoomAt(scr.zoom * Math.exp(-ev.deltaY / 300), ev.clientX, ev.clientY);
    return;
  }
  if (panning()) {
    // Shift turns a plain mouse wheel sideways.
    const sideways = ev.shiftKey && !ev.deltaX;
    panBy(-(sideways ? ev.deltaY : ev.deltaX), sideways ? 0 : -ev.deltaY);
    return;
  }
  const unit = ev.deltaMode === 1 ? 1 : ev.deltaMode === 2 ? 3 : 1 / PIXELS_PER_NOTCH;
  const dy = -ev.deltaY * unit;
  const dx = -ev.deltaX * unit;
  scr.wheel += dy;
  const ny = Math.trunc(scr.wheel);
  const nx = Math.trunc(dx);
  if (ny || nx) {
    scr.wheel -= ny;
    queueInput(["w", Math.max(-100, Math.min(100, nx)), Math.max(-100, Math.min(100, ny))]);
  }
}

// --- Paste text and Copy from device (control mode, agent 1.9.0) ---
// Only on a press: Paste text types the field's text on the device as characters, whatever its
// keyboard layout; Copy from device reads the device's clipboard text once. Nothing is synced by
// itself, and the device's clipboard is never set. The answer comes on the stream (M_TEXT).

function textChars(s) {
  return [...s].length;
}

function textNote(text, kind) {
  const n = $("screen-text-note");
  n.textContent = text;
  n.className = "screen-text-note " + (kind || "");
}

function textCounter() {
  const f = $("screen-text-field");
  // Characters, not UTF-16 units: the device counts them so.
  if (textChars(f.value) > MAX_TEXT) f.value = [...f.value].slice(0, MAX_TEXT).join("");
  $("screen-text-count").textContent = scr.textKind === "paste" ? t("textCount", { n: textChars(f.value), max: MAX_TEXT }) : "";
}

function openText(kind) {
  if (!scr.control || !scr.textOk || scr.ended || !scr.tk) return;
  scr.textKind = kind;
  clearTimeout(scr.textWait);
  scr.textWait = 0;
  const f = $("screen-text-field");
  f.value = "";
  f.readOnly = kind === "copy";
  $("screen-text-title").textContent = t(kind === "paste" ? "pasteText" : "copyFromDevice");
  $("screen-text-send").hidden = kind !== "paste";
  $("screen-text-send").disabled = false;
  $("screen-text-copy").hidden = true;
  $("screen-text").hidden = false;
  textCounter();
  if (kind === "paste") {
    textNote(t("pasteNote", { n: MAX_TEXT }));
    f.focus();
  } else {
    askClipboard();
  }
}

function closeText() {
  clearTimeout(scr.textWait);
  scr.textWait = 0;
  scr.textKind = null;
  $("screen-text").hidden = true;
  $("screen-text-field").value = "";
}

// One text request to the bot; false with the reason in the panel when it was refused.
async function textPost(fields) {
  const tk = scr.tk;
  if (!tk || scr.ended) return false;
  try {
    const r = await fetch(API + "/v1", {
      method: "POST",
      headers: { "Content-Type": "text/plain" },
      body: JSON.stringify({ init_data: tg.initData, key: PAGE_KEY, action: JSON.stringify({ v: 2, tk, ...fields }) }),
      cache: "no-store",
      credentials: "omit",
    });
    if (r.ok) return true;
    let why = t("botAnswered", { status: r.status });
    try {
      const j = await r.json();
      if (j && typeof j.error === "string") why = j.error;
    } catch (_) {
      // Keep the status line.
    }
    textNote(t("notDone", { why }), "bad");
  } catch (_) {
    textNote(t("botConnEnded"), "bad");
  }
  return false;
}

function waitAnswer() {
  clearTimeout(scr.textWait);
  scr.textWait = setTimeout(() => {
    scr.textWait = 0;
    $("screen-text-send").disabled = false;
    textNote(t("textNoAnswer"), "bad");
  }, TEXT_WAIT_MS);
}

async function sendText() {
  const text = $("screen-text-field").value.replace(/\r\n?/g, "\n");
  if (!text.trim()) {
    textNote(t("pasteEmpty"), "bad");
    return;
  }
  const send = $("screen-text-send");
  send.disabled = true;
  textNote(t("pasteTyping"), "wait");
  if (await textPost({ op: "screentype", s: [...text].slice(0, MAX_TEXT).join("") })) waitAnswer();
  else send.disabled = false;
}

async function askClipboard() {
  textNote(t("copyAsking"), "wait");
  if (await textPost({ op: "screenclip" })) waitAnswer();
}

// The device's answer: {"r":"typed"}, {"r":"clip","t":"...","c":false}, or why not.
function textAnswer(body) {
  let j;
  try {
    j = JSON.parse(new TextDecoder().decode(body));
  } catch (_) {
    return;
  }
  if (!j || typeof j.r !== "string" || !scr.textKind) return;
  clearTimeout(scr.textWait);
  scr.textWait = 0;
  $("screen-text-send").disabled = false;
  const copying = scr.textKind === "copy";
  if (j.r === "typed" && !copying) {
    haptic("success");
    toast(t("pasteDone"), "ok");
    closeText();
  } else if (j.r === "clip" && copying) {
    $("screen-text-field").value = typeof j.t === "string" ? j.t : "";
    $("screen-text-copy").hidden = false;
    textNote(j.c === true ? t("copyCut", { n: MAX_TEXT }) : t("copyReady"));
  } else if (j.r === "empty") {
    textNote(t("copyEmpty"), "bad");
  } else if (j.r === "unsupported") {
    textNote(t(copying ? "copyUnsupported" : "pasteUnsupported"), "bad");
  } else if (j.r === "old") {
    textNote(t("textOldHelper"), "bad");
  } else {
    haptic("error");
    textNote(t("textFailed"), "bad");
  }
}

// Copy on the press itself (a user gesture); where the page may not write the clipboard, the
// text is selected for the phone's own Copy.
function copyDeviceText() {
  const f = $("screen-text-field");
  const select = () => {
    f.focus();
    f.select();
    textNote(t("copySelected"));
  };
  if (navigator.clipboard && typeof navigator.clipboard.writeText === "function" && window.isSecureContext) {
    navigator.clipboard.writeText(f.value).then(() => {
      haptic("success");
      textNote(t("copied"), "ok");
    }, select);
  } else {
    select();
  }
}

// A hardware keyboard: physical keys by position. The page keeps them from Telegram.
function onKey(ev, down) {
  if ($("screen").hidden || !scr.control) return;
  if (ev.target === $("screen-type") || ev.target === $("screen-monitor")) return;
  // Keys in the text panel stay in its field.
  if (ev.target && typeof ev.target.closest === "function" && ev.target.closest("#screen-text")) return;
  const code = HID[ev.code];
  if (code === undefined) return;
  ev.preventDefault();
  queueInput(["k", code, down ? 1 : 0]);
}

// Modifiers of the keys row (Ctrl, Alt, Shift, Win or Cmd): a tap holds one for the next key or
// typed character, and a second tap lets it go.
function heldMods() {
  return [...document.querySelectorAll('#screen-keys [data-mod][aria-pressed="true"]')].map((b) => Number(b.dataset.mod));
}

// Sends `keys` (HID codes) as one chord: held modifiers and `keys` down in order, then up in
// reverse. The held modifiers are let go after it.
function chord(keys) {
  const all = [...heldMods(), ...keys];
  for (const c of all) queueInput(["k", c, 1]);
  for (const c of all.reverse()) queueInput(["k", c, 0]);
  for (const b of document.querySelectorAll("#screen-keys [data-mod]")) b.setAttribute("aria-pressed", "false");
}

// The phone keyboard: typed characters, on a US layout.
function typeText(text) {
  for (const ch of text) {
    const k = CHARS[ch];
    if (!k) continue;
    chord(k[1] ? [SHIFT, k[0]] : [k[0]]);
  }
}

function tapKey(code) {
  chord([code]);
}

// Locks the device's screen: Ctrl+Cmd+Q on a Mac, Windows+L (Super+L) elsewhere. The Windows
// helper turns Windows+L into a lock, as Windows takes that one only from the real keyboard.
function lockScreen() {
  chord(scr.os === "macos" ? [0xe0, 0xe3, 0x14] : [0xe3, 0x0f]);
}

// Key names of the device's system.
function keyLabels() {
  const mac = scr.os === "macos";
  $("screen-mod-gui").textContent = mac ? "Cmd" : scr.os === "windows" ? "Win" : "Super";
  $("screen-mod-alt").textContent = mac ? "Option" : "Alt";
  for (const b of document.querySelectorAll("#screen-keys [data-mod]")) b.setAttribute("aria-pressed", "false");
}

(() => {
  if (!live) return;
  const c = canvas();
  c.addEventListener("pointerdown", onPointerDown);
  c.addEventListener("pointermove", onPointerMove);
  c.addEventListener("pointerup", onPointerUp);
  c.addEventListener("pointercancel", onPointerUp);
  c.addEventListener("contextmenu", (e) => e.preventDefault());
  c.addEventListener("wheel", onWheel, { passive: false });
  document.addEventListener("keydown", (e) => onKey(e, true));
  document.addEventListener("keyup", (e) => onKey(e, false));
  $("screen-stop").addEventListener("click", stopScreen);
  $("screen-zoom-in").addEventListener("click", () => zoomStep(ZOOM_STEP));
  $("screen-zoom-out").addEventListener("click", () => zoomStep(1 / ZOOM_STEP));
  $("screen-zoom").addEventListener("click", () => zoomStep(0));
  $("screen-hand").addEventListener("click", () => {
    scr.hand = !scr.hand;
    scr.drag = null;
    applyZoom();
  });
  // The stage changes size when the phone turns, the page goes full screen or the keys row
  // shows; the picture follows it.
  if (typeof ResizeObserver === "function") new ResizeObserver(applyZoom).observe(stage());
  else window.addEventListener("resize", applyZoom);
  $("screen-monitor").addEventListener("change", (e) => pickMonitor(e.target.value));
  $("screen-quality").value = quality();
  $("screen-quality").addEventListener("change", (e) => pickQuality(e.target.value));
  $("screen-retry").addEventListener("click", () => {
    const d = snap && snap.d.find((x) => String(x.id) === scr.dev);
    if (d) {
      stopScreen();
      openScreen(d, scr.mode);
    }
  });
  const keys = $("screen-keys");
  const keysEnd = () => keys.classList.toggle("at-end", keys.scrollLeft + keys.clientWidth >= keys.scrollWidth - 2);
  keys.addEventListener("scroll", keysEnd, { passive: true });
  window.addEventListener("resize", keysEnd);
  new MutationObserver(keysEnd).observe(keys, { attributes: true, attributeFilter: ["hidden"] });
  const type = $("screen-type");
  const kbd = $("screen-kbd");
  // The same button opens and hides the phone keyboard. Its press takes the focus from the
  // field before the click, so whether the keyboard was open is read at the press.
  let wasTyping = false;
  kbd.addEventListener("pointerdown", () => {
    wasTyping = $("screen").classList.contains("typing");
  });
  kbd.addEventListener("click", () => {
    if (wasTyping || document.activeElement === type) {
      wasTyping = false;
      type.blur();
      return;
    }
    type.value = "";
    type.focus();
  });
  type.addEventListener("input", () => {
    typeText(type.value);
    type.value = "";
  });
  type.addEventListener("keydown", (e) => {
    const special = { Enter: 0x28, Backspace: 0x2a, Tab: 0x2b, Escape: 0x29 };
    if (e.key in special && type.value === "") {
      e.preventDefault();
      tapKey(special[e.key]);
    }
  });
  const typing = (on) => {
    // The picture keeps its size from before the keyboard; see applyZoom.
    scr.typingFit = on ? fitSize(stage().getBoundingClientRect()) : null;
    scr.stageH = 0;
    $("screen").classList.toggle("typing", on);
    kbd.querySelector("use").setAttribute("href", on ? "#i-keyboard-hide" : "#i-keyboard");
    kbd.setAttribute("aria-label", t(on ? "keyHide" : "keyType"));
    kbd.setAttribute("aria-pressed", String(on));
    applyZoom();
  };
  type.addEventListener("focus", () => typing(true));
  type.addEventListener("blur", () => typing(false));
  $("screen-lock").addEventListener("click", lockScreen);
  $("screen-paste").addEventListener("click", () => openText("paste"));
  $("screen-copy").addEventListener("click", () => openText("copy"));
  $("screen-text-close").addEventListener("click", closeText);
  $("screen-text-send").addEventListener("click", sendText);
  $("screen-text-copy").addEventListener("click", copyDeviceText);
  $("screen-text-field").addEventListener("input", textCounter);
  $("screen-text").addEventListener("keydown", (e) => {
    if (e.key === "Escape") {
      e.preventDefault();
      closeText();
    }
  });
  for (const b of document.querySelectorAll("#screen-keys [data-mod]")) {
    b.addEventListener("click", () => b.setAttribute("aria-pressed", String(b.getAttribute("aria-pressed") !== "true")));
  }
  for (const b of document.querySelectorAll("#screen-keys [data-hid]")) {
    b.addEventListener("click", () => tapKey(Number(b.dataset.hid)));
  }
})();

// A new language while the screen is open: its own texts follow.
function relangScreen() {
  if ($("screen").hidden) return;
  $("screen-mode").textContent = t(scr.mode === "control" ? "modeControl" : "modeView");
  if (scr.textKind) {
    $("screen-text-title").textContent = t(scr.textKind === "paste" ? "pasteText" : "copyFromDevice");
    textCounter();
  }
}
