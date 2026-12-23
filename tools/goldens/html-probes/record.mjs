#!/usr/bin/env node
// Black-box recorder for export-core's DOM -> PPTX rules (`html-to-any`), and
// the matching BoxSnapshot of the same HTML in the same Chromium.
//
// For every input HTML (a deck following the export DOM contract:
// #presentation-slides-wrapper > one child per slide, notes in data-speaker-note):
//   <out>/<name>.json           pptx-inspect --no-parts of export-core's html-to-any PPTX
//   <out>/<name>.snapshot.json  BoxSnapshot from crates/presenton-export/assets/snapshot.js
// Asset URLs (/static, /vendor, /app_data/templates, Google Fonts) are served offline by
// tools/export-design/serve-assets.mjs; the random local origin is written as
// http://127.0.0.1:5001 in the snapshot so recordings are stable.
//
// export-core is only RUN (never read): each export runs in a fresh child process
// (`--run-one`), because some of its name counters are process-global.
// The page environment the snapshot uses reproduces what export-core's page reports
// to a probe (tools/goldens/html-probes/README.md): setContent on about:blank,
// viewport 3000x3000, devicePixelRatio 1.
//
// Usage:
//   NODE_PATH=$(npm root -g) node tools/goldens/html-probes/record.mjs \
//     --export-core <dir with node_modules/@presenton/export-core> --upstream <src> \
//     [--templates <src>/templates] --inspect target/release/pptx-inspect \
//     --out <dir> (--probes goldens/pptx/html-probes | --html a.html,b.html) [--only a,b]
//     [--chromium <exe>] [--jobs 3] [--skip-export] [--skip-snapshot]
//   KEEP_PPTX=1 keeps the exported PPTX files in <out>/.work for inspection.
import fs from "node:fs/promises";
import path from "node:path";
import { createRequire } from "node:module";
import { parseArgs } from "node:util";
import { execFile } from "node:child_process";
import { promisify } from "node:util";
import { fileURLToPath } from "node:url";
import { startAssetServer, localizeHtml } from "../../export-design/serve-assets.mjs";

const run = promisify(execFile);
const here = path.dirname(fileURLToPath(import.meta.url));
const { values: args } = parseArgs({ options: {
  "export-core": { type: "string" }, upstream: { type: "string" }, templates: { type: "string" },
  inspect: { type: "string" }, out: { type: "string" }, probes: { type: "string" }, html: { type: "string" },
  only: { type: "string" }, chromium: { type: "string" }, jobs: { type: "string", default: "3" },
  "skip-export": { type: "boolean" }, "skip-snapshot": { type: "boolean" },
  "run-one": { type: "string" }, "run-out": { type: "string" },
} });
const CHROME = args.chromium ?? "/opt/pw-browsers/chromium-1243/chrome-linux64/chrome";
const STABLE_ORIGIN = "http://127.0.0.1:5001";

// ---- child: one export-core html-to-any run ---------------------------------
if (args["run-one"]) {
  const require = createRequire(path.join(path.resolve(args["export-core"]), "package.json"));
  const { runTask } = await import(require.resolve("@presenton/export-core"));
  const html = await fs.readFile(args["run-one"], "utf8");
  const outPptx = args["run-out"];
  const tmp = `${outPptx}.tmp`;
  try {
    const res = await runTask({ type: "html-to-any", html, format: "pptx", title: "probe" },
      { outputDirectory: tmp, tempDirectory: tmp, browserLaunchOptions: { executablePath: CHROME } });
    await fs.copyFile(res.filePath, outPptx);
  } finally {
    await fs.rm(tmp, { recursive: true, force: true });
  }
  process.exit(0);
}

const out = path.resolve(args.out);
await fs.mkdir(out, { recursive: true });
let inputs = [];
if (args.probes) {
  const dir = path.resolve(args.probes);
  inputs = (await fs.readdir(dir)).filter((f) => f.endsWith(".html")).sort().map((f) => path.join(dir, f));
}
if (args.html) inputs.push(...args.html.split(",").map((f) => path.resolve(f)));
if (args.only) {
  const only = new Set(args.only.split(","));
  inputs = inputs.filter((f) => only.has(path.basename(f, ".html")));
}

const upstream = path.resolve(args.upstream);
const { server, origin } = await startAssetServer({ upstream, templatesDir: path.resolve(args.templates ?? path.join(upstream, "templates")), pages: new Map() });
// setContent pages live on about:blank (an opaque origin), so web fonts need CORS to load,
// as they do in the real export where /pdf-maker and the fonts share an origin.
server.prependListener("request", (_req, res) => res.setHeader("access-control-allow-origin", "*"));
const absolutize = (html) => localizeHtml(html, origin)
  .replace(/(url\(["']?)\/(?!\/)/g, `$1${origin}/`).replace(/((?:src|href)=["'])\/(?!\/)/g, `$1${origin}/`)
  // asset paths inside inline JSON/JS (deck documents load Tailwind, Chart.js and fonts by path)
  .replace(/(["'])\/(vendor|static|app_data)\//g, `$1${origin}/$2/`);
const scratch = path.join(out, ".work");
await fs.mkdir(scratch, { recursive: true });

async function exportOne(file) {
  const name = path.basename(file, ".html");
  const html = absolutize(await fs.readFile(file, "utf8"));
  const htmlPath = path.join(scratch, `${name}.html`);
  const pptx = path.join(scratch, `${name}.pptx`);
  await fs.writeFile(htmlPath, html);
  try {
    await run(process.execPath, [fileURLToPath(import.meta.url), "--export-core", args["export-core"], "--run-one", htmlPath,
      "--run-out", pptx, ...(args.chromium ? ["--chromium", args.chromium] : [])], { maxBuffer: 1 << 26 });
    const { stdout } = await run(path.resolve(args.inspect), ["--no-parts", pptx], { maxBuffer: 1 << 28 });
    await fs.writeFile(path.join(out, `${name}.json`), stdout);
    await fs.rm(path.join(out, `${name}.error.txt`), { force: true });
  } catch (e) {
    // export-core's own output is never kept (clean-room): exit status only.
    await fs.writeFile(path.join(out, `${name}.error.txt`), `export failed (exit ${e.code ?? "?"})\n`);
    console.error(`export failed: ${name}`);
  } finally {
    if (!process.env.KEEP_PPTX) await fs.rm(pptx, { force: true });
    await fs.rm(htmlPath, { force: true });
  }
}

// ---- snapshot in the same Chromium ------------------------------------------
const snapshotJs = await fs.readFile(path.join(here, "../../../crates/presenton-export/assets/snapshot.js"), "utf8");
export async function settle(page, deck = false) {
  // presenton-scene deck documents flag readiness (fonts loaded, text fitted, charts drawn).
  if (deck) await page.waitForFunction(() => document.documentElement.dataset.presentonDeck === "ready", null, { timeout: 30000 });
  await page.evaluate(async () => {
    const imgs = Array.from(document.images);
    await Promise.all(imgs.map((i) => (i.complete ? null : new Promise((r) => { i.onload = i.onerror = r; }))));
    await document.fonts.ready;
    await new Promise((resolve) => {
      let last = performance.now();
      const obs = new MutationObserver(() => { last = performance.now(); });
      obs.observe(document, { subtree: true, childList: true, attributes: true, characterData: true });
      const start = performance.now();
      const tick = () => {
        const now = performance.now();
        if (now - last > 300 || now - start > 5000) { obs.disconnect(); resolve(); } else setTimeout(tick, 50);
      };
      tick();
    });
    await document.fonts.ready;
    await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
  });
}

async function snapshotAll(files) {
  const require = createRequire(path.join(process.env.NODE_PATH ?? "/opt/node22/lib/node_modules", "noop.js"));
  const { chromium } = require("playwright");
  const browser = await chromium.launch({ executablePath: CHROME });
  const context = await browser.newContext({ viewport: { width: 3000, height: 3000 }, deviceScaleFactor: 1 });
  for (const file of files) {
    const name = path.basename(file, ".html");
    const page = await context.newPage();
    try {
      const html = await fs.readFile(file, "utf8");
      await page.setContent(absolutize(html), { waitUntil: "load", timeout: 60000 });
      await settle(page, html.includes("presentonDeck"));
      const snap = await page.evaluate(`(${snapshotJs})({})`);
      const text = JSON.stringify(snap).replaceAll(origin, STABLE_ORIGIN);
      await fs.writeFile(path.join(out, `${name}.snapshot.json`), `${text}\n`);
    } catch (e) {
      console.error(`snapshot failed: ${name}: ${e.message}`);
    } finally {
      await page.close();
    }
  }
  await browser.close();
}

const jobs = Number(args.jobs);
const tasks = [];
if (!args["skip-snapshot"]) tasks.push(snapshotAll(inputs));
if (!args["skip-export"]) {
  const queue = [...inputs];
  tasks.push(...Array.from({ length: jobs }, async () => {
    while (queue.length) await exportOne(queue.shift());
  }));
}
await Promise.all(tasks);
if (!process.env.KEEP_PPTX) await fs.rm(scratch, { recursive: true, force: true });
server.close();
console.log(`recorded ${inputs.length} input(s) into ${out}`);
