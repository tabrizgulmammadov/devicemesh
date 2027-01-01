// Runs every Mini App test in this folder against a Mini App folder, one Node process per test,
// each with a time limit. Exits 1 when any test fails or runs out of time.
// Usage: node run-tests.js [miniapp dir]   (default: ../../miniapp, the repository's Mini App)
const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");

// Files here that are not tests of their own: this runner, and page.js, which run.js loads.
const NOT_TESTS = new Set(["run-tests.js", "page.js"]);
const LIMIT_MS = 120000;

const dir = path.resolve(process.argv[2] || path.join(__dirname, "..", "..", "miniapp"));
if (!fs.existsSync(path.join(dir, "index.html"))) {
  console.error(`No index.html in ${dir}.`);
  process.exit(2);
}
const tests = fs
  .readdirSync(__dirname)
  .filter((f) => f.endsWith(".js") && !NOT_TESTS.has(f))
  .sort();
if (tests.length === 0) {
  console.error("No tests found.");
  process.exit(2);
}

const failed = [];
for (const t of tests) {
  const start = Date.now();
  const r = spawnSync(process.execPath, [path.join(__dirname, t), dir], { encoding: "utf8", timeout: LIMIT_MS, killSignal: "SIGKILL" });
  const secs = ((Date.now() - start) / 1000).toFixed(1);
  let why = null;
  if (r.error && r.error.code === "ETIMEDOUT") why = `did not end in ${LIMIT_MS / 1000} s`;
  else if (r.error) why = r.error.message;
  else if (r.status !== 0) why = r.signal ? `killed by ${r.signal}` : `exit code ${r.status}`;
  if (why) {
    failed.push(t);
    console.log(`FAIL ${t} (${secs} s): ${why}`);
    process.stdout.write(r.stdout || "");
    process.stdout.write(r.stderr || "");
  } else {
    console.log(`ok   ${t} (${secs} s)`);
  }
}
console.log(failed.length ? `${failed.length} of ${tests.length} tests failed: ${failed.join(", ")}` : `all ${tests.length} tests passed`);
process.exit(failed.length ? 1 : 0);
