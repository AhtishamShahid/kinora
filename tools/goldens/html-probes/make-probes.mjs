#!/usr/bin/env node
// Writes the HTML probe corpus goldens/pptx/html-probes/*.html: one feature per probe,
// each a deck following the export DOM contract. Record outputs with record.mjs.
//
// Usage: node tools/goldens/html-probes/make-probes.mjs [--out goldens/pptx/html-probes]
import fs from "node:fs/promises";
import path from "node:path";
import { parseArgs } from "node:util";

const { values: args } = parseArgs({ options: { out: { type: "string", default: "goldens/pptx/html-probes" } } });
const IMG = "/static/images/replaceable_template_image.png";
const JPG = "/static/images/placeholder.jpg";
const ICON = "/static/icons/bold/chart-bar-bold.svg";
const CHART = "/static/vendor/chart-4.5.1.umd.min.js";
const DATALABELS = "/static/vendor/chartjs-plugin-datalabels-2.2.0.min.js";

const abs = (l, t, w, h, extra = "") => `position:absolute;left:${l}px;top:${t}px;${w != null ? `width:${w}px;` : ""}${h != null ? `height:${h}px;` : ""}${extra}`;
const div = (style, inner = "") => `<div style="${style}">${inner}</div>`;
const p = (style, inner) => `<p style="margin:0;${style}">${inner}</p>`;

function deck(slides, { head = "", note = "note", bodyStyle = "", tail = "" } = {}) {
  const slideHtml = slides.map((s, i) => {
    const o = typeof s === "string" ? { html: s } : s;
    const n = o.note === undefined ? (i === 0 ? note : `note ${i + 1}`) : o.note;
    const noteAttr = n === null ? "" : ` data-speaker-note="${n}"`;
    return `<div class="main-slide"${noteAttr} style="position:relative;width:1280px;height:720px;overflow:hidden;background:#ffffff;${o.style ?? ""}">\n${o.html}\n</div>`;
  }).join("\n");
  return `<!doctype html><html><head><meta charset="utf-8"><style>body{margin:0;font-family:Arial;${bodyStyle}}</style>${head}</head><body>\n<div id="presentation-slides-wrapper">\n${slideHtml}\n</div>${tail}</body></html>\n`;
}

const chartScript = (id, config) => `<script>new Chart(document.getElementById(${JSON.stringify(id)}), ${JSON.stringify(config)});</script>`;
const chartHead = `<script src="${CHART}"></script>`;

const P = {};

// ---- boxes ------------------------------------------------------------------
P["box-bg"] = deck([[
  div(abs(10, 10, 100, 50, "background:#ff0000")),
  div(abs(150, 10, 100, 50, "background:rgba(0,128,255,0.5)")),
  div(abs(300, 10, 100, 50, "background:#00ff00;opacity:0.4")),
  div(abs(450, 10, 100, 50, "background:transparent")),
  div(abs(600, 10, 120.5, 50.25, "background:#123456")),
  div(abs(10, 100, 0, 50, "background:#ff00ff")),
  div(abs(150, 100, 100, 50, "background-color:#333;visibility:hidden")),
].join("\n")]);
P["box-border"] = deck([[
  div(abs(10, 10, 100, 50, "border:2px solid #0000ff")),
  div(abs(150, 10, 100, 50, "border:4px solid rgba(255,0,0,0.5);background:#eee")),
  div(abs(300, 10, 100, 50, "border-bottom:3px solid #000")),
  div(abs(450, 10, 100, 50, "border-left:5px solid #f00;background:#fafafa")),
  div(abs(600, 10, 100, 50, "border:2px dashed #333")),
  div(abs(750, 10, 100, 50, "border:2px dotted #333")),
  div(abs(900, 10, 100, 50, "box-sizing:border-box;border:6px solid #090")),
  div(abs(10, 100, 100, 50, "border-top:2px solid #f00;border-bottom:2px solid #00f")),
  div(abs(150, 100, 100, 50, "outline:3px solid #f0f")),
].join("\n")]);
P["box-radius"] = deck([[
  div(abs(10, 10, 100, 50, "background:#0f0;border-radius:12px")),
  div(abs(150, 10, 200, 100, "background:#0f0;border-radius:12px")),
  div(abs(400, 10, 100, 100, "background:#00f;border-radius:50%")),
  div(abs(550, 10, 200, 100, "background:#00f;border-radius:50%")),
  div(abs(800, 10, 100, 50, "background:#f00;border-radius:999px")),
  div(abs(10, 200, 100, 50, "background:#f00;border-radius:12px 0 0 12px")),
  div(abs(150, 200, 100, 50, "background:#f00;border-radius:4px 8px 12px 16px")),
  div(abs(300, 200, 100, 50, "border:2px solid #000;border-radius:10px")),
  div(abs(450, 200, 100, 50, "background:#f00;border-radius:2px")),
].join("\n")]);
P["box-shadow"] = deck([[
  div(abs(40, 40, 200, 100, "background:#fff;box-shadow:0 4px 12px rgba(0,0,0,0.25)")),
  div(abs(300, 40, 200, 100, "background:#fff;box-shadow:5px 5px 0 #f00")),
  div(abs(560, 40, 200, 100, "background:#fff;box-shadow:0 0 20px 5px rgba(0,0,255,0.5)")),
  div(abs(820, 40, 200, 100, "background:#fff;box-shadow:inset 0 2px 4px rgba(0,0,0,0.3)")),
  div(abs(40, 240, 200, 100, "background:#fff;border-radius:16px;box-shadow:0 10px 30px rgba(0,0,0,0.2)")),
  div(abs(300, 240, 200, 100, "background:#fff;box-shadow:0 1px 2px rgba(0,0,0,.1), 0 8px 16px rgba(0,0,0,.2)")),
].join("\n")]);
P["box-gradient"] = deck([[
  div(abs(10, 10, 200, 100, "background:linear-gradient(90deg,#ff0000,#0000ff)")),
  div(abs(250, 10, 200, 100, "background:linear-gradient(180deg,#ff0000 0%,#00ff00 50%,#0000ff 100%)")),
  div(abs(490, 10, 200, 100, "background:linear-gradient(45deg,rgba(255,0,0,0.5),transparent)")),
  div(abs(730, 10, 200, 100, "background:linear-gradient(to right, #111, #eee)")),
  div(abs(10, 200, 200, 100, "background:radial-gradient(circle,#ff0,#f0f)")),
  div(abs(250, 200, 200, 100, "background:radial-gradient(ellipse at top left,#0ff,#00f)")),
  div(abs(490, 200, 200, 100, "background-image:linear-gradient(135deg,#667eea 0%,#764ba2 100%);border-radius:12px")),
  div(abs(730, 200, 200, 100, "background:#ccc linear-gradient(90deg,rgba(0,0,0,.5),rgba(0,0,0,0))")),
].join("\n")]);
P["box-bg-image"] = deck([[
  div(abs(10, 10, 300, 200, `background-image:url(${IMG});background-size:cover;background-position:center`)),
  div(abs(350, 10, 300, 200, `background:url(${JPG}) no-repeat center/contain`)),
  div(abs(700, 10, 300, 200, `background:url(${IMG}) center/cover;border-radius:20px`)),
].join("\n")]);
P["box-transform"] = deck([[
  div(abs(100, 100, 200, 100, "background:#f00;transform:rotate(30deg)")),
  div(abs(400, 100, 200, 100, "background:#0f0;transform:rotate(-90deg)")),
  div(abs(700, 100, 200, 100, "background:#00f;transform:scale(1.5)")),
  div(abs(100, 400, 200, 100, "background:#ff0;transform:translate(20px,10px)")),
  div(abs(400, 400, 200, 100, "background:#0ff;transform:skewX(20deg)")),
  div(abs(700, 400, 200, 100, "background:#f0f;transform:scaleX(-1)")),
  div(abs(1000, 400, 200, 100, "background:#999;rotate:45deg")),
].join("\n")]);
P["box-nesting"] = deck([[
  div(abs(10, 10, 600, 400, "background:#eee"),
    div(abs(20, 20, 200, 100, "background:#f00"), div(abs(10, 10, 50, 50, "background:#00f"))) +
    div("margin:150px 0 0 20px;width:300px;height:80px;background:#0f0") +
    div("margin:10px 0 0 20px;width:300px;height:40px;background:#090;padding:10px")),
  div(abs(700, 10, 300, 300, "background:#ccc;display:flex;gap:10px;padding:20px;align-items:center"),
    div("width:50px;height:50px;background:#f00") + div("flex:1;height:80px;background:#00f")),
].join("\n")]);
P["box-zindex"] = deck([[
  div(abs(10, 10, 200, 200, "background:#f00;z-index:3")),
  div(abs(60, 60, 200, 200, "background:#0f0;z-index:1")),
  div(abs(110, 110, 200, 200, "background:#00f;z-index:2")),
  div(abs(400, 10, 200, 200, "background:#ff0;position:absolute"), div(abs(20, 20, 50, 50, "background:#000;z-index:-1"))),
  div("position:relative;left:700px;top:10px;width:100px;height:100px;background:#f0f"),
].join("\n")]);
P["box-overflow"] = deck([[
  div(abs(10, 10, 200, 100, "background:#eee;overflow:hidden"), div(abs(150, 50, 200, 200, "background:#f00"))),
  div(abs(300, 10, 200, 100, "background:#eee"), div(abs(150, 50, 200, 200, "background:#00f"))),
  div(abs(1200, 600, 200, 200, "background:#0f0")),
  div(abs(-50, 650, 100, 100, "background:#f0f")),
].join("\n")]);
P["slide-background"] = deck([
  { html: div(abs(10, 10, 100, 100, "background:#f00")), style: "background:#123456" },
  { html: div(abs(10, 10, 100, 100, "background:#f00")), style: "background:linear-gradient(90deg,#fff,#000)" },
  { html: div(abs(10, 10, 100, 100, "background:#f00")), style: `background:url(${IMG}) center/cover` },
  { html: div(abs(0, 0, 1280, 720, "background:#abcdef")), style: "background:transparent" },
  { html: p(abs(10, 10, 300, null, "font-size:20px"), "Transparent slide"), style: "background:rgba(0,0,0,0)" },
]);

// ---- text -------------------------------------------------------------------
P["text-basic"] = deck([[
  p(abs(10, 10, 600, null, "font-size:24px;line-height:30px;color:#333"), "Single line text"),
  p(abs(10, 100, 200, null, "font-size:24px;line-height:30px;color:#333"), "This text wraps across several lines in a narrow box"),
  div(abs(700, 100, 300, 200, "display:flex;align-items:center;justify-content:center;background:#eee"), `<span style="font-size:20px;font-weight:700">Centered</span>`),
  div(abs(10, 300, 400, 100, "font-size:18px"), "Text directly in a div"),
  `<span style="${abs(10, 400, null, null, "font-size:18px")}">Absolute span</span>`,
  div(abs(10, 450, 400, 60, "font-size:18px;background:#fde;padding:10px"), "Text in a box with a background"),
  div(abs(500, 450, 400, 100, "font-size:18px;border:2px solid #333;padding:8px 16px"), "Bordered text box"),
].join("\n")]);
P["text-align"] = deck([[
  p(abs(10, 10, 600, null, "font-size:20px;text-align:left;background:#eee"), "Left aligned"),
  p(abs(10, 60, 600, null, "font-size:20px;text-align:center;background:#eee"), "Center aligned"),
  p(abs(10, 110, 600, null, "font-size:20px;text-align:right;background:#eee"), "Right aligned"),
  p(abs(10, 160, 300, null, "font-size:20px;text-align:justify"), "Justified text that wraps over a few lines so the justification shows"),
  p(abs(700, 10, 400, null, "font-size:20px;text-align:center"), "Centered text that is long enough to wrap onto two lines"),
  p(abs(700, 160, 400, null, "font-size:20px;text-align:end"), "End aligned"),
  p(abs(700, 220, 400, null, "font-size:20px;text-align:right"), "Right aligned text that is long enough to wrap onto two lines"),
].join("\n")]);
P["text-style"] = deck([[
  p(abs(10, 10, 800, null, "font-size:20px;font-weight:700"), "Bold 700"),
  p(abs(10, 50, 800, null, "font-size:20px;font-weight:600"), "Semibold 600"),
  p(abs(10, 90, 800, null, "font-size:20px;font-weight:500"), "Medium 500"),
  p(abs(10, 130, 800, null, "font-size:20px;font-weight:300"), "Light 300"),
  p(abs(10, 170, 800, null, "font-size:20px;font-style:italic"), "Italic"),
  p(abs(10, 210, 800, null, "font-size:20px;text-decoration:underline"), "Underline"),
  p(abs(10, 250, 800, null, "font-size:20px;text-decoration:line-through"), "Strike"),
  p(abs(10, 290, 800, null, "font-size:20px;text-decoration:underline;text-decoration-color:#f00"), "Red underline"),
  p(abs(10, 330, 800, null, "font-size:20px;color:rgba(255,0,0,0.5)"), "Half red"),
  p(abs(10, 370, 800, null, "font-size:20px;opacity:0.5"), "Opacity half"),
  p(abs(10, 410, 800, null, "font-size:20px;text-transform:uppercase"), "Uppercase transform"),
  p(abs(10, 450, 800, null, "font-size:20px;text-transform:capitalize"), "capitalize this text"),
  p(abs(10, 490, 800, null, "font-size:20px;font-weight:900"), "Black 900"),
  p(abs(10, 530, 800, null, "font-size:20px;text-shadow:1px 1px 2px #000"), "Shadowed"),
  p(abs(10, 570, 800, null, "font-size:20px;font-variant:small-caps"), "Small caps"),
].join("\n")]);
P["text-size"] = deck([[
  p(abs(10, 10, 800, null, "font-size:8px"), "Size 8"),
  p(abs(10, 40, 800, null, "font-size:13px"), "Size 13"),
  p(abs(10, 70, 800, null, "font-size:15.5px"), "Size 15.5"),
  p(abs(10, 110, 800, null, "font-size:33.33px"), "Size 33.33"),
  p(abs(10, 170, 800, null, "font-size:75.56px"), "Size 75.56"),
  p(abs(10, 300, 800, null, "font-size:2em"), "Size 2em"),
  `<h1 style="${abs(10, 400, 800, null)}">Heading one default</h1>`,
  `<h2 style="${abs(10, 500, 800, null)}">Heading two default</h2>`,
].join("\n")]);
P["text-spacing"] = deck([[
  p(abs(10, 10, 800, null, "font-size:20px;letter-spacing:4px"), "Letter spaced 4px"),
  p(abs(10, 60, 800, null, "font-size:20px;letter-spacing:-1px"), "Letter spaced -1px"),
  p(abs(10, 110, 800, null, "font-size:20px;letter-spacing:0.1em"), "Letter spaced 0.1em"),
  p(abs(10, 160, 800, null, "font-size:20px;word-spacing:10px"), "Word spaced text"),
  p(abs(10, 210, 300, null, "font-size:20px;line-height:1.5"), "Line height one point five wrapping text"),
  p(abs(400, 210, 300, null, "font-size:20px;line-height:40px"), "Line height forty px wrapping text"),
  p(abs(800, 210, 300, null, "font-size:20px;line-height:normal"), "Line height normal wrapping text"),
  p(abs(10, 400, 300, null, "font-size:20px;line-height:0.9"), "Line height 0.9 wrapping text"),
  p(abs(400, 400, 300, null, "font-size:20px;text-indent:30px"), "Indented first line that wraps over lines"),
].join("\n")]);
P["text-runs"] = deck([[
  p(abs(10, 10, 800, null, "font-size:20px"), "Plain <b>bold</b> and <i>italic</i> and <span style=\"color:#f00\">red</span> end"),
  p(abs(10, 60, 300, null, "font-size:20px"), "Wrapping <strong>strong words in</strong> a narrow box with <em>emphasis</em> here"),
  p(abs(10, 200, 800, null, "font-size:20px"), "Size <span style=\"font-size:30px\">bigger</span> back"),
  p(abs(10, 260, 800, null, "font-size:20px"), "Font <span style=\"font-family:'Courier New'\">mono</span> back"),
  p(abs(10, 320, 800, null, "font-size:20px"), "<span>Only</span> <span>spans</span> <span>here</span>"),
  p(abs(10, 380, 800, null, "font-size:20px"), "Link <a href=\"#\">anchor</a> text"),
  p(abs(10, 440, 800, null, "font-size:20px"), "Sup x<sup>2</sup> and sub H<sub>2</sub>O"),
  p(abs(10, 500, 800, null, "font-size:20px"), "Spaced <span style=\"letter-spacing:5px\">wide</span> run"),
  p(abs(10, 560, 800, null, "font-size:20px"), "Inline <span style=\"background:#ff0\">highlight</span> run"),
].join("\n")]);
P["text-breaks"] = deck([[
  p(abs(10, 10, 800, null, "font-size:20px"), "First line<br>Second line"),
  p(abs(10, 100, 800, null, "font-size:20px;white-space:pre-wrap"), "Pre-wrap line one\nline two\n\nafter blank"),
  p(abs(10, 250, 800, null, "font-size:20px;white-space:pre"), "Pre   keeps   spaces"),
  p(abs(10, 300, 800, null, "font-size:20px"), "Collapsed     spaces\n   and newlines"),
  p(abs(10, 350, 200, null, "font-size:20px;white-space:nowrap"), "No wrap text that overflows its box"),
  p(abs(10, 400, 800, null, "font-size:20px;white-space:pre-wrap"), "Trailing newline\n"),
  p(abs(10, 500, 150, null, "font-size:20px;overflow-wrap:anywhere"), "Averyveryverylongunbrokenword"),
  p(abs(500, 10, 300, null, "font-size:20px"), "Ends with break<br>"),
].join("\n")]);
P["text-blocks"] = deck([[
  div(abs(10, 10, 400, 300, "font-size:20px;background:#eef"), "<p style=\"margin:0\">Para one</p><p style=\"margin:10px 0 0\">Para two</p>"),
  div(abs(450, 10, 400, 300, "font-size:20px"), "Loose text <div>block child</div> more loose"),
  div(abs(10, 350, 400, 300, "font-size:20px;padding:20px;background:#efe"), "<h3 style=\"margin:0\">Title</h3><p style=\"margin:0\">Body text</p>"),
  div(abs(450, 350, 400, 300, "font-size:20px;display:flex;flex-direction:column;gap:12px"), "<span>Flex child one</span><span>Flex child two</span>"),
  div(abs(900, 10, 300, 300, "font-size:20px;display:flex;align-items:flex-end;background:#fee"), "Bottom aligned text"),
].join("\n")]);
P["text-fonts"] = deck([[
  p(abs(10, 10, 800, null, "font-size:20px;font-family:'Times New Roman'"), "Times New Roman"),
  p(abs(10, 60, 800, null, "font-size:20px;font-family:Helvetica, Arial, sans-serif"), "Helvetica stack"),
  p(abs(10, 110, 800, null, "font-size:20px;font-family:sans-serif"), "Generic sans"),
  p(abs(10, 160, 800, null, "font-size:20px;font-family:'Some Missing Font', Georgia, serif"), "Missing then Georgia"),
  p(abs(10, 210, 800, null, "font-size:20px;font-family:\"Courier New\", monospace"), "Courier New"),
  p(abs(10, 260, 800, null, "font-size:20px;font-family:Syne"), "Syne unloaded"),
  p(abs(10, 310, 800, null, "font-size:20px;font-family:Montserrat"), "Montserrat webfont"),
  p(abs(10, 360, 800, null, "font-size:20px;font-family:'Montserrat Bold'"), "Montserrat Bold alias"),
].join("\n")], { head: `<link rel="stylesheet" href="https://fonts.googleapis.com/css2?family=Montserrat:wght@400;700&display=swap"><style>@font-face{font-family:"Montserrat Bold";src:url("/vendor/fonts/sans_serif/montserrat/Montserrat%5Bwght%5D.ttf");font-weight:100 900}</style>` });
const FAMILIES = ["Inter", "DejaVu Sans", "Liberation Sans", "Noto Sans", "monospace", "serif", "sans-serif", "cursive", "system-ui",
  "'Missing', sans-serif", "'Missing', Arial", "'Missing'", "Arial", "Helvetica", "'Courier New'", "Georgia", "Verdana", "'Segoe UI'", "Roboto",
  "Montserrat", "'Montserrat Bold'", "'Montserrat', serif", "'Missing', Montserrat", "Calibri", "Carlito", "'Times New Roman', serif", "Times",
  "'Open Sans'", "Poppins", "inherit", "'Missing', monospace", "'Liberation Serif'", "'Missing', serif"];
P["text-font-resolution"] = deck([FAMILIES.map((f, i) =>
  p(abs(10 + 640 * (i % 2), 10 + 40 * Math.floor(i / 2), 600, null, `font-size:20px;font-family:${f.replace(/"/g, "'")}`), `Family ${i}: ${f.replace(/'/g, "")}`)).join("\n")],
  { head: `<link rel="stylesheet" href="https://fonts.googleapis.com/css2?family=Montserrat:wght@400;700&display=swap"><style>@font-face{font-family:"Montserrat Bold";src:url("/vendor/fonts/sans_serif/montserrat/Montserrat%5Bwght%5D.ttf");font-weight:100 900}</style>` });
P["text-gradient"] = deck([[
  p(abs(10, 10, 800, null, "font-size:40px;font-weight:700;background:linear-gradient(90deg,#f00,#00f);-webkit-background-clip:text;background-clip:text;color:transparent"), "Gradient text"),
  p(abs(10, 100, 800, null, "font-size:40px;-webkit-text-fill-color:#0a0;color:#f00"), "Fill color wins"),
  p(abs(10, 200, 800, null, "font-size:40px;-webkit-text-stroke:1px #000;color:#fff"), "Stroked"),
].join("\n")]);
P["text-transform"] = deck([[
  p(abs(100, 100, 300, null, "font-size:24px;transform:rotate(-15deg)"), "Rotated text"),
  p(abs(500, 100, 300, null, "font-size:24px;transform:rotate(90deg)"), "Vertical text"),
  div(abs(100, 400, 300, 100, "transform:rotate(10deg);background:#eee"), "<span style=\"font-size:20px\">Child of rotated</span>"),
  p(abs(700, 400, 300, null, "font-size:24px;writing-mode:vertical-rl"), "Writing mode"),
].join("\n")]);
P["text-lists"] = deck([[
  `<ul style="${abs(10, 10, 400, null, "margin:0;font-size:18px")}"><li>First</li><li>Second</li></ul>`,
  `<ol style="${abs(450, 10, 400, null, "margin:0;font-size:18px")}"><li>One</li><li>Two</li><li>Three</li></ol>`,
  `<ul style="${abs(10, 150, 400, null, "margin:0;font-size:18px")}"><li>Outer<ul><li>Inner a</li><li>Inner b</li></ul></li><li>Outer two</li></ul>`,
  `<ul style="${abs(450, 150, 400, null, "margin:0;font-size:18px;list-style:none;padding:0")}"><li>No marker</li><li>Second</li></ul>`,
  `<ul style="${abs(10, 350, 300, null, "margin:0;font-size:18px;color:#c00")}"><li>A long list item that wraps onto a second line</li><li>Short</li></ul>`,
  `<ol style="${abs(450, 350, 400, null, "margin:0;font-size:18px;list-style-type:lower-alpha")}"><li>Alpha</li><li>Beta</li></ol>`,
  `<ul style="${abs(850, 10, 400, null, "margin:0;font-size:18px;list-style-type:square")}"><li>Square</li><li>Marker</li></ul>`,
  `<ul style="${abs(850, 150, 400, null, "margin:0;font-size:18px;padding-left:20px")}"><li style="margin-bottom:12px">Spaced item</li><li>Next</li></ul>`,
  `<ul style="${abs(850, 350, 400, null, "margin:0;font-size:18px")}"><li><b>Bold</b> lead text</li></ul>`,
].join("\n")]);
P["text-pseudo"] = deck([[
  `<style>.dot::before{content:"";position:absolute;left:-20px;top:8px;width:10px;height:10px;background:#f00;border-radius:50%}.q::before{content:"\\201C";color:#00f}.after::after{content:" →"}</style>`,
  p(abs(40, 10, 600, null, "font-size:20px"), "<span class=\"dot\" style=\"position:relative\">Dot before</span>"),
  p(abs(40, 60, 600, null, "font-size:20px"), "<span class=\"q\">Quoted</span>"),
  p(abs(40, 110, 600, null, "font-size:20px"), "<span class=\"after\">Arrow after</span>"),
].join("\n")]);
P["text-table"] = deck([[
  `<table style="${abs(10, 10, 600, null, "border-collapse:collapse;font-size:16px")}"><tr><th style="border:1px solid #000;background:#eee;padding:4px">H1</th><th style="border:1px solid #000;padding:4px">H2</th></tr><tr><td style="border:1px solid #000;padding:4px">a</td><td style="border:1px solid #000;padding:4px;text-align:right">b</td></tr></table>`,
  `<table style="${abs(10, 200, 600, null, "font-size:16px")}"><tr><td colspan="2" style="background:#fee">Spanning</td></tr><tr><td>x</td><td>y</td></tr></table>`,
].join("\n")]);
P["text-math"] = deck([[
  p(abs(10, 10, 600, null, "font-size:20px"), "E = mc<sup>2</sup> inline"),
  `<div style="${abs(10, 100, 600, 100, "font-size:20px")}"><span class="presenton-math"><span class="katex"><span class="katex-html" aria-hidden="true"><span class="base"><span class="mord mathnormal">x</span></span></span></span></span></div>`,
].join("\n")]);
P["text-empty"] = deck([[
  p(abs(10, 10, 600, null, "font-size:20px"), ""),
  p(abs(10, 60, 600, null, "font-size:20px"), "   "),
  p(abs(10, 110, 600, null, "font-size:20px"), "&nbsp;"),
  div(abs(10, 160, 600, 40, "font-size:20px"), "<span></span>"),
  p(abs(10, 210, 600, null, "font-size:20px"), "Visible"),
].join("\n")]);
P["text-overflow"] = deck([[
  div(abs(10, 10, 200, 40, "font-size:20px;overflow:hidden"), "Overflowing text in a short box that is clipped"),
  div(abs(300, 10, 200, 40, "font-size:20px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis"), "Ellipsis text that is too long"),
  div(abs(600, 10, 200, 40, "font-size:20px"), "Overflowing text in a short box not clipped"),
].join("\n")]);
P["text-unicode"] = deck([[
  p(abs(10, 10, 800, null, "font-size:24px"), "Café — “quotes” • bullets ✓ €100"),
  p(abs(10, 60, 800, null, "font-size:24px"), "日本語のテキスト"),
  p(abs(10, 110, 800, null, "font-size:24px;direction:rtl"), "مرحبا بالعالم"),
  p(abs(10, 160, 800, null, "font-size:24px"), "Emoji 🚀 rocket"),
  p(abs(10, 210, 800, null, "font-size:24px"), "Tab\there &amp; &lt;tag&gt;"),
].join("\n")]);

// ---- images -----------------------------------------------------------------
P["img-basic"] = deck([[
  `<img src="${IMG}" style="${abs(10, 10, 300, 200)}">`,
  `<img src="${JPG}" style="${abs(350, 10, 300, 200)}">`,
  `<img src="${IMG}" style="${abs(700, 10, 300, 200, "object-fit:cover")}">`,
  `<img src="${IMG}" style="${abs(10, 300, 300, 200, "object-fit:contain")}">`,
  `<img src="${IMG}" style="${abs(350, 300, 300, 100, "object-fit:cover;object-position:0% 0%")}">`,
  `<img src="${IMG}" style="${abs(700, 300, 300, 100, "object-fit:none")}">`,
  `<img src="${IMG}" style="${abs(1050, 300, 100, 300, "object-fit:scale-down")}">`,
].join("\n")]);
P["img-styled"] = deck([[
  `<img src="${IMG}" style="${abs(10, 10, 300, 200, "object-fit:cover;border-radius:20px")}">`,
  `<img src="${IMG}" style="${abs(350, 10, 300, 200, "opacity:0.5")}">`,
  `<img src="${IMG}" style="${abs(700, 10, 300, 200, "border:4px solid #f00")}">`,
  `<img src="${IMG}" style="${abs(10, 300, 300, 200, "transform:rotate(15deg)")}">`,
  `<img src="${IMG}" style="${abs(350, 300, 300, 200, "transform:scaleX(-1)")}">`,
  `<img src="${IMG}" style="${abs(700, 300, 200, 200, "border-radius:50%;object-fit:cover")}">`,
  `<img src="${IMG}" style="${abs(950, 300, 200, 200, "filter:grayscale(1)")}">`,
  `<img src="${IMG}" style="${abs(950, 10, 200, 200, "box-shadow:0 4px 12px rgba(0,0,0,.3)")}">`,
  `<img src="${IMG}" style="${abs(10, 550, 200, 150, "clip-path:circle(50%)")}">`,
].join("\n")]);
P["img-wrapped"] = deck([[
  div(abs(10, 10, 300, 200, "overflow:hidden;border-radius:16px"), `<img src="${IMG}" style="width:100%;height:100%;object-fit:cover">`),
  div(abs(350, 10, 300, 200, "overflow:hidden"), `<img src="${IMG}" style="width:400px;height:300px;margin-left:-50px">`),
  div(abs(700, 10, 300, 200, "background:#eee;display:flex;align-items:center;justify-content:center"), `<img src="${IMG}" style="width:100px;height:100px">`),
].join("\n")]);
P["img-svg"] = deck([[
  `<img src="${ICON}" style="${abs(10, 10, 64, 64)}">`,
  `<img src="/static/icons/fill/chart-bar-fill.svg" style="${abs(100, 10, 64, 64)}">`,
  `<img src="/static/icons/duotone/chart-bar-duotone.svg" style="${abs(200, 10, 64, 64)}">`,
  `<img src="/static/icons/placeholder.svg" style="${abs(300, 10, 200, 100)}">`,
  `<img src="data:image/svg+xml;utf8,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 10 10'%3E%3Crect width='10' height='10' fill='%23f00'/%3E%3C/svg%3E" style="${abs(550, 10, 50, 50)}">`,
  `<img src="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==" style="${abs(650, 10, 50, 50)}">`,
  `<img src="/static/does-not-exist.png" style="${abs(750, 10, 50, 50)}">`,
].join("\n")]);

// ---- svg --------------------------------------------------------------------
P["svg-inline"] = deck([[
  `<svg style="${abs(10, 10, null, null)}" width="100" height="100" viewBox="0 0 100 100"><circle cx="50" cy="50" r="40" fill="#f80"/></svg>`,
  `<svg style="${abs(150, 10, null, null)}" width="100" height="100" viewBox="0 0 100 100"><path d="M10 10 L90 10 L50 90 Z" fill="#08f"/></svg>`,
  `<svg style="${abs(300, 10, null, null)}" width="100" height="100" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="2" stroke-linecap="round"><path d="M4 12h16M12 4v16"/></svg>`,
  `<svg style="${abs(450, 10, null, null, "color:#c0c")}" width="100" height="100" viewBox="0 0 100 100"><rect x="10" y="10" width="80" height="80" fill="currentColor"/></svg>`,
  `<svg style="${abs(600, 10, null, null)}" width="200" height="100" viewBox="0 0 100 100"><circle cx="50" cy="50" r="40" fill="#0a0"/></svg>`,
  `<svg style="${abs(850, 10, null, null)}" width="100" height="100" viewBox="0 0 100 100"><rect x="0" y="0" width="50" height="50" fill="#f00"/><circle cx="75" cy="75" r="20" fill="#00f"/></svg>`,
  `<svg style="${abs(10, 200, null, null)}" width="100" height="100" viewBox="0 0 100 100"><circle cx="50" cy="50" r="40" fill="#f00" opacity="0.5"/></svg>`,
  `<svg style="${abs(150, 200, null, null)}" width="100" height="100" viewBox="0 0 100 100"><defs><linearGradient id="g"><stop offset="0" stop-color="#f00"/><stop offset="1" stop-color="#00f"/></linearGradient></defs><rect width="100" height="100" fill="url(#g)"/></svg>`,
  `<svg style="${abs(300, 200, null, null)}" width="100" height="100" viewBox="0 0 100 100"><text x="10" y="50" font-size="20">SVG text</text></svg>`,
  `<svg style="${abs(450, 200, null, null)}" width="100" height="100"><line x1="0" y1="0" x2="100" y2="100" stroke="#000" stroke-width="4"/></svg>`,
  div(abs(600, 200, 100, 100, "color:#09c"), `<svg width="100%" height="100%" viewBox="0 0 24 24" fill="currentColor"><path d="M12 2L2 22h20z"/></svg>`),
  `<svg style="${abs(750, 200, null, null, "transform:rotate(45deg)")}" width="100" height="100" viewBox="0 0 100 100"><rect x="20" y="20" width="60" height="60" fill="#f60"/></svg>`,
].join("\n")]);

// ---- charts -----------------------------------------------------------------
const cv = (id, l, t, w, h) => div(abs(l, t, w, h), `<canvas id="${id}"></canvas>`);
const base = { animation: false, responsive: true, maintainAspectRatio: false };
P["chart-types"] = deck([[
  cv("c1", 10, 10, 400, 300), cv("c2", 440, 10, 400, 300), cv("c3", 870, 10, 400, 300),
  cv("c4", 10, 360, 400, 300), cv("c5", 440, 360, 400, 300), cv("c6", 870, 360, 400, 300),
].join("\n")], { head: chartHead, tail: [
  chartScript("c1", { type: "bar", data: { labels: ["A", "B", "C"], datasets: [{ label: "S1", data: [1, 2, 3], backgroundColor: "#7C3AED" }, { label: "S2", data: [3, 2, 1], backgroundColor: "#06B6D4" }] }, options: base }),
  chartScript("c2", { type: "line", data: { labels: ["Q1", "Q2", "Q3", "Q4"], datasets: [{ label: "Rev", data: [10, 15, 12, 20], borderColor: "#F97316", tension: 0.4 }] }, options: base }),
  chartScript("c3", { type: "pie", data: { labels: ["X", "Y", "Z"], datasets: [{ data: [30, 50, 20], backgroundColor: ["#EC4899", "#22C55E", "#EAB308"] }] }, options: base }),
  chartScript("c4", { type: "doughnut", data: { labels: ["X", "Y"], datasets: [{ data: [70, 30], backgroundColor: ["#3B82F6", "#A855F7"] }] }, options: { ...base, cutout: "60%" } }),
  chartScript("c5", { type: "bar", data: { labels: ["A", "B"], datasets: [{ label: "H", data: [5, 8], backgroundColor: "#22C55E" }] }, options: { ...base, indexAxis: "y" } }),
  chartScript("c6", { type: "radar", data: { labels: ["a", "b", "c", "d", "e"], datasets: [{ label: "R", data: [1, 3, 2, 4, 3], borderColor: "#7C3AED", backgroundColor: "rgba(124,58,237,0.2)" }] }, options: base }),
].join("") });
P["chart-more"] = deck([[
  cv("d1", 10, 10, 400, 300), cv("d2", 440, 10, 400, 300), cv("d3", 870, 10, 400, 300),
  cv("d4", 10, 360, 400, 300), cv("d5", 440, 360, 400, 300),
].join("\n")], { head: chartHead + `<script src="${DATALABELS}"></script>`, tail: [
  chartScript("d1", { type: "bar", data: { labels: ["A", "B", "C"], datasets: [{ label: "S1", data: [1, 2, 3] }, { label: "S2", data: [2, 2, 2] }] }, options: { ...base, scales: { x: { stacked: true }, y: { stacked: true } } } }),
  chartScript("d2", { type: "line", data: { labels: ["a", "b", "c"], datasets: [{ label: "Area", data: [3, 1, 2], fill: true, backgroundColor: "rgba(6,182,212,0.3)", borderColor: "#06B6D4" }] }, options: base }),
  chartScript("d3", { type: "scatter", data: { datasets: [{ label: "Pts", data: [{ x: 1, y: 2 }, { x: 2, y: 3 }, { x: 4, y: 1 }], backgroundColor: "#F97316" }] }, options: base }),
  chartScript("d4", { type: "bubble", data: { datasets: [{ label: "B", data: [{ x: 1, y: 2, r: 5 }, { x: 3, y: 1, r: 10 }], backgroundColor: "#EC4899" }] }, options: base }),
  chartScript("d5", { type: "polarArea", data: { labels: ["p", "q", "r"], datasets: [{ data: [3, 5, 2], backgroundColor: ["#f00", "#0f0", "#00f"] }] }, options: base }),
].join("") });

// ---- notes and decks --------------------------------------------------------
P["notes"] = deck([
  { html: p(abs(10, 10, 300, null, "font-size:20px"), "Slide one"), note: "First note" },
  { html: p(abs(10, 10, 300, null, "font-size:20px"), "Slide two"), note: null },
  { html: p(abs(10, 10, 300, null, "font-size:20px"), "Slide three"), note: "Line one&#10;Line two" },
  { html: `<div data-speaker-note="Inner note">${p(abs(10, 10, 300, null, "font-size:20px"), "Inner annotated")}</div>`, note: null },
  { html: p(abs(10, 10, 300, null, "font-size:20px"), "Empty note"), note: "" },
]);
P["deck-host"] = `<!doctype html><html><head><meta charset="utf-8"><style>body{margin:0;font-family:Arial}.font-syne{font-family:Syne}</style></head><body>
<div id="presentation-slides-wrapper">
<div class="main-slide" data-speaker-note="host" style="width:1280px;height:720px;position:relative;overflow:hidden"><div class="slide-export-inner font-syne" style="width:1280px;height:720px">
${p(abs(10, 10, 600, null, "font-size:24px"), "Inherits Syne from the host")}
<div style="position:relative;width:1280px;height:720px;background:#f5f5f5">${p(abs(10, 100, 600, null, "font-size:24px;font-family:Arial"), "Explicit Arial")}</div>
</div></div>
</div></body></html>
`;
P["layout-flow"] = deck([[
  div("padding:40px;font-size:18px", "<h1 style=\"margin:0 0 20px\">Flow title</h1><p style=\"margin:0 0 10px\">Flow paragraph one with some text.</p><div style=\"display:grid;grid-template-columns:repeat(3,1fr);gap:20px\"><div style=\"background:#eee;padding:10px\">Cell 1</div><div style=\"background:#eee;padding:10px\">Cell 2</div><div style=\"background:#eee;padding:10px\">Cell 3</div></div>"),
].join("\n")]);

// ---- round 2: open questions -------------------------------------------------
P["ws-text"] = deck([[
  `<p style="${abs(10, 10, 600, null, "margin:0;font-size:20px")}">\n    Hello world\n    second source line\n  </p>`,
  p(abs(10, 100, 600, null, "font-size:20px"), "  lead and trail  "),
  p(abs(10, 150, 600, null, "font-size:20px"), "a <b> b </b> c"),
  `<div style="${abs(10, 200, 600, 40, "font-size:20px")}">\n  <span>x</span>\n  <span>y</span>\n</div>`,
  p(abs(10, 250, 600, null, "font-size:20px"), "a&nbsp;&nbsp;&nbsp;b"),
  p(abs(10, 300, 600, null, "font-size:20px;white-space:pre-line"), "pre   line\n   next"),
  p(abs(10, 400, 600, null, "font-size:20px"), "x\ty"),
  `<p style="${abs(10, 450, 600, null, "margin:0;font-size:20px")}">\n  <b>Bold lead</b>\n  then text\n</p>`,
  p(abs(10, 500, 200, null, "font-size:20px"), "wrapping   source  spaces that go over lines"),
].join("\n")]);
P["slide-bg-detect"] = deck([
  { html: div(abs(0, 0, 1280, 720, "background:#aabbcc")) + p(abs(10, 10, 300, null, "font-size:20px"), "A first child cover"), style: "background:transparent" },
  { html: p(abs(10, 10, 300, null, "font-size:20px"), "B text first") + div("position:relative;width:1280px;height:720px;background:#aabbcc"), style: "background:transparent" },
  { html: div("width:1280px;height:720px", div("width:1280px;height:720px;background:#aabbcc", p("padding:10px;font-size:20px", "C nested cover"))), style: "background:transparent" },
  { html: div(abs(0, 0, 1280, 720, "background:#aabbcc")) + p(abs(10, 10, 300, null, "font-size:20px"), "D root white"), style: "background:#ffffff" },
  { html: div(abs(0, 0, 1280, 720, "background:rgba(170,187,204,0.5)")) + p(abs(10, 10, 300, null, "font-size:20px"), "E translucent cover"), style: "background:transparent" },
  { html: div(abs(0, 0, 1280, 720, "background:linear-gradient(90deg,#fff,#000)")) + p(abs(10, 10, 300, null, "font-size:20px"), "F gradient cover"), style: "background:transparent" },
  { html: div(abs(0, 0, 1000, 720, "background:#aabbcc")) + p(abs(10, 10, 300, null, "font-size:20px"), "G partial cover"), style: "background:transparent" },
  { html: div("position:relative;width:1280px;height:720px;background:#FFFFFF;overflow:hidden", div(abs(100, 100, 200, 100, "background:#f00")) + p(abs(10, 10, 300, null, "font-size:20px"), "H template-like")), style: "" },
  { html: div(abs(0, 0, 1280, 720, "background:#aabbcc;border-radius:20px")), style: "background:transparent" },
  { html: div(abs(0, 0, 1280, 720, "background:#aabbcc")) + div(abs(0, 0, 1280, 720, "background:#ccbbaa")), style: "background:transparent" },
]);
P["raster-children"] = deck([[
  div(abs(10, 10, 300, 150, "background:linear-gradient(90deg,rgba(255,0,0,.5),transparent);font-size:20px"), "Text in alpha gradient"),
  div(abs(350, 10, 300, 150, "background:#fff;box-shadow:inset 0 2px 4px #000;font-size:20px"), "Text in inset shadow"),
  div(abs(700, 10, 300, 150, "background:#eee;overflow:hidden"), div(abs(200, 50, 200, 50, "background:#f00;font-size:20px"), "Clipped text child")),
  div(abs(10, 300, 300, 150, "background:radial-gradient(ellipse at top left,#0ff,#00f)"), div(abs(20, 20, 100, 50, "background:#ff0"))),
  div(abs(1100, 600, 300, 150, "background:#0f0;font-size:20px"), "Off slide text"),
  div(abs(350, 300, 300, 150, "background:#eee;filter:blur(1px);font-size:20px"), "Filtered"),
  div(abs(700, 300, 300, 150, "background:#eee;opacity:0.5;font-size:20px"), "Half opaque box"),
  div(abs(10, 500, 300, 150, "background:#eee;opacity:0.5"), p(abs(10, 10, 200, null, "font-size:20px;color:#f00"), "Child of half")),
  div(abs(2000, 10, 100, 100, "background:#f0f")),
].join("\n")]);
P["list-offsets"] = deck([[
  `<ul style="${abs(100, 10, 400, null, "margin:0;font-size:24px")}"><li>Size 24</li></ul>`,
  `<ul style="${abs(100, 80, 400, null, "margin:0;font-size:12px")}"><li>Size 12</li></ul>`,
  `<ol start="3" style="${abs(600, 10, 400, null, "margin:0;font-size:18px")}"><li>Three</li><li>Four</li></ol>`,
  `<ul style="${abs(100, 150, 400, null, "margin:0;font-size:18px;line-height:30px")}"><li>Line height</li><li>Two</li></ul>`,
  `<ul style="${abs(600, 150, 400, null, "margin:0;font-size:18px")}"><li style="background:#ff0">Bg item</li><li>Plain</li></ul>`,
  `<div style="${abs(100, 300, 400, 200, "display:flex;flex-direction:column;font-size:18px")}"><ul style="margin:0"><li>In flex</li></ul></div>`,
  `<ul style="${abs(600, 300, 400, null, "margin:0;font-size:18px")}"><li><p style="margin:0">Para in li</p></li><li>Text <span style="color:#f00">red</span></li></ul>`,
  `<ul style="${abs(100, 500, 400, null, "margin:0;font-size:18px;text-align:center")}"><li>Centered</li></ul>`,
  `<ul style="${abs(600, 500, 400, null, "margin:0;font-size:18px;list-style-position:inside")}"><li>Inside marker</li></ul>`,
  `<ul style="${abs(100, 600, 400, null, "margin:0;font-size:18px;padding-left:0")}"><li>No padding</li></ul>`,
  `<ul style="${abs(600, 600, 400, null, "margin:0;font-size:18px;list-style-type:decimal")}"><li>Decimal ul</li></ul>`,
].join("\n")]);
P["text-rotate-angles"] = deck([[30, 45, 60, 89, 90, 135, 180, -45, -30, 5].map((a, i) =>
  p(abs(100 + 220 * (i % 5), 120 + 300 * Math.floor(i / 5), 160, null, `font-size:18px;transform:rotate(${a}deg)`), `Angle ${a}`)).join("\n")]);
P["box-rotate-angles"] = deck([[30, 45, 60, 89, 90, 135, 180, -45, 0.5, 360].map((a, i) =>
  div(abs(100 + 220 * (i % 5), 120 + 300 * Math.floor(i / 5), 160, 60, `background:#39f;transform:rotate(${a}deg)`))).join("\n")]);
P["inline-block"] = deck([[
  p(abs(10, 10, 800, null, "font-size:20px"), "Before <span style=\"display:inline-block\">inline block</span> after"),
  p(abs(10, 60, 800, null, "font-size:20px"), "Badge <span style=\"display:inline-block;background:#def;padding:2px 8px;border-radius:4px\">NEW</span> text"),
  p(abs(10, 110, 800, null, "font-size:20px"), "Inline <span style=\"border:1px solid #f00\">bordered</span> run"),
  div(abs(10, 160, 800, 40, "font-size:20px"), "<span style=\"display:inline-flex;align-items:center\">inline flex</span> tail"),
  p(abs(10, 210, 800, null, "font-size:20px"), "Inline <span style=\"background:#ff0;font-weight:700\">bold highlight</span> end"),
  p(abs(10, 260, 800, null, "font-size:20px"), "<span style=\"background:#ff0\">Whole highlight</span>"),
  p(abs(10, 310, 800, null, "font-size:20px"), "img <img src=\"/static/icons/bold/chart-bar-bold.svg\" style=\"width:20px;height:20px\"> inline"),
].join("\n")]);
P["opacity"] = deck([[
  div(abs(10, 10, 200, 100, "background:#f00;opacity:0.5")),
  div(abs(250, 10, 200, 100, "opacity:0.5"), div("width:100px;height:50px;background:#00f")),
  div(abs(500, 10, 200, 100, "background:rgba(255,0,0,0.5);opacity:0.5")),
  p(abs(10, 200, 400, null, "font-size:20px;opacity:0.3;background:#0f0"), "Text box opacity"),
  p(abs(500, 200, 400, null, "font-size:20px;color:rgba(0,0,255,0.5);background:rgba(0,255,0,0.5)"), "Alpha colours"),
  div(abs(10, 300, 200, 100, "background:#f00;border:4px solid rgba(0,0,0,0.5);opacity:0.5")),
  div(abs(250, 300, 200, 100, "background:#fff;opacity:0.5;box-shadow:0 4px 8px rgba(0,0,0,.5)")),
  div(abs(500, 300, 200, 100, "background:#f00;opacity:0")),
].join("\n")]);
P["text-anchor"] = deck([[
  div(abs(10, 10, 300, 150, "display:flex;align-items:center;background:#eee;font-size:20px"), "Flex centered direct text"),
  div(abs(350, 10, 300, 150, "display:flex;align-items:center;justify-content:center;background:#eee;font-size:20px"), "Both centered"),
  div(abs(700, 10, 300, 150, "display:table-cell;vertical-align:middle;background:#eee;font-size:20px"), "Table cell middle"),
  div(abs(10, 200, 300, 150, "display:grid;place-items:center;background:#eee;font-size:20px"), "Grid centered"),
  div(abs(350, 200, 300, 150, "display:flex;flex-direction:column;justify-content:flex-end;background:#eee;font-size:20px"), "Column end"),
  div(abs(700, 200, 300, 150, "padding-top:50px;background:#eee;font-size:20px;box-sizing:border-box"), "Padded top"),
  div(abs(10, 400, 300, 150, "display:flex;align-items:center;justify-content:center;background:#eee;font-size:20px;text-align:center"), "Centered wrapping text in a flex box"),
].join("\n")]);
P["img-fit-position"] = deck([[
  `<img src="${IMG}" style="${abs(10, 10, 300, 100, "object-fit:cover;object-position:25% 75%")}">`,
  `<img src="${IMG}" style="${abs(350, 10, 300, 100, "object-fit:contain;object-position:right")}">`,
  `<img src="${IMG}" style="${abs(700, 10, 100, 300, "object-fit:cover;object-position:left bottom")}">`,
  `<img src="${IMG}" style="${abs(850, 10, 300, 100, "object-fit:cover;object-position:10px 20px")}">`,
  `<img src="${IMG}" style="${abs(10, 350, 300, 200, "object-fit:cover;border-radius:12px;object-position:0 0")}">`,
  `<img src="${IMG}" style="${abs(350, 350, 300, 200, "object-fit:cover;opacity:0.8")}">`,
  `<img src="${IMG}" style="${abs(700, 350, 300, 200, "object-fit:cover;transform:scaleX(-1)")}">`,
  `<img src="${IMG}" style="${abs(1050, 350, 200, 200, "object-fit:contain;border-radius:12px")}">`,
].join("\n")]);
P["svg-cases"] = deck([[
  `<svg style="${abs(10, 10, null, null)}" width="100" height="100" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><circle cx="12" cy="12" r="10"/><path d="M12 6v6l4 2"/></svg>`,
  `<svg style="${abs(150, 10, null, null, "color:#e11")}" width="100" height="100" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="3" y="3" width="18" height="18" rx="2"/></svg>`,
  `<svg style="${abs(300, 10, null, null)}" width="100" height="100" viewBox="0 0 100 100"><g fill="#f60"><rect x="10" y="10" width="30" height="30"/><rect x="60" y="60" width="30" height="30"/></g></svg>`,
  `<svg style="${abs(450, 10, null, null)}" width="100" height="100" viewBox="0 0 100 100"><path d="M10 50 Q 50 0 90 50 T 90 90" fill="none" stroke="#06c" stroke-width="5"/></svg>`,
  `<svg style="${abs(600, 10, null, null)}" width="100" height="100" viewBox="0 0 100 100"><polygon points="50,5 95,95 5,95" fill="#393"/></svg>`,
  `<svg style="${abs(750, 10, null, null)}" width="100" height="100" viewBox="0 0 100 100"><ellipse cx="50" cy="50" rx="45" ry="25" fill="#939"/></svg>`,
  `<svg style="${abs(900, 10, null, null)}" width="100" height="100" viewBox="0 0 100 100" opacity="0.5"><circle cx="50" cy="50" r="40" fill="#000"/></svg>`,
  `<svg style="${abs(10, 200, 200, 100)}" viewBox="0 0 100 100" preserveAspectRatio="none"><rect width="100" height="100" fill="#0cf"/></svg>`,
  `<svg style="${abs(300, 200, null, null)}" width="100" height="100" viewBox="0 0 100 100"><circle cx="50" cy="50" r="40" fill="none" stroke="#c00" stroke-width="10" stroke-dasharray="20 10"/></svg>`,
  div(abs(450, 200, 100, 100, "background:#eee"), `<svg width="60" height="60" viewBox="0 0 24 24" fill="#333"><path d="M12 2L2 22h20z"/></svg>`),
  `<svg style="${abs(600, 200, null, null)}" width="100" height="100" viewBox="0 0 100 100"><circle cx="50" cy="50" r="40" fill="#f00" fill-opacity="0.3" stroke="#00f" stroke-width="4"/></svg>`,
].join("\n")]);
P["border-cases"] = deck([[
  div(abs(10, 10, 200, 100, "border:1px solid #ccc;border-radius:8px;background:#fff")),
  div(abs(250, 10, 200, 100, "border-left:4px solid #06c;background:#eef;padding:10px;font-size:18px"), "Left accent text"),
  div(abs(500, 10, 200, 100, "border-bottom:2px solid #333;font-size:18px"), "Underlined heading"),
  div(abs(750, 10, 200, 100, "border-top:3px solid #c00;border-radius:8px;background:#fee")),
  div(abs(1000, 10, 200, 100, "border-width:2px 4px;border-style:solid;border-color:#000")),
  div(abs(10, 200, 200, 2, "background:#333")),
  div(abs(250, 200, 200, 0, "border-top:1px solid #999")),
  `<hr style="${abs(500, 200, 200, null, "margin:0")}">`,
  div(abs(750, 200, 200, 100, "border:3px double #000")),
  div(abs(1000, 200, 200, 100, "border:2px solid transparent;background:#efe")),
].join("\n")]);
await fs.mkdir(args.out, { recursive: true });
for (const [name, html] of Object.entries(P)) await fs.writeFile(path.join(args.out, `${name}.html`), html);
console.log(`wrote ${Object.keys(P).length} probes to ${args.out}`);
