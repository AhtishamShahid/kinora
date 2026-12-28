/**
 * Lists the files of upstream's public/ that nothing names: neither the built UI, nor the server's
 * sources, nor the built-in templates. Put new ones in public-unused.txt (used by the Dockerfile),
 * but not those whose name is put together in code (generate/*-check.svg), nor licences.
 *
 *   node tools/unused-public.mjs <upstream checkout>
 */
import { readdirSync, readFileSync, statSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repo = fileURLToPath(new URL("../..", import.meta.url));
const upstream = process.argv[2];
if (!upstream) throw new Error("usage: node tools/unused-public.mjs <upstream checkout>");
const publicDir = path.join(upstream, "servers/nextjs/public");
const files = (dir) => readdirSync(dir, { recursive: true }).filter((file) => statSync(path.join(dir, file)).isFile());
const text = [
  [path.join(repo, "ui/dist"), /\.(js|css|html)$/],
  [path.join(repo, "crates"), /\.(rs|json|txt|html|js)$/],
  [path.join(upstream, "templates"), /\.json$/],
]
  .flatMap(([dir, type]) => files(dir).filter((file) => type.test(file) && !file.includes("/target/")).map((file) => path.join(dir, file)))
  .map((file) => readFileSync(file, "utf8"))
  .join("\n");

for (const file of files(publicDir).sort()) {
  // The font catalogue (local-fonts.ts, the server's font.rs) and the scripts of Smart slides.
  if (file.startsWith("vendor/")) continue;
  const name = path.basename(file);
  if (!text.includes(name) && !text.includes(encodeURI(name))) console.log(file);
}
