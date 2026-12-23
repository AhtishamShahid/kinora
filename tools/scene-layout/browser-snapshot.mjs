#!/usr/bin/env node
// Browser oracle for presenton_scene::layout: loads export deck documents
// (presenton_scene::html::deck_document output, page origin http://presenton.export)
// in Chromium with the export viewport (3000x720, as the PPTX exporter uses) and
// offline asset routing, waits for the deck to be ready, and writes the BoxSnapshot
// produced by crates/presenton-export/assets/snapshot.js.
//
// Usage: NODE_PATH=$(npm root -g) node tools/scene-layout/browser-snapshot.mjs \
//          --upstream <upstream src> --templates <templates dir> --in <dir of NAME.html> --out <dir> [--only a,b]
// Writes <out>/NAME.json (DeckSnapshot).
import fs from "node:fs/promises";
import path from "node:path";
import { createRequire } from "node:module";
import { parseArgs } from "node:util";
import { fileURLToPath } from "node:url";

const { values: args } = parseArgs({ options: {
  upstream: { type: "string" }, templates: { type: "string" }, in: { type: "string" }, out: { type: "string" },
  only: { type: "string" }, width: { type: "string", default: "3000" }, assets: { type: "string" },
} });
const require = createRequire(import.meta.url);
const { chromium } = require(require.resolve("playwright", { paths: [process.env.NODE_PATH ?? ""] }));
const here = path.dirname(fileURLToPath(import.meta.url));
const snapshotJs = await fs.readFile(path.join(here, "../../crates/presenton-export/assets/snapshot.js"), "utf8");
const ORIGIN = "http://presenton.export";
const TYPES = { ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".png": "image/png",
  ".jpg": "image/jpeg", ".jpeg": "image/jpeg", ".webp": "image/webp", ".gif": "image/gif", ".ttf": "font/ttf",
  ".otf": "font/otf", ".woff": "font/woff", ".woff2": "font/woff2", ".html": "text/html" };
const upstream = path.resolve(args.upstream);
const roots = [
  ["/app_data/templates/", path.resolve(args.templates)],
  ["/static/", path.join(upstream, "servers/fastapi/static")],
  ["/vendor/", path.join(upstream, "servers/nextjs/public/vendor")],
  ["/", path.join(upstream, "servers/nextjs/public")],
];
if (args.assets) roots.unshift(["/__assets/", path.resolve(args.assets)]);

let names = (await fs.readdir(args.in)).filter((f) => f.endsWith(".html")).map((f) => f.slice(0, -5)).sort();
if (args.only) names = names.filter((n) => args.only.split(",").includes(n));
await fs.mkdir(args.out, { recursive: true });

const browser = await chromium.launch();
const context = await browser.newContext({ viewport: { width: Number(args.width), height: 720 }, deviceScaleFactor: 1 });
let current = "";
await context.route("**/*", async (route) => {
  const url = new URL(route.request().url());
  if (url.origin !== ORIGIN) return route.fulfill({ status: 404, body: "" });
  const p = decodeURIComponent(url.pathname);
  if (p === "/__deck") return route.fulfill({ status: 200, contentType: "text/html; charset=utf-8", body: current });
  if (p === "/api/update-svg") return route.fulfill({ status: 400, body: "" });
  for (const [prefix, dir] of roots) {
    if (!p.startsWith(prefix)) continue;
    const file = path.join(dir, p.slice(prefix.length));
    if (!file.startsWith(dir)) break;
    try {
      const body = await fs.readFile(file);
      return route.fulfill({ status: 200, body, contentType: TYPES[path.extname(file).toLowerCase()] ?? "application/octet-stream" });
    } catch { /* next root */ }
  }
  return route.fulfill({ status: 404, body: "" });
});
const page = await context.newPage();
for (const name of names) {
  current = await fs.readFile(path.join(args.in, `${name}.html`), "utf8");
  await page.goto(`${ORIGIN}/__deck`, { waitUntil: "load" });
  await page.waitForFunction(() => document.documentElement.dataset.presentonDeck === "ready"
    && (!window.__PRESENTON_JSON_CHARTS__ || window.__PRESENTON_JSON_CHARTS__.status !== "pending"), null, { timeout: 60000 });
  await page.evaluate(() => document.fonts.ready);
  await page.waitForTimeout(100);
  const snap = await page.evaluate(`(${snapshotJs})({})`);
  await fs.writeFile(path.join(args.out, `${name}.json`), JSON.stringify(snap));
  process.stdout.write(`${name} ${snap.slides.length}\n`);
}
await browser.close();
