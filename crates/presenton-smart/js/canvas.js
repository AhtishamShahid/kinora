// A 2D canvas context that records what is drawn instead of painting it. Paths are kept in
// canvas pixels (the current transform applied, arcs as Béziers), so the recording is a flat
// list of fills, strokes, texts and clips that presenton-render replays on its own canvas.
(function (gap, metrics, limits) {
  "use strict";
  const EM = 2048;
  const REGULAR = metrics.regular, BOLD = metrics.bold;
  const unsupported = (what) => { gap(what); throw new Error("Not supported outside a browser: " + what); };

  /** `[style] [weight] size[/line-height] family` as canvas fonts are written. */
  function parseFont(font) {
    const m = /^\s*((?:[\w-]+\s+)*?)(\d*\.?\d+)(px|pt|em|rem)(?:\s*\/\s*[\w.%]+)?\s+(.+?)\s*$/.exec(font);
    if (!m) return null;
    let weight = 400, italic = false;
    for (const word of m[1].trim().split(/\s+/)) {
      if (word === "italic" || word === "oblique") italic = true;
      else if (word === "bold") weight = 700;
      else if (word === "bolder") weight = 700;
      else if (word === "lighter") weight = 100;
      else if (/^\d+$/.test(word)) weight = Number(word);
      else if (word && word !== "normal" && word !== "small-caps") return null;
    }
    const unit = { px: 1, pt: 4 / 3, em: 10, rem: 16 }[m[3]];
    return { family: m[4], size: Number(m[2]) * unit, weight, italic };
  }
  function advance(code, table) {
    if (code >= 32 && code < 127) return table[code - 32];
    if (code < 32 || (code >= 0x300 && code < 0x370) || code === 0x200d || code === 0xfe0f) return 0;
    if (code === 0xa0) return 569;
    if (code >= 0xc0 && code < 0x250) {
      const base = String.fromCodePoint(code).normalize("NFD").charCodeAt(0);
      return base < 127 && base >= 32 ? table[base - 32] : 1139;
    }
    if (code === 0x2014 || code === 0x2026 || code === 0x2192) return 2048;
    if (code === 0x20ac || code === 0x2013) return 1139;
    if (code === 0x2019 || code === 0x2018) return 455;
    if (code >= 0x1100) return code < 0x2000 || code >= 0x2190 ? 2048 : 1139;
    return 1139;
  }
  const WIDTHS = new Map(), MOST_WIDTHS = 20000;
  /** The width of `text` in the font it is painted in; an estimate where nobody can tell. */
  function measure(text, font) {
    if (!text) return 0;
    text = text.replace(/[\t\n\f\r]/g, " ");
    if (!metrics.width) return estimate(text, font);
    const key = JSON.stringify([font.family, font.size, font.weight, font.italic, text]);
    let width = WIDTHS.get(key);
    if (width === undefined) {
      width = metrics.width(font.family, font.size, font.weight, font.italic, text) ?? estimate(text, font);
      if (WIDTHS.size < MOST_WIDTHS) WIDTHS.set(key, width);
    }
    return width;
  }
  function estimate(text, font) {
    const table = font.weight >= 600 ? BOLD : REGULAR;
    let units = 0;
    for (const c of text) units += advance(c.codePointAt(0), table);
    return (units * font.size) / EM;
  }

  class CanvasGradient {
    constructor(kind, at) { Object.defineProperty(this, "$record", { value: { kind, at, stops: [] } }); }
    addColorStop(offset, color) {
      if (!(offset >= 0 && offset <= 1)) throw new Error("The provided value is outside the range (0.0, 1.0).");
      this.$record.stops.push([Number(offset), String(color)]);
    }
  }
  class CanvasPattern {}
  globalThis.CanvasGradient = CanvasGradient;
  globalThis.CanvasPattern = CanvasPattern;

  const fresh = () => ({
    m: [1, 0, 0, 1, 0, 0], clips: 0, fillStyle: "#000000", strokeStyle: "#000000", globalAlpha: 1, lineWidth: 1, lineCap: "butt",
    lineJoin: "miter", miterLimit: 10, lineDashOffset: 0, dash: [], font: "10px sans-serif", parsed: { family: "sans-serif", size: 10, weight: 400, italic: false },
    textAlign: "start", textBaseline: "alphabetic", direction: "ltr", shadowBlur: 0, shadowColor: "rgba(0, 0, 0, 0)", shadowOffsetX: 0, shadowOffsetY: 0,
    globalCompositeOperation: "source-over", imageSmoothingEnabled: true, imageSmoothingQuality: "low", filter: "none", letterSpacing: "0px", wordSpacing: "0px",
    fontKerning: "auto", fontStretch: "normal", fontVariantCaps: "normal", textRendering: "auto",
  });
  const CHECKED = { fontVariantCaps: "normal", letterSpacing: "0px", wordSpacing: "0px", filter: "none", direction: "ltr" };
  const multiply = (a, b) => [a[0] * b[0] + a[2] * b[1], a[1] * b[0] + a[3] * b[1], a[0] * b[2] + a[2] * b[3], a[1] * b[2] + a[3] * b[3], a[0] * b[4] + a[2] * b[5] + a[4], a[1] * b[4] + a[3] * b[5] + a[5]];
  const scaleOf = (m) => Math.sqrt(Math.abs(m[0] * m[3] - m[1] * m[2]));
  const round = (v) => Math.round(v * 1000) / 1000;
  const finite = (...v) => v.every((x) => Number.isFinite(Number(x)));

  class Path2D {
    constructor(other) { this.d = other instanceof Path2D ? other.d.slice() : []; this.at = null; if (typeof other === "string") unsupported("Path2D from an SVG path"); }
    point(m, x, y) { return [m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]]; }
    move(m, x, y) { const [a, b] = this.point(m, x, y); this.d.push(["M", a, b]); this.at = this.start = [a, b]; }
    line(m, x, y) { if (!this.at) return this.move(m, x, y); const [a, b] = this.point(m, x, y); this.d.push(["L", a, b]); this.at = [a, b]; }
    cubic(m, ...c) {
      if (!this.at) this.move(m, c[0], c[1]);
      const p = this.point(m, c[0], c[1]).concat(this.point(m, c[2], c[3]), this.point(m, c[4], c[5]));
      this.d.push(["C", ...p]);
      this.at = p.slice(4);
    }
    quad(m, cx, cy, x, y) {
      if (!this.at) this.move(m, cx, cy);
      const [px, py] = this.at, [qx, qy] = this.point(m, cx, cy), [ex, ey] = this.point(m, x, y);
      this.d.push(["C", px + ((qx - px) * 2) / 3, py + ((qy - py) * 2) / 3, ex + ((qx - ex) * 2) / 3, ey + ((qy - ey) * 2) / 3, ex, ey]);
      this.at = [ex, ey];
    }
    end() { if (this.at) { this.d.push(["Z"]); this.at = this.start; } }
    // Not named `arc`: that is the public method below.
    sector(m, x, y, rx, ry, turn, from, to, anticlockwise) {
      if (rx < 0 || ry < 0) throw new Error("The radius provided is negative.");
      const full = 2 * Math.PI;
      let sweep = to - from;
      if (!anticlockwise) sweep = sweep >= full ? full : ((sweep % full) + full) % full;
      else sweep = sweep <= -full ? -full : -(((-sweep % full) + full) % full);
      const c = Math.cos(turn), s = Math.sin(turn);
      const own = multiply(m, [c * rx, s * rx, -s * ry, c * ry, x, y]);
      const x0 = Math.cos(from), y0 = Math.sin(from);
      if (this.at) this.line(own, x0, y0); else this.move(own, x0, y0);
      const steps = Math.ceil(Math.abs(sweep) / (Math.PI / 2) - 1e-9);
      if (!steps) return;
      const step = sweep / steps, k = (4 / 3) * Math.tan(step / 4);
      for (let i = 0; i < steps; i++) {
        const a = from + step * i, b = a + step;
        this.cubic(own, Math.cos(a) - k * Math.sin(a), Math.sin(a) + k * Math.cos(a), Math.cos(b) + k * Math.sin(b), Math.sin(b) - k * Math.cos(b), Math.cos(b), Math.sin(b));
      }
    }
    corner(m, x1, y1, x2, y2, r) {
      if (!this.at) this.move(m, x1, y1);
      const det = m[0] * m[3] - m[1] * m[2] || 1;
      const dx = this.at[0] - m[4], dy = this.at[1] - m[5];
      const x0 = (m[3] * dx - m[2] * dy) / det, y0 = (m[0] * dy - m[1] * dx) / det;
      const ax = x0 - x1, ay = y0 - y1, bx = x2 - x1, by = y2 - y1;
      const la = Math.hypot(ax, ay), lb = Math.hypot(bx, by), cross = ax * by - ay * bx;
      if (!la || !lb || !r || Math.abs(cross) < 1e-9 * la * lb) return this.line(m, x1, y1);
      const angle = Math.acos(Math.max(-1, Math.min(1, (ax * bx + ay * by) / (la * lb))));
      const t = r / Math.tan(angle / 2), h = r / Math.sin(angle / 2);
      const sx = x1 + (ax / la) * t, sy = y1 + (ay / la) * t, ex = x1 + (bx / lb) * t, ey = y1 + (by / lb) * t;
      const mx = ax / la + bx / lb, my = ay / la + by / lb, lm = Math.hypot(mx, my);
      const cx = x1 + (mx / lm) * h, cy = y1 + (my / lm) * h;
      this.line(m, sx, sy);
      this.sector(m, cx, cy, r, r, 0, Math.atan2(sy - cy, sx - cx), Math.atan2(ey - cy, ex - cx), cross > 0);
    }
    box(m, x, y, w, h) { this.move(m, x, y); this.line(m, x + w, y); this.line(m, x + w, y + h); this.line(m, x, y + h); this.end(); }
    rounded(m, x, y, w, h, radii) {
      let r = (Array.isArray(radii) ? radii : [radii === undefined ? 0 : radii]).map((v) => (typeof v === "object" && v ? Math.min(v.x || 0, v.y || 0) : Number(v) || 0));
      if (r.length < 1 || r.length > 4 || r.some((v) => v < 0)) throw new RangeError("invalid radii");
      r = r.length === 1 ? [r[0], r[0], r[0], r[0]] : r.length === 2 ? [r[0], r[1], r[0], r[1]] : r.length === 3 ? [r[0], r[1], r[2], r[1]] : r;
      if (w < 0) { x += w; w = -w; r = [r[1], r[0], r[3], r[2]]; }
      if (h < 0) { y += h; h = -h; r = [r[3], r[2], r[1], r[0]]; }
      const f = Math.min(1, w / (r[0] + r[1] || 1), w / (r[2] + r[3] || 1), h / (r[0] + r[3] || 1), h / (r[1] + r[2] || 1));
      r = r.map((v) => v * f);
      const q = Math.PI / 2;
      this.move(m, x + r[0], y);
      this.line(m, x + w - r[1], y);
      if (r[1]) this.sector(m, x + w - r[1], y + r[1], r[1], r[1], 0, -q, 0);
      this.line(m, x + w, y + h - r[2]);
      if (r[2]) this.sector(m, x + w - r[2], y + h - r[2], r[2], r[2], 0, 0, q);
      this.line(m, x + r[3], y + h);
      if (r[3]) this.sector(m, x + r[3], y + h - r[3], r[3], r[3], 0, q, 2 * q);
      this.line(m, x, y + r[0]);
      if (r[0]) this.sector(m, x + r[0], y + r[0], r[0], r[0], 0, 2 * q, 3 * q);
      this.end();
    }
  }
  const IDENTITY = [1, 0, 0, 1, 0, 0];
  for (const [name, count, run] of [
    ["moveTo", 2, (p, m, a) => p.move(m, ...a)], ["lineTo", 2, (p, m, a) => p.line(m, ...a)],
    ["bezierCurveTo", 6, (p, m, a) => p.cubic(m, ...a)], ["quadraticCurveTo", 4, (p, m, a) => p.quad(m, ...a)],
    ["rect", 4, (p, m, a) => p.box(m, ...a)], ["arcTo", 5, (p, m, a) => p.corner(m, ...a)],
    ["arc", 5, (p, m, a, ccw) => p.sector(m, a[0], a[1], a[2], a[2], 0, a[3], a[4], ccw)],
    ["ellipse", 7, (p, m, a, ccw) => p.sector(m, a[0], a[1], a[2], a[3], a[4], a[5], a[6], ccw)],
    ["roundRect", 4, (p, m, a, radii) => p.rounded(m, ...a, radii)],
    ["closePath", 0, (p) => p.end()],
  ]) {
    Path2D.prototype[name] = function (...args) { if (finite(...args.slice(0, count))) run(this, IDENTITY, args.slice(0, count).map(Number), args[count]); };
    Path2D.prototype["_" + name] = function (m, args) { if (finite(...args.slice(0, count))) run(this, m, args.slice(0, count).map(Number), args[count]); };
  }
  Path2D.prototype.addPath = function (other) { this.d.push(...other.d); };
  globalThis.Path2D = Path2D;

  let total = 0;
  /** Count `amount` recorded numbers for the slide being drawn. One that draws too much loses
   * its recordings, so that the others have room. */
  function count(recorder, amount) {
    const slide = limits.account();
    if (!slide.over) {
      slide.recorders.add(recorder);
      slide.drawn += amount;
      total += amount;
      if (slide.drawn <= limits.slide && total <= limits.drawing) return;
      slide.over = true;
      total -= slide.drawn;
      for (const r of slide.recorders) r.ops = [];
      gap("draws too much");
    }
    throw new Error("Drawing too large");
  }
  /** The recorder behind one canvas. */
  class Recorder {
    constructor(canvas) { this.canvas = canvas; this.reset(); }
    reset() { this.ops = []; this.stack = []; this.s = fresh(); this.path = new Path2D(); }
    push(op) {
      count(this, 8 + (op.path ? op.path.length : 0) + (op.text ? op.text.length : 0));
      const mode = this.s.globalCompositeOperation;
      if (mode === "destination-over") {
        if (this.s.clips) gap("canvas blending " + mode);
        this.ops.unshift(op);
      } else {
        if (mode !== "source-over") gap("canvas blending " + mode);
        this.ops.push(op);
      }
    }
    paint(style) {
      const g = style instanceof CanvasGradient ? style.$record : null;
      if (!g) {
        if (typeof style !== "string") return unsupported("canvas patterns");
        return { color: style };
      }
      const m = this.s.m;
      return { [g.kind]: g.at.map(round), stops: g.stops.slice().sort((a, b) => a[0] - b[0]), m: m.map((v) => Math.round(v * 1e6) / 1e6) };
    }
    shadow() {
      const s = this.s;
      if ((s.shadowBlur || s.shadowOffsetX || s.shadowOffsetY) && !/^(transparent|rgba\(.*,\s*0(\.0*)?\s*\)|#[\da-f]{6}00)$/i.test(String(s.shadowColor).trim())) gap("canvas shadows");
    }
    flat(path) {
      const out = [];
      for (const [k, ...v] of path.d) { out.push({ M: 0, L: 1, C: 2, Z: 3 }[k]); for (const n of v) out.push(round(n)); }
      return out;
    }
    fill(path, rule) {
      if (!path.d.length) return;
      this.shadow();
      this.push({ op: "fill", path: this.flat(path), paint: this.paint(this.s.fillStyle), alpha: this.s.globalAlpha, evenodd: rule === "evenodd" });
    }
    line() {
      const s = this.s, k = scaleOf(s.m);
      return { width: round(s.lineWidth * k), cap: s.lineCap, join: s.lineJoin, miter: s.miterLimit, dash: s.dash.map((v) => round(v * k)), dash_offset: round(s.lineDashOffset * k) };
    }
    stroke(path) {
      if (!path.d.length) return;
      this.shadow();
      this.push({ op: "stroke", path: this.flat(path), paint: this.paint(this.s.strokeStyle), alpha: this.s.globalAlpha, line: this.line() });
    }
    text(value, x, y, maxWidth) {
      if (!finite(x, y)) return;
      const s = this.s, text = String(value).replace(/[\t\n\v\f\r]/g, " ");
      if (!text.trim() || !(s.parsed.size > 0)) return;
      this.shadow();
      if (typeof s.fillStyle !== "string") gap("canvas text with a gradient");
      let m = s.m;
      if (maxWidth !== undefined && measure(text, s.parsed) > maxWidth) {
        if (!(maxWidth > 0)) return;
        const k = maxWidth / measure(text, s.parsed);
        m = multiply(m, [k, 0, 0, 1, x * (1 - k), 0]);
      }
      const align = { start: "left", end: "right" }[s.textAlign] || s.textAlign;
      const op = { op: "text", text, x: round(Number(x)), y: round(Number(y)), m: m.map((v) => Math.round(v * 1e6) / 1e6), font: s.parsed, align, baseline: s.textBaseline, paint: this.paint(s.fillStyle), alpha: s.globalAlpha };
      this.push(op);
    }
    clip(path, rule) {
      this.s.clips += 1;
      this.push({ op: "clip", path: this.flat(path), evenodd: rule === "evenodd" });
    }
    restore() {
      const old = this.stack.pop();
      if (!old) return;
      for (let i = old.clips; i < this.s.clips; i++) this.ops.push({ op: "unclip" });
      this.s = old;
    }
    clear(x, y, w, h) {
      const { width, height } = this.canvas, m = this.s.m, p = new Path2D();
      const a = p.point(m, x, y), b = p.point(m, x + w, y + h);
      const covers = Math.min(a[0], b[0]) <= 0 && Math.min(a[1], b[1]) <= 0 && Math.max(a[0], b[0]) >= width && Math.max(a[1], b[1]) >= height;
      if (covers && !this.s.clips && !this.stack.some((s) => s.clips)) this.ops = [];
      else if (this.ops.length) gap("clears part of a canvas");
    }
    finish() {
      const open = this.s.clips;
      return open ? this.ops.concat(Array.from({ length: open }, () => ({ op: "unclip" }))) : this.ops;
    }
  }

  const HIDDEN = Symbol("recorder");
  class CanvasRenderingContext2D {
    constructor(canvas) { Object.defineProperty(this, "canvas", { value: canvas }); this[HIDDEN] = new Recorder(canvas); }
    save() { const r = this[HIDDEN]; if (r.stack.length > 10000) throw new Error("too many saved states"); r.stack.push(r.s); r.s = Object.assign({}, r.s, { dash: r.s.dash.slice() }); }
    restore() { this[HIDDEN].restore(); }
    reset() { this[HIDDEN].reset(); }
    scale(x, y) { this.transform(x, 0, 0, y, 0, 0); }
    rotate(a) { this.transform(Math.cos(a), Math.sin(a), -Math.sin(a), Math.cos(a), 0, 0); }
    translate(x, y) { this.transform(1, 0, 0, 1, x, y); }
    transform(...m) { const s = this[HIDDEN].s; if (finite(...m)) s.m = multiply(s.m, m.map(Number)); }
    setTransform(a, b, c, d, e, f) {
      const m = a === undefined ? [1, 0, 0, 1, 0, 0] : typeof a === "object" ? [a.a, a.b, a.c, a.d, a.e, a.f] : [a, b, c, d, e, f];
      if (finite(...m)) this[HIDDEN].s.m = m.map(Number);
    }
    resetTransform() { this[HIDDEN].s.m = [1, 0, 0, 1, 0, 0]; }
    getTransform() { const [a, b, c, d, e, f] = this[HIDDEN].s.m; return { a, b, c, d, e, f }; }
    beginPath() { this[HIDDEN].path = new Path2D(); }
    fill(a, b) { const r = this[HIDDEN]; if (a instanceof Path2D) r.fill(placed(r, a), b); else r.fill(r.path, a); }
    stroke(a) { const r = this[HIDDEN]; r.stroke(a instanceof Path2D ? placed(r, a) : r.path); }
    clip(a, b) { const r = this[HIDDEN]; if (a instanceof Path2D) r.clip(placed(r, a), b); else r.clip(r.path, a); }
    fillRect(...a) { const r = this[HIDDEN], p = new Path2D(); p._rect(r.s.m, a); r.fill(p); }
    strokeRect(...a) { const r = this[HIDDEN], p = new Path2D(); p._rect(r.s.m, a); r.stroke(p); }
    clearRect(x, y, w, h) { this[HIDDEN].clear(x, y, w, h); }
    fillText(t, x, y, w) { this[HIDDEN].text(t, x, y, w); }
    strokeText(t) { if (String(t).trim()) gap("outlined canvas text"); }
    measureText(t) {
      const s = this[HIDDEN].s, width = measure(String(t), s.parsed), size = s.parsed.size;
      const left = { center: width / 2, right: width, end: width }[s.textAlign] || 0;
      return { width, actualBoundingBoxLeft: left, actualBoundingBoxRight: width - left, actualBoundingBoxAscent: size * 0.73, actualBoundingBoxDescent: size * 0.21, fontBoundingBoxAscent: size * 0.905, fontBoundingBoxDescent: size * 0.212 };
    }
    setLineDash(d) { d = Array.from(d, Number); if (d.every((v) => Number.isFinite(v) && v >= 0)) this[HIDDEN].s.dash = d.length % 2 ? d.concat(d) : d; }
    getLineDash() { return this[HIDDEN].s.dash.slice(); }
    createLinearGradient(...a) { return gradient("linear", a, 4); }
    createRadialGradient(...a) { return gradient("radial", a, 6); }
    createConicGradient() { return unsupported("conic canvas gradients"); }
    createPattern() { return unsupported("canvas patterns"); }
    drawImage() { return unsupported("pictures on a canvas"); }
    getImageData() { return unsupported("reads canvas pixels"); }
    putImageData() { return unsupported("writes canvas pixels"); }
    createImageData() { return unsupported("writes canvas pixels"); }
    isPointInPath() { return unsupported("canvas hit tests"); }
    isPointInStroke() { return unsupported("canvas hit tests"); }
    drawFocusIfNeeded() {}
    getContextAttributes() { return { alpha: true, desynchronized: false }; }
    isContextLost() { return false; }
  }
  function gradient(kind, at, count) {
    if (at.length < count || !finite(...at)) throw new TypeError("The provided double value is non-finite.");
    return new CanvasGradient(kind, at.slice(0, count).map(Number));
  }
  function placed(r, path) {
    const p = new Path2D(), m = r.s.m;
    for (const [k, ...v] of path.d) { const out = [k]; for (let i = 0; i < v.length; i += 2) out.push(...p.point(m, v[i], v[i + 1])); p.d.push(out); }
    return p;
  }
  for (const name of ["moveTo", "lineTo", "bezierCurveTo", "quadraticCurveTo", "rect", "arcTo", "arc", "ellipse", "roundRect", "closePath"]) {
    CanvasRenderingContext2D.prototype[name] = function (...args) { const r = this[HIDDEN]; r.path["_" + name](r.s.m, args); };
  }
  const NUMBERS = new Set(["globalAlpha", "lineWidth", "miterLimit", "lineDashOffset", "shadowBlur", "shadowOffsetX", "shadowOffsetY"]);
  for (const name of Object.keys(fresh())) {
    if (["m", "clips", "dash", "parsed"].includes(name)) continue;
    Object.defineProperty(CanvasRenderingContext2D.prototype, name, {
      enumerable: true, configurable: true,
      get() { return this[HIDDEN].s[name]; },
      set(v) {
        const s = this[HIDDEN].s;
        if (NUMBERS.has(name)) {
          v = Number(v);
          if (!Number.isFinite(v) || v < 0 && !/Offset/.test(name) || v === 0 && (name === "lineWidth" || name === "miterLimit") || name === "globalAlpha" && v > 1) return;
        } else if (name === "font") {
          const parsed = parseFont(String(v));
          if (!parsed) return;
          s.parsed = parsed;
        } else if (name === "fillStyle" || name === "strokeStyle") {
          // A canvas ignores what is not a colour, so the previous paint stays.
          if (!(v instanceof CanvasGradient) && !metrics.isColor(String(v))) return;
          if (!(v instanceof CanvasGradient)) v = String(v);
        } else if (name in CHECKED && String(v) !== CHECKED[name]) gap("canvas " + name);
        s[name] = v;
      },
    });
  }
  globalThis.CanvasRenderingContext2D = CanvasRenderingContext2D;
  return { context2d: (canvas) => new CanvasRenderingContext2D(canvas), drawing: (context) => context[HIDDEN].finish() };
})
