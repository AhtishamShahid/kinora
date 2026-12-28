import { covers, expect, test } from "../lib/harness";
import { slide } from "../lib/decks";
import { add, dialog, openDialog, save, start, TYPES } from "../lib/infographics";
import { btn, field, openDeck, setNumber, setValue, typing } from "../lib/editor";

test.use({ server: { name: "editor-infographics" } });
test("search the 27 types", covers("ED-INS-04"), async ({ t }) => {
  await openDeck(t, [slide("empty", [])]);
  await btn(t, "Infograph").click();
  for (const n of TYPES) await expect(add(t, n)).toBeVisible();
  const search = t.page.getByRole("searchbox", { name: "Search infographics" });
  await search.fill("funnel");
  await expect(add(t, "Vertical Funnel")).toBeVisible();
  await expect(add(t, "Timeline")).toHaveCount(0);
});

test("entries: reorder, delete, icon and its colour", covers("ED-INF-04", "ED-INF-09", "ED-IMG-10"), async ({ t }) => {
  await start(t, "Timeline");
  await t.edit("move, delete, recolour", async () => {
    const d = await openDialog(t);
    await d.getByRole("button", { name: "Move step down" }).first().click();
    await d.getByRole("button", { name: "Delete step" }).last().click();
    await d.getByRole("button", { name: "Expand step 1" }).or(d.getByRole("button", { name: "Collapse step 1" })).first().waitFor();
    if (await d.getByRole("button", { name: "Expand step 1" }).count()) await d.getByRole("button", { name: "Expand step 1" }).click();
    await setValue(d.getByLabel("Step 1 icon color"), "#fde047");
    await save(t);
  }, { shot: true });
  await t.edit("another icon", async () => {
    const d = await openDialog(t);
    await d.getByRole("button", { name: /^Change step \d icon/ }).first().click();
    const icons = t.page.getByRole("dialog", { name: "Change Icon" });
    await icons.getByRole("textbox").fill("rocket");
    await icons.getByRole("button", { name: "Search icons" }).click();
    await t.quiet();
    await icons.getByRole("button", { name: "Select icon 1", exact: true }).click();
    await icons.getByRole("button", { name: "Replace icon" }).click();
    await save(t);
  }, { shot: true });
});

test("colours: change, add, reorder, delete, text colour", covers("ED-INF-06"), async ({ t }) => {
  await start(t, "Pyramid");
  await t.edit("all at once", async () => {
    const d = await openDialog(t);
    await setValue(d.getByLabel("Palette color 1", { exact: true }), "#e11d48");
    await d.getByRole("button", { name: "Move color down" }).first().click();
    await d.getByRole("button", { name: "Delete color" }).nth(2).click();
    await d.getByRole("button", { name: "Add palette color" }).click();
    await setValue(d.getByLabel("Infographic text color"), "#16a34a");
    await save(t);
  }, { shot: true });
});

test("meters: value and range in the toolbar", covers("ED-INF-05"), async ({ t }) => {
  await start(t, "Gauge Chart");
  await t.edit("value", () => setNumber(field(t, "Value"), 20), { shot: true });
  await btn(t, "Range").click();
  await t.edit("maximum", () => setNumber(field(t, "Max"), 50), { shot: true });
  await t.edit("minimum", () => setNumber(field(t, "Min"), 10));
  await t.edit("a value above the maximum", () => setNumber(field(t, "Value"), 80));
});

test("add and remove entries in the toolbar", covers("ED-INF-04"), async ({ t }) => {
  await start(t, "Chevron Process");
  await btn(t, "Items").click();
  await t.edit("add", () => btn(t, "Add Item").click(), { shot: true });
  if (!(await btn(t, /Last Item/, { exact: false }).count())) await btn(t, "Items").click();
  await t.edit("remove", () => t.page.getByRole("button", { name: /^Last Item/ }).click());
});

test("the Gantt schedule", covers("ED-INF-08"), async ({ t }) => {
  await start(t, "Gantt Chart");
  await t.edit("columns, rows, a task", async () => {
    const d = await openDialog(t);
    await d.getByRole("button", { name: "Delete column" }).last().click();
    await d.getByRole("button", { name: "Delete row" }).last().click();
    await d.getByRole("combobox", { name: "Start column" }).first().selectOption({ index: 1 });
    await d.getByRole("combobox", { name: "End column" }).first().selectOption({ index: 4 });
    await d.getByRole("spinbutton", { name: "End position percentage" }).first().fill("25");
    await d.getByRole("button", { name: "Add task" }).first().click();
    await save(t);
  }, { shot: true });
});

test("the hierarchy's parent", covers("ED-INF-19"), async ({ t }) => {
  await start(t, "Organization Chart");
  await t.edit("another parent", async () => {
    const d = await openDialog(t);
    await d.getByRole("combobox", { name: "Parent" }).nth(6).selectOption({ index: 1 });
    await save(t);
  }, { shot: true });
});

test("funnel percentages", covers("ED-INF-11"), async ({ t }) => {
  await start(t, "Conversion Funnel");
  await t.edit("first stage", async () => { const d = await openDialog(t); await d.getByRole("spinbutton", { name: "Percentage" }).first().fill("90"); await save(t); }, { shot: true });
});

test("texts and entries on the slide", covers("ED-INF-02", "ED-INF-03", "ED-SEL-09"), async ({ t }) => {
  await start(t, "Timeline");
  const find = async (heading) => {
    const c = (await t.api.get(`/api/v1/ppt/presentation/${t.deckId}`)).slides[0].ui.components[0];
    return { x: c.position.x, y: c.position.y, w: c.elements[0].size.width, h: c.elements[0].size.height, heading };
  };
  const b = await find();
  await t.slide.click(640, 660);
  // Five steps side by side; the first heading sits in the first fifth, below its circle.
  const head = [b.x + b.w * 0.1, b.y + b.h * 0.62];
  await t.slide.clickText(...head);
  await t.shot("heading selected");
  await t.edit("edit a heading", async () => {
    await t.slide.dblclickText(...head);
    await typing(t);
    await t.page.keyboard.press("Control+a");
    await t.page.keyboard.type("Explore");
    await t.slide.click(640, 660);
  }, { shot: true });
});

test("ungroup into single items", covers("ED-INF-03"), async ({ t }) => {
  await start(t, "Mind Map");
  await t.edit("ungroup", () => t.page.getByText("Ungroup", { exact: true }).click(), { shot: true });
});
