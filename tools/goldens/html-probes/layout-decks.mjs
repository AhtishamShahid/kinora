#!/usr/bin/env node
// Writes one single-slide export deck per golden Template V2 layout
// (goldens/templates/<template>/<layout>.html), in the export DOM contract, for
// record.mjs. The slide wrapper is the one tools/export-design/measure-export.mjs uses
// (a stand-in for S2's /pdf-maker deck document until that lands).
//
// Usage: node tools/goldens/html-probes/layout-decks.mjs --goldens goldens/templates --out <dir> [--only civic/00-...]
import fs from "node:fs/promises";
import path from "node:path";
import { parseArgs } from "node:util";

const { values: args } = parseArgs({ options: { goldens: { type: "string", default: "goldens/templates" }, out: { type: "string" }, only: { type: "string" } } });
const manifest = JSON.parse(await fs.readFile(path.join(args.goldens, "manifest.json"), "utf8"));
let files = manifest.layouts.filter((l) => l.file).map((l) => l.file.replace(/\.png$/, ""));
if (args.only) files = files.filter((f) => args.only.split(",").includes(f));
await fs.mkdir(args.out, { recursive: true });
for (const f of files) {
  const html = await fs.readFile(path.join(args.goldens, `${f}.html`), "utf8");
  const head = html.slice(html.indexOf("<head>") + 6, html.indexOf("</head>"));
  let body = html.slice(html.indexOf("<body>") + 6, html.lastIndexOf("</body>"));
  const scripts = [];
  body = body.replace(/<script[\s\S]*?<\/script>/g, (s) => { scripts.push(s); return ""; });
  const deck = `<!doctype html><html><head>${head}</head><body style="margin:0">` +
    `<div id="presentation-slides-wrapper"><div class="main-slide" data-speaker-note="Note for ${path.basename(f)}" ` +
    `style="width:1280px;height:720px;overflow:hidden;position:relative">${body}</div></div>${scripts.join("")}</body></html>`;
  await fs.writeFile(path.join(args.out, `${f.replace("/", "__")}.html`), deck);
}
console.log(`wrote ${files.length} decks to ${args.out}`);
