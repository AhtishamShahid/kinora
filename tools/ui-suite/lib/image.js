// Screenshots are compared small (at most 480 px wide): that shows a missing, moved, or recoloured
// element, ignores glyph anti-aliasing, and keeps the committed references at a few kB each.
// The browser under test decodes and scales, so no image library is needed.
const WIDTH = 480;

/** Returns { webp: Buffer, bad, worst } for a PNG and an optional reference. */
export async function shrinkAndCompare(page, png, reference, ignore = []) {
  const r = await page.evaluate(async ({ png, ref, WIDTH, ignore }) => {
    const load = async (b64, type) => createImageBitmap(await (await fetch(`data:${type};base64,${b64}`)).blob());
    const img = await load(png, "image/png");
    const w = Math.min(WIDTH, img.width), h = Math.max(1, Math.round((img.height * w) / img.width));
    const draw = (bmp) => {
      const c = document.createElement("canvas");
      c.width = w; c.height = h;
      const g = c.getContext("2d", { willReadFrequently: true });
      g.imageSmoothingQuality = "high";
      g.drawImage(bmp, 0, 0, w, h);
      return c;
    };
    const now = draw(img);
    const out = { width: w, height: h, webp: now.toDataURL("image/webp", 0.82).split(",")[1] };
    if (!ref) return out;
    const old = await load(ref, "image/webp");
    if (Math.abs(old.width - w) > 1 || Math.abs(old.height - h) > 2) return { ...out, bad: 1, worst: 255, note: `size ${old.width}x${old.height} became ${w}x${h}` };
    // Both sides go through the same lossy encoding before they are compared.
    const same = await load(out.webp, "image/webp");
    const a = draw(old).getContext("2d").getImageData(0, 0, w, h).data;
    const b = draw(same).getContext("2d").getImageData(0, 0, w, h).data;
    // Mean difference per 8x8 block, all channels: robust to a pixel of anti-aliasing.
    const B = 8;
    let blocks = 0, bad = 0, worst = 0, where = "";
    for (let y = 0; y < h; y += B) for (let x = 0; x < w; x += B) {
      if (ignore.some(([l, t, r, b]) => x < r * w && x + B > l * w && y < b * h && y + B > t * h)) continue;
      let sum = 0, n = 0;
      for (let j = y; j < Math.min(h, y + B); j++) for (let i = x; i < Math.min(w, x + B); i++) {
        const p = (j * w + i) * 4;
        sum += Math.abs(a[p] - b[p]) + Math.abs(a[p + 1] - b[p + 1]) + Math.abs(a[p + 2] - b[p + 2]);
        n += 3;
      }
      const d = sum / n;
      blocks++;
      if (d > 14) bad++;
      if (d > worst) { worst = d; where = `${x},${y}`; }
    }
    return { ...out, bad: bad / blocks, worst, where };
  }, { png: png.toString("base64"), ref: reference?.toString("base64"), WIDTH, ignore });
  return { ...r, webp: Buffer.from(r.webp, "base64") };
}
