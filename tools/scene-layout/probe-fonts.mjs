#!/usr/bin/env node
// Records the golden environment's system font resolution (docs/export-design.md §8
// decision 4): for each family name, whether Chromium treats it as available (the same
// canvas test snapshot.js uses) and which platform fonts render Latin / Arabic / Hebrew /
// CJK / Japanese text in it (CDP CSS.getPlatformFontsForNode). The result is the source of
// presenton_scene::layout's fixed fallback table.
//
// Usage: NODE_PATH=$(npm root -g) node tools/scene-layout/probe-fonts.mjs > fallback.json
import { createRequire } from "node:module";
const require = createRequire(import.meta.url);
const { chromium } = require(require.resolve("playwright", { paths: [process.env.NODE_PATH ?? ""] }));
const FAMILIES = ["Arial", "Helvetica", "sans-serif", "serif", "monospace", "Times New Roman", "Segoe UI", "Tahoma",
  "Noto Sans Arabic", "Albert Sans", "system-ui", "ui-sans-serif", "Apple Color Emoji", "Segoe UI Emoji",
  "Segoe UI Symbol", "Noto Color Emoji", "Liberation Sans", "Liberation Serif", "DejaVu Sans", "Inter", "Tinos",
  "Arimo", "Courier New", "Georgia", "Verdana", "Roboto", "Open Sans", "Lato", "Montserrat", "Poppins", "Calibri", "Cambria",
  "ui-monospace", "Menlo", "Consolas", "Liberation Mono", "Noto Sans", "Noto Serif", "Noto Sans CJK SC", "cursive", "fantasy"];
const SAMPLES = { latin: "Hamburgefonstiv", arabic: "تحقق الاستراتيجية", hebrew: "האסטרטגיה", cjk: "我们的增长战略", ja: "成長戦略はすべて", sym: "→•✓★" };
const browser = await chromium.launch();
const page = await browser.newPage();
await page.setContent("<html><body></body></html>");
const cdp = await page.context().newCDPSession(page);
await cdp.send("DOM.enable"); await cdp.send("CSS.enable");
const out = {};
for (const family of FAMILIES) {
  for (const [weight, style] of [[400, "normal"], [700, "normal"], [400, "italic"]]) {
    const css = /^(sans-serif|serif|monospace|system-ui|ui-sans-serif|ui-monospace|cursive|fantasy)$/.test(family) ? family : JSON.stringify(family);
    const available = await page.evaluate(([css, weight, style]) => {
      const ctx = document.createElement("canvas").getContext("2d");
      const T = "abcdefghijklmnopqrstuvwxyz ABCDEFGHIJKLMNOPQRSTUVWXYZ 0123456789 WMmil.,";
      const w = ["monospace", "serif", "sans-serif"].map((fb) => { ctx.font = `${style} ${weight} 72px ${css}, ${fb}`; return ctx.measureText(T).width; });
      return w[0] === w[1] && w[1] === w[2];
    }, [css, weight, style]);
    const fonts = {};
    for (const [script, text] of Object.entries(SAMPLES)) {
      await page.evaluate(([css, weight, style, text]) => {
        document.body.innerHTML = "";
        const s = document.createElement("span"); s.id = "p"; s.textContent = text;
        s.style.cssText = `font-family:${css};font-weight:${weight};font-style:${style};font-size:20px`;
        document.body.appendChild(s);
      }, [css, weight, style, text]);
      const { root } = await cdp.send("DOM.getDocument");
      const { nodeId } = await cdp.send("DOM.querySelector", { nodeId: root.nodeId, selector: "#p" });
      const { fonts: pf } = await cdp.send("CSS.getPlatformFontsForNode", { nodeId });
      fonts[script] = pf.map((f) => `${f.familyName}|${f.postScriptName}|${f.glyphCount}`);
    }
    out[`${family}|${weight}|${style}`] = { available, fonts };
  }
}
console.log(JSON.stringify(out, null, 1));
await browser.close();
