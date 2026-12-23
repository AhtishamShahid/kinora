// BoxSnapshot producer (schema: crates/presenton-export/src/snapshot.rs).
//
// Evaluated as an expression in the export page; the value is a function
//   (options) => DeckSnapshot
// options:
//   wrapper:  selector of the deck wrapper (default "#presentation-slides-wrapper";
//             when it is missing, document.body's single child is the only slide)
//   bitmaps:  true to include canvas bitmaps as PNG data URLs (default false)
//   slides:   optional array of slide indices to snapshot (default all)
//
// Pure DOM reading: the page is not modified.
(function () {
  "use strict";
  const STYLE_PROPERTIES = /*STYLE_PROPERTIES*/ [
    ["display", "block"],
    ["position", "static"],
    ["visibility", "visible"],
    ["opacity", "1"],
    ["overflow-x", "visible"],
    ["overflow-y", "visible"],
    ["z-index", "auto"],
    ["transform", "none"],
    ["rotate", "none"],
    ["scale", "none"],
    ["translate", "none"],
    ["box-sizing", "content-box"],
    ["background-color", "rgba(0, 0, 0, 0)"],
    ["background-image", "none"],
    ["background-size", "auto"],
    ["background-position", "0% 0%"],
    ["background-repeat", "repeat"],
    ["background-clip", "border-box"],
    ["border-top-width", "0px"],
    ["border-right-width", "0px"],
    ["border-bottom-width", "0px"],
    ["border-left-width", "0px"],
    ["border-top-style", "none"],
    ["border-right-style", "none"],
    ["border-bottom-style", "none"],
    ["border-left-style", "none"],
    ["border-top-color", "rgb(0, 0, 0)"],
    ["border-right-color", "rgb(0, 0, 0)"],
    ["border-bottom-color", "rgb(0, 0, 0)"],
    ["border-left-color", "rgb(0, 0, 0)"],
    ["border-top-left-radius", "0px"],
    ["border-top-right-radius", "0px"],
    ["border-bottom-right-radius", "0px"],
    ["border-bottom-left-radius", "0px"],
    ["box-shadow", "none"],
    ["outline-style", "none"],
    ["outline-width", "3px"],
    ["outline-color", "rgb(0, 0, 0)"],
    ["margin-top", "0px"],
    ["margin-right", "0px"],
    ["margin-bottom", "0px"],
    ["margin-left", "0px"],
    ["padding-top", "0px"],
    ["padding-right", "0px"],
    ["padding-bottom", "0px"],
    ["padding-left", "0px"],
    ["filter", "none"],
    ["mask-image", "none"],
    ["clip-path", "none"],
    ["mix-blend-mode", "normal"],
    ["object-fit", "fill"],
    ["object-position", "50% 50%"],
    ["color", "rgb(0, 0, 0)"],
    ["font-family", ""],
    ["font-size", "16px"],
    ["font-weight", "400"],
    ["font-style", "normal"],
    ["line-height", "normal"],
    ["letter-spacing", "normal"],
    ["word-spacing", "0px"],
    ["text-align", "start"],
    ["text-indent", "0px"],
    ["text-transform", "none"],
    ["text-decoration-line", "none"],
    ["text-decoration-color", "rgb(0, 0, 0)"],
    ["text-decoration-style", "solid"],
    ["text-shadow", "none"],
    ["-webkit-text-fill-color", "rgb(0, 0, 0)"],
    ["-webkit-background-clip", "border-box"],
    ["-webkit-text-stroke-width", "0px"],
    ["white-space", "normal"],
    ["vertical-align", "baseline"],
    ["direction", "ltr"],
    ["writing-mode", "horizontal-tb"],
    ["list-style-type", "disc"],
    ["list-style-position", "outside"],
    ["flex-direction", "row"],
    ["justify-content", "normal"],
    ["align-items", "normal"],
    ["justify-items", "normal"],
    ["float", "none"]
  ] /*END*/;

  const SKIP_TAGS = new Set(["script", "style", "link", "meta", "template", "noscript", "title", "head"]);
  const SLIDE_SKIP = SKIP_TAGS;

  function styleOf(cs) {
    const out = {};
    for (const [name, def] of STYLE_PROPERTIES) {
      const v = cs.getPropertyValue(name);
      if (v !== def) out[name] = v;
    }
    return out;
  }

  function parseLinear(transform) {
    // Linear part [a, b, c, d] of a computed `transform`.
    if (!transform || transform === "none") return null;
    const m = /^matrix(3d)?\(([^)]*)\)$/.exec(transform.trim());
    if (!m) return null;
    const v = m[2].split(",").map(Number);
    if (m[1]) return [v[0], v[1], v[4], v[5]];
    return [v[0], v[1], v[2], v[3]];
  }

  function angleRad(s) {
    const m = /^(-?[\d.e+-]+)(deg|rad|turn|grad)$/.exec(s.trim());
    if (!m) return 0;
    const n = Number(m[1]);
    switch (m[2]) {
      case "rad": return n;
      case "turn": return n * 2 * Math.PI;
      case "grad": return n * Math.PI / 200;
      default: return n * Math.PI / 180;
    }
  }

  function mul(p, q) {
    // 2x2 product p * q, both [a, b, c, d] = [[a c], [b d]].
    return [p[0] * q[0] + p[2] * q[1], p[1] * q[0] + p[3] * q[1],
      p[0] * q[2] + p[2] * q[3], p[1] * q[2] + p[3] * q[3]];
  }

  function ownLinear(cs) {
    // Individual transform properties apply before `transform`:
    // translate, rotate, scale, then transform (translations have no linear part).
    let m = null;
    const rot = cs.getPropertyValue("rotate");
    if (rot && rot !== "none") {
      const parts = rot.trim().split(/\s+/);
      // `<angle>` or `z <angle>` or `0 0 1 <angle>`: only rotation about z is 2D.
      const a = angleRad(parts[parts.length - 1]);
      const about = parts.length === 1 || parts[0] === "z" || (parts.length === 4 && Number(parts[0]) === 0 && Number(parts[1]) === 0);
      if (about && a) m = [Math.cos(a), Math.sin(a), -Math.sin(a), Math.cos(a)];
    }
    const sc = cs.getPropertyValue("scale");
    if (sc && sc !== "none") {
      const parts = sc.trim().split(/\s+/).map((x) => (x.endsWith("%") ? parseFloat(x) / 100 : Number(x)));
      const s = [parts[0], 0, 0, parts.length > 1 ? parts[1] : parts[0]];
      m = m ? mul(m, s) : s;
    }
    const t = parseLinear(cs.getPropertyValue("transform"));
    if (t) m = m ? mul(m, t) : t;
    return m;
  }

  function isIdentity(m) {
    return !m || (Math.abs(m[0] - 1) < 1e-9 && Math.abs(m[1]) < 1e-9 && Math.abs(m[2]) < 1e-9 && Math.abs(m[3] - 1) < 1e-9);
  }

  function rectOf(r, ox, oy) {
    return { x: r.left - ox, y: r.top - oy, w: r.width, h: r.height };
  }

  function px(v) {
    const n = parseFloat(v);
    return Number.isFinite(n) ? n : 0;
  }

  function untransformedSize(el, cs, aabb) {
    // Border-box size before transforms.
    const w = cs.getPropertyValue("width");
    const h = cs.getPropertyValue("height");
    if (!w.endsWith("px") || !h.endsWith("px")) {
      if (el instanceof HTMLElement) return { w: el.offsetWidth, h: el.offsetHeight };
      return { w: aabb.width, h: aabb.height };
    }
    let bw = px(w);
    let bh = px(h);
    if (cs.getPropertyValue("box-sizing") !== "border-box") {
      bw += px(cs.paddingLeft) + px(cs.paddingRight) + px(cs.borderLeftWidth) + px(cs.borderRightWidth);
      bh += px(cs.paddingTop) + px(cs.paddingBottom) + px(cs.borderTopWidth) + px(cs.borderBottomWidth);
    }
    return { w: bw, h: bh };
  }

  // Inline SVG: the markup with the used paint properties written onto every
  // element as attributes (CSS rules and `currentColor` resolved), so that
  // the markup alone renders like the page.
  const SVG_PAINT = ["fill", "fill-opacity", "fill-rule", "stroke", "stroke-width", "stroke-linecap",
    "stroke-linejoin", "stroke-opacity", "stroke-dasharray", "opacity", "visibility", "display"];
  function svgMarkup(svg) {
    const clone = svg.cloneNode(true);
    const src = [svg, ...svg.querySelectorAll("*")];
    const dst = [clone, ...clone.querySelectorAll("*")];
    for (let i = 0; i < src.length && i < dst.length; i++) {
      const cs = getComputedStyle(src[i]);
      for (const p of SVG_PAINT) {
        let v = cs.getPropertyValue(p);
        if (!v) continue;
        if (p === "stroke-width" || p === "stroke-dasharray") v = v.replace(/px/g, "");
        dst[i].setAttribute(p, v);
      }
    }
    return clone.outerHTML;
  }

  function rectsOfRange(range) {
    const out = [];
    for (const r of range.getClientRects()) out.push(r);
    return out;
  }

  function textLines(node, ox, oy) {
    const data = node.data;
    if (!data) return [];
    const range = document.createRange();
    range.selectNodeContents(node);
    let frags = rectsOfRange(range);
    const nonEmpty = frags.filter((r) => r.width > 0 || r.height > 0);
    if (!nonEmpty.length) return [];
    // Fragments of zero width (e.g. a collapsed space at a soft wrap) do not
    // start a line of their own.
    const lines = nonEmpty.filter((r) => r.width > 0);
    if (!lines.length) return [];
    if (lines.length === 1) return [{ text: data, rect: rectOf(lines[0], ox, oy) }];
    // Several line fragments: assign every character to the fragment that
    // contains its centre (characters without a box join the current line).
    const texts = lines.map(() => "");
    let cur = 0;
    let i = 0;
    while (i < data.length) {
      const code = data.codePointAt(i);
      const len = code > 0xffff ? 2 : 1;
      range.setStart(node, i);
      range.setEnd(node, i + len);
      const rs = rectsOfRange(range).filter((r) => r.width > 0 || r.height > 0);
      if (rs.length) {
        const r = rs[rs.length - 1];
        const cx = r.left + r.width / 2;
        const cy = r.top + r.height / 2;
        for (let k = cur; k < lines.length; k++) {
          const l = lines[k];
          if (cy >= l.top - 0.01 && cy <= l.bottom + 0.01 && cx >= l.left - 0.51 && cx <= l.right + 0.51) {
            cur = k;
            break;
          }
        }
      }
      texts[cur] += data.slice(i, i + len);
      i += len;
    }
    return lines.map((r, k) => ({ text: texts[k], rect: rectOf(r, ox, oy) }));
  }

  // ---- font availability ---------------------------------------------------
  // The first family of a `font-family` list that Chromium can render (a loaded
  // web font or a system font, including fontconfig's metric-compatible aliases),
  // or the generic keyword when the list reaches one first; null when nothing in
  // the list is available. A family counts as available when text measured with
  // it renders the same in front of three different fallbacks.
  const GENERIC = new Set(["serif", "sans-serif", "monospace", "cursive", "fantasy", "system-ui", "math", "emoji",
    "fangsong", "ui-serif", "ui-sans-serif", "ui-monospace", "ui-rounded"]);
  const PROBE_TEXT = "abcdefghijklmnopqrstuvwxyz ABCDEFGHIJKLMNOPQRSTUVWXYZ 0123456789 WMmil.,";
  const familyCache = new Map();
  let measureCtx = null;
  function splitFamilies(list) {
    const out = [];
    let cur = "";
    let quote = null;
    for (const ch of list) {
      if (quote) { if (ch === quote) quote = null; else cur += ch; continue; }
      if (ch === '"' || ch === "'") { quote = ch; continue; }
      if (ch === ",") { out.push(cur.trim()); cur = ""; continue; }
      cur += ch;
    }
    if (cur.trim()) out.push(cur.trim());
    return out.filter(Boolean);
  }
  function available(family, weight, style) {
    const key = family + "|" + weight + "|" + style;
    if (familyCache.has(key)) return familyCache.get(key);
    if (!measureCtx) measureCtx = document.createElement("canvas").getContext("2d");
    const q = JSON.stringify(family);
    const widths = ["monospace", "serif", "sans-serif"].map((fb) => {
      measureCtx.font = `${style} ${weight} 72px ${q}, ${fb}`;
      return measureCtx.measureText(PROBE_TEXT).width;
    });
    const ok = widths[0] === widths[1] && widths[1] === widths[2];
    familyCache.set(key, ok);
    return ok;
  }
  function usedFamily(cs) {
    const weight = cs.getPropertyValue("font-weight");
    const style = cs.getPropertyValue("font-style") === "normal" ? "normal" : "italic";
    for (const fam of splitFamilies(cs.getPropertyValue("font-family"))) {
      if (GENERIC.has(fam.toLowerCase())) return fam.toLowerCase();
      if (available(fam, weight, style)) return fam;
    }
    return null;
  }

  // ---- Chart.js capture -----------------------------------------------------
  function plain(value, depth, seen) {
    if (value === null || value === undefined) return null;
    const t = typeof value;
    if (t === "number") return Number.isFinite(value) ? value : null;
    if (t === "string" || t === "boolean") return value;
    if (t === "function") return "function";
    if (t !== "object") return null;
    if (depth > 8 || seen.has(value)) return null;
    if (typeof Node !== "undefined" && value instanceof Node) return null;
    if (typeof CanvasGradient !== "undefined" && value instanceof CanvasGradient) return "gradient";
    if (typeof CanvasPattern !== "undefined" && value instanceof CanvasPattern) return "pattern";
    if (value instanceof Date) return value.toISOString();
    seen.add(value);
    let out;
    if (Array.isArray(value) || ArrayBuffer.isView(value)) {
      out = Array.from(value, (v) => plain(v, depth + 1, seen));
    } else {
      out = {};
      for (const k of Object.keys(value)) {
        if (k.startsWith("_") || k.startsWith("$")) continue;
        let v;
        try { v = value[k]; } catch (e) { continue; }
        const p = plain(v, depth + 1, seen);
        if (p !== null) out[k] = p;
      }
    }
    seen.delete(value);
    return out;
  }

  function chartOf(canvas) {
    const C = window.Chart;
    if (!C || typeof C.getChart !== "function") return null;
    let chart;
    try { chart = C.getChart(canvas); } catch (e) { return null; }
    if (!chart) return null;
    const cfg = chart.config || {};
    const raw = cfg._config || cfg;
    const resolved = [];
    const n = (chart.data && chart.data.datasets ? chart.data.datasets.length : 0);
    for (let i = 0; i < n; i++) {
      let meta;
      try { meta = chart.getDatasetMeta(i); } catch (e) { meta = null; }
      const els = (meta && meta.data) || [];
      const pick = (k) => els.map((e) => plain(e && e.options ? e.options[k] : null, 0, new Set()));
      resolved.push({
        type: meta ? meta.type : null,
        visible: chart.isDatasetVisible ? chart.isDatasetVisible(i) : true,
        backgroundColor: pick("backgroundColor"),
        borderColor: pick("borderColor"),
        borderWidth: pick("borderWidth"),
        dataset: meta && meta.dataset && meta.dataset.options ? {
          backgroundColor: plain(meta.dataset.options.backgroundColor, 0, new Set()),
          borderColor: plain(meta.dataset.options.borderColor, 0, new Set()),
          borderWidth: plain(meta.dataset.options.borderWidth, 0, new Set()),
          fill: plain(meta.dataset.options.fill, 0, new Set()),
          tension: plain(meta.dataset.options.tension, 0, new Set()),
        } : null,
      });
    }
    const scales = {};
    for (const [id, s] of Object.entries(chart.scales || {})) {
      scales[id] = { type: s.type, axis: s.axis, position: s.position, min: plain(s.min, 0, new Set()),
        max: plain(s.max, 0, new Set()), display: plain(s.options && s.options.display, 0, new Set()),
        stacked: plain(s.options && s.options.stacked, 0, new Set()) };
    }
    return {
      type: String(raw.type || cfg.type || ""),
      labels: plain((chart.data && chart.data.labels) || [], 0, new Set()) || [],
      datasets: plain((chart.data && chart.data.datasets) || [], 0, new Set()) || [],
      options: plain(raw.options || {}, 0, new Set()) || {},
      resolved,
      scales,
    };
  }

  // ---- walk -----------------------------------------------------------------
  function snapshotSlide(root, opts) {
    const rootRect = root.getBoundingClientRect();
    const ox = rootRect.left;
    const oy = rootRect.top;
    const nodes = [];
    const ATTR = /^(id|class|alt|data-.*)$/;

    function visit(el, parent, parentMatrix) {
      const tag = el.localName;
      if (SKIP_TAGS.has(tag)) return -1;
      const cs = getComputedStyle(el);
      if (cs.display === "none") return -1;
      const own = ownLinear(cs);
      const matrix = own ? (parentMatrix ? mul(parentMatrix, own) : own) : parentMatrix;
      const r = el.getBoundingClientRect();
      const node = { tag, rect: rectOf(r, ox, oy) };
      if (parent >= 0) node.parent = parent;
      const attrs = {};
      for (const a of el.attributes) if (ATTR.test(a.name) && a.value !== "") attrs[a.name] = a.value;
      if (Object.keys(attrs).length) node.attrs = attrs;
      node.size = isIdentity(matrix) ? { w: r.width, h: r.height } : untransformedSize(el, cs, r);
      if (!isIdentity(matrix)) node.matrix = matrix;
      const style = styleOf(cs);
      if (Object.keys(style).length) node.style = style;
      const index = nodes.length;
      nodes.push(node);

      const pseudo = [];
      for (const which of ["before", "after"]) {
        const ps = getComputedStyle(el, "::" + which);
        const content = ps.getPropertyValue("content");
        if (content && content !== "none" && content !== "normal" && ps.display !== "none") {
          const st = styleOf(ps);
          const p = { which, content };
          if (Object.keys(st).length) p.style = st;
          pseudo.push(p);
        }
      }
      if (pseudo.length) node.pseudo = pseudo;

      if (tag === "img") {
        node.content = { kind: "image", src: el.currentSrc || el.src || "", natural_width: el.naturalWidth || 0,
          natural_height: el.naturalHeight || 0 };
        return index;
      }
      if (tag === "svg") {
        node.content = { kind: "svg", markup: svgMarkup(el) };
        return index;
      }
      if (tag === "canvas") {
        const c = { kind: "canvas" };
        const chart = chartOf(el);
        if (chart) c.chart = chart;
        if (opts.bitmaps) { try { c.data_url = el.toDataURL("image/png"); } catch (e) { /* tainted */ } }
        node.content = c;
        return index;
      }
      if (tag === "video" || tag === "iframe" || tag === "object" || tag === "embed") {
        node.content = { kind: "embed", src: el.getAttribute("poster") || el.getAttribute("src") || el.getAttribute("data") || "" };
        return index;
      }

      const children = [];
      let hasText = false;
      for (const child of el.childNodes) {
        if (child.nodeType === 3) {
          const lines = textLines(child, ox, oy);
          if (lines.length) { children.push({ text: child.data, lines }); hasText = true; }
        } else if (child.nodeType === 1) {
          const i = visit(child, index, matrix);
          if (i >= 0) children.push(i);
        }
      }
      if (children.length) node.children = children;
      if (hasText || pseudo.length || children.length) {
        const f = usedFamily(cs);
        if (f !== null) node.font = f;
      }
      return index;
    }

    visit(root, -1, null);
    const out = { width: rootRect.width, height: rootRect.height, nodes };
    let note = root.getAttribute("data-speaker-note");
    if (note === null) {
      const annotated = root.querySelector("[data-speaker-note]");
      if (annotated) note = annotated.getAttribute("data-speaker-note");
    }
    if (note !== null) out.note = note;
    return out;
  }

  return function snapshot(options) {
    const opts = options || {};
    const wrapper = document.querySelector(opts.wrapper || "#presentation-slides-wrapper");
    let roots;
    if (wrapper) {
      roots = Array.from(wrapper.children).filter((c) => !SLIDE_SKIP.has(c.localName));
    } else {
      roots = Array.from(document.body.children).filter((c) => !SLIDE_SKIP.has(c.localName));
    }
    const slides = [];
    roots.forEach((root, i) => {
      if (Array.isArray(opts.slides) && !opts.slides.includes(i)) return;
      slides.push(snapshotSlide(root, opts));
    });
    return { version: 1, slides };
  };
})()
