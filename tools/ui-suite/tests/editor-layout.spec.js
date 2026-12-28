import { covers, expect, test } from "../lib/harness";
import { at, rect, single, slide } from "../lib/decks";
import { btn, choose, field, openDeck, setNumber, setValue, retype } from "../lib/editor";

test.use({ server: { name: "editor-layout" } });
const label = (s) => ({ type: "text", name: "label", runs: [{ text: s, font: { family: "Montserrat", size: 20, color: "101323" } }] });
const card = (s, color) => ({ type: "container", name: "card", fill: { color, opacity: 1 }, padding: { top: 12, left: 12, right: 12, bottom: 12 }, size: { width: 200, height: 120 }, child: label(s) });
const LAYOUTS = () => slide("one", [
  single("row", at(100, 120, 900, 200), { type: "flex", name: "row", direction: "row", gap: 20, children: ["Card 1", "Card 2", "Card 3"].map((s) => card(s, "#e0e7ff")), max_children: 4, min_children: 2 }),
  single("grid", at(100, 380, 900, 240), { type: "grid", name: "grid", columns: 2, gap: 16, children: ["A", "B", "C", "D"].map((s) => card(s, "#fde68a")) }),
]);
const CARD = [200, 200], CELL = [300, 580], AWAY = [640, 680];
const inner = async (t) => { await t.slide.dblclick(...CARD); await expect(btn(t, "Layout Settings")).toBeVisible(); };

test("gap of a row and of a grid", covers("ED-LAY-02", "ED-LAY-05"), async ({ t }) => {
  await openDeck(t, [LAYOUTS()]);
  await t.shot("as opened");
  await t.slide.click(...CARD);
  await t.edit("row: typed", () => setNumber(field(t, "Gap"), 48), { shot: true });
  await t.edit("row: decrease", () => btn(t, "Decrease gap").click());
  await t.slide.click(...AWAY);
  await t.slide.click(...CELL);
  await t.edit("grid: increase", async () => { for (let i = 0; i < 3; i++) await btn(t, "Increase gap").click(); }, { shot: true });
});

test("add and remove items within the limits", covers("ED-LAY-03", "ED-LAY-05"), async ({ t }) => {
  await openDeck(t, [LAYOUTS()]);
  await t.slide.click(...CARD);
  const open = async () => { if (!(await btn(t, "Add Item").count())) await btn(t, "Items").click(); };
  await open();
  await t.edit("add", () => btn(t, "Add Item").click(), { shot: true });
  await open();
  t.record("at the upper limit", { add: await btn(t, "Add Item").isEnabled() });
  await t.edit("remove two", async () => { await btn(t, "Last Item 4").click(); await open(); await btn(t, "Last Item 3").click(); });
  await open();
  t.record("at the lower limit", { remove: await btn(t, "Last Item 2").isEnabled() });
});

test("container: fill, stroke, radius, shadow", covers("ED-LAY-01"), async ({ t }) => {
  await openDeck(t, [LAYOUTS()]);
  await inner(t);
  await btn(t, "Fill").click();
  await t.edit("fill", () => setValue(field(t, "Color"), "#86efac"));
  await t.edit("fill opacity", () => setNumber(field(t, "Opacity"), 0.5));
  await btn(t, "Stroke").click();
  await t.edit("stroke", async () => { await setNumber(field(t, "Width"), 6); await setValue(field(t, "Color"), "#e11d48"); });
  await btn(t, "Corner Radius").click();
  await t.edit("radius preset", () => btn(t, "24").click());
  await btn(t, "Shadow").click();
  await t.edit("shadow", () => setNumber(field(t, "Blur"), 30), { shot: true });
});

test("container: nine positions", covers("ED-LAY-02"), async ({ t }) => {
  await openDeck(t, [LAYOUTS()]);
  await inner(t);
  await btn(t, "Layout Settings").click();
  for (const place of ["Center Top", "Right Top", "Left Middle", "Center Middle", "Right Middle", "Left Bottom", "Center Bottom", "Right Bottom", "Left Top"]) {
    await t.edit(place, () => btn(t, place).click(), { shot: ["Center Middle", "Right Bottom"].includes(place) });
  }
});

test("a longer text pushes the rest", covers("ED-LAY-05"), async ({ t }) => {
  await openDeck(t, [slide("flow", [single("stack", at(100, 100, 400, 500), { type: "flex", name: "stack", direction: "column", gap: 12, children: [label("First"), label("Second"), label("Third")] })])]);
  await t.edit("wraps over several lines", async () => {
    await retype(t, 125, 112, "This first entry is now so long that it certainly needs three or more lines");
    await t.slide.click(...AWAY);
  }, { shot: true });
});

test("design variables offer their options", covers("ED-LAY-04"), async ({ t }) => {
  const box = rect("badge", at(480, 260, 240, 160), "2563EB");
  box.elements[0].design_variables = [{ name: "tone_colour", options: ["#fecaca", "#bbf7d0"], effect: [{ path: "fill.color", effect: "$" }] }];
  await openDeck(t, [slide("one", [box])]);
  await t.slide.click(600, 340);
  const select = t.page.getByRole("combobox", { name: "Tone Colour" });
  await expect(select).toBeVisible();
  await t.edit("second option", () => select.selectOption("1"), { shot: true });
});
