/** What the page shows of slides, outlines and chat answers: the same as before cleaning, but no scripts. */
import assert from "node:assert/strict";
import { readFile, readdir } from "node:fs/promises";
import { createRequire } from "node:module";
import path from "node:path";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";

const playwright = createRequire(process.env.PLAYWRIGHT_FROM ?? import.meta.url)("playwright");
const root = fileURLToPath(new URL("../..", import.meta.url));
let browser, page;
before(async () => {
  const { outputFiles } = await build({
    absWorkingDir: root, bundle: true, write: false, format: "iife", globalName: "ui", logLevel: "silent",
    stdin: {
      contents: 'export * from "@/lib/template-v2-json-to-html"; export { safeHtml } from "@/lib/safe-html"; export { marked } from "marked";',
      resolveDir: root,
    },
  });
  browser = await playwright[process.env.BROWSER ?? "chromium"].launch();
  page = await browser.newPage();
  await page.setContent("<!doctype html><body></body>");
  await page.addScriptTag({ content: outputFiles[0].text });
  await page.evaluate(() => {
    window.ran = 0;
    window.slide = (element) => ui.templateV2UiToHtmlFragment({
      components: [{ id: "c", position: { x: 0, y: 0 }, size: { width: 720, height: 400 }, elements: [element] }],
    }, {});
    /** The first difference that cleaning makes. */
    window.lost = (html) => {
      const read = (text) => {
        const div = document.implementation.createHTMLDocument("").createElement("div");
        div.innerHTML = text;
        return div;
      };
      const walk = (a, b) => {
        if (a.nodeName !== b.nodeName || a.nodeValue !== b.nodeValue) return `${a.nodeName} is ${b.nodeName}`;
        for (const { name, value } of a.attributes ?? []) {
          if (b.getAttribute(name) !== value) return `${a.nodeName} ${name}=${value}`;
        }
        const [as, bs] = [a, b].map((node) => [...node.childNodes].filter((child) => child.nodeType !== Node.COMMENT_NODE));
        for (let i = 0; i < Math.max(as.length, bs.length); i++) {
          if (!as[i] || !bs[i]) return `${a.nodeName} child ${i}: ${(as[i] ?? bs[i]).nodeName}`;
          const found = walk(as[i], bs[i]);
          if (found) return found;
        }
        return null;
      };
      return walk(read(html), read(ui.safeHtml(html)));
    };
  });
});
after(() => browser.close());

const box = { position: { x: 10, y: 10 }, size: { width: 400, height: 300 } };
const font = { family: "Arial", size: 12, color: "000000" };
const kinds = async () => {
  const source = await readFile(path.join(root, "lib/template-v2-json-to-html.ts"), "utf8");
  const table = source.slice(source.indexOf("> = {", source.indexOf("const FIXED_INFOGRAPHIC_RENDERERS")));
  return [...table.slice(0, table.indexOf("\n};")).matchAll(/^ {2}(\w+): \{/gm)].map((match) => match[1]);
};
const infographic = (type, more = {}) => ({
  type: "infographic", ...box, infographic_type: type,
  data: { type, items: [{ label: "a", heading: "A", value: 3 }, { label: "b", heading: "B", value: 5 }], value: 40, max: 100 }, ...more,
});

test("slides stay as they are", async () => {
  const types = await kinds();
  assert.ok(types.length > 15, `${types.length}`);
  const elements = [
    ...types.map((type) => infographic(type)),
    { type: "text", ...box, font, runs: [{ text: "a <b> --> & \"c\" 'd'" }, { type: "latex", latex: "\\frac{a}{b} < \\sqrt{x}", display_mode: true }] },
    { type: "chart", ...box, chart_type: "bar", categories: ["A --> B", "</style>"], series: [{ name: "<s>", values: [1, 2] }] },
    { type: "svg", ...box, svg: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 9 9"><style>.a{fill:red}</style><defs><linearGradient id="g1"><stop offset="0" stop-color="#fff"/></linearGradient><symbol id="s1"><path d="M0 0h9"/></symbol></defs><use href="#s1" x="1"/><rect class="a" width="9" height="9" fill="url(#g1)" vector-effect="non-scaling-stroke"/><text x="1"><tspan>t</tspan></text></svg>' },
    { type: "table", ...box, font, columns: ["c"], rows: [["d"]] },
    { type: "image", ...box, data: "data:image/png;base64,iVBORw0KGgo=" },
  ];
  for (const element of elements) {
    const [html, lost] = await page.evaluate((element) => [slide(element), lost(slide(element))], element);
    assert.ok(html.length > 100, html);
    assert.equal(lost, null, `${element.type} ${element.infographic_type ?? ""}`);
  }
  const text = "# T\n\n* a\n* b\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n`x < y` [l](https://example.com) ![i](/a.png)\n\n```js\n<b>\n```";
  assert.equal(await page.evaluate((text) => lost(ui.marked.parse(text)), text), null);
});

test("templates stay as they are", { skip: !process.env.TEMPLATES_DIR }, async () => {
  const directory = process.env.TEMPLATES_DIR;
  let slides = 0;
  for (const name of await readdir(directory)) {
    const file = await readFile(path.join(directory, name, "template.json"), "utf8").catch(() => null);
    if (!file) continue;
    const found = await page.evaluate((template) => {
      let count = 0;
      const differences = [];
      const visit = (value) => {
        if (!value || typeof value !== "object") return;
        if (!Array.isArray(value) && Array.isArray(value.components)) {
          const html = ui.templateV2UiToHtmlFragment(value, {});
          if (html) {
            count += 1;
            const difference = lost(html);
            if (difference) differences.push(difference);
          }
          return;
        }
        Object.values(value).forEach(visit);
      };
      visit(template);
      return { count, differences };
    }, JSON.parse(file));
    assert.deepEqual(found.differences, [], name);
    slides += found.count;
  }
  assert.ok(slides > 50, `${slides} slides`);
});

test("nothing in a slide or a text runs", async () => {
  const image = "<img src=x onerror=ran++>";
  const close = `x"></div></svg>${image}`;
  const pieces = await page.evaluate(({ image, close, box, font, infographics }) => [
    ...infographics.flatMap((element) => [
      { ...element, text_color: close }, { ...element, text_color: `rgb(${close}` },
      { ...element, colors: [`rgb(${close}`, `rgb(${close}`, `rgb(${close}`] },
    ]).map(slide),
    slide({ type: "text", ...box, font: { ...font, family: close }, runs: [{ text: image, font: { family: close } }] }),
    slide({ type: "svg", ...box, svg: `<svg onload=ran++><script>ran++</script><a href="javascript:ran++"><text>t</text></a><use href="data:image/svg+xml,x#a"/><foreignObject>${image}<iframe srcdoc="<script>parent.ran++</script>"></iframe></foreignObject><annotation-xml>${image}</annotation-xml></svg>` }),
    slide({ type: "svg", ...box, svg: `<math><annotation encoding="text/html"><style>${image}</style></annotation></math>` }),
    slide({ type: "svg", ...box, svg: `<svg><style><!--</style>${image}--></svg>` }),
    ui.marked.parse(`Deck ${image} [a](javascript:ran++)`),
  ], { image, close, box, font, infographics: (await kinds()).map((type) => infographic(type)) });
  const count = await page.evaluate(async (pieces) => {
    for (const piece of pieces) {
      const div = document.createElement("div");
      div.innerHTML = ui.safeHtml(piece);
      document.body.append(div);
    }
    await new Promise((resolve) => setTimeout(resolve, 300));
    const bad = [...document.querySelectorAll("body > div *")].filter((element) =>
      ["script", "iframe"].includes(element.localName) || element.localName === "use" && element.getAttribute("href")
      || [...element.attributes].some(({ name, value }) => name.startsWith("on") || /^javascript:/i.test(value)));
    return { ran, bad: bad.map((element) => element.outerHTML) };
  }, pieces);
  assert.deepEqual(count, { ran: 0, bad: [] });
  // The renderer itself lets none of the values out of their attribute.
  assert.deepEqual(pieces.slice(0, -4).filter((piece) => piece.includes("<img src=x")), []);
});
