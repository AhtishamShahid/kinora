// The slide on screen, found by its shape (the largest 16:9 box in view), and addressed in
// slide pixels (1280x720). Nothing here depends on how the slide is drawn.
import { expect } from "playwright/test";

/** The page has drawn what happened so far: two frames, so that work put off to the next one is done too. */
export const drawn = (page) => page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(() => r(0)))));

/** Gives every key the time a hand would: the page draws between keys. */
export function patientKeyboard(page) {
  const kb = page.keyboard, press = kb.press.bind(kb), type = kb.type.bind(kb);
  kb.press = async (key, opts) => { await press(key, opts); await drawn(page).catch(() => {}); };
  kb.type = async (text) => { await type(text, { delay: 12 }); await drawn(page).catch(() => {}); };
}

export class SlideView {
  constructor(page) { this.page = page; }

  async box(min = 420) {
    let last = null;
    // The box must stand still: panels opening next to it change its size.
    await expect.poll(async () => {
      const b = await this.page.evaluate((min) => {
        let best = null;
        for (const el of document.querySelectorAll("body *")) {
          const r = el.getBoundingClientRect();
          if (r.width < min || Math.abs(r.width / r.height - 16 / 9) > 0.012) continue;
          if (r.right < 1 || r.bottom < 1 || r.left >= innerWidth || r.top >= innerHeight) continue;
          if (!best || r.width * r.height > best.width * best.height + 1) best = { x: r.x, y: r.y, width: r.width, height: r.height };
        }
        return best;
      }, min);
      const still = b && last && ["x", "y", "width", "height"].every((k) => Math.abs(b[k] - last[k]) < 0.05);
      last = b;
      return Boolean(still);
    }, { message: "a slide is on screen and stands still", intervals: [60] }).toBe(true);
    return last;
  }
  /** Page coordinates of a point on the slide. */
  async at(x, y) {
    const b = await this.box();
    return { x: b.x + (x * b.width) / 1280, y: b.y + (y * b.height) / 720 };
  }
  async click(x, y, opts = {}) {
    // Two clicks near each other must not become a double click.
    if (Date.now() - (this.clicked || 0) < 700) {
      await this.page.clock.fastForward(450);
      if (this.last && Math.hypot(this.last[0] - x, this.last[1] - y) < 8) x += 9;
    }
    const p = await this.at(x, y);
    for (const k of opts.modifiers || []) await this.page.keyboard.down(k);
    await this.page.mouse.move(p.x, p.y);
    await this.page.mouse.click(p.x, p.y);
    for (const k of opts.modifiers || []) await this.page.keyboard.up(k);
    await drawn(this.page);
    this.clicked = Date.now();
    this.last = [x, y];
  }
  async dblclick(x, y) {
    const p = await this.at(x, y);
    await this.page.mouse.move(p.x, p.y);
    await this.page.clock.fastForward(450);
    await this.page.mouse.dblclick(p.x, p.y);
    await drawn(this.page);
    this.clicked = Date.now();
    this.last = [x, y];
  }
  async hover(x, y) { const p = await this.at(x, y); await this.page.mouse.move(p.x, p.y); }
  /**
   * The middle of the drawn word nearest to a point. Upstream selects text only when a word itself
   * is hit, not the space between words; aiming at a word works for any implementation.
   */
  async ink(x, y, reach = [60, 16]) {
    const b = await this.box(), k = b.width / 1280;
    const clip = { x: b.x + (x - reach[0]) * k, y: b.y + (y - reach[1]) * k, width: 2 * reach[0] * k, height: 2 * reach[1] * k };
    const png = (await this.page.screenshot({ clip, animations: "disabled" })).toString("base64");
    const p = await this.page.evaluate(async ({ b64, gap }) => {
      const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
      const img = await createImageBitmap(new Blob([bytes], { type: "image/png" }));
      const c = document.createElement("canvas");
      c.width = img.width; c.height = img.height;
      const g = c.getContext("2d");
      g.drawImage(img, 0, 0);
      const { data, width: w, height: h } = g.getImageData(0, 0, img.width, img.height);
      const far = (i) => Math.abs(data[i] - data[0]) + Math.abs(data[i + 1] - data[1]) + Math.abs(data[i + 2] - data[2]);
      // Words: runs of columns with ink, joined over gaps narrower than a word space.
      const inked = (i) => { for (let j = 0; j < h; j++) if (far((j * w + i) * 4) > 120) return true; return false; };
      const words = [];
      for (let i = 0; i < w; i++) {
        if (!inked(i)) continue;
        const last = words[words.length - 1];
        if (last && i - last.to <= gap) last.to = i; else words.push({ from: i, to: i });
      }
      const wide = words.filter((v) => v.to - v.from > gap);
      if (!wide.length) return null;
      const mid = (v) => (v.from + v.to) / 2;
      const word = wide.reduce((m, v) => (Math.abs(mid(v) - w / 2) < Math.abs(mid(m) - w / 2) ? v : m));
      let top = h, bottom = 0;
      for (let j = 0; j < h; j++) for (let i = word.from; i <= word.to; i++) if (far((j * w + i) * 4) > 120) { top = Math.min(top, j); bottom = Math.max(bottom, j); }
      return { x: mid(word) + 0.5, y: (top + bottom) / 2 + 0.5 };
    }, { b64: png, gap: 4 });
    if (!p) throw new Error(`no text is drawn near ${x},${y} on the slide`);
    return [x - reach[0] + p.x / k, y - reach[1] + p.y / k];
  }
  async clickText(x, y, opts) { return this.click(...(await this.ink(x, y)), opts); }
  async dblclickText(x, y) { return this.dblclick(...(await this.ink(x, y))); }

  /** Press at one point, release at another, moving in steps as a hand does. */
  async drag(from, to, { steps = 12, hold, modifiers = [] } = {}) {
    const b = await this.box();
    const P = ([x, y]) => [b.x + (x * b.width) / 1280, b.y + (y * b.height) / 720];
    const a = P(from), z = P(to);
    await this.page.mouse.move(...a);
    for (const k of modifiers) await this.page.keyboard.down(k);
    await this.page.mouse.down();
    for (let i = 1; i <= steps; i++) {
      await this.page.mouse.move(a[0] + ((z[0] - a[0]) * i) / steps, a[1] + ((z[1] - a[1]) * i) / steps);
      if (i % 3 === 0) await drawn(this.page);
    }
    await drawn(this.page);
    if (hold) await hold();
    await this.page.mouse.up();
    for (const k of modifiers) await this.page.keyboard.up(k);
    await drawn(this.page);
  }
}
