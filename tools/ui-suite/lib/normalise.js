// Turns requests and saved decks into something two runs, or two UIs, can be compared by.

const UUID = /[0-9a-f]{8}-?[0-9a-f]{4}-?[0-9a-f]{4}-?[0-9a-f]{4}-?[0-9a-f]{12}/gi;

/** Replaces run-dependent parts of a string; ids get the alias they were given first. */
export class Names {
  constructor() { this.map = new Map(); }
  id(raw) {
    const k = raw.toLowerCase().replaceAll("-", "");
    if (!this.map.has(k)) this.map.set(k, `<id${this.map.size + 1}>`);
    return this.map.get(k);
  }
  text(s) {
    return s
      .replace(/https?:\/\/127\.0\.0\.1:\d+/g, "<origin>")
      .replace(/https?(%3A%2F%2F)127\.0\.0\.1%3A\d+/g, "<origin>")
      .replace(UUID, "<id>")
      .replace(/(?<=\bnode-)[0-9a-z]{8}(?=-\d+\b)/g, "<ms>")
      .replace(/(?<=\/api-keys\/)[0-9a-f]{16}\b/g, "<id>")
      .replace(/\b\d{4}-\d\d-\d\d[T ]\d\d:\d\d:\d\d(\.\d+)?(Z|[+-]\d\d:\d\d)?/g, "<time>")
      .replace(/\b1[6-9]\d{11}\b/g, "<ms>")
      .replace(/(<ms>|<id>)([-_])[a-z0-9]{4,13}\b/g, "$1$2<rnd>")
      .replace(/\/[^"'\s]*\/w\d+-[a-z0-9-]+\/(appdata|tmp)\//g, "<$1>/");
  }
}

const round = (n) => (Number.isInteger(n) ? n : Math.round(n * 1000) / 1000);

export function clean(value, names, drop = () => false) {
  if (typeof value === "string") return names.text(value);
  if (typeof value === "number") return round(value);
  if (Array.isArray(value)) return value.map((v) => clean(v, names, drop));
  if (value && typeof value === "object") {
    const out = {};
    for (const k of Object.keys(value).sort()) if (!drop(k, value[k])) out[k] = clean(value[k], names, drop);
    return out;
  }
  return value;
}

/** A saved deck in comparable form: what the user made, without ids, times and server bookkeeping. */
export function deckView(deck) {
  const names = new Names();
  const drop = (k, v) => v === null || v === undefined || ["created_at", "updated_at", "owner_id"].includes(k);
  return clean({
    title: deck.title,
    theme: deck.theme,
    slides: (deck.slides || []).map((s) => ({
      layout_group: s.layout_group, layout: s.layout, content: s.content, html: s.html_content, note: s.speaker_note, ui: s.ui,
    })),
  }, names, drop);
}

const isObj = (v) => v && typeof v === "object" && !Array.isArray(v);
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);

/** Compact difference between two values: { "path": newValue }, with inserted/removed/reordered items named. */
export function diff(a, b, at = "", out = {}) {
  if (same(a, b)) return out;
  if (isObj(a) && isObj(b)) {
    for (const k of new Set([...Object.keys(a), ...Object.keys(b)])) {
      const p = at ? `${at}.${k}` : k;
      if (!(k in b)) out[p] = "(removed)";
      else if (!(k in a)) out[p] = b[k];
      else diff(a[k], b[k], p, out);
    }
    return out;
  }
  if (Array.isArray(a) && Array.isArray(b)) {
    let s = 0, e = 0;
    while (s < a.length && s < b.length && same(a[s], b[s])) s++;
    while (e < a.length - s && e < b.length - s && same(a[a.length - 1 - e], b[b.length - 1 - e])) e++;
    const x = a.slice(s, a.length - e), y = b.slice(s, b.length - e);
    if (x.length === y.length) {
      const order = y.map((v) => x.findIndex((w) => same(v, w)));
      if (x.length > 1 && [...order].sort((m, n) => m - n).every((v, i) => v === i)) out[`${at}[${s}..]`] = { reordered: order };
      else x.forEach((v, i) => diff(v, y[i], `${at}[${s + i}]`, out));
    } else out[`${at}[${s}..]`] = { ...(x.length && { removed: x.length }), ...(y.length && { added: y }) };
    return out;
  }
  out[at] = b === undefined ? "(removed)" : b;
  return out;
}

// Geometry may differ by less than a pixel between implementations; everything else is exact.
const GEOMETRY = /(^|\.)(x|y|width|height|rotation|gap|radius|tl|tr|bl|br|focus_x|focus_y|points\[\d+\])$|\.points/;

/** Differences between a recorded and an actual value, as readable lines. */
export function compare(want, got, at = "", lines = []) {
  if (typeof want === "number" && typeof got === "number") {
    if (Math.abs(want - got) > (GEOMETRY.test(at) ? 0.75 : 0.002)) lines.push(`${at}: recorded ${want}, got ${got}`);
  } else if (isObj(want) && isObj(got)) {
    for (const k of new Set([...Object.keys(want), ...Object.keys(got)])) compare(want[k], got[k], at ? `${at}.${k}` : k, lines);
  } else if (Array.isArray(want) && Array.isArray(got) && want.length === got.length) {
    want.forEach((v, i) => compare(v, got[i], `${at}[${i}]`, lines));
  } else if (!same(want, got)) lines.push(`${at}: recorded ${short(want)}, got ${short(got)}`);
  return lines;
}
const short = (v) => { const s = JSON.stringify(v); return s === undefined ? "nothing" : s.length > 400 ? `${s.slice(0, 400)}… (${s.length} characters)` : s; };
