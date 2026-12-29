// Which string fields of a slide reach the HTML unescaped? node sinks.mjs <ui dir>
import path from "node:path"; import { pathToFileURL } from "node:url";
const ui = path.resolve(process.argv[2]);
const { bundle } = await import(pathToFileURL(path.join(ui, "tests/bundle.mjs")));
const m = await bundle("lib/template-v2-json-to-html.ts", { tsconfig: path.join(ui, "tsconfig.json") });
const src = (await import("node:fs")).readFileSync(path.join(ui, "lib/template-v2-json-to-html.ts"), "utf8");
const P = `x"><img src=x onerror=1>`;
const box = { position: { x: 10, y: 10 }, size: { width: 400, height: 300 } };
const keys = new Set([...src.matchAll(/\.([a-zA-Z_]{2,})\b/g)].map((a) => a[1]));
const kinds = new Set([...src.matchAll(/"([a-z][a-z_-]{2,40})"/g)].map((a) => a[1]));
const base = (type, kind) => ({ type, ...box, name: "n", data: { type: kind, items: [{ label: "a", title: "t", value: 3, icon: "x" }, { label: "b", title: "t", value: 5 }], value: 40, max: 100 }, infographic_type: kind, chart_type: "bar", categories: ["a", "b"], series: [{ name: "s", values: [1, 2] }], runs: [{ text: "hi", font: { family: "A", size: 12, color: "000000" } }], items: ["a"], columns: ["c"], rows: [["d"]], svg: "", font: { family: "A", size: 12, color: "000000" }, stroke: { color: "000000", width: 2 }, fill: { color: "00ff00" }, points: [{ x: 0, y: 0 }, { x: 9, y: 9 }, { x: 0, y: 9 }], start_marker: "arrow", elements: [], children: [] });
const hits = new Map();
const go = (label, el) => { let h; try { h = m.templateV2UiToHtmlFragment({ id: "x", components: [{ id: "c", position: box.position, size: box.size, elements: [el] }], elements: [] }); } catch (e) { return; } if (typeof h !== "string") h = JSON.stringify(h ?? ""); if (h.includes("<img src=x onerror")) { hits.set(label, (hits.get(label) || 0) + 1); if (label.includes("text_color")) console.log(label, el.infographic_type); } };
const types = ["text", "text-list", "table", "chart", "infographic", "vector", "svg", "image", "math", "container", "flex", "grid", "ellipse", "line"];
for (const type of types) for (const kind of type === "infographic" ? kinds : ["bar"]) for (const k of keys) {
  go(`${type}.${k}`, { ...base(type, kind), [k]: P });
  if (kind !== "bar" || type !== "infographic") { const b = base(type, kind); for (const sub of ["font", "stroke", "fill", "data"]) go(`${type}.${sub}.${k}`, { ...b, [sub]: { ...b[sub], [k]: P } });
    const c = base(type, kind); c.data.items[0][k] = P; go(`${type}.item.${k}`, c); const r = base(type, kind); r.runs[0][k] = P; go(`${type}.run.${k}`, r); const rf = base(type, kind); rf.runs[0].font[k] = P; go(`${type}.run.font.${k}`, rf); }
}
for (const [f, v] of [["background", P], ["id", P], ["description", P]]) { const h = JSON.stringify(m.templateV2UiToHtmlFragment({ id: "x", [f]: v, components: [{ id: "c", ...box, [f]: v, elements: [base("text")] }], elements: [] })); if (/<img src=x onerror/.test(h)) hits.set("ui." + f, 1); }
console.log(kinds.size, "kinds", keys.size, "keys"); console.log([...hits].map(([k, n]) => `${k} x${n}`).join("\n"));
