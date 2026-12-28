import { covers, expect, test } from "../lib/harness";
import { at, single, slide } from "../lib/decks";
import { btn, field, openDeck, pickColor, typing, setNumber } from "../lib/editor";

test.use({ server: { name: "editor-tables" } });
const cell = (text, extra = {}) => ({ runs: [{ text, font: { family: "Montserrat", size: 18, color: "101323" } }], alignment: "left", color: { color: "#ffffff" }, ...extra });
const table = (cols = 3, rows = 2) => slide("one", [single("grid", at(200, 160, 780, 60 * (rows + 1)), {
  type: "table", font: { color: "#101323" }, stroke: { color: "#94a3b8", width: 2 },
  columns: Array.from({ length: cols }, (_, i) => cell(["Metric", "Current", "Target", "Owner", "Due", "Note"][i], { color: { color: "#dbeafe" } })),
  rows: Array.from({ length: rows }, (_, r) => Array.from({ length: cols }, (_, c) => cell(`${"ABCDEF"[c]}${r + 1}`))),
})]);
// Centre of a cell of a table with `cols` columns; row 0 is the header.
const at3 = (row, col, cols = 3) => [200 + (780 / cols) * (col + 0.5), 160 + 60 * (row + 0.5)];
const AWAY = [640, 660];
const openCell = async (t, row, col) => { await t.slide.dblclick(...at3(row, col)); await typing(t); };
const cellMenu = async (t, item) => { await btn(t, "Table cell actions").click(); await btn(t, item).last().click(); };

test("edit cells in place", covers("ED-TAB-01", "ED-TAB-06", "ED-SEL-09"), async ({ t }) => {
  await openDeck(t, [table()]);
  await t.shot("as opened");
  await t.edit("body cell", async () => { await openCell(t, 1, 1); await t.page.keyboard.press("Control+a"); await t.page.keyboard.type("68 %"); await t.slide.click(...AWAY); }, { shot: true });
  await t.edit("header cell", async () => { await openCell(t, 0, 0); await t.page.keyboard.press("Control+a"); await t.page.keyboard.type("Measure"); await t.slide.click(...AWAY); });
  await t.edit("format in the cell", async () => {
    await openCell(t, 2, 2);
    await t.page.keyboard.press("Control+a");
    await btn(t, "Bold").click();
    await setNumber(field(t, "Font size"), 24);
    await t.slide.click(...AWAY);
  }, { shot: true });
});

test("cell colour and alignment", covers("ED-TAB-02"), async ({ t }) => {
  await openDeck(t, [table()]);
  await t.slide.click(...at3(1, 1));
  await t.slide.click(...at3(1, 1));
  await expect(btn(t, "Table alignment")).toBeVisible();
  await t.edit("fill", () => pickColor(t, "Cell background color", "#fde047"), { shot: true });
  for (const n of [1, 2, 3]) await t.edit(`alignment ${n}`, () => btn(t, "Table alignment").click(), { shot: n === 2 });
});

test("rows and columns", covers("ED-TAB-03", "ED-TAB-04", "ED-TAB-05"), async ({ t }) => {
  await openDeck(t, [table()]);
  await t.slide.click(...at3(1, 1));
  await t.slide.click(...at3(1, 1));
  await t.edit("add a row", () => cellMenu(t, "Add Row"), { shot: true });
  await t.edit("add a column", () => cellMenu(t, "Add Column"));
  await t.edit("move the column right", () => cellMenu(t, "Move Column Right"), { shot: true });
  await t.edit("move the column left", () => cellMenu(t, "Move Column Left"));
  await t.edit("delete the column", () => cellMenu(t, "Delete Column"));
  await t.edit("delete the row", () => btn(t, "Delete row").first().click());
});

test("limits: 8 rows, 6 columns, 2 rows, 1 column", covers("ED-TAB-03", "ED-TAB-04"), async ({ t }) => {
  await openDeck(t, [table(6, 7)]);
  await t.slide.click(...at3(1, 0, 6));
  await t.slide.click(...at3(1, 0, 6));
  await btn(t, "Table cell actions").click();
  for (const name of ["Add Row", "Add Column", "Move Column Left"]) await expect(btn(t, name).last()).toBeDisabled();
  await openDeck(t, [table(1, 1)]);
  await t.slide.click(...at3(1, 0, 1));
  await t.slide.click(...at3(1, 0, 1));
  await btn(t, "Table cell actions").click();
  for (const name of ["Delete Row", "Delete Column", "Move Column Right", "Move Column Left"]) await expect(btn(t, name).last()).toBeDisabled();
});
