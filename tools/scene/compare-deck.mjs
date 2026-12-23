#!/usr/bin/env node
// Screenshot comparison of presenton_scene::html::deck_document against upstream's
// /pdf-maker page, in the same Chromium, slide by slide.
//
// Upstream runs as the old full stack (tools/old-stack/start-full.sh) with decks seeded by
// tools/scene/seed-decks.py. Our document is served on the same origin (a routed path), so
// fonts, /vendor scripts and /app_data assets come from the same server.
//
// Usage: NODE_PATH=$(npm root -g) node tools/scene/compare-deck.mjs --origin http://127.0.0.1:5001 \
//          --cookie 'presenton_session=...' --decks <name id lines file> --html <dir with NAME.html> \
//          --out <dir> [--width 1280]
// Writes <out>/<deck>/<n>.{upstream,scene}.png for differing slides and <out>/report.json.
import fs from "node:fs/promises";
import path from "node:path";
import { createRequire } from "node:module";
import { parseArgs } from "node:util";

const { values: args } = parseArgs({ options: {
  origin: { type: "string" }, cookie: { type: "string" }, decks: { type: "string" },
  html: { type: "string" }, out: { type: "string" }, width: { type: "string" }, only: { type: "string" },
} });
const require = createRequire(import.meta.url);
const { chromium } = require(require.resolve("playwright", { paths: [process.env.NODE_PATH ?? ""] }));
const origin = args.origin ?? "http://127.0.0.1:5001";
const width = Number(args.width ?? 1280);
const only = args.only ? new Set(args.only.split(",")) : null;
const decks = (await fs.readFile(args.decks, "utf8")).trim().split("\n").map((l) => l.trim().split(/\s+/))
  .filter(([name]) => !only || only.has(name));

const browser = await chromium.launch();
const context = await browser.newContext({ viewport: { width, height: 720 }, deviceScaleFactor: 1 });
await context.route(`${origin}/__scene_deck/**`, async (route) => {
  const name = new URL(route.request().url()).pathname.split("/").pop();
  route.fulfill({ status: 200, contentType: "text/html; charset=utf-8",
    body: await fs.readFile(path.join(args.html, `${name}.html`)) });
});

async function settle(page) {
  await page.evaluate(() => document.fonts.ready);
  await page.waitForTimeout(500);
}

async function shoot(page, count) {
  const shots = [];
  for (let i = 0; i < count; i += 1) {
    const slide = page.locator("#presentation-slides-wrapper > .main-slide").nth(i);
    shots.push(await slide.screenshot({ animations: "disabled" }));
  }
  return shots;
}

const report = [];
await fs.mkdir(args.out, { recursive: true });
for (const [name, id] of decks) {
  const upstream = await context.newPage();
  await upstream.goto(`${origin}/pdf-maker?id=${id}#exportCookie=${encodeURIComponent(args.cookie)}`,
    { waitUntil: "networkidle" });
  await upstream.waitForFunction(() => {
    const wrapper = document.getElementById("presentation-slides-wrapper");
    const charts = window.__PRESENTON_JSON_CHARTS__;
    return wrapper && wrapper.querySelector(".main-slide") && (!charts || charts.status === "ready")
      && !document.querySelector('[data-presenton-charts="pending"]');
  }, null, { timeout: 60000 });
  await settle(upstream);

  const scene = await context.newPage();
  const sceneErrors = [];
  scene.on("pageerror", (e) => sceneErrors.push(String(e)));
  await scene.goto(`${origin}/__scene_deck/${name}`, { waitUntil: "networkidle" });
  await scene.waitForFunction(() => document.documentElement.dataset.presentonDeck === "ready"
    && (!window.__PRESENTON_JSON_CHARTS__ || window.__PRESENTON_JSON_CHARTS__.status === "ready"), null, { timeout: 60000 });
  await settle(scene);

  const count = await upstream.locator("#presentation-slides-wrapper > .main-slide").count();
  const sceneCount = await scene.locator("#presentation-slides-wrapper > .main-slide").count();
  const attrs = (page) => page.$$eval("#presentation-slides-wrapper > .main-slide", (slides) => slides.map((s) =>
    [s.id, s.getAttribute("data-speaker-note"), s.firstElementChild?.getAttribute("data-layout"),
      s.firstElementChild?.getAttribute("data-group")].join("|")));
  const [upAttrs, sceneAttrs] = [await attrs(upstream), await attrs(scene)];
  const up = await shoot(upstream, count);
  const ours = await shoot(scene, Math.min(count, sceneCount));
  const differing = [];
  const slideAt = (page, i) => page.locator("#presentation-slides-wrapper > .main-slide").nth(i);
  for (let i = 0; i < count; i += 1) {
    // A screenshot can catch a slide half-rasterised (seen on both pages): re-shoot before
    // counting a difference.
    for (let retry = 0; retry < 2 && ours[i] && Buffer.compare(up[i], ours[i]) !== 0; retry += 1) {
      await upstream.waitForTimeout(300);
      up[i] = await slideAt(upstream, i).screenshot({ animations: "disabled" });
      ours[i] = await slideAt(scene, i).screenshot({ animations: "disabled" });
    }
    if (ours[i] && Buffer.compare(up[i], ours[i]) === 0) continue;
    differing.push(i);
    await fs.mkdir(path.join(args.out, name), { recursive: true });
    await fs.writeFile(path.join(args.out, name, `${i}.upstream.png`), up[i]);
    if (ours[i]) await fs.writeFile(path.join(args.out, name, `${i}.scene.png`), ours[i]);
  }
  const entry = { deck: name, slides: count, sceneSlides: sceneCount, identical: count - differing.length, differing,
    attributesMatch: JSON.stringify(upAttrs) === JSON.stringify(sceneAttrs), sceneErrors };
  report.push(entry);
  console.log(JSON.stringify(entry));
  await upstream.close();
  await scene.close();
}
await fs.writeFile(path.join(args.out, "report.json"), JSON.stringify(report, null, 2));
const total = report.reduce((a, r) => a + r.slides, 0);
const same = report.reduce((a, r) => a + r.identical, 0);
console.log(`identical slides: ${same}/${total}`);
await browser.close();
