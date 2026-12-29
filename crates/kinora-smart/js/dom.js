// A small document around the parsed Smart slides, for their chart scripts and for Chart.js.
// Attribute and inline-style writes are recorded and handed back to the static page. Whatever
// this document cannot answer truthfully (layout, computed styles, new content, pictures)
// is recorded as a coverage gap of the running slide.
(function (gap, context2d, whenReady) {
  "use strict";
  const TEXT = Symbol("text"), ATTRS = Symbol("attrs"), KIDS = Symbol("kids"), PARENT = Symbol("parent");
  const INDEX = Symbol("index"), CHANGED = Symbol("changed"), SELF = Symbol("self"), CACHE = Symbol("cache");
  const unsupported = (what) => { gap(what); throw new Error("Not supported outside a browser: " + what); };

  // ---- styles --------------------------------------------------------------------------------
  const kebab = (name) => (name === "cssFloat" ? "float" : name.replace(/[A-Z]/g, (c) => "-" + c.toLowerCase()).replace(/^(webkit|moz|ms)-/, "-$1-"));
  function declarations(text) {
    const out = new Map();
    let depth = 0, quote = "", start = 0;
    const add = (part) => {
      const colon = part.indexOf(":");
      if (colon > 0) out.set(part.slice(0, colon).trim().toLowerCase(), part.slice(colon + 1).trim());
    };
    for (let i = 0; i < text.length; i++) {
      const c = text[i];
      if (quote) { if (c === quote) quote = ""; }
      else if (c === '"' || c === "'") quote = c;
      else if (c === "(") depth++;
      else if (c === ")") depth--;
      else if (c === ";" && depth <= 0) { add(text.slice(start, i)); start = i + 1; }
    }
    add(text.slice(start));
    return out;
  }
  function styleOf(element) {
    const read = () => declarations(element[ATTRS].get("style") || "");
    const write = (map) => setAttr(element, "style", Array.from(map, ([k, v]) => k + ": " + v + ";").join(" "));
    const put = (name, value) => {
      const map = read();
      if (value === null || value === undefined || value === "") map.delete(name);
      else map.set(name, String(value));
      write(map);
    };
    const methods = {
      getPropertyValue: (name) => read().get(String(name)) || "",
      setProperty: (name, value, priority) => put(String(name), priority ? value + " !important" : value),
      removeProperty: (name) => { const old = read().get(String(name)) || ""; put(String(name), ""); return old; },
    };
    return new Proxy(methods, {
      get: (_t, name) => {
        if (typeof name !== "string" || name in methods) return methods[name];
        if (name === "cssText") return element[ATTRS].get("style") || "";
        return read().get(kebab(name)) || "";
      },
      set: (_t, name, value) => {
        if (name === "cssText") write(declarations(String(value)));
        else put(kebab(String(name)), value);
        return true;
      },
    });
  }

  // ---- nodes ---------------------------------------------------------------------------------
  function setAttr(element, name, value) {
    if (element[ATTRS].get(name) === value) return;
    if (name === "class" || name === "id") gap("changes an element's " + name);
    element[ATTRS].set(name, value);
    element[CHANGED].add(name);
  }
  const text = (node) => (node[TEXT] !== undefined ? node[TEXT] : node[KIDS].map(text).join(""));
  const elementKids = (node) => node[KIDS].filter((k) => k[TEXT] === undefined);
  function* walk(node) {
    for (const kid of node[KIDS]) if (kid[TEXT] === undefined) { yield kid; yield* walk(kid); }
  }

  class Node {
    constructor() { this[KIDS] = []; this[PARENT] = null; this[INDEX] = -1; }
    get nodeType() { return this[TEXT] !== undefined ? 3 : 1; }
    get parentNode() { return this[PARENT]; }
    get parentElement() { return this[PARENT]; }
    get childNodes() { return this[KIDS].slice(); }
    get firstChild() { return this[KIDS][0] || null; }
    get textContent() { return text(this); }
    set textContent(_v) { gap("changes the slide's content"); }
    get isConnected() { let n = this; while (n[PARENT]) n = n[PARENT]; return n[SELF] === documentElement[SELF]; }
    get ownerDocument() { return document; }
    getRootNode() { return document; }
    contains(other) { for (let n = other; n; n = n[PARENT]) if (n[SELF] === this[SELF]) return true; return false; }
    appendChild(_n) { return unsupported("changes the slide's content"); }
    insertBefore(_n) { return unsupported("changes the slide's content"); }
    removeChild(_n) { return unsupported("changes the slide's content"); }
    addEventListener() {}
    removeEventListener() {}
    dispatchEvent() { return true; }
  }
  Node.ELEMENT_NODE = 1;
  Node.TEXT_NODE = 3;

  const LAYOUT = ["clientWidth", "clientHeight", "offsetWidth", "offsetHeight", "scrollWidth", "scrollHeight", "offsetTop", "offsetLeft", "clientTop", "clientLeft", "scrollTop", "scrollLeft"];
  class Element extends Node {
    constructor(tag, attrs) { super(); this.localName = tag; this[ATTRS] = new Map(attrs); this[CHANGED] = new Set(); this[CACHE] = {}; }
    get tagName() { return this.localName.toUpperCase(); }
    get nodeName() { return this.tagName; }
    get id() { return this[ATTRS].get("id") || ""; }
    set id(v) { setAttr(this, "id", String(v)); }
    get className() { return this[ATTRS].get("class") || ""; }
    set className(v) { setAttr(this, "class", String(v)); }
    get classList() {
      const list = () => this.className.split(/\s+/).filter(Boolean);
      const put = (l) => { this.className = l.join(" "); };
      return {
        contains: (c) => list().includes(c), get length() { return list().length; }, item: (i) => list()[i] || null,
        add: (...c) => put([...new Set([...list(), ...c])]), remove: (...c) => put(list().filter((x) => !c.includes(x))),
        toggle: (c) => { const on = !list().includes(c); put(on ? [...list(), c] : list().filter((x) => x !== c)); return on; },
        forEach: (f) => list().forEach(f), [Symbol.iterator]: () => list()[Symbol.iterator](),
      };
    }
    get style() { return this[CACHE].style || (this[CACHE].style = styleOf(this)); }
    set style(v) { this.style.cssText = v; }
    get dataset() {
      const element = this;
      const key = (name) => "data-" + name.replace(/[A-Z]/g, (c) => "-" + c.toLowerCase());
      return new Proxy({}, {
        get: (_t, name) => (typeof name === "string" ? element[ATTRS].get(key(name)) : undefined),
        has: (_t, name) => typeof name === "string" && element[ATTRS].has(key(name)),
        set: (_t, name, value) => { setAttr(element, key(String(name)), String(value)); return true; },
      });
    }
    get children() { return elementKids(this); }
    get firstElementChild() { return elementKids(this)[0] || null; }
    get lastElementChild() { const k = elementKids(this); return k[k.length - 1] || null; }
    get childElementCount() { return elementKids(this).length; }
    get nextElementSibling() { return sibling(this, 1); }
    get previousElementSibling() { return sibling(this, -1); }
    get attributes() { return Array.from(this[ATTRS], ([name, value]) => ({ name, value })); }
    get innerText() { return text(this); }
    set innerText(_v) { gap("changes the slide's content"); }
    get innerHTML() { return unsupported("reads the slide's markup"); }
    set innerHTML(_v) { gap("changes the slide's content"); }
    get hidden() { return this[ATTRS].has("hidden"); }
    getAttribute(name) { const v = this[ATTRS].get(String(name).toLowerCase()); return v === undefined ? null : v; }
    hasAttribute(name) { return this[ATTRS].has(String(name).toLowerCase()); }
    getAttributeNames() { return Array.from(this[ATTRS].keys()); }
    setAttribute(name, value) { setAttr(this, String(name).toLowerCase(), String(value)); }
    removeAttribute(name) { gap("removes an attribute"); this[ATTRS].delete(String(name).toLowerCase()); }
    querySelector(s) { return select(this, s, true)[0] || null; }
    querySelectorAll(s) { return select(this, s, false); }
    getElementsByTagName(tag) { return Array.from(walk(this)).filter((e) => tag === "*" || e.localName === String(tag).toLowerCase()); }
    getElementsByClassName(names) { const want = String(names).split(/\s+/).filter(Boolean); return Array.from(walk(this)).filter((e) => want.length && want.every((c) => hasClass(e, c))); }
    matches(s) { return parse(s).some((sel) => matches(this, sel, null)); }
    closest(s) { const sels = parse(s); for (let n = this; n; n = n[PARENT]) if (sels.some((sel) => matches(n, sel, null))) return n; return null; }
    getBoundingClientRect() { gap("reads the page layout"); return { x: 0, y: 0, left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0 }; }
    getClientRects() { gap("reads the page layout"); return []; }
    insertAdjacentHTML() { gap("changes the slide's content"); }
    append() { gap("changes the slide's content"); }
    prepend() { gap("changes the slide's content"); }
    replaceChildren() { gap("changes the slide's content"); }
    remove() { gap("changes the slide's content"); }
  }
  for (const name of LAYOUT) Object.defineProperty(Element.prototype, name, { configurable: true, get() { gap("reads the page layout"); return 0; } });
  class HTMLElement extends Element {}
  class HTMLCanvasElement extends HTMLElement {
    get width() { return size(this, "width", 300); }
    set width(v) { setAttr(this, "width", String(Math.max(0, Math.trunc(Number(v)) || 0))); }
    get height() { return size(this, "height", 150); }
    set height(v) { setAttr(this, "height", String(Math.max(0, Math.trunc(Number(v)) || 0))); }
    getContext(kind) {
      if (kind !== "2d") return unsupported("canvas context " + kind);
      return this[CACHE].context || (this[CACHE].context = context2d(this[SELF]));
    }
    toDataURL() { return unsupported("reads canvas pixels"); }
    toBlob() { return unsupported("reads canvas pixels"); }
  }
  function size(element, name, fallback) {
    const v = /^\s*(\d+)/.exec(element[ATTRS].get(name) || "");
    return v ? Math.min(Number(v[1]), 0x7fffffff) : fallback;
  }
  function sibling(node, step) {
    if (!node[PARENT]) return null;
    const kids = elementKids(node[PARENT]);
    return kids[kids.findIndex((k) => k[SELF] === node[SELF]) + step] || null;
  }

  // Scripts see elements through this proxy, so that a property this document does not have is
  // noticed instead of silently reading `undefined`. Expandos scripts set read back normally.
  const handler = {
    get(target, name, receiver) {
      if (name in target || typeof name === "symbol") return Reflect.get(target, name, receiver);
      if (!/^(\$|_|then$|toJSON$|length$|canvas$|chart$|nodeType$|jquery$)/.test(name)) gap("reads element." + name);
      return undefined;
    },
  };
  function create(tag, attrs) {
    const element = new Proxy(new (tag === "canvas" ? HTMLCanvasElement : HTMLElement)(tag, attrs), handler);
    element[SELF] = element;
    return element;
  }

  // ---- selectors -----------------------------------------------------------------------------
  const hasClass = (e, c) => (" " + (e[ATTRS].get("class") || "").replace(/\s+/g, " ") + " ").includes(" " + c + " ");
  const unescape = (s) => s.replace(/\\(?:([0-9a-fA-F]{1,6})\s?|([\s\S]))/g, (_m, hex, c) => (hex ? String.fromCodePoint(parseInt(hex, 16)) : c));
  const NAME = "(?:\\\\[0-9a-fA-F]{1,6}\\s?|\\\\[\\s\\S]|[\\w-]|[^\\x00-\\x7f])+";
  const PART = new RegExp("^(?:(\\*)|(" + NAME + ")|#(" + NAME + ")|\\.(" + NAME + ")|\\[\\s*([\\w-]+)\\s*(?:([~|^$*]?=)\\s*(?:\"([^\"]*)\"|'([^']*)'|([^\\]\\s]+))\\s*)?\\]|:(first-child|last-child|scope)|:nth-child\\((\\d+)\\)|:not\\(([^()]*)\\))");
  function parse(source) {
    const lists = [];
    let rest = String(source).trim();
    let compound = null, steps = [], combinator = null;
    const invalid = () => { throw new SyntaxError("'" + source + "' is not a valid selector."); };
    const end = () => { if (compound) steps.push({ compound, combinator }); compound = null; };
    while (rest) {
      const m = PART.exec(rest);
      if (m) {
        if (!compound) compound = [];
        const [, any, tag, id, cls, attr, op, v1, v2, v3, pseudo, nth, not] = m;
        if (tag) { if (compound.length) invalid(); compound.push((e) => e.localName === tag.toLowerCase()); }
        else if (id) { const want = unescape(id); compound.push((e) => e[ATTRS].get("id") === want); }
        else if (cls) { const want = unescape(cls); compound.push((e) => hasClass(e, want)); }
        else if (attr) {
          const want = v1 !== undefined ? v1 : v2 !== undefined ? v2 : v3;
          compound.push((e) => {
            const v = e[ATTRS].get(attr.toLowerCase());
            if (v === undefined) return false;
            if (!op) return true;
            if (op === "=") return v === want;
            if (op === "~=") return v.split(/\s+/).includes(want);
            if (op === "|=") return v === want || v.startsWith(want + "-");
            if (!want) return false;
            return op === "^=" ? v.startsWith(want) : op === "$=" ? v.endsWith(want) : v.includes(want);
          });
        } else if (pseudo === "first-child") compound.push((e) => !sibling(e, -1));
        else if (pseudo === "last-child") compound.push((e) => !sibling(e, 1));
        else if (pseudo === "scope") compound.push((e, scope) => scope && e[SELF] === scope[SELF]);
        else if (nth) compound.push((e) => e[PARENT] && elementKids(e[PARENT]).findIndex((k) => k[SELF] === e[SELF]) + 1 === Number(nth));
        else if (not !== undefined) { const inner = parse(not); compound.push((e, scope) => !inner.some((sel) => matches(e, sel, scope))); }
        else if (!any) invalid();
        rest = rest.slice(m[0].length);
        continue;
      }
      const c = /^\s*([>+~,])\s*|^\s+/.exec(rest);
      if (!c) { if (rest[0] === ":") return unsupported("selector " + source); invalid(); }
      if (!compound && c[1] !== ">") invalid();
      end();
      if (c[1] === ",") { lists.push(steps); steps = []; combinator = null; }
      else combinator = c[1] || " ";
      rest = rest.slice(c[0].length);
      if (!rest) invalid();
    }
    end();
    if (!steps.length) invalid();
    lists.push(steps);
    return lists;
  }
  function matches(element, steps, scope, at = steps.length - 1) {
    const { compound, combinator } = steps[at];
    if (!compound.every((test) => test(element, scope))) return false;
    if (at === 0) return combinator === null || (scope !== null && element[PARENT] && element[PARENT][SELF] === scope[SELF]);
    if (combinator === ">") return Boolean(element[PARENT]) && matches(element[PARENT], steps, scope, at - 1);
    if (combinator === " ") { for (let n = element[PARENT]; n; n = n[PARENT]) if (matches(n, steps, scope, at - 1)) return true; return false; }
    for (let n = sibling(element, -1); n; n = combinator === "~" ? sibling(n, -1) : null) if (matches(n, steps, scope, at - 1)) return true;
    return false;
  }
  function select(root, selector, one) {
    const lists = parse(selector);
    const out = [];
    for (const e of walk(root)) if (lists.some((steps) => matches(e, steps, root))) { out.push(e); if (one) break; }
    return out;
  }

  // ---- documents -----------------------------------------------------------------------------
  const documentElement = create("html", []);
  const append = (parent, child) => { child[PARENT] = parent; parent[KIDS].push(child); };
  const head = create("head", []);
  const body = create("body", []);
  append(documentElement, head);
  append(documentElement, body);

  /** The document as `root`'s scripts see it (`scopedDocument` of useSmartChartInjection). */
  function documentFor(root) {
    const target = {
      nodeType: 9, readyState: "complete", hidden: false, visibilityState: "visible", currentScript: null,
      documentElement, head, body: root === documentElement ? body : root, defaultView: globalThis,
      fonts: { status: "loaded", load: () => Promise.resolve([]), check: () => true, addEventListener() {} },
      querySelector: (s) => root.querySelector(s),
      querySelectorAll: (s) => root.querySelectorAll(s),
      getElementById: (id) => { for (const e of walk(root)) if (e[ATTRS].get("id") === String(id) && id !== "") return e; return null; },
      getElementsByClassName: (c) => root.getElementsByClassName(c),
      getElementsByTagName: (t) => root.getElementsByTagName(t),
      createElement: (tag) => create(String(tag).toLowerCase(), []),
      addEventListener: (type, listener) => {
        if (type !== "DOMContentLoaded" || typeof listener !== "function") return;
        whenReady(() => listener.call(document, new globalThis.Event("DOMContentLoaded")));
      },
      removeEventListener() {},
    };
    target.fonts.ready = Promise.resolve(target.fonts);
    return new Proxy(target, {
      get(t, name, receiver) {
        if (name in t || typeof name === "symbol") return Reflect.get(t, name, receiver);
        gap("reads document." + name);
        return undefined;
      },
    });
  }
  const document = documentFor(documentElement);

  /** Attach a slide: `nodes` in document order, each `{p: parent index, t, a}` or `{p, x}`. */
  function mount(nodes) {
    const made = [];
    nodes.forEach((n, i) => {
      let node;
      if (n.t === undefined) { node = new Node(); node[TEXT] = n.x; node[SELF] = node; }
      else node = create(n.t, n.a);
      node[INDEX] = i;
      append(n.p === null || n.p === undefined ? body : made[n.p], node);
      made.push(node);
    });
    return { root: made[0], elements: made };
  }
  const changes = (elements) => elements.filter((e) => e[TEXT] === undefined && e[CHANGED].size)
    .map((e) => ({ node: e[INDEX], attrs: Array.from(e[CHANGED], (name) => [name, e[ATTRS].get(name)]) }));

  Object.assign(globalThis, { document, Node, Element, HTMLElement, HTMLCanvasElement });
  return { mount, documentFor, changes, unsupported, indexOf: (e) => e[INDEX] };
})
