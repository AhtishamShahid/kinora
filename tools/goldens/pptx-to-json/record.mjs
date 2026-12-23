#!/usr/bin/env node
// Black-box recorder for @presenton/export-core's `pptx-to-json` task.
//
// For every <corpus>/*.pptx this runs the task in a fresh child process (exactly
// what the old stack's runner does: runTask({type: "pptx-to-json", pptx_path}),
// outputDirectory = APP_DATA_DIRECTORY) and stores one normalised golden per deck:
//
//   <out>/<deck>.json = {
//     "presentation": <presentation.json, parsed; key order kept>,
//     "pretty": true,              // the file was JSON.stringify(value, null, 2) + "\n"
//     "files": { "<rel path>": { "sha256": "...", "bytes": n, "text"?: "..." } }
//   }
//
// Extracted files are referenced by hash only, except small generated text
// files (SVG/CSS), whose content is kept so differences can be read.
//
// Usage:
//   node record.mjs --export-core <dir containing node_modules/@presenton/export-core>
//                   --corpus <dir of .pptx> --out <goldens dir> [--only a,b]

import fs from "node:fs/promises";
import path from "node:path";
import crypto from "node:crypto";
import { createRequire } from "node:module";
import { parseArgs } from "node:util";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const { values: args } = parseArgs({
  options: {
    "export-core": { type: "string" },
    corpus: { type: "string" },
    out: { type: "string" },
    only: { type: "string" },
    "run-one": { type: "string" },
    work: { type: "string" },
  },
});

if (args["run-one"]) {
  const require = createRequire(path.join(path.resolve(args["export-core"]), "package.json"));
  const { runTask } = await import(require.resolve("@presenton/export-core"));
  const work = path.resolve(args.work);
  const res = await runTask(
    { type: "pptx-to-json", pptx_path: path.resolve(args["run-one"]) },
    { outputDirectory: work, tempDirectory: path.join(work, "tmp") },
  );
  await fs.writeFile(path.join(work, "response.json"), JSON.stringify(res));
  process.exit(0);
}

async function walk(dir, base = dir) {
  const out = [];
  for (const e of await fs.readdir(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) out.push(...(await walk(p, base)));
    else out.push(path.relative(base, p).split(path.sep).join("/"));
  }
  return out.sort();
}

const corpus = path.resolve(args.corpus);
const out = path.resolve(args.out);
await fs.mkdir(out, { recursive: true });
const only = new Set((args.only || "").split(",").filter(Boolean));
const decks = (await fs.readdir(corpus)).filter((f) => f.endsWith(".pptx")).sort();
const self = fileURLToPath(import.meta.url);

for (const deck of decks) {
  const name = deck.replace(/\.pptx$/, "");
  if (only.size && !only.has(name)) continue;
  const work = await fs.mkdtemp(path.join(out, ".work-"));
  try {
    try {
      execFileSync(process.execPath, [self, "--export-core", args["export-core"], "--run-one", path.join(corpus, deck), "--work", work], {
        stdio: ["ignore", "ignore", "pipe"],
      });
    } catch (e) {
      const golden = { error: String(e.stderr || e.message).split("\n").find((l) => l.includes("Error")) || "failed" };
      await fs.writeFile(path.join(out, `${name}.json`), JSON.stringify(golden, null, 1) + "\n");
      console.log(`${name}: error`);
      continue;
    }
    const res = JSON.parse(await fs.readFile(path.join(work, "response.json"), "utf8"));
    const dir = path.dirname(res.filePath);
    if (path.basename(res.filePath) !== "presentation.json" || path.dirname(dir) !== path.join(work, "pptx-to-json")) {
      throw new Error(`unexpected output layout: ${res.filePath}`);
    }
    const text = await fs.readFile(res.filePath, "utf8");
    const presentation = JSON.parse(text);
    const files = {};
    for (const rel of await walk(dir)) {
      if (rel === "presentation.json") continue;
      const data = await fs.readFile(path.join(dir, rel));
      const entry = { sha256: crypto.createHash("sha256").update(data).digest("hex"), bytes: data.length };
      if (/\.(svg|css)$/i.test(rel) && data.length < 16384) entry.text = data.toString("utf8");
      files[rel] = entry;
    }
    const dirs = (await fs.readdir(dir, { withFileTypes: true })).filter((e) => e.isDirectory()).map((e) => e.name).sort();
    const golden = { pretty: text === JSON.stringify(presentation, null, 2) + "\n", dirs, files, presentation };
    await fs.writeFile(path.join(out, `${name}.json`), JSON.stringify(golden, null, 1) + "\n");
    console.log(`${name}: ${presentation.layouts?.length ?? 0} slides, ${Object.keys(files).length} files`);
  } finally {
    await fs.rm(work, { recursive: true, force: true });
  }
}
