// Offline asset routing shared by the export-design experiments.
// Reproduces what tools/goldens/templates/render.mjs served when the template
// goldens were recorded, without needing the old-stack backend:
//   http://127.0.0.1:5001/<x> and /<x> on the page origin ->
//     /app_data/templates/** -> $TEMPLATES_DIR/**
//     /static/**             -> <upstream>/servers/fastapi/static/**
//     /vendor/**             -> <upstream>/servers/nextjs/public/vendor/**
//   fonts.googleapis.com     -> CSS synthesised from the vendored font files
// /api/update-svg is answered 400 (3 layouts; recorded as upstream errors).
import fs from "node:fs/promises";
import http from "node:http";
import path from "node:path";

const WEIGHTS = { thin: 100, extralight: 200, light: 300, regular: 400, medium: 500, semibold: 600, bold: 700, extrabold: 800, black: 900 };
const TYPES = { ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".png": "image/png",
  ".jpg": "image/jpeg", ".jpeg": "image/jpeg", ".webp": "image/webp", ".ttf": "font/ttf", ".otf": "font/otf",
  ".woff": "font/woff", ".woff2": "font/woff2", ".html": "text/html" };

export async function startAssetServer({ upstream, templatesDir, pages }) {
  const nextjs = path.join(upstream, "servers/nextjs");
  const vendorFonts = path.join(nextjs, "public/vendor/fonts");
  const familyDirs = new Map();
  for (const category of await fs.readdir(vendorFonts)) {
    const dir = path.join(vendorFonts, category);
    if (!(await fs.stat(dir)).isDirectory()) continue;
    for (const fam of await fs.readdir(dir)) familyDirs.set(fam.toLowerCase(), path.join(dir, fam));
  }
  async function googleCss(url) {
    const families = new URL(url).searchParams.getAll("family").map((f) => f.split(":")[0].replace(/\+/g, " "));
    let css = "";
    for (const family of families) {
      const dir = familyDirs.get(family.toLowerCase().replace(/\s+/g, ""));
      if (!dir) continue;
      for (const file of (await fs.readdir(dir)).filter((f) => /\.(ttf|otf|woff2?)$/i.test(f))) {
        const style = /italic/i.test(file) ? "italic" : "normal";
        const variable = /variable|\[/i.test(file);
        const key = file.replace(/\.[^.]+$/, "").split("-").pop().toLowerCase().replace("italic", "") || "regular";
        const weight = variable ? "100 900" : (WEIGHTS[key] ?? 400);
        css += `@font-face{font-family:'${family}';font-style:${style};font-weight:${weight};` +
          `src:url('/vendor/fonts/${path.relative(vendorFonts, path.join(dir, file)).split(path.sep).map(encodeURIComponent).join("/")}');}\n`;
      }
    }
    return css;
  }
  const roots = [
    ["/app_data/templates/", templatesDir],
    ["/static/", path.join(upstream, "servers/fastapi/static")],
    ["/vendor/", path.join(nextjs, "public/vendor")],
  ];
  const server = http.createServer(async (req, res) => {
    const u = new URL(req.url, "http://x");
    const p = decodeURIComponent(u.pathname);
    try {
      if (p.startsWith("/__page/")) {
        const body = pages.get(p.slice("/__page/".length));
        if (body == null) throw new Error("no page");
        res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
        return res.end(body);
      }
      if (p === "/__gfonts") {
        res.writeHead(200, { "content-type": "text/css" });
        return res.end(await googleCss(`https://fonts.googleapis.com/css2?${u.searchParams}`));
      }
      if (p === "/api/update-svg") { res.writeHead(400); return res.end(); }
      for (const [prefix, dir] of roots) {
        if (!p.startsWith(prefix)) continue;
        const file = path.join(dir, p.slice(prefix.length));
        if (!file.startsWith(dir)) break;
        const body = await fs.readFile(file);
        res.writeHead(200, { "content-type": TYPES[path.extname(file).toLowerCase()] ?? "application/octet-stream" });
        return res.end(body);
      }
      res.writeHead(404); res.end();
    } catch { res.writeHead(404); res.end(); }
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  const origin = `http://127.0.0.1:${server.address().port}`;
  return { server, origin, familyDirs };
}

/** Rewrite the recorded public origin and Google Fonts URLs to the local server. */
export function localizeHtml(html, origin) {
  return html
    .replaceAll("http://127.0.0.1:5001/", `${origin}/`)
    .replaceAll("http://localhost:5001/", `${origin}/`)
    .replace(/https:\/\/fonts\.googleapis\.com\/css2?\?/g, `${origin}/__gfonts?`);
}
