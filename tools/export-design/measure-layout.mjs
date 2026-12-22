#!/usr/bin/env node
// Experiment E2/E3 for docs/export-design.md: how much of a Template V2 slide's
// geometry is fixed by the JSON, and what the browser contributes.
//
// Loads every golden layout HTML (goldens/templates) in Chromium exactly as the
// golden recorder did, checks the screenshot still hashes to the manifest (so the
// environment is identical), then dumps:
//   - per element: whether its rendered box equals its inline-declared box;
//   - per autofit text box: font, size, letter-spacing, line-height, width,
//     white-space, text, Chromium's line count / content height, fit scale, and
//     the platform font Chromium actually used (CDP CSS.getPlatformFontsForNode).
//
// Usage: NODE_PATH=$(npm root -g) node measure-layout.mjs --upstream <src> \
//          --templates <src>/templates --goldens goldens/templates --out <dir> [--only civic,general] [--limit N]
import { createHash } from "node:crypto";
import fs from "node:fs/promises";
import path from "node:path";
import { createRequire } from "node:module";
import { parseArgs } from "node:util";
import { startAssetServer, localizeHtml } from "./serve-assets.mjs";

const { values: args } = parseArgs({ options: {
  upstream: { type: "string" }, templates: { type: "string" }, goldens: { type: "string" },
  out: { type: "string" }, only: { type: "string" }, limit: { type: "string" },
} });
const require = createRequire(import.meta.url);
const { chromium } = require(require.resolve("playwright", { paths: [process.env.NODE_PATH ?? ""] }));
const goldens = path.resolve(args.goldens);
const manifest = JSON.parse(await fs.readFile(path.join(goldens, "manifest.json"), "utf8"));
const only = args.only ? new Set(args.only.split(",")) : null;
let layouts = manifest.layouts.filter((l) => l.file && (!only || only.has(l.template)));
if (args.limit) layouts = layouts.slice(0, Number(args.limit));

const pages = new Map();
const { server, origin } = await startAssetServer({ upstream: path.resolve(args.upstream),
  templatesDir: path.resolve(args.templates), pages });
const browser = await chromium.launch();
const context = await browser.newContext({ viewport: { width: 1280, height: 720 }, deviceScaleFactor: 1 });
await context.route("http://127.0.0.1:5001/**", (route) =>
  route.continue({ url: route.request().url().replace("http://127.0.0.1:5001", origin) }));
const page = await context.newPage();
const cdp = await context.newCDPSession(page);
await cdp.send("DOM.enable"); await cdp.send("CSS.enable");
await fs.mkdir(args.out, { recursive: true });

function probe() {
  const root = document.querySelector("[data-template-v2-html-slide]");
  const rootRect = root.getBoundingClientRect();
  const px = (v) => { const m = /^(-?[\d.]+)px$/.exec(v ?? ""); return m ? Number(m[1]) : null; };
  const elements = [];
  for (const el of root.querySelectorAll("*")) {
    if (["SCRIPT", "STYLE"].includes(el.tagName)) continue;
    const s = el.style; const r = el.getBoundingClientRect();
    const declared = s.position === "absolute" && [s.left, s.top, s.width, s.height].every((v) => px(v) != null);
    const parentDisplay = el.parentElement ? getComputedStyle(el.parentElement).display : "";
    let matches = null;
    if (declared && el.offsetParent) {
      matches = Math.abs(el.offsetLeft - px(s.left)) < 0.5 && Math.abs(el.offsetTop - px(s.top)) < 0.5
        && Math.abs(el.offsetWidth - px(s.width)) < 0.5 && Math.abs(el.offsetHeight - px(s.height)) < 0.5;
    }
    elements.push({ tag: el.tagName.toLowerCase(), declared, matches, parentDisplay,
      explicitSize: px(s.width) != null && px(s.height) != null,
      x: +(r.x - rootRect.x).toFixed(2), y: +(r.y - rootRect.y).toFixed(2), w: +r.width.toFixed(2), h: +r.height.toFixed(2) });
  }
  const texts = [];
  root.querySelectorAll("[data-presenton-text-autofit]").forEach((box, i) => {
    const content = box.firstElementChild; if (!content) return;
    content.setAttribute("data-probe-text", String(i));
    const cs = getComputedStyle(content);
    // Line boxes: distinct tops of the client rects of every text node.
    const tops = new Set(); let maxRight = 0; const left = content.getBoundingClientRect().left;
    const walker = document.createTreeWalker(content, NodeFilter.SHOW_TEXT);
    while (walker.nextNode()) {
      const range = document.createRange(); range.selectNodeContents(walker.currentNode);
      for (const rr of range.getClientRects()) { if (rr.width > 0) { tops.add(Math.round(rr.top)); maxRight = Math.max(maxRight, rr.right - left); } }
    }
    const spans = [content, ...content.querySelectorAll("*")].map((e) => {
      const c = getComputedStyle(e);
      return { fontFamily: c.fontFamily, fontSize: c.fontSize, fontWeight: c.fontWeight, fontStyle: c.fontStyle,
        letterSpacing: c.letterSpacing, lineHeight: c.lineHeight, textTransform: c.textTransform };
    });
    texts.push({ i, text: content.innerText, html: content.innerHTML.length < 4000 ? content.innerHTML : null,
      boxW: box.clientWidth, boxH: box.clientHeight, contentW: content.clientWidth, contentH: content.offsetHeight,
      whiteSpace: cs.whiteSpace, textAlign: cs.textAlign, wordBreak: cs.wordBreak, overflowWrap: cs.overflowWrap,
      lines: tops.size, inkWidth: +maxRight.toFixed(2), fitScale: box.getAttribute("data-presenton-text-fit-scale"),
      styles: spans });
  });
  return { elements, texts, charts: root.querySelectorAll("canvas").length, svgs: root.querySelectorAll("svg").length,
    imgs: root.querySelectorAll("img").length };
}

const summary = [];
for (const l of layouts) {
  const htmlFile = path.join(goldens, l.file.replace(/\.png$/, ".html"));
  const key = l.file.replace(/[/.]/g, "_");
  pages.set(key, localizeHtml(await fs.readFile(htmlFile, "utf8"), origin));
  await page.goto(`${origin}/__page/${key}`, { waitUntil: "networkidle" });
  await page.evaluate(() => document.fonts.ready);
  await page.waitForTimeout(150);
  const png = await page.screenshot();
  const sha = createHash("sha256").update(png).digest("hex");
  const data = await page.evaluate(probe);
  // Platform fonts per text box.
  const { root } = await cdp.send("DOM.getDocument", { depth: -1 });
  for (const t of data.texts) {
    const { nodeId } = await cdp.send("DOM.querySelector", { nodeId: root.nodeId, selector: `[data-probe-text="${t.i}"]` });
    if (!nodeId) continue;
    try { t.platformFonts = (await cdp.send("CSS.getPlatformFontsForNode", { nodeId })).fonts; } catch { /* */ }
  }
  const rec = { template: l.template, layout: l.layout, file: l.file, hashMatches: sha === l.sha256, ...data };
  await fs.writeFile(path.join(args.out, `${key}.json`), JSON.stringify(rec));
  summary.push({ file: l.file, hashMatches: rec.hashMatches, texts: data.texts.length, elements: data.elements.length });
  pages.delete(key);
}
await browser.close(); server.close();
await fs.writeFile(path.join(args.out, "summary.json"), JSON.stringify(summary, null, 1));
console.log(`layouts ${summary.length}, screenshot hash identical to golden: ${summary.filter((s) => s.hashMatches).length}`);
