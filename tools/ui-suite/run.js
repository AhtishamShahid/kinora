#!/usr/bin/env node
// tools/ui-suite/run.js [--target upstream|ours] [--record] [options] [-- playwright arguments]
const { spawnSync } = require("node:child_process");
const path = require("node:path");
const { parseArgs } = require("node:util");

const cut = process.argv.indexOf("--");
const own = process.argv.slice(2, cut < 0 ? undefined : cut), rest = cut < 0 ? [] : process.argv.slice(cut + 1);
const { values: o, positionals } = parseArgs({ args: own, allowPositionals: true, options: {
  target: { type: "string", default: "ours" }, record: { type: "boolean" }, "record-own": { type: "boolean" }, browser: { type: "string" }, bins: { type: "string" },
  "upstream-dir": { type: "string" }, "ui-dir": { type: "string" }, work: { type: "string" }, workers: { type: "string" }, help: { type: "boolean" },
} });
if (o.help) {
  console.log(`Usage: node tools/ui-suite/run.js [options] [spec name filters] [-- playwright arguments]
  --target ours|upstream   UI under test (default ours)
  --record                 write recordings/ instead of comparing (upstream only)
  --record-own             ours: write the pictures that declared deviations change (recordings/shots-ours)
  --ui-dir DIR             ours: the built static UI (default ui/dist); upstream: its standalone Next build
  --upstream-dir DIR       upstream checkout: templates, static files, public/ (default: parent of $TEMPLATES_DIR)
  --bins DIR               where presenton and parity-mock-llm are (default target/debug)
  --browser NAME           chromium (default), webkit or firefox
  --work DIR, --workers N  scratch directory, parallel shards`);
  process.exit(0);
}
if (o.record && o.target !== "upstream") throw new Error("recordings are made against upstream only (--target upstream)");
if (o["record-own"] && o.target !== "ours") throw new Error("--record-own is for our UI");
const repo = path.resolve(__dirname, "../..");
const up = o["upstream-dir"] || (process.env.TEMPLATES_DIR && path.dirname(process.env.TEMPLATES_DIR));
if (!up) throw new Error("--upstream-dir (or TEMPLATES_DIR) is needed: the server takes its templates and static files from there");
const env = { ...process.env, UI_SUITE_TARGET: o.target, UI_SUITE_RECORD: o.record ? "1" : "", UI_SUITE_RECORD_OWN: o["record-own"] ? "1" : "", UI_SUITE_UPSTREAM_DIR: path.resolve(up),
  UI_SUITE_UI_DIR: path.resolve(o["ui-dir"] || (o.target === "ours" ? path.join(repo, "ui/dist") : path.join(up, "servers/nextjs/.next-build/standalone"))) };
for (const [k, v] of [["BROWSER", o.browser], ["BINS", o.bins && path.resolve(o.bins)], ["WORK", o.work && path.resolve(o.work)], ["WORKERS", o.workers]]) if (v) env[`UI_SUITE_${k}`] = v;
const cli = path.join(path.dirname(require.resolve("playwright/package.json")), "cli.js");
const r = spawnSync(process.execPath, [cli, "test", "--config", path.join(__dirname, "playwright.config.js"), ...positionals.map((p) => `tests/${p}`), ...rest], { stdio: "inherit", env, cwd: __dirname });
process.exit(r.status ?? 1);
