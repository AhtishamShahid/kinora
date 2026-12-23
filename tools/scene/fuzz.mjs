#!/usr/bin/env node
// Differential fuzzing of presenton-scene::html against upstream's renderer.
//
//   node tools/scene/fuzz.mjs --nextjs <upstream>/servers/nextjs [--seed N] [--count N] [--out DIR]
//
// Generates synthetic Template V2 slides (every element type, every infographic and chart kind,
// odd values) plus mutated copies of the golden corpus inputs, renders them with
// tools/scene/reference.mjs (upstream TypeScript) and with the `scene-render` example of
// presenton-scene, and reports the cases whose HTML differs. KaTeX output inside math spans is
// ignored (the Rust renderer delegates it to a hook).
import fs from "node:fs";
import path from "node:path";
import zlib from "node:zlib";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, "../..");
const argv = process.argv.slice(2);
const opt = (name, fallback) => {
  const i = argv.indexOf(name);
  return i >= 0 ? argv[i + 1] : fallback;
};
const nextjs = opt("--nextjs");
if (!nextjs) throw new Error("--nextjs <upstream>/servers/nextjs required");
const seed = Number(opt("--seed", "1"));
const count = Number(opt("--count", "2000"));
const outDir = path.resolve(opt("--out", fs.mkdtempSync(path.join(process.env.TMPDIR ?? "/tmp", "scene-fuzz-"))));
fs.mkdirSync(outDir, { recursive: true });

let state = seed >>> 0;
const rand = () => {
  state = (state + 0x6d2b79f5) >>> 0;
  let t = state;
  t = Math.imul(t ^ (t >>> 15), t | 1);
  t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
};
const chance = (p) => rand() < p;
const pick = (a) => a[Math.floor(rand() * a.length)];
const int = (lo, hi) => lo + Math.floor(rand() * (hi - lo + 1));
const real = (lo, hi) => Math.round((lo + rand() * (hi - lo)) * 1000) / 1000;
const times = (n, f) => Array.from({ length: n }, (_, i) => f(i));
const maybe = (p, v) => (chance(p) ? v() : undefined);
const clean = (o) => JSON.parse(JSON.stringify(o));

const COLORS = ["#2563EB", "1F2937", "#111", "#0f172a", "#FFFFFF", "#000000", "#F59E0B", "rgb(10, 20, 30)", "rgba(1,2,3,0.5)",
  "#zzzzzz", "red", "", "  #ABCDEF  ", "#7C3AED80", "hsl(1 2% 3%)", "#12B76A", "#334155", "abc"];
const WORDS = ["Growth", "Plan", "Revenue up 20%", "Q1", "**Bold** move", "_italic_ text", "a & b <c> \"d\" 'e'", "Ünïcödé",
  "😀 emoji", "line\nbreak", "  padded  ", "", "Lorem ipsum dolor sit amet, consectetur adipiscing elit", "x", "1,234.5",
  "__under__ and **mixed** _parts_", "$x^2$", "tab\there", "Zero‑width\u200bspace"];
const ICONS = [undefined, "/static/icons/bold/target-bold.svg", "https://cdn.example.test/i/a.svg",
  "/api/update-svg?url=%2Fstatic%2Ficons%2Fa.svg&color=%23ff0000&strokeWidth=2", "relative/icon.svg", "  /static/x.svg  ",
  { url: "/static/icons/bold/wrench-bold.svg", color: "00FF00" }, { url: "/app_data/images/a.svg" }, { url: "" }, 42];
const color = () => pick(COLORS);
const text = () => pick(WORDS);
const numish = () => pick([int(-5, 120), real(-10, 200), String(int(0, 100)), "abc", null, "  7.5 ", 0, -0.5, 1e21, 3.3333333]);

const position = () => ({ x: real(-50, 1100), y: real(-50, 650) });
const sizeOf = (w, h) => ({ width: w, height: h });
const frame = () => ({
  position: maybe(0.95, position),
  size: chance(0.9) ? sizeOf(real(5, 800), real(5, 500)) : maybe(0.5, () => ({ width: real(10, 300) })),
  rotation: maybe(0.2, () => pick([0, 15, -90, real(-180, 180)])),
  flip_h: maybe(0.1, () => true),
  flipV: maybe(0.1, () => true),
  opacity: maybe(0.15, () => real(0, 1)),
});

const font = () => clean({
  family: maybe(0.6, () => pick(["Inter", "Montserrat Bold", "Arial", "Playfair Display", "Roboto Mono", "O'Neil\\Font"])),
  size: maybe(0.8, () => pick([12, 14.22, 18, 24, 48, "16"])),
  color: maybe(0.7, color),
  bold: maybe(0.3, () => chance(0.5)),
  italic: maybe(0.2, () => chance(0.5)),
  underline: maybe(0.15, () => chance(0.5)),
  text_decoration: maybe(0.05, () => pick(["underline", "none", "line-through"])),
  line_height: maybe(0.5, () => pick([1, 1.2, 1.5, "1.3"])),
  letter_spacing: maybe(0.2, () => real(-1, 4)),
  opacity: maybe(0.1, () => real(0, 1)),
});
const run = () => (chance(0.08)
  ? { type: "latex", latex: pick(["x^2", "\\frac{a}{b}", "", "\\sqrt{2}"]), display_mode: chance(0.3) }
  : clean({ text: text(), font: maybe(0.6, font) }));

function textEl() {
  return clean({ type: "text", ...frame(), text: maybe(0.8, text), runs: maybe(0.4, () => times(int(0, 3), run)), font: maybe(0.8, font),
    alignment: maybe(0.6, () => ({ horizontal: pick(["left", "center", "right", "justify", "x"]), vertical: pick(["top", "middle", "bottom", "center"]) })),
    shadow: maybe(0.1, () => ({ color: color(), blur: int(0, 10), offset_x: int(-3, 3), offsetY: 2, opacity: real(0, 1) })) });
}
function listEl() {
  return clean({ type: "text-list", ...frame(), font: maybe(0.7, font), marker: maybe(0.8, () => pick(["bullet", "number", "none", "dash"])),
    gap: maybe(0.5, () => pick([0, 4, -2, "8"])), marker_gap: maybe(0.5, () => pick([0, 7.11, -3, "5"])),
    items: times(int(0, 4), () => pick([text(), int(0, 9), times(int(1, 2), run), { text: text(), font: maybe(0.5, font) }, { runs: times(2, run) }, null, true])) });
}
function cell() {
  return pick([text(), int(0, 99), null, clean({ text: text(), font: maybe(0.5, font), color: maybe(0.5, () => ({ color: color() })),
    alignment: maybe(0.4, () => pick(["left", "center", "right", { horizontal: "right" }])),
    stroke: maybe(0.3, () => ({ color: color(), width: int(0, 3) })),
    borders: maybe(0.3, () => ({ top: { color: color(), width: int(0, 2) }, left: { color: color(), width: 1, dash: chance(0.5) ? [2] : [] } })),
    runs: maybe(0.4, () => times(int(1, 2), run)) }),
  clean({ text: { text: text(), font: maybe(0.5, font), alignment: { horizontal: "center" } } })]);
}
function tableEl() {
  const cols = int(1, 4);
  return clean({ type: "table", ...frame(), font: maybe(0.5, font), columns: maybe(0.7, () => times(cols, cell)), rows: times(int(0, 4), () => times(int(0, cols + 1), cell)) });
}
function imageEl() {
  return clean({ type: "image", ...frame(), data: pick(["/static/images/a.png", "/app_data/images/x y.jpg", "https://img.test/p.png", "data:image/png;base64,AAA", "", "  /static/q.png "]),
    fit: maybe(0.6, () => pick(["cover", "contain", "fill", "none"])), focus_x: maybe(0.2, numish), focus: maybe(0.1, () => [10, 90]),
    crop_scale: maybe(0.2, () => pick([1, 1.5, 9, "2"])), isIcon: maybe(0.2, () => true), color: maybe(0.3, color),
    clip_path: maybe(0.2, () => pick(["circle(50%)", "polygon(0 0, 100% 0, 50% 100%)", "path(\"M0 0 L10 10\")", "none", "url(#x)", "inset(10px round 5px)", "ellipse( 40%  30% )"])),
    border_radius: maybe(0.2, () => ({ tl: int(0, 20), br: int(0, 10) })), stroke: maybe(0.15, () => ({ color: color(), width: int(0, 4) })),
    fill: maybe(0.1, () => ({ color: color(), opacity: real(0, 1) })) });
}
function vectorEl() {
  const n = int(0, 6);
  return clean({ type: "vector", shape: maybe(0.15, () => "ellipse"), points: times(n, () => ({ x: real(0, 600), y: real(0, 400) })),
    closed: maybe(0.6, () => pick([true, false, "false", "1"])), corner_radii: maybe(0.25, () => times(n, () => int(0, 30))),
    curve: maybe(0.2, () => ({ type: pick(["smooth", "Smooth", "linear"]), tension: maybe(0.5, () => real(0, 1.5)), segments: maybe(0.5, () => int(0, 120)) })),
    fill: maybe(0.6, () => ({ color: color(), opacity: maybe(0.3, () => real(0, 1)) })),
    stroke: maybe(0.7, () => ({ color: color(), width: pick([0, 1, 2.5, 8, "3"]), dash: maybe(0.3, () => [4, 2]), line_cap: maybe(0.2, () => "round"),
      start_marker: maybe(0.3, () => pick(["arrow", "oval", { type: "stealth", length: "lg", width: "sm" }, "diamond", "none"])) })),
    end_marker: maybe(0.3, () => pick(["triangle", "square", { type: "open" }, "circle"])), rotation: maybe(0.1, () => 45) });
}
function chartEl() {
  const kind = pick(["bar", "horizontal_bar", "stacked_bar", "horizontal_stacked_bar", "line", "area", "pie", "donut", "doughnut",
    "polar_area", "radar", "scatter", "bubble", "column", "unknown", undefined, "Stacked Bar", "stacked-column"]);
  const cats = int(0, 6);
  const series = () => clean({ name: maybe(0.8, text), values: maybe(0.8, () => times(int(0, cats + 1), () => pick([int(-20, 100), real(0, 1e6), "12", null, { y: 3 }, { value: 5 }]))),
    data: maybe(0.1, () => times(3, () => int(0, 9))),
    points: maybe(0.15, () => times(int(1, 4), () => ({ x: real(0, 50), y: real(0, 50), r: maybe(0.5, () => int(1, 20)), label: maybe(0.3, text) }))),
    color: maybe(0.2, color) });
  const body = {
    chart_type: kind, categories: maybe(0.85, () => times(cats, () => pick([text(), int(2000, 2030), null]))),
    series: maybe(0.9, () => times(int(0, 3), series)), colors: maybe(0.6, () => times(int(0, 6), color)),
    series_colors: maybe(0.1, () => times(2, color)), legend: maybe(0.6, () => chance(0.5)), showLegend: maybe(0.05, () => true),
    legend_position: maybe(0.4, () => pick(["top", "bottom", "left", "right", "center"])), legend_color: maybe(0.2, color),
    data_labels: maybe(0.4, () => pick([true, false, { show: true, position: pick(["top", "mid", "base", "outside", "x"]) }, "top"])),
    x_axis: maybe(0.4, () => chance(0.5)), y_axis: maybe(0.4, () => chance(0.5)), x_axis_grid: maybe(0.3, () => chance(0.5)),
    y_axis_grid: maybe(0.3, () => chance(0.5)), grid: maybe(0.1, () => chance(0.5)), grid_color: maybe(0.3, color), axis_color: maybe(0.3, color),
    text_color: maybe(0.3, color), label_color: maybe(0.1, color), title: maybe(0.3, text), title_color: maybe(0.1, color),
    x_axis_title: maybe(0.2, text), yAxisTitle: maybe(0.1, text), color: maybe(0.1, color),
  };
  return clean(chance(0.15) ? { type: "chart", ...frame(), data: { type: kind, ...body } } : { type: "chart", ...frame(), ...body });
}
const INFO = ["progress_bar", "gauge", "gantt", "timeline", "roadmap", "milestone_timeline", "staircase", "supply_chain", "stair_step_blocks",
  "maturity_model", "pillar_framework", "transformation_hub", "diagonal_circles", "risk_matrix", "chevron_process", "radial_cycle",
  "conversion_funnel", "vertical_funnel", "pyramid", "segmented_wheel", "customer_journey", "before_after", "impact_effort_matrix",
  "comparison_matrix", "org_chart", "decision_tree", "mind_map", "nope"];
function infoItem(i, n) {
  return clean({ heading: maybe(0.85, text), description: maybe(0.7, text), label: maybe(0.3, text), value: maybe(0.7, numish),
    icon: maybe(0.6, () => pick(ICONS)), color: maybe(0.3, color), focus: maybe(0.2, text),
    id: maybe(0.7, () => pick([`n${i}`, `n${int(0, n)}`, ""])), parent_id: maybe(0.7, () => pick([`n${int(0, n)}`, null, `n${Math.floor(i / 2)}`, "missing"])),
    values: maybe(0.3, () => times(int(0, 4), text)), items: maybe(0.1, () => times(int(1, 5), (j) => infoItem(j, 5))),
    __presenton_offset: maybe(0.15, () => ({ x: int(-20, 20), y: int(-20, 20) })), start: { column: int(0, 4), offset: real(0, 1) },
    end: maybe(0.7, () => ({ column: int(0, 5), offset: real(0, 1) })) });
}
function infographicEl() {
  const kind = pick(INFO);
  const n = pick([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 12, 20]);
  const data = clean({ type: kind, items: times(n, (i) => infoItem(i, n)), value: maybe(0.6, numish), min_value: maybe(0.3, numish), maxValue: maybe(0.3, numish),
    columns: maybe(0.5, () => times(int(0, 5), () => ({ label: maybe(0.8, text) }))),
    rows: maybe(0.5, () => times(int(0, 4), () => clean({ label: maybe(0.8, text), items: times(int(0, 3), (i) => infoItem(i, 3)), __presenton_offset: maybe(0.2, () => ({ x: 3, y: -2 })) }))),
    criteria: maybe(0.5, () => times(int(0, 4), text)), card_color: maybe(0.3, color), background_text_color: maybe(0.3, color), title: maybe(0.3, text),
    center_label: maybe(0.3, text), start_color: maybe(0.2, color), before_label: maybe(0.2, text), after_label: maybe(0.2, text),
    x_axis_label: maybe(0.2, text), high_label: maybe(0.2, text), center_image: maybe(0.2, () => "/static/images/c.png"),
    center_image_settings: maybe(0.2, () => ({ fit: pick(["contain", "cover"]), focus_x: int(0, 120), crop_scale: real(0, 8), flip_h: true, opacity: "0.5", border_radius: pick([[12], 30, "x"]) })) });
  return clean({ type: "infographic", ...frame(), data: chance(0.95) ? data : undefined, infographic_type: maybe(0.05, () => kind),
    colors: maybe(0.8, () => times(int(0, 14), () => pick([color(), "#1E293B", "#0B1020", "#F8FAFC"]))), text_color: maybe(0.3, color),
    highlight_color: maybe(0.1, color), base_color: maybe(0.1, color) });
}
function containerEl(depth) {
  return clean({ type: "container", ...frame(), child: maybe(0.9, () => anyEl(depth + 1)), padding: maybe(0.5, () => ({ top: int(0, 20), left: int(0, 20), right: "4" })),
    overflow: maybe(0.2, () => pick(["hidden", "visible", "auto"])), clip: maybe(0.1, () => true),
    alignment: maybe(0.5, () => ({ horizontal: pick(["left", "center", "right"]), vertical: pick(["top", "middle", "bottom"]) })),
    fill: maybe(0.4, () => ({ color: color() })), border_radius: maybe(0.2, () => ({ tl: 8 })), shadow: maybe(0.1, () => ({ blur: 4, color: "#000" })) });
}
function flexEl(depth) {
  return clean({ type: pick(["flex", "list-view", "grid", "grid-view"]), ...frame(), direction: maybe(0.7, () => pick(["row", "column"])),
    wrap: maybe(0.3, () => chance(0.5)), gap: maybe(0.6, () => pick([0, 8, 16.5, "4"])), row_gap: maybe(0.2, () => int(0, 10)), columnGap: maybe(0.2, () => int(0, 10)),
    padding: maybe(0.4, () => ({ top: int(0, 20), bottom: int(0, 20), left: int(0, 10) })), align_items: maybe(0.4, () => pick(["start", "center", "end", "stretch", "baseline", "x"])),
    justify_content: maybe(0.4, () => pick(["start", "center", "space-between", "space-around", "end", "space-evenly"])),
    columns: maybe(0.5, () => pick([1, 2, 3, "2", 0])), rows: maybe(0.3, () => pick([1, 2, 4])),
    children: maybe(0.8, () => times(int(0, 5), () => anyEl(depth + 1))), item: maybe(0.2, () => textEl()), count: maybe(0.2, () => int(0, 4)),
    fill: maybe(0.2, () => ({ color: color() })) });
}
function groupEl(depth) {
  const children = times(int(0, 4), () => anyEl(depth + 1));
  return chance(0.2) ? clean({ name: "component", ...frame(), elements: children }) : clean({ type: "group", ...frame(), children });
}
function anyEl(depth = 0) {
  const leaf = [textEl, textEl, listEl, tableEl, imageEl, vectorEl, chartEl, infographicEl,
    () => ({ type: "svg", ...frame(), svg: pick(["<svg viewBox=\"0 0 10 10\"><circle r=\"4\"/></svg>", "", "<b>x</b>"]) })];
  const nested = [containerEl, flexEl, groupEl];
  return depth < 3 && chance(0.3) ? pick(nested)(depth) : pick(leaf)(depth);
}

function mutate(v, p) {
  if (Array.isArray(v)) return v.filter(() => !chance(p / 4)).map((x) => mutate(x, p));
  if (v && typeof v === "object") {
    const out = {};
    for (const [k, x] of Object.entries(v)) if (!chance(p / 4)) out[k] = mutate(x, p);
    return out;
  }
  if (!chance(p)) return v;
  if (typeof v === "number") return pick([v * real(0, 3), -v, Math.round(v), String(v), v + real(-50, 50)]);
  if (typeof v === "string") return pick([text(), v.toUpperCase(), `${v} **b**`, color(), "", v.slice(0, 3)]);
  if (typeof v === "boolean") return !v;
  return v;
}

const corpus = JSON.parse(zlib.gunzipSync(fs.readFileSync(path.join(repo, "crates/presenton-scene/tests/fixtures/template-inputs.json.gz"))).toString("utf8"));
const cases = [];
for (let i = 0; i < count; i++) {
  if (chance(0.3)) {
    const t = pick(corpus);
    cases.push({ ui: mutate(pick(t.layouts), pick([0.02, 0.05, 0.15])), fonts: chance(0.5) ? t.fonts : undefined, fragment: chance(0.2) });
  } else {
    const elements = times(int(1, 4), () => anyEl());
    const ui = clean({ background: maybe(0.5, color), elements: chance(0.8) ? elements : undefined, components: maybe(0.3, () => [{ elements }]) });
    cases.push({ ui, fonts: chance(0.2) ? pick(corpus).fonts : undefined, fragment: chance(0.2) });
  }
}
const casesPath = path.join(outDir, "cases.json");
fs.writeFileSync(casesPath, JSON.stringify(cases));
execFileSync("node", [path.join(here, "reference.mjs"), "--nextjs", nextjs, "render", casesPath, path.join(outDir, "upstream.json")], { stdio: "inherit" });
execFileSync("cargo", ["run", "-q", "-p", "presenton-scene", "--example", "scene-render", "--", casesPath, path.join(outDir, "rust.json")], { cwd: repo, stdio: "inherit" });
const up = JSON.parse(fs.readFileSync(path.join(outDir, "upstream.json"), "utf8"));
const rs = JSON.parse(fs.readFileSync(path.join(outDir, "rust.json"), "utf8"));
// Lone surrogates (an emoji split by slice/split upstream) cannot exist in a Rust String; as
// UTF-8 bytes both sides encode them as U+FFFD, so compare well-formed strings.
const stripMath = (h) => (h ?? null) && h.toWellFormed().replace(/<span class="katex">[\s\S]*?<\/math><\/span>/g, "");
let same = 0;
const diffs = [];
up.forEach((u, i) => {
  if (u.error) { diffs.push({ i, why: `upstream threw: ${u.error}` }); return; }
  if (stripMath(u.html) === stripMath(rs[i].html)) { same++; return; }
  const a = u.html ?? "null", b = rs[i].html ?? "null";
  let k = 0;
  while (k < a.length && a[k] === b[k]) k++;
  diffs.push({ i, at: k, upstream: a.slice(Math.max(0, k - 150), k + 150), rust: b.slice(Math.max(0, k - 150), k + 150) });
});
fs.writeFileSync(path.join(outDir, "diffs.json"), JSON.stringify(diffs, null, 1));
console.log(`seed ${seed}: ${same}/${cases.length} identical, ${diffs.length} different (details: ${path.join(outDir, "diffs.json")})`);
for (const d of diffs.slice(0, 5)) console.log(JSON.stringify(d, null, 1));
process.exitCode = diffs.length ? 1 : 0;
