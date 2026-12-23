#!/usr/bin/env node
// Generate the static tables presenton-scene embeds from upstream sources:
//   node tools/scene/gen-tables.mjs <upstream>/servers/nextjs crates/presenton-scene/src/html/assets
// - local-fonts.json: LOCAL_FONT_OPTIONS (components/slide-editor/text/local-fonts.ts)
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { createRequire } from "node:module";
import { pathToFileURL } from "node:url";

const [nextjs, outDir] = process.argv.slice(2).map((p) => path.resolve(p));
const { build } = createRequire(path.join(nextjs, "package.json"))("esbuild");
const dir = await fs.mkdtemp(path.join(os.tmpdir(), "scene-tables-"));
try {
  const load = async (entry) => {
    const outfile = path.join(dir, entry.replace(/[^\w]/g, "_") + ".mjs");
    await build({ entryPoints: [path.join(nextjs, entry)], outfile, bundle: true, platform: "node", format: "esm",
      tsconfig: path.join(nextjs, "tsconfig.json"), logLevel: "silent" });
    return import(pathToFileURL(outfile).href);
  };
  const fonts = await load("components/slide-editor/text/local-fonts.ts");
  await fs.writeFile(path.join(outDir, "local-fonts.json"), JSON.stringify(fonts.LOCAL_FONT_OPTIONS) + "\n");
} finally {
  await fs.rm(dir, { recursive: true, force: true });
}
