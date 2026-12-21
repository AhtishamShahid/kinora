#!/usr/bin/env node
// Golden renders of every built-in template layout, produced by the *current*
// TypeScript HTML renderer (servers/nextjs/lib/template-v2-json-to-html.ts):
// the renderer the /pdf-maker export page uses.
//
// Templates are fetched from a running old-stack backend, so asset paths are
// exactly what the frontend sees. Fonts are served offline: Google Fonts CSS
// requests are answered from the repo's vendored OFL fonts, so renders are
// reproducible without network access.
//
// Usage:
//   node render.mjs --nextjs <upstream>/servers/nextjs --base http://127.0.0.1:8765 \
//                   --user admin --password ... --out <dir> [--only momentum,general]
// Output: <out>/<template>/<NN>-<layout-id>.html and .png (1280x720), plus manifest.json.

import { createHash } from "node:crypto";
import fs from "node:fs/promises";
import path from "node:path";
import { createRequire } from "node:module";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

const { values: args } = parseArgs({
  options: {
    nextjs: { type: "string" }, base: { type: "string" }, user: { type: "string" },
    password: { type: "string" }, out: { type: "string" }, only: { type: "string" },
  },
});
const nextjs = path.resolve(args.nextjs);
const out = path.resolve(args.out);
const base = args.base.replace(/\/$/, "");
const nextRequire = createRequire(path.join(nextjs, "package.json"));
const { build } = nextRequire("esbuild");
const { chromium } = createRequire(import.meta.url)("playwright");

// --- bundle the upstream TS modules ---------------------------------------
const bundleDir = path.join(out, ".bundle");
await fs.mkdir(bundleDir, { recursive: true });
// next/server cannot be inlined into an ESM bundle; route handlers only need NextResponse.json.
const nextServerShim = path.join(bundleDir, "next-server-shim.mjs");
await fs.writeFile(nextServerShim,
  "export class NextResponse extends Response { static json(b, i) { return Response.json(b, i); } }\n");
const bundle = async (entry, name) => {
  const outfile = path.join(bundleDir, `${name}.mjs`);
  await build({ entryPoints: [path.join(nextjs, entry)], outfile, bundle: true, platform: "node",
    format: "esm", tsconfig: path.join(nextjs, "tsconfig.json"), logLevel: "silent",
    alias: { "next/server": nextServerShim } });
  return import(pathToFileURL(outfile).href);
};
const importer = await bundle("components/slide-editor/importing/template-v2-import.ts", "importer");
const renderer = await bundle("lib/template-v2-json-to-html.ts", "renderer");

// --- fetch templates from the old stack -------------------------------------
const login = await fetch(`${base}/api/v1/auth/login`, { method: "POST",
  headers: { "content-type": "application/json" }, body: JSON.stringify({ username: args.user, password: args.password }) });
if (!login.ok) throw new Error(`login failed: ${login.status}`);
const cookie = login.headers.getSetCookie().map((c) => c.split(";")[0]).join("; ");
const api = async (p) => {
  const r = await fetch(`${base}${p}`, { headers: { cookie } });
  if (!r.ok) throw new Error(`${p}: ${r.status}`);
  return r.json();
};
const listing = await api("/api/v1/ppt/template/all?page=1&page_size=100");
const items = Array.isArray(listing) ? listing : listing.items ?? listing.templates ?? [];
const only = args.only ? new Set(args.only.split(",")) : null;
const templateIds = items.filter((t) => t.is_default && (!only || only.has(t.id))).map((t) => t.id).sort();

// --- offline Google Fonts ---------------------------------------------------
const vendorFonts = path.join(nextjs, "public/vendor/fonts");
const familyDirs = new Map();
for (const category of await fs.readdir(vendorFonts)) {
  const dir = path.join(vendorFonts, category);
  if (!(await fs.stat(dir)).isDirectory()) continue;
  for (const fam of await fs.readdir(dir)) familyDirs.set(fam.toLowerCase(), path.join(dir, fam));
}
const WEIGHTS = { thin: 100, extralight: 200, light: 300, regular: 400, medium: 500, semibold: 600, bold: 700, extrabold: 800, black: 900 };
async function googleCss(url) {
  const families = new URL(url).searchParams.getAll("family").map((f) => f.split(":")[0].replace(/\+/g, " "));
  let css = "";
  for (const family of families) {
    const dir = familyDirs.get(family.toLowerCase().replace(/\s+/g, ""));
    if (!dir) continue;
    for (const file of (await fs.readdir(dir)).filter((f) => /\.(ttf|otf|woff2?)$/i.test(f))) {
      const style = /italic/i.test(file) ? "italic" : "normal";
      const variable = /variable|\[/i.test(file);
      const key = file.replace(/\.[^.]+$/, "").split("-").pop().toLowerCase().replace("italic", "") || "regular";
      const weight = variable ? "100 900" : (WEIGHTS[key] ?? 400);
      css += `@font-face{font-family:'${family}';font-style:${style};font-weight:${weight};` +
        `src:url('https://fonts.offline/${encodeURIComponent(path.relative(vendorFonts, path.join(dir, file)))}');}\n`;
    }
  }
  return css;
}

// --- render -----------------------------------------------------------------
const browser = await chromium.launch();
const context = await browser.newContext({ viewport: { width: 1280, height: 720 }, deviceScaleFactor: 1 });
await context.route("https://fonts.googleapis.com/**", async (route) =>
  route.fulfill({ contentType: "text/css", body: await googleCss(route.request().url()) }));
await context.route("https://fonts.offline/**", async (route) => {
  const rel = decodeURIComponent(new URL(route.request().url()).pathname.slice(1));
  route.fulfill({ body: await fs.readFile(path.join(vendorFonts, rel)) });
});
// The renderer emits absolute asset URLs on the default public origin (what nginx serves in
// production) and /vendor/fonts paths (served by Next.js public/). Map both offline.
// /api/update-svg is a Next.js route (recolours SVGs): run the real upstream handler in-process.
const PUBLIC_ORIGINS = ["http://127.0.0.1:5001", "http://localhost:5001"];
const publicDir = path.join(nextjs, "public");
const svgRoute = await bundle("app/api/update-svg/route.ts", "update-svg").catch(async () => {
  const { globSync } = await import("node:fs");
  const hit = globSync("app/**/update-svg/route.ts", { cwd: nextjs })[0];
  if (!hit) throw new Error("update-svg route not found upstream");
  return bundle(hit, "update-svg");
});
process.env.PRESENTON_APP_ROOT ??= path.resolve(nextjs, "../..");
const svgCache = new Map();
// Errors the upstream handler itself returns (e.g. it refuses non-/static/icons sources, so
// S3-hosted template SVGs are broken upstream too). Recorded, not treated as harness failures.
const upstreamErrors = new Set();
const dispatch = async (route) => {
  const u = new URL(route.request().url());
  if (u.pathname.startsWith("/vendor/")) {
    const file = path.join(publicDir, decodeURIComponent(u.pathname));
    if (!file.startsWith(publicDir + path.sep)) return route.abort();
    return route.fulfill({ body: await fs.readFile(file),
      contentType: file.endsWith(".js") ? "text/javascript" : undefined });
  }
  if (u.pathname === "/api/update-svg") {
    let hit = svgCache.get(u.search);
    if (!hit) {
      const r = await svgRoute.GET(new Request(u.href));
      hit = { status: r.status, contentType: r.headers.get("content-type") ?? "image/svg+xml",
        body: Buffer.from(await r.arrayBuffer()) };
      svgCache.set(u.search, hit);
    }
    if (hit.status >= 400) upstreamErrors.add(`${hit.status} ${u.pathname}${u.search}`);
    return route.fulfill(hit);
  }
  if (u.origin === base) return route.continue();
  const r = await fetch(`${base}${u.pathname}${u.search}`, { headers: { cookie } });
  route.fulfill({ status: r.status, headers: { "content-type": r.headers.get("content-type") ?? "application/octet-stream" },
    body: Buffer.from(await r.arrayBuffer()) });
};
for (const origin of PUBLIC_ORIGINS) await context.route(`${origin}/**`, dispatch);
await context.route(`${base}/vendor/**`, dispatch);
await context.route(`${base}/api/update-svg**`, dispatch);
const failed = [];
context.on("response", (res) => {
  if (res.status() >= 400 && new URL(res.url()).pathname !== "/api/update-svg") failed.push(`${res.status()} ${res.url()}`);
});
context.on("requestfailed", (req) => failed.push(`failed ${req.url()}`));
let current = "";
await context.route(`${base}/__golden`, (route) => route.fulfill({ contentType: "text/html", body: current }));
await context.addCookies([{ name: cookie.split("=")[0], value: cookie.split("=").slice(1).join("="), url: base }]);
const page = await context.newPage();

const manifest = [];
for (const id of templateIds) {
  const tpl = await api(`/api/v1/ppt/template/${id}`);
  const layouts = importer.extractTemplateV2Layouts(tpl.layouts);
  const dir = path.join(out, id);
  await fs.mkdir(dir, { recursive: true });
  for (const [i, layout] of layouts.entries()) {
    const html = renderer.templateV2UiToHtml(layout, { fonts: tpl.fonts });
    const name = `${String(i).padStart(2, "0")}-${layout.id ?? "layout"}`;
    if (!html) {
      manifest.push({ template: id, layout: layout.id, index: i, error: "renderer returned null" });
      continue;
    }
    await fs.writeFile(path.join(dir, `${name}.html`), html);
    current = html;
    await page.goto(`${base}/__golden`, { waitUntil: "networkidle" });
    await page.evaluate(() => document.fonts.ready);
    await page.waitForTimeout(150); // let the autofit script settle after fonts load
    const png = await page.screenshot({ path: path.join(dir, `${name}.png`) });
    manifest.push({ template: id, layout: layout.id, index: i, file: `${id}/${name}.png`,
      sha256: createHash("sha256").update(png).digest("hex") });
  }
  console.log(`${id}: ${layouts.length} layouts`);
}
await browser.close();
await fs.rm(bundleDir, { recursive: true, force: true });
await fs.writeFile(path.join(out, "manifest.json"),
  JSON.stringify({ layouts: manifest, upstream_errors: [...upstreamErrors].sort() }, null, 1) + "\n");
if (upstreamErrors.size) console.error(`${upstreamErrors.size} upstream /api/update-svg error(s) reproduced (see manifest.upstream_errors)`);
const uniqueFailed = [...new Set(failed)];
if (uniqueFailed.length) {
  console.error(`${uniqueFailed.length} asset request(s) failed, e.g.:\n  ${uniqueFailed.slice(0, 8).join("\n  ")}`);
  process.exitCode = 1;
}
console.log(`rendered ${manifest.filter((m) => m.file).length} layouts from ${templateIds.length} templates`);
