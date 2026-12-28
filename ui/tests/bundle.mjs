import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { build } from "esbuild";

const root = fileURLToPath(new URL("..", import.meta.url));

/** Compiles one of the UI's TypeScript modules for node:test. */
export async function bundle(file, options = {}) {
  const directory = await mkdtemp(path.join(tmpdir(), "presenton-ui-test-"));
  try {
    const outfile = path.join(directory, "bundle.mjs");
    await build({
      absWorkingDir: root, entryPoints: [path.join(root, file)], outfile,
      bundle: true, platform: "node", format: "esm", logLevel: "silent", ...options,
    });
    return await import(pathToFileURL(outfile).href);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
}
