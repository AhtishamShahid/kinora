// The page around the Smart slides' chart scripts: installs the browser globals Chart.js and
// the scripts use, then runs the scripts the way deck-runtime.js does (useSmartChartInjection:
// slide order, one shared Chart, a document scoped to the slide). Rust drives it through
// `__smart` and drains the job queue between the calls.
(function () {
  "use strict";
  const input = JSON.parse(globalThis.__input);
  const native = { isColor: globalThis.__isColor, width: globalThis.__width };
  delete globalThis.__input;
  delete globalThis.__isColor;
  delete globalThis.__width;
  const account = () => ({ drawn: 0, over: false, recorders: new Set() });
  const slides = input.slides.map(() => ({ gaps: new Set(), dom: null, contexts: new Map(), document: null, account: account() }));
  const nobody = account();
  let current = null;
  const gap = (what) => { if (current && current.gaps.size < 20) current.gaps.add(String(what).slice(0, 200)); };

  const install = globalThis.__install;
  delete globalThis.__install;
  globalThis.window = globalThis.self = globalThis;
  globalThis.Event = class Event { constructor(type) { this.type = String(type); this.target = null; } preventDefault() {} stopPropagation() {} };
  globalThis.CustomEvent = globalThis.Event;
  const recorder = install.canvas(gap, Object.assign(native, input.metrics), { drawing: input.limits.drawing, slide: input.limits.slide_drawing, account: () => (current ? current.account : nobody) });
  let clock = 0, nextId = 1;
  let queue = [];
  const later = (kind, callback, args) => { const id = nextId++; if (typeof callback === "function") queue.push({ id, kind, callback, args: args || [], owner: current }); else gap("a timer with a string"); return id; };
  const dom = install.dom(gap, (canvas) => {
    const context = recorder.context2d(canvas);
    if (current) current.contexts.set(canvas, context);
    return context;
  }, (listener) => later("ready", listener));
  install.intl(dom.unsupported);

  // ---- timers, frames, and the rest of `window` ------------------------------------------------
  const cancel = (id) => { queue = queue.filter((t) => t.id !== id); };
  globalThis.setTimeout = (callback, delay, ...args) => { if (Number(delay) > 0) gap("waits before drawing"); return later("timer", callback, args); };
  globalThis.setInterval = () => { gap("repeats on a timer"); return nextId++; };
  globalThis.requestAnimationFrame = (callback) => later("frame", callback);
  globalThis.requestIdleCallback = (callback) => later("timer", callback, [{ didTimeout: false, timeRemaining: () => 0 }]);
  globalThis.clearTimeout = globalThis.clearInterval = globalThis.cancelAnimationFrame = globalThis.cancelIdleCallback = cancel;
  globalThis.performance = { now: () => clock, mark() {}, measure() {}, timeOrigin: 0 };
  // Animations are over when the page is captured, so frames are far apart.
  const now = Date.now();
  Date.now = () => now + clock;
  const silent = () => {};
  globalThis.console = { log: silent, info: silent, warn: silent, error: silent, debug: silent, table: silent, group: silent, groupEnd: silent, time: silent, timeEnd: silent };
  globalThis.devicePixelRatio = 1;
  globalThis.innerWidth = 1280;
  globalThis.innerHeight = 720;
  globalThis.addEventListener = (type, listener) => { if (type === "load" || type === "DOMContentLoaded") gap("waits for the page to load"); void listener; };
  globalThis.removeEventListener = silent;
  globalThis.dispatchEvent = () => true;
  globalThis.navigator = { userAgent: "", language: "en-US", languages: ["en-US"], platform: "" };
  globalThis.getComputedStyle = () => { gap("reads computed styles"); return new Proxy({}, { get: (_t, name) => (name === "getPropertyValue" ? () => "" : "") }); };
  globalThis.matchMedia = () => { gap("reads media queries"); return { matches: false, addListener() {}, addEventListener() {} }; };
  globalThis.CSS = { supports: () => dom.unsupported("CSS.supports"), escape: (s) => String(s).replace(/^(-?)(\d)/, (_m, dash, d) => dash + "\\" + d.charCodeAt(0).toString(16) + " ").replace(/[^\w\u0080-\uffff\\ -]/g, "\\$&") };
  class Observer { observe() {} unobserve() {} disconnect() {} takeRecords() { return []; } }
  globalThis.MutationObserver = Observer;
  globalThis.ResizeObserver = class extends Observer { observe() { gap("follows its container's size"); } };
  globalThis.IntersectionObserver = class extends Observer { observe() { gap("follows the scroll position"); } };
  for (const name of ["fetch", "XMLHttpRequest", "WebSocket", "EventSource", "Worker", "Image", "Audio", "importScripts", "localStorage", "sessionStorage", "indexedDB", "location", "history", "parent", "top", "opener", "FontFace", "DOMParser", "OffscreenCanvas"]) {
    Object.defineProperty(globalThis, name, { configurable: true, get: () => (name === "OffscreenCanvas" ? undefined : dom.unsupported("window." + name)), set(v) { Object.defineProperty(globalThis, name, { value: v, writable: true, configurable: true }); } });
  }

  // ---- slides --------------------------------------------------------------------------------
  slides.forEach((slide, i) => {
    slide.dom = dom.mount(input.slides[i].nodes);
    slide.document = dom.documentFor(slide.dom.root);
  });
  const compile = globalThis.eval;
  const failure = (error) => gap("script failed: " + (error && error.message !== undefined ? error.message : error));
  const canvases = (slide) => slide.dom.elements.filter((e) => e.localName === "canvas");
  /** Run `work` for slide `i`; whatever it throws is that slide's gap. */
  const within = (i, work) => {
    current = slides[i];
    try { work(current); } catch (error) { failure(error); } finally { current = null; }
  };

  globalThis.__smart = {
    count: slides.length,
    start() { globalThis.Chart.register(globalThis.ChartDataLabels); },
    /** Limits hit outside JavaScript (time, memory, stack) reported by Rust. */
    fail(i, what) { current = slides[i]; gap(what); current = null; queue = queue.filter((t) => t.owner !== slides[i]); },
    run(i, k) {
      within(i, (slide) => {
        const script = compile("(function (document, Chart, ChartDataLabels) {\n" + input.slides[i].scripts[k] + "\n})");
        script.call(undefined, slide.document, globalThis.Chart, globalThis.ChartDataLabels);
      });
    },
    /** `true` while slide `i` stays current for the jobs Rust runs next. */
    enter(i) { current = slides[i]; },
    leave() { current = null; },
    /** Run one round of slide `i`'s `ready` listeners, timers or animation frames; `true` when more are waiting. */
    turn(i, kind) {
      const due = queue.filter((t) => t.kind === kind && t.owner === slides[i]);
      queue = queue.filter((t) => !due.includes(t));
      if (kind === "frame") clock += 10000;
      for (const t of due) within(i, () => t.callback.apply(globalThis, kind === "frame" ? [clock] : t.args));
      return queue.some((t) => t.kind === kind && t.owner === slides[i]);
    },
    settle(i) {
      within(i, (slide) => {
        for (const canvas of canvases(slide)) {
          const chart = globalThis.Chart.getChart(canvas);
          if (chart) chart.update("none");
        }
      });
    },
    result(i) {
      const out = { gaps: [], changes: [], canvases: [] };
      within(i, (slide) => {
        for (const canvas of canvases(slide)) {
          const chart = install.chartOf(canvas);
          const context = slide.contexts.get(canvas);
          const ops = context ? recorder.drawing(context) : [];
          if (!chart) { if (ops.length) gap("draws on a canvas without Chart.js"); continue; }
          if (canvas.width > 8192 || canvas.height > 8192) gap("a canvas larger than 8192 pixels");
          out.canvases.push({ node: dom.indexOf(canvas), width: canvas.width, height: canvas.height, chart, drawing: ops });
        }
        out.changes = dom.changes(slide.dom.elements);
      });
      out.gaps = Array.from(slides[i].gaps);
      if (out.gaps.length) { out.canvases.forEach((c) => { c.drawing = []; }); }
      return JSON.stringify(out);
    },
  };
})();
