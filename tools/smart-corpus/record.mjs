#!/usr/bin/env node
// Chromium reference of the Smart corpus. Loads the export documents build.py wrote, under
// the exporter's page origin with offline asset routing (as tools/scene-layout/browser-snapshot.mjs),
// and writes per deck NAME:
//   <out>/snapshot/NAME.json     DeckSnapshot (crates/presenton-export/assets/snapshot.js)
//   <out>/css/NAME.css           the stylesheet Tailwind generated in the page
//   <out>/charts/NAME.json       per slide: every canvas's tag after Chart.js ran, plus what its
//                                callbacks produced (tick labels, data labels, legend)
//   <out>/features/NAME.json     per slide: CSS features in use -> number of elements
//   <out>/overflow/NAME.json     per slide: text or media outside the canvas, or text clipped
//   <out>/png/NAME/slide-N.png   1280x720 element screenshot
//
// Usage: NODE_PATH=$(npm root -g) node tools/smart-corpus/record.mjs \
//          --upstream <upstream src> --templates <templates dir> --in <dir of NAME.html> --out <dir> [--only a,b]
import fs from "node:fs/promises";
import path from "node:path";
import { createRequire } from "node:module";
import { parseArgs } from "node:util";
import { fileURLToPath } from "node:url";

const { values: args } = parseArgs({ options: {
  upstream: { type: "string" }, templates: { type: "string" }, in: { type: "string" }, out: { type: "string" }, only: { type: "string" },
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
let names = (await fs.readdir(args.in)).filter((f) => f.endsWith(".html")).map((f) => f.slice(0, -5)).sort();
if (args.only) names = names.filter((n) => args.only.split(",").includes(n));
for (const d of ["snapshot", "css", "charts", "features", "overflow", "png"]) await fs.mkdir(path.join(args.out, d), { recursive: true });

const twCss = () => [...document.querySelectorAll("style")].map((e) => e.textContent).find((t) => t.includes("tailwindcss v4")) ?? "";

function charts() {
  const lines = (l) => (Array.isArray(l) ? l.map(String) : [String(l)]);
  return [...document.querySelectorAll("[data-smart-slide-instance]")].map((root) =>
    [...root.querySelectorAll("canvas")].map((c) => {
      const k = window.Chart?.getChart(c);
      const out = { id: c.id, tag: c.cloneNode(false).outerHTML.replace(/<\/canvas>$/, "") };
      if (!k) return out;
      out.type = k.config.type ?? k.data.datasets.map((d) => d.type).join("+");
      out.ticks = Object.fromEntries(Object.entries(k.scales).filter(([, s]) => s.options.display !== false)
        .map(([id, s]) => [id, s.ticks.map((t) => t.label ?? null)]));
      if (k.scales.r?._pointLabels) out.pointLabels = k.scales.r._pointLabels.map(String);
      out.dataLabels = (k.$datalabels?._datasets ?? []).map((set) => set.map((el) => (el.model() ? lines(el.model().lines) : null)));
      if (k.legend?.options.display) out.legend = k.legend.legendItems.map((i) => i.text);
      return out;
    }));
}

// Which CSS the slide's elements really use: declarations of matching Tailwind rules and inline styles.
function features() {
  const KEYWORD = new Set(["display", "position", "flex-direction", "flex-wrap", "align-items", "align-self", "align-content", "justify-content",
    "justify-items", "justify-self", "place-items", "text-align", "vertical-align", "white-space", "white-space-collapse", "text-wrap-mode", "writing-mode",
    "text-transform", "font-style", "text-decoration-line", "object-fit", "overflow-x", "overflow-y", "list-style-type", "list-style-position",
    "border-collapse", "background-clip", "float", "mix-blend-mode", "font-variant-numeric", "overflow-wrap", "border-top-style", "outline-style"]);
  const rules = [];
  const walk = (list, ctx) => { for (const r of list) {
    if (r.selectorText !== undefined && r.style) rules.push([r.selectorText, r.style, ctx, r]);
    if (r.cssRules) walk(r.cssRules, r.selectorText !== undefined ? [...ctx, r.selectorText] : ctx);
  } };
  for (const s of document.styleSheets) if (s.ownerNode?.textContent.includes("tailwindcss v4")) walk(s.cssRules, []);
  const FN = /\b(calc|min|max|clamp|color-mix|linear-gradient|radial-gradient|conic-gradient|repeat|minmax|polygon|url|oklab|oklch)\(/g;
  const add = (set, style, prefix) => {
    for (const p of style) {
      if (p.startsWith("--")) continue;
      const v = style.getPropertyValue(p);
      set.add(`${prefix}${p}${KEYWORD.has(p) ? `: ${v}` : ""}`);
      for (const m of v.matchAll(FN)) set.add(`${m[1]}()`);
      if (/^-?[\d.]+%$/.test(v) && /^(width|height|max-|min-|top|left|right|bottom)/.test(p)) set.add(`percentage ${p}`);
      if (/^-[\d.]/.test(v) && p.startsWith("margin")) set.add("negative margin");
    }
  };
  return [...document.querySelectorAll("[data-smart-slide-instance]")].map((root) => {
    const count = {};
    const inc = (k) => { count[k] = (count[k] ?? 0) + 1; };
    for (const el of root.querySelectorAll("*")) {
      if (el.localName === "script") continue;
      if (el.namespaceURI !== "http://www.w3.org/1999/xhtml" && !["svg", "math"].includes(el.localName)) continue;
      const set = new Set([`<${el.localName}>`]);
      for (const [sel, style, ctx] of rules) {
        const own = ctx.length ? ctx[ctx.length - 1] : sel;
        const pseudo = /::?(before|after|first-letter|first-line|marker|hover)/.exec(sel)?.[0];
        const nested = ctx.length > 0 && !/^&?::?/.test(sel);
        try {
          if (nested) { // `:where(& > :not(:last-child))` (space-*, divide-*)
            const p = el.parentElement;
            if (p && root.contains(p) && p.matches(own) && el.matches(`${own} > *`)) { set.add(`rule ${sel}`); add(set, style, ""); }
          } else if (el.matches(own)) add(set, style, pseudo ? `${pseudo} ` : "");
        } catch { /* selector the DOM API rejects */ }
      }
      add(set, el.style, "");
      if (el.getAttribute("dir") === "rtl") set.add("dir=rtl");
      set.forEach(inc);
    }
    return Object.fromEntries(Object.entries(count).sort());
  });
}

// Prompt's own overflow rule: meaningful content inside the canvas, text inside its card.
function overflow() {
  return [...document.querySelectorAll("[data-smart-slide-instance]")].map((root) => {
    const o = root.getBoundingClientRect();
    const out = [];
    for (const el of root.querySelectorAll("*")) {
      if (el.closest("[aria-hidden=true]") || ["SCRIPT", "BR"].includes(el.tagName)) continue;
      const range = document.createRange();
      const text = [...el.childNodes].filter((n) => n.nodeType === 3 && n.data.trim());
      const media = ["canvas", "img", "svg"].includes(el.localName);
      const rects = media ? [el.getBoundingClientRect()] : text.flatMap((n) => { range.selectNodeContents(n); return [...range.getClientRects()]; });
      if (el.closest("svg") && el.localName !== "svg") continue;
      const label = `<${el.localName}> ${(el.textContent || "").trim().slice(0, 40)}`;
      for (const r of rects) {
        const d = Math.max(o.left - r.left, o.top - r.top, r.right - o.right, r.bottom - o.bottom);
        if (d > 1) { out.push(`${label}: ${d.toFixed(0)}px outside the canvas`); break; }
      }
      // Text or media leaving the nearest box that has a background, border or shadow.
      let card = el.parentElement;
      while (card && root.contains(card) && card !== root) {
        const s = getComputedStyle(card);
        if (s.backgroundColor !== "rgba(0, 0, 0, 0)" || s.backgroundImage !== "none" || s.borderTopWidth !== "0px") break;
        card = card.parentElement;
      }
      if (card && root.contains(card) && card !== root && card.localName !== "section" && !el.closest(".rotate-180")) {
        const c = card.getBoundingClientRect();
        for (const r of rects) {
          const d = Math.max(c.left - r.left, c.top - r.top, r.right - c.right, r.bottom - c.bottom);
          if (d > 4) { out.push(`${label}: ${d.toFixed(0)}px outside its card`); break; }
        }
      }
    }
    return out;
  });
}

const browser = await chromium.launch();
// 3000x720 is the exporter's viewport for snapshots (PPTX).
const context = await browser.newContext({ viewport: { width: 3000, height: 720 }, deviceScaleFactor: 1 });
let current = "";
const missing = new Set();
await context.route("**/*", async (route) => {
  const url = new URL(route.request().url());
  if (url.origin !== ORIGIN) { missing.add(url.href); return route.fulfill({ status: 404, body: "" }); }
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
  if (p !== "/favicon.ico") missing.add(p);
  return route.fulfill({ status: 404, body: "" });
});
const page = await context.newPage();
const problems = [];
page.on("console", (m) => { if (m.type() === "error" && !/404|400/.test(m.text())) problems.push(m.text()); });
page.on("pageerror", (e) => problems.push(String(e)));
const write = (dir, name, v) => fs.writeFile(path.join(args.out, dir, name), typeof v === "string" ? v : JSON.stringify(v));
for (const name of names) {
  problems.length = 0;
  current = await fs.readFile(path.join(args.in, `${name}.html`), "utf8");
  await page.goto(`${ORIGIN}/__deck`, { waitUntil: "load" });
  await page.waitForFunction(() => document.documentElement.dataset.presentonDeck === "ready", null, { timeout: 60000 });
  // The ready signal does not wait for Tailwind's asynchronous build: wait until the CSS exists and has settled.
  let css = "", same = 0;
  for (let i = 0; i < 100 && same < 4; i++) {
    await page.waitForTimeout(100);
    const next = await page.evaluate(twCss);
    same = next && next === css ? same + 1 : 0;
    css = next;
  }
  if (same < 4) throw new Error(`${name}: Tailwind CSS did not settle`);
  await page.evaluate(async () => {
    await document.fonts.ready;
    await Promise.all([...document.images].map((i) => i.decode().catch(() => {})));
    await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
  });
  const snap = await page.evaluate(`(${snapshotJs})({})`);
  await write("snapshot", `${name}.json`, snap);
  await write("css", `${name}.css`, css);
  const ch = await page.evaluate(charts);
  await write("charts", `${name}.json`, ch);
  await write("features", `${name}.json`, await page.evaluate(features));
  const over = await page.evaluate(overflow);
  await write("overflow", `${name}.json`, over);
  await fs.mkdir(path.join(args.out, "png", name), { recursive: true });
  const slides = await page.$$("[data-smart-slide-instance]");
  for (let i = 0; i < slides.length; i++) await slides[i].screenshot({ path: path.join(args.out, "png", name, `slide-${i}.png`) });
  process.stdout.write(`${name}: ${snap.slides.length} slides, ${snap.slides.reduce((a, s) => a + s.nodes.length, 0)} boxes, ${ch.flat().length} charts, css ${css.length}\n`);
  over.forEach((o, i) => o.forEach((t) => process.stdout.write(`  overflow slide ${i}: ${t}\n`)));
  ch.flat().filter((c) => !c.type).forEach((c) => process.stdout.write(`  chart not created: ${c.id}\n`));
  problems.forEach((t) => process.stdout.write(`  page error: ${t}\n`));
}
missing.forEach((m) => process.stdout.write(`not served: ${m}\n`));
await browser.close();
