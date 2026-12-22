// Probe the old stack's LiteParse pipeline stage by stage, to compare the
// native Rust port against it. Run from the liteparse runtime dir:
//   cd <liteparse>; node <repo>/tools/documents/liteparse_probe.mjs <pdf> <dpi> <outdir>
// Writes <outdir>/items.json (pdf.js text items as LiteParse sees them),
// <outdir>/page-N.png (pdfium render) and <outdir>/ocr-N.json (tesseract.js words).
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
const require = createRequire(path.join(process.cwd(), "x.js"));
const lpDir = path.dirname(require.resolve("@llamaindex/liteparse/package.json"));
const { PdfJsEngine } = await import(path.join(lpDir, "dist/src/engines/pdf/pdfjs.js"));
const { TesseractEngine } = await import(path.join(lpDir, "dist/src/engines/ocr/tesseract.js"));
const [file, dpiArg, out] = process.argv.slice(2);
const dpi = Number(dpiArg || 150);
fs.mkdirSync(out, { recursive: true });
const eng = new PdfJsEngine();
const doc = await eng.loadDocument(file);
const pages = await eng.extractAllPages(doc, 1000, undefined, { extractImages: true });
fs.writeFileSync(path.join(out, "items.json"), JSON.stringify(pages, null, 1));
if (process.env.OCR !== "0") {
  const ocr = new TesseractEngine(1, process.env.TESSDATA_PREFIX);
  for (const p of pages) {
    const png = await eng.renderPageImage(doc, p.pageNum, dpi);
    fs.writeFileSync(path.join(out, `page-${p.pageNum}.png`), png);
    const words = await ocr.recognize(png, { language: "eng", correctRotation: true });
    fs.writeFileSync(path.join(out, `ocr-${p.pageNum}.json`), JSON.stringify(words, null, 1));
  }
  await ocr.terminate();
}
await eng.close(doc);
