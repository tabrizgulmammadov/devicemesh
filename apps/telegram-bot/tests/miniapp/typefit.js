// Checks applyZoom in screen.js with the phone keyboard open: the picture keeps its size and the
// place of the last press stays in view.
const fs = require("fs"), path = require("path"), { JSDOM } = require("jsdom");
const dir = process.argv[2];
const src = fs.readFileSync(path.join(dir, "screen.js"), "utf8");
const fn = src.slice(src.indexOf("function stage()"), src.indexOf("// Moving the picture, not the device's pointer"));
const dom = new JSDOM(`<div id="st"><canvas id="screen-canvas"></canvas></div>`, { runScripts: "outside-only" });
const w = dom.window;
w.eval(`const $ = (id) => document.getElementById(id);
const scr = { zoom: 1, panX: 0, panY: 0, hand: false, control: true, tap: null, typingFit: null, stageH: 0 };
const canvas = () => $("screen-canvas");
let ST = { left: 0, top: 0, width: 800, height: 400 };
$("st").getBoundingClientRect = () => ST;
${fn}
window.scr = scr; window.az = applyZoom; window.fit = fitSize; window.setST = (s) => { ST = s; };`);
let bad = 0;
const check = (name, got, want) => { if (got !== want) { bad++; console.log("FAIL", name, JSON.stringify(got), "want", JSON.stringify(want)); } };
const c = w.document.getElementById("screen-canvas");
c.width = 1920; c.height = 1080;
const s = w.scr;
w.az();
check("fit width", c.style.width, "711.1111111111111px");
check("fit height", c.style.height, "400px");
// The keyboard opens after a press near the bottom: same size, the press in view.
s.tap = [0.5, 0.9];
s.typingFit = w.fit({ width: 800, height: 400 });
s.stageH = 0;
w.setST({ left: 0, top: 0, width: 800, height: 150 });
w.az();
check("size kept", c.style.height, "400px");
check("pan to the bottom", s.panY, -250);
const y = 0.9 * 400 + s.panY;
check("press visible", y >= 0 && y <= 150, true);
// A press near the top: the top shows.
s.tap = [0.5, 0.1]; s.stageH = 0; w.az();
check("pan to the top", s.panY, 0);
// Closed: the picture fits the stage again.
s.typingFit = null; w.setST({ left: 0, top: 0, width: 800, height: 400 }); w.az();
check("refit", c.style.height, "400px");
check("centred", s.panY, 0);
console.log(bad ? `typefit: ${bad} failed` : "typefit: all passed"); process.exit(bad ? 1 : 0);
