#!/usr/bin/env node
// Black-box probe corpus for @presenton/export-core's `pptx-from-json` task.
//
// Enum encodings discovered by probing (they are not exported in index.d.ts):
//   paragraph alignment: 1 left, 2 center, 3 right, 4 justify (strings fall back to left)
//   vertical_alignment: 2 top, 3 middle, 4 bottom
//   line_height: absolute px (not a multiplier); chart types use Chart.js names.
//
// Each probe varies one area of the *public* PptxPresentationModel (from the
// package's index.d.ts) and records what PPTX comes out. Together with
// `pptx-inspect` this yields an input-field -> OOXML map that specifies
// presenton-pptx without looking at export-core's implementation.
//
// Usage:
//   node probe.mjs --export-core <dir containing node_modules/@presenton/export-core>
//                  --assets <upstream>/servers/fastapi/static --out <dir> [--only name,name]
// Writes <out>/<probe>.input.json and <out>/<probe>.pptx (or <probe>.error.txt).
// Each probe runs in its own child process (see --run-one below).

import fs from "node:fs/promises";
import path from "node:path";
import { createRequire } from "node:module";
import { parseArgs } from "node:util";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const { values: args } = parseArgs({
  options: {
    "export-core": { type: "string" },
    assets: { type: "string" },
    out: { type: "string" },
    only: { type: "string" },
    "run-one": { type: "string" },
  },
});

// Export-core keeps some id counters (e.g. `Shape N`, `Table 1024+N`, `Chart 2048+N`)
// process-global, so shape names depend on what ran earlier in the same process.
// Every probe therefore runs in a fresh child process (`--run-one <name>`), which
// makes each golden a function of its own input only.
if (args["run-one"]) {
  const require = createRequire(path.join(path.resolve(args["export-core"]), "package.json"));
  const { runTask } = await import(require.resolve("@presenton/export-core"));
  const out = path.resolve(args.out);
  const name = args["run-one"];
  const data = JSON.parse(await fs.readFile(path.join(out, `${name}.input.json`), "utf8"));
  const tmp = path.join(out, `.tmp-${name}`);
  try {
    const res = await runTask({ type: "pptx-from-json", data, author: "Presenton" }, { outputDirectory: tmp, tempDirectory: tmp });
    await fs.copyFile(res.filePath, path.join(out, `${name}.pptx`));
  } finally {
    await fs.rm(tmp, { recursive: true, force: true });
  }
  process.exit(0);
}

const IMG = path.join(path.resolve(args.assets), "images/replaceable_template_image.png");
const SVG = path.join(path.resolve(args.assets), "icons/bold/chart-bar-bold.svg");
const SVG_FILL = path.join(path.resolve(args.assets), "icons/fill/chart-bar-fill.svg");
const SVG_DUOTONE = path.join(path.resolve(args.assets), "icons/duotone/chart-bar-duotone.svg");
const SVG_REGULAR = path.join(path.resolve(args.assets), "icons/regular/airplane.svg");
const JPG = path.join(path.resolve(args.assets), "images/placeholder.jpg");
const out = path.resolve(args.out);
await fs.mkdir(out, { recursive: true });

const font = (o = {}) => ({ name: "Poppins", size: 24, font_weight: 400, italic: false, color: "#111827", ...o });
const pos = (left, top, width, height) => ({ left, top, width, height });
const para = (text, o = {}) => ({ text_runs: [{ text, font: font(o.font) }], ...o, font: undefined });
const textbox = (paragraphs, o = {}) => ({
  shape_type: "textbox", position: pos(40, 40, 600, 120), text_wrap: true, paragraphs, ...o,
});
const autoshape = (o = {}) => ({ shape_type: "autoshape", position: pos(100, 100, 300, 200), text_wrap: true, ...o });
const picture = (o = {}) => ({
  shape_type: "picture", position: pos(100, 100, 400, 300), clip: true,
  picture: { is_network: false, path: IMG }, ...o,
});
const deck = (shapes, slide = {}) => ({ name: "probe", slides: [{ shapes, ...slide }] });

// [probe name, model type, extra fields]; polarArea has no native PPTX chart (falls back to a bar chart).
const CHART_TYPES = [["bar", "bar", {}], ["horizontal_bar", "horizontalBar", {}], ["stacked_bar", "bar", { stacked: true }],
  ["horizontal_stacked_bar", "horizontalBar", { stacked: true }], ["line", "line", {}], ["area", "area", {}],
  ["stacked_area", "area", { stacked: true }], ["pie", "pie", {}], ["doughnut", "doughnut", {}], ["scatter", "scatter", {}],
  ["bubble", "bubble", {}], ["radar", "radar", {}], ["polar_area", "polarArea", {}]];
const chart = (type, o = {}) => ({
  shape_type: "chart", type, position: pos(80, 80, 640, 400), categories: ["Q1", "Q2", "Q3", "Q4"],
  datasets: [
    { name: "Revenue", values: [10, 22, 15, 30], color: "#3B82F6", x_values: [1, 2, 3, 4], bubble_sizes: [3, 5, 2, 6] },
    { name: "Cost", values: [8, 12, 11, 18], color: "#EF4444", x_values: [1, 2, 3, 4], bubble_sizes: [2, 2, 4, 3] },
  ],
  title: "Revenue vs cost", show_legend: true, legend_position: "bottom", ...o,
});
const cell = (row, col, text, o = {}) => ({ row, col, row_span: 1, col_span: 1, paragraphs: [para(text)], ...o });

const probes = {
  // --- text ---
  "text-runs": deck([textbox([{ text_runs: [
    { text: "Regular ", font: font() },
    { text: "Bold ", font: font({ font_weight: 700 }) },
    { text: "Italic ", font: font({ italic: true }) },
    { text: "Under ", font: font({ underline: true, underline_color: "#EF4444" }) },
    { text: "Strike ", font: font({ strike: true }) },
    { text: "Faded", font: font({ opacity: 0.5 }) },
  ] }])]),
  "text-weights": deck([textbox([100, 300, 500, 600, 800, 900].map((w) => para(`weight ${w}`, { font: { font_weight: w } })))]),
  "text-sizes-px-to-pt": deck([textbox([8, 12, 16, 24, 48, 96].map((s) => para(`size ${s}`, { font: { size: s } })))]),
  "text-alignment": deck([textbox([[1, "left"], [2, "center"], [3, "right"], [4, "justify"]].map(([a, n]) => para(`align ${n}`, { alignment: a })))]),
  "text-vertical-top": deck([textbox([para("top")], { vertical_alignment: 2 })]),
  "text-vertical-middle": deck([textbox([para("middle")], { vertical_alignment: 3 })]),
  "text-vertical-bottom": deck([textbox([para("bottom")], { vertical_alignment: 4 })]),
  "text-line-height": deck([textbox([20, 28, 36, 48].map((l) => para(`lh ${l}px`, { line_height: l })))]),
  "text-letter-spacing": deck([textbox([{ text_runs: [{ text: "spaced", font: font(), letter_spacing: 4 }] }, para("para", { letter_spacing: -1 })])]),
  "text-spacing": deck([textbox([para("spaced", { spacing: { top: 12, bottom: 24, left: 0, right: 0 } })])]),
  "text-bullets": deck([textbox([
    para("bullet", { bullet: { type: "default" } }),
    para("custom char", { bullet: { type: "default", char: "–", color: "#EF4444" } }),
    para("numbered", { bullet: { type: "number" } }),
    para("numbered fmt", { bullet: { type: "number", format: "alphaLcParenR" } }),
    para("level 1", { level: 1, bullet: { type: "default" } }),
  ])]),
  "text-gradient": deck([textbox([{ text_runs: [{ text: "Gradient", font: font({
    gradient: { angle: 90, stops: [{ position: 0, color: "#3B82F6" }, { position: 100, color: "#A855F7" }] } }) }] }])]),
  "text-margins-wrap": deck([textbox([para("no wrap")], { text_wrap: false, margin: { top: 10, bottom: 10, left: 20, right: 20 } })]),
  "text-rotation": deck([textbox([para("rotated")], { rotation: 30 })]),
  "text-box-fill-stroke-shadow": deck([textbox([para("boxed")], {
    fill: { color: "#F3F4F6", opacity: 1 }, stroke: { color: "#111827", thickness: 2, opacity: 1 },
    shadow: { radius: 8, offset: 4, color: "#000000", opacity: 0.25, angle: 45 } })]),
  "text-plain-field": deck([textbox([{ text: "plain text field", font: font() }])]),
  "text-unicode": deck([textbox([para("مرحبا بالعالم"), para("你好，世界"), para("नमस्ते"), para("emoji 🚀")])]),
  // --- auto shapes ---
  "shape-rect": deck([autoshape({ fill: { color: "#3B82F6", opacity: 1 } })]),
  "shape-rounded": deck([autoshape({ fill: { color: "#3B82F6", opacity: 1 }, border_radius: 16 })]),
  "shape-corner-radii": deck([autoshape({ fill: { color: "#3B82F6", opacity: 1 }, corner_radii: [24, 0, 24, 0] })]),
  "shape-type-ellipse": deck([autoshape({ type: "ellipse", fill: { color: "#10B981", opacity: 1 } })]),
  "shape-type-rectangle": deck([autoshape({ type: "rectangle", fill: { color: "#10B981", opacity: 1 } })]),
  "shape-type-rounded-rectangle": deck([autoshape({ type: "rounded_rectangle", fill: { color: "#10B981", opacity: 1 }, border_radius: 20 })]),
  "shape-type-triangle": deck([autoshape({ type: "triangle", fill: { color: "#10B981", opacity: 1 } })]),
  "shape-fill-opacity": deck([autoshape({ fill: { color: "#3B82F6", opacity: 0.4 } })]),
  "shape-fill-gradient-linear": deck([autoshape({ fill: { color: "#3B82F6", opacity: 1,
    gradient: { angle: 45, stops: [{ position: 0, color: "#3B82F6" }, { position: 100, color: "#A855F7", opacity: 0.5 }] } } })]),
  "shape-fill-gradient-radial": deck([autoshape({ fill: { color: "#3B82F6", opacity: 1,
    gradient: { kind: "radial", center: [50, 50], angle: 0, stops: [{ position: 0, color: "#FFFFFF" }, { position: 100, color: "#111827" }] } } })]),
  ...Object.fromEntries(["solid", "dash", "dashDot", "lgDash", "sysDot", "sysDash"].map((d) => [
    `shape-stroke-${d}`, deck([autoshape({ stroke: { color: "#111827", thickness: 3, opacity: 1, dash: d } })])])),
  "shape-shadow-angles": deck([0, 90, 180, 270].map((a, i) => autoshape({
    position: pos(40 + i * 300, 200, 200, 150), fill: { color: "#FFFFFF", opacity: 1 },
    shadow: { radius: 12, offset: 6, color: "#000000", opacity: 0.3, angle: a } }))),
  "shape-with-text": deck([autoshape({ fill: { color: "#3B82F6", opacity: 1 }, paragraphs: [para("inside", { alignment: "center", font: { color: "#FFFFFF" } })] })]),
  "shape-rotation": deck([autoshape({ fill: { color: "#3B82F6", opacity: 1 }, rotation: 45 })]),
  // --- pictures ---
  "picture-default": deck([picture()]),
  ...Object.fromEntries(["cover", "contain", "fill"].map((f) => [`picture-fit-${f}`,
    deck([picture({ position: pos(100, 100, 480, 160), object_fit: { fit: f } })])])),
  // Box aspect (3:1) differs from the image (4:3) so fit and focus must crop or letterbox.
  "picture-focus": deck([picture({ position: pos(100, 100, 480, 160), object_fit: { fit: "cover", focus: [20, 80] } })]),
  "picture-focus-top": deck([picture({ position: pos(100, 100, 480, 160), object_fit: { fit: "cover", focus: [50, 0] } })]),
  "picture-radius": deck([picture({ border_radius: [24, 24, 24, 24] })]),
  "picture-ellipse": deck([picture({ shape: "ellipse" })]),
  "picture-opacity": deck([picture({ opacity: 0.5 })]),
  "picture-rotation": deck([picture({ rotation: 15 })]),
  "picture-stroke-shadow": deck([picture({ stroke: { color: "#111827", thickness: 2, opacity: 1 },
    shadow: { radius: 10, offset: 5, color: "#000000", opacity: 0.3, angle: 90 } })]),
  "picture-invert-brightness": deck([picture({ invert: true, brightness: 0.8 })]),
  "picture-svg-icon": deck([picture({ position: pos(100, 100, 96, 96), picture: { is_network: false, path: SVG, svg_color: "#3B82F6" } })]),
  "picture-clip-path": deck([picture({ clip_path: "circle(50% at 50% 50%)" })]),
  // --- connectors ---
  "connector-default": deck([{ shape_type: "connector", position: pos(100, 300, 600, 0), thickness: 2, color: "#111827", opacity: 1 }]),
  "connector-opacity": deck([{ shape_type: "connector", position: pos(100, 300, 600, 0), thickness: 4, color: "#EF4444", opacity: 0.5 }]),
  // --- tables ---
  "table-basic": deck([{ shape_type: "table", position: pos(80, 80, 600, 160), rows: 2, cols: 3,
    cells: [cell(0, 0, "A"), cell(0, 1, "B"), cell(0, 2, "C"), cell(1, 0, "1"), cell(1, 1, "2"), cell(1, 2, "3")] }]),
  "table-styled": deck([{ shape_type: "table", position: pos(80, 80, 600, 160), rows: 2, cols: 2,
    col_widths: [400, 200], row_heights: [60, 100], cells: [
      cell(0, 0, "Header", { fill: { color: "#111827", opacity: 1 }, vertical_alignment: 3,
        borders: { bottom: { color: "#3B82F6", thickness: 3, opacity: 1 } } }),
      cell(0, 1, "H2", { fill: { color: "#111827", opacity: 1 } }),
      cell(1, 0, "Body", { margin: { top: 8, bottom: 8, left: 12, right: 12 } }),
      cell(1, 1, "x"),
    ] }]),
  "table-merged": deck([{ shape_type: "table", position: pos(80, 80, 600, 160), rows: 2, cols: 2, cells: [
    cell(0, 0, "merged across", { col_span: 2 }), cell(1, 0, "a"), cell(1, 1, "b")] }]),
  // --- charts ---
  ...Object.fromEntries(CHART_TYPES.map(([n, t, o]) => [`chart-${n}`, deck([chart(t, o)])])),
  "chart-data-labels": deck([chart("bar", { datasets: [{ name: "Revenue", values: [10, 22, 15, 30], color: "#3B82F6",
    data_label_show_value: true, data_label_position: "outside", data_label_color: "#111827", data_label_font_size: 12 }] })]),
  "chart-axes": deck([chart("line", { x_axis_title: "Quarter", y_axis_title: "USD", y_axis_min: 0, y_axis_max: 40,
    y_axis_major_unit: 10, x_axis_major_gridlines: true, y_axis_major_gridlines: false, show_legend: false })]),
  "chart-point-colors": deck([chart("pie", { datasets: [{ name: "Share", values: [40, 30, 20, 10],
    point_colors: ["#3B82F6", "#EF4444", "#10B981", "#F59E0B"] }] })]),
  "chart-doughnut-hole": deck([chart("doughnut", { hole_size: 70 })]),
  "chart-smooth-markers": deck([chart("line", { datasets: [{ name: "S", values: [1, 3, 2, 4], color: "#3B82F6",
    smooth: true, show_markers: true, marker_size: 8 }] })]),
  // --- slide level ---
  "slide-background-notes": deck([textbox([para("with notes")])], {
    background: { color: "#0F172A", opacity: 1 }, note: "Speaker note line one.\nLine two." }),
  "slide-background-gradient": deck([], { background: { color: "#000000", opacity: 1,
    gradient: { angle: 135, stops: [{ position: 0, color: "#3B82F6" }, { position: 100, color: "#111827" }] } } }),
  // --- added in phase 3 (presenton-pptx): behaviours the first corpus left open ---
  "naming-mixed": { name: "probe", slides: [
    { shapes: [
      textbox([para("first")]),
      autoshape({ fill: { color: "#FFFFFF", opacity: 1 }, shadow: { radius: 4, offset: 2, color: "#000000", opacity: 0.2, angle: 90 } }),
      { shape_type: "connector", position: pos(100, 300, 600, 0), thickness: 2, color: "#111827", opacity: 1 },
      { shape_type: "connector", position: pos(100, 320, 600, 0), thickness: 2, color: "#111827", opacity: 0.5 },
      picture(),
      picture({ opacity: 0.5 }),
      picture({ position: pos(100, 100, 96, 96), picture: { is_network: false, path: SVG, svg_color: "#3B82F6" } }),
      { shape_type: "table", position: pos(80, 80, 600, 160), rows: 1, cols: 1, cells: [cell(0, 0, "t")] },
      chart("bar"),
      autoshape({ fill: { color: "#3B82F6", opacity: 1 } }),
    ] },
    { shapes: [
      textbox([para("second")]),
      { shape_type: "table", position: pos(80, 80, 600, 160), rows: 1, cols: 1, cells: [cell(0, 0, "t")] },
      chart("line"),
      picture(),
      autoshape({ fill: { color: "#FFFFFF", opacity: 1 }, shadow: { radius: 4, offset: 2, color: "#000000", opacity: 0.2, angle: 90 } }),
    ], note: "only the second slide has a note" },
  ] },
  "naming-pictures": { name: "probe", slides: [{ shapes: [
    picture({ position: pos(100, 100, 96, 96), picture: { is_network: false, path: SVG, svg_color: "#3B82F6" } }),
    picture(), picture({ position: pos(300, 100, 96, 96), picture: { is_network: false, path: SVG, svg_color: "#3B82F6" } }),
    picture({ opacity: 0.5 }), picture(),
  ] }, { shapes: [picture({ position: pos(500, 100, 96, 96), picture: { is_network: false, path: SVG, svg_color: "#3B82F6" } }), picture({ rotation: 10 })] }] },
  "naming-connectors": { name: "probe", slides: [{ shapes: [
    textbox([para("t")]),
    { shape_type: "connector", position: pos(100, 300, 600, 0), thickness: 2, color: "#111827", opacity: 1 },
    { shape_type: "connector", position: pos(100, 320, 600, 0), thickness: 2, color: "#111827", opacity: 0.5 },
    { shape_type: "connector", position: pos(100, 340, 600, 0), thickness: 2, color: "#111827", opacity: 1 },
    autoshape({ fill: { color: "#3B82F6", opacity: 1 } }),
    { shape_type: "connector", position: pos(100, 360, 600, 0), thickness: 2, color: "#111827", opacity: 0.5 },
    { shape_type: "connector", position: pos(100, 380, 0, 100), thickness: 2, color: "#111827", opacity: 1, rotation: 30 },
  ] }, { shapes: [
    { shape_type: "connector", position: pos(100, 300, 600, 0), thickness: 2, color: "#111827", opacity: 1 },
    autoshape({ fill: { color: "#3B82F6", opacity: 0.5 } }),
    autoshape({ stroke: { color: "#111827", thickness: 2, opacity: 0.5 } }),
    textbox([para("t")], { stroke: { color: "#111827", thickness: 2, opacity: 0.5 } }),
  ] }] },
  "picture-svg-fallback": deck([picture({ position: pos(100, 100, 96, 96), picture: { is_network: false, path: IMG, svg_fallback_path: SVG, svg_color: "#EF4444" } })]),
  "picture-default-aspect": deck([picture({ position: pos(100, 100, 480, 160) })]),
  "picture-raster-cover": deck([picture({ position: pos(100, 100, 480, 160), border_radius: [16, 16, 16, 16], object_fit: { fit: "cover" } })]),
  "picture-jpeg": deck([picture({ picture: { is_network: false, path: JPG } })]),
  "picture-missing": deck([picture({ picture: { is_network: false, path: "/nonexistent/missing.png" } })]),
  "picture-svg-nocolor": deck([picture({ position: pos(100, 100, 96, 96), picture: { is_network: false, path: SVG } })]),
  "picture-svg-fill": deck([picture({ position: pos(100, 100, 96, 96), picture: { is_network: false, path: SVG_FILL, svg_color: "#10B981" } })]),
  "picture-svg-duotone": deck([picture({ position: pos(100, 100, 96, 96), picture: { is_network: false, path: SVG_DUOTONE, svg_color: "#10B981" } })]),
  "picture-svg-regular": deck([picture({ position: pos(100, 100, 192, 96), picture: { is_network: false, path: SVG_REGULAR, svg_color: "#111827" } })]),
  "text-font-inherit": deck([textbox([
    { font: font({ size: 32, color: "#EF4444" }), text_runs: [{ text: "para font" }, { text: " run font", font: font({ font_weight: 700 }) }] },
    { text: "no font at all" },
    { text_runs: [] },
    { font: font({ size: 16 }), text: "plain text with para font", letter_spacing: 2, line_height: 30 },
  ])]),
  "text-newlines": deck([textbox([para("line one\nline two"), { text: "plain\nfield", font: font() },
    { text_runs: [{ text: "a\n", font: font() }, { text: "b\tc", font: font({ font_weight: 700 }) }] }])]),
  "text-empty-paragraphs": deck([textbox([])]),
  "autoshape-text-options": deck([autoshape({ fill: { color: "#3B82F6", opacity: 1 }, text_wrap: false, vertical_alignment: 3,
    margin: { top: 4, bottom: 6, left: 8, right: 10 }, paragraphs: [para("opts", { alignment: 2 })] })]),
  "slide-background-opacity": deck([], { background: { color: "#3B82F6", opacity: 0.5 } }),
  "deck-shapes": { name: "probe", shapes: [textbox([para("deck level")])], slides: [{ shapes: [textbox([para("slide 1")], { position: pos(40, 300, 600, 120) })] }, { shapes: [] }] },
  "chart-default-colors": deck([chart("bar", { datasets: [1, 2, 3, 4, 5, 6, 7, 8, 9].map((n) => ({ name: `S${n}`, values: [n, n + 1, n + 2, n + 3] })) })]),
  "chart-legend-positions": deck(["top", "left", "right", "center"].map((p, i) => chart("bar", {
    position: pos(20 + (i % 2) * 620, 20 + Math.floor(i / 2) * 350, 600, 330), legend_position: p }))),
  "chart-styling": deck([chart("bar", { title_color: "#EF4444", legend_color: "#10B981", background_color: "#F3F4F6",
    x_axis_label_color: "#111827", y_axis_label_color: "#3B82F6", x_axis_labels_visible: false, y_axis_visible: false,
    bar_gap_width: 40, datasets: [{ name: "Revenue", values: [10, null, 15, 30], color: "#3B82F6", color_opacity: 0.5, border_width: 3,
      hide_legend_entry: true, data_label_show_percentage: true, data_label_show_category_name: true, data_label_position: "inside" }] })]),
  "chart-transparent-notitle": deck([chart("line", { title: undefined, transparent_background: true,
    datasets: [{ name: "A", values: [1, 2, 3, 4], color: "#3B82F6", show_markers: false, border_width: 4 }] })]),
  "chart-pie-labels": deck([chart("pie", { datasets: [{ name: "Share", values: [40, 30, 20, 10],
    data_label_show_value: true, data_label_show_percentage: true, data_label_texts: ["a", null, "c", "d"] }] })]),
  "multi-slide": { name: "probe", slides: [1, 2, 3].map((n) => ({ shapes: [textbox([para(`slide ${n}`)])], note: `note ${n}` })) },
};

let ok = 0, failed = 0;
const only = args.only ? new Set(args.only.split(",")) : null;
const self = fileURLToPath(import.meta.url);
for (const [name, data] of Object.entries(probes)) {
  if (only && !only.has(name)) continue;
  await fs.writeFile(path.join(out, `${name}.input.json`), JSON.stringify(data, null, 1) + "\n");
  try {
    execFileSync(process.execPath, [self, "--export-core", args["export-core"], "--assets", args.assets, "--out", out, "--run-one", name],
      { stdio: ["ignore", "ignore", "pipe"] });
    await fs.rm(path.join(out, `${name}.error.txt`), { force: true });
    ok++;
  } catch (e) {
    const msg = String(e?.stderr ?? e?.message ?? e).split("\n").find((l) => /Error/.test(l)) ?? String(e?.message ?? e);
    await fs.writeFile(path.join(out, `${name}.error.txt`), msg.trim() + "\n");
    failed++;
  }
}
console.log(`probes: ${ok} ok, ${failed} rejected`);
