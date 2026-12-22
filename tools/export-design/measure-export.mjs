#!/usr/bin/env node
// Experiment E1 for docs/export-design.md: memory and time of the current export
// runtime (presentation-export runner + @presenton/export-core, used as a black box)
// for a deck assembled from golden Template V2 layouts.
//
// Builds one HTML document with #presentation-slides-wrapper > .main-slide per layout
// (the DOM contract export-core documents), runs `node runner.mjs task.json` exactly as
// FastAPI/Next do (html-to-any, or json-to-images), and samples the whole process tree
// (node + Chromium) every 50 ms: peak summed RSS and PSS, split node / browser.
//
// Usage: node measure-export.mjs --upstream <src> --templates <src>/templates \
//          --goldens goldens/templates --work <dir> --format pdf|pptx|png \
//          [--layouts civic/00-...,general/03-...] [--count 5] [--chromium <exe>]
//          [--task html-to-any | --task file --task-json <task.json> (any export-core task, e.g. pptx-to-json)]
import fs from "node:fs/promises";
import { spawn } from "node:child_process";
import path from "node:path";
import { parseArgs } from "node:util";
import { startAssetServer, localizeHtml } from "./serve-assets.mjs";

const { values: args } = parseArgs({ options: {
  upstream: { type: "string" }, templates: { type: "string" }, goldens: { type: "string" },
  work: { type: "string" }, format: { type: "string", default: "pptx" }, layouts: { type: "string" },
  count: { type: "string", default: "5" }, chromium: { type: "string" }, task: { type: "string", default: "html-to-any" },
  html: { type: "string" }, "task-json": { type: "string" },
} });
const upstream = path.resolve(args.upstream);
const goldens = path.resolve(args.goldens);
const work = path.resolve(args.work);
await fs.mkdir(path.join(work, "appdata/exports"), { recursive: true });
await fs.mkdir(path.join(work, "tmp"), { recursive: true });

const manifest = JSON.parse(await fs.readFile(path.join(goldens, "manifest.json"), "utf8"));
const files = args.layouts ? args.layouts.split(",")
  : manifest.layouts.filter((l) => l.file).slice(0, Number(args.count)).map((l) => l.file.replace(/\.png$/, ""));

const pages = new Map();
const { server, origin } = await startAssetServer({ upstream, templatesDir: path.resolve(args.templates), pages });
const absolutize = (html) => localizeHtml(html, origin)
  .replace(/(url\(["']?)\/(?!\/)/g, `$1${origin}/`).replace(/((?:src|href)=["'])\/(?!\/)/g, `$1${origin}/`);

let deck;
if (args.html) {
  deck = absolutize(await fs.readFile(args.html, "utf8"));
} else {
  const heads = []; const slides = []; const scripts = new Set();
  for (const f of files) {
    const html = absolutize(await fs.readFile(path.join(goldens, `${f}.html`), "utf8"));
    const head = html.slice(html.indexOf("<head>") + 6, html.indexOf("</head>"));
    let body = html.slice(html.indexOf("<body>") + 6, html.lastIndexOf("</body>"));
    body = body.replace(/<script[\s\S]*?<\/script>/g, (s) => { scripts.add(s); return ""; });
    heads.push(head);
    slides.push(`<div class="main-slide" data-speaker-note="Note for ${path.basename(f)}" style="width:1280px;height:720px;overflow:hidden;position:relative">${body}</div>`);
  }
  deck = `<!doctype html><html><head>${heads.join("\n")}</head><body style="margin:0">` +
    `<div id="presentation-slides-wrapper">${slides.join("")}</div>${[...scripts].join("")}</body></html>`;
}
await fs.writeFile(path.join(work, "deck.html"), deck);

const exe = args.chromium ?? "/opt/pw-browsers/chromium-1243/chrome-linux64/chrome";
let task;
if (args.task === "html-to-any") task = { type: "html-to-any", html: deck, format: args.format, title: "measure" };
else if (args.task === "html-to-images") task = { type: "html-to-images", htmls: deck.split("<!--SLIDE-->"), width: 1280, height: 720 };
else if (args.task === "file") task = JSON.parse(await fs.readFile(args["task-json"], "utf8"));
else throw new Error(`unsupported task ${args.task}`);
const taskPath = path.join(work, "task.json");
await fs.writeFile(taskPath, JSON.stringify(task));

// --- process-tree memory sampling ------------------------------------------
async function children() {
  const map = new Map();
  for (const pid of await fs.readdir("/proc")) {
    if (!/^\d+$/.test(pid)) continue;
    try {
      const stat = await fs.readFile(`/proc/${pid}/stat`, "utf8");
      const ppid = Number(stat.slice(stat.lastIndexOf(")") + 2).split(" ")[1]);
      if (!map.has(ppid)) map.set(ppid, []);
      map.get(ppid).push(Number(pid));
    } catch { /* gone */ }
  }
  return map;
}
async function memOf(pid) {
  try {
    const roll = await fs.readFile(`/proc/${pid}/smaps_rollup`, "utf8");
    const comm = (await fs.readFile(`/proc/${pid}/comm`, "utf8")).trim();
    const kb = (k) => Number(new RegExp(`^${k}:\\s+(\\d+)`, "m").exec(roll)?.[1] ?? 0);
    return { comm, rss: kb("Rss"), pss: kb("Pss") };
  } catch { return null; }
}

const started = Date.now();
const child = spawn(process.execPath, [path.join(upstream, "presentation-export/runner.mjs"), taskPath], {
  cwd: upstream, stdio: ["ignore", "pipe", "pipe"],
  env: { ...process.env, APP_DATA_DIRECTORY: path.join(work, "appdata"), TEMP_DIRECTORY: path.join(work, "tmp"),
    PUPPETEER_EXECUTABLE_PATH: exe },
});
let stderr = ""; child.stderr.on("data", (d) => { stderr += d; }); child.stdout.on("data", () => {});
const peak = { rss: 0, pss: 0, nodeRss: 0, browserRss: 0, browserPss: 0, procs: 0 };
let done = false;
const exited = new Promise((r) => child.on("close", (code) => { done = true; r(code); }));
while (!done) {
  const tree = await children();
  const pids = []; const stack = [child.pid];
  while (stack.length) { const p = stack.pop(); pids.push(p); stack.push(...(tree.get(p) ?? [])); }
  const mems = (await Promise.all(pids.map(memOf))).filter(Boolean);
  const sum = (xs, k) => xs.reduce((a, m) => a + m[k], 0);
  const browser = mems.filter((m) => m.comm !== "node" && m.comm !== "MainThread");
  const node = mems.filter((m) => !browser.includes(m));
  peak.rss = Math.max(peak.rss, sum(mems, "rss")); peak.pss = Math.max(peak.pss, sum(mems, "pss"));
  peak.nodeRss = Math.max(peak.nodeRss, sum(node, "rss"));
  peak.browserRss = Math.max(peak.browserRss, sum(browser, "rss")); peak.browserPss = Math.max(peak.browserPss, sum(browser, "pss"));
  peak.procs = Math.max(peak.procs, mems.length);
  await new Promise((r) => setTimeout(r, 50));
}
const code = await exited;
server.close();
const ms = Date.now() - started;
let output = null;
try { output = JSON.parse(await fs.readFile(taskPath.replace(/\.json$/, ".response.json"), "utf8")); } catch { /* */ }
const mb = (kb) => Math.round(kb / 1024);
const result = { task: args.task, format: args.format, slides: files.length, exe: path.basename(path.dirname(exe)), code, ms,
  peakTreeRssMB: mb(peak.rss), peakTreePssMB: mb(peak.pss), peakNodeRssMB: mb(peak.nodeRss),
  peakBrowserRssMB: mb(peak.browserRss), peakBrowserPssMB: mb(peak.browserPss), maxProcs: peak.procs,
  output: output?.path ?? output?.paths ?? null, stderr: code ? stderr.slice(-2000) : undefined };
console.log(JSON.stringify(result));
