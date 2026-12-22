#!/usr/bin/env node
// Experiment E4 for docs/export-design.md: what a *lean* browser fallback costs, i.e.
// a Rust-driven CDP client (here: Playwright as a stand-in, its Node process is not
// counted) doing only what the new design needs from a browser for Smart slides:
//   - print the deck to PDF (Page.printToPDF, 1280x720 px pages)
//   - one DOM snapshot (boxes + computed styles + text line rects) for PPTX mapping
//   - optional PNG per slide (template preview / chart rasters)
// Browser processes are sampled every 50 ms (summed RSS and PSS).
//
// Usage: NODE_PATH=$(npm root -g) node measure-browser.mjs --deck <deck.html> --exe <chrome> \
//          [--flags lean|default] [--steps pdf,snapshot,png] [--serve-root <upstream>]
import fs from "node:fs/promises";
import path from "node:path";
import { createRequire } from "node:module";
import { parseArgs } from "node:util";
import { startAssetServer } from "./serve-assets.mjs";

const { values: args } = parseArgs({ options: {
  deck: { type: "string" }, exe: { type: "string" }, flags: { type: "string", default: "lean" },
  steps: { type: "string", default: "pdf,snapshot" }, upstream: { type: "string" }, templates: { type: "string" },
  out: { type: "string" },
} });
const require = createRequire(import.meta.url);
const { chromium } = require(require.resolve("playwright", { paths: [process.env.NODE_PATH ?? ""] }));

// The deck from measure-export.mjs has absolute asset URLs on a now-closed port: re-point them.
const pages = new Map();
const { server, origin } = await startAssetServer({ upstream: path.resolve(args.upstream), templatesDir: path.resolve(args.templates), pages });
let deck = await fs.readFile(args.deck, "utf8");
deck = deck.replace(/http:\/\/127\.0\.0\.1:\d+\//g, `${origin}/`);
pages.set("deck", deck);

const LEAN = ["--disable-gpu", "--disable-dev-shm-usage", "--renderer-process-limit=1", "--disable-extensions",
  "--disable-background-networking", "--disable-component-update", "--disable-default-apps", "--mute-audio",
  "--no-first-run", "--disable-features=Translate,BackForwardCache,MediaRouter,OptimizationHints",
  "--js-flags=--max-old-space-size=256"];
const browser = await chromium.launch({ executablePath: args.exe, args: args.flags === "lean" ? LEAN : [] });
// Playwright's Browser has no process handle: sample every descendant of this Node process.
const browserPid = process.pid;

async function tree(root) {
  const kids = new Map();
  for (const pid of await fs.readdir("/proc")) {
    if (!/^\d+$/.test(pid)) continue;
    try {
      const stat = await fs.readFile(`/proc/${pid}/stat`, "utf8");
      const ppid = Number(stat.slice(stat.lastIndexOf(")") + 2).split(" ")[1]);
      (kids.get(ppid) ?? kids.set(ppid, []).get(ppid)).push(Number(pid));
    } catch { /* */ }
  }
  const out = []; const st = [root];
  while (st.length) { const p = st.pop(); out.push(p); st.push(...(kids.get(p) ?? [])); }
  return out;
}
const peak = { rss: 0, pss: 0 }; let sampling = true;
const sampler = (async () => {
  while (sampling) {
    let rss = 0; let pss = 0;
    for (const pid of (await tree(browserPid)).filter((p) => p !== process.pid)) {
      try {
        const r = await fs.readFile(`/proc/${pid}/smaps_rollup`, "utf8");
        rss += Number(/^Rss:\s+(\d+)/m.exec(r)[1]); pss += Number(/^Pss:\s+(\d+)/m.exec(r)[1]);
      } catch { /* */ }
    }
    peak.rss = Math.max(peak.rss, rss); peak.pss = Math.max(peak.pss, pss);
    await new Promise((r) => setTimeout(r, 50));
  }
})();

const t0 = Date.now();
const context = await browser.newContext({ viewport: { width: 1280, height: 720 }, deviceScaleFactor: 1 });
const page = await context.newPage();
await page.goto(`${origin}/__page/deck`, { waitUntil: "networkidle" });
await page.evaluate(() => document.fonts.ready);
const timings = { load: Date.now() - t0 };
const steps = new Set(args.steps.split(","));
const result = {};
if (steps.has("pdf")) {
  const t = Date.now();
  await page.addStyleTag({ content: "@page{size:1280px 720px;margin:0} .main-slide{break-after:page}" });
  const pdf = await page.pdf({ width: "1280px", height: "720px", printBackground: true, preferCSSPageSize: true });
  result.pdfBytes = pdf.length; timings.pdf = Date.now() - t;
  if (args.out) await fs.writeFile(path.join(args.out, "lean.pdf"), pdf);
}
if (steps.has("snapshot")) {
  const t = Date.now();
  const snap = await page.evaluate(() => {
    const keep = ["display", "position", "color", "backgroundColor", "backgroundImage", "borderTopWidth", "borderTopColor",
      "borderRadius", "opacity", "transform", "fontFamily", "fontSize", "fontWeight", "fontStyle", "lineHeight",
      "letterSpacing", "textAlign", "boxShadow", "objectFit", "clipPath", "filter", "overflow", "zIndex", "visibility"];
    const out = [];
    for (const el of document.querySelectorAll("#presentation-slides-wrapper *")) {
      const r = el.getBoundingClientRect(); const cs = getComputedStyle(el);
      const node = { tag: el.tagName, x: r.x, y: r.y, w: r.width, h: r.height, style: {} };
      for (const k of keep) node.style[k] = cs[k];
      for (const c of el.childNodes) {
        if (c.nodeType !== 3 || !c.data.trim()) continue;
        const range = document.createRange(); range.selectNodeContents(c);
        (node.lines ??= []).push([...range.getClientRects()].map((q) => [q.x, q.y, q.width, q.height]));
      }
      out.push(node);
    }
    return JSON.stringify(out);
  });
  result.snapshotBytes = snap.length; timings.snapshot = Date.now() - t;
}
if (steps.has("png")) {
  const t = Date.now(); let n = 0;
  for (const slide of await page.$$(".main-slide")) { await slide.screenshot(); n += 1; }
  result.pngs = n; timings.png = Date.now() - t;
}
await browser.close();
sampling = false; await sampler; server.close();
console.log(JSON.stringify({ exe: path.basename(path.dirname(args.exe)), flags: args.flags, ...result, timings,
  peakBrowserRssMB: Math.round(peak.rss / 1024), peakBrowserPssMB: Math.round(peak.pss / 1024) }));
