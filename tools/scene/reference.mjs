#!/usr/bin/env node
// Upstream reference renderer for presenton-scene::html.
//
// Bundles upstream's lib/template-v2-json-to-html.ts with esbuild (from upstream's
// servers/nextjs/node_modules) and renders inputs with it, server side (no window), exactly
// as tools/goldens/templates/render.mjs does.
//
//   node reference.mjs --nextjs <upstream>/servers/nextjs corpus <inputs.json.gz> <goldens/templates>
//       re-render the golden corpus from its inputs and check it is byte-identical
//       (validates crates/presenton-scene/tests/fixtures/template-inputs.json.gz)
//   node reference.mjs --nextjs <...> render <cases.json> <out.json>
//       cases: [{ui, fonts?, fragment?}] -> [{html}|{error}]  (differential testing)
//   node reference.mjs --nextjs <...> eval <module-relative-path> <export> <args.json> <out.json>
//       call any exported upstream function on each JSON args array (unit-level differential tests)
import fs from "node:fs/promises";
import path from "node:path";
import zlib from "node:zlib";
import { createRequire } from "node:module";
import { pathToFileURL } from "node:url";
import os from "node:os";

const argv = process.argv.slice(2);
const ni = argv.indexOf("--nextjs");
if (ni < 0) throw new Error("--nextjs <upstream>/servers/nextjs required");
const nextjs = path.resolve(argv[ni + 1]);
argv.splice(ni, 2);
const [mode, ...rest] = argv;

const { build } = createRequire(path.join(nextjs, "package.json"))("esbuild");
const bundleDir = await fs.mkdtemp(path.join(os.tmpdir(), "scene-ref-"));
async function load(entry) {
  const outfile = path.join(bundleDir, entry.replace(/[^\w]/g, "_") + ".mjs");
  await build({ entryPoints: [path.join(nextjs, entry)], outfile, bundle: true, platform: "node",
    format: "esm", tsconfig: path.join(nextjs, "tsconfig.json"), logLevel: "silent" });
  return import(pathToFileURL(outfile).href);
}
const readJson = async (p) => {
  let buf = await fs.readFile(p);
  if (p.endsWith(".gz")) buf = zlib.gunzipSync(buf);
  return JSON.parse(buf.toString("utf8"));
};

try {
  if (mode === "corpus") {
    const [inputs, goldens] = rest;
    const r = await load("lib/template-v2-json-to-html.ts");
    let same = 0, diff = 0;
    for (const t of await readJson(inputs)) {
      const files = (await fs.readdir(path.join(goldens, t.template))).filter((f) => f.endsWith(".html")).sort();
      for (const [i, layout] of t.layouts.entries()) {
        const html = r.templateV2UiToHtml(layout, { fonts: t.fonts });
        const name = files.find((f) => f.startsWith(String(i).padStart(2, "0") + "-"));
        const golden = await fs.readFile(path.join(goldens, t.template, name), "utf8");
        if (golden === html) same++; else { diff++; console.log(`DIFF ${t.template}/${name}`); }
      }
    }
    console.log(`${same} identical, ${diff} different`);
    process.exitCode = diff ? 1 : 0;
  } else if (mode === "render") {
    const [casesPath, outPath] = rest;
    const r = await load("lib/template-v2-json-to-html.ts");
    const out = (await readJson(casesPath)).map((c) => {
      try {
        const fn = c.fragment ? r.templateV2UiToHtmlFragment : r.templateV2UiToHtml;
        return { html: fn(c.ui, { fonts: c.fonts }) ?? null };
      } catch (e) { return { error: String(e?.message ?? e) }; }
    });
    await fs.writeFile(outPath, JSON.stringify(out));
  } else if (mode === "eval") {
    const [entry, name, argsPath, outPath] = rest;
    const m = await load(entry);
    const out = (await readJson(argsPath)).map((args) => {
      try { return { value: m[name](...args) ?? null }; } catch (e) { return { error: String(e?.message ?? e) }; }
    });
    await fs.writeFile(outPath, JSON.stringify(out));
  } else {
    throw new Error(`unknown mode ${mode}`);
  }
} finally {
  await fs.rm(bundleDir, { recursive: true, force: true });
}
