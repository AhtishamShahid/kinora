import { covers, expect, test } from "../lib/harness";
import { slide } from "../lib/decks";
import { btn, field, openDeck, setValue } from "../lib/editor";

test.use({ server: { name: "editor-charts" } });
const TYPES = ["Bar Chart", "Horizontal Bar", "Stacked Bar", "Horizontal Stack Bar", "Line Chart", "Pie Chart", "Area Chart", "Donut Chart", "Scatter Chart", "Radar Chart", "Polar Area"];
const add = (t, name) => btn(t, `Add ${name}`).first();
const start = async (t, name = "Bar Chart") => {
  await openDeck(t, [slide("empty", [])]);
  await btn(t, "Charts").click();
  await t.edit("insert", () => add(t, name).click());
};
const type = (t) => t.page.getByRole("combobox", { name: "Chart type" }).last();
const openEditor = async (t) => { await btn(t, "Edit chart data").click(); await expect(btn(t, "Save")).toBeVisible(); };
const section = async (t, name) => {
  const s = t.page.getByRole("group").filter({ has: t.page.getByText(name, { exact: true }) }).last();
  await s.getByText(name, { exact: true }).click();
  return s;
};
const save = (t) => btn(t, "Save").click();
/** The data grid, read by position: rows of [label, value, ...]. */
const cells = (t) => t.page.getByRole("main").getByRole("textbox");

test("insert all eleven", covers("ED-INS-03", "ED-CH-01", "ED-CH-10"), async ({ t }) => {
  await openDeck(t, [slide("empty", [])]);
  await btn(t, "Charts").click();
  for (const n of TYPES) {
    await t.edit(n, () => add(t, n).click(), { shot: true });
    await t.edit(`remove ${n}`, () => btn(t, "Undo").click());
  }
  const search = t.page.getByRole("searchbox", { name: "Search charts" });
  await search.fill("donut");
  await expect(add(t, "Donut Chart")).toBeVisible();
  await expect(add(t, "Bar Chart")).toHaveCount(0);
});

test("change the type and keep the data", covers("ED-CH-02", "ED-SEL-09"), async ({ t }) => {
  await start(t);
  await expect(type(t).getByRole("option")).toHaveCount(TYPES.length);
  for (const n of [...TYPES.slice(1), "Bar Chart"]) await t.edit(n, () => type(t).selectOption({ label: n }), { shot: ["Line Chart", "Pie Chart", "Radar Chart"].includes(n) });
});

test("edit the data", covers("ED-CH-03"), async ({ t }) => {
  await start(t);
  await openEditor(t);
  await t.shot("editor", { of: "page" });
  await t.nothingSaved("closing discards", async () => {
    await cells(t).nth(1).fill("999");
    await t.page.getByRole("button", { name: "Close data editor" }).click();
  });
  await t.edit("values, a renamed row, a deleted row", async () => {
    await openEditor(t);
    await cells(t).nth(1).fill("33");
    await cells(t).nth(2).fill("Dienstag");
    await btn(t, "Delete Wed").click();
    await save(t);
  }, { shot: true });
  await t.edit("a new row and a new series", async () => {
    await openEditor(t);
    // The two unnamed plus buttons: the wide one under the table adds a row, the tall one beside it a series.
    const plus = [];
    for (const b of await t.page.getByRole("main").getByRole("button").all()) { const box = await b.boundingBox(); if (box) plus.push({ b, box }); }
    const wide = plus.reduce((m, p) => (p.box.y > m.box.y + 1 ? p : m)), tall = plus.reduce((m, p) => (p.box.height > m.box.height ? p : m));
    await wide.b.click();
    await tall.b.click();
    await save(t);
  }, { shot: true });
  await t.edit("clear", async () => { await openEditor(t); await btn(t, "Clear data").click(); await save(t); });
});

test("series: rename, move, delete", covers("ED-CH-03"), async ({ t }) => {
  await start(t, "Stacked Bar");
  await openEditor(t);
  const heads = t.page.getByRole("main").getByRole("button", { name: /^(New Business|Expansion)$/ });
  await heads.first().click();
  await expect(btn(t, "Delete selected series")).toBeEnabled();
  await t.shot("series bar", { of: "page" });
  await t.edit("rename", async () => { await cells(t).first().fill("Fresh business"); await save(t); });
  await openEditor(t);
  await t.page.getByRole("main").getByRole("button", { name: "Expansion" }).click();
  await t.edit("delete", async () => { await btn(t, "Delete selected series").click(); await save(t); }, { shot: true });
});

test("title and data labels", covers("ED-CH-04", "ED-CH-05"), async ({ t }) => {
  await start(t);
  await openEditor(t);
  const s = await section(t, "Text");
  await t.edit("title, its colour, labels in the middle", async () => {
    await s.getByRole("textbox", { name: "Title", exact: true }).fill("Visits per day");
    await setValue(s.getByLabel("Title color"), "#e11d48");
    await s.getByRole("tab", { name: "Middle" }).click();
    await save(t);
  }, { shot: true });
  for (const place of ["Base", "Outside"]) await t.edit(`labels ${place}`, async () => { await openEditor(t); await (await section(t, "Text")).getByRole("tab", { name: place }).click(); await save(t); }, { shot: true });
  await t.edit("labels off", async () => { await openEditor(t); await (await section(t, "Text")).getByRole("switch", { name: "Data labels" }).click(); await save(t); }, { shot: true });
});

test("axes", covers("ED-CH-06", "ED-CH-08"), async ({ t }) => {
  await start(t);
  await t.edit("titles, no grid, colours", async () => {
    await openEditor(t);
    const x = await section(t, "X Axis");
    await x.getByRole("textbox", { name: "Title" }).fill("Day");
    await x.getByRole("switch", { name: "Show grid" }).click();
    const y = await section(t, "Y Axis");
    await y.getByRole("textbox", { name: "Title" }).fill("Visits");
    const s = await section(t, "Settings");
    await setValue(s.getByLabel("Axis color"), "#e11d48");
    await setValue(s.getByLabel("Grid color"), "#2563eb");
    await save(t);
  }, { shot: true });
  await t.edit("no axes", async () => {
    await openEditor(t);
    await (await section(t, "X Axis")).getByRole("switch", { name: "Show axis" }).click();
    await (await section(t, "Y Axis")).getByRole("switch", { name: "Show axis" }).click();
    await save(t);
  }, { shot: true });
});

test("legend and round charts", covers("ED-CH-07", "ED-CH-08"), async ({ t }) => {
  await start(t, "Pie Chart");
  await t.edit("legend colour", async () => { await openEditor(t); await setValue((await section(t, "Settings")).getByLabel("Legend color"), "#e11d48"); await save(t); }, { shot: true });
  await t.edit("legend off", async () => { await openEditor(t); await (await section(t, "Settings")).getByRole("switch", { name: "Show legend" }).click(); await save(t); }, { shot: true });
  await t.edit("radar", () => type(t).selectOption({ label: "Radar Chart" }));
  await openEditor(t);
  const switches = await t.page.getByRole("complementary").last().getByRole("group").allInnerTexts();
  t.info.annotations.push({ type: "radar sections", description: switches.join(" | ").replaceAll("\n", " ") });
  for (const g of await t.page.getByRole("group").all()) if (await g.isVisible()) await g.locator("summary").or(g.getByRole("heading")).first().click().catch(() => {});
  const names = [];
  for (const s of await t.page.getByRole("switch").all()) if (await s.isVisible()) names.push(await s.getAttribute("aria-label"));
  for (const n of names.filter((n) => /spoke|ring|categor/i.test(n || ""))) await t.edit(`radar: ${n}`, async () => {
    await t.page.getByRole("switch", { name: n }).click();
    await save(t);
    await openEditor(t);
    for (const g of await t.page.getByRole("group").all()) if (await g.isVisible()) await g.locator("summary").first().click().catch(() => {});
  });
});

test("colours: theme, system, custom", covers("ED-CH-09"), async ({ t }) => {
  await start(t);
  await btn(t, "Chart colors").click();
  await t.shot("palette", { of: "page" });
  await t.edit("system colour for the first bar", async () => { await btn(t, "Select theme color 1").click(); await btn(t, "Set chart color #EF4444").click(); }, { shot: true });
  await t.edit("custom colour for the second", async () => { await btn(t, "Select theme color 2").click(); await setValue(field(t, "Custom chart color"), "#0ea5e9"); });
  await t.edit("one more colour", () => btn(t, "Add chart color").click());
  await btn(t, "Close color palette").click();
  await expect(btn(t, "Close color palette")).toBeHidden();
});

test("double click opens the data", covers("ED-SEL-09", "ED-CH-03"), async ({ t }) => {
  await start(t);
  await t.slide.click(1100, 650);
  await t.slide.dblclick(480, 320);
  await expect(t.page.getByRole("heading", { name: "Edit Data Table" })).toBeVisible();
});
