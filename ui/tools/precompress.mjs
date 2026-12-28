// precompress.mjs <dir or file>...: writes .br (quality 11) and .gz (level 9) beside every file that gets
// smaller by it, for a server that picks them by Accept-Encoding. Prints the totals.
import { readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import path from "node:path";
import { brotliCompressSync, constants, gzipSync } from "node:zlib";

const COMPRESSED = /\.(br|gz|woff2?|png|jpe?g|gif|webp|avif|mp4|webm)$/;
const total = { files: 0, raw: 0, br: 0, gz: 0 };
for (const start of process.argv.slice(2)) {
  const names = statSync(start).isDirectory() ? readdirSync(start, { recursive: true }) : [""];
  for (const name of names) {
    const file = path.join(start, name);
    if (/\.(br|gz)$/.test(file) || !statSync(file).isFile()) continue;
    const raw = readFileSync(file);
    const sizes = { br: raw.length, gz: raw.length };
    if (!COMPRESSED.test(file)) {
      const variants = {
        br: brotliCompressSync(raw, { params: { [constants.BROTLI_PARAM_SIZE_HINT]: raw.length } }), // quality 11 is the default
        gz: gzipSync(raw, { level: 9 }),
      };
      for (const [extension, data] of Object.entries(variants)) {
        if (data.length >= raw.length) continue;
        writeFileSync(`${file}.${extension}`, data);
        sizes[extension] = data.length;
      }
    }
    total.files += 1;
    total.raw += raw.length;
    total.br += sizes.br;
    total.gz += sizes.gz;
  }
}
console.log(`${total.files} files, ${total.raw} bytes; brotli ${total.br}, gzip ${total.gz}`);
